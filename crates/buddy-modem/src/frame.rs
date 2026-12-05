//! One AT command at a time over a [`Link`], by the research tool's rules
//! (pixel-at-tool `src/session.cpp`, `src/response.cpp`):
//!
//! - the command is checked (not empty, no NUL, CR, LF, Ctrl-Z or ESC) and
//!   sent with a carriage return;
//! - the answer ends at its final result code - `OK`, `ERROR`,
//!   `+CME ERROR`, `+CMS ERROR`, `NO CARRIER`, `BUSY`, `NO ANSWER`,
//!   `NO DIALTONE`, `CONNECT` - or, for `AT+CMGS`/`AT+CMGW`, at the `> `
//!   prompt;
//! - a total deadline and, once data came, an idle one: an answer without a
//!   final code is kept and marked incomplete, never dropped;
//! - empty reads are not the end of the link; the answer is capped;
//! - only one command is in flight: the session is owned by one worker.
//!
//! This program adds: unsolicited result codes (`RING`, `+CMTI:`, a
//! `+CREG:` during another command, ...) are kept apart from the answer,
//! and what arrives between commands is read as such.

use std::collections::VecDeque;
use std::fmt;
use std::time::{Duration, Instant};

use crate::link::{Link, LinkError};

/// How an answer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// `ERROR`, `+CME ERROR`, `+CMS ERROR`, `NO CARRIER`, `BUSY`, ...
    Error,
    Connect,
    /// The `> ` prompt for a message body.
    Prompt,
    /// Nothing came before the deadline.
    Timeout,
    /// Data came, but no final result code.
    Incomplete,
    /// The command was not sent: it is not a single command line.
    Invalid,
    /// The link failed.
    Io,
    /// Stopped by the user.
    Cancelled,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Error => "error",
            Status::Connect => "connect",
            Status::Prompt => "prompt",
            Status::Timeout => "timeout",
            Status::Incomplete => "incomplete",
            Status::Invalid => "invalid-command",
            Status::Io => "io-error",
            Status::Cancelled => "cancelled",
        }
    }
}

/// One command's answer.
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    pub command: String,
    pub status: Status,
    /// The answer's lines (no echo, no final code, no unsolicited codes).
    pub lines: Vec<String>,
    /// The final result code as it came (`OK`, `+CME ERROR: 10`).
    pub terminal: String,
    /// The modem echoed the command.
    pub echo: bool,
    /// Unsolicited result codes that came during the command.
    pub urcs: Vec<String>,
    /// The bytes as they came (capped).
    pub raw: Vec<u8>,
    /// What went wrong (link errors, the meaning of a CME/CMS code).
    pub detail: Option<String>,
    pub elapsed: Duration,
}

// (an answer may carry an IMEI or an IMSI: never in a debug print)
impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Response({}, {}, {} line(s), {} byte(s))",
            crate::risk::name_of(&self.command),
            self.status.name(),
            self.lines.len(),
            self.raw.len()
        )
    }
}

impl Response {
    fn new(command: &str) -> Response {
        Response {
            command: command.to_owned(),
            status: Status::Incomplete,
            lines: Vec::new(),
            terminal: String::new(),
            echo: false,
            urcs: Vec::new(),
            raw: Vec::new(),
            detail: None,
            elapsed: Duration::ZERO,
        }
    }

    /// A response for a command that was never sent.
    pub fn not_sent(command: &str, status: Status, why: &str) -> Response {
        let mut r = Response::new(command);
        r.status = status;
        r.detail = Some(why.to_owned());
        r
    }

    pub fn ok(&self) -> bool {
        self.status == Status::Ok
    }

    /// The lines that start with `prefix` (e.g. "+CSQ:"), what follows it.
    pub fn values(&self, prefix: &str) -> Vec<&str> {
        self.lines
            .iter()
            .filter_map(|l| l.trim().strip_prefix(prefix))
            .map(str::trim)
            .collect()
    }
}

/// Limits of one command.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The whole answer must be there by then.
    pub timeout: Duration,
    /// After data came: this long without more ends an answer that has no
    /// final code (marked incomplete).
    pub idle: Duration,
    /// The most bytes kept.
    pub max_bytes: usize,
}

impl Default for Options {
    fn default() -> Self {
        // (the research tool's defaults)
        Options {
            timeout: Duration::from_millis(5000),
            idle: Duration::from_millis(350),
            max_bytes: 1024 * 1024,
        }
    }
}

impl Options {
    /// For commands the modem takes long over (a network scan).
    pub fn slow() -> Options {
        Options {
            timeout: Duration::from_secs(180),
            idle: Duration::from_secs(60),
            ..Options::default()
        }
    }
}

/// The longest command line sent.
pub const MAX_COMMAND: usize = 2048;
/// The most unsolicited codes kept between two reads of them.
pub const MAX_URCS: usize = 512;
/// The longest wait of one read: cancel is looked at this often.
const SLICE: Duration = Duration::from_millis(100);

/// Why a command line is not sent, or None.
pub fn check_command(command: &str) -> Option<&'static str> {
    if command.trim().is_empty() {
        return Some("an empty command");
    }
    if command.len() > MAX_COMMAND {
        return Some("the command is too long");
    }
    // (review 0.2.0 security M1) every control character: V.250 has the
    // modem ignore C0 characters in a line and edit with backspace (S5), so
    // `AT+GOOGSETN\x01V` or `AT+GOOGSETNX\x08V` is a command the checks
    // would not see by its name. A message body has its own rule.
    // (confirmation review M1) V.250 5.1: the modem reads the low seven
    // bits of every byte only - U+0088 (C2 88) is 'B' and backspace to it.
    // So the bytes are looked at as the modem reads them.
    if command.bytes().any(|b| {
        let c = b & 0x7f;
        c < 0x20 || c == 0x7f
    }) {
        return Some(
            "a command is one line of printable characters: no control characters (tab, backspace, NUL, CR, LF, Ctrl-Z, ESC, DEL), also none a non-ASCII character becomes for the modem",
        );
    }
    // non-ASCII only inside a quoted string, and never one that the modem
    // reads as the quote's end (quotes as the modem sees them)
    let mut quoted = false;
    for b in command.bytes() {
        if b >= 0x80 && (!quoted || b & 0x7f == b'"') {
            return Some(
                "a command has non-ASCII characters only inside a quoted string: the modem reads seven bits of each byte",
            );
        }
        if b == b'"' {
            quoted = !quoted;
        }
    }
    None
}

/// Why a message body is not sent, or None: one line (no NUL, CR or LF),
/// and no byte the modem reads (its low seven bits) as Ctrl-Z (the body's
/// end) or ESC (cancel) - U+009A is C2 9A, 'B' and Ctrl-Z to a 7-bit
/// modem, which would end the message early and make the rest a command
/// line (confirmation review M1). Text with such characters goes in PDU
/// mode (hex) or with `AT+CSCS="UCS2"`.
pub fn check_body(body: &str) -> Option<&'static str> {
    body.bytes()
        .any(|b| matches!(b, 0 | b'\r' | b'\n') || matches!(b & 0x7f, 0x1a | 0x1b))
        .then_some("the body is one line, without a character the modem reads as its end (Ctrl-Z) or as cancel (ESC) - such text goes in PDU mode or as UCS2 hex")
}

/// Whether the line after `header` (an unsolicited code) is its body: a
/// message's text or PDU after `+CMT:` and `+CBM:` (text and PDU mode),
/// and after `+CDS:` in PDU mode (`+CDS: <length>`; in text mode a status
/// report is one line). That body is shown and exported marked with
/// [`crate::mask::BODY_MARK`], so privacy mode and a masked export hide it
/// (review 0.2.0 privacy L2).
pub fn body_follows(header: &str) -> bool {
    let u = header.trim().to_ascii_uppercase();
    if u.starts_with("+CMT:") || u.starts_with("+CBM:") {
        return true;
    }
    if let Some(rest) = u.strip_prefix("+CDS:") {
        let rest = rest.trim();
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// Whether a line is a final result code.
pub fn final_code(line: &str) -> Option<Status> {
    let u = line.trim().to_ascii_uppercase();
    match u.as_str() {
        "OK" => Some(Status::Ok),
        "ERROR" | "NO CARRIER" | "NO ANSWER" | "BUSY" | "NO DIALTONE" | "NO DIAL TONE" => {
            Some(Status::Error)
        }
        "CONNECT" => Some(Status::Connect),
        _ if u.starts_with("+CME ERROR") || u.starts_with("+CMS ERROR") => Some(Status::Error),
        _ if u.starts_with("CONNECT ") => Some(Status::Connect),
        _ => None,
    }
}

/// Prefixes of unsolicited result codes.
const URCS: &[&str] = &[
    "RING",
    "+CRING:",
    "+CLIP:",
    "+CCWA:",
    "+CMTI:",
    "+CMT:",
    "+CDS:",
    "+CDSI:",
    "+CBM:",
    "+CBMI:",
    "+CGEV:",
    "+CIEV:",
    "+CREG:",
    "+CGREG:",
    "+CEREG:",
    "+C5GREG:",
    "+CUSD:",
    "+CTZV:",
    "+CTZE:",
    "+CTZEU:",
    "+CPIN:",
    "+CSSI:",
    "+CSSU:",
    "+PACSP",
    "^RSSI:",
    "^HCSQ:",
    "^MODE:",
    "^SYSSTART",
    "^BOOT:",
    "^SIMST:",
    "+QIND:",
    "+QUSIM:",
    "+QSIMSTAT:",
    "+ECSQ:",
    "+EREG:",
    "+EGREG:",
    "+ECELL:",
];

/// Whether `line`, arriving during `command`, is an unsolicited code
/// (a `+CREG:` during `AT+CREG?` is the answer, not one).
pub fn is_urc(line: &str, command: &str) -> bool {
    let l = line.trim().to_ascii_uppercase();
    let Some(p) = URCS.iter().find(|p| l.starts_with(*p)) else {
        return false;
    };
    let own = crate::risk::name_of(command);
    let stem = p.trim_end_matches(':');
    // AT+CREG answers +CREG:, AT^HCSQ answers ^HCSQ:
    !own.get(2..).is_some_and(|n| n.eq_ignore_ascii_case(stem))
}

/// Text of a line from the modem: bytes not UTF-8 as `\xNN`, controls
/// other than tab dropped, capped.
pub fn line_text(b: &[u8]) -> String {
    const MAX: usize = 64 * 1024;
    let b = &b[..b.len().min(MAX)];
    let mut out = String::with_capacity(b.len());
    for chunk in b.utf8_chunks() {
        for c in chunk.valid().chars() {
            if !c.is_control() || c == '\t' {
                out.push(c);
            }
        }
        for x in chunk.invalid() {
            out.push_str(&format!("\\x{x:02x}"));
        }
    }
    out
}

/// A session with one AT interpreter: one command at a time.
pub struct AtSession<L: Link> {
    link: L,
    /// Bytes read but not yet a whole line (between commands).
    pending: Vec<u8>,
    urcs: VecDeque<String>,
    /// The next line is a message's body ([`body_follows`]).
    body_next: bool,
}

impl<L: Link> AtSession<L> {
    pub fn new(link: L) -> AtSession<L> {
        AtSession {
            link,
            pending: Vec::new(),
            urcs: VecDeque::new(),
            body_next: false,
        }
    }

    /// With bytes that came before the session (the relay's first ones).
    pub fn with_pending(link: L, pending: Vec<u8>) -> AtSession<L> {
        let mut s = AtSession::new(link);
        s.pending = pending;
        s.take_urc_lines();
        s
    }

    pub fn link(&self) -> &L {
        &self.link
    }

    pub fn link_mut(&mut self) -> &mut L {
        &mut self.link
    }

    /// The unsolicited codes that came since the last call.
    pub fn take_urcs(&mut self) -> Vec<String> {
        self.urcs.drain(..).collect()
    }

    fn keep_urc(&mut self, line: String) {
        if self.urcs.len() >= MAX_URCS {
            self.urcs.pop_front();
        }
        self.urcs.push_back(line);
    }

    /// Whole lines of `pending` as unsolicited codes.
    fn take_urc_lines(&mut self) {
        while let Some(i) = self.pending.iter().position(|&b| b == b'\r' || b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=i).collect();
            let t = line_text(&line[..line.len() - 1]);
            let t = t.trim();
            if t.is_empty() {
                continue;
            }
            if self.body_next {
                self.body_next = false;
                self.keep_urc(format!("{}{t}", crate::mask::BODY_MARK));
                continue;
            }
            self.body_next = body_follows(t);
            self.keep_urc(t.to_owned());
        }
        if self.pending.len() > 64 * 1024 {
            self.pending.clear();
        }
    }

    /// Reads what arrives within `wait` between commands (unsolicited
    /// codes): Err when the link ended.
    pub fn poll(&mut self, wait: Duration) -> Result<(), LinkError> {
        let mut buf = [0u8; 4096];
        let n = self.link.read(&mut buf, wait)?;
        self.pending.extend_from_slice(&buf[..n]);
        self.take_urc_lines();
        Ok(())
    }

    /// Sends `command` and reads its answer. `stop` is asked every slice.
    pub fn execute(&mut self, command: &str, opts: &Options, stop: &dyn Fn() -> bool) -> Response {
        self.exchange(command, None, opts, stop)
    }

    /// `AT+CMGS=<n>` / `AT+CMGW=<n>`: the command, then at its `> ` prompt
    /// `body` and Ctrl-Z, then the final answer. Escape (no body) when the
    /// prompt does not come.
    pub fn execute_with_body(
        &mut self,
        command: &str,
        body: &str,
        opts: &Options,
        stop: &dyn Fn() -> bool,
    ) -> Response {
        if let Some(why) = check_body(body) {
            return Response::not_sent(command, Status::Invalid, why);
        }
        self.exchange(command, Some(body), opts, stop)
    }

    fn exchange(
        &mut self,
        command: &str,
        body: Option<&str>,
        opts: &Options,
        stop: &dyn Fn() -> bool,
    ) -> Response {
        let start = Instant::now();
        let mut r = Response::new(command);
        if let Some(why) = check_command(command) {
            r.status = Status::Invalid;
            r.detail = Some(why.into());
            return r;
        }
        // (the hard limits, the last time before a byte is written: no
        // caller - a new view, a test, a user's catalog - gets past them)
        if let Some(why) = crate::risk::not_offered(command) {
            r.status = Status::Invalid;
            r.detail = Some(format!("not offered: {why}"));
            return r;
        }
        // what came before belongs to no command
        if let Err(e) = self.poll(Duration::ZERO) {
            return self.failed(r, e, start);
        }
        if !self.pending.is_empty() {
            let t = line_text(&self.pending);
            self.pending.clear();
            if !t.trim().is_empty() {
                self.keep_urc(t.trim().to_owned());
            }
        }
        let mut line = command.as_bytes().to_vec();
        line.push(b'\r');
        if let Err(e) = self.link.write_all(&line, opts.timeout) {
            return self.failed(r, e, start);
        }
        let mut body = body;
        let mut buf = vec![0u8; 8192];
        let mut cur: Vec<u8> = Vec::new();
        let mut last_data: Option<Instant> = None;
        let mut first_line = true;
        // (where a message body goes: beside its header)
        let mut body_in_lines = false;
        loop {
            if stop() {
                r.status = Status::Cancelled;
                break;
            }
            let now = Instant::now();
            let total = now - start;
            if total >= opts.timeout {
                r.status = if last_data.is_some() {
                    Status::Incomplete
                } else {
                    Status::Timeout
                };
                break;
            }
            if let Some(t) = last_data
                && now - t >= opts.idle
            {
                // a last line without its line end may be the final code
                if let Some(st) = final_code(&line_text(&cur)) {
                    r.terminal = line_text(&cur).trim().to_owned();
                    r.status = st;
                    cur.clear();
                } else {
                    r.status = Status::Incomplete;
                }
                break;
            }
            let wait = SLICE.min(opts.timeout - total);
            let n = match self.link.read(&mut buf, wait) {
                Ok(n) => n,
                Err(e) => return self.failed(r, e, start),
            };
            if n == 0 {
                continue;
            }
            last_data = Some(Instant::now());
            let room = opts.max_bytes.saturating_sub(r.raw.len());
            r.raw.extend_from_slice(&buf[..n.min(room)]);
            let mut done = false;
            let mut i = 0;
            while i < n {
                let b = buf[i];
                i += 1;
                if b != b'\r' && b != b'\n' {
                    if cur.len() < 64 * 1024 {
                        cur.push(b);
                    }
                    // the message prompt has no line end
                    if body.is_some() && cur == b"> " {
                        cur.clear();
                        let text = body.take().unwrap_or_default();
                        let mut out = text.as_bytes().to_vec();
                        out.push(0x1a);
                        if let Err(e) = self.link.write_all(&out, opts.timeout) {
                            return self.failed(r, e, start);
                        }
                    }
                    continue;
                }
                let text = line_text(&cur);
                cur.clear();
                let t = text.trim();
                if t.is_empty() {
                    continue;
                }
                if self.body_next {
                    // (a message's body, whatever it says - even "OK")
                    self.body_next = false;
                    let m = format!("{}{t}", crate::mask::BODY_MARK);
                    if body_in_lines {
                        r.lines.push(m);
                    } else {
                        r.urcs.push(m);
                    }
                    continue;
                }
                if first_line && t.eq_ignore_ascii_case(command.trim()) {
                    r.echo = true;
                    first_line = false;
                    continue;
                }
                first_line = false;
                if let Some(st) = final_code(t) {
                    r.terminal = t.to_owned();
                    r.status = st;
                    done = true;
                    break;
                }
                self.body_next = body_follows(t);
                if is_urc(t, command) {
                    body_in_lines = false;
                    r.urcs.push(t.to_owned());
                    if r.urcs.len() > MAX_URCS {
                        r.urcs.remove(0);
                    }
                } else if r.lines.len() < 100_000 {
                    body_in_lines = true;
                    r.lines.push(t.to_owned());
                }
            }
            if done {
                // what came after the final code: the next unsolicited ones
                self.pending.extend_from_slice(&cur);
                self.pending.extend_from_slice(&buf[i..n]);
                self.take_urc_lines();
                break;
            }
            if body.is_some() && cur.as_slice() == b">" {
                // ("> " may come split: wait for its space)
                continue;
            }
            if r.raw.len() >= opts.max_bytes {
                r.status = Status::Incomplete;
                r.detail = Some("the answer is larger than the limit".into());
                break;
            }
        }
        if body.is_some() && r.status == Status::Incomplete {
            // no prompt: leave the message mode without a message
            let _ = self.link.write_all(&[0x1b], Duration::from_secs(1));
            r.detail = Some("the modem did not ask for the message (no > prompt)".into());
        }
        if r.status == Status::Error {
            r.detail = error_meaning(&r.terminal).map(str::to_owned);
        }
        r.elapsed = start.elapsed();
        r
    }

    fn failed(&mut self, mut r: Response, e: LinkError, start: Instant) -> Response {
        r.status = if e == LinkError::Cancelled {
            Status::Cancelled
        } else {
            Status::Io
        };
        r.detail = Some(e.to_string());
        r.elapsed = start.elapsed();
        r
    }
}

/// What a `+CME ERROR` / `+CMS ERROR` code means (27.007 9.2, 27.005 3.2.5),
/// for the common ones.
pub fn error_meaning(terminal: &str) -> Option<&'static str> {
    let u = terminal.trim().to_ascii_uppercase();
    let (cms, rest) = match u.strip_prefix("+CME ERROR:") {
        Some(r) => (false, r),
        None => (true, u.strip_prefix("+CMS ERROR:")?),
    };
    let code: u32 = rest.trim().parse().ok()?;
    Some(match (cms, code) {
        (false, 0) => "phone failure",
        (false, 1) => "no connection to phone",
        (false, 3) => "operation not allowed",
        (false, 4) => "operation not supported",
        (false, 5) => "PH-SIM PIN required",
        (false, 10) => "SIM not inserted",
        (false, 11) => "SIM PIN required",
        (false, 12) => "SIM PUK required",
        (false, 13) => "SIM failure",
        (false, 14) => "SIM busy",
        (false, 15) => "SIM wrong",
        (false, 16) => "incorrect password",
        (false, 20) => "memory full",
        (false, 21) => "invalid index",
        (false, 22) => "not found",
        (false, 23) => "memory failure",
        (false, 24) => "text string too long",
        (false, 30) => "no network service",
        (false, 31) => "network timeout",
        (false, 32) => "network not allowed - emergency calls only",
        (false, 50) => "incorrect parameters",
        (false, 100) => "unknown",
        (true, 300) => "ME failure",
        (true, 301) => "SMS service of ME reserved",
        (true, 302) => "operation not allowed",
        (true, 303) => "operation not supported",
        (true, 304) => "invalid PDU mode parameter",
        (true, 305) => "invalid text mode parameter",
        (true, 310) => "SIM not inserted",
        (true, 311) => "SIM PIN required",
        (true, 313) => "SIM failure",
        (true, 314) => "SIM busy",
        (true, 320) => "memory failure",
        (true, 321) => "invalid memory index",
        (true, 322) => "memory full",
        (true, 330) => "SMSC address unknown",
        (true, 331) => "no network service",
        (true, 332) => "network timeout",
        (true, 500) => "unknown error",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::MemLink;

    fn session(pieces: &[&[u8]]) -> AtSession<MemLink> {
        let mut l = MemLink::default();
        for p in pieces {
            l.incoming.push_back(p.to_vec());
        }
        AtSession::new(l)
    }

    fn fast() -> Options {
        Options {
            timeout: Duration::from_millis(400),
            idle: Duration::from_millis(60),
            max_bytes: 1 << 20,
        }
    }

    #[test]
    fn an_answer_ends_at_its_final_code() {
        // (the research tool's test vectors: CRLF, and CR only)
        let mut s = session(&[b"\r\n+CSQ: 18,99\r\n\r\nOK\r\n"]);
        let r = s.execute("AT+CSQ", &fast(), &|| false);
        assert_eq!(r.status, Status::Ok);
        assert_eq!(r.lines, vec!["+CSQ: 18,99"]);
        assert_eq!(r.values("+CSQ:"), vec!["18,99"]);
        assert_eq!(s.link().written, b"AT+CSQ\r");
        let mut s = session(&[b"+CSQ: 15,99\rOK\r"]);
        let r = s.execute("AT+CSQ", &fast(), &|| false);
        assert_eq!(r.status, Status::Ok);
        assert_eq!(r.lines, vec!["+CSQ: 15,99"]);
    }

    /// The hard limits at the transport: a refused command never reaches
    /// the link, with or without a body.
    #[test]
    fn a_refused_command_is_never_written() {
        for c in [
            "AT+GOOGSETNV=\"CAL.Common.Imei\",\"1\"",
            "AT+GOOGSETNV?",
            "ATE0+GOOGSETNV=1",
            "AT+GOOGSETFTM=1",
            "AT + GOOGSETFTM = 1",
            "AT+EGMR=1,7,\"1\"",
            "AT^PHYNUM=IMEI,1",
        ] {
            let mut s = session(&[b"\r\nOK\r\n"]);
            let r = s.execute(c, &fast(), &|| false);
            assert_eq!(r.status, Status::Invalid, "{c}");
            assert!(r.detail.unwrap().starts_with("not offered"), "{c}");
            let r = s.execute_with_body(c, "00", &fast(), &|| false);
            assert_eq!(r.status, Status::Invalid, "{c}");
            assert!(s.link().written.is_empty(), "{c} was written");
        }
        let mut s = session(&[b"\r\n+GOOGSETFTM: 0\r\nOK\r\n"]);
        assert_eq!(
            s.execute("AT+GOOGSETFTM?", &fast(), &|| false).status,
            Status::Ok
        );
    }

    #[test]
    fn answers_split_across_reads_echo_and_errors() {
        let mut s = session(&[b"AT+CGMI\r\r\n", b"Goo", b"gle\r", b"\nOK", b"\r\n"]);
        let r = s.execute("AT+CGMI", &fast(), &|| false);
        assert!(r.echo);
        assert_eq!(r.lines, vec!["Google"]);
        assert_eq!(r.status, Status::Ok);
        let mut s = session(&[b"\r\n+CME ERROR: 10\r\n"]);
        let r = s.execute("AT+CIMI", &fast(), &|| false);
        assert_eq!(r.status, Status::Error);
        assert_eq!(r.terminal, "+CME ERROR: 10");
        assert_eq!(r.detail.as_deref(), Some("SIM not inserted"));
        let mut s = session(&[b"\r\nERROR\r\n"]);
        assert_eq!(s.execute("AT+X", &fast(), &|| false).status, Status::Error);
    }

    #[test]
    fn silence_is_a_timeout_and_no_final_code_is_incomplete() {
        let mut s = session(&[]);
        let t = Instant::now();
        let r = s.execute("AT", &fast(), &|| false);
        assert_eq!(r.status, Status::Timeout);
        assert!(t.elapsed() < Duration::from_secs(2));
        let mut s = session(&[b"\r\n+GOOGX: 1\r\n"]);
        let r = s.execute("AT+GOOGX", &fast(), &|| false);
        assert_eq!(r.status, Status::Incomplete);
        assert_eq!(r.lines, vec!["+GOOGX: 1"], "kept, not dropped");
    }

    #[test]
    fn unsolicited_codes_are_kept_apart() {
        let mut s = session(&[b"\r\n+CSQ: 20,99\r\n+CREG: 1\r\nOK\r\nRING\r\n"]);
        s.link_mut()
            .before
            .push_back(b"\r\n+CMTI: \"SM\",3\r\n".to_vec());
        // (the first read is before the command: an unsolicited one)
        s.poll(Duration::ZERO).unwrap();
        let r = s.execute("AT+CSQ", &fast(), &|| false);
        assert_eq!(r.lines, vec!["+CSQ: 20,99"]);
        assert_eq!(r.urcs, vec!["+CREG: 1"]);
        assert_eq!(s.take_urcs(), vec!["+CMTI: \"SM\",3", "RING"]);
        // the command's own prefix is its answer
        let mut s = session(&[b"\r\n+CREG: 2,1,\"00C3\",\"0000A1B2\",7\r\n\r\nOK\r\n"]);
        let r = s.execute("AT+CREG?", &fast(), &|| false);
        assert_eq!(r.lines.len(), 1);
        assert!(r.urcs.is_empty());
    }

    #[test]
    fn commands_are_one_line() {
        let mut s = session(&[]);
        for bad in ["", "AT\rAT+CFUN=0", "AT\n", "AT+CMGS=\"1\"\x1a", "AT\x1b"] {
            let r = s.execute(bad, &fast(), &|| false);
            assert_eq!(r.status, Status::Invalid, "{bad:?}");
        }
        assert!(s.link().written.is_empty(), "nothing invalid was sent");
    }

    #[test]
    fn a_message_goes_after_the_prompt() {
        let mut s = session(&[b"\r\n> ", b"\r\n+CMGS: 7\r\n\r\nOK\r\n"]);
        let r = s.execute_with_body("AT+CMGS=17", "0011000B9194...", &fast(), &|| false);
        assert_eq!(r.status, Status::Ok);
        assert_eq!(r.values("+CMGS:"), vec!["7"]);
        assert!(s.link().written.ends_with(b"0011000B9194...\x1a"));
        // no prompt: escaped, nothing sent as a message
        let mut s = session(&[b"\r\n"]);
        let r = s.execute_with_body("AT+CMGS=17", "00", &fast(), &|| false);
        assert_ne!(r.status, Status::Ok);
        assert_eq!(s.link().written, b"AT+CMGS=17\r\x1b");
    }

    #[test]
    fn an_ended_link_and_cancel() {
        let l = MemLink {
            closed: true,
            ..Default::default()
        };
        let mut s = AtSession::new(l);
        assert_eq!(s.execute("AT", &fast(), &|| false).status, Status::Io);
        let mut s = session(&[]);
        assert_eq!(s.execute("AT", &fast(), &|| true).status, Status::Cancelled);
    }

    #[test]
    fn hostile_bytes_and_size() {
        let mut big = vec![b'A'; 3 << 20];
        big.extend_from_slice(b"\r\nOK\r\n");
        let mut s = session(&[&big[..], b"\xff\xfe\x00\x07x\r\nOK\r\n"]);
        let o = Options {
            max_bytes: 1 << 20,
            ..fast()
        };
        let r = s.execute("AT+X", &o, &|| false);
        assert!(r.raw.len() <= 1 << 20);
        assert_eq!(line_text(b"\xffa\x07\tb"), "\\xffa\tb");
        assert!(format!("{r:?}").starts_with("Response(AT+X"));
    }

    #[test]
    fn a_response_debug_print_has_no_content() {
        let mut s = session(&[b"\r\n356938035643809\r\n\r\nOK\r\n"]);
        let r = s.execute("AT+CGSN", &fast(), &|| false);
        assert_eq!(r.lines, vec!["356938035643809"]);
        assert!(!format!("{r:?}").contains("3569"));
    }
}
