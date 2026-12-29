//! The relay's frames (companion docs/PROTOCOL.md section 14, "Relay frames"):
//! the payload of an inner frame of kind 0x10, `type u8 | sid u16 | body`,
//! big-endian, at most 3 + 16384 bytes. Strict: a payload that is not
//! exactly one frame of the table is a [`DecodeError`], and the session
//! that carried it ends (`protocol_error`).

use std::fmt;

/// Data bytes of one DATA frame at most (`frame_max`).
pub const FRAME_MAX: usize = 16384;
/// The longest payload of an inner frame of kind 0x10: type, sid and the body.
pub const MAX_PAYLOAD: usize = 3 + FRAME_MAX;
/// The least cost of a DATA frame, and the least credit of an OPEN/OPENED.
pub const COST_MIN: u32 = 256;
/// The longest RST text, in bytes.
pub const RST_TEXT_MAX: usize = 120;
/// The first port an OPEN may name.
pub const PORT_MIN: u16 = 1024;
const HEADER: usize = 3;

/// What adbd said first (read by the phone, inside the seal).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum First {
    /// Wireless debugging's TLS port.
    Stls,
    /// `adb tcpip`: a token request.
    Auth,
    /// A build that asks for no authentication.
    Cnxn,
}

impl First {
    pub fn code(self) -> u8 {
        match self {
            First::Stls => 1,
            First::Auth => 2,
            First::Cnxn => 3,
        }
    }
    pub fn from_code(c: u8) -> Option<First> {
        match c {
            1 => Some(First::Stls),
            2 => Some(First::Auth),
            3 => Some(First::Cnxn),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            First::Stls => "STLS",
            First::Auth => "AUTH",
            First::Cnxn => "CNXN",
        }
    }
}

/// Why a stream was reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RstCode {
    /// The connect to adbd failed.
    Refused = 1,
    Timeout = 2,
    NotAdb = 3,
    /// The switch, the port range, the rate, the stream limit.
    Policy = 4,
    AdbdClosed = 5,
    /// A socket error on either leg.
    Reset = 6,
    /// The app is stopping; the text says why.
    Shutdown = 7,
    Protocol = 8,
    Internal = 9,
}

impl RstCode {
    pub fn from_code(c: u8) -> Option<RstCode> {
        Some(match c {
            1 => RstCode::Refused,
            2 => RstCode::Timeout,
            3 => RstCode::NotAdb,
            4 => RstCode::Policy,
            5 => RstCode::AdbdClosed,
            6 => RstCode::Reset,
            7 => RstCode::Shutdown,
            8 => RstCode::Protocol,
            9 => RstCode::Internal,
            _ => return None,
        })
    }
}

/// The cost of a DATA frame of `len` bytes: `max(len, 256)`.
pub fn cost(len: usize) -> u32 {
    (len as u32).max(COST_MIN)
}

/// One relay frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// Computer to phone: connect to `port` on the phone's loopback;
    /// `credit` is the receive window the computer grants.
    Open {
        sid: u16,
        port: u16,
        credit: u32,
    },
    /// Phone to computer: `first` is what adbd said, `credit` the phone's
    /// own receive window.
    Opened {
        sid: u16,
        first: First,
        credit: u32,
    },
    Data {
        sid: u16,
        data: Vec<u8>,
    },
    Credit {
        sid: u16,
        n: u32,
    },
    Fin {
        sid: u16,
    },
    Rst {
        sid: u16,
        code: RstCode,
        text: String,
    },
    Ping {
        token: u64,
    },
    Pong {
        token: u64,
    },
}

impl Frame {
    /// The stream id (0 for PING and PONG).
    pub fn sid(&self) -> u16 {
        match self {
            Frame::Open { sid, .. }
            | Frame::Opened { sid, .. }
            | Frame::Data { sid, .. }
            | Frame::Credit { sid, .. }
            | Frame::Fin { sid }
            | Frame::Rst { sid, .. } => *sid,
            Frame::Ping { .. } | Frame::Pong { .. } => 0,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Frame::Open { .. } => "OPEN",
            Frame::Opened { .. } => "OPENED",
            Frame::Data { .. } => "DATA",
            Frame::Credit { .. } => "CREDIT",
            Frame::Fin { .. } => "FIN",
            Frame::Rst { .. } => "RST",
            Frame::Ping { .. } => "PING",
            Frame::Pong { .. } => "PONG",
        }
    }

    /// An RST frame whose text is made fit for the wire (see [`rst_text`]).
    pub fn rst(sid: u16, code: RstCode, text: &str) -> Frame {
        Frame::Rst {
            sid,
            code,
            text: rst_text(text),
        }
    }
}

/// Why a payload is not a relay frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError(pub &'static str);

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a relay frame: {}", self.0)
    }
}

impl std::error::Error for DecodeError {}

fn is_control(c: char) -> bool {
    // U+0000..U+001F, U+007F, U+0080..U+009F: the C0 set, DEL and the C1 set
    c.is_control()
}

/// A text fit for an RST: each control character becomes a space, and the
/// text is cut before the character that does not fit in 120 bytes.
pub fn rst_text(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = if is_control(c) { ' ' } else { c };
        if out.len() + c.len_utf8() > RST_TEXT_MAX {
            break;
        }
        out.push(c);
    }
    out
}

/// One payload as the frame it is, strictly.
pub fn decode(p: &[u8]) -> Result<Frame, DecodeError> {
    if p.len() < HEADER {
        return Err(DecodeError("shorter than header"));
    }
    if p.len() > HEADER + FRAME_MAX {
        return Err(DecodeError("longer than a frame"));
    }
    let sid = u16::from_be_bytes([p[1], p[2]]);
    let body = &p[HEADER..];
    match p[0] {
        7 | 8 => {
            if sid != 0 {
                return Err(DecodeError("PING/PONG is on stream 0"));
            }
            let t: [u8; 8] = body
                .try_into()
                .map_err(|_| DecodeError("PING/PONG body is 8 bytes"))?;
            let token = u64::from_be_bytes(t);
            return Ok(if p[0] == 7 {
                Frame::Ping { token }
            } else {
                Frame::Pong { token }
            });
        }
        1..=6 => {}
        _ => return Err(DecodeError("unknown type")),
    }
    if sid == 0 {
        return Err(DecodeError("stream 0"));
    }
    match p[0] {
        1 => {
            if body.len() != 7 {
                return Err(DecodeError("OPEN body is 7 bytes"));
            }
            let port = u16::from_be_bytes([body[0], body[1]]);
            let credit = u32::from_be_bytes([body[3], body[4], body[5], body[6]]);
            if body[2] != 0 {
                return Err(DecodeError("OPEN flags reserved"));
            }
            if port == 0 {
                return Err(DecodeError("OPEN port 0"));
            }
            if credit < COST_MIN {
                return Err(DecodeError("OPEN credit below one frame cost"));
            }
            Ok(Frame::Open { sid, port, credit })
        }
        2 => {
            if body.len() != 5 {
                return Err(DecodeError("OPENED body is 5 bytes"));
            }
            let first = First::from_code(body[0]).ok_or(DecodeError("OPENED first unknown"))?;
            let credit = u32::from_be_bytes([body[1], body[2], body[3], body[4]]);
            if credit < COST_MIN {
                return Err(DecodeError("OPENED credit below one frame cost"));
            }
            Ok(Frame::Opened { sid, first, credit })
        }
        3 => {
            if body.is_empty() || body.len() > FRAME_MAX {
                return Err(DecodeError("DATA is 1..16384 bytes"));
            }
            Ok(Frame::Data {
                sid,
                data: body.to_vec(),
            })
        }
        4 => {
            let b: [u8; 4] = body
                .try_into()
                .map_err(|_| DecodeError("CREDIT body is 4 bytes"))?;
            let n = u32::from_be_bytes(b);
            if n == 0 {
                return Err(DecodeError("CREDIT 0"));
            }
            Ok(Frame::Credit { sid, n })
        }
        5 => {
            if !body.is_empty() {
                return Err(DecodeError("FIN has no body"));
            }
            Ok(Frame::Fin { sid })
        }
        _ => {
            // 6: RST
            if body.is_empty() {
                return Err(DecodeError("RST body"));
            }
            let code = RstCode::from_code(body[0]).ok_or(DecodeError("RST code unknown"))?;
            if body.len() - 1 > RST_TEXT_MAX {
                return Err(DecodeError("RST text over 120 bytes"));
            }
            let text = std::str::from_utf8(&body[1..])
                .map_err(|_| DecodeError("RST text is not UTF-8"))?;
            if text.chars().any(is_control) {
                return Err(DecodeError("RST text holds a control character"));
            }
            Ok(Frame::Rst {
                sid,
                code,
                text: text.to_string(),
            })
        }
    }
}

/// The payload of `f`. An RST's text is made fit (as [`rst_text`]); a DATA
/// frame outside 1..=16384 bytes is a programming error.
pub fn encode(f: &Frame) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER + 8);
    let (t, sid) = match f {
        Frame::Open { sid, .. } => (1, *sid),
        Frame::Opened { sid, .. } => (2, *sid),
        Frame::Data { sid, .. } => (3, *sid),
        Frame::Credit { sid, .. } => (4, *sid),
        Frame::Fin { sid } => (5, *sid),
        Frame::Rst { sid, .. } => (6, *sid),
        Frame::Ping { .. } => (7, 0),
        Frame::Pong { .. } => (8, 0),
    };
    v.push(t);
    v.extend_from_slice(&sid.to_be_bytes());
    match f {
        Frame::Open { port, credit, .. } => {
            v.extend_from_slice(&port.to_be_bytes());
            v.push(0);
            v.extend_from_slice(&credit.to_be_bytes());
        }
        Frame::Opened { first, credit, .. } => {
            v.push(first.code());
            v.extend_from_slice(&credit.to_be_bytes());
        }
        Frame::Data { data, .. } => {
            debug_assert!(!data.is_empty() && data.len() <= FRAME_MAX);
            v.extend_from_slice(data);
        }
        Frame::Credit { n, .. } => v.extend_from_slice(&n.to_be_bytes()),
        Frame::Fin { .. } => {}
        Frame::Rst { code, text, .. } => {
            v.push(*code as u8);
            v.extend_from_slice(rst_text(text).as_bytes());
        }
        Frame::Ping { token } | Frame::Pong { token } => v.extend_from_slice(&token.to_be_bytes()),
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_every_type() {
        let frames = [
            Frame::Open {
                sid: 1,
                port: 5555,
                credit: 65536,
            },
            Frame::Opened {
                sid: 2,
                first: First::Auth,
                credit: 256,
            },
            Frame::Data {
                sid: 3,
                data: vec![1, 2, 3],
            },
            Frame::Data {
                sid: 3,
                data: vec![9; FRAME_MAX],
            },
            Frame::Credit {
                sid: 4,
                n: u32::MAX,
            },
            Frame::Fin { sid: 65535 },
            Frame::rst(5, RstCode::Policy, "retry in 3 s"),
            Frame::Ping {
                token: 0x0102030405060708,
            },
            Frame::Pong { token: u64::MAX },
        ];
        for f in frames {
            assert_eq!(decode(&encode(&f)).unwrap(), f, "{f:?}");
        }
    }

    #[test]
    fn rst_text_is_made_fit() {
        assert_eq!(rst_text("a\nb\u{85}c"), "a b c");
        let long = "\u{e4}".repeat(80);
        assert_eq!(rst_text(&long).len(), 120);
        let euro = format!("a{}", "\u{20ac}".repeat(60));
        let t = rst_text(&euro);
        assert_eq!(t.len(), 118);
        assert!(t.is_char_boundary(t.len()));
    }
}
