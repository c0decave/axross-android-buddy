//! Logcat in its binary form (`logcat -B`): records with a header and a
//! payload of priority, tag and message - no line parsing, so a message
//! with newlines cannot forge entries. Messages of several lines become
//! one entry per line, as `logcat -v` prints them.

use buddy_adb::text::clean_line;
use buddy_adb::{AdbError, Cancel, Ctl, Result, shell};

use crate::{Cmd, Device};

/// The longest message line kept (the rest cut, with "…").
pub const MAX_LINE: usize = 4000;
const MAX_TAG: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Verbose,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl Level {
    pub fn from_prio(p: u8) -> Level {
        match p {
            0..=2 => Level::Verbose,
            3 => Level::Debug,
            4 => Level::Info,
            5 => Level::Warn,
            6 => Level::Error,
            _ => Level::Fatal,
        }
    }

    pub fn letter(self) -> char {
        match self {
            Level::Verbose => 'V',
            Level::Debug => 'D',
            Level::Info => 'I',
            Level::Warn => 'W',
            Level::Error => 'E',
            Level::Fatal => 'F',
        }
    }

    pub const ALL: [Level; 6] = [
        Level::Verbose,
        Level::Debug,
        Level::Info,
        Level::Warn,
        Level::Error,
        Level::Fatal,
    ];
}

/// One line of the log, cleaned for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub sec: u32,
    pub nsec: u32,
    pub pid: i32,
    pub tid: u32,
    pub uid: Option<u32>,
    pub level: Level,
    pub tag: String,
    pub msg: String,
}

/// Parses `logcat -B` output as it comes, in pieces of any size.
#[derive(Default)]
pub struct Parser {
    buf: Vec<u8>,
}

impl Parser {
    /// The entries completed by `data`. A header that cannot be is a
    /// protocol error: the stream is not resynced.
    pub fn feed(&mut self, data: &[u8], out: &mut Vec<LogEntry>) -> Result<()> {
        self.buf.extend_from_slice(data);
        let mut at = 0;
        loop {
            let rest = &self.buf[at..];
            if rest.len() < 4 {
                break;
            }
            let len = u16::from_le_bytes([rest[0], rest[1]]) as usize;
            let hdr = u16::from_le_bytes([rest[2], rest[3]]) as usize;
            // v1 had no hdr_size (its field was padding, 0): 20 bytes
            let hdr = if hdr == 0 { 20 } else { hdr };
            if !(20..=100).contains(&hdr) {
                return Err(AdbError::Protocol(
                    "a logcat header size out of range".into(),
                ));
            }
            if rest.len() < hdr + len {
                break;
            }
            let h = &rest[..hdr];
            let le32 = |o: usize| u32::from_le_bytes(h[o..o + 4].try_into().unwrap());
            let pid = le32(4) as i32;
            let tid = le32(8);
            let sec = le32(12);
            let nsec = le32(16);
            let uid = (hdr >= 28).then(|| le32(24));
            let payload = &rest[hdr..hdr + len];
            push_entries(payload, sec, nsec, pid, tid, uid, out);
            at += hdr + len;
        }
        self.buf.drain(..at);
        Ok(())
    }
}

fn push_entries(
    payload: &[u8],
    sec: u32,
    nsec: u32,
    pid: i32,
    tid: u32,
    uid: Option<u32>,
    out: &mut Vec<LogEntry>,
) {
    let Some((&prio, rest)) = payload.split_first() else {
        return;
    };
    let tag_end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
    let tag = clean_line(&String::from_utf8_lossy(&rest[..tag_end]), MAX_TAG);
    let msg = rest.get(tag_end + 1..).unwrap_or(&[]);
    let msg = msg.strip_suffix(&[0]).unwrap_or(msg);
    let msg = String::from_utf8_lossy(msg);
    let level = Level::from_prio(prio);
    let mut lines = msg.trim_end_matches('\n').split('\n').peekable();
    if lines.peek().is_none() {
        lines = "".split('\n').peekable();
    }
    for line in lines {
        out.push(LogEntry {
            sec,
            nsec,
            pid,
            tid,
            uid,
            level,
            tag: tag.clone(),
            msg: clean_line(line, MAX_LINE),
        });
    }
}

/// Follows the log (main, system, crash; the last `tail` entries first),
/// handing batches to `on_batch` until it returns false or `cancel`.
pub fn follow(
    dev: &Device,
    tail: u32,
    cancel: &Cancel,
    on_batch: &mut dyn FnMut(Vec<LogEntry>) -> bool,
) -> Result<()> {
    let c = Cmd::new("logcat")
        .lit("-B")
        .lit("-b")
        .lit("main,system,crash")
        .lit("-T")
        .arg(&tail.max(1).to_string())?;
    let mut parser = Parser::default();
    let mut err = None;
    let r = shell::exec_streaming(
        &dev.adb,
        &dev.t,
        c.bytes(),
        &Ctl::until_cancelled().with_cancel(cancel),
        &mut |data| {
            let mut batch = Vec::new();
            if let Err(e) = parser.feed(data, &mut batch) {
                err = Some(e);
                return false;
            }
            batch.is_empty() || on_batch(batch)
        },
    );
    if let Some(e) = err {
        return Err(e);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(prio: u8, tag: &str, msg: &[u8], hdr: u16) -> Vec<u8> {
        let mut payload = vec![prio];
        payload.extend_from_slice(tag.as_bytes());
        payload.push(0);
        payload.extend_from_slice(msg);
        payload.push(0);
        let mut r = Vec::new();
        r.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        r.extend_from_slice(&hdr.to_le_bytes());
        r.extend_from_slice(&7i32.to_le_bytes());
        r.extend_from_slice(&8u32.to_le_bytes());
        r.extend_from_slice(&100u32.to_le_bytes());
        r.extend_from_slice(&5u32.to_le_bytes());
        if hdr >= 24 {
            r.extend_from_slice(&3u32.to_le_bytes());
        }
        if hdr >= 28 {
            r.extend_from_slice(&10001u32.to_le_bytes());
        }
        r.extend_from_slice(&payload);
        r
    }

    #[test]
    fn records_in_any_pieces() {
        let mut all = record(4, "Tag", b"one", 28);
        all.extend(record(6, "Crash", b"two\nthree\n", 24));
        all.extend(record(3, "Old", b"v1", 0));
        for step in [1, 3, 7, all.len()] {
            let mut p = Parser::default();
            let mut out = Vec::new();
            for chunk in all.chunks(step) {
                p.feed(chunk, &mut out).unwrap();
            }
            assert_eq!(out.len(), 4, "step {step}");
            assert_eq!(out[0].tag, "Tag");
            assert_eq!(out[0].uid, Some(10001));
            assert_eq!(out[0].level, Level::Info);
            assert_eq!(out[1].msg, "two");
            assert_eq!(out[2].msg, "three");
            assert_eq!(out[2].level, Level::Error);
            assert_eq!(out[3].msg, "v1");
            assert_eq!(out[3].uid, None);
        }
    }

    #[test]
    fn a_message_cannot_forge_entries_or_bidi() {
        let mut p = Parser::default();
        let mut out = Vec::new();
        p.feed(
            &record(4, "T\u{202e}ag", "x\u{1b}[2Jy\u{2028}z".as_bytes(), 28),
            &mut out,
        )
        .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].tag, "T\u{fffd}ag");
        assert_eq!(out[0].msg, "x\u{fffd}[2Jy\u{fffd}z");
    }

    #[test]
    fn a_broken_header_is_an_error() {
        let mut p = Parser::default();
        let mut out = Vec::new();
        assert!(p.feed(&[5, 0, 200, 0, 1, 2, 3, 4], &mut out).is_err());
    }

    #[test]
    fn a_long_line_is_cut() {
        let mut p = Parser::default();
        let mut out = Vec::new();
        p.feed(&record(4, "T", &vec![b'a'; 9000], 28), &mut out)
            .unwrap();
        assert_eq!(out[0].msg.chars().count(), MAX_LINE + 1);
    }
}
