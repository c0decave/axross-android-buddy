//! `relay.enable` (PROTOCOL.md section 14, "Where it lives"): the request
//! this side sends, the answer it reads, and - for the fake companion and
//! the conformance cases - the phone's decision, written from the document
//! (the order in which the first matching rule applies).

use std::fmt;
use std::time::Duration;

use serde_json::{Value, json};

use super::codec::FRAME_MAX;
use super::mux::{SILENCE_MAX, SILENCE_MIN, WINDOW_MAX, WINDOW_MIN};

/// The relay protocol version.
pub const VER: u64 = 1;
/// The default `silence_ms` and `window` of the phone.
pub const SILENCE_DEFAULT: Duration = Duration::from_millis(10_000);
pub const WINDOW_DEFAULT: u32 = 262_144;
const PARAM_MAX: u64 = 2_147_483_647;

/// The window to ask for on a link: about half a second of its speed
/// (64 KiB at 1 Mbit/s), clamped to what the protocol allows.
pub fn window_for_link(bits_per_second: u64) -> u32 {
    let bytes = bits_per_second / 8 / 2;
    bytes.clamp(WINDOW_MIN as u64, WINDOW_MAX as u64) as u32
}

/// The request's JSON (`method` `relay.enable`).
pub fn request(silence: Duration, window: u32) -> Value {
    json!({
        "ver": VER,
        "silence_ms": silence.as_millis().min(PARAM_MAX as u128) as u64,
        "window": window,
    })
}

/// What the phone agreed to: both sides use exactly this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agreed {
    pub max_streams: u32,
    pub silence: Duration,
    pub window: u32,
}

/// Reads the phone's answer (`result`). A phone that agrees to something
/// outside the protocol (another frame size, a window or silence outside
/// the ranges) is refused: it is not the peer the document describes.
pub fn read_answer(v: &Value) -> Result<Agreed, EnableError> {
    let bad = |m: &str| EnableError::BadAnswer(m.into());
    if v.get("ok") != Some(&Value::Bool(true)) {
        return Err(bad("ok is not true"));
    }
    if v.get("ver").and_then(Value::as_u64) != Some(VER) {
        return Err(bad("another version"));
    }
    if v.get("frame_max").and_then(Value::as_u64) != Some(FRAME_MAX as u64) {
        return Err(bad("another frame size"));
    }
    let max_streams = v
        .get("max_streams")
        .and_then(Value::as_u64)
        .filter(|n| (1..=16).contains(n))
        .ok_or_else(|| bad("max_streams out of range"))? as u32;
    let silence = v
        .get("silence_ms")
        .and_then(Value::as_u64)
        .filter(|n| (SILENCE_MIN.as_millis() as u64..=SILENCE_MAX.as_millis() as u64).contains(n))
        .ok_or_else(|| bad("silence_ms out of range"))?;
    let window = v
        .get("window")
        .and_then(Value::as_u64)
        .filter(|n| (WINDOW_MIN as u64..=WINDOW_MAX as u64).contains(n))
        .ok_or_else(|| bad("window out of range"))? as u32;
    Ok(Agreed {
        max_streams,
        silence: Duration::from_millis(silence),
        window,
    })
}

/// Why the phone did not enable the relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnableError {
    /// The session did not finish `hello` and `auth`.
    HandshakeRequired,
    /// A parameter is wrong (a bug of this program).
    BadRequest { field: String },
    /// Not sealed, or sealed with a key that is not the pinned one any more.
    Denied,
    /// This session enabled it already.
    AlreadyEnabled,
    /// The phone's switch "adb relay" is off.
    OptInRequired,
    /// `Build.TYPE` is `eng`: adbd may not ask for authentication.
    AdbdNotSecure,
    /// Notifications are blocked on the phone.
    NotificationsOff,
    /// Two other relay sessions of this computer are open.
    TooManyRelaySessions,
    /// Another code (a newer phone).
    Other { code: String },
    /// The answer is not what the document says.
    BadAnswer(String),
}

impl EnableError {
    /// From an error answer: its `code`, and its `data`.
    pub fn from_remote(code: &str, data: &Value) -> EnableError {
        let reason = data.get("reason").and_then(Value::as_str);
        match (code, reason) {
            ("handshake_required", _) => EnableError::HandshakeRequired,
            ("bad_request", _) => EnableError::BadRequest {
                field: data
                    .get("field")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(32)
                    .collect(),
            },
            ("denied", _) => EnableError::Denied,
            ("busy", Some("already_enabled")) => EnableError::AlreadyEnabled,
            ("busy", Some("relay_sessions")) => EnableError::TooManyRelaySessions,
            ("opt_in_required", _) => EnableError::OptInRequired,
            ("unavailable", Some("adbd_not_secure")) => EnableError::AdbdNotSecure,
            ("unavailable", Some("notifications_off")) => EnableError::NotificationsOff,
            _ => EnableError::Other {
                code: code.chars().take(64).collect(),
            },
        }
    }

    /// What the user does next (no reconnect loop helps with these).
    pub fn next_step(&self) -> &'static str {
        match self {
            EnableError::OptInRequired => {
                "On the phone open the axross app and turn on \"adb relay\"."
            }
            EnableError::NotificationsOff => {
                "Turn the axross app's notifications on: the relay needs its notice and Stop button."
            }
            EnableError::AdbdNotSecure => {
                "This phone's adb does not ask for authentication (an engineering build): the relay is not offered."
            }
            EnableError::Denied => {
                "The phone does not hold this computer's key: pair again (compare the number on both screens)."
            }
            EnableError::TooManyRelaySessions => {
                "Wait a moment: the phone still holds the last relay session."
            }
            EnableError::AlreadyEnabled
            | EnableError::HandshakeRequired
            | EnableError::BadRequest { .. } => "This is a bug of this program: update it.",
            EnableError::Other { .. } | EnableError::BadAnswer(_) => {
                "The phone answered something this program does not know: update the companion and this program."
            }
        }
    }
}

impl fmt::Display for EnableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EnableError::Other { code } => write!(f, "the phone refused the relay ({code})"),
            EnableError::BadAnswer(m) => write!(f, "the phone's relay answer is wrong: {m}"),
            EnableError::BadRequest { field } => write!(f, "bad relay request ({field})"),
            other => write!(f, "the relay is not available: {}", other.next_step()),
        }
    }
}

impl std::error::Error for EnableError {}

/// What the phone's handler of `relay.enable` sees of its session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhoneState {
    pub authenticated: bool,
    pub sealed: bool,
    pub pin_current: bool,
    pub relay_enabled: bool,
    pub switch: bool,
    pub adbd_secure: bool,
    pub notifications: bool,
    pub other_relay_sessions: u32,
}

impl Default for PhoneState {
    fn default() -> Self {
        PhoneState {
            authenticated: true,
            sealed: true,
            pin_current: true,
            relay_enabled: false,
            switch: true,
            adbd_secure: true,
            notifications: true,
            other_relay_sessions: 0,
        }
    }
}

/// An error answer: code, `data`, and for `bad_request` the field.
#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub code: &'static str,
    pub field: Option<&'static str>,
    pub data: Value,
}

fn refuse(code: &'static str, data: Value) -> Refusal {
    Refusal {
        code,
        field: None,
        data,
    }
}

fn param(req: &Value, name: &'static str) -> Result<Option<u64>, Refusal> {
    match req.get(name) {
        None => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) if n <= PARAM_MAX => Ok(Some(n)),
            // (below 0, above 2147483647, a fraction, text, a boolean)
            _ => Err(Refusal {
                code: "bad_request",
                field: Some(name),
                data: json!({"field": name}),
            }),
        },
    }
}

/// The phone's answer to `relay.enable`, in the document's order (the first
/// matching rule applies): the reference for the fake companion and for
/// the `enable` cases of the fixture.
pub fn decide(state: &PhoneState, req: &Value) -> Result<Agreed, Refusal> {
    if !state.authenticated {
        return Err(refuse("handshake_required", Value::Null));
    }
    if req.get("ver").and_then(Value::as_u64) != Some(VER) {
        return Err(Refusal {
            code: "bad_request",
            field: Some("ver"),
            data: json!({"field": "ver"}),
        });
    }
    let silence = param(req, "silence_ms")?;
    let window = param(req, "window")?;
    if !state.sealed || !state.pin_current {
        return Err(refuse("denied", Value::Null));
    }
    if state.relay_enabled {
        return Err(refuse("busy", json!({"reason": "already_enabled"})));
    }
    if !state.switch {
        return Err(refuse("opt_in_required", json!({"optin": "relay"})));
    }
    if !state.adbd_secure {
        return Err(refuse("unavailable", json!({"reason": "adbd_not_secure"})));
    }
    if !state.notifications {
        return Err(refuse(
            "unavailable",
            json!({"reason": "notifications_off"}),
        ));
    }
    if state.other_relay_sessions >= 2 {
        return Err(refuse("busy", json!({"reason": "relay_sessions"})));
    }
    let silence = silence
        .map(|n| {
            n.clamp(
                SILENCE_MIN.as_millis() as u64,
                SILENCE_MAX.as_millis() as u64,
            )
        })
        .unwrap_or(SILENCE_DEFAULT.as_millis() as u64);
    let window = window
        .map(|n| n.clamp(WINDOW_MIN as u64, WINDOW_MAX as u64) as u32)
        .unwrap_or(WINDOW_DEFAULT);
    Ok(Agreed {
        max_streams: super::mux::MAX_STREAMS as u32,
        silence: Duration::from_millis(silence),
        window,
    })
}

/// The answer's `result` object for an agreement.
pub fn answer(a: &Agreed) -> Value {
    json!({
        "ok": true,
        "ver": VER,
        "max_streams": a.max_streams,
        "frame_max": FRAME_MAX,
        "silence_ms": a.silence.as_millis() as u64,
        "window": a.window,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_answer_round_trip() {
        let req = request(Duration::from_secs(20), 65536);
        let a = decide(&PhoneState::default(), &req).unwrap();
        assert_eq!(a.window, 65536);
        assert_eq!(read_answer(&answer(&a)).unwrap(), a);
    }

    #[test]
    fn a_phone_that_agrees_to_other_limits_is_refused() {
        let a = Agreed {
            max_streams: 4,
            silence: Duration::from_secs(10),
            window: 65536,
        };
        for (k, v) in [
            ("frame_max", json!(65536)),
            ("window", json!(1024)),
            ("silence_ms", json!(5)),
            ("max_streams", json!(0)),
            ("ver", json!(2)),
            ("ok", json!(false)),
        ] {
            let mut j = answer(&a);
            j[k] = v;
            assert!(
                matches!(read_answer(&j), Err(EnableError::BadAnswer(_))),
                "{k}"
            );
        }
    }

    #[test]
    fn window_for_a_link() {
        assert_eq!(window_for_link(1_000_000), 62_500);
        assert_eq!(window_for_link(100_000), WINDOW_MIN);
        assert_eq!(window_for_link(8_000_000), 500_000);
        assert_eq!(window_for_link(10_000_000_000), WINDOW_MAX);
    }
}
