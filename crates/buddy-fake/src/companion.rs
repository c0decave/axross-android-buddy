//! A fake axross companion, protocol 2 revision 3, as the phone's side of
//! `localabstract:axross-companion`: the token from the shell's `am start`,
//! the mutual HMAC handshake, the opt-ins, the consent, a JPEG stream with
//! the companion's drop policy (at most 6 queued), input and clipboard
//! recorded for the tests - and hostile modes: an impostor without the
//! token, a companion that dies after N pictures.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded, select};
use ring::{digest, hmac};
use serde_json::{Value, json};

use crate::{Peer, Slot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consent {
    /// The user allows at once.
    Auto,
    /// The user says no.
    Deny,
    /// The user does not answer.
    Never,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeSend {
    pub client_ref: Option<String>,
    pub send_id: u64,
    pub recipients: Vec<String>,
    pub state: String,
}

/// What the tests set and read.
#[derive(Clone, Debug)]
pub struct FakeCompanion {
    // --- revision 6: its own key and the sealed channel (review net-1 N4) ---
    /// The Keystore key: None, a companion that has none.
    pub identity: Option<crate::secure::FakeIdentity>,
    /// It offers the exchange (capability auth.key): off, a companion that
    /// names a key but has no exchange (a downgrade).
    pub offers_exchange: bool,
    /// The buddy key (alg, public key) the phone pinned at pairing.
    pub paired_buddy: Option<(String, Vec<u8>)>,
    /// The number the phone's screen shows while a pairing waits.
    pub shown_sas: Option<String>,
    /// Pairings that did not end in two yes (a cancel, a no, a nonce that
    /// was not the one committed to); three lock the phone out.
    pub pair_strikes: u32,
    /// The phone signs a hello other than the one it sent (what a relay
    /// that edits the hello makes of the exchange).
    pub signs_another_hello: bool,
    /// The phone's user confirms a pairing when asked.
    pub user_confirms: bool,
    /// As the real companion once it holds a computer's key (review net-2
    /// R3.3, R7): a session that is not sealed is served nothing,
    /// `pair.begin` over the pin needs a sealed session, `pair.forget`
    /// works only on one.
    pub enforce_pin: bool,
    /// Every byte the socket received, as a listener on the link sees it.
    pub wire_in: Arc<Mutex<Vec<u8>>>,
    /// Every byte it sent.
    pub wire_out: Arc<Mutex<Vec<u8>>>,
    /// The sealed relay (capability `relay`, revision 6): None, a companion
    /// without it.
    pub relay: Option<crate::relay::FakeRelay>,
    /// Sealed sessions opened.
    pub sealed_sessions: u32,
    pub tokens: Vec<String>,
    pub revision: u64,
    pub screen: bool,
    pub control: bool,
    pub clipboard_optin: bool,
    /// The phone's clock ran this much further since `hello` than the
    /// computer's (a suspend there, drift): input's `not_after_ms`.
    pub clock_ahead_ms: u64,
    pub accessibility: bool,
    pub display: (u32, u32),
    pub consent: Consent,
    /// A consent given and not used yet.
    pub consent_ready: bool,
    /// Proves nothing (does not hold the token).
    pub impostor: bool,
    pub fps: u32,
    /// The session closes after this many pictures (a crash, a kill).
    pub close_after_frames: Option<u32>,
    pub frames: Arc<Vec<Vec<u8>>>,
    pub frame_size: (u32, u32),
    pub inputs: Vec<(String, Value)>,
    /// The H.264 stream sends one broken delta (the buddy's decoder fails on
    /// it: a gap, a key frame asked for) after this many frames.
    pub broken_delta_at: Option<u64>,
    /// The first this many `screen.keyframe` requests are answered but not
    /// done (a request lost by the encoder).
    pub ignore_keyframes: u32,
    /// When `screen.keyframe` was asked for.
    pub keyframe_requests: Vec<std::time::Instant>,
    /// Each call of a method named here takes this long on the phone (its
    /// answer comes that much later; the method's own check of
    /// `not_after_ms` is made as it arrives, as the companion does): a
    /// real phone's accessibility work, the typing tests' latency.
    pub call_delay_ms: std::collections::BTreeMap<String, u64>,
    /// Every `input.*` and `window.foreground` call as it was answered:
    /// when, the method, its parameters, whether it was done (ok).
    pub input_log: Vec<(std::time::Instant, String, Value, bool)>,
    pub clipboard: Option<String>,
    pub streams_started: u32,
    /// The screen additions (screen.lowlatency, screen.adapt, screen.clock,
    /// screen.maxage, input.touch) offered.
    pub stream_extras: bool,
    /// Each started stream's codec ("h264" or "jpeg"), in order.
    pub codecs: Vec<String>,
    pub dropped: Arc<AtomicU64>,
    pub sent: Arc<AtomicU64>,
    // --- messages (protocol 2) ---
    pub store: String,
    pub next_id: u64,
    pub dropped_through: u64,
    pub sends: Vec<FakeSend>,
    /// client_refs handed to the radio, once per actual send (a duplicate
    /// send shows as the same ref twice).
    pub transmitted: Vec<String>,
    /// client_refs being checked (sms.status: pending).
    pub checking: Vec<String>,
    /// sms.send waits this long before it accepts.
    pub send_delay_ms: u64,
    /// sms.send is accepted, then the connection dies before the answer.
    pub drop_send_answer: bool,
    /// No "pending" while checking (a not_found instead).
    pub no_pending: bool,
    /// sms.send is refused with this code.
    pub refuse_send: Option<String>,
    pub contacts: Vec<Value>,
    pub threads: Vec<Value>,
    pub messages: std::collections::BTreeMap<u64, Vec<Value>>,
    /// The writers of authenticated sessions (for screen.state).
    pub hub: Arc<Mutex<Vec<Sender<Vec<u8>>>>>,
    /// This run of the companion, and its sessions still open (named
    /// "<instance>:<n>"; one leaves the list when its reader has read its
    /// last request) - what proves "never accepted" (chaos BUG-08).
    pub instance: String,
    pub open_sessions: Vec<String>,
    pub next_session: u64,
    /// Says its sessions (hello's "session", not_found's "open_sessions");
    /// off: a companion before that.
    pub says_sessions: bool,
    // --- revision 4 (messenger apps) ---
    /// The switches of revision 4.
    pub clipboard_read: bool,
    /// The capability `clipboard.image` (off: a companion before it).
    pub clip_image: bool,
    pub share: bool,
    pub notifications_optin: bool,
    /// The focused field (None: no editable one).
    pub focus: Option<FakeField>,
    /// Once input.focus has answered, the focus moves here (a dialog came
    /// up, the user tapped elsewhere).
    pub focus_moves_to: Option<Option<FakeField>>,
    /// What input.text appended, per field name.
    pub typed: std::collections::BTreeMap<String, String>,
    /// window.foreground's answer.
    pub foreground: String,
    /// Runtime permissions it lacks (short names): what needs one is
    /// answered permission_denied (threads and messages READ_SMS, contacts
    /// READ_CONTACTS).
    pub denied: Vec<String>,
    /// The phone's clipboard as clipboard.get reads it.
    pub phone_clip: Option<String>,
    pub phone_clip_image: Option<(String, Vec<u8>)>,
    /// ClipboardReadActivity was started (the read can go on).
    pub clip_activity: bool,
    /// The mirrored notifications, and what was done with them.
    pub notes: Vec<Value>,
    pub opened: Vec<String>,
    pub replies: Vec<(String, String)>,
    // --- review 4 ---
    /// The tokens input.focus gave, and for which field.
    pub issued: std::collections::BTreeMap<String, FakeField>,
    /// input.enter done, per field name.
    pub enters: Vec<String>,
    pub keep_awake_optin: bool,
    /// The screen kept on for a session (screen.keep_awake).
    pub awake: bool,
    /// The phone's clip is marked sensitive.
    pub phone_clip_sensitive: bool,
    /// Whether Android lets the companion press Enter (11+).
    pub can_enter: bool,
    /// Revision 4 from buddy review 5: input.check.
    pub can_check: bool,
    /// From buddy review 6: input.key (the companion edits the field).
    pub can_key: bool,
    /// The cursor per field name (characters from the start; none: at
    /// the end), as input.key moves it and input.text inserts there.
    pub cursor: std::collections::BTreeMap<String, usize>,
    /// The next this many input.text calls answer gesture_failed (the
    /// field did not take the text).
    pub fail_text: u32,
    /// optins.show: the shell may open the app at a switch (an older
    /// companion: false). Which switch was opened, the test reads from the
    /// phone's `commands` (the `am start`).
    pub can_show_optin: bool,
    /// input.enter's `sent` (None: not said, as companion 0.2.1).
    pub enter_sent: Option<bool>,
    /// After input.enter the focus moves here (the app took Enter as
    /// "done" or "next").
    pub focus_after_enter: Option<Option<FakeField>>,
    // --- revision 5 (the radio's state) ---
    /// `telephony.info`'s answer: Some advertises the capability
    /// `telephony.info` (and revision 5) and answers with it; None (the
    /// default) is a companion before revision 5, or one of revision 5
    /// without an answer (`unknown_method`).
    pub telephony_info: Option<Value>,
    // --- revision 5 (messages missing, RCS) ---
    /// Android's store with its views and filters (None: `threads` and
    /// `messages` above answer as they are, as before).
    pub telephony: Option<crate::telephony::FakeTelephony>,
    /// The chat copy's switch and what it kept (chats.list's messages,
    /// newest first).
    pub chat_copy: bool,
    pub chats: Vec<Value>,
    // --- buddy 0.2.0: exports, the restore, the call log ---
    /// MMS parts' data by part id (mms.part_data): (mime, bytes).
    pub part_data: std::collections::BTreeMap<u64, (String, Vec<u8>)>,
    /// Companion 0.3.1's additions within revision 5 (mms.thumbnail,
    /// thread.open): off, as a companion 0.3.0.
    pub v031: bool,
    /// The threads thread.open opened.
    pub opened_threads: Vec<u64>,
    /// Revision 5's messages.stats answer (None: no such capability).
    pub stats: Option<Value>,
    /// The call log as calls.list gives it (None: no such capability,
    /// as every companion before the calllog branch).
    pub calls: Option<Vec<Value>>,
    /// What the phone's user answers a restore: "approved", "denied",
    /// "not_default_sms_app", "expired", or "never" (no answer).
    pub restore_answer: String,
    /// The SMS a restore wrote (as the chunks gave them).
    pub restored: Vec<Value>,
    /// How many `backup.restore.end` the companion was sent.
    pub restore_ends: u32,
    /// The SMS on the phone a restore skips (address, date, box, body).
    pub restore_have: Vec<(String, u64, String, String)>,
    // --- buddy 0.3.0: the local cache ---
    /// Every request after the handshake (method, params), in order - what
    /// a sync asked of the phone (the newest 20000 kept).
    pub requests: Vec<(String, Value)>,
    /// messages.list of these conversations answers `internal` (a read
    /// that fails: the cache marks the conversation not synced).
    pub fail_threads: Vec<u64>,
}

/// A focused field as revision 4's input.focus names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeField {
    /// The node (as the companion tells nodes apart).
    pub name: String,
    pub package: String,
    pub password: bool,
    pub multiline: bool,
    /// The conversation around it (the window's title, the toolbar).
    pub context: String,
}

impl FakeField {
    /// A chat's input field in `package` (its name from `n`).
    pub fn chat(package: &str, n: u8) -> FakeField {
        FakeField {
            name: format!("{:02x}", n).repeat(16),
            package: package.into(),
            password: false,
            multiline: true,
            context: format!("chat {n}"),
        }
    }

    /// The same compose box (the same view, reused) in another chat.
    pub fn in_chat(&self, context: &str) -> FakeField {
        FakeField {
            context: context.into(),
            ..self.clone()
        }
    }
}

impl FakeCompanion {
    /// How many requests of `method` were made.
    pub fn asked(&self, method: &str) -> usize {
        self.requests.iter().filter(|(m, _)| m == method).count()
    }

    /// The switches as hello, status and ping say them.
    pub fn optins(&self) -> Value {
        let mut o = json!({"screen": self.screen, "control": self.control, "clipboard": self.clipboard_optin,
               "clipboard_read": self.clipboard_read, "share": self.share,
               "notifications": self.notifications_optin, "keep_awake": self.keep_awake_optin,
               "chat_copy": self.chat_copy});
        if let Some(r) = &self.relay {
            o["relay"] = json!(r.switch());
        }
        o
    }

    /// The phone's user tapped a switch in the app: it is set, and every
    /// authenticated session is told at once (`optins.changed`).
    pub fn set_optin(&mut self, name: &str, on: bool) {
        match name {
            "screen" => self.screen = on,
            "control" => self.control = on,
            "clipboard" => self.clipboard_optin = on,
            "clipboard_read" => self.clipboard_read = on,
            "share" => self.share = on,
            "notifications" => self.notifications_optin = on,
            "keep_awake" => self.keep_awake_optin = on,
            "chat_copy" => self.chat_copy = on,
            "relay" => {
                let Some(r) = &self.relay else { return };
                r.set_switch(on);
                if !on {
                    r.end(buddy_companion::relay::end::EndReason::SwitchedOff);
                }
            }
            _ => return,
        }
        let f = json_frame(&json!({"event": "optins.changed", "data": self.optins()}));
        for tx in self.hub.lock().unwrap().iter() {
            let _ = tx.try_send(f.clone());
        }
    }

    /// A notification of `package` mirrored now (and pushed to the sessions).
    pub fn post_note(
        &mut self,
        key: &str,
        package: &str,
        title: &str,
        text: &str,
        can_reply: bool,
    ) {
        let n = json!({"key": key, "package": package, "title": title, "text": text,
                       "when": 1_700_000_000_000u64, "can_reply": can_reply});
        self.notes.retain(|x| x["key"] != key);
        self.notes.push(n.clone());
        let f = json_frame(&json!({"event": "notification.posted", "data": n}));
        for tx in self.hub.lock().unwrap().iter() {
            let _ = tx.try_send(f.clone());
        }
    }
}

impl FakeCompanion {
    /// Everything allowed, the consent given at once, 30 pictures a second.
    pub fn new() -> FakeCompanion {
        let (w, h) = (90u32, 160u32);
        let frames: Vec<Vec<u8>> = [[220u8, 40, 40], [40, 200, 60], [40, 60, 220]]
            .iter()
            .map(|c| {
                let pic = buddy_media::Rgba {
                    width: w,
                    height: h,
                    pixels: [c[0], c[1], c[2], 255].repeat((w * h) as usize),
                };
                buddy_media::encode_jpeg(&pic, 80).unwrap()
            })
            .collect();
        FakeCompanion {
            identity: None,
            relay: None,
            offers_exchange: true,
            paired_buddy: None,
            shown_sas: None,
            pair_strikes: 0,
            signs_another_hello: false,
            user_confirms: true,
            enforce_pin: false,
            wire_in: Arc::new(Mutex::new(Vec::new())),
            wire_out: Arc::new(Mutex::new(Vec::new())),
            sealed_sessions: 0,
            tokens: Vec::new(),
            revision: 4,
            screen: true,
            control: true,
            clipboard_optin: true,
            clock_ahead_ms: 0,
            accessibility: true,
            display: (1080, 1920),
            consent: Consent::Auto,
            consent_ready: false,
            impostor: false,
            fps: 30,
            close_after_frames: None,
            frames: Arc::new(frames),
            frame_size: (w, h),
            inputs: Vec::new(),
            broken_delta_at: None,
            ignore_keyframes: 0,
            keyframe_requests: Vec::new(),
            call_delay_ms: std::collections::BTreeMap::new(),
            input_log: Vec::new(),
            clipboard: None,
            streams_started: 0,
            stream_extras: false,
            codecs: Vec::new(),
            dropped: Arc::new(AtomicU64::new(0)),
            sent: Arc::new(AtomicU64::new(0)),
            hub: Arc::new(Mutex::new(Vec::new())),
            instance: "a1b2c3d4".into(),
            open_sessions: Vec::new(),
            next_session: 1,
            says_sessions: true,
            clipboard_read: true,
            clip_image: false,
            share: true,
            notifications_optin: true,
            focus: Some(FakeField::chat("com.whatsapp", 1)),
            focus_moves_to: None,
            typed: std::collections::BTreeMap::new(),
            foreground: "com.whatsapp".into(),
            denied: Vec::new(),
            phone_clip: None,
            phone_clip_image: None,
            clip_activity: false,
            notes: Vec::new(),
            opened: Vec::new(),
            replies: Vec::new(),
            issued: std::collections::BTreeMap::new(),
            enters: Vec::new(),
            keep_awake_optin: false,
            awake: false,
            phone_clip_sensitive: false,
            can_enter: true,
            can_check: true,
            can_key: true,
            cursor: std::collections::BTreeMap::new(),
            fail_text: 0,
            can_show_optin: true,
            enter_sent: None,
            focus_after_enter: None,
            telephony: None,
            telephony_info: None,
            chat_copy: false,
            chats: Vec::new(),
            part_data: Default::default(),
            v031: false,
            opened_threads: Vec::new(),
            stats: None,
            calls: None,
            restore_answer: "approved".into(),
            restored: Vec::new(),
            restore_ends: 0,
            restore_have: Vec::new(),
            requests: Vec::new(),
            fail_threads: Vec::new(),
            // (each companion made has a store of its own, as each install
            // on a phone has)
            store: nonce()[..32].to_owned(),
            next_id: 1_530_497_217,
            dropped_through: 1_530_496_950,
            sends: Vec::new(),
            transmitted: Vec::new(),
            checking: Vec::new(),
            send_delay_ms: 0,
            drop_send_answer: false,
            no_pending: false,
            refuse_send: None,
            contacts: vec![json!({"id": 42, "lookup_key": "k42", "name": "Ada Lovelace", "starred": true,
                "has_photo": false, "numbers": [{"number": "+1 555-521-5554", "normalized": "+15555215554", "type": "mobile", "label": null}]})],
            threads: vec![
                json!({"id": 5, "date": 1_764_150_000_000u64, "message_count": 2, "unread_count": 1, "snippet": "See you",
                    "read": false, "has_attachment": false, "error": false, "archived": false,
                    "recipients": [{"address": "+15555215554", "contact_id": 42, "name": "Ada Lovelace"}]}),
                json!({"id": 6, "date": 1_764_000_000_000u64, "message_count": 1, "unread_count": 0, "snippet": "\u{202e}reversed",
                    "read": true, "has_attachment": false, "error": false, "archived": false,
                    "recipients": [{"address": "+15555550000", "contact_id": null, "name": null}]}),
            ],
            messages: [(5u64, vec![
                json!({"kind": "sms", "id": 2, "thread_id": 5, "address": "+15555215554", "date": 1_764_150_000_000u64,
                    "date_sent": 0, "box": "inbox", "read": false, "seen": true, "status": "none", "body": "See you",
                    "sub_id": 1, "locked": false, "error_code": 0}),
                json!({"kind": "sms", "id": 1, "thread_id": 5, "address": "+15555215554", "date": 1_764_140_000_000u64,
                    "date_sent": 0, "box": "sent", "read": true, "seen": true, "status": "complete", "body": "Hello Ada",
                    "sub_id": 1, "locked": false, "error_code": 0}),
            ]), (6u64, vec![
                json!({"kind": "sms", "id": 3, "thread_id": 6, "address": "+15555550000", "date": 1_764_000_000_000u64,
                    "date_sent": 0, "box": "inbox", "read": true, "seen": true, "status": "none", "body": "\u{202e}reversed",
                    "sub_id": 1, "locked": false, "error_code": 0}),
            ])].into_iter().collect(),
        }
    }

    /// The send store lost (app data cleared): a new id, nothing kept.
    pub fn lose_store(&mut self) {
        self.store = "0123456789abcdef0123456789abcdef".into();
        self.sends.clear();
        self.dropped_through = 0;
        self.next_id = 7_000_000;
    }

    /// The store drops everything up to its newest send (by age, by cap).
    pub fn drop_all_sends(&mut self) {
        if let Some(m) = self.sends.iter().map(|s| s.send_id).max() {
            self.dropped_through = self.dropped_through.max(m);
        }
        self.sends.clear();
    }
}

impl Default for FakeCompanion {
    fn default() -> Self {
        Self::new()
    }
}

pub const PACKAGE: &str = "io.github.c0decave.axross.companion";
pub const APK_PATH: &[u8] = b"/data/app/~~c==/io.github.c0decave.axross.companion-d==/base.apk";
pub const APK: &[u8] = b"PK\x03\x04 the fake companion's APK";

/// What a fake companion APK's dex carries when the ADB helpers are inside
/// it (the companion 0.4.0 and newer: axross-android-companion's
/// docs/HELPERS-IN-APK.md), then the helpers' version and `;`.
pub const HELPERS_MARKER: &[u8] = b"axross-fake-helpers-in-apk version=";

/// A fake `classes.dex` with the helpers inside, of *version* (stored, not
/// deflated, in a test's APK: the fake finds the marker in the file).
pub fn helpers_dex(version: &str) -> Vec<u8> {
    let mut d = b"dex\n035\0".to_vec();
    d.extend_from_slice(HELPERS_MARKER);
    d.extend_from_slice(version.as_bytes());
    d.push(b';');
    d
}

/// What a CLASSPATH file holds for a helper whose own jar is *jar*: None
/// no helper; Some(None) that jar (the version: the fake helper's own);
/// Some(Some(v)) a companion APK with the helpers of version v inside.
pub fn helper_code(data: &[u8], jar: &[u8]) -> Option<Option<String>> {
    if data == jar {
        return Some(None);
    }
    let at = data
        .windows(HELPERS_MARKER.len())
        .position(|w| w == HELPERS_MARKER)?;
    let rest = &data[at + HELPERS_MARKER.len()..];
    let end = rest.iter().position(|&c| c == b';')?;
    Some(Some(String::from_utf8_lossy(&rest[..end]).into_owned()))
}

/// A file changed between a check and a start: before the `sha256sum` of
/// `path` that comes after `after` of them, its bytes become `data` (None:
/// the file is gone - the package moved, as an update does).
#[derive(Clone, Debug)]
pub struct SwapAt {
    pub path: Vec<u8>,
    pub after: usize,
    pub data: Option<Vec<u8>>,
    /// The hashes of `path` so far.
    pub seen: usize,
}

pub fn sha256_hex(b: &[u8]) -> String {
    digest::digest(&digest::SHA256, b)
        .as_ref()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn token_id(t: &str) -> String {
    sha256_hex(t.as_bytes())[..32].to_owned()
}

fn proof(token: &str, role: &str, a: &str, b: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    let tag = hmac::sign(
        &key,
        format!("axross-companion-2 {role} {a} {b}").as_bytes(),
    );
    tag.as_ref().iter().map(|x| format!("{x:02x}")).collect()
}

fn nonce() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut b).unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn json_frame(v: &Value) -> Vec<u8> {
    let t = serde_json::to_vec(v).unwrap();
    let mut out = ((t.len() + 1) as u32).to_be_bytes().to_vec();
    out.push(1);
    out.extend_from_slice(&t);
    out
}

fn media_frame(stream: u32, pts: u64, jpeg: &[u8]) -> Vec<u8> {
    media_frame_of(stream, 3, true, pts, jpeg)
}

/// A MEDIA frame: type 1 H.264 config, 2 H.264, 3 JPEG.
fn media_frame_of(stream: u32, kind: u8, key: bool, pts: u64, data: &[u8]) -> Vec<u8> {
    let mut out = ((1 + 14 + data.len()) as u32).to_be_bytes().to_vec();
    out.push(3);
    out.extend_from_slice(&stream.to_be_bytes());
    out.push(kind);
    out.push(key as u8);
    out.extend_from_slice(&pts.to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// The shell's `am start ...` reaching the companion: a token, or the
/// consent screen.
pub(crate) fn am(slot: &Slot, component: &str, token: Option<&str>) {
    let mut p = slot.phone.lock().unwrap();
    let Some(c) = p.companion.as_mut() else {
        return;
    };
    if !component.starts_with(PACKAGE) {
        return;
    }
    if component.ends_with("CompanionService") || component.ends_with("ShellStartActivity") {
        if let Some(t) = token
            && t.len() == 64
        {
            c.tokens.retain(|x| x != t);
            c.tokens.push(t.to_owned());
            if c.tokens.len() > 8 {
                c.tokens.remove(0);
            }
        }
        p.abstract_sockets.insert("axross-companion".into());
    } else if component.ends_with("ClipboardReadActivity") {
        // (only for a waiting read with the switch on, as the real one)
        if c.clipboard_read {
            c.clip_activity = true;
        }
    } else if component.ends_with("ScreenCaptureActivity") {
        let ev = if !c.screen {
            Some(json!({"state": "denied", "reason": "opt_in_required"}))
        } else {
            match c.consent {
                Consent::Auto => {
                    c.consent_ready = true;
                    Some(json!({"state": "ready"}))
                }
                Consent::Deny => Some(json!({"state": "denied", "reason": "user"})),
                Consent::Never => None,
            }
        };
        if let Some(data) = ev {
            let f = json_frame(&json!({"event": "screen.state", "data": data}));
            for tx in c.hub.lock().unwrap().iter() {
                let _ = tx.try_send(f.clone());
            }
        }
    }
}

/// What the listener on the link sees: the bytes the socket received.
struct Tap {
    inner: crate::Sock,
    tap: Option<Arc<Mutex<Vec<u8>>>>,
}

impl Read for Tap {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(b)?;
        if let Some(t) = &self.tap {
            let mut t = t.lock().unwrap();
            if t.len() < 64 << 20 {
                t.extend_from_slice(&b[..n]);
            }
        }
        Ok(n)
    }
}

/// A frame from the computer.
enum In {
    Json(Value),
    Relay(Vec<u8>),
    /// A blob chunk of the client's: id, bytes (all of one blob arrive
    /// before the request that names it).
    Blob(u32, Vec<u8>),
}

fn blob_of(p: &[u8]) -> io::Result<Option<In>> {
    if p.len() < 5 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let id = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
    Ok(Some(In::Blob(id, p[5..].to_vec())))
}

fn read_frame(
    s: &mut impl Read,
    opener: &mut Option<crate::secure::Half>,
) -> io::Result<Option<In>> {
    let mut head = [0u8; 5];
    s.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    match opener {
        // (an encrypted session takes nothing but sealed frames)
        Some(half) => {
            if !(18..=(16 << 20) + 17).contains(&len) || head[4] != 4 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut b = vec![0u8; len - 1];
            s.read_exact(&mut b)?;
            let inner = half.open(b).ok_or(io::ErrorKind::InvalidData)?;
            match inner.first() {
                Some(&1) => Ok(serde_json::from_slice(&inner[1..]).ok().map(In::Json)),
                Some(&2) => blob_of(&inner[1..]),
                Some(&crate::relay::KIND_RELAY) => Ok(Some(In::Relay(inner[1..].to_vec()))),
                _ => Err(io::ErrorKind::InvalidData.into()),
            }
        }
        None => {
            if len == 0 || len > 16 << 20 || !(1..=2).contains(&head[4]) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut b = vec![0u8; len - 1];
            s.read_exact(&mut b)?;
            if head[4] == 2 {
                return blob_of(&b);
            }
            Ok(serde_json::from_slice(&b).ok().map(In::Json))
        }
    }
}

fn ok(id: &Value, result: Value) -> Vec<u8> {
    json_frame(&json!({"id": id, "ok": true, "result": result}))
}

fn err_msg(id: &Value, code: &str, message: &str) -> Vec<u8> {
    json_frame(
        &json!({"id": id, "ok": false, "error": {"code": code, "message": message, "data": Value::Null}}),
    )
}

fn err(id: &Value, code: &str, data: Value) -> Vec<u8> {
    json_frame(
        &json!({"id": id, "ok": false, "error": {"code": code, "message": code, "data": data}}),
    )
}

struct Stream {
    stop: Arc<AtomicBool>,
    /// screen.keyframe asked (the H.264 stream sends one next).
    key: Arc<AtomicBool>,
}

/// A pairing waiting for the phone's user: the buddy's algorithm and key,
/// and both nonces.
/// (algorithm, key, commitment, the phone's nonce, the buddy's nonce once
/// revealed and checked).
type Pairing = (String, Vec<u8>, Vec<u8>, Vec<u8>, Option<Vec<u8>>);

/// One session, until the client leaves.
pub(crate) fn serve(peer: &mut Peer, slot: &Slot) -> io::Result<()> {
    let tap_in = slot
        .phone
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .map(|c| (c.wire_in.clone(), c.wire_out.clone()));
    let mut reader = Tap {
        inner: peer.stream.linked_clone(true)?,
        tap: tap_in.as_ref().map(|t| t.0.clone()),
    };
    let writer_stream = peer.stream.linked_clone(false)?;
    let tap_out = tap_in.map(|t| t.1);
    let mut opener: Option<crate::secure::Half> = None;
    let mode = peer.mode;
    // the writer: answers and events (blocking), pictures (at most 6 queued)
    let (ctrl_tx, ctrl_rx) = bounded::<Vec<u8>>(256);
    let (media_tx, media_rx) = bounded::<Vec<u8>>(6);
    let writer = thread::spawn(move || {
        write_loop(
            Peer {
                stream: writer_stream,
                mode,
            },
            ctrl_rx,
            media_rx,
            tap_out,
        )
    });
    let mut token: Option<String> = None;
    let mut nonces: Option<(String, String)> = None;
    let mut authed = false;
    let mut client_blobs: std::collections::HashMap<u32, Vec<u8>> = Default::default();
    let mut stream: Option<Stream> = None;
    // when hello came (input's "not_after_ms" counts from here: chaos BUG-15)
    let mut hello_at: Option<std::time::Instant> = None;
    let mut session_name: Option<String> = None;
    // a pairing waiting for the phone's user: the buddy's key and both nonces
    let mut pending_pair: Option<Pairing> = None;
    // SHA-256 of the hello answer as sent: the secure exchange binds it
    let mut hello_hash: Vec<u8> = Vec::new();
    let companion = || slot.phone.lock().unwrap().companion.clone().unwrap();
    // the relay's frames go here once `relay.enable` agreed
    let mut relay_in: Option<Sender<Vec<u8>>> = None;
    // the key this session was sealed with (rule 3: a pin that changed since)
    let mut sealed_with: Option<(String, Vec<u8>)> = None;
    let result = (|| -> io::Result<()> {
        loop {
            let v = match read_frame(&mut reader, &mut opener)? {
                None => return Ok(()),
                Some(In::Json(v)) => v,
                Some(In::Blob(id, data)) => {
                    client_blobs.entry(id).or_default().extend_from_slice(&data);
                    continue;
                }
                Some(In::Relay(p)) => {
                    let Some(tx) = &relay_in else {
                        // (no relay on this session: a broken stream)
                        return Err(io::ErrorKind::InvalidData.into());
                    };
                    let _ = tx.send(p);
                    continue;
                }
            };
            let id = v.get("id").cloned().unwrap_or(Value::Null);
            let method = v
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let params = v.get("params").cloned().unwrap_or(json!({}));
            if authed && let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                if cc.requests.len() >= 20_000 {
                    cc.requests.drain(..10_000);
                }
                cc.requests.push((method.clone(), params.clone()));
            }
            let c = companion();
            let reply = match method.as_str() {
                "hello" => {
                    let tid = params.get("token_id").and_then(Value::as_str).unwrap_or("");
                    let cn = params
                        .get("client_nonce")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let Some(t) = c.tokens.iter().find(|t| token_id(t) == tid).cloned() else {
                        let _ = ctrl_tx.send(err(&id, "unknown_token", Value::Null));
                        return Ok(());
                    };
                    let sn = nonce();
                    let proof = if c.impostor {
                        nonce()
                    } else {
                        proof(&t, "companion", &cn, &sn)
                    };
                    token = Some(t);
                    nonces = Some((cn, sn.clone()));
                    hello_at = Some(std::time::Instant::now());
                    let mut caps: Vec<&str> = vec![
                        "contacts",
                        "threads",
                        "messages",
                        "mms.parts",
                        "mms.part_data",
                        "backup.restore",
                        "sms.send",
                        "sms.status",
                        "subscribe",
                        "sms.refs",
                        "sms.dropped",
                    ];
                    // (revision 3: the screen, input and the clipboard's set;
                    // a companion before it has none of them)
                    if c.revision >= 3 {
                        caps.extend([
                            "screen",
                            "screen.jpeg",
                            "screen.h264",
                            "input",
                            "input.expiry",
                            "clipboard.set",
                        ]);
                        if c.clip_image {
                            caps.push("clipboard.image");
                        }
                    }
                    // (a fixed messages.stats answer; revision 5 below lists
                    // it too - once)
                    if c.stats.is_some() && c.revision < 5 {
                        caps.push("messages.stats");
                    }
                    if c.calls.is_some() {
                        caps.push("calls.list");
                    }
                    if c.revision >= 4 {
                        // (revision 4: messenger apps)
                        caps.extend([
                            "input.focus",
                            "clipboard.get",
                            "window.foreground",
                            "share",
                            "notifications",
                            "input.enter",
                            "clipboard.clear",
                            "keep_awake",
                        ]);
                        if c.can_check {
                            caps.push("input.check");
                        }
                        if c.can_key {
                            caps.push("input.key");
                        }
                        if c.can_show_optin {
                            caps.push("optins.show");
                        }
                    }
                    // (revision 5: the radio's state; messages missing, RCS)
                    if c.revision >= 5 || c.telephony_info.is_some() {
                        caps.push("telephony.info");
                    }
                    if c.revision >= 5 {
                        caps.extend(["messages.stats", "chats"]);
                    }
                    if c.v031 {
                        // (companion 0.3.1, within revision 5)
                        caps.extend(["mms.thumbnail", "thread.open", "messages.search"]);
                    }
                    if c.identity.is_some() && c.offers_exchange {
                        caps.push("auth.key");
                        if c.relay.as_ref().is_some_and(|r| r.switch()) {
                            caps.push("relay");
                        }
                    }
                    if c.stream_extras {
                        // (the screen additions a later companion offers -
                        // the stream's latency and touch; by capability,
                        // not by a revision number)
                        caps.extend([
                            "screen.lowlatency",
                            "screen.adapt",
                            "screen.clock",
                            "screen.maxage",
                            "input.touch",
                        ]);
                    }
                    let name = {
                        let mut p = slot.phone.lock().unwrap();
                        let cc = p.companion.as_mut().unwrap();
                        let name = format!("{}:{}", cc.instance, cc.next_session);
                        cc.next_session += 1;
                        cc.open_sessions.push(name.clone());
                        name
                    };
                    session_name = Some(name.clone());
                    let hello_frame = ok(
                        &id,
                        json!({
                        "protocol": 2, "revision": if c.telephony_info.is_some() { c.revision.max(5) } else { c.revision }, "app": "axross-android-companion",
                        "app_version": "0.2.0", "app_version_code": 200, "package": PACKAGE,
                        "android": {"sdk_int": 35, "release": "15"},
                        "capabilities": caps,
                        "sends": {"store": c.store, "keep_ms": 86_400_000u64, "next_id": c.next_id, "dropped_through": c.dropped_through},
                        "limits": {}, "default_sms_app": false,
                        "permissions": c.denied.iter().map(|d| (d.clone(), json!(false))).collect::<serde_json::Map<String, Value>>(),
                        "optins": c.optins(),
                        "accessibility": {"enabled": c.accessibility},
                        "display": {"width": c.display.0, "height": c.display.1, "density": 420, "rotation": 0},
                        "session": if c.says_sessions { json!(session_name) } else { Value::Null },
                        "identity": c.identity.as_ref().map(|i| json!({
                            "alg": i.alg(), "pub": crate::secure::hex(&i.public())})),
                        "auth": {"companion_nonce": sn, "proof": proof}}),
                    );
                    hello_hash = if c.signs_another_hello {
                        crate::secure::sha256(&[&hello_frame[5..], b" "].concat())
                    } else {
                        crate::secure::sha256(&hello_frame[5..])
                    };
                    hello_frame
                }
                "auth" => {
                    let (Some(t), Some((cn, sn))) = (&token, &nonces) else {
                        let _ = ctrl_tx.send(err(&id, "bad_request", json!({"field": "method"})));
                        continue;
                    };
                    let p = params.get("proof").and_then(Value::as_str).unwrap_or("");
                    if p != proof(t, "client", sn, cn) {
                        let _ = ctrl_tx.send(err(&id, "auth_failed", Value::Null));
                        return Ok(());
                    }
                    authed = true;
                    c.hub.lock().unwrap().push(ctrl_tx.clone());
                    ok(&id, json!({}))
                }
                _ if !authed => {
                    let _ = ctrl_tx.send(err(&id, "handshake_required", Value::Null));
                    return Ok(());
                }
                // (a phone that holds a computer's key serves its sealed
                // channel only; pair.forget is for that channel alone)
                "pair.forget" if opener.is_some() => {
                    if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                        cc.paired_buddy = None;
                    }
                    // (the answer goes first, then every sealed session closes)
                    let _ = ctrl_tx.send(ok(&id, json!({})));
                    if let Some(r) = &c.relay {
                        r.end(buddy_companion::relay::end::EndReason::Forgotten);
                    }
                    continue;
                }
                "relay.enable" if c.relay.is_some() => {
                    let relay = c.relay.clone().unwrap();
                    let pin_current = c.paired_buddy.is_some() && c.paired_buddy == sealed_with;
                    match relay.decide(
                        authed,
                        opener.is_some(),
                        pin_current,
                        relay_in.is_some(),
                        &params,
                    ) {
                        Ok(a) => {
                            if let Some(early) = relay.frame_before_answer() {
                                let _ = ctrl_tx.send(early);
                            }
                            let _ =
                                ctrl_tx.send(ok(&id, buddy_companion::relay::enable::answer(&a)));
                            let (tx, rx) = crate::relay::inbound();
                            relay_in = Some(tx);
                            relay.start(a, rx, ctrl_tx.clone(), (*peer.stream).try_clone()?);
                            continue;
                        }
                        Err((code, data)) => err(&id, code, data),
                    }
                }
                // (one job per session)
                m if relay_in.is_some() && m != "ping" => err(&id, "denied", Value::Null),
                "pair.forget" => err_msg(&id, "denied", "only over the encrypted channel"),
                "pair.begin" if c.enforce_pin && c.paired_buddy.is_some() && opener.is_none() => {
                    err_msg(
                        &id,
                        "denied",
                        "this phone is paired already: forget the pairing on the phone first",
                    )
                }
                m if c.enforce_pin
                    && c.paired_buddy.is_some()
                    && opener.is_none()
                    && !m.starts_with("pair.")
                    && m != "secure.begin" =>
                {
                    err_msg(
                        &id,
                        "denied",
                        "this phone is paired with a computer's key: only its sealed channel is served",
                    )
                }
                // (the switches ride along: review 3, N3-M1)
                "ping" => ok(&id, json!({"time": 1, "optins": c.optins()})),
                "pair.begin" | "pair.reveal" | "pair.confirm" | "pair.cancel" | "secure.begin"
                    if c.identity.is_none() || !c.offers_exchange =>
                {
                    err(&id, "unknown_method", Value::Null)
                }
                "pair.begin" => {
                    let (Some(ident), Some((cn, sn))) = (&c.identity, &nonces) else {
                        let _ = ctrl_tx.send(err(&id, "unsupported", Value::Null));
                        continue;
                    };
                    let get = |k: &str| params.get(k).and_then(Value::as_str).unwrap_or("");
                    let (alg, bpub, commit) = (
                        get("buddy_alg").to_owned(),
                        crate::secure::unhex(get("buddy_pub")).unwrap_or_default(),
                        crate::secure::unhex(get("commit")).unwrap_or_default(),
                    );
                    if alg != "p256" || bpub.len() != 65 || commit.len() != 32 {
                        let _ =
                            ctrl_tx.send(err(&id, "bad_request", json!({"field": "buddy_pub"})));
                        continue;
                    }
                    // (three pairings that did not end in two yes: locked out)
                    if c.pair_strikes >= 3 {
                        let _ = ctrl_tx.send(err(&id, "busy", Value::Null));
                        continue;
                    }
                    if pending_pair.take().is_some()
                        && let Some(cc) = slot.phone.lock().unwrap().companion.as_mut()
                    {
                        cc.pair_strikes += 1;
                        cc.shown_sas = None;
                    }
                    let our = crate::secure::unhex(&nonce()).unwrap_or_default();
                    let _ = (cn, sn);
                    pending_pair = Some((alg, bpub, commit, our.clone(), None));
                    // (nothing is shown until the nonce is revealed and checked)
                    ok(
                        &id,
                        json!({"alg": ident.alg(), "pub": crate::secure::hex(&ident.public()),
                               "nonce": crate::secure::hex(&our)}),
                    )
                }
                "pair.reveal" => {
                    let (Some(ident), Some((cn, sn))) = (&c.identity, &nonces) else {
                        let _ = ctrl_tx.send(err(&id, "unsupported", Value::Null));
                        continue;
                    };
                    let bn = crate::secure::unhex(
                        params.get("nonce").and_then(Value::as_str).unwrap_or(""),
                    )
                    .unwrap_or_default();
                    let context = [cn.as_bytes(), sn.as_bytes()].concat();
                    match pending_pair.as_mut() {
                        Some((alg, bpub, commit, our, revealed))
                            if revealed.is_none()
                                && bn.len() == 32
                                && crate::secure::commitment(alg, bpub, &bn, &context)
                                    == *commit =>
                        {
                            let shown = crate::secure::sas(
                                alg,
                                bpub,
                                ident.alg(),
                                &ident.public(),
                                &bn,
                                our,
                                &context,
                            );
                            *revealed = Some(bn);
                            if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                                cc.shown_sas = Some(shown);
                            }
                            ok(&id, json!({}))
                        }
                        Some(_) => {
                            // (a nonce that is not the one committed to: the pairing is over)
                            pending_pair = None;
                            if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                                cc.pair_strikes += 1;
                            }
                            err(&id, "bad_commit", Value::Null)
                        }
                        None => err(&id, "bad_request", json!({"field": "pair"})),
                    }
                }
                "pair.confirm" => match pending_pair.take() {
                    Some((alg, bpub, _, _, Some(_))) if c.user_confirms => {
                        if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                            cc.paired_buddy = Some((alg, bpub));
                            cc.shown_sas = None;
                            cc.pair_strikes = 0;
                        }
                        ok(&id, json!({"paired": true}))
                    }
                    Some(_) => {
                        if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                            cc.pair_strikes += 1;
                            cc.shown_sas = None;
                        }
                        err(&id, "denied", Value::Null)
                    }
                    None => err(&id, "bad_request", json!({"field": "pair"})),
                },
                "pair.cancel" => {
                    if pending_pair.take().is_some()
                        && let Some(cc) = slot.phone.lock().unwrap().companion.as_mut()
                    {
                        cc.pair_strikes += 1;
                    }
                    if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                        cc.shown_sas = None;
                    }
                    ok(&id, json!({}))
                }
                "secure.begin" => {
                    let (Some(ident), Some((cn, sn))) = (&c.identity, &nonces) else {
                        let _ = ctrl_tx.send(err(&id, "unsupported", Value::Null));
                        continue;
                    };
                    let get = |k: &str| params.get(k).and_then(Value::as_str).unwrap_or("");
                    let (balg, bpub) = (
                        get("buddy_alg").to_owned(),
                        crate::secure::unhex(get("buddy_pub")).unwrap_or_default(),
                    );
                    // (only the buddy it was paired with)
                    if c.paired_buddy.as_ref() != Some(&(balg.clone(), bpub.clone())) {
                        let _ = ctrl_tx.send(err(&id, "unknown_buddy", Value::Null));
                        return Ok(());
                    }
                    let ceph = crate::secure::unhex(get("client_eph")).unwrap_or_default();
                    let chal = crate::secure::unhex(get("challenge")).unwrap_or_default();
                    let sig = crate::secure::unhex(get("sig")).unwrap_or_default();
                    let ipub = ident.public();
                    let bmsg = crate::secure::transcript(
                        "buddy",
                        cn,
                        sn,
                        &ceph,
                        &[],
                        &chal,
                        (&balg, &bpub),
                        (ident.alg(), &ipub),
                        &hello_hash,
                    );
                    if ceph.len() != 65
                        || chal.len() != 32
                        || !crate::secure::verify_buddy(&balg, &bpub, &bmsg, &sig)
                    {
                        let _ = ctrl_tx.send(err(&id, "auth_failed", Value::Null));
                        return Ok(());
                    }
                    let eph = crate::secure::Ephemeral::generate();
                    let cmsg = crate::secure::transcript(
                        "companion",
                        cn,
                        sn,
                        &ceph,
                        &eph.public,
                        &chal,
                        (&balg, &bpub),
                        (ident.alg(), &ipub),
                        &hello_hash,
                    );
                    let our_pub = eph.public.clone();
                    let Some(shared) = eph.agree(&ceph) else {
                        let _ = ctrl_tx.send(err(&id, "auth_failed", Value::Null));
                        return Ok(());
                    };
                    let (c2s, s2c) = crate::secure::derive(&shared, &cmsg);
                    sealed_with = Some((balg.clone(), bpub.clone()));
                    let reply = ok(
                        &id,
                        json!({"companion_eph": crate::secure::hex(&our_pub),
                               "sig": crate::secure::hex(&ident.sign(&cmsg))}),
                    );
                    let mut msg = SEAL_SWITCH.to_vec();
                    msg.extend_from_slice(&s2c);
                    msg.extend_from_slice(&reply);
                    let _ = ctrl_tx.send(msg);
                    opener = Some(crate::secure::Half::new(&c2s));
                    if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                        cc.sealed_sessions += 1;
                    }
                    continue;
                }
                "status" => ok(
                    &id,
                    json!({"optins": c.optins(),
                           "accessibility": {"enabled": c.accessibility}}),
                ),
                "subscribe" => ok(
                    &id,
                    json!({"events": params.get("events").cloned().unwrap_or(json!([]))}),
                ),
                "threads.list" | "messages.list" if c.denied.iter().any(|d| d == "READ_SMS") => {
                    err(&id, "permission_denied", json!({"permission": "READ_SMS"}))
                }
                "mms.part_data" if c.denied.iter().any(|d| d == "READ_SMS") => {
                    err(&id, "permission_denied", json!({"permission": "READ_SMS"}))
                }
                // (companion 0.3.1: the picture as it is stands in for its
                // thumbnail here - a small test PNG already)
                "mms.thumbnail" if c.v031 => {
                    let part = params.get("part_id").and_then(Value::as_u64).unwrap_or(0);
                    match c.part_data.get(&part) {
                        Some((mime, bytes)) if mime.starts_with("image/") => {
                            let blob = 600 + (part as u32 % 1000);
                            let mut b = ((bytes.len() + 6) as u32).to_be_bytes().to_vec();
                            b.push(2);
                            b.extend_from_slice(&blob.to_be_bytes());
                            b.push(1);
                            b.extend_from_slice(bytes);
                            let _ = ctrl_tx.send(b);
                            ok(
                                &id,
                                json!({"part_id": part, "width": 8, "height": 8,
                                       "data": {"blob": blob, "size": bytes.len(), "mime": mime}}),
                            )
                        }
                        Some(_) => err(&id, "unavailable", Value::Null),
                        None => err(&id, "not_found", Value::Null),
                    }
                }
                "thread.open" if c.v031 => {
                    let t = params.get("thread_id").and_then(Value::as_u64).unwrap_or(0);
                    if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                        cc.opened_threads.push(t);
                    }
                    ok(&id, json!({"thread_id": t}))
                }
                // (the blob first, then the answer that names it)
                "mms.part_data" => {
                    let part = params.get("part_id").and_then(Value::as_u64).unwrap_or(0);
                    match c.part_data.get(&part) {
                        Some((mime, bytes)) => {
                            let blob = 100 + (part as u32 % 1000);
                            for (k, chunk) in bytes.chunks(64 * 1024).enumerate() {
                                let last = (k + 1) * 64 * 1024 >= bytes.len();
                                let mut b = ((chunk.len() + 6) as u32).to_be_bytes().to_vec();
                                b.push(2);
                                b.extend_from_slice(&blob.to_be_bytes());
                                b.push(u8::from(last));
                                b.extend_from_slice(chunk);
                                let _ = ctrl_tx.send(b);
                            }
                            if bytes.is_empty() {
                                let mut b = 6u32.to_be_bytes().to_vec();
                                b.push(2);
                                b.extend_from_slice(&blob.to_be_bytes());
                                b.push(1);
                                let _ = ctrl_tx.send(b);
                            }
                            ok(
                                &id,
                                json!({"part_id": part, "data": {"blob": blob, "size": bytes.len(), "mime": mime}}),
                            )
                        }
                        None => err(&id, "not_found", Value::Null),
                    }
                }
                // (a fixed answer when one is set; else revision 5's, from
                // the fake message store, below)
                "messages.stats" if c.stats.is_some() => ok(&id, c.stats.clone().unwrap()),
                "calls.list" => match &c.calls {
                    None => err(&id, "unknown_method", Value::Null),
                    Some(_) if c.denied.iter().any(|d| d == "READ_CALL_LOG") => err(
                        &id,
                        "permission_denied",
                        json!({"permission": "READ_CALL_LOG"}),
                    ),
                    Some(all) => {
                        let (page, next) = fake_page(all, &params, 500);
                        ok(
                            &id,
                            json!({"calls": page, "total": all.len(), "next_offset": next}),
                        )
                    }
                },
                // the restore: asked on the phone (the answer comes as an
                // event), then chunks, then its end
                "backup.restore.begin" => {
                    let _ = ctrl_tx.send(ok(
                        &id,
                        json!({"restore_id": 1, "state": "waiting_for_user"}),
                    ));
                    if c.restore_answer != "never" {
                        let _ = ctrl_tx.send(json_frame(&json!({"event": "backup.restore.state",
                            "data": {"restore_id": 1, "state": c.restore_answer}})));
                    }
                    continue;
                }
                "backup.restore.chunk" if c.restore_answer != "approved" => {
                    err(&id, "bad_request", json!({"field": "restore_id"}))
                }
                "backup.restore.chunk" => {
                    let items = params
                        .get("items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let (mut ins, mut skip, mut rej) = (0u64, 0u64, 0u64);
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    for it in items {
                        let s =
                            |k: &str| it.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                        if s("kind") != "sms" || it.get("box").and_then(Value::as_str).is_none() {
                            rej += 1;
                            continue;
                        }
                        let k = (
                            s("address"),
                            it.get("date").and_then(Value::as_u64).unwrap_or(0),
                            s("box"),
                            s("body"),
                        );
                        if cc.restore_have.contains(&k) {
                            skip += 1;
                        } else {
                            cc.restore_have.push(k);
                            cc.restored.push(it.clone());
                            ins += 1;
                        }
                    }
                    drop(p);
                    ok(
                        &id,
                        json!({"inserted": ins, "skipped": skip, "rejected": rej}),
                    )
                }
                "backup.restore.end" => {
                    let n = c.restored.len();
                    if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                        cc.restore_ends += 1;
                    }
                    ok(
                        &id,
                        json!({"inserted": n, "skipped": 0, "rejected": 0,
                               "previous_default_sms_package": "com.google.android.apps.messaging"}),
                    )
                }
                "contacts.list" if c.denied.iter().any(|d| d == "READ_CONTACTS") => err(
                    &id,
                    "permission_denied",
                    json!({"permission": "READ_CONTACTS"}),
                ),
                // revision 5's companion over Android's store (views,
                // filters, orphans, MessageOrder): crate::telephony
                "threads.list" if c.telephony.is_some() => ok(
                    &id,
                    c.telephony
                        .as_ref()
                        .unwrap()
                        .threads_list(&params, c.revision),
                ),
                "messages.list" if c.telephony.is_some() => ok(
                    &id,
                    c.telephony
                        .as_ref()
                        .unwrap()
                        .messages_list(&params, c.revision),
                ),
                "messages.stats" if c.revision >= 5 => match &c.telephony {
                    Some(t) => {
                        let mut s = t.stats();
                        s["chat_copy"] =
                            json!({"on": c.chat_copy, "kept": c.chats.len(), "listening": true});
                        ok(&id, s)
                    }
                    None => err(&id, "internal", Value::Null),
                },
                "chats.list" if c.revision >= 5 => {
                    if !c.chat_copy {
                        err(&id, "opt_in_required", json!({"optin": "chat_copy"}))
                    } else {
                        let before = params.get("before").and_then(Value::as_u64).unwrap_or(0);
                        let lim = params
                            .get("limit")
                            .and_then(Value::as_u64)
                            .unwrap_or(500)
                            .clamp(1, 1000) as usize;
                        let rest: Vec<Value> = c
                            .chats
                            .iter()
                            .filter(|m| before == 0 || m["id"].as_u64().unwrap_or(0) < before)
                            .cloned()
                            .collect();
                        let page: Vec<Value> = rest.iter().take(lim).cloned().collect();
                        let next = (rest.len() > lim).then(|| page.last().map(|m| m["id"].clone()));
                        ok(
                            &id,
                            json!({"messages": page, "next": next.flatten(), "kept": c.chats.len(),
                                   "keep_days": 30, "max": 5000, "listening": true}),
                        )
                    }
                }
                // (pages as the companion does: offset, limit, next_offset;
                // its default and largest limits)
                "threads.list" => {
                    let (page, next) = fake_page(&c.threads, &params, 200);
                    ok(&id, json!({"threads": page, "next_offset": next}))
                }
                "contacts.list" => {
                    let (page, next) = fake_page(&c.contacts, &params, 500);
                    ok(
                        &id,
                        json!({"contacts": page, "total": c.contacts.len(), "next_offset": next}),
                    )
                }
                // (newest first, `before` a cursor, `next` the last one's)
                // (the store searched: every conversation's bodies, newest
                // first - as the companion's LIKE, case-folded for ASCII)
                "messages.search" if c.v031 => {
                    let q = params
                        .get("query")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let mut hits: Vec<Value> = c
                        .messages
                        .values()
                        .flatten()
                        .filter(|m| {
                            m.get("body")
                                .or_else(|| m.get("text"))
                                .and_then(Value::as_str)
                                .is_some_and(|b| b.to_ascii_lowercase().contains(&q))
                        })
                        .cloned()
                        .collect();
                    hits.sort_by_key(|m| {
                        std::cmp::Reverse(m.get("date").and_then(Value::as_u64).unwrap_or(0))
                    });
                    ok(&id, json!({"messages": hits, "next": null}))
                }
                "messages.list"
                    if params
                        .get("thread_id")
                        .and_then(Value::as_u64)
                        .is_some_and(|t| c.fail_threads.contains(&t)) =>
                {
                    err(&id, "internal", Value::Null)
                }
                "messages.list" => {
                    let t = params.get("thread_id").and_then(Value::as_u64).unwrap_or(0);
                    let all = c.messages.get(&t).cloned().unwrap_or_default();
                    let lim = params
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(100)
                        .min(500) as usize;
                    let key = |m: &Value| {
                        (
                            m.get("date").and_then(Value::as_u64).unwrap_or(0),
                            u8::from(m.get("kind").and_then(Value::as_str) == Some("sms")),
                            m.get("id").and_then(Value::as_u64).unwrap_or(0),
                        )
                    };
                    let from = match params.get("before") {
                        Some(b) => {
                            let bk = key(b);
                            all.iter().position(|m| key(m) < bk).unwrap_or(all.len())
                        }
                        None => 0,
                    };
                    let page: Vec<Value> = all.iter().skip(from).take(lim).cloned().collect();
                    let next = if all.len() > from + lim {
                        page.last()
                            .map(|m| json!({"date": m["date"], "kind": m["kind"], "id": m["id"]}))
                            .unwrap_or(Value::Null)
                    } else {
                        Value::Null
                    };
                    ok(&id, json!({"messages": page, "next": next}))
                }
                "sms.status" => {
                    let r = params
                        .get("client_ref")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if c.checking.iter().any(|x| x == r) && !c.no_pending {
                        ok(
                            &id,
                            json!({"client_ref": r, "send_id": null, "recipients": [], "pending": true, "store": c.store}),
                        )
                    } else if let Some(s) =
                        c.sends.iter().find(|s| s.client_ref.as_deref() == Some(r))
                    {
                        ok(
                            &id,
                            json!({"send_id": s.send_id, "client_ref": r, "store": c.store, "accepted": 1,
                            "recipients": s.recipients.iter().enumerate().map(|(i, a)| json!({"index": i, "address": a, "state": s.state, "reason": null})).collect::<Vec<_>>()}),
                        )
                    } else {
                        err(
                            &id,
                            "not_found",
                            if c.says_sessions {
                                json!({"store": c.store, "dropped_through": c.dropped_through,
                                       "open_sessions": c.open_sessions})
                            } else {
                                json!({"store": c.store, "dropped_through": c.dropped_through})
                            },
                        )
                    }
                }
                "sms.send" => {
                    let recipients: Vec<String> = params
                        .get("recipients")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let text_ok = params
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| !t.is_empty());
                    let cref = params
                        .get("client_ref")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    if recipients.is_empty() || !text_ok {
                        err(&id, "bad_request", json!({"field": "recipients"}))
                    } else if let Some(s) = cref
                        .as_ref()
                        .and_then(|r| c.sends.iter().find(|s| s.client_ref.as_ref() == Some(r)))
                    {
                        ok(
                            &id,
                            json!({"send_id": s.send_id, "client_ref": cref, "duplicate": true,
                            "recipients": s.recipients.iter().enumerate().map(|(i, a)| json!({"index": i, "address": a, "parts": 1})).collect::<Vec<_>>()}),
                        )
                    } else if let Some(code) = &c.refuse_send {
                        err(&id, code, json!({"retry_after_ms": 1000}))
                    } else {
                        if let Some(r) = &cref {
                            slot.phone
                                .lock()
                                .unwrap()
                                .companion
                                .as_mut()
                                .unwrap()
                                .checking
                                .push(r.clone());
                        }
                        if c.send_delay_ms > 0 {
                            thread::sleep(Duration::from_millis(c.send_delay_ms));
                        }
                        let sid = {
                            let mut p = slot.phone.lock().unwrap();
                            let cc = p.companion.as_mut().unwrap();
                            let sid = cc.next_id;
                            cc.next_id += 1;
                            cc.sends.push(FakeSend {
                                client_ref: cref.clone(),
                                send_id: sid,
                                recipients: recipients.clone(),
                                state: "sent".into(),
                            });
                            cc.transmitted.push(cref.clone().unwrap_or_default());
                            cc.checking.retain(|x| Some(x) != cref.as_ref());
                            sid
                        };
                        if c.drop_send_answer {
                            let _ = peer.stream.shutdown(Shutdown::Both);
                            return Ok(());
                        }
                        let _ = ctrl_tx.send(ok(&id, json!({"send_id": sid, "client_ref": cref, "duplicate": false,
                            "recipients": recipients.iter().enumerate().map(|(i, a)| json!({"index": i, "address": a, "parts": 1})).collect::<Vec<_>>()})));
                        for (i, a) in recipients.iter().enumerate() {
                            let _ = ctrl_tx.send(json_frame(&json!({"event": "sms.sent", "data": {"send_id": sid, "index": i, "address": a, "client_ref": cref}})));
                        }
                        continue;
                    }
                }
                m if m.starts_with("screen.") && !c.screen => {
                    err(&id, "opt_in_required", json!({"optin": "screen"}))
                }
                m if m.starts_with("input.") && !c.control => {
                    err(&id, "opt_in_required", json!({"optin": "control"}))
                }
                m if m.starts_with("input.") && !c.accessibility => {
                    err(&id, "service_disabled", json!({"service": "accessibility"}))
                }
                // input that arrives after its time is refused, not done
                m if m.starts_with("input.")
                    && params
                        .get("not_after_ms")
                        .and_then(Value::as_u64)
                        .zip(hello_at)
                        .is_some_and(|(n, h)| {
                            h.elapsed().as_millis() as u64 + c.clock_ahead_ms > n
                        }) =>
                {
                    err(&id, "expired", Value::Null)
                }
                "clipboard.set" if !c.clipboard_optin => {
                    err(&id, "opt_in_required", json!({"optin": "clipboard"}))
                }
                "screen.prepare" => ok(
                    &id,
                    json!({"consent": if c.consent_ready { "granted" } else { "needed" }}),
                ),
                "screen.start" => {
                    if stream.is_some() {
                        err(&id, "busy", Value::Null)
                    } else if !c.consent_ready {
                        err(&id, "consent_required", Value::Null)
                    } else {
                        let sid = {
                            let mut p = slot.phone.lock().unwrap();
                            let cc = p.companion.as_mut().unwrap();
                            cc.consent_ready = false;
                            cc.streams_started += 1;
                            cc.streams_started
                        };
                        let stop = Arc::new(AtomicBool::new(false));
                        let key_asked = Arc::new(AtomicBool::new(true));
                        stream = Some(Stream {
                            stop: stop.clone(),
                            key: key_asked.clone(),
                        });
                        let fps = params
                            .get("max_fps")
                            .and_then(Value::as_u64)
                            .unwrap_or(30)
                            .min(c.fps as u64)
                            .max(1);
                        // (a bench screen: its numbered pictures at the
                        // stream's size, stamped as they leave)
                        let bench = slot.phone.lock().unwrap().bench.clone();
                        let quality =
                            params.get("quality").and_then(Value::as_u64).unwrap_or(70) as u8;
                        let (frames, size) = match &bench {
                            Some(b) => {
                                let max = params
                                    .get("max_size")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(1280);
                                let (w, h) =
                                    crate::screen::stream_size(b.width, b.height, max as u32);
                                (
                                    b.encoded(2, w, h, |p| {
                                        buddy_media::encode_jpeg(p, quality).unwrap()
                                    }),
                                    (w, h),
                                )
                            }
                            None => (c.frames.clone(), c.frame_size),
                        };
                        // (H.264: the bench screen's test stream - only
                        // with a bench screen; else JPEG, as before)
                        let h264 = bench.is_some()
                            && params
                                .get("codec")
                                .and_then(Value::as_str)
                                .unwrap_or("h264")
                                == "h264";
                        let codec = if h264 { "h264" } else { "jpeg" };
                        if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                            cc.codecs.push(codec.into());
                        }
                        let _ = ctrl_tx.send(ok(&id, json!({"stream": sid})));
                        let _ = ctrl_tx.send(json_frame(&json!({"event": "screen.format", "data": {
                            "stream": sid, "codec": codec, "width": size.0, "height": size.1, "rotation": 0,
                            "lowlatency": true}})));
                        let broken_at = c.broken_delta_at;
                        let (mtx, close_after, dropped, sent) = (
                            media_tx.clone(),
                            c.close_after_frames,
                            c.dropped.clone(),
                            c.sent.clone(),
                        );
                        let shut = peer.stream.try_clone()?;
                        thread::spawn(move || {
                            let mut n = 0u64;
                            // (H.264: deltas only after a key frame; one
                            // after a drop, a touch, a request)
                            let (mut need_key, mut was_touched, mut frame_num) =
                                (true, false, 0u32);
                            while !stop.load(Ordering::SeqCst) {
                                let i = match &bench {
                                    Some(b) => b.next_index(),
                                    None => n as usize % frames.len(),
                                };
                                let pts = crate::screen::now_us();
                                let mut out: Vec<Vec<u8>> = Vec::new();
                                if let (true, Some(b)) = (h264, &bench) {
                                    let touched = b.touched();
                                    if touched != was_touched
                                        || key_asked.swap(false, Ordering::SeqCst)
                                    {
                                        need_key = true;
                                    }
                                    was_touched = touched;
                                    let (keys, deltas) = b.h264(size.0, size.1);
                                    if need_key {
                                        let cfg =
                                            crate::h264::TestEncoder::new(size.0, size.1).config();
                                        out.push(media_frame_of(sid, 1, true, pts, &cfg));
                                        out.push(media_frame_of(sid, 2, true, pts, &keys[i]));
                                        frame_num = 0;
                                    } else if broken_at == Some(n) {
                                        // (a slice that is not the picture's first: the
                                        // test decoder refuses it)
                                        out.push(media_frame_of(
                                            sid,
                                            2,
                                            false,
                                            pts,
                                            &[0, 0, 0, 1, 0x41, 0x40],
                                        ));
                                    } else {
                                        frame_num += 1;
                                        let d = crate::h264::with_frame_num(&deltas[i], frame_num);
                                        out.push(media_frame_of(sid, 2, false, pts, &d));
                                    }
                                } else {
                                    // (the bench screen as it is now: touched or not)
                                    let now = bench.as_ref().map(|b| {
                                        b.encoded(2, size.0, size.1, |p| {
                                            buddy_media::encode_jpeg(p, quality).unwrap()
                                        })
                                    });
                                    out.push(media_frame(
                                        sid,
                                        pts,
                                        &now.as_ref().unwrap_or(&frames)[i],
                                    ));
                                }
                                if let Some(b) = &bench {
                                    b.stamp(i);
                                }
                                let mut gone = false;
                                for f in out {
                                    match mtx.try_send(f) {
                                        Ok(()) => {
                                            sent.fetch_add(1, Ordering::Relaxed);
                                            need_key = false;
                                        }
                                        Err(crossbeam_channel::TrySendError::Full(_)) => {
                                            // (as the companion: a drop, then
                                            // a key frame)
                                            dropped.fetch_add(1, Ordering::Relaxed);
                                            need_key = true;
                                            break;
                                        }
                                        Err(_) => {
                                            gone = true;
                                            break;
                                        }
                                    }
                                }
                                if gone {
                                    break;
                                }
                                n += 1;
                                if close_after.is_some_and(|max| n >= max as u64) {
                                    // the companion dies
                                    let _ = shut.shutdown(Shutdown::Both);
                                    break;
                                }
                                thread::sleep(Duration::from_millis(1000 / fps));
                            }
                        });
                        continue;
                    }
                }
                "screen.stop" => {
                    if let Some(s) = stream.take() {
                        s.stop.store(true, Ordering::SeqCst);
                    }
                    let f = json_frame(
                        &json!({"event": "screen.state", "data": {"state": "stopped", "reason": "client"}}),
                    );
                    for tx in c.hub.lock().unwrap().iter() {
                        let _ = tx.try_send(f.clone());
                    }
                    ok(&id, json!({}))
                }
                "screen.keyframe" => {
                    let ignore = {
                        let mut p = slot.phone.lock().unwrap();
                        let cc = p.companion.as_mut().unwrap();
                        cc.keyframe_requests.push(std::time::Instant::now());
                        let ignore = cc.ignore_keyframes > 0;
                        cc.ignore_keyframes = cc.ignore_keyframes.saturating_sub(1);
                        ignore
                    };
                    if let Some(s) = &stream
                        && !ignore
                    {
                        s.key.store(true, Ordering::SeqCst);
                    }
                    ok(&id, json!({}))
                }
                // the screen additions: the stream's clock, its live settings
                "screen.clock" => ok(&id, json!({"now_us": crate::screen::now_us()})),
                "screen.adapt" => {
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    cc.inputs.push(("screen.adapt".into(), params.clone()));
                    ok(
                        &id,
                        json!({"bit_rate": params.get("bit_rate"), "max_size": params.get("max_size"),
                                   "max_fps": params.get("max_fps")}),
                    )
                }
                // --- revision 4 ---
                "input.focus" => {
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    let r = match cc.focus.clone() {
                        None => json!({"field": null}),
                        Some(f) => {
                            // (a token for this very field and chat)
                            let token = nonce()[..32].to_owned();
                            cc.issued.insert(token.clone(), f.clone());
                            json!({"field": token, "package": f.package,
                                   "password": f.password, "multiline": f.multiline,
                                   "conversation": if f.context.is_empty() { "none" } else { "title" }})
                        }
                    };
                    if let Some(next) = cc.focus_moves_to.take() {
                        cc.focus = next;
                    }
                    ok(&id, r)
                }
                "window.foreground" => ok(&id, json!({"package": c.foreground})),
                "clipboard.set_image" if !c.clipboard_optin => {
                    err(&id, "opt_in_required", json!({"optin": "clipboard"}))
                }
                "clipboard.set_image" if !c.clip_image => err(&id, "unknown_method", Value::Null),
                "clipboard.set_image" => {
                    let mut picture = Vec::new();
                    let mut good = true;
                    for part in params["parts"].as_array().cloned().unwrap_or_default() {
                        match part["blob"]
                            .as_u64()
                            .and_then(|b| client_blobs.remove(&(b as u32)))
                        {
                            Some(d) if Some(d.len() as u64) == part["size"].as_u64() => {
                                picture.extend(d)
                            }
                            _ => good = false,
                        }
                    }
                    if good && !picture.is_empty() {
                        let mime = params["mime"].as_str().unwrap_or_default().to_owned();
                        let mut p = slot.phone.lock().unwrap();
                        p.clip.put(crate::clipboard::FakeContent::Image(
                            mime.clone(),
                            picture.clone(),
                        ));
                        let cc = p.companion.as_mut().unwrap();
                        cc.phone_clip = None;
                        cc.phone_clip_image = Some((mime, picture));
                        ok(&id, json!({}))
                    } else {
                        err(&id, "bad_request", json!({"field": "parts"}))
                    }
                }
                "clipboard.get" if !c.clipboard_read => {
                    err(&id, "opt_in_required", json!({"optin": "clipboard_read"}))
                }
                "clipboard.get" => {
                    // (Android 10+: only once the shell has put the
                    // companion's reader in front)
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    let mut read = false;
                    while std::time::Instant::now() < until {
                        let mut p = slot.phone.lock().unwrap();
                        let cc = p.companion.as_mut().unwrap();
                        if cc.clip_activity {
                            cc.clip_activity = false;
                            read = true;
                            break;
                        }
                        drop(p);
                        thread::sleep(std::time::Duration::from_millis(20));
                    }
                    let c = companion();
                    if !read {
                        err(&id, "unavailable", Value::Null)
                    } else if c.phone_clip_sensitive {
                        ok(&id, json!({"kind": "sensitive"}))
                    } else if let Some((_, bytes)) = &c.phone_clip_image
                        && params["max_image"]
                            .as_u64()
                            .is_some_and(|m| bytes.len() as u64 > m)
                    {
                        ok(&id, json!({"kind": "too_large", "what": "image"}))
                    } else if let Some((mime, bytes)) = &c.phone_clip_image {
                        let mut b = ((bytes.len() + 6) as u32).to_be_bytes().to_vec();
                        b.push(2);
                        b.extend_from_slice(&7u32.to_be_bytes());
                        b.push(1);
                        b.extend_from_slice(bytes);
                        let _ = ctrl_tx.send(b);
                        ok(
                            &id,
                            json!({"kind": "image", "image": {"blob": 7, "size": bytes.len(), "mime": mime}}),
                        )
                    } else if let Some(t) = &c.phone_clip {
                        ok(&id, json!({"kind": "text", "text": t}))
                    } else {
                        ok(&id, json!({"kind": "none"}))
                    }
                }
                m if m.starts_with("notification") && !c.notifications_optin => {
                    err(&id, "opt_in_required", json!({"optin": "notifications"}))
                }
                // acting as the user needs control too (review 4, N4-M2)
                "notification.open" | "notification.reply" if !c.control => {
                    err(&id, "opt_in_required", json!({"optin": "control"}))
                }
                "notifications.list" => ok(&id, json!({"notifications": c.notes})),
                "notification.open" | "notification.reply" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    if !cc.notes.iter().any(|n| n["key"] == key.as_str()) {
                        err(&id, "not_found", Value::Null)
                    } else if method == "notification.open" {
                        cc.opened.push(key);
                        ok(&id, json!({}))
                    } else {
                        let t = params
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        cc.replies.push((key, t));
                        ok(&id, json!({}))
                    }
                }
                // the field and chat the token was given for, or refused
                "input.text" | "input.enter" | "input.check" | "input.key"
                    if params
                        .get("field")
                        .and_then(Value::as_str)
                        .is_some_and(|f| {
                            c.issued
                                .get(f)
                                .is_none_or(|was| c.focus.as_ref() != Some(was))
                        }) =>
                {
                    err(&id, "focus_changed", Value::Null)
                }
                "input.text" if c.fail_text > 0 => {
                    slot.phone
                        .lock()
                        .unwrap()
                        .companion
                        .as_mut()
                        .unwrap()
                        .fail_text -= 1;
                    err(&id, "gesture_failed", Value::Null)
                }
                "input.key" if !c.control => {
                    err(&id, "opt_in_required", json!({"optin": "control"}))
                }
                "input.key" => {
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    if let Some(f) = cc.focus.clone() {
                        let n = params.get("count").and_then(Value::as_u64).unwrap_or(1) as usize;
                        let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                        let text: Vec<char> = cc
                            .typed
                            .get(&f.name)
                            .map(|t| t.chars().collect())
                            .unwrap_or_default();
                        let at = cc
                            .cursor
                            .get(&f.name)
                            .copied()
                            .unwrap_or(text.len())
                            .min(text.len());
                        let (text, at) = fake_key(text, at, key, n);
                        cc.typed.insert(f.name.clone(), text.iter().collect());
                        if at == text.len() {
                            cc.cursor.remove(&f.name);
                        } else {
                            cc.cursor.insert(f.name.clone(), at);
                        }
                    }
                    cc.inputs.push(("input.key".into(), params.clone()));
                    ok(&id, json!({}))
                }
                "input.check" if !c.control => {
                    err(&id, "opt_in_required", json!({"optin": "control"}))
                }
                "input.check" => {
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    cc.inputs.push(("input.check".into(), params.clone()));
                    ok(&id, json!({}))
                }
                "input.enter" if !c.can_enter => err(&id, "not_implemented", Value::Null),
                "input.enter" => {
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    if let Some(f) = cc.focus.clone() {
                        cc.enters.push(f.name);
                    }
                    cc.inputs.push(("input.enter".into(), params.clone()));
                    if let Some(f) = cc.focus_after_enter.take() {
                        cc.focus = f;
                    }
                    match cc.enter_sent {
                        Some(sent) => ok(&id, json!({ "sent": sent })),
                        None => ok(&id, json!({})),
                    }
                }
                "clipboard.clear" if !c.clipboard_optin => {
                    err(&id, "opt_in_required", json!({"optin": "clipboard"}))
                }
                "clipboard.clear" => {
                    slot.phone
                        .lock()
                        .unwrap()
                        .companion
                        .as_mut()
                        .unwrap()
                        .clipboard = None;
                    ok(&id, json!({}))
                }
                "screen.keep_awake" if !c.keep_awake_optin => {
                    err(&id, "opt_in_required", json!({"optin": "keep_awake"}))
                }
                "screen.keep_awake" => {
                    let on = params.get("on").and_then(Value::as_bool).unwrap_or(true);
                    slot.phone.lock().unwrap().companion.as_mut().unwrap().awake = on;
                    ok(&id, json!({}))
                }
                m if m.starts_with("input.") || m == "clipboard.set" => {
                    let mut p = slot.phone.lock().unwrap();
                    let cc = p.companion.as_mut().unwrap();
                    if m == "input.text"
                        && let (Some(f), Some(t)) =
                            (cc.focus.clone(), params.get("text").and_then(Value::as_str))
                    {
                        let at = cc.cursor.remove(&f.name);
                        let now = cc.typed.entry(f.name.clone()).or_default();
                        if params.get("mode").and_then(Value::as_str) == Some("append") {
                            // (at the cursor, as the companion inserts)
                            let mut chars: Vec<char> = now.chars().collect();
                            let i = at.unwrap_or(chars.len()).min(chars.len());
                            let add: Vec<char> = t.chars().collect();
                            let after = i + add.len();
                            chars.splice(i..i, add);
                            let len = chars.len();
                            *now = chars.into_iter().collect();
                            if at.is_some() && after < len {
                                cc.cursor.insert(f.name, after);
                            }
                        } else {
                            *now = t.to_owned();
                        }
                    }
                    if m == "clipboard.set" {
                        cc.clipboard = params
                            .get("text")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                    }
                    cc.inputs.push((m.to_owned(), params.clone()));
                    if m.starts_with("input.")
                        && let Some(b) = p.bench.clone()
                    {
                        b.touch();
                    }
                    ok(&id, json!({}))
                }
                // --- revision 5 ---
                "telephony.info" => match &c.telephony_info {
                    Some(t) => ok(&id, t.clone()),
                    None => err(&id, "unknown_method", Value::Null),
                },
                _ => err(&id, "unknown_method", Value::Null),
            };
            // (the phone's own time for the call: its answer waits)
            if let Some(ms) = c.call_delay_ms.get(&method).copied().filter(|ms| *ms > 0) {
                thread::sleep(Duration::from_millis(ms));
            }
            if method.starts_with("input.") || method == "window.foreground" {
                let done = !reply.windows(10).any(|w| w == b"\"ok\":false");
                if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
                    cc.input_log.push((
                        std::time::Instant::now(),
                        method.clone(),
                        params.clone(),
                        done,
                    ));
                }
            }
            if ctrl_tx.send(reply).is_err() {
                return Ok(());
            }
        }
    })();
    // (a session's wake lock goes with it, as the companion's does)
    if let Some(cc) = slot.phone.lock().unwrap().companion.as_mut() {
        cc.awake = false;
    }
    // its last request read and done: closed (and drained)
    if let Some(n) = &session_name
        && let Some(cc) = slot.phone.lock().unwrap().companion.as_mut()
    {
        cc.open_sessions.retain(|x| x != n);
    }
    if let Some(s) = stream.take() {
        s.stop.store(true, Ordering::SeqCst);
    }
    {
        let c = companion();
        c.hub
            .lock()
            .unwrap()
            .retain(|tx| !tx.same_channel(&ctrl_tx));
    }
    drop(ctrl_tx);
    drop(media_tx);
    // (the phone's half of a relay ends when its frames stop, and closes the
    // writer then: waiting for the writer first would wait for ever)
    drop(relay_in);
    let _ = writer.join();
    let _ = peer.stream.shutdown(Shutdown::Both);
    result
}

/// A control message that starts with this is not a frame: the keys of the
/// sealed channel (the companion's direction's), then the frame that is
/// still sent in the clear (the answer to `secure.begin`).
const SEAL_SWITCH: [u8; 4] = [0xff; 4];

fn write_loop(
    mut peer: Peer,
    ctrl: Receiver<Vec<u8>>,
    media: Receiver<Vec<u8>>,
    tap: Option<Arc<Mutex<Vec<u8>>>>,
) {
    let mut seal: Option<crate::secure::Half> = None;
    loop {
        let mut f = select! {
            recv(ctrl) -> f => match f { Ok(f) => f, Err(_) => return },
            recv(media) -> f => match f { Ok(f) => f, Err(_) => continue },
        };
        if f == crate::relay::CLOSE {
            let _ = peer.stream.shutdown(Shutdown::Both);
            return;
        }
        let mut next_seal = None;
        if f.starts_with(&SEAL_SWITCH) {
            let key: [u8; 32] = f[4..36].try_into().unwrap();
            next_seal = Some(crate::secure::Half::new(&key));
            f.drain(..36);
        }
        let out = match seal.as_mut() {
            Some(h) => h.seal(&f),
            None => f,
        };
        if let Some(t) = &tap {
            let mut t = t.lock().unwrap();
            if t.len() < 64 << 20 {
                t.extend_from_slice(&out);
            }
        }
        if peer.send(&out).is_err() {
            return;
        }
        let _ = peer.stream.flush();
        if next_seal.is_some() {
            seal = next_seal;
        }
    }
}

/// input.key on a field's text: the text and cursor after `n` presses.
fn fake_key(mut text: Vec<char>, mut at: usize, key: &str, n: usize) -> (Vec<char>, usize) {
    for _ in 0..n {
        match key {
            "backspace" if at > 0 => {
                text.remove(at - 1);
                at -= 1;
            }
            "delete" if at < text.len() => {
                text.remove(at);
            }
            "left" => at = at.saturating_sub(1),
            "right" => at = (at + 1).min(text.len()),
            "home" => at = 0,
            "end" => at = text.len(),
            _ => {}
        }
    }
    (text, at)
}

/// A page of a list as the companion gives it: `offset` and `limit`
/// (default `default`, at most 1000), and the offset of the next page or
/// null.
fn fake_page(all: &[Value], params: &Value, default: u64) -> (Vec<Value>, Value) {
    let off = params.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let lim = params
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(default)
        .clamp(1, 1000) as usize;
    let page: Vec<Value> = all.iter().skip(off).take(lim).cloned().collect();
    let next = if all.len() > off + lim {
        json!(off + lim)
    } else {
        Value::Null
    };
    (page, next)
}
