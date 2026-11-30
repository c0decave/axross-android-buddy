//! Frames: `length u32 BE | kind u8 | payload`, kinds JSON (1), BLOB (2)
//! and - from the companion only - MEDIA (3, revision 3).

use buddy_adb::{AdbError, Conn, Result};

pub const KIND_JSON: u8 = 1;
pub const KIND_BLOB: u8 = 2;
pub const KIND_MEDIA: u8 = 3;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
/// The largest JSON frame this client sends (the companion's limit).
pub const MAX_JSON_OUT: usize = 4 * 1024 * 1024;
pub const MEDIA_HEADER: usize = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaType {
    Config,
    H264,
    Jpeg,
    Other(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaFrame {
    pub stream: u32,
    pub kind: MediaType,
    pub key: bool,
    pub pts_us: u64,
    pub data: Vec<u8>,
}

#[derive(Debug)]
pub enum Frame {
    Json(Vec<u8>),
    Blob { id: u32, last: bool, data: Vec<u8> },
    Media(MediaFrame),
}

/// One frame; None at a clean end of the stream (before a frame's first byte).
pub fn read(conn: &mut Conn) -> Result<Option<Frame>> {
    let mut head = [0u8; 5];
    if conn.read_some(&mut head[..1])? == 0 {
        return Ok(None);
    }
    conn.read_exact(&mut head[1..])?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(AdbError::Protocol("a frame length out of range".into()));
    }
    let kind = head[4];
    if !matches!(kind, KIND_JSON | KIND_BLOB | KIND_MEDIA) {
        return Err(AdbError::Protocol("an unknown frame kind".into()));
    }
    let mut payload = vec![0u8; len - 1];
    conn.read_exact(&mut payload)?;
    match kind {
        KIND_JSON => Ok(Some(Frame::Json(payload))),
        KIND_BLOB => {
            if payload.len() < 5 {
                return Err(AdbError::Protocol(
                    "a blob chunk shorter than its header".into(),
                ));
            }
            let id = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            let flags = payload[4];
            if id == 0 || flags & !1 != 0 {
                return Err(AdbError::Protocol("a bad blob chunk".into()));
            }
            Ok(Some(Frame::Blob {
                id,
                last: flags & 1 != 0,
                data: payload[5..].to_vec(),
            }))
        }
        _ => parse_media(payload).map(|m| Some(Frame::Media(m))),
    }
}

fn parse_media(p: Vec<u8>) -> Result<MediaFrame> {
    if p.len() < MEDIA_HEADER {
        return Err(AdbError::Protocol(
            "a MEDIA frame shorter than its header".into(),
        ));
    }
    let stream = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
    let kind = match p[4] {
        1 => MediaType::Config,
        2 => MediaType::H264,
        3 => MediaType::Jpeg,
        t => MediaType::Other(t),
    };
    let key = p[5] & 1 != 0;
    let pts_us = u64::from_be_bytes(p[6..14].try_into().unwrap());
    Ok(MediaFrame {
        stream,
        kind,
        key,
        pts_us,
        data: p[MEDIA_HEADER..].to_vec(),
    })
}

/// A JSON frame's bytes.
pub fn json(v: &serde_json::Value) -> Result<Vec<u8>> {
    let text = serde_json::to_vec(v).map_err(|e| AdbError::Protocol(e.to_string()))?;
    if text.len() > MAX_JSON_OUT {
        return Err(AdbError::TooLarge("the request"));
    }
    let mut out = Vec::with_capacity(5 + text.len());
    out.extend_from_slice(&((text.len() + 1) as u32).to_be_bytes());
    out.push(KIND_JSON);
    out.extend_from_slice(&text);
    Ok(out)
}

/// A MEDIA frame's bytes (the fakes and the tests write them).
pub fn media(m: &MediaFrame) -> Vec<u8> {
    let t = match m.kind {
        MediaType::Config => 1,
        MediaType::H264 => 2,
        MediaType::Jpeg => 3,
        MediaType::Other(t) => t,
    };
    let mut out = Vec::with_capacity(5 + MEDIA_HEADER + m.data.len());
    out.extend_from_slice(&((1 + MEDIA_HEADER + m.data.len()) as u32).to_be_bytes());
    out.push(KIND_MEDIA);
    out.extend_from_slice(&m.stream.to_be_bytes());
    out.push(t);
    out.push(m.key as u8);
    out.extend_from_slice(&m.pts_us.to_be_bytes());
    out.extend_from_slice(&m.data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The companion's own test vector (RemoteTest.mediaFrameLayout).
    #[test]
    fn media_layout_matches_the_companion() {
        let m = MediaFrame {
            stream: 5,
            kind: MediaType::H264,
            key: true,
            pts_us: 0x01_0203_0405,
            data: vec![9, 8, 7],
        };
        assert_eq!(
            media(&m),
            vec![
                0, 0, 0, 18, 3, 0, 0, 0, 5, 2, 1, 0, 0, 0, 1, 2, 3, 4, 5, 9, 8, 7
            ]
        );
        let back = parse_media(media(&m)[5..].to_vec()).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn json_frames() {
        let f = json(&serde_json::json!({"id": 1})).unwrap();
        assert_eq!(&f[..5], &[0, 0, 0, 9, 1]);
        assert_eq!(&f[5..], br#"{"id":1}"#);
    }
}
