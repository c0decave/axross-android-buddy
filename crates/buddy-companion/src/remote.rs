//! Revision 3's methods (PROTOCOL.md section 11), typed.

use std::time::Duration;

use serde_json::{Value, json};

use crate::session::{Error, Session};

/// A picture on its way.
const LONG: Duration = Duration::from_secs(60);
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
            max_fps: 30,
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

/// The capability `screen.clock`: the stream's clock now (us), the clock of
/// MEDIA's `pts_us`.
pub fn screen_clock(s: &Session) -> Result<u64, Error> {
    let r = s.call("screen.clock", json!({}), QUICK)?;
    r.get("now_us")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::Protocol("screen.clock: no time".into()))
}

/// A change of the running stream's settings (the capability `screen.adapt`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Adaptation {
    pub bit_rate: Option<u32>,
    pub max_size: Option<u32>,
    pub max_fps: Option<u32>,
}

pub fn screen_adapt(s: &Session, a: Adaptation) -> Result<(), Error> {
    let mut p = serde_json::Map::new();
    if let Some(b) = a.bit_rate {
        p.insert("bit_rate".into(), json!(b.clamp(250_000, 32_000_000)));
    }
    if let Some(m) = a.max_size {
        p.insert(
            "max_size".into(),
            json!(if m == 0 { 0 } else { m.clamp(320, 4096) }),
        );
    }
    if let Some(f) = a.max_fps {
        p.insert("max_fps".into(), json!(f.clamp(1, 60)));
    }
    s.call("screen.adapt", Value::Object(p), QUICK).map(|_| ())
}

/// Revision 5 (`input.touch`): a touch as it happens - "down", "move",
/// "up" or "cancel" at a point; answered at once, not when played.
pub fn touch(s: &Session, action: &str, x: u32, y: u32) -> Result<(), Error> {
    s.call(
        "input.touch",
        json!({"action": action, "point": [x, y]}),
        gesture_timeout(0),
    )
    .map(|_| ())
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

// --- revision 4: messenger apps (PROTOCOL.md section 12) ---

/// The focused input field, by the companion's token for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// 32 hex: the companion's token for this field - its node, app and
    /// conversation (review 4, N4-M1); text and Enter with it go there
    /// only.
    pub name: String,
    pub package: String,
    pub password: bool,
    pub multiline: bool,
    /// How the companion tells this field's chat from another (buddy
    /// review 5, N5-L4).
    pub conversation: Conversation,
}

/// What the companion's check of the chat rests on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversation {
    /// A chat title above the field (two chats with the same title in one
    /// reused view are still not told apart).
    Title,
    /// Only the window's or a pane's title: another chat in the same view
    /// is not noticed.
    Window,
    /// Nothing but the field itself.
    None,
    /// Not said (a companion before review 5).
    Unknown,
}

/// `input.focus`: the focused editable field, or None.
pub fn focus(s: &Session) -> Result<Option<Field>, Error> {
    let v = s.call("input.focus", json!({}), QUICK)?;
    let Some(name) = v.get("field").and_then(Value::as_str) else {
        return Ok(None);
    };
    if name.len() != 32 || !name.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Protocol("input.focus: not a field name".into()));
    }
    Ok(Some(Field {
        name: name.to_owned(),
        package: v
            .get("package")
            .and_then(Value::as_str)
            .map(|p| buddy_adb::text::clean_line(p, 200))
            .unwrap_or_default(),
        password: v.get("password").and_then(Value::as_bool).unwrap_or(false),
        multiline: v.get("multiline").and_then(Value::as_bool).unwrap_or(false),
        conversation: match v.get("conversation").and_then(Value::as_str) {
            Some("title") => Conversation::Title,
            Some("window") => Conversation::Window,
            Some("none") => Conversation::None,
            _ => Conversation::Unknown,
        },
    }))
}

/// `input.text` appended to `field` only: another field focused by then is
/// `focus_changed` (nothing typed).
pub fn text_into(s: &Session, text: &str, field: &str) -> Result<(), Error> {
    s.call(
        "input.text",
        json!({"text": text, "mode": "append", "field": field}),
        QUICK,
    )
    .map(|_| ())
}

/// `input.text` with `mode: set` into `field` only: a password field's
/// whole text (never appended, never read: review 4, N4-L1).
pub fn text_set_in(s: &Session, text: &str, field: &str) -> Result<(), Error> {
    s.call(
        "input.text",
        json!({"text": text, "mode": "set", "field": field}),
        QUICK,
    )
    .map(|_| ())
}

/// `input.enter`: the IME's action (send) in `field` only (review 4).
/// Whether the app sent, when the companion says (`sent`: it watched the
/// field empty); None from a companion that does not (0.2.1 and older:
/// its `ok` is only "the action was pressed" - buddy review "messages",
/// CM-M1).
pub fn enter_in(s: &Session, field: &str) -> Result<Option<bool>, Error> {
    s.call("input.enter", json!({"field": field}), QUICK)
        .map(|v| v.get("sent").and_then(Value::as_bool))
}

/// `input.check`: whether the field (and chat) a typing run is bound to
/// still has the focus - right before an editing key goes by ADB (buddy
/// review 5, N5-M1). `focus_changed` when not.
pub fn check_in(s: &Session, field: &str) -> Result<(), Error> {
    s.call("input.check", json!({"field": field}), QUICK)
        .map(|_| ())
}

/// `input.key`: an editing key (`backspace`, `delete`, `left`, `right`,
/// `up`, `down`, `home`, `end`) `count` times in the run's field, done by
/// the companion right after its check, in one call (buddy review 6,
/// N6-L2). `focus_changed` when the field (or chat) is not the run's.
pub fn key_in(s: &Session, field: &str, key: &str, count: u32) -> Result<(), Error> {
    s.call(
        "input.key",
        json!({"field": field, "key": key, "count": count.clamp(1, 64)}),
        QUICK,
    )
    .map(|_| ())
}

/// `clipboard.clear`: what was put there for a paste is gone again.
pub fn clipboard_clear(s: &Session) -> Result<(), Error> {
    s.call("clipboard.clear", json!({}), QUICK).map(|_| ())
}

/// `screen.keep_awake`: the screen on while this session lives (or off).
pub fn keep_awake(s: &Session, on: bool) -> Result<(), Error> {
    s.call("screen.keep_awake", json!({"on": on}), QUICK)
        .map(|_| ())
}

/// `window.foreground`: the app whose window is active ("" when unknown).
pub fn foreground(s: &Session) -> Result<String, Error> {
    foreground_via(&s.caller())
}

/// [`foreground`] from another thread than the session's owner.
pub fn foreground_via(s: &crate::Caller) -> Result<String, Error> {
    let v = s.call("window.foreground", json!({}), QUICK)?;
    Ok(v.get("package")
        .and_then(Value::as_str)
        .map(|p| buddy_adb::text::clean_line(p, 200))
        .unwrap_or_default())
}

/// What `clipboard.get` read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clip {
    None,
    /// Marked sensitive on the phone: its content not sent (review 4).
    Sensitive,
    Text(String),
    /// An image: its type and bytes.
    Image(String, Vec<u8>),
}

/// `clipboard.get` (the caller starts ClipboardReadActivity from the shell
/// meanwhile: only the app in front may read the clipboard).
pub fn clipboard_get(s: &Session, wait: Duration) -> Result<Clip, Error> {
    let v = s.call("clipboard.get", json!({}), wait)?;
    Ok(match v.get("kind").and_then(Value::as_str) {
        Some("sensitive") => Clip::Sensitive,
        Some("text") => Clip::Text(
            v.get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        Some("image") => {
            let i = v.get("image");
            let mime = i
                .and_then(|i| i.get("mime"))
                .and_then(Value::as_str)
                .map(|m| buddy_adb::text::clean_line(m, 60))
                .unwrap_or_else(|| "image/png".into());
            let bytes = i
                .and_then(|i| i.get("blob"))
                .and_then(Value::as_u64)
                .and_then(|id| s.take_blob(id))
                .ok_or_else(|| {
                    Error::Protocol("clipboard.get: the image's blob did not come".into())
                })?;
            Clip::Image(mime, bytes)
        }
        _ => Clip::None,
    })
}

/// A mirrored notification (title and text as Android gives them to a
/// listener; held in memory only, never written).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub key: String,
    pub package: String,
    pub title: String,
    pub text: String,
    pub when: u64,
    pub can_reply: bool,
}

impl Note {
    pub fn from_value(v: &Value) -> Option<Note> {
        let key = v.get("key").and_then(Value::as_str)?;
        if key.len() != 32 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let s = |k: &str, max: usize| {
            v.get(k)
                .and_then(Value::as_str)
                .map(|t| {
                    t.chars()
                        .filter(|c| !c.is_control() || *c == '\n')
                        .take(max)
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(Note {
            key: key.to_owned(),
            package: s("package", 200),
            title: s("title", 200),
            text: s("text", 2000),
            when: v.get("when").and_then(Value::as_u64).unwrap_or(0),
            can_reply: v.get("can_reply").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

pub fn notifications(s: &Session) -> Result<Vec<Note>, Error> {
    let v = s.call("notifications.list", json!({}), QUICK)?;
    Ok(v.get("notifications")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Note::from_value).take(200).collect())
        .unwrap_or_default())
}

pub fn notification_open(s: &Session, key: &str) -> Result<(), Error> {
    s.call("notification.open", json!({"key": key}), QUICK)
        .map(|_| ())
}

pub fn notification_reply(s: &Session, key: &str, text: &str) -> Result<(), Error> {
    s.call(
        "notification.reply",
        json!({"key": key, "text": text}),
        QUICK,
    )
    .map(|_| ())
}

pub fn clipboard_set(s: &Session, text: &str) -> Result<(), Error> {
    s.call("clipboard.set", json!({"text": text}), QUICK)
        .map(|_| ())
}

/// What `clipboard.get` read, for the Clipboard page.
#[derive(Clone, PartialEq, Eq)]
pub enum PageClip {
    None,
    Sensitive,
    Text {
        text: String,
        truncated: bool,
    },
    /// An image's bytes (as untrusted as anything from the phone).
    Image(Vec<u8>),
    /// A picture over the limit asked for.
    TooLarge,
}

/// `clipboard.get`; `max_image` only when the companion has
/// `clipboard.image` (the caller starts ClipboardReadActivity meanwhile).
pub fn clipboard_read(
    s: &Session,
    max_image: Option<usize>,
    wait: Duration,
) -> Result<PageClip, Error> {
    let params = match max_image {
        Some(m) => json!({"max_image": m}),
        None => json!({}),
    };
    let v = s.call("clipboard.get", params, wait)?;
    Ok(match v.get("kind").and_then(Value::as_str) {
        Some("sensitive") => PageClip::Sensitive,
        Some("too_large") => PageClip::TooLarge,
        Some("text") => PageClip::Text {
            text: v
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            truncated: v.get("truncated").and_then(Value::as_bool) == Some(true),
        },
        Some("image") => PageClip::Image(
            v.get("image")
                .and_then(|i| i.get("blob"))
                .and_then(Value::as_u64)
                .and_then(|id| s.take_blob(id))
                .ok_or_else(|| {
                    Error::Protocol("clipboard.get: the image's blob did not come".into())
                })?,
        ),
        _ => PageClip::None,
    })
}

/// `clipboard.set` for the page: a companion with `clipboard.image` leaves
/// the text unmarked (it is not a password by itself).
pub fn clipboard_put(s: &Session, text: &str, unmarked: bool) -> Result<(), Error> {
    let params = if unmarked {
        json!({"text": text, "sensitive": false})
    } else {
        json!({"text": text})
    };
    s.call("clipboard.set", params, QUICK).map(|_| ())
}

/// The most bytes one blob to the companion holds (its `max_blob_in`).
pub const BLOB_IN: usize = 8 << 20;

/// `clipboard.set_image` (capability `clipboard.image`): the picture as
/// blobs, then the request that names them.
pub fn clipboard_set_image(s: &Session, mime: &str, bytes: &[u8]) -> Result<(), Error> {
    let mut parts = Vec::new();
    for chunk in bytes.chunks(BLOB_IN) {
        let id = s.send_blob(chunk)?;
        parts.push(json!({"blob": id, "size": chunk.len()}));
    }
    s.call(
        "clipboard.set_image",
        json!({"parts": parts, "mime": mime}),
        LONG,
    )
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
