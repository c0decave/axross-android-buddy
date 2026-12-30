//! The relay's runtime: threads and sockets around a [`Mux`] and a
//! [`Carrier`] (the sealed channel's inner kind 0x10, which the integration
//! supplies).
//!
//! One lock guards the stream machine; no thread waits on a socket or the
//! carrier while holding it. Threads:
//!
//! - **reader**: carrier -> decode -> machine. Never waits for a socket: a
//!   frame for a stream only queues (bounded by the credit it was given);
//! - **pump**: machine -> carrier, control frames before DATA;
//! - **housekeeper**: takes the listener's connections and opens streams for
//!   them (the fifth waits for an ended one), the timers (liveness, the
//!   streams' timeouts) - on a thread of its own so a stuck carrier write
//!   cannot stop the dead-peer detection;
//! - per stream: a **socket reader** (reads only while credit is held: TCP
//!   backpressure) and a **socket writer** (gives credit back after a
//!   write completed).
//!
//! The same runtime serves the phone's role ([`RelayHost::phone`]) for the
//! fake companion and the tests; there the sockets come from a connector.
//! When the session ends every socket is **aborted** (a reset), unless a
//! stream ended with both FINs.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use buddy_adb::conn;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use super::codec::{self, First, Frame, RstCode};
use super::enable::Agreed;
use super::end::{EndCause, EndReason};
use super::listener::{Accepted, Gate};
use super::mux::{Effect, Mux, MuxConfig, MuxError, OpenError, Role, Stats};
use super::sock;

/// The DATA bytes one write to the carrier may gather: a PING still waits for
/// at most one frame's worth (section 14, "Bounds").
const BATCH_DATA: usize = codec::FRAME_MAX;
/// The wake-up of every waiting thread, at the latest.
const TICK: Duration = Duration::from_millis(100);
/// After a refused OPEN the next one waits at least this long.
const OPEN_BACKOFF: Duration = Duration::from_secs(2);
/// After this many `RST(policy)` in a row the user is told, and the
/// computer waits for the user.
pub const POLICY_IN_A_ROW: u32 = 3;
/// The longest a stop waits for the RSTs to go out.
const STOP_FLUSH: Duration = Duration::from_millis(500);
/// After a send failed, how long the reader has to take what the phone had
/// still sent (its word above all) before the session ends without it.
pub const DRAIN: Duration = Duration::from_secs(1);

/// The sealed channel's relay frames, one payload (type, sid, body) a time.
///
/// Two demands on an implementation, so that the phone's word for why it
/// ended (`stopped_by_user`...) is never lost: a failing [`Carrier::send`]
/// must not discard what was received ([`Carrier::recv`] goes on delivering
/// it and fails only at its own end), and a `session.closing` of the channel
/// is handed to [`RelayHost::note_closing`] before `recv` fails.
pub trait Carrier: Send + Sync + 'static {
    /// One relay frame. An error ends the session.
    fn send(&self, frame: &[u8]) -> io::Result<()>;
    /// Several frames that are ready together, in order: a carrier that can
    /// write them at once does.
    fn send_all(&self, frames: &[Vec<u8>]) -> io::Result<()> {
        frames.iter().try_for_each(|f| self.send(f))
    }
    /// The next frame; blocks. An error (the end of the stream included) ends
    /// the session.
    fn recv(&self) -> io::Result<Vec<u8>>;
    /// Ends the carrier: [`Carrier::recv`] and [`Carrier::send`] return errors.
    /// It must not block.
    fn close(&self);
    /// The `reason` of the channel's `session.closing`, if one came. Asked
    /// before any end of the relay is concluded, so it must not block.
    fn closing_reason(&self) -> Option<String> {
        None
    }
}

/// The time the relay's timers run on: the real clock, or (tests) a virtual
/// one that moves only when told to, so a timing rule is tested without
/// waiting for it and without a race.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The real clock.
pub fn real_clock() -> Clock {
    Arc::new(Instant::now)
}

/// How the phone's side connects to adbd: the socket and what adbd said
/// first, or why not.
pub type Connector =
    Box<dyn Fn(u16) -> Result<(TcpStream, First), (RstCode, String)> + Send + Sync>;

/// What to do with an adbd that asks for no authentication (`OPENED.first`
/// is CNXN): the computer must refuse or warn loudly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnCnxn {
    Refuse,
    Warn,
}

pub struct HostConfig {
    pub agreed: Agreed,
    /// The adbd port on the phone every stream opens.
    pub adbd_port: u16,
    pub on_cnxn: OnCnxn,
    /// The listener's gate, told when the connection it let in has ended.
    pub gate: Option<Gate>,
}

/// How a stream ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEnd {
    /// Both FINs, everything written.
    Done,
    /// The phone reset it.
    PeerReset { code: RstCode, text: String },
    /// This side reset it (a socket error, a timeout, a refusal).
    Reset(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    /// The phone answered the OPEN; `first` is what adbd said.
    Opened {
        sid: u16,
        first: First,
    },
    StreamEnded {
        sid: u16,
        how: StreamEnd,
    },
    /// Three `RST(policy)` in a row for connections that were not made, and
    /// no `session.closing`: "the phone refuses connections". The relay lives,
    /// but no further connection is opened until [`RelayHost::user_acted`].
    /// Nothing may be concluded about the cause (the switch, the pairing...):
    /// the text of a policy refusal says nothing.
    PhoneRefuses,
    /// Whatever the cause, every socket is aborted and the carrier closed.
    Ended(RelayEnd),
    /// All 65535 stream ids are used: no further connection is opened in this
    /// session and new ones are refused (reset) with this event as the reason;
    /// the connections that live are let finish, then the session ends with
    /// [`EndCause::IdsUsed`]. The supervisor starts a new relay session now
    /// (PROTOCOL.md section 14, "Ids").
    IdsExhausted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayEnd {
    pub cause: EndCause,
    /// The word the phone gave for ending the relay (`RST(shutdown)` text or
    /// `session.closing`), whatever the cause says: a `stopped_by_user` that
    /// arrived before the carrier broke, or before this side stopped, is
    /// never lost. [`super::end::Reconnect::relay_ended`] reads it.
    pub reason: Option<EndReason>,
    pub stats: Stats,
}

enum Item {
    Data(Vec<u8>),
    Fin,
}

struct Flags {
    aborted: AtomicBool,
    closed: AtomicBool,
    /// The writer has sent the socket its end (the peer's FIN).
    write_shut: AtomicBool,
}

impl Flags {
    fn stop(&self) -> bool {
        self.aborted.load(Ordering::SeqCst) || self.closed.load(Ordering::SeqCst)
    }
}

struct Io {
    sock: TcpStream,
    flags: Arc<Flags>,
    wq: Sender<Item>,
    wrx: Option<Receiver<Item>>,
}

struct Inner {
    mux: Mux,
    ios: HashMap<u16, Io>,
    pending: VecDeque<Accepted>,
    opening: HashSet<u16>,
    hold_until: Option<Instant>,
    cause: Option<EndCause>,
    phone_reason: Option<EndReason>,
    ended: bool,
    first: HashMap<u16, First>,
    /// `RST(policy)` for an OPEN, in a row.
    policy_in_row: u32,
    /// Three of them: waiting for the user.
    paused: bool,
    /// The pump holds a frame it has not finished sending (a stop waits for it).
    sending: bool,
    /// Every stream id is used: connections are refused, the live ones finish.
    ids_out: bool,
    /// Socket readers waiting for credit, and whether the pump waits for a
    /// frame: nobody is woken who does not wait.
    credit_waiters: u32,
    pump_waits: bool,
    /// A stop waits for the RSTs to go out.
    stopping: bool,
    /// A send failed: nothing more is sent; the reader takes what is left
    /// until its own end, or until this time.
    drain_until: Option<Instant>,
    /// The reader saw the carrier's end: all the phone sent has been read.
    read_all: bool,
}

struct Shared {
    role: Role,
    carrier: Arc<dyn Carrier>,
    inner: Mutex<Inner>,
    /// The pump (and a stop's flush) waits here.
    cv: Condvar,
    /// The socket readers wait here for credit.
    cv_credit: Condvar,
    gate: Option<Gate>,
    on_cnxn: OnCnxn,
    adbd_port: u16,
    /// The agreed window: what the sockets' kernel buffers are held to.
    window: u32,
    events: Sender<HostEvent>,
    connector: Option<Connector>,
    /// Asks the closer thread to end the carrier (never done under the lock:
    /// a carrier's `close` may wait for its own send lock).
    closer: Sender<()>,
    clock: Clock,
    /// The listener's connections (the computer's role).
    accepted: Option<Receiver<Accepted>>,
}

pub struct RelayHost {
    sh: Arc<Shared>,
    events: Receiver<HostEvent>,
    threads: Vec<JoinHandle<()>>,
}

/// The DATA bytes `f` carries.
fn data_len(f: &Frame) -> usize {
    match f {
        Frame::Data { data, .. } => data.len(),
        _ => 0,
    }
}

/// "retry in N s" in an RST's text: the wait it asks for.
fn retry_in(text: &str) -> Option<Duration> {
    let mut w = text.split_whitespace();
    while let Some(t) = w.next() {
        if t == "in" {
            return w
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .map(|n| Duration::from_secs(n.min(60)));
        }
    }
    None
}

/// Remembers the phone's word. A word that holds the relay (`stopped_by_user`,
/// `switched_off`, `forgotten`) always wins over a word that does not, so an
/// earlier `RST(shutdown)` with an unknown text (read as `shutdown`) never
/// hides it; among equals the first stays.
fn note_reason(slot: &mut Option<EndReason>, r: EndReason) {
    match slot {
        None => *slot = Some(r),
        Some(old) if old.auto_reconnect() && !r.auto_reconnect() => *slot = Some(r),
        Some(_) => {}
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wakes whoever waits for something the machine may now have.
    fn wake(&self, g: &Inner) {
        if g.pump_waits || g.ended {
            self.cv.notify_all();
        }
        if g.credit_waiters > 0 {
            self.cv_credit.notify_all();
        }
    }

    /// The time of the machine's clock (real, or a test's virtual one).
    fn now(&self) -> Instant {
        (self.clock)()
    }

    fn event(&self, e: HostEvent) {
        let _ = self.events.send(e);
    }

    fn stream_gone(&self, g: &mut Inner, sid: u16, abort: bool) {
        g.opening.remove(&sid);
        g.first.remove(&sid);
        if let Some(io) = g.ios.remove(&sid) {
            if abort {
                io.flags.aborted.store(true, Ordering::SeqCst);
                sock::abort(&io.sock);
                let _ = io.sock.shutdown(Shutdown::Read);
            } else {
                io.flags.closed.store(true, Ordering::SeqCst);
            }
            if self.role == Role::Computer
                && let Some(gate) = &self.gate
            {
                gate.connection_ended();
            }
        }
    }

    /// This side resets a stream (a socket error, a refusal).
    fn reset(&self, g: &mut Inner, sid: u16, code: RstCode, why: &str) {
        let now = self.now();
        g.mux.rst(sid, code, why, now);
        self.stream_gone(g, sid, true);
        self.event(HostEvent::StreamEnded {
            sid,
            how: StreamEnd::Reset(why.to_string()),
        });
        self.wake(g);
    }

    fn end(&self, g: &mut Inner, cause: EndCause) {
        if g.ended {
            return;
        }
        g.ended = true;
        // (the channel's word is noted before anything is concluded,
        // whatever ends the session: a timer, a stop, a failed send)
        if let Some(r) = self.carrier.closing_reason()
            && let Some(r) = EndReason::from_closing(&r)
        {
            note_reason(&mut g.phone_reason, r);
        }
        // (a send failed and the reader did not get to the end: the phone's
        // word may still be unread, so nothing is concluded from its absence)
        let unread = g.drain_until.is_some() && !g.read_all && g.phone_reason.is_none();
        let cause = match (cause, g.phone_reason) {
            // (the phone said why before the carrier went)
            (EndCause::TransportEnded, Some(r)) => EndCause::Phone(r),
            (EndCause::Local, _) => EndCause::Local,
            _ if unread => EndCause::WordUnread,
            (c, _) => c,
        };
        g.cause = Some(cause.clone());
        for sid in g.ios.keys().copied().collect::<Vec<_>>() {
            self.stream_gone(g, sid, true);
        }
        for a in g.pending.drain(..) {
            sock::abort(&a.stream);
        }
        // (what the listener handed over and nothing took yet)
        for a in self.accepted.iter().flat_map(|rx| rx.try_iter()) {
            sock::abort(&a.stream);
        }
        if let Some(gate) = &self.gate {
            gate.set_up(false);
            gate.connection_ended();
        }
        self.close_carrier();
        self.event(HostEvent::Ended(RelayEnd {
            cause,
            reason: g.phone_reason,
            stats: g.mux.stats(),
        }));
        self.wake(g);
    }

    /// Ends the carrier **off the lock**: `end` runs with the machine's lock
    /// held, and a carrier's `close` may wait for a lock of its own (a send
    /// that is stuck), which would stall every thread of the relay. The
    /// closer thread does it; if that thread could not start, a short-lived
    /// one does; only if no thread can be had at all (the process is out of
    /// threads) is it called here, and that is logged.
    fn close_carrier(&self) {
        if self.closer.send(()).is_ok() {
            return;
        }
        let c = self.carrier.clone();
        let spawned = std::thread::Builder::new()
            .name("relay-close".into())
            .spawn(move || c.close());
        if spawned.is_err() {
            log::error!("relay: no thread to close the carrier on; closing it under the lock");
            self.carrier.close(); // off-lock: last resort, no thread to be had
        }
    }

    fn apply(self: &Arc<Self>, g: &mut Inner, now: Instant) {
        for e in g.mux.take_effects() {
            match e {
                Effect::OpenRequest { sid, port, .. } => self.connect(sid, port),
                Effect::Opened { sid, first } => {
                    g.opening.remove(&sid);
                    g.policy_in_row = 0;
                    if first == First::Cnxn && self.on_cnxn == OnCnxn::Refuse {
                        self.reset(
                            g,
                            sid,
                            RstCode::Policy,
                            "the debug port answered without asking for a key",
                        );
                        continue;
                    }
                    g.first.insert(sid, first);
                    self.start_threads(g, sid);
                    self.event(HostEvent::Opened { sid, first });
                }
                Effect::Data { sid, data } => {
                    if let Some(io) = g.ios.get(&sid) {
                        let _ = io.wq.send(Item::Data(data));
                    }
                }
                Effect::PeerFin { sid } => {
                    if let Some(io) = g.ios.get(&sid) {
                        let _ = io.wq.send(Item::Fin);
                    }
                }
                Effect::PeerRst { sid, code, text } => {
                    if g.opening.contains(&sid) && self.role == Role::Computer {
                        // (a refused OPEN: the next one waits)
                        let wait = retry_in(&text).unwrap_or_default().max(OPEN_BACKOFF);
                        g.hold_until = Some(now + wait);
                        if code == RstCode::Policy {
                            g.policy_in_row += 1;
                            if g.policy_in_row == POLICY_IN_A_ROW {
                                g.paused = true;
                                self.event(HostEvent::PhoneRefuses);
                            }
                        } else {
                            g.policy_in_row = 0;
                        }
                    }
                    self.stream_gone(g, sid, true);
                    self.event(HostEvent::StreamEnded {
                        sid,
                        how: StreamEnd::PeerReset { code, text },
                    });
                }
                Effect::Finished { sid } => {
                    self.stream_gone(g, sid, false);
                    self.event(HostEvent::StreamEnded {
                        sid,
                        how: StreamEnd::Done,
                    });
                }
                Effect::Aborted { sid, code } => {
                    self.stream_gone(g, sid, true);
                    self.event(HostEvent::StreamEnded {
                        sid,
                        how: StreamEnd::Reset(format!("timeout ({code:?})")),
                    });
                }
            }
        }
    }

    /// Phone role: connect to adbd off the lock (it may take seconds).
    fn connect(self: &Arc<Self>, sid: u16, port: u16) {
        let me = self.clone();
        let spawned = std::thread::Builder::new()
            .name("relay-connect".into())
            .spawn(move || {
                let Some(conn) = &me.connector else { return };
                let r = conn(port);
                let mut g = me.lock();
                let now = me.now();
                if g.ended || !g.mux.is_live(sid) {
                    return;
                }
                match r {
                    Ok((s, first)) => {
                        let _ = s.set_nodelay(true);
                        sock::limit_buffers(&s, me.window);
                        let (tx, rx) = unbounded();
                        g.ios.insert(
                            sid,
                            Io {
                                sock: s,
                                flags: Arc::new(Flags {
                                    aborted: AtomicBool::new(false),
                                    closed: AtomicBool::new(false),
                                    write_shut: AtomicBool::new(false),
                                }),
                                wq: tx,
                                wrx: Some(rx),
                            },
                        );
                        g.mux.accept(sid, first, now);
                        me.start_threads(&mut g, sid);
                    }
                    Err((code, text)) => g.mux.rst(sid, code, &text, now),
                }
                me.wake(&g);
            });
        if spawned.is_err() {
            let mut g = self.lock();
            g.mux.rst(sid, RstCode::Internal, "no thread", self.now());
        }
    }

    fn start_threads(self: &Arc<Self>, g: &mut Inner, sid: u16) {
        let Some(io) = g.ios.get_mut(&sid) else {
            return;
        };
        let Some(rx) = io.wrx.take() else { return };
        let (Ok(rs), Ok(ws)) = (io.sock.try_clone(), io.sock.try_clone()) else {
            self.reset(g, sid, RstCode::Internal, "socket not cloneable");
            return;
        };
        let flags = io.flags.clone();
        // (buddy-adb's rules for a sliced socket: macOS's refusal after the
        // peer closed is no failure, Windows's send timeout is a last resort)
        if conn::set_slices(&io.sock, TICK).is_err() {
            self.reset(g, sid, RstCode::Internal, "socket timeouts");
            return;
        }
        let (a, b) = (self.clone(), self.clone());
        let f2 = flags.clone();
        let ok = std::thread::Builder::new()
            .name("relay-sock-read".into())
            .spawn(move || a.socket_reader(sid, rs, flags))
            .is_ok()
            && std::thread::Builder::new()
                .name("relay-sock-write".into())
                .spawn(move || b.socket_writer(sid, ws, rx, f2))
                .is_ok();
        if !ok {
            self.reset(g, sid, RstCode::Internal, "no thread");
        }
    }

    fn socket_reader(&self, sid: u16, mut s: TcpStream, flags: Arc<Flags>) {
        loop {
            // wait for credit: nothing is read without it (TCP backpressure)
            let n = {
                let mut g = self.lock();
                loop {
                    if flags.stop() || g.ended || !g.mux.is_live(sid) {
                        return;
                    }
                    let w = g.mux.send_window(sid);
                    if w > 0 {
                        break w;
                    }
                    g.credit_waiters += 1;
                    let (ng, _) = self
                        .cv_credit
                        .wait_timeout(g, TICK)
                        .unwrap_or_else(|e| e.into_inner());
                    g = ng;
                    g.credit_waiters -= 1;
                }
            };
            match conn::slice_ready(&s, false, TICK) {
                Ok(true) => {}
                Ok(false) => {
                    if flags.stop() {
                        return;
                    }
                    continue;
                }
                Err(_) => {
                    self.socket_failed(sid, &flags, "the socket's read failed");
                    return;
                }
            }
            let mut buf = vec![0u8; n];
            match s.read(&mut buf) {
                Ok(0) => {
                    // (a reset the writer's error already took reads as an
                    // end: never pass that on as a FIN. The order matters:
                    // the socket first, then whether this side ended it)
                    if sock::is_gone(&s) && !flags.write_shut.load(Ordering::SeqCst) {
                        self.socket_failed(sid, &flags, "the connection was reset");
                        return;
                    }
                    let mut g = self.lock();
                    if !flags.stop() {
                        let _ = g.mux.local_eof(sid, self.now());
                    }
                    self.wake(&g);
                    return;
                }
                Ok(k) => {
                    buf.truncate(k);
                    let mut g = self.lock();
                    if g.mux.send_data(sid, buf, self.now()).is_err() {
                        return;
                    }
                    self.wake(&g);
                }
                Err(e) if conn::slice_again(e.kind(), false) => {}
                Err(_) => {
                    self.socket_failed(sid, &flags, "the socket's read failed");
                    return;
                }
            }
        }
    }

    fn socket_writer(
        self: &Arc<Self>,
        sid: u16,
        mut s: TcpStream,
        rx: Receiver<Item>,
        flags: Arc<Flags>,
    ) {
        loop {
            match rx.recv_timeout(TICK) {
                Ok(Item::Data(d)) => {
                    let mut off = 0;
                    while off < d.len() {
                        if flags.stop() {
                            return;
                        }
                        match conn::slice_ready(&s, true, TICK) {
                            Ok(true) => {}
                            Ok(false) => continue,
                            Err(_) => {
                                self.socket_failed(sid, &flags, "the socket's write failed");
                                return;
                            }
                        }
                        match s.write(&d[off..]) {
                            Ok(0) => {
                                self.socket_failed(sid, &flags, "the socket's write failed");
                                return;
                            }
                            Ok(n) => off += n,
                            Err(e) if conn::slice_again(e.kind(), true) => {}
                            Err(_) => {
                                self.socket_failed(sid, &flags, "the socket's write failed");
                                return;
                            }
                        }
                    }
                    // (credit goes back only now that the write completed)
                    let mut g = self.lock();
                    let now = self.now();
                    g.mux.wrote(sid, d.len(), now);
                    self.apply(&mut g, now);
                    self.wake(&g);
                }
                Ok(Item::Fin) => {
                    flags.write_shut.store(true, Ordering::SeqCst);
                    let _ = s.shutdown(Shutdown::Write);
                }
                Err(RecvTimeoutError::Timeout) => {
                    if flags.stop() {
                        return;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn socket_failed(&self, sid: u16, flags: &Flags, why: &str) {
        if !flags.stop() {
            let mut g = self.lock();
            self.reset(&mut g, sid, RstCode::Reset, why);
        }
    }

    /// Computer role: takes the listener's connections and opens streams.
    fn open_pending(self: &Arc<Self>, g: &mut Inner, now: Instant) {
        if g.ids_out {
            // (no id is left: a new connection is refused; the ones that
            // live are let finish, then the session ends)
            self.refuse_pending(g);
            if g.mux.live() == 0 && g.ios.is_empty() {
                self.end(g, EndCause::IdsUsed);
            }
            return;
        }
        if g.paused {
            // (the phone refuses: the adb server's connections are reset until the user acts)
            for a in g.pending.drain(..) {
                sock::abort(&a.stream);
                if let Some(gate) = &self.gate {
                    gate.connection_ended();
                }
            }
            return;
        }
        while !g.pending.is_empty() {
            if g.hold_until.is_some_and(|t| now < t) {
                return;
            }
            match g.mux.open(self.adbd_port, now) {
                Ok(sid) => {
                    let a = g.pending.pop_front().unwrap();
                    let _ = a.stream.set_nodelay(true);
                    sock::limit_buffers(&a.stream, self.window);
                    let (tx, rx) = unbounded();
                    g.ios.insert(
                        sid,
                        Io {
                            sock: a.stream,
                            flags: Arc::new(Flags {
                                aborted: AtomicBool::new(false),
                                closed: AtomicBool::new(false),
                                write_shut: AtomicBool::new(false),
                            }),
                            wq: tx,
                            wrx: Some(rx),
                        },
                    );
                    g.opening.insert(sid);
                }
                // (the fifth waits for an ended stream; the 257th in 10 s waits too)
                Err(OpenError::Busy | OpenError::TooFast) => return,
                Err(OpenError::IdsUsed) => {
                    g.ids_out = true;
                    log::info!(
                        "relay: all stream ids are used; new connections are refused, \
                         live ones finish, a new relay session is needed"
                    );
                    self.event(HostEvent::IdsExhausted);
                    self.refuse_pending(g);
                    return;
                }
                Err(_) => {
                    let a = g.pending.pop_front().unwrap();
                    sock::abort(&a.stream);
                    if let Some(gate) = &self.gate {
                        gate.connection_ended();
                    }
                }
            }
        }
    }

    /// Resets every connection waiting for a stream.
    fn refuse_pending(&self, g: &mut Inner) {
        for a in g.pending.drain(..) {
            sock::abort(&a.stream);
            if let Some(gate) = &self.gate {
                gate.connection_ended();
            }
        }
    }

    fn reader(self: Arc<Self>) {
        loop {
            let raw = match self.carrier.recv() {
                Ok(r) => r,
                Err(_) => {
                    let mut g = self.lock();
                    g.read_all = true;
                    self.end(&mut g, EndCause::TransportEnded);
                    return;
                }
            };
            let mut g = self.lock();
            if g.ended {
                return;
            }
            let now = self.now();
            let r = codec::decode(&raw)
                .map_err(|e| MuxError::Protocol(e.to_string()))
                .and_then(|f| {
                    // (the word is read from the frame itself: the machine
                    // says nothing of an RST for a stream this side had
                    // already reset)
                    if let Frame::Rst {
                        code: RstCode::Shutdown,
                        text,
                        ..
                    } = &f
                    {
                        note_reason(&mut g.phone_reason, EndReason::parse(text));
                    }
                    g.mux.handle(f, now)
                });
            if let Err(e) = r {
                self.end(&mut g, EndCause::Mux(e));
                return;
            }
            self.apply(&mut g, now);
            self.wake(&g);
        }
    }

    fn pump(self: Arc<Self>) {
        loop {
            let frames = {
                let mut g = self.lock();
                loop {
                    if g.ended {
                        return;
                    }
                    let now = self.now();
                    if let Some(f) = g.mux.next_out(now) {
                        // (what else is ready goes in the same write, as long
                        // as it is small)
                        let mut room = BATCH_DATA.saturating_sub(data_len(&f));
                        let mut frames = vec![codec::encode(&f)];
                        while frames.len() < 16
                            && let Some(f) = g.mux.next_out_within(now, room)
                        {
                            room -= data_len(&f);
                            frames.push(codec::encode(&f));
                        }
                        g.sending = true;
                        break frames;
                    }
                    g.pump_waits = true;
                    let (ng, _) = self
                        .cv
                        .wait_timeout(g, TICK)
                        .unwrap_or_else(|e| e.into_inner());
                    g = ng;
                    g.pump_waits = false;
                }
            };
            // (off the lock: a stuck carrier must not stop the timers)
            if self.carrier.send_all(&frames).is_err() {
                // (the session does not end here: the phone's last words may
                // still be on their way to the reader)
                let mut g = self.lock();
                g.sending = false;
                g.drain_until = Some(self.now() + DRAIN);
                self.wake(&g);
                return;
            }
            // (a frame out may free the next; the flush of a stop waits on this)
            let mut g = self.lock();
            g.sending = false;
            if g.stopping {
                self.cv.notify_all();
            }
            if g.credit_waiters > 0 {
                self.cv_credit.notify_all();
            }
        }
    }

    fn housekeeper(self: Arc<Self>) {
        loop {
            let got = match &self.accepted {
                Some(rx) => rx.recv_timeout(TICK).ok(),
                None => {
                    std::thread::sleep(TICK);
                    None
                }
            };
            let mut g = self.lock();
            if g.ended {
                // (taken as the session ended: still never a clean end)
                if let Some(a) = got {
                    sock::abort(&a.stream);
                }
                return;
            }
            let now = self.now();
            if let Some(a) = got {
                g.pending.push_back(a);
            }
            if g.drain_until.is_some() {
                self.refuse_pending(&mut g);
                if g.drain_until.is_some_and(|t| now >= t) {
                    self.end(&mut g, EndCause::TransportEnded);
                    return;
                }
            } else if self.role == Role::Computer {
                self.open_pending(&mut g, now);
            }
            if let Err(e) = g.mux.tick(now) {
                self.end(&mut g, EndCause::Mux(e));
                return;
            }
            self.apply(&mut g, now);
            self.wake(&g);
        }
    }
}

impl RelayHost {
    /// The computer's relay: the listener's connections go through the carrier.
    pub fn computer(
        carrier: Arc<dyn Carrier>,
        cfg: HostConfig,
        accepted: Receiver<Accepted>,
    ) -> RelayHost {
        RelayHost::computer_with_clock(carrier, cfg, accepted, real_clock())
    }

    /// The same on a given [`Clock`] (tests: a virtual one).
    pub fn computer_with_clock(
        carrier: Arc<dyn Carrier>,
        cfg: HostConfig,
        accepted: Receiver<Accepted>,
        clock: Clock,
    ) -> RelayHost {
        if let Some(g) = &cfg.gate {
            g.set_up(true);
        }
        let mux = MuxConfig::new(Role::Computer, cfg.agreed.window, cfg.agreed.silence);
        RelayHost::spawn(
            Role::Computer,
            carrier,
            mux,
            cfg.adbd_port,
            cfg.on_cnxn,
            cfg.gate,
            Some(accepted),
            None,
            clock,
        )
    }

    /// The phone's half, for the fake companion and the tests: an OPEN is
    /// answered by `connector`.
    pub fn phone(carrier: Arc<dyn Carrier>, agreed: Agreed, connector: Connector) -> RelayHost {
        let mux = MuxConfig::new(Role::Phone, agreed.window, agreed.silence);
        RelayHost::spawn(
            Role::Phone,
            carrier,
            mux,
            0,
            OnCnxn::Warn,
            None,
            None,
            Some(connector),
            real_clock(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn(
        role: Role,
        carrier: Arc<dyn Carrier>,
        mux: MuxConfig,
        adbd_port: u16,
        on_cnxn: OnCnxn,
        gate: Option<Gate>,
        accepted: Option<Receiver<Accepted>>,
        connector: Option<Connector>,
        clock: Clock,
    ) -> RelayHost {
        let (etx, erx) = unbounded();
        let (ctx, crx) = unbounded::<()>();
        let now0 = clock();
        let mux_window = mux.window;
        let sh = Arc::new(Shared {
            role,
            carrier,
            inner: Mutex::new(Inner {
                mux: Mux::new(mux, now0),
                ios: HashMap::new(),
                pending: VecDeque::new(),
                opening: HashSet::new(),
                hold_until: None,
                cause: None,
                phone_reason: None,
                ended: false,
                first: HashMap::new(),
                policy_in_row: 0,
                paused: false,
                sending: false,
                ids_out: false,
                drain_until: None,
                read_all: false,
                credit_waiters: 0,
                pump_waits: false,
                stopping: false,
            }),
            cv: Condvar::new(),
            cv_credit: Condvar::new(),
            gate,
            on_cnxn,
            adbd_port,
            window: mux_window,
            events: etx,
            connector,
            closer: ctx,
            clock,
            accepted,
        });
        let mut threads = Vec::new();
        let mut go = |name: &str, f: Box<dyn FnOnce() + Send>| match std::thread::Builder::new()
            .name(name.into())
            .spawn(f)
        {
            Ok(h) => threads.push(h),
            Err(_) => {
                let mut g = sh.lock();
                sh.end(&mut g, EndCause::TransportEnded);
            }
        };
        let c = sh.carrier.clone();
        go(
            "relay-closer",
            Box::new(move || {
                if crx.recv().is_ok() {
                    c.close(); // off-lock: this thread holds no lock
                }
            }),
        );
        let s = sh.clone();
        go("relay-reader", Box::new(move || s.reader()));
        let s = sh.clone();
        go("relay-pump", Box::new(move || s.pump()));
        let s = sh.clone();
        go("relay-housekeeper", Box::new(move || s.housekeeper()));
        RelayHost {
            sh,
            events: erx,
            threads,
        }
    }

    /// Streams opened, ended, and the session's end.
    pub fn events(&self) -> &Receiver<HostEvent> {
        &self.events
    }

    pub fn stats(&self) -> Stats {
        self.sh.lock().mux.stats()
    }

    /// Streams that are live now.
    pub fn live_streams(&self) -> usize {
        self.sh.lock().mux.live()
    }

    /// What this side holds for the peer's sake, in cost (never above `4 * window * 2`).
    pub fn held_cost(&self) -> u64 {
        self.sh.lock().mux.held_cost()
    }

    pub fn is_running(&self) -> bool {
        !self.sh.lock().ended
    }

    /// The user acted again on the computer (asked for adb through the
    /// phone, started the relay by hand): connections are opened again after
    /// the phone's refusals.
    pub fn user_acted(&self) {
        let mut g = self.sh.lock();
        g.paused = false;
        g.policy_in_row = 0;
        g.hold_until = None;
    }

    /// The carrier's `session.closing` event said `reason` (`relay_<word>`):
    /// the phone's word for why it ended. Without a word, an end of the
    /// carrier is [`EndCause::TransportEnded`].
    pub fn note_closing(&self, reason: &str) {
        if let Some(r) = EndReason::from_closing(reason) {
            note_reason(&mut self.sh.lock().phone_reason, r);
        }
    }

    /// Test hook: every stream id is used up (the next OPEN finds none).
    #[doc(hidden)]
    pub fn use_up_ids(&self) {
        self.sh.lock().mux.use_up_ids();
    }

    /// This side stops: RST(shutdown) on every stream, then the carrier closes.
    pub fn stop(&self) {
        self.stop_text("the computer stopped the relay");
    }

    /// The phone's half stops for `reason`: the word is the text of every
    /// stream's RST(shutdown), as the companion does.
    pub fn stop_with(&self, reason: EndReason) {
        self.stop_text(reason.word());
    }

    fn stop_text(&self, text: &str) {
        let mut g = self.sh.lock();
        if g.ended {
            return;
        }
        let now = self.sh.now();
        let sids = g.mux.rst_all(RstCode::Shutdown, text, now);
        for sid in sids {
            self.sh.stream_gone(&mut g, sid, true);
        }
        g.stopping = true;
        self.sh.wake(&g);
        // (a wait for real sends and reads: the real clock, not the machine's)
        let began = Instant::now();
        while !g.ended {
            let limit = if g.drain_until.is_some() {
                // (a send failed: the reader is given its time for the word)
                DRAIN
            } else if g.mux.has_out() || g.sending {
                STOP_FLUSH
            } else {
                break;
            };
            if began.elapsed() >= limit {
                break;
            }
            let (ng, _) = self
                .sh
                .cv
                .wait_timeout(g, TICK / 5)
                .unwrap_or_else(|e| e.into_inner());
            g = ng;
        }
        self.sh.end(&mut g, EndCause::Local);
    }

    /// Waits for the session to end; how it ended.
    pub fn wait(mut self) -> RelayEnd {
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        let g = self.sh.lock();
        RelayEnd {
            cause: g.cause.clone().unwrap_or(EndCause::TransportEnded),
            reason: g.phone_reason,
            stats: g.mux.stats(),
        }
    }
}

impl Drop for RelayHost {
    fn drop(&mut self) {
        let mut g = self.sh.lock();
        self.sh.end(&mut g, EndCause::Local);
    }
}

/// A [`Carrier`] over two in-process channels, for tests and the fake
/// companion: `pair()` gives the two ends. Frames are delivered whole and in
/// order; `close` on either end ends both.
pub mod memory {
    use super::*;

    pub struct MemoryCarrier {
        tx: Sender<Vec<u8>>,
        rx: Receiver<Vec<u8>>,
        closed: Arc<AtomicBool>,
    }

    pub fn pair() -> (Arc<MemoryCarrier>, Arc<MemoryCarrier>) {
        let (a_tx, b_rx) = unbounded();
        let (b_tx, a_rx) = unbounded();
        let closed = Arc::new(AtomicBool::new(false));
        (
            Arc::new(MemoryCarrier {
                tx: a_tx,
                rx: a_rx,
                closed: closed.clone(),
            }),
            Arc::new(MemoryCarrier {
                tx: b_tx,
                rx: b_rx,
                closed,
            }),
        )
    }

    impl Carrier for MemoryCarrier {
        fn send(&self, frame: &[u8]) -> io::Result<()> {
            if self.closed.load(Ordering::SeqCst) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.tx
                .send(frame.to_vec())
                .map_err(|_| io::ErrorKind::BrokenPipe.into())
        }

        fn recv(&self) -> io::Result<Vec<u8>> {
            loop {
                match self.rx.recv_timeout(TICK) {
                    Ok(f) => return Ok(f),
                    Err(RecvTimeoutError::Timeout) => {
                        if self.closed.load(Ordering::SeqCst) {
                            return Err(io::ErrorKind::UnexpectedEof.into());
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
            }
        }

        fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::peer::Checked;
    use std::net::TcpListener;

    fn accepted() -> (TcpStream, Accepted) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (stream, peer) = l.accept().unwrap();
        let checked = Checked::Unchecked("test");
        (
            c,
            Accepted {
                stream,
                peer,
                checked,
            },
        )
    }

    fn assert_reset(mut c: TcpStream, what: &str) {
        // (macOS refuses it on a socket that is reset already; the read then
        // does not block, and a clean end still fails)
        conn::timeout_set(c.set_read_timeout(Some(Duration::from_secs(10)))).unwrap();
        match c.read(&mut [0u8; 1]) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                ) => {}
            r => panic!("{what}: not a reset: {r:?}"),
        }
    }

    fn host(rx: Receiver<Accepted>) -> (RelayHost, Arc<memory::MemoryCarrier>) {
        let (a, b) = memory::pair();
        let agreed = Agreed {
            max_streams: 4,
            silence: Duration::from_secs(10),
            window: 16384,
        };
        let cfg = HostConfig {
            agreed,
            adbd_port: 5555,
            on_cnxn: OnCnxn::Refuse,
            gate: None,
        };
        (RelayHost::computer(a, cfg, rx), b)
    }

    /// Review 2 L1: a connection the housekeeper has taken from the listener
    /// while the session ends, and one still waiting in the channel.
    #[test]
    fn a_connection_taken_or_queued_as_the_session_ends_is_reset() {
        let (tx, rx) = unbounded();
        let (h, _phone) = host(rx.clone());
        let mut g = h.sh.lock();
        let (c1, a1) = accepted();
        tx.send(a1).unwrap();
        // (the housekeeper takes it and then waits for the lock held here)
        while !rx.is_empty() {
            std::thread::yield_now();
        }
        let (c2, a2) = accepted();
        tx.send(a2).unwrap();
        h.sh.end(&mut g, EndCause::Local);
        drop(g);
        assert_reset(c2, "queued");
        assert_reset(c1, "taken");
    }

    /// The adb server's connection, reset by it; a write on this side has run
    /// into the reset when `write_first`, else the socket's reader is the first.
    /// What the read says differs: hand it to the relay, which must pass a
    /// reset on to the phone, never a FIN (a transfer cut off would look
    /// finished).
    fn a_reset_is_passed_on_as_a_reset(write_first: bool) {
        let (tx, rx) = unbounded();
        let (_h, phone) = host(rx);
        let (client, mut a) = accepted();
        assert!(sock::abort(&client));
        drop(client);
        if write_first {
            // (the first write after the reset arrived takes its error)
            let until = Instant::now() + Duration::from_secs(10);
            while a.stream.write(b"x").is_ok() {
                assert!(Instant::now() < until, "the reset never arrived");
                std::thread::yield_now();
            }
            // Linux reads as an end from then on; Windows says "reset" again
            // and again, and so does macOS (CI: the write does not use the
            // reset up there). The relay must pass on a reset either way.
            match a.stream.read(&mut [0u8; 1]) {
                Ok(0) if !cfg!(windows) => {}
                Err(e)
                    if cfg!(any(windows, target_os = "macos"))
                        && matches!(
                            e.kind(),
                            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                        ) => {}
                r => panic!("after the reset: {r:?}"),
            }
        }
        tx.send(a).unwrap();
        let next = || codec::decode(&phone.recv().unwrap()).unwrap();
        let Frame::Open { sid, .. } = next() else {
            panic!("no OPEN")
        };
        let opened = Frame::Opened {
            sid,
            first: First::Auth,
            credit: 16384,
        };
        phone.send(&codec::encode(&opened)).unwrap();
        match next() {
            Frame::Rst { sid: s, .. } => assert_eq!(s, sid),
            f => panic!("not a reset: {f:?}"),
        }
    }

    #[test]
    fn a_reset_a_write_ran_into_first_is_not_passed_on_as_a_fin() {
        a_reset_is_passed_on_as_a_reset(true);
    }

    /// The reader meets the reset itself: an error (on Windows, the only way).
    #[test]
    fn a_reset_the_reader_meets_is_not_passed_on_as_a_fin() {
        a_reset_is_passed_on_as_a_reset(false);
    }

    /// The relay's sockets follow buddy-adb's rules, not a second copy.
    #[test]
    fn the_relays_sockets_use_the_shared_slice_rules() {
        let src = include_str!("host.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        for own in [
            "set_read_timeout",
            "set_write_timeout",
            "ErrorKind::TimedOut",
        ] {
            assert!(!code.contains(own), "host.rs has its own {own}");
        }
        for shared in ["conn::set_slices", "conn::slice_ready", "conn::slice_again"] {
            assert!(code.contains(shared), "host.rs does not use {shared}");
        }
    }
}
