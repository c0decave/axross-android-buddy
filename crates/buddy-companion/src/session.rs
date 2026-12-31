//! One connection to the companion: the handshake, then requests answered
//! by id, events and MEDIA frames - read by a thread of its own that never
//! waits for its consumers (axross review M1:H5): events go to a bounded
//! queue, MEDIA frames to one where the newest pushes the oldest out.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::{Adb, AdbError, Cancel, Conn, Ctl, Transport};
use crossbeam_channel::{Receiver, Sender, bounded};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::auth::{Token, nonce};
use crate::frame::{self, Frame, MediaFrame};

pub const SOCKET: &str = "axross-companion";
pub const HANDSHAKE: Duration = Duration::from_secs(10);
/// The longest a handshake may take over a very slow link (its pace is
/// measured on the way: chaos BUG-07).
pub const HANDSHAKE_CAP: Duration = Duration::from_secs(40);
/// Events kept for a slow consumer; more are dropped (and counted).
pub const EVENT_QUEUE: usize = 1024;
/// The largest event taken (its JSON frame); larger ones are dropped and
/// counted (review 1, M11: 1024 events of 16 MiB each were 16 GiB).
pub const MAX_EVENT_JSON: usize = 1024 * 1024;
/// The most bytes of events (their JSON frames) waiting at once.
pub const EVENT_BYTES: usize = 8 * 1024 * 1024;
/// MEDIA frames kept; a new one pushes the oldest out.
pub const MEDIA_QUEUE: usize = 4;
/// Input (`input.*`) carries `not_after_ms`, counted from hello on the
/// companion's clock: arriving later than this after it was sent, it is
/// refused ("expired") instead of done late (chaos BUG-15). A companion
/// says it checks it with the capability [`INPUT_EXPIRY_CAPABILITY`].
pub const INPUT_EXPIRY: Duration = Duration::from_millis(500);
pub const INPUT_EXPIRY_CAPABILITY: &str = "input.expiry";
/// `not_after_ms` is moved on at most up to this many times the expiry
/// ([`Wire::clocks_apart`]); clocks further apart need a new `hello`.
const EXPIRY_SLACK_MAX: u32 = 8;
/// Liveness (chaos BUG-06): after this much read silence a `ping` goes...
pub const PING_AFTER: Duration = Duration::from_secs(5);
/// ... and must be answered within this ...
pub const PING_TIMEOUT: Duration = Duration::from_secs(3);
/// ... or after this many misses in a row the session is closed (a peer
/// gone without FIN or RST: Wi-Fi lost, Doze, a frozen companion).
pub const PING_MISSES: u32 = 2;

/// The session's times: the liveness heartbeat's and the input's expiry.
/// [`Timing::for_link`] stretches them for a phone on a slow link (review
/// net-1 N5: on one TCP connection a big push queues the ping behind its
/// data, and a tap that waited 0.5 s on a Bluetooth link was dropped
/// before it could ever have arrived).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub ping_after: Duration,
    pub ping_timeout: Duration,
    pub ping_misses: u32,
    pub input_expiry: Duration,
    /// Misses that were excused because other streams of the same phone
    /// moved bytes meanwhile (a transfer, not a dead link): at most this
    /// many in a row, then they count.
    pub excused_misses: u32,
}

impl Timing {
    pub const DEFAULT: Timing = Timing {
        ping_after: PING_AFTER,
        ping_timeout: PING_TIMEOUT,
        ping_misses: PING_MISSES,
        input_expiry: INPUT_EXPIRY,
        excused_misses: 12,
    };

    /// The times for a link with this factor (1: as written).
    pub fn for_link(factor: u32) -> Timing {
        let d = Timing::DEFAULT;
        Timing {
            ping_after: buddy_adb::ctl::stretch(d.ping_after, factor),
            ping_timeout: buddy_adb::ctl::stretch(d.ping_timeout, factor),
            input_expiry: buddy_adb::ctl::stretch(d.input_expiry, factor),
            ..d
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    Adb(AdbError),
    /// The companion's answer: an error code (PROTOCOL.md section 5).
    Remote {
        code: String,
        message: String,
        data: Value,
    },
    /// Something answers on the socket that cannot prove the token: nothing
    /// was sent, no reconnect.
    Impostor,
    /// The companion was not given this token (start it with it again).
    UnknownToken,
    /// A phone whose key is pinned does not authenticate (it does not offer
    /// the exchange, or does not know this program's key): nothing is sent
    /// - never a session in the clear instead (review net-1 N4).
    NotAuthenticated(String),
    /// The session ended (the reason, as the companion said or as seen).
    Closed(String),
    Timeout,
    Protocol(String),
    /// Nothing of the request was written: it certainly did not arrive.
    NotWritten(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Adb(e) => write!(f, "{e}"),
            Error::Remote { code, .. } if code == "expired" => f.write_str(
                "it reached the phone too late and was not done (input is never done late): do it again",
            ),
            // (a phone that holds a computer's key serves only its sealed
            // channel: this program does not hold that key - forgotten
            // here, or another computer's - net-3 N6)
            Error::Remote { code, message, .. }
                if code == "denied" && message.contains("paired with a computer's key") =>
            {
                f.write_str(
                    "the phone's companion is paired with a computer's key that this program does not hold (the key was forgotten here, or it is another computer's), so it serves nothing in the clear. Next: on the phone open the Axross companion app and tap \"Forget the paired computer\", then pair again (Companion tab: Pair the companion's key; compare the number on both screens)",
                )
            }
            Error::Remote { code, .. } => write!(f, "the companion answered {code}"),
            Error::Impostor => f.write_str(
                "something else answers on the companion's socket (it cannot prove the token, or the key pinned for this phone): nothing was sent",
            ),
            Error::UnknownToken => f.write_str("the companion was not given this connection's token"),
            Error::NotAuthenticated(m) => write!(
                f,
                "the companion of this phone does not authenticate ({m}): nothing was sent. Next: pair its key again (Companion tab: Pair again - the number is shown on both screens: over a cable, or on this link, where that number protects the pairing). If the phone still holds a key for another computer, first tap \"Forget the paired computer\" in its companion app"
            ),
            Error::Closed(r) => write!(f, "the connection to the companion ended ({r})"),
            Error::Timeout => f.write_str("the companion did not answer in time"),
            Error::Protocol(m) => write!(f, "the companion broke the protocol: {m}"),
            Error::NotWritten(m) => write!(f, "nothing was sent ({m})"),
        }
    }
}

impl From<AdbError> for Error {
    fn from(e: AdbError) -> Self {
        match e {
            AdbError::Timeout => Error::Timeout,
            e => Error::Adb(e),
        }
    }
}

impl Error {
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Remote { code, .. } => Some(code),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub name: String,
    pub data: Value,
    held: Held,
}

impl Event {
    pub fn new(name: String, data: Value) -> Event {
        Event {
            name,
            data,
            held: Held::default(),
        }
    }
}

/// An event's share of [`EVENT_BYTES`], given back when it is dropped (a
/// clone holds none).
#[derive(Debug, Default)]
struct Held {
    size: usize,
    pool: Option<Arc<AtomicUsize>>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(p) = &self.pool {
            p.fetch_sub(self.size, Ordering::SeqCst);
        }
    }
}

impl Clone for Held {
    fn clone(&self) -> Held {
        Held::default()
    }
}

impl PartialEq for Held {
    fn eq(&self, _: &Held) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptIns {
    pub screen: bool,
    pub control: bool,
    pub clipboard: bool,
    /// Revision 4: reading the clipboard, sharing files, the notification mirror.
    pub clipboard_read: bool,
    pub share: bool,
    pub notifications: bool,
    /// Review 4: the screen kept on while the computer controls it.
    pub keep_awake: bool,
    /// Revision 5: the SMS apps' chat notifications (RCS) kept on the phone.
    pub chat_copy: bool,
    /// Revision 6: the sealed adb relay; `None` from a companion that does
    /// not have the switch at all.
    pub relay: Option<bool>,
}

/// The companion's send store (revision 1, 2): what proves "never accepted".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sends {
    pub store: String,
    pub keep_ms: u64,
    /// The id the next accepted send gets (revision 2; 0 without).
    pub next_id: u64,
    pub dropped_through: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Display {
    pub width: u32,
    pub height: u32,
    pub density: u32,
    pub rotation: u32,
}

/// What `hello` said, checked strictly (axross review M1:L2).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hello {
    pub revision: u64,
    pub app_version: String,
    pub package: String,
    pub sdk: u64,
    pub capabilities: Vec<String>,
    pub optins: OptIns,
    pub accessibility: bool,
    pub display: Option<Display>,
    pub sends: Option<Sends>,
    /// The companion's name for this session (its instance and number):
    /// `not_found` answers list the sessions still open, so "never
    /// accepted" is proven only once the one that carried a send is closed
    /// (chaos BUG-08). None from a companion that does not say.
    pub session: Option<String>,
    /// The runtime permissions hello says the companion lacks (their short
    /// names, as `READ_SMS`): the Messages tab names them all at connect,
    /// not one at a time as requests fail (buddy review "messages", MR-L2).
    pub denied: Vec<String>,
    /// The key the companion says it signs with (revision 6): only a claim
    /// until a session proves it ([`crate::secure`]).
    pub identity: Option<crate::secure::PublicKey>,
}

impl Hello {
    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    fn parse(r: &Value) -> Result<Hello, Error> {
        if r.get("protocol").and_then(Value::as_u64) != Some(2) {
            return Err(Error::Protocol("hello: not protocol 2".into()));
        }
        let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        let b = |v: Option<&Value>, k: &str| {
            v.and_then(|o| o.get(k))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let optins = r.get("optins");
        let display = r.get("display").and_then(|d| {
            let n = |k: &str| {
                d.get(k)
                    .and_then(Value::as_u64)
                    .map(|v| v.min(100_000) as u32)
            };
            Some(Display {
                width: n("width")?,
                height: n("height")?,
                density: n("density").unwrap_or(0),
                rotation: n("rotation").unwrap_or(0),
            })
        });
        let sends = r.get("sends").and_then(|s| {
            let store = s.get("store").and_then(Value::as_str)?;
            if !crate::auth::is_hex(store, 32) {
                return None;
            }
            Some(Sends {
                store: store.to_owned(),
                keep_ms: s.get("keep_ms").and_then(Value::as_u64).unwrap_or(0),
                next_id: s.get("next_id").and_then(Value::as_u64).unwrap_or(0),
                dropped_through: s
                    .get("dropped_through")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            })
        });
        let session = r
            .get("session")
            .and_then(Value::as_str)
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= 80
                    && v.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'-' | b'_'))
            })
            .map(str::to_owned);
        let denied = r
            .get("permissions")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter(|(_, v)| v.as_bool() == Some(false))
                    .map(|(k, _)| k.trim_start_matches("android.permission."))
                    .filter(|k| {
                        !k.is_empty()
                            && k.len() <= 64
                            && k.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                    })
                    .take(32)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let identity = r.get("identity").and_then(|i| {
            crate::secure::PublicKey::from_parts(
                i.get("alg").and_then(Value::as_str)?,
                i.get("pub").and_then(Value::as_str)?,
            )
        });
        Ok(Hello {
            identity,
            denied,
            session,
            sends,
            revision: r.get("revision").and_then(Value::as_u64).unwrap_or(0),
            app_version: buddy_adb::text::clean_line(&s("app_version"), 40),
            package: buddy_adb::text::clean_line(&s("package"), 100),
            sdk: r
                .get("android")
                .and_then(|a| a.get("sdk_int"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            capabilities: r
                .get("capabilities")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .take(256)
                        .map(|c| c.chars().take(64).collect())
                        .collect()
                })
                .unwrap_or_default(),
            optins: OptIns {
                screen: b(optins, "screen"),
                control: b(optins, "control"),
                clipboard: b(optins, "clipboard"),
                clipboard_read: b(optins, "clipboard_read"),
                share: b(optins, "share"),
                notifications: b(optins, "notifications"),
                keep_awake: b(optins, "keep_awake"),
                chat_copy: b(optins, "chat_copy"),
                relay: optins.and_then(|o| o.get("relay")).and_then(Value::as_bool),
            },
            accessibility: b(r.get("accessibility"), "enabled"),
            display,
        })
    }
}

type Pending = Arc<Mutex<HashMap<u64, Sender<Result<Value, Error>>>>>;

/// What the session's caller, its reader and its heartbeat share.
pub(crate) struct Wire {
    writer: Mutex<Conn>,
    pending: Pending,
    next_id: AtomicU64,
    /// The next blob this side sends.
    next_blob: std::sync::atomic::AtomicU32,
    closed: AtomicBool,
    reason: Mutex<Option<String>>,
    cancel: Cancel,
    /// When the last frame came (ms since `origin`).
    last_rx: AtomicU64,
    origin: Instant,
    /// The last `ping` answer (the companion may put its state there).
    last_ping: Mutex<Option<Value>>,
    /// Just before hello went, and whether input carries its expiry.
    hello_at: Instant,
    input_expiry: bool,
    /// How much further (ms) the phone's clock is taken to have run since
    /// `hello` than this one's ([`Wire::clocks_apart`]).
    input_slack: AtomicU64,
    timing: Timing,
    /// The phone's transport (its other streams' bytes are its link being
    /// alive).
    serial: String,
    /// Blobs from the companion (revision 4's clipboard image): id ->
    /// (bytes, complete), at most MAX_BLOBS bytes in all.
    blobs: Mutex<Vec<(u32, Vec<u8>, bool)>>,
    /// This direction's seal, once the session is encrypted (frames then
    /// leave sealed, in the order the writer lock gives them).
    seal: Mutex<Option<crate::secure::Half>>,
    /// The relay's side of this session, once `relay.enable` was asked
    /// ([`crate::relay::carrier`]).
    pub(crate) relay: Mutex<Option<RelayTap>>,
    /// A relay frame could not be written whole: nothing more is sent (the
    /// counter and the stream are out of step), the reader goes on.
    broken: AtomicBool,
    /// [`RELAY_WRITE`] in ms.
    pub(crate) relay_write_ms: AtomicU64,
    /// Who the companion proved to be (None: a session as it always was),
    /// and the proof's hold on the transport.
    proven: Option<(crate::secure::Authenticated, crate::secure::AuthGuard)>,
}

/// What the session's reader needs for a relay session.
pub(crate) struct RelayTap {
    /// The request id of `relay.enable`; its ok answer turns [`Self::on`] on.
    pub(crate) enable_id: Option<u64>,
    /// The phone agreed: relay frames are taken from here on, and the
    /// session's own heartbeat is off (the relay's PING is the liveness).
    pub(crate) on: bool,
    /// Where the relay frames go. Gone when the reader ends.
    pub(crate) frames: Option<Sender<Vec<u8>>>,
    /// The `reason` of `session.closing`, set before the reader goes on.
    pub(crate) closing: Option<String>,
}

/// The longest a relay frame's write may take: the phone itself closes a
/// stuck carrier after a minute, and the relay's own liveness (a thread of
/// its own) ends a dead link long before, which cancels the write.
const RELAY_WRITE: Duration = Duration::from_secs(60);

/// The most bytes of blobs kept for their answers (older ones go first).
pub const MAX_BLOBS: usize = 24 * 1024 * 1024;

impl Wire {
    fn since_origin(&self) -> u64 {
        self.origin.elapsed().as_millis() as u64
    }

    fn heard(&self) {
        self.last_rx.store(self.since_origin(), Ordering::SeqCst);
    }

    fn silent_for(&self) -> Duration {
        Duration::from_millis(
            self.since_origin()
                .saturating_sub(self.last_rx.load(Ordering::SeqCst)),
        )
    }

    fn reason(&self) -> String {
        self.reason
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "closed".into())
    }

    /// Closed from this side. The session says so at once: its reader
    /// learns of it later (on Windows a shut socket does not wake a waiting
    /// read, which ends a time slice later), and until then a session that
    /// is to close must not pass for open or take another request.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.cancel.cancel();
        if let Ok(w) = self.writer.lock() {
            w.shutdown();
        }
    }

    /// Input called "expired" although its answer came back sooner than the
    /// expiry: it was not late, the two clocks have drifted apart (or one
    /// stood: a suspend) since `hello`, and every input would be refused
    /// from now on. The expiry is moved on by one, two, four times its
    /// length; clocks still further apart end the session, and the next
    /// `hello` starts them together again.
    fn clocks_apart(&self, used: u64) {
        let expiry = self.timing.input_expiry.as_millis() as u64;
        let slack = (used * 2).max(expiry);
        if slack >= expiry * u64::from(EXPIRY_SLACK_MAX) {
            log::info!("companion: the clocks are too far apart for input: connecting anew");
            self.reason
                .lock()
                .unwrap()
                .get_or_insert_with(|| "the clocks were too far apart for input".into());
            self.close();
        } else {
            self.input_slack.fetch_max(slack, Ordering::SeqCst);
        }
    }

    /// Relay frames' payloads, each sealed as inner kind 0x10, in one write.
    /// Never sent in the clear: without a seal it is an error.
    pub(crate) fn send_relay(&self, payloads: &[&[u8]]) -> std::io::Result<()> {
        use std::io::{Error as Io, ErrorKind};
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::SeqCst) || self.broken.load(Ordering::SeqCst) {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let not_sealed = || Io::new(ErrorKind::BrokenPipe, "the session is not sealed");
        let out = {
            let mut seal = self.seal.lock().unwrap_or_else(|e| e.into_inner());
            let half = seal.as_mut().ok_or_else(not_sealed)?;
            let mut out = Vec::with_capacity(payloads.iter().map(|p| p.len() + 22).sum());
            for p in payloads {
                half.seal_into(&mut out, &[&[frame::KIND_RELAY], p])
                    .ok_or_else(not_sealed)?;
            }
            out
        };
        let limit = Duration::from_millis(self.relay_write_ms.load(Ordering::SeqCst));
        w.set_ctl(Ctl::timeout(limit).with_cancel(&self.cancel));
        w.write_all(&out).map_err(|e| {
            // (no close here: what the phone had sent is still to be read)
            self.broken.store(true, Ordering::SeqCst);
            Io::new(ErrorKind::BrokenPipe, e.to_string())
        })
    }

    pub(crate) fn relay_send_failed(&self) -> bool {
        self.broken.load(Ordering::SeqCst)
    }

    /// Ends the session's socket without waiting for any lock: a write stuck
    /// in it returns.
    pub(crate) fn cancel(&self) {
        // (closed from here: said at once, as [`Wire::close`] does)
        self.closed.store(true, Ordering::SeqCst);
        self.cancel.cancel();
    }

    /// Whether this session's frames leave sealed and the companion proved
    /// the pinned key.
    pub(crate) fn sealed_and_pinned(&self) -> bool {
        self.proven.is_some()
            && self
                .seal
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
    }

    fn relay_on(&self) -> bool {
        self.relay
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|t| t.on)
    }

    fn send_blob(&self, data: &[u8]) -> Result<u32, Error> {
        if self.closed.load(Ordering::SeqCst) || self.broken.load(Ordering::SeqCst) {
            return Err(Error::NotWritten(self.reason()));
        }
        // (ids of this side's own, from 1, never reused in a session)
        let id = self.next_blob.fetch_add(1, Ordering::SeqCst);
        let mut bytes = Vec::with_capacity(data.len() + 10);
        bytes.extend_from_slice(&((data.len() + 6) as u32).to_be_bytes());
        bytes.push(frame::KIND_BLOB);
        bytes.extend_from_slice(&id.to_be_bytes());
        bytes.push(1);
        bytes.extend_from_slice(data);
        let mut w = self.writer.lock().unwrap();
        w.set_ctl(Ctl::timeout(Duration::from_secs(60)).with_cancel(&self.cancel));
        let out = match self.seal.lock().unwrap().as_mut() {
            Some(h) => h
                .seal_frame(crate::secure::inner_of(&bytes))
                .ok_or_else(|| Error::NotWritten("the session's counter is used up".into()))?,
            None => bytes,
        };
        w.write_all(&out)?;
        Ok(id)
    }

    fn call(&self, method: &str, mut params: Value, timeout: Duration) -> Result<Value, Error> {
        if self.closed.load(Ordering::SeqCst) || self.broken.load(Ordering::SeqCst) {
            return Err(Error::NotWritten(self.reason()));
        }
        let slack = self.input_slack.load(Ordering::SeqCst);
        let mut expires = false;
        if self.input_expiry
            && method.starts_with("input.")
            && let Some(o) = params.as_object_mut()
        {
            let not_after = (self.hello_at.elapsed() + self.timing.input_expiry).as_millis() as u64;
            o.insert("not_after_ms".into(), json!(not_after + slack));
            expires = true;
        }
        let sent = Instant::now();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        if method == "relay.enable"
            && let Some(t) = self
                .relay
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
        {
            t.enable_id = Some(id);
        }
        let bytes = frame::json(&json!({"id": id, "method": method, "params": params}))
            .map_err(|e| Error::NotWritten(e.to_string()))?;
        let (tx, rx) = bounded(1);
        self.pending.lock().unwrap().insert(id, tx);
        let written = {
            let mut w = self.writer.lock().unwrap();
            w.set_ctl(Ctl::timeout(Duration::from_secs(10)).with_cancel(&self.cancel));
            let out = match self.seal.lock().unwrap().as_mut() {
                Some(h) => match h.seal_frame(crate::secure::inner_of(&bytes)) {
                    Some(sealed) => sealed,
                    None => {
                        self.pending.lock().unwrap().remove(&id);
                        return Err(Error::NotWritten("the session's counter is used up".into()));
                    }
                },
                None => bytes,
            };
            w.write_all(&out)
        };
        if let Err(e) = written {
            self.pending.lock().unwrap().remove(&id);
            return Err(e.into());
        }
        let deadline = Instant::now() + timeout;
        let r = rx.recv_deadline(deadline);
        self.pending.lock().unwrap().remove(&id);
        match r {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => {
                if expires
                    && matches!(&e, Error::Remote { code, .. } if code == "expired")
                    && sent.elapsed() < self.timing.input_expiry
                {
                    self.clocks_apart(slack);
                }
                Err(e)
            }
            Err(_) if self.closed.load(Ordering::SeqCst) => Err(Error::Closed(self.reason())),
            Err(_) => Err(Error::Timeout),
        }
    }
}

/// The heartbeat (chaos BUG-06): a `ping` after [`PING_AFTER`] of read
/// silence; [`PING_MISSES`] unanswered in a row close the session, so its
/// reader ends and the supervisors reconnect. Ends with the session.
fn heartbeat(wire: &Wire, stop: &Receiver<()>, t: Timing) {
    let (after, timeout, misses) = (t.ping_after, t.ping_timeout, t.ping_misses);
    let mut missed = 0;
    let mut excused = 0;
    loop {
        match stop.recv_timeout(Duration::from_millis(200)) {
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            _ => return,
        }
        if wire.closed.load(Ordering::SeqCst) {
            return;
        }
        // (a relay session's liveness is the relay's own PING, with the
        // times it agreed on: a JSON ping would queue behind the data and
        // end a slow link that is alive)
        if wire.relay_on() {
            missed = 0;
            continue;
        }
        if wire.silent_for() < after {
            missed = 0;
            continue;
        }
        match wire.call("ping", json!({}), timeout) {
            Ok(v) => {
                missed = 0;
                excused = 0;
                *wire.last_ping.lock().unwrap() = Some(v);
            }
            Err(Error::Timeout) => {
                // (the ping waits behind a big transfer on the same link:
                // while other streams of this phone move bytes the link is
                // alive, and a slow answer is no dead peer - for a while)
                if excused < t.excused_misses
                    && buddy_adb::ctl::since_activity(&wire.serial).is_some_and(|a| a < timeout)
                {
                    excused += 1;
                    log::debug!("companion: ping late behind other traffic ({excused})");
                    continue;
                }
                missed += 1;
                log::debug!("companion: ping unanswered ({missed} of {misses})");
                if missed >= misses {
                    let why = format!(
                        "no answer from the phone for {} s",
                        wire.silent_for().as_secs()
                    );
                    log::info!("companion: heartbeat missed, closing: {why}");
                    wire.reason.lock().unwrap().get_or_insert(why);
                    wire.close();
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

pub struct Session {
    wire: Arc<Wire>,
    events: Receiver<Event>,
    media: Receiver<MediaFrame>,
    dropped_events: Arc<AtomicU64>,
    media_gate: Arc<frame::MediaGate>,
    event_bytes: Arc<AtomicUsize>,
    /// Dropped with the session: the heartbeat ends.
    _stop: Sender<()>,
    pub hello: Hello,
    binding: Vec<u8>,
}

fn remote_error(v: &Value) -> Error {
    let e = v.get("error").cloned().unwrap_or(Value::Null);
    Error::Remote {
        code: e
            .get("code")
            .and_then(Value::as_str)
            .map(|c| buddy_adb::text::clean_line(c, 64))
            .unwrap_or_else(|| "internal".into()),
        message: e
            .get("message")
            .and_then(Value::as_str)
            .map(|m| buddy_adb::text::clean_line(m, 200))
            .unwrap_or_default(),
        data: e.get("data").cloned().unwrap_or(Value::Null),
    }
}

/// Reads frames until the answer with `id` (events and others before it
/// are let go: none is due before the handshake is done).
fn answer(conn: &mut Conn, id: u64) -> Result<Value, Error> {
    answer_raw(conn, id).map(|(v, _)| v)
}

/// [`answer`], and the answer's bytes as they came (what the secure
/// exchange binds: [`crate::secure::Transcript::hello`]).
fn answer_raw(conn: &mut Conn, id: u64) -> Result<(Value, Vec<u8>), Error> {
    loop {
        match frame::read(conn)? {
            None => return Err(Error::Closed("closed during the handshake".into())),
            Some(Frame::Json(b)) => {
                let v: Value =
                    serde_json::from_slice(&b).map_err(|_| Error::Protocol("not JSON".into()))?;
                if v.get("id").and_then(Value::as_u64) == Some(id) {
                    return Ok((v, b.to_vec()));
                }
            }
            Some(_) => {}
        }
    }
}

fn send(conn: &mut Conn, v: &Value) -> Result<(), Error> {
    conn.write_all(&frame::json(v)?)?;
    Ok(())
}

/// After the HMAC handshake: when this transport has a policy and the
/// phone is one this program holds a pin for, the authenticated key
/// exchange (`secure.begin`); the keys of the sealed channel on success.
/// `Ok((None, None))`: a session as it always was (no policy, no pin for
/// this companion, and none expected).
///
/// The exchange is decided by what this program expects and by the pins -
/// never by the companion's own words alone (review net-2 R3): a phone
/// that is expected to have a key is asked for it whatever its hello says
/// it offers, the answer is checked against the pinned key, and both
/// signatures cover the hello as it came over the wire, so a relay that
/// edits the hello, strips the offer or answers "unknown method" gets a
/// refusal, not a plain session.
#[allow(clippy::type_complexity)]
fn authenticate(
    conn: &mut Conn,
    hello: &Hello,
    client_nonce: &str,
    companion_nonce: &str,
    hello_hash: &[u8],
    transport: &str,
) -> Result<
    (
        Option<(crate::secure::Half, crate::secure::Half)>,
        Option<(crate::secure::Authenticated, crate::secure::AuthGuard)>,
    ),
    Error,
> {
    use crate::secure::{self, Authenticated, Ephemeral, Half, Transcript};
    let Some(policy) = secure::policy_for(transport) else {
        if secure::enforcing() && buddy_adb::wifi::is_wireless_serial(transport) {
            conn.shutdown();
            return Err(Error::NotAuthenticated(
                "this program has not yet decided what the phone at this address is held to - try again in a moment".into(),
            ));
        }
        return Ok((None, None));
    };
    let offers = hello.has(secure::CAPABILITY);
    let expected = policy
        .expect
        .as_ref()
        .and_then(|ph| policy.pins.iter().find(|p| &p.phone == ph));
    let pin = match (expected, &hello.identity) {
        // (the phone this is believed to be has a key: that key or nothing)
        (Some(e), Some(k)) if &e.key != k => {
            conn.shutdown();
            return Err(Error::Impostor);
        }
        (Some(e), _) => e.clone(),
        // (nobody expected, or no pin for the expected one: a companion
        // whose key is pinned for some phone is still proven)
        (None, Some(k)) if offers => match policy.pins.iter().find(|p| &p.key == k) {
            Some(p) => p.clone(),
            None => return Ok((None, None)),
        },
        _ => return Ok((None, None)),
    };
    let Some(buddy_key) = policy.key.clone() else {
        conn.shutdown();
        return Err(Error::NotAuthenticated(
            "this program's own key is not available (it could not be read), so it cannot prove itself to a phone it is paired with".into(),
        ));
    };
    let eph = Ephemeral::generate();
    let challenge = secure::random32();
    let mut t = Transcript {
        client_nonce: client_nonce.as_bytes().to_vec(),
        companion_nonce: companion_nonce.as_bytes().to_vec(),
        client_eph: eph.public.clone(),
        companion_eph: Vec::new(),
        challenge: challenge.to_vec(),
        buddy: buddy_key.public(),
        companion: pin.key.clone(),
        hello: hello_hash.to_vec(),
    };
    send(
        conn,
        &json!({"id": 3, "method": "secure.begin", "params": {
            "client_eph": secure::hex(&t.client_eph),
            "challenge": secure::hex(&t.challenge),
            "buddy_alg": t.buddy.alg().name(),
            "buddy_pub": secure::hex(t.buddy.bytes()),
            "sig": secure::hex(&buddy_key.sign(&t.buddy_message())),
        }}),
    )?;
    let v = answer(conn, 3)?;
    if v.get("ok") != Some(&Value::Bool(true)) {
        let e = remote_error(&v);
        conn.shutdown();
        return Err(match e.code() {
            Some("unknown_buddy" | "not_paired") => {
                Error::NotAuthenticated("it does not know this program's key".into())
            }
            Some("unknown_method" | "unsupported") => {
                Error::NotAuthenticated("it does not offer the exchange".into())
            }
            Some("auth_failed") => Error::NotAuthenticated(
                "it could not prove the exchange (its hello changed on the way, or the key is not this program's)".into(),
            ),
            _ => e,
        });
    }
    let r = v.get("result").cloned().unwrap_or(Value::Null);
    let field = |k: &str| {
        r.get(k)
            .and_then(Value::as_str)
            .and_then(secure::unhex)
            .unwrap_or_default()
    };
    t.companion_eph = field("companion_eph");
    let sig = field("sig");
    if t.companion_eph.len() != 65 || !pin.key.verify(&t.companion_message(), &sig) {
        conn.shutdown();
        return Err(Error::Impostor);
    }
    let Some(shared) = eph.agree(&t.companion_eph) else {
        conn.shutdown();
        return Err(Error::Impostor);
    };
    let (c2s, s2c) = secure::derive(&shared, &t);
    let a = Authenticated {
        phone: pin.phone,
        key: pin.key,
    };
    let guard = secure::note_authenticated(transport, a.clone());
    Ok((Some((Half::new(&c2s), Half::new(&s2c))), Some((a, guard))))
}

/// Requests on a [`Session`] from another thread ([`Session::caller`]).
#[derive(Clone)]
pub struct Caller(Arc<Wire>);

impl Caller {
    pub fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, Error> {
        self.0.call(method, params, timeout)
    }

    pub fn is_open(&self) -> bool {
        !self.0.closed.load(Ordering::SeqCst)
    }
}

impl Session {
    /// Connects and does the handshake: the companion proves the token
    /// first; nothing but `hello` is sent before that.
    pub fn open(
        adb: &Adb,
        t: &Transport,
        token: &Token,
        client_version: &str,
    ) -> Result<Session, Error> {
        Session::open_with(
            adb,
            t,
            token,
            client_version,
            Timing::for_link(buddy_adb::ctl::link_factor(&t.serial)),
        )
    }

    /// [`Session::open`] with the session's times given (the tests).
    pub fn open_with(
        adb: &Adb,
        t: &Transport,
        token: &Token,
        client_version: &str,
        timing: Timing,
    ) -> Result<Session, Error> {
        Session::open_full(adb, t, token, client_version, timing, true)
    }

    /// A session without the authenticated exchange, whatever this
    /// transport's policy says: what a pairing runs on (a companion that
    /// was reinstalled has no key of this program's yet), and nothing
    /// else - it is the session as it always was, readable by a listener.
    pub fn open_unauthenticated(
        adb: &Adb,
        t: &Transport,
        token: &Token,
        client_version: &str,
    ) -> Result<Session, Error> {
        Session::open_full(
            adb,
            t,
            token,
            client_version,
            Timing::for_link(buddy_adb::ctl::link_factor(&t.serial)),
            false,
        )
    }

    fn open_full(
        adb: &Adb,
        t: &Transport,
        token: &Token,
        client_version: &str,
        timing: Timing,
        use_policy: bool,
    ) -> Result<Session, Error> {
        let t0 = Instant::now();
        let ctl = Ctl::timeout(HANDSHAKE);
        let mut conn = adb.local_abstract(t, SOCKET, &ctl)?;
        // (chaos BUG-07) the open took two round trips (the transport
        // switch, the service): hello and auth take two more - the rest
        // gets time for them at the measured pace, at least HANDSHAKE in
        // all, at most HANDSHAKE_CAP
        let opened = t0.elapsed();
        let total = (opened * 3 + Duration::from_secs(2)).clamp(HANDSHAKE, HANDSHAKE_CAP);
        conn.set_ctl(Ctl::timeout(total.saturating_sub(opened)));
        let client_nonce = nonce();
        let hello_at = Instant::now();
        send(
            &mut conn,
            &json!({"id": 1, "method": "hello", "params": {
                "protocols": [2], "client": "axross-android-buddy", "client_version": client_version,
                "client_nonce": client_nonce, "token_id": token.id()}}),
        )?;
        let (v, hello_raw) = answer_raw(&mut conn, 1)?;
        if v.get("ok") != Some(&Value::Bool(true)) {
            let e = remote_error(&v);
            return Err(if e.code() == Some("unknown_token") {
                Error::UnknownToken
            } else {
                e
            });
        }
        let result = v.get("result").cloned().unwrap_or(Value::Null);
        let auth = result.get("auth");
        let companion_nonce = auth
            .and_then(|a| a.get("companion_nonce"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let proof = auth
            .and_then(|a| a.get("proof"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !crate::auth::is_hex(companion_nonce, 64)
            || !token.verify("companion", &client_nonce, companion_nonce, proof)
        {
            conn.shutdown();
            return Err(Error::Impostor);
        }
        let hello = Hello::parse(&result)?;
        send(
            &mut conn,
            &json!({"id": 2, "method": "auth", "params": {
                "proof": token.proof("client", companion_nonce, &client_nonce)}}),
        )?;
        let v = answer(&mut conn, 2)?;
        if v.get("ok") != Some(&Value::Bool(true)) {
            return Err(remote_error(&v));
        }
        let hello_hash = ring::digest::digest(&ring::digest::SHA256, &hello_raw)
            .as_ref()
            .to_vec();
        let (sealed, proven) = if use_policy {
            authenticate(
                &mut conn,
                &hello,
                &client_nonce,
                companion_nonce,
                &hello_hash,
                &t.serial,
            )?
        } else {
            (None, None)
        };
        let binding = [client_nonce.as_bytes(), companion_nonce.as_bytes()].concat();
        Session::run(
            conn,
            hello,
            hello_at,
            timing,
            t.serial.clone(),
            sealed,
            proven,
            binding,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        conn: Conn,
        hello: Hello,
        hello_at: Instant,
        timing: Timing,
        serial: String,
        sealed: Option<(crate::secure::Half, crate::secure::Half)>,
        proven: Option<(crate::secure::Authenticated, crate::secure::AuthGuard)>,
        binding: Vec<u8>,
    ) -> Result<Session, Error> {
        let (tx, rx) = match sealed {
            Some((tx, rx)) => (Some(tx), Some(rx)),
            None => (None, None),
        };
        let cancel = Cancel::new();
        let mut reader = conn.try_clone(Ctl::until_cancelled().with_cancel(&cancel))?;
        let wire = Arc::new(Wire {
            writer: Mutex::new(conn),
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(if proven.is_some() { 4 } else { 3 }),
            next_blob: std::sync::atomic::AtomicU32::new(1),
            closed: AtomicBool::new(false),
            reason: Mutex::new(None),
            cancel,
            last_rx: AtomicU64::new(0),
            origin: Instant::now(),
            last_ping: Mutex::new(None),
            hello_at,
            input_expiry: hello.has(INPUT_EXPIRY_CAPABILITY),
            input_slack: AtomicU64::new(0),
            timing,
            serial,
            seal: Mutex::new(tx),
            proven,
            blobs: Mutex::new(Vec::new()),
            relay: Mutex::new(None),
            broken: AtomicBool::new(false),
            relay_write_ms: AtomicU64::new(RELAY_WRITE.as_millis() as u64),
        });
        let (ev_tx, ev_rx) = bounded(EVENT_QUEUE);
        let (media_tx, media_rx) = bounded(MEDIA_QUEUE);
        let dropped_events = Arc::new(AtomicU64::new(0));
        let media_gate = Arc::new(frame::MediaGate::default());
        let event_bytes = Arc::new(AtomicUsize::new(0));
        {
            let (wire, de, dm, media_rx, eb) = (
                wire.clone(),
                dropped_events.clone(),
                media_gate.clone(),
                media_rx.clone(),
                event_bytes.clone(),
            );
            std::thread::Builder::new()
                .name("buddy-companion-reader".into())
                .spawn(move || {
                    let mut rx = rx;
                    let end = read_loop(
                        &mut reader,
                        &mut rx,
                        &wire,
                        &ev_tx,
                        &media_tx,
                        &media_rx,
                        &de,
                        &dm,
                        &eb,
                    );
                    wire.closed.store(true, Ordering::SeqCst);
                    // (the relay's reader sees its end once it has taken all)
                    if let Some(t) = wire
                        .relay
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                    {
                        t.frames = None;
                    }
                    let why = wire
                        .reason
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(|| end.unwrap_or_else(|| "closed".into()));
                    for (_, tx) in wire.pending.lock().unwrap().drain() {
                        let _ = tx.try_send(Err(Error::Closed(why.clone())));
                    }
                })
                .map_err(|e| Error::Adb(AdbError::Io(e.to_string())))?;
        }
        let (stop_tx, stop_rx) = bounded::<()>(0);
        {
            let w = wire.clone();
            let spawned = std::thread::Builder::new()
                .name("buddy-companion-ping".into())
                .spawn(move || heartbeat(&w, &stop_rx, timing));
            if let Err(e) = spawned {
                wire.close();
                return Err(Error::Adb(AdbError::Io(e.to_string())));
            }
        }
        log::info!(
            "companion: session open (hello: protocol 2 revision {})",
            hello.revision
        );
        Ok(Session {
            wire,
            events: ev_rx,
            media: media_rx,
            dropped_events,
            media_gate,
            event_bytes,
            _stop: stop_tx,
            hello,
            binding,
        })
    }

    /// What ties a pairing to this very session: the two nonces of its
    /// handshake (a pairing's commitment and number cover them).
    pub fn binding(&self) -> &[u8] {
        &self.binding
    }

    /// A request and its answer's `result`.
    pub fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, Error> {
        self.wire.call(method, params, timeout)
    }

    /// Sends `data` as one blob (a later request names it by the id
    /// returned); sealed like every frame on an encrypted session.
    pub fn send_blob(&self, data: &[u8]) -> Result<u32, Error> {
        self.wire.send_blob(data)
    }

    /// A handle that makes requests on this session from another thread
    /// (it does not keep the session open: once it ends, calls fail).
    pub fn caller(&self) -> Caller {
        Caller(self.wire.clone())
    }

    /// Who the companion proved to be in this session (it signed this
    /// session's transcript with the key pinned for that phone), and that
    /// everything since went sealed.
    pub fn authenticated(&self) -> Option<&crate::secure::Authenticated> {
        self.wire.proven.as_ref().map(|p| &p.0)
    }

    /// How long nothing has come from the companion (frames, answers,
    /// events): above [`PING_AFTER`] the heartbeat is asking.
    pub fn silent_for(&self) -> Duration {
        self.wire.silent_for()
    }

    /// A complete blob the companion sent (its answer named it), taken.
    pub fn take_blob(&self, id: u64) -> Option<Vec<u8>> {
        let id = u32::try_from(id).ok()?;
        let mut b = self.wire.blobs.lock().unwrap();
        let i = b.iter().position(|(x, _, done)| *x == id && *done)?;
        Some(b.remove(i).1)
    }

    /// The last heartbeat's answer, if one was needed yet.
    pub fn last_ping(&self) -> Option<Value> {
        self.wire.last_ping.lock().unwrap().clone()
    }

    pub fn events(&self) -> &Receiver<Event> {
        &self.events
    }

    pub fn media(&self) -> &Receiver<MediaFrame> {
        &self.media
    }

    /// The media queue's state: drops, and key frames to ask for.
    pub fn media_gate(&self) -> &Arc<frame::MediaGate> {
        &self.media_gate
    }

    pub fn is_open(&self) -> bool {
        !self.wire.closed.load(Ordering::SeqCst)
    }

    /// Why it ended ("closed" when nobody said).
    pub fn reason(&self) -> String {
        self.wire.reason()
    }

    /// Bytes of events (their JSON frames) waiting now.
    pub fn queued_event_bytes(&self) -> usize {
        self.event_bytes.load(Ordering::SeqCst)
    }

    /// Frames and events let go because their consumer was behind (or an
    /// event was larger than [`MAX_EVENT_JSON`]).
    pub fn dropped(&self) -> (u64, u64) {
        (
            self.dropped_events.load(Ordering::Relaxed),
            self.media_gate.dropped(),
        )
    }

    pub fn close(&self) {
        self.wire.close();
    }

    pub(crate) fn wire(&self) -> &Arc<Wire> {
        &self.wire
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("open", &self.is_open())
            .field("revision", &self.hello.revision)
            .finish_non_exhaustive()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

/// Takes `size` of the event budget, if it is there.
fn take_share(pool: &AtomicUsize, size: usize) -> bool {
    let mut q = pool.load(Ordering::SeqCst);
    loop {
        if q + size > EVENT_BYTES {
            return false;
        }
        match pool.compare_exchange(q, q + size, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(now) => q = now,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn read_loop(
    conn: &mut Conn,
    opener: &mut Option<crate::secure::Half>,
    wire: &Wire,
    events: &Sender<Event>,
    media: &Sender<MediaFrame>,
    media_rx: &Receiver<MediaFrame>,
    dropped_events: &AtomicU64,
    media_gate: &frame::MediaGate,
    event_bytes: &Arc<AtomicUsize>,
) -> Option<String> {
    let pending = &wire.pending;
    let reason = &wire.reason;
    // (every read from here on goes through the buffer: a frame costs a part
    // of one socket read, not three)
    let mut conn = frame::Buffered::new(conn);
    loop {
        let f = match frame::read_sealed(&mut conn, opener) {
            Ok(Some(f)) => f,
            Ok(None) => return None,
            Err(AdbError::Cancelled) => return Some("closed here".into()),
            Err(e) => return Some(e.to_string()),
        };
        wire.heard();
        match f {
            Frame::Json(b) => {
                // (review 2, N-L8; review 3, N3-L11) the frame's top level
                // only, its values left as raw text: what it is - an answer
                // someone waits for, an event - is known before any value
                // is built. An event above the cap, an answer nobody waits
                // for, are let go unparsed: a hostile 16 MiB array costs a
                // scan, never half a GiB of tree, also while a call waits.
                // With no call waiting, an oversized frame can only be an
                // event: dropped without even the scan.
                if b.len() > MAX_EVENT_JSON && pending.lock().unwrap().is_empty() {
                    dropped_events.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let Ok(head) = serde_json::from_slice::<
                    std::collections::BTreeMap<std::borrow::Cow<'_, str>, &RawValue>,
                >(&b) else {
                    return Some("a frame that is not JSON".into());
                };
                let field = |k: &str| head.get(k).map(|r| r.get());
                let value = |k: &str| {
                    field(k)
                        .and_then(|t| serde_json::from_str::<Value>(t).ok())
                        .unwrap_or(Value::Null)
                };
                if let Some(id) = field("id").and_then(|t| t.parse::<u64>().ok()) {
                    // (the first answer to an id wins; one nobody waits for is let go)
                    let Some(tx) = pending.lock().unwrap().remove(&id) else {
                        continue;
                    };
                    let r = if field("ok") == Some("true") {
                        // (the relay frames may follow the answer at once)
                        if let Some(t) = wire
                            .relay
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_mut()
                            && t.enable_id == Some(id)
                        {
                            t.on = true;
                        }
                        Ok(value("result"))
                    } else {
                        Err(remote_error(&json!({ "error": value("error") })))
                    };
                    let _ = tx.try_send(r);
                } else if let Some(name) =
                    field("event").and_then(|t| serde_json::from_str::<String>(t).ok())
                {
                    let size = b.len();
                    // (noted first, and whatever the queue's state: it says
                    // why the session ends, and a relay must not lose it)
                    if name == "session.closing" && size <= MAX_EVENT_JSON {
                        let why = value("data")
                            .get("reason")
                            .and_then(Value::as_str)
                            .map(|r| buddy_adb::text::clean_line(r, 64))
                            .unwrap_or_else(|| "closing".into());
                        if let Some(t) = wire
                            .relay
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_mut()
                        {
                            t.closing = Some(why.clone());
                        }
                        *reason.lock().unwrap() = Some(why);
                    }
                    // within the byte budget, or dropped (and counted) - before
                    // its data is parsed
                    let room = size <= MAX_EVENT_JSON && take_share(event_bytes, size);
                    if !room {
                        dropped_events.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let data = value("data");
                    let ev = Event {
                        name: buddy_adb::text::clean_line(&name, 64),
                        data,
                        held: Held {
                            size,
                            pool: Some(event_bytes.clone()),
                        },
                    };
                    // (a full queue drops the event, and its share with it)
                    if events.try_send(ev).is_err() {
                        dropped_events.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Frame::Relay(p) => {
                let tx = wire
                    .relay
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .filter(|t| t.on)
                    .and_then(|t| t.frames.clone());
                let Some(tx) = tx else {
                    return Some("a relay frame on a session without the relay".into());
                };
                // (bounded: a full queue holds the link back; a cancel ends the wait)
                let mut p = p;
                loop {
                    match tx.send_timeout(p, Duration::from_millis(100)) {
                        Ok(()) => break,
                        Err(e) if e.is_timeout() && !wire.cancel.is_cancelled() => {
                            p = e.into_inner();
                        }
                        Err(_) => return Some("closed here".into()),
                    }
                }
            }
            Frame::Media(m) => {
                // JPEG: the newest wins; H.264: drops to the next key frame
                media_gate.offer(media, media_rx, m);
            }
            Frame::Blob { id, last, data } => {
                // (revision 4: a clipboard image before its answer) kept
                // within MAX_BLOBS, the oldest let go first
                let mut b = wire.blobs.lock().unwrap();
                match b.iter_mut().find(|(x, _, done)| *x == id && !*done) {
                    Some((_, bytes, done)) => {
                        bytes.extend_from_slice(&data);
                        *done = last;
                    }
                    None => b.push((id, data, last)),
                }
                while b.iter().map(|(_, d, _)| d.len()).sum::<usize>() > MAX_BLOBS && !b.is_empty()
                {
                    b.remove(0);
                    dropped_events.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}
