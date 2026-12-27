//! Running commands: the shell protocol v2 (separate stdout and stderr, a
//! real exit status) where the device has `shell_v2` (Android 7+), else
//! `shell:` with the status in a marker line found from the end; and
//! `exec:` for binary-clean output.
//!
//! The command bytes are given as they are: quoting is the caller's
//! (buddy-device builds them from argv).

use std::io::Read;

use crate::conn::Conn;
use crate::ctl::Ctl;
use crate::devices::Transport;
use crate::error::{AdbError, Result};
use crate::host::{Adb, Features};

/// Shell protocol v2 packet ids.
pub mod id {
    pub const STDIN: u8 = 0;
    pub const STDOUT: u8 = 1;
    pub const STDERR: u8 = 2;
    pub const EXIT: u8 = 3;
    pub const CLOSE_STDIN: u8 = 4;
    pub const WINDOW_SIZE: u8 = 5;
}

/// The largest v2 packet we accept.
pub const MAX_PACKET: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: i32,
}

impl ShellOutput {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// The output if the status was 0, else the error with stderr's start.
    pub fn ok(self) -> Result<ShellOutput> {
        if self.status == 0 {
            Ok(self)
        } else {
            let err = if self.stderr.is_empty() {
                &self.stdout
            } else {
                &self.stderr
            };
            Err(AdbError::Exit {
                status: self.status,
                stderr: crate::text::show_bytes(err.trim_ascii(), 300),
            })
        }
    }
}

/// Runs `cmd` to its end, at most `max` bytes of output in all.
pub fn run(
    adb: &Adb,
    t: &Transport,
    features: &Features,
    cmd: &[u8],
    ctl: &Ctl,
    max: usize,
) -> Result<ShellOutput> {
    let mut out = ShellOutput::default();
    let mut total = 0usize;
    let mut over = false;
    let status = run_streaming(adb, t, features, cmd, ctl, &mut |kind, data| {
        total += data.len();
        if total > max {
            over = true;
            return false;
        }
        match kind {
            StreamKind::Stdout => out.stdout.extend_from_slice(data),
            StreamKind::Stderr => out.stderr.extend_from_slice(data),
        }
        true
    });
    if over {
        return Err(AdbError::TooLarge("the command's output"));
    }
    out.status = status?;
    Ok(out)
}

/// Runs `cmd`, handing its output to `on_data` as it comes (return false to
/// stop: the stream is closed, the command left to its SIGHUP). The exit
/// status; [`AdbError::Lost`] when the stream ended without one (chaos
/// BUG-01: never a made-up -1).
pub fn run_streaming(
    adb: &Adb,
    t: &Transport,
    features: &Features,
    cmd: &[u8],
    ctl: &Ctl,
    on_data: &mut dyn FnMut(StreamKind, &[u8]) -> bool,
) -> Result<i32> {
    let r = if features.shell_v2 {
        run_v2(adb, t, cmd, ctl, on_data)
    } else {
        run_v1(adb, t, cmd, ctl, on_data)
    };
    noted(adb, t, r)
}

/// A stream that broke or timed out: the phone's link may have changed,
/// so remembered identity answers for it are void (perf round 5).
fn noted<T>(adb: &Adb, t: &Transport, r: Result<T>) -> Result<T> {
    if let Err(e) = &r
        && (e.is_connection() || *e == AdbError::Timeout)
    {
        adb.note_failure(t, e);
    }
    r
}

fn run_v2(
    adb: &Adb,
    t: &Transport,
    cmd: &[u8],
    ctl: &Ctl,
    on_data: &mut dyn FnMut(StreamKind, &[u8]) -> bool,
) -> Result<i32> {
    let mut service = b"shell,v2,raw:".to_vec();
    service.extend_from_slice(cmd);
    let mut c = adb.open(t, &service, ctl)?;
    // no input: the command reading stdin sees its end at once
    c.write_all(&[id::CLOSE_STDIN, 0, 0, 0, 0])?;
    read_v2(&mut c, on_data)
}

/// Reads v2 packets until the exit packet (or the end of the stream).
pub fn read_v2(c: &mut Conn, on_data: &mut dyn FnMut(StreamKind, &[u8]) -> bool) -> Result<i32> {
    let mut head = [0u8; 5];
    loop {
        let n = c.read_some(&mut head[..1])?;
        if n == 0 {
            return Err(lost());
        }
        c.read_exact(&mut head[1..]).map_err(cut)?;
        let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if len > MAX_PACKET {
            return Err(AdbError::Protocol("a shell packet above 1 MiB".into()));
        }
        let mut data = vec![0u8; len];
        c.read_exact(&mut data).map_err(cut)?;
        match head[0] {
            id::STDOUT => {
                if !on_data(StreamKind::Stdout, &data) {
                    return Err(AdbError::Cancelled);
                }
            }
            id::STDERR => {
                if !on_data(StreamKind::Stderr, &data) {
                    return Err(AdbError::Cancelled);
                }
            }
            id::EXIT => {
                return data
                    .first()
                    .map(|&s| s as i32)
                    .ok_or_else(|| AdbError::Protocol("an empty exit packet".into()));
            }
            _ => return Err(AdbError::Protocol("an unknown shell packet".into())),
        }
    }
}

fn lost() -> AdbError {
    AdbError::Lost("the command's end was not seen, whether it finished is not known".into())
}

/// A packet cut in its middle is the same loss as one never begun.
fn cut(e: AdbError) -> AdbError {
    match e {
        AdbError::Protocol(m) if m == "the connection ended early" => lost(),
        e => e,
    }
}

/// A random 128-bit marker (no crate: the OS's randomness through std's
/// hasher keys and the clock - unpredictable enough for a marker that only
/// has to be absent from the output it ends; never a secret).
pub fn marker() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut words = [0u64; 2];
    for (i, w) in words.iter_mut().enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        h.write_usize(i);
        *w = h.finish();
    }
    format!("{:016x}{:016x}", words[0], words[1])
}

/// The bytes of the service a command is sent as: `shell,v2,raw:<cmd>`, or
/// for an adbd without shell_v2 `shell:sh -c '<cmd quoted>'; echo <tag> $?`
/// - every `'` of the command four bytes there (review 2, N-L1).
pub fn service_len(features: &Features, cmd: &[u8]) -> usize {
    if features.shell_v2 {
        b"shell,v2,raw:".len() + cmd.len()
    } else {
        let tag = format!("__BUDDY_RC_{}__", marker());
        b"shell:sh -c ".len() + quote(cmd).len() + format!("; echo {tag} $?").len()
    }
}

fn run_v1(
    adb: &Adb,
    t: &Transport,
    cmd: &[u8],
    ctl: &Ctl,
    on_data: &mut dyn FnMut(StreamKind, &[u8]) -> bool,
) -> Result<i32> {
    // sh -c '<cmd>'; echo __BUDDY_RC_<marker>__ $?   - the command quoted
    // whole, so a comment or an open quote in it cannot eat the marker
    let tag = format!("__BUDDY_RC_{}__", marker());
    let mut service = b"shell:sh -c ".to_vec();
    service.extend_from_slice(&quote(cmd));
    service.extend_from_slice(format!("; echo {tag} $?").as_bytes());
    let mut c = adb.open(t, &service, ctl)?;
    // the marker may be split across reads: hold back what could be its start
    let keep = tag.len() + 8;
    let mut pending: Vec<u8> = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = c.read_some(&mut buf)?;
        if n == 0 {
            break;
        }
        pending.extend_from_slice(&buf[..n]);
        if pending.len() > keep {
            let give = pending.len() - keep;
            if !on_data(StreamKind::Stdout, &pending[..give]) {
                return Err(AdbError::Cancelled);
            }
            pending.drain(..give);
        }
    }
    // the marker line, found from the end
    let text = pending;
    let Some(at) = find_last(&text, tag.as_bytes()) else {
        if !text.is_empty() {
            on_data(StreamKind::Stdout, &text);
        }
        return Err(lost());
    };
    let before = &text[..at];
    if !before.is_empty() {
        on_data(StreamKind::Stdout, before);
    }
    let status = std::str::from_utf8(&text[at + tag.len()..])
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(-1);
    Ok(status)
}

fn find_last(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .rev()
        .find(|&i| &hay[i..i + needle.len()] == needle)
}

/// POSIX single quoting: `'` becomes `'\''`. Every byte but NUL passes
/// through literally.
pub fn quote(arg: &[u8]) -> Vec<u8> {
    let mut q = Vec::with_capacity(arg.len() + 2);
    q.push(b'\'');
    for &b in arg {
        if b == b'\'' {
            q.extend_from_slice(b"'\\''");
        } else {
            q.push(b);
        }
    }
    q.push(b'\'');
    q
}

/// `exec:<cmd>`: binary-clean stdout to its end, at most `max` bytes.
pub fn exec(adb: &Adb, t: &Transport, cmd: &[u8], ctl: &Ctl, max: usize) -> Result<Vec<u8>> {
    let mut c = open_exec(adb, t, cmd, ctl)?;
    let r = c.read_to_end(max, "the command's output");
    noted(adb, t, r)
}

/// `exec:<cmd>`, the output handed on as it comes (false: stop).
pub fn exec_streaming(
    adb: &Adb,
    t: &Transport,
    cmd: &[u8],
    ctl: &Ctl,
    on_data: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<()> {
    let mut c = open_exec(adb, t, cmd, ctl)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = noted(adb, t, c.read_some(&mut buf))?;
        if n == 0 {
            return Ok(());
        }
        if !on_data(&buf[..n]) {
            return Err(AdbError::Cancelled);
        }
    }
}

/// `exec:<cmd>` given exactly `size` bytes of input (as `cmd package
/// install -S <size>` reads them), then its output (at most 64 KiB).
pub fn exec_with_input(
    adb: &Adb,
    t: &Transport,
    cmd: &[u8],
    ctl: &Ctl,
    input: &mut dyn Read,
    size: u64,
    progress: &mut dyn FnMut(u64),
) -> Result<Vec<u8>> {
    let mut c = open_exec(adb, t, cmd, ctl)?;
    let mut sent = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    while sent < size {
        let want = ((size - sent) as usize).min(buf.len());
        let n = input
            .read(&mut buf[..want])
            .map_err(|e| AdbError::Io(format!("reading the input: {e}")))?;
        if n == 0 {
            return Err(AdbError::Io("the input ended early".into()));
        }
        c.write_all(&buf[..n])?;
        sent += n as u64;
        // (never the whole before the phone's answer: the last bytes are
        // still on the wire, and the installer has not said yes - review
        // net-6 R6-7)
        progress(sent.min(size.saturating_sub(1)));
    }
    // (the input must not be longer than said: the command would read it as
    // the next thing)
    let mut extra = [0u8; 1];
    if input.read(&mut extra).map(|n| n > 0).unwrap_or(false) {
        return Err(AdbError::Io("the input grew while it was sent".into()));
    }
    let out = c.read_to_end(64 * 1024, "the command's answer")?;
    progress(size);
    Ok(out)
}

fn open_exec(adb: &Adb, t: &Transport, cmd: &[u8], ctl: &Ctl) -> Result<Conn> {
    let mut service = b"exec:".to_vec();
    service.extend_from_slice(cmd);
    adb.open(t, &service, ctl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote(b"a b"), b"'a b'");
        assert_eq!(quote(b"it's"), b"'it'\\''s'");
        assert_eq!(quote(b""), b"''");
    }

    #[test]
    fn markers_differ() {
        let a = marker();
        let b = marker();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn find_last_from_the_end() {
        assert_eq!(find_last(b"xAyA", b"A"), Some(3));
        assert_eq!(find_last(b"x", b"xy"), None);
    }
}
