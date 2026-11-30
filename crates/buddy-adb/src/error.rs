//! What can go wrong, in words a person can read. No variant carries data
//! read from a phone other than a cleaned, capped FAIL text.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdbError {
    /// The adb server does not answer on its address.
    NoServer(String),
    /// A socket error that is not a timeout.
    Io(String),
    /// The deadline or the stall limit passed.
    Timeout,
    /// Cancelled by the one who asked.
    Cancelled,
    /// `FAIL` from the server or the device, its text cleaned and capped.
    Fail(String),
    /// The peer broke the protocol; the connection is closed, never resynced.
    Protocol(String),
    /// An answer above its cap.
    TooLarge(&'static str),
    /// Refused by us before anything was sent (a bad serial, a NUL in a path).
    Refused(String),
    /// No such file or device.
    NotFound(String),
    /// A command ran and ended with a non-zero status.
    Exit { status: i32, stderr: String },
}

pub type Result<T> = std::result::Result<T, AdbError>;

impl fmt::Display for AdbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdbError::NoServer(m) => write!(f, "the ADB server does not answer ({m})"),
            AdbError::Io(m) => write!(f, "connection error: {m}"),
            AdbError::Timeout => f.write_str("no answer in time"),
            AdbError::Cancelled => f.write_str("cancelled"),
            AdbError::Fail(m) => write!(f, "refused: {m}"),
            AdbError::Protocol(m) => write!(f, "protocol error: {m}"),
            AdbError::TooLarge(what) => write!(f, "{what} is too large"),
            AdbError::Refused(m) => write!(f, "not sent: {m}"),
            AdbError::NotFound(m) => write!(f, "not found: {m}"),
            AdbError::Exit { status, stderr } if stderr.is_empty() => {
                write!(f, "the command ended with status {status}")
            }
            AdbError::Exit { status, stderr } => {
                write!(f, "the command ended with status {status}: {stderr}")
            }
        }
    }
}

impl std::error::Error for AdbError {}

impl AdbError {
    /// Whether the connection to the server is gone (as opposed to one
    /// command's answer).
    pub fn is_connection(&self) -> bool {
        matches!(self, AdbError::NoServer(_) | AdbError::Io(_))
    }
}
