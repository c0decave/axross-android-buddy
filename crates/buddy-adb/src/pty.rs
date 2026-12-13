//! Interactive shells with a PTY (docs/SHELL.md, section 1): the shell
//! protocol v2's `shell,v2,TERM=<term>,pty:<cmd>` with window-size packets
//! and the exit status, or - an adbd without `shell_v2`, or one that
//! refuses the v2 open - the legacy `shell:` service, which gives an empty
//! command a PTY of its own (no resize, no status).
//!
//! The session is one connection, split into a reader and a writer (two
//! handles, each with its own [`Ctl`]): the reader hands the output on as
//! it comes, the writer sends what is typed and the window's size.

use crate::conn::Conn;
use crate::ctl::Ctl;
use crate::devices::Transport;
use crate::error::{AdbError, Result};
use crate::host::{Adb, Features};
use crate::shell::{MAX_PACKET, id};

/// How a session talks to adbd.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    /// The shell protocol v2: packets, resize, the exit status.
    V2,
    /// The legacy `shell:` stream: raw bytes both ways.
    Legacy,
}

/// What to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtyRequest {
    /// `TERM` for the phone's side (`xterm-256color`): letters, digits and
    /// `-` only.
    pub term: String,
    /// The command (empty: the login shell). With [`Proto::Legacy`] a
    /// command has no PTY there, so it is typed as the first line instead
    /// ([`PtySession::first_line`]).
    pub command: Vec<u8>,
    pub rows: u16,
    pub cols: u16,
    /// The window's size in pixels (0 when not known).
    pub width_px: u16,
    pub height_px: u16,
    /// Use the legacy service even where v2 is there (tests, and a phone
    /// whose v2 PTY is broken).
    pub force_legacy: bool,
}

impl PtyRequest {
    pub fn new(command: &[u8], rows: u16, cols: u16) -> PtyRequest {
        PtyRequest {
            term: "xterm-256color".into(),
            command: command.to_vec(),
            rows,
            cols,
            width_px: 0,
            height_px: 0,
            force_legacy: false,
        }
    }
}

/// The longest command a PTY session is opened with.
pub const MAX_COMMAND: usize = 1024;

/// Whether `t` is a TERM value we send: 1..=32 letters, digits, `-`, `.`.
pub fn term_ok(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 32
        && t.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.')
}

/// The v2 service for `req`.
pub fn v2_service(req: &PtyRequest) -> Vec<u8> {
    let mut s = format!("shell,v2,TERM={},pty:", req.term).into_bytes();
    s.extend_from_slice(&req.command);
    s
}

/// A window-size packet's payload as adb's client sends it:
/// `"<rows>x<cols>,<x px>x<y px>"` and a NUL.
pub fn winsize_payload(rows: u16, cols: u16, w: u16, h: u16) -> Vec<u8> {
    let mut p = format!("{rows}x{cols},{w}x{h}").into_bytes();
    p.push(0);
    p
}

/// An open session, not yet split.
pub struct PtySession {
    conn: Conn,
    pub proto: Proto,
    /// Why the legacy service was taken (said in the tab), if it was.
    pub fallback: Option<String>,
    /// For [`Proto::Legacy`]: the command typed as the first line (the
    /// request's, and a newline), if any.
    pub first_line: Option<Vec<u8>>,
}

/// Opens a PTY session: v2 when the phone has it, else (or when the v2
/// open is refused) the legacy service.
pub fn open(
    adb: &Adb,
    t: &Transport,
    features: &Features,
    req: &PtyRequest,
    ctl: &Ctl,
) -> Result<PtySession> {
    if !term_ok(&req.term) {
        return Err(AdbError::Refused("not a TERM value".into()));
    }
    if req.command.len() > MAX_COMMAND || req.command.contains(&0) {
        return Err(AdbError::Refused(
            "the command is too long or has a NUL".into(),
        ));
    }
    let why = if features.shell_v2 && !req.force_legacy {
        match adb.open(t, &v2_service(req), ctl) {
            Ok(conn) => {
                let mut s = PtySession {
                    conn,
                    proto: Proto::V2,
                    fallback: None,
                    first_line: None,
                };
                // (the size first, as adb's own client does: the shell
                // starts with the window's size)
                s.conn.write_all(&packet(
                    id::WINDOW_SIZE,
                    &winsize_payload(req.rows, req.cols, req.width_px, req.height_px),
                ))?;
                return Ok(s);
            }
            Err(AdbError::Fail(m)) => {
                format!("this phone refused the PTY of the shell protocol v2 ({m})")
            }
            Err(e) => return Err(e),
        }
    } else if !features.shell_v2 {
        "this phone's adbd has no shell protocol v2 (Android before 7)".into()
    } else {
        "the legacy shell was asked for".into()
    };
    let conn = adb.open(t, b"shell:", ctl)?;
    let first_line = (!req.command.is_empty()).then(|| {
        let mut l = req.command.clone();
        l.push(b'\n');
        l
    });
    Ok(PtySession {
        conn,
        proto: Proto::Legacy,
        fallback: Some(why),
        first_line,
    })
}

fn packet(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(5 + data.len());
    m.push(kind);
    m.extend_from_slice(&(data.len() as u32).to_le_bytes());
    m.extend_from_slice(data);
    m
}

impl PtySession {
    /// The reader (under `read_ctl`) and the writer (under `write_ctl`):
    /// two handles on the one connection.
    pub fn split(self, read_ctl: Ctl, write_ctl: Ctl) -> Result<(PtyReader, PtyWriter)> {
        let writer = self.conn.try_clone(write_ctl)?;
        let mut reader = self.conn;
        reader.set_ctl(read_ctl);
        let mut w = PtyWriter {
            conn: writer,
            proto: self.proto,
        };
        if let Some(l) = &self.first_line {
            w.input(l)?;
        }
        Ok((
            PtyReader {
                conn: reader,
                proto: self.proto,
            },
            w,
        ))
    }
}

/// The session's output side.
pub struct PtyReader {
    conn: Conn,
    proto: Proto,
}

/// How a session ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The shell exited with this status (v2).
    Exit(i32),
    /// The stream ended without a status (legacy, where there is none).
    Closed,
}

impl PtyReader {
    /// Reads until the session ends, handing the output to `on_data` as it
    /// comes (false: stop - [`AdbError::Cancelled`]). With v2 the stderr
    /// packets (a PTY merges them; a phone may still send some) come the
    /// same way. An end without the exit packet is [`AdbError::Lost`].
    pub fn run(&mut self, on_data: &mut dyn FnMut(&[u8]) -> bool) -> Result<Ended> {
        match self.proto {
            Proto::V2 => self.run_v2(on_data),
            Proto::Legacy => {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let n = self.conn.read_some(&mut buf)?;
                    if n == 0 {
                        return Ok(Ended::Closed);
                    }
                    if !on_data(&buf[..n]) {
                        return Err(AdbError::Cancelled);
                    }
                }
            }
        }
    }

    fn run_v2(&mut self, on_data: &mut dyn FnMut(&[u8]) -> bool) -> Result<Ended> {
        let mut head = [0u8; 5];
        let mut data = Vec::new();
        loop {
            let n = self.conn.read_some(&mut head[..1])?;
            if n == 0 {
                return Err(lost());
            }
            self.conn.read_exact(&mut head[1..]).map_err(cut)?;
            let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
            if len > MAX_PACKET {
                return Err(AdbError::Protocol("a shell packet above 1 MiB".into()));
            }
            data.resize(len, 0);
            self.conn.read_exact(&mut data).map_err(cut)?;
            match head[0] {
                id::STDOUT | id::STDERR => {
                    if !data.is_empty() && !on_data(&data) {
                        return Err(AdbError::Cancelled);
                    }
                }
                id::EXIT => {
                    return data
                        .first()
                        .map(|&s| Ended::Exit(s as i32))
                        .ok_or_else(|| AdbError::Protocol("an empty exit packet".into()));
                }
                // (adbd sends no other packet to us; one is a protocol
                // break - never read as output)
                _ => return Err(AdbError::Protocol("an unknown shell packet".into())),
            }
        }
    }

    /// Ends the session from this side (the writer's handle too).
    pub fn shutdown(&self) {
        self.conn.shutdown();
    }
}

/// The session's input side.
pub struct PtyWriter {
    conn: Conn,
    proto: Proto,
}

/// The most of one stdin packet (adbd's buffer is larger; small packets
/// keep a paste from holding the line long).
pub const MAX_INPUT_PACKET: usize = 16 * 1024;

impl PtyWriter {
    pub fn proto(&self) -> Proto {
        self.proto
    }

    /// Typed bytes.
    pub fn input(&mut self, b: &[u8]) -> Result<()> {
        match self.proto {
            Proto::V2 => {
                for chunk in b.chunks(MAX_INPUT_PACKET) {
                    self.conn.write_all(&packet(id::STDIN, chunk))?;
                }
                Ok(())
            }
            Proto::Legacy => self.conn.write_all(b),
        }
    }

    /// The window's new size: sent with v2; Ok(false) where it cannot be
    /// (legacy).
    pub fn resize(&mut self, rows: u16, cols: u16, w: u16, h: u16) -> Result<bool> {
        match self.proto {
            Proto::V2 => {
                self.conn
                    .write_all(&packet(id::WINDOW_SIZE, &winsize_payload(rows, cols, w, h)))?;
                Ok(true)
            }
            Proto::Legacy => Ok(false),
        }
    }

    /// The end of the input (the shell sees its end, as on Ctrl+D at an
    /// empty line). Legacy: our side of the stream is shut.
    pub fn close_input(&mut self) -> Result<()> {
        match self.proto {
            Proto::V2 => self.conn.write_all(&packet(id::CLOSE_STDIN, &[])),
            Proto::Legacy => {
                self.conn.shutdown_write();
                Ok(())
            }
        }
    }

    /// Ends the session (both handles).
    pub fn shutdown(&self) {
        self.conn.shutdown();
    }
}

fn lost() -> AdbError {
    AdbError::Lost("the session ended without its exit status".into())
}

fn cut(e: AdbError) -> AdbError {
    match e {
        AdbError::Protocol(m) if m == "the connection ended early" => lost(),
        e => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_and_sizes() {
        let r = PtyRequest::new(b"", 24, 80);
        assert_eq!(v2_service(&r), b"shell,v2,TERM=xterm-256color,pty:");
        let r = PtyRequest::new(b"su", 24, 80);
        assert_eq!(v2_service(&r), b"shell,v2,TERM=xterm-256color,pty:su");
        assert_eq!(winsize_payload(24, 80, 640, 480), b"24x80,640x480\0");
        assert_eq!(packet(5, b"ab"), [5, 2, 0, 0, 0, b'a', b'b']);
    }

    #[test]
    fn term_values() {
        assert!(term_ok("xterm-256color"));
        assert!(term_ok("vt100"));
        assert!(!term_ok(""));
        assert!(!term_ok("xterm,pty"));
        assert!(!term_ok("a:b"));
        assert!(!term_ok(&"x".repeat(33)));
    }
}
