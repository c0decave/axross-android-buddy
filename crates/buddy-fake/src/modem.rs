//! The fake phone's modem: what answers behind the buddy's relay to
//! `/dev/umts_router` (`exec:su -c '<relay>'`, buddy_modem::phone). It
//! plays the relay's own part - its ready line, or "nodev", "busy",
//! "noopen" - then the AT interpreter: one command per CR, scripted
//! answers (errors, silence for a timeout, a slow answer, the `> ` prompt
//! of `AT+CMGS`, a hang-up), unsolicited codes between commands, and an
//! echo when asked for.

use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{Peer, Slot};

/// What the modem answers to one command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// These bytes.
    Send(Vec<u8>),
    /// Nothing (the buddy's deadline ends it).
    Silent,
    /// These bytes after this many ms.
    After(u64, Vec<u8>),
    /// The `> ` prompt; after the body and Ctrl-Z, these bytes.
    Prompt(Vec<u8>),
    /// The relay ends (the channel or the connection is lost).
    Hangup,
}

impl Reply {
    /// `\r\n<line>\r\n` for each line, then `\r\nOK\r\n`.
    pub fn ok(lines: &[&str]) -> Reply {
        let mut b = Vec::new();
        for l in lines {
            b.extend_from_slice(format!("\r\n{l}\r\n").as_bytes());
        }
        b.extend_from_slice(b"\r\nOK\r\n");
        Reply::Send(b)
    }

    pub fn error(code: &str) -> Reply {
        Reply::Send(format!("\r\n{code}\r\n").into_bytes())
    }
}

/// The modem of a fake phone.
#[derive(Clone, Debug)]
pub struct FakeModem {
    /// Answers by command (compared case-insensitively, as sent).
    pub answers: Vec<(String, Reply)>,
    /// For any other command.
    pub default: Reply,
    /// The command line comes back before its answer (ATE1).
    pub echo: bool,
    /// The relay finds no channel / another reader / no access.
    pub no_channel: bool,
    pub busy: bool,
    pub no_access: bool,
    /// An unsolicited code sent every this many ms between commands.
    pub urc: Option<(u64, String)>,
    /// The command lines that came, in order (and message bodies).
    pub received: Arc<Mutex<Vec<String>>>,
    /// Relays started.
    pub relays: Arc<AtomicUsize>,
}

/// An IMEI that passes Luhn (a test value, no real phone's).
pub const IMEI: &str = "356938035643809";
/// A test IMSI (MCC 001, MNC 01: the test network).
pub const IMSI: &str = "001010123456789";
/// A test ICCID.
pub const ICCID: &str = "8900101234567890123F";

impl FakeModem {
    /// A Pixel's modem with the answers the research docs give.
    pub fn pixel() -> FakeModem {
        let sha = "3b4c".repeat(16);
        FakeModem {
            answers: vec![
                ("AT".into(), Reply::ok(&[])),
                ("AT+CGMI".into(), Reply::ok(&["Google"])),
                ("AT+CGMM".into(), Reply::ok(&["g5300q"])),
                (
                    "AT+CGMR".into(),
                    Reply::ok(&["g5300q-241205-250127-B-12973597"]),
                ),
                ("AT+CSQ".into(), Reply::ok(&["+CSQ: 18,99"])),
                ("AT+CESQ".into(), Reply::ok(&["+CESQ: 99,99,255,255,20,44"])),
                (
                    "AT+COPS?".into(),
                    Reply::ok(&["+COPS: 0,0,\"Test Network\",7"]),
                ),
                (
                    "AT+CEREG?".into(),
                    Reply::ok(&["+CEREG: 2,1,\"00C3\",\"0000A1B2\",7"]),
                ),
                (
                    "AT+CREG?".into(),
                    Reply::ok(&["+CREG: 2,1,\"00C3\",\"0000A1B2\",7"]),
                ),
                ("AT+CPIN?".into(), Reply::ok(&["+CPIN: READY"])),
                ("AT+CGSN".into(), Reply::ok(&[IMEI])),
                ("AT+GSN".into(), Reply::ok(&[IMEI])),
                ("AT+CIMI".into(), Reply::ok(&[IMSI])),
                (
                    "AT+ICCID?".into(),
                    Reply::ok(&[&format!("+ICCID: {ICCID}")]),
                ),
                (
                    "AT+GOOGGETIMEISHA".into(),
                    Reply::ok(&[&format!("+GOOGGETIMEISHA:{sha}")]),
                ),
                (
                    "AT+GOOGVERIFYIMEISHA".into(),
                    Reply::ok(&["+GOOGVERIFYIMEISHA: IMEI SHA verified passed"]),
                ),
                ("AT+CFUN?".into(), Reply::ok(&["+CFUN: 1"])),
                ("AT+CFUN=0".into(), Reply::ok(&[])),
                ("AT+CIMI=X".into(), Reply::error("+CME ERROR: 10")),
                (
                    "AT+GOOGSLOW".into(),
                    Reply::After(300, b"\r\nSLOW\r\n\r\nOK\r\n".to_vec()),
                ),
                ("AT+GOOGSILENT".into(), Reply::Silent),
                ("AT+GOOGHANGUP".into(), Reply::Hangup),
                ("AT+NVFLUSH".into(), Reply::ok(&[])),
                ("AT+CMGF=0".into(), Reply::ok(&[])),
                (
                    "AT+CMGS".into(),
                    Reply::Prompt(b"\r\n+CMGS: 7\r\n\r\nOK\r\n".to_vec()),
                ),
            ],
            default: Reply::error("ERROR"),
            echo: false,
            no_channel: false,
            busy: false,
            no_access: false,
            urc: None,
            received: Default::default(),
            relays: Default::default(),
        }
    }

    /// Adds or replaces an answer.
    pub fn answer(mut self, command: &str, r: Reply) -> FakeModem {
        self.answers
            .retain(|(c, _)| !c.eq_ignore_ascii_case(command));
        self.answers.push((command.to_owned(), r));
        self
    }

    /// What the modem got, in order.
    pub fn got(&self) -> Vec<String> {
        self.received.lock().unwrap().clone()
    }

    fn reply_for(&self, command: &str) -> Reply {
        if let Some((_, r)) = self
            .answers
            .iter()
            .find(|(c, _)| c.eq_ignore_ascii_case(command))
        {
            return r.clone();
        }
        // AT+CMGS=<n>: the message prompt
        let u = command.to_ascii_uppercase();
        if let Some((_, r)) = self.answers.iter().find(|(c, r)| {
            matches!(r, Reply::Prompt(_)) && u.starts_with(&format!("{}=", c.to_ascii_uppercase()))
        }) {
            return r.clone();
        }
        self.default.clone()
    }
}

/// Whether an `exec:` command is the buddy's relay.
pub(crate) fn is_relay(cmd: &[u8]) -> bool {
    cmd.windows(b"/dev/umts_router".len())
        .any(|w| w == b"/dev/umts_router")
        && cmd.windows(b"BUDDY-AT".len()).any(|w| w == b"BUDDY-AT")
}

fn token(cmd: &[u8]) -> String {
    let s = String::from_utf8_lossy(cmd);
    s.split("t=")
        .nth(1)
        .map(|r| r.chars().take_while(char::is_ascii_alphanumeric).collect())
        .unwrap_or_default()
}

/// Serves the relay on `peer` (an `exec:` stream).
pub(crate) fn serve(peer: &mut Peer, slot: &Slot, cmd: &[u8]) -> io::Result<()> {
    let (modem, su) = {
        let p = slot.phone.lock().unwrap();
        (p.modem.clone(), p.su)
    };
    let via_su = cmd.starts_with(b"su ");
    if via_su && !su {
        peer.send(b"/system/bin/sh: su: not found\n")?;
        return Ok(());
    }
    let Some(m) = modem else {
        peer.send(b"BUDDY-AT x nodev\n")?;
        return Ok(());
    };
    let t = token(cmd);
    m.relays.fetch_add(1, Ordering::SeqCst);
    let word = if m.no_channel {
        "nodev"
    } else if m.busy {
        "busy"
    } else if m.no_access {
        "noopen"
    } else {
        "ready"
    };
    peer.send(format!("BUDDY-AT {t} {word}\n").as_bytes())?;
    if word != "ready" {
        return Ok(());
    }
    buddy_adb::conn::timeout_set(
        peer.stream
            .set_read_timeout(Some(Duration::from_millis(20))),
    )?;
    let mut line: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    let mut last_urc = Instant::now();
    // (a message body after the prompt: what to send after its Ctrl-Z)
    let mut body: Option<(Vec<u8>, Vec<u8>)> = None;
    loop {
        let n = match peer.stream.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                0
            }
            Err(e) => return Err(e),
        };
        for &b in &buf[..n] {
            if let Some((text, after)) = &mut body {
                match b {
                    0x1a => {
                        m.received
                            .lock()
                            .unwrap()
                            .push(format!("<body {}>", String::from_utf8_lossy(text)));
                        let after = after.clone();
                        body = None;
                        peer.send(&after)?;
                    }
                    0x1b => body = None,
                    _ => text.push(b),
                }
                continue;
            }
            if b == 0x1b {
                // (escape out of a message: nothing)
                line.clear();
                continue;
            }
            if b != b'\r' {
                if b != b'\n' && line.len() < 4096 {
                    line.push(b);
                }
                continue;
            }
            let command = String::from_utf8_lossy(&line).trim().to_owned();
            line.clear();
            if command.is_empty() {
                continue;
            }
            m.received.lock().unwrap().push(command.clone());
            if m.echo {
                peer.send(format!("{command}\r").as_bytes())?;
            }
            match m.reply_for(&command) {
                Reply::Send(b) => peer.send(&b)?,
                Reply::Silent => {}
                Reply::After(ms, b) => {
                    std::thread::sleep(Duration::from_millis(ms));
                    peer.send(&b)?;
                }
                Reply::Prompt(after) => {
                    peer.send(b"\r\n> ")?;
                    body = Some((Vec::new(), after));
                }
                Reply::Hangup => return Ok(()),
            }
        }
        if let Some((ms, text)) = &m.urc
            && body.is_none()
            && line.is_empty()
            && last_urc.elapsed() >= Duration::from_millis(*ms)
        {
            last_urc = Instant::now();
            peer.send(format!("\r\n{text}\r\n").as_bytes())?;
        }
    }
}
