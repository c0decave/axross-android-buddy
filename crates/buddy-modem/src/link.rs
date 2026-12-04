//! A byte link to an AT interpreter: the phone's relay to
//! `/dev/umts_router` (crate::phone), a serial port (crate::serial), or a
//! fake. The framing - one command at a time, total and idle deadlines,
//! the final result codes - is crate::frame's, the same for every link.

use std::fmt;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// The link ended (the port went away, the phone's relay ended).
    Closed(String),
    /// Any other failure of the link.
    Io(String),
    /// The user stopped it.
    Cancelled,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkError::Closed(w) => write!(f, "the link ended: {w}"),
            LinkError::Io(w) => write!(f, "{w}"),
            LinkError::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for LinkError {}

/// Bytes to and from an AT interpreter. Every call returns within its
/// `wait` (plus a slice): nothing here blocks without a deadline.
pub trait Link: Send {
    /// Writes all of `b`, within `wait`.
    fn write_all(&mut self, b: &[u8], wait: Duration) -> Result<(), LinkError>;
    /// Reads what is there, waiting at most `wait`: `Ok(0)` when nothing
    /// came in time (an ended link is an error, never `Ok(0)`).
    fn read(&mut self, buf: &mut [u8], wait: Duration) -> Result<usize, LinkError>;
    /// What the link is, for the window ("/dev/ttyUSB2 at 115200").
    fn describe(&self) -> String;
}

impl<L: Link + ?Sized> Link for Box<L> {
    fn write_all(&mut self, b: &[u8], wait: Duration) -> Result<(), LinkError> {
        (**self).write_all(b, wait)
    }
    fn read(&mut self, buf: &mut [u8], wait: Duration) -> Result<usize, LinkError> {
        (**self).read(buf, wait)
    }
    fn describe(&self) -> String {
        (**self).describe()
    }
}

/// A link in memory for the tests: what is written is kept; `before` is
/// read at any time, `incoming` - the answers - only once something was
/// written, in the pieces it was queued in.
#[derive(Default)]
pub struct MemLink {
    pub written: Vec<u8>,
    pub before: std::collections::VecDeque<Vec<u8>>,
    pub incoming: std::collections::VecDeque<Vec<u8>>,
    pub closed: bool,
}

impl Link for MemLink {
    fn write_all(&mut self, b: &[u8], _wait: Duration) -> Result<(), LinkError> {
        if self.closed {
            return Err(LinkError::Closed("closed".into()));
        }
        self.written.extend_from_slice(b);
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8], _wait: Duration) -> Result<usize, LinkError> {
        let q = if !self.before.is_empty() {
            &mut self.before
        } else if self.written.is_empty() {
            return if self.closed {
                Err(LinkError::Closed("closed".into()))
            } else {
                Ok(0)
            };
        } else {
            &mut self.incoming
        };
        match q.pop_front() {
            Some(mut piece) => {
                let n = piece.len().min(buf.len());
                buf[..n].copy_from_slice(&piece[..n]);
                if n < piece.len() {
                    piece.drain(..n);
                    q.push_front(piece);
                }
                Ok(n)
            }
            None if self.closed => Err(LinkError::Closed("closed".into())),
            None => Ok(0),
        }
    }
    fn describe(&self) -> String {
        "memory".into()
    }
}
