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
use crossbeam_channel::{Receiver, Sender, TryRecvError, TrySendError, bounded};
use serde_json::{Value, json};

use crate::auth::{Token, nonce};
use crate::frame::{self, Frame, MediaFrame};

pub const SOCKET: &str = "axross-companion";
pub const HANDSHAKE: Duration = Duration::from_secs(10);
/// Events kept for a slow consumer; more are dropped (and counted).
pub const EVENT_QUEUE: usize = 1024;
/// The largest event taken (its JSON frame); larger ones are dropped and
/// counted (review 1, M11: 1024 events of 16 MiB each were 16 GiB).
pub const MAX_EVENT_JSON: usize = 1024 * 1024;
/// The most bytes of events (their JSON frames) waiting at once.
pub const EVENT_BYTES: usize = 8 * 1024 * 1024;
/// MEDIA frames kept; a new one pushes the oldest out.
pub const MEDIA_QUEUE: usize = 4;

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
            Error::Remote { code, .. } => write!(f, "the companion answered {code}"),
            Error::Impostor => f.write_str(
                "something else answers on the companion's socket (it cannot prove the token): nothing was sent",
            ),
            Error::UnknownToken => f.write_str("the companion was not given this connection's token"),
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
        Ok(Hello {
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
            },
            accessibility: b(r.get("accessibility"), "enabled"),
            display,
        })
    }
}

type Pending = Arc<Mutex<HashMap<u64, Sender<Result<Value, Error>>>>>;

pub struct Session {
    writer: Mutex<Conn>,
    pending: Pending,
    next_id: AtomicU64,
    events: Receiver<Event>,
    media: Receiver<MediaFrame>,
    closed: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    dropped_events: Arc<AtomicU64>,
    dropped_media: Arc<AtomicU64>,
    event_bytes: Arc<AtomicUsize>,
    cancel: Cancel,
    pub hello: Hello,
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
    loop {
        match frame::read(conn)? {
            None => return Err(Error::Closed("closed during the handshake".into())),
            Some(Frame::Json(b)) => {
                let v: Value =
                    serde_json::from_slice(&b).map_err(|_| Error::Protocol("not JSON".into()))?;
                if v.get("id").and_then(Value::as_u64) == Some(id) {
                    return Ok(v);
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

impl Session {
    /// Connects and does the handshake: the companion proves the token
    /// first; nothing but `hello` is sent before that.
    pub fn open(
        adb: &Adb,
        t: &Transport,
        token: &Token,
        client_version: &str,
    ) -> Result<Session, Error> {
        let ctl = Ctl::timeout(HANDSHAKE);
        let mut conn = adb.local_abstract(t, SOCKET, &ctl)?;
        let client_nonce = nonce();
        send(
            &mut conn,
            &json!({"id": 1, "method": "hello", "params": {
                "protocols": [2], "client": "axross-android-buddy", "client_version": client_version,
                "client_nonce": client_nonce, "token_id": token.id()}}),
        )?;
        let v = answer(&mut conn, 1)?;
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
        Session::run(conn, hello)
    }

    fn run(conn: Conn, hello: Hello) -> Result<Session, Error> {
        let cancel = Cancel::new();
        let mut reader = conn.try_clone(Ctl::until_cancelled().with_cancel(&cancel))?;
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (ev_tx, ev_rx) = bounded(EVENT_QUEUE);
        let (media_tx, media_rx) = bounded(MEDIA_QUEUE);
        let closed = Arc::new(AtomicBool::new(false));
        let reason = Arc::new(Mutex::new(None));
        let dropped_events = Arc::new(AtomicU64::new(0));
        let dropped_media = Arc::new(AtomicU64::new(0));
        let event_bytes = Arc::new(AtomicUsize::new(0));
        {
            let (pending, closed, reason, de, dm, media_rx, eb) = (
                pending.clone(),
                closed.clone(),
                reason.clone(),
                dropped_events.clone(),
                dropped_media.clone(),
                media_rx.clone(),
                event_bytes.clone(),
            );
            std::thread::Builder::new()
                .name("buddy-companion-reader".into())
                .spawn(move || {
                    let end = read_loop(
                        &mut reader,
                        &pending,
                        &ev_tx,
                        &media_tx,
                        &media_rx,
                        &de,
                        &dm,
                        &eb,
                        &reason,
                    );
                    closed.store(true, Ordering::SeqCst);
                    let why = reason
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(|| end.unwrap_or_else(|| "closed".into()));
                    for (_, tx) in pending.lock().unwrap().drain() {
                        let _ = tx.try_send(Err(Error::Closed(why.clone())));
                    }
                })
                .map_err(|e| Error::Adb(AdbError::Io(e.to_string())))?;
        }
        Ok(Session {
            writer: Mutex::new(conn),
            pending,
            next_id: AtomicU64::new(3),
            events: ev_rx,
            media: media_rx,
            closed,
            reason,
            dropped_events,
            dropped_media,
            event_bytes,
            cancel,
            hello,
        })
    }

    /// A request and its answer's `result`.
    pub fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, Error> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(Error::NotWritten(self.reason()));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let bytes = frame::json(&json!({"id": id, "method": method, "params": params}))
            .map_err(|e| Error::NotWritten(e.to_string()))?;
        let (tx, rx) = bounded(1);
        self.pending.lock().unwrap().insert(id, tx);
        let written = {
            let mut w = self.writer.lock().unwrap();
            w.set_ctl(Ctl::timeout(Duration::from_secs(10)).with_cancel(&self.cancel));
            w.write_all(&bytes)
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
            Ok(Err(e)) => Err(e),
            Err(_) if self.closed.load(Ordering::SeqCst) => Err(Error::Closed(self.reason())),
            Err(_) => Err(Error::Timeout),
        }
    }

    pub fn events(&self) -> &Receiver<Event> {
        &self.events
    }

    pub fn media(&self) -> &Receiver<MediaFrame> {
        &self.media
    }

    pub fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    /// Why it ended ("closed" when nobody said).
    pub fn reason(&self) -> String {
        self.reason
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "closed".into())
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
            self.dropped_media.load(Ordering::Relaxed),
        )
    }

    pub fn close(&self) {
        self.cancel.cancel();
        if let Ok(w) = self.writer.lock() {
            w.shutdown();
        }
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
    pending: &Pending,
    events: &Sender<Event>,
    media: &Sender<MediaFrame>,
    media_rx: &Receiver<MediaFrame>,
    dropped_events: &AtomicU64,
    dropped_media: &AtomicU64,
    event_bytes: &Arc<AtomicUsize>,
    reason: &Mutex<Option<String>>,
) -> Option<String> {
    loop {
        let f = match frame::read(conn) {
            Ok(Some(f)) => f,
            Ok(None) => return None,
            Err(AdbError::Cancelled) => return Some("closed here".into()),
            Err(e) => return Some(e.to_string()),
        };
        match f {
            Frame::Json(b) => {
                // (review 2, N-L8) with no call waiting for an answer, a
                // frame can only be an event: one above the event cap is
                // dropped before it is parsed (a hostile 16 MiB array would
                // otherwise cost half a GiB to parse first)
                if b.len() > MAX_EVENT_JSON && pending.lock().unwrap().is_empty() {
                    dropped_events.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let Ok(v) = serde_json::from_slice::<Value>(&b) else {
                    return Some("a frame that is not JSON".into());
                };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    let r = if v.get("ok") == Some(&Value::Bool(true)) {
                        Ok(v.get("result").cloned().unwrap_or(Value::Null))
                    } else {
                        Err(remote_error(&v))
                    };
                    // (the first answer to an id wins; one nobody waits for is let go)
                    if let Some(tx) = pending.lock().unwrap().remove(&id) {
                        let _ = tx.try_send(r);
                    }
                } else if let Some(name) = v.get("event").and_then(Value::as_str) {
                    let data = v.get("data").cloned().unwrap_or(Value::Null);
                    if name == "session.closing" {
                        let why = data
                            .get("reason")
                            .and_then(Value::as_str)
                            .map(|r| buddy_adb::text::clean_line(r, 64))
                            .unwrap_or_else(|| "closing".into());
                        *reason.lock().unwrap() = Some(why);
                    }
                    // within the byte budget, or dropped (and counted)
                    let size = b.len();
                    let room = size <= MAX_EVENT_JSON && take_share(event_bytes, size);
                    if !room {
                        dropped_events.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let ev = Event {
                        name: buddy_adb::text::clean_line(name, 64),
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
            Frame::Media(m) => {
                // the newest wins: the oldest goes when the queue is full
                let mut m = m;
                loop {
                    match media.try_send(m) {
                        Ok(()) => break,
                        Err(TrySendError::Full(back)) => {
                            dropped_media.fetch_add(1, Ordering::Relaxed);
                            match media_rx.try_recv() {
                                Ok(_) | Err(TryRecvError::Empty) => m = back,
                                Err(TryRecvError::Disconnected) => break,
                            }
                        }
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                }
            }
            Frame::Blob { .. } => {
                // (no method of revision 3 sends blobs to this client)
            }
        }
    }
}
