//! One TCP connection to the adb server, read and written in slices so that
//! the deadline, the stall limit and the cancel flag are looked at at least
//! every [`SLICE`] - a peer that sends one byte a second cannot hold a call
//! past its deadline (axross review A4:R4-L6).

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crate::ctl::Ctl;
use crate::error::{AdbError, Result};
use crate::guard;
use crate::text;

/// The longest a single socket read or write blocks.
pub const SLICE: Duration = Duration::from_millis(250);
/// The longest a connect to the server may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The largest host request (the adb server's own limit is near this).
pub const MAX_REQUEST: usize = 16 * 1024;

pub struct Conn {
    stream: TcpStream,
    ctl: Ctl,
    last: Instant,
}

impl Conn {
    pub fn connect(addr: SocketAddr, ctl: &Ctl) -> Result<Conn> {
        guard::assert_worker();
        if ctl.cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let limit = match ctl.remaining() {
            Some(left) if left.is_zero() => return Err(AdbError::Timeout),
            Some(left) => left.min(CONNECT_TIMEOUT),
            None => CONNECT_TIMEOUT,
        };
        let stream = TcpStream::connect_timeout(&addr, limit).map_err(|e| match e.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => {
                AdbError::NoServer(format!("{addr}: no answer"))
            }
            _ => AdbError::NoServer(format!("{addr}: {e}")),
        })?;
        stream.set_nodelay(true).ok();
        stream
            .set_read_timeout(Some(SLICE))
            .and_then(|_| stream.set_write_timeout(Some(SLICE)))
            .map_err(|e| AdbError::Io(e.to_string()))?;
        Ok(Conn {
            stream,
            ctl: ctl.clone(),
            last: Instant::now(),
        })
    }

    /// A second handle on the same connection (one thread reads, another
    /// writes), with its own limits.
    pub fn try_clone(&self, ctl: Ctl) -> Result<Conn> {
        let stream = self
            .stream
            .try_clone()
            .map_err(|e| AdbError::Io(e.to_string()))?;
        Ok(Conn {
            stream,
            ctl,
            last: Instant::now(),
        })
    }

    /// Closes both directions (the other handle's reads end).
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    pub fn ctl(&self) -> &Ctl {
        &self.ctl
    }

    /// New limits for what follows (a stream opened with a short deadline
    /// that then carries a transfer).
    pub fn set_ctl(&mut self, ctl: Ctl) {
        self.ctl = ctl;
        self.last = Instant::now();
    }

    fn check(&self) -> Result<()> {
        if self.ctl.cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if self.ctl.expired() {
            return Err(AdbError::Timeout);
        }
        if let Some(stall) = self.ctl.stall
            && self.last.elapsed() > stall
        {
            return Err(AdbError::Timeout);
        }
        Ok(())
    }

    /// Some bytes, or 0 at the end of the stream.
    pub fn read_some(&mut self, buf: &mut [u8]) -> Result<usize> {
        loop {
            self.check()?;
            match self.stream.read(buf) {
                Ok(n) => {
                    if n > 0 {
                        self.last = Instant::now();
                    }
                    return Ok(n);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(AdbError::Io(e.to_string())),
            }
        }
    }

    pub fn read_exact(&mut self, buf: &mut [u8]) -> Result<()> {
        let mut off = 0;
        while off < buf.len() {
            let n = self.read_some(&mut buf[off..])?;
            if n == 0 {
                return Err(AdbError::Protocol("the connection ended early".into()));
            }
            off += n;
        }
        Ok(())
    }

    pub fn read_u32_le(&mut self) -> Result<u32> {
        let mut b = [0u8; 4];
        self.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    /// Everything up to the end of the stream, at most `max` bytes.
    pub fn read_to_end(&mut self, max: usize, what: &'static str) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = self.read_some(&mut buf)?;
            if n == 0 {
                return Ok(out);
            }
            if out.len() + n > max {
                return Err(AdbError::TooLarge(what));
            }
            out.extend_from_slice(&buf[..n]);
        }
    }

    pub fn write_all(&mut self, mut buf: &[u8]) -> Result<()> {
        while !buf.is_empty() {
            self.check()?;
            match self.stream.write(buf) {
                Ok(0) => return Err(AdbError::Io("the connection was closed".into())),
                Ok(n) => {
                    buf = &buf[n..];
                    self.last = Instant::now();
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(AdbError::Io(e.to_string())),
            }
        }
        Ok(())
    }

    /// A smart-socket request: four hex digits of length, then the bytes.
    pub fn send_request(&mut self, req: &[u8]) -> Result<()> {
        if req.len() > MAX_REQUEST {
            return Err(AdbError::Refused("the request is too long".into()));
        }
        if req.contains(&0) {
            return Err(AdbError::Refused("a NUL byte in the request".into()));
        }
        let mut msg = format!("{:04x}", req.len()).into_bytes();
        msg.extend_from_slice(req);
        self.write_all(&msg)
    }

    /// `OKAY`, or the `FAIL` text as an error.
    pub fn read_status(&mut self) -> Result<()> {
        let mut id = [0u8; 4];
        self.read_exact(&mut id)?;
        match &id {
            b"OKAY" => Ok(()),
            b"FAIL" => {
                let msg = self.read_hex_block(64 * 1024, "a FAIL text")?;
                Err(AdbError::Fail(text::show_bytes(&msg, 300)))
            }
            _ => Err(AdbError::Protocol("neither OKAY nor FAIL".into())),
        }
    }

    /// A block prefixed by four hex digits of length.
    pub fn read_hex_block(&mut self, max: usize, what: &'static str) -> Result<Vec<u8>> {
        let mut hex = [0u8; 4];
        self.read_exact(&mut hex)?;
        let len = parse_hex4(&hex)?;
        if len > max {
            return Err(AdbError::TooLarge(what));
        }
        let mut buf = vec![0u8; len];
        self.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Like [`Conn::read_hex_block`], but `None` at a clean end of the stream.
    pub fn read_hex_block_or_end(
        &mut self,
        max: usize,
        what: &'static str,
    ) -> Result<Option<Vec<u8>>> {
        let mut hex = [0u8; 4];
        let n = self.read_some(&mut hex)?;
        if n == 0 {
            return Ok(None);
        }
        self.read_exact(&mut hex[n..])?;
        let len = parse_hex4(&hex)?;
        if len > max {
            return Err(AdbError::TooLarge(what));
        }
        let mut buf = vec![0u8; len];
        self.read_exact(&mut buf)?;
        Ok(Some(buf))
    }

    /// Ends our sending side (the peer sees the end of its input).
    pub fn shutdown_write(&self) {
        let _ = self.stream.shutdown(Shutdown::Write);
    }
}

/// Exactly four hex digits.
pub fn parse_hex4(b: &[u8; 4]) -> Result<usize> {
    let mut v = 0usize;
    for &c in b {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return Err(AdbError::Protocol("a length that is not hex".into())),
        };
        v = v * 16 + d as usize;
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex4() {
        assert_eq!(parse_hex4(b"001f").unwrap(), 31);
        assert_eq!(parse_hex4(b"FFFF").unwrap(), 65535);
        assert!(parse_hex4(b"00 1").is_err());
        assert!(parse_hex4(b"+001").is_err());
    }
}
