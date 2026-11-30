//! Revision 3's methods (PROTOCOL.md section 11), typed.

use std::time::Duration;

use serde_json::{Value, json};

use crate::session::{Error, Session};

const QUICK: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Jpeg,
    H264,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamParams {
    pub codec: Codec,
    /// The longer side (0: the display's own).
    pub max_size: u32,
    pub max_fps: u32,
    pub quality: u32,
    pub bit_rate: u32,
}

impl Default for StreamParams {
    fn default() -> Self {
        StreamParams {
            codec: Codec::Jpeg,
            max_size: 1280,
            max_fps: 20,
            quality: 70,
            bit_rate: 4_000_000,
        }
    }
}

/// `screen.prepare`: true when a consent is there.
pub fn screen_prepare(s: &Session) -> Result<bool, Error> {
    let r = s.call("screen.prepare", json!({}), QUICK)?;
    Ok(r.get("consent").and_then(Value::as_str) == Some("granted"))
}

/// `screen.start` on the session that is to carry the stream; its id.
pub fn screen_start(s: &Session, p: StreamParams) -> Result<u32, Error> {
    let r = s.call(
        "screen.start",
        json!({
            "codec": match p.codec { Codec::Jpeg => "jpeg", Codec::H264 => "h264" },
            "max_size": p.max_size, "max_fps": p.max_fps.clamp(1, 60),
            "quality": p.quality.clamp(10, 95), "bit_rate": p.bit_rate.clamp(250_000, 32_000_000)}),
        QUICK,
    )?;
    r.get("stream")
        .and_then(Value::as_u64)
        .filter(|&id| (1..=u32::MAX as u64).contains(&id))
        .map(|id| id as u32)
        .ok_or_else(|| Error::Protocol("screen.start: no stream id".into()))
}

pub fn screen_stop(s: &Session) -> Result<(), Error> {
    s.call("screen.stop", json!({}), QUICK).map(|_| ())
}

pub fn screen_keyframe(s: &Session) -> Result<(), Error> {
    s.call("screen.keyframe", json!({}), QUICK).map(|_| ())
}

/// A gesture is answered once Android has played it: its time plus a margin.
fn gesture_timeout(ms: u64) -> Duration {
    Duration::from_millis(ms) + Duration::from_secs(5)
}

pub fn tap(s: &Session, x: u32, y: u32) -> Result<(), Error> {
    s.call("input.tap", json!({"point": [x, y]}), gesture_timeout(100))
        .map(|_| ())
}

pub fn long_press(s: &Session, x: u32, y: u32, ms: u64) -> Result<(), Error> {
    let ms = ms.clamp(400, 10_000);
    s.call(
        "input.long_press",
        json!({"point": [x, y], "duration_ms": ms}),
        gesture_timeout(ms),
    )
    .map(|_| ())
}

/// A swipe through 2..64 points (more are thinned out).
pub fn swipe(s: &Session, points: &[(u32, u32)], ms: u64) -> Result<(), Error> {
    if points.len() < 2 {
        return Err(Error::Protocol("a swipe needs two points".into()));
    }
    let pts = thin(points, 64);
    let ms = ms.clamp(1, 10_000);
    s.call(
        "input.swipe",
        json!({"points": pts.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>(), "duration_ms": ms}),
        gesture_timeout(ms),
    )
    .map(|_| ())
}

/// At most `max` points, the first and the last kept.
pub fn thin(points: &[(u32, u32)], max: usize) -> Vec<(u32, u32)> {
    if points.len() <= max {
        return points.to_vec();
    }
    let n = points.len() - 1;
    (0..max).map(|i| points[i * n / (max - 1)]).collect()
}

pub fn global(s: &Session, action: &str) -> Result<(), Error> {
    s.call("input.global", json!({"action": action}), QUICK)
        .map(|_| ())
}

pub fn text(s: &Session, text: &str, append: bool) -> Result<(), Error> {
    s.call(
        "input.text",
        json!({"text": text, "mode": if append { "append" } else { "set" }}),
        QUICK,
    )
    .map(|_| ())
}

pub fn clipboard_set(s: &Session, text: &str) -> Result<(), Error> {
    s.call("clipboard.set", json!({"text": text}), QUICK)
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinning_keeps_the_ends() {
        let pts: Vec<(u32, u32)> = (0..200).map(|i| (i, i)).collect();
        let t = thin(&pts, 64);
        assert_eq!(t.len(), 64);
        assert_eq!(t[0], (0, 0));
        assert_eq!(t[63], (199, 199));
    }
}
