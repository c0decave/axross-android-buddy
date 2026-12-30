//! The relay's stream multiplexer, with no sockets, no threads and no clock
//! of its own (docs/PROTOCOL.md section 14 of the companion): every rule of
//! "Streams and flow control", "Closing", "Liveness" and "Limits" in one
//! place, driven by frames, by the sockets' events and by `now`.
//!
//! One type serves both ends ([`Role`]): the computer's relay (buddy) and
//! the phone's half, which the fake companion and the conformance scripts
//! use (`protocol/fixtures/relay.json` is written for the phone's side of
//! one session). The runtime ([`super::host`]) wraps it in a lock and
//! threads; everything here is deterministic and testable with virtual time.
//!
//! The rules it keeps:
//!
//! - **credit** counts cost (`max(len, 256)`) per stream and direction; DATA
//!   is queued only while credit is held; CREDIT is returned only after the
//!   socket write completed, in batches of `window / 4` of cost (the one
//!   last CREDIT after the peer's FIN may be smaller), and only up to what
//!   was handed to the carrier;
//! - **ids** are chosen by the computer, strictly rising, never reused;
//!   at most 4 streams live, and more than 256 opens in 10 s is an error;
//! - **late frames** after an RST (or both FINs) are tolerated per stream,
//!   in bytes, 64 frames that are not DATA, for 10 s;
//! - **control before data**: a PING waits behind at most one frame;
//!   a FIN never overtakes its stream's data;
//! - **liveness**: any valid frame is life; PING after `silence`, at least
//!   every 10 s whatever arrives; two unanswered end the session;
//! - **timeouts** per stream (no OPENED in 10 s, half-closed 10 s, credit or
//!   a socket write stuck for `max(30 s, 3 * silence)`) are `RST(timeout)`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::time::{Duration, Instant};

use super::codec::{self, COST_MIN, FRAME_MAX, First, Frame, RstCode};

/// Relay sessions of one paired computer at most (a reconnect overlaps one).
pub const SESSIONS_PER_COMPUTER: usize = 2;
/// At most this many streams are live at once.
pub const MAX_STREAMS: usize = 4;
/// A stream that opened more than this many in [`OPENS_WINDOW`] is a protocol error.
pub const OPENS_MAX: usize = 256;
pub const OPENS_WINDOW: Duration = Duration::from_secs(10);
/// Late frames that are not DATA, per stream.
pub const LATE_FRAMES_MAX: u32 = 64;
/// How long late frames are tolerated after an end.
pub const LINGER: Duration = Duration::from_secs(10);
/// A PING goes out at least this often, whatever arrives.
pub const FORCE_PING: Duration = Duration::from_secs(10);
pub const HALF_CLOSED: Duration = Duration::from_secs(10);
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
pub const WINDOW_MIN: u32 = 16384;
pub const WINDOW_MAX: u32 = 1_048_576;
pub const SILENCE_MIN: Duration = Duration::from_millis(10_000);
pub const SILENCE_MAX: Duration = Duration::from_millis(120_000);
/// Pending answers kept (the newest).
const PONGS_MAX: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Computer,
    Phone,
}

#[derive(Clone, Copy, Debug)]
pub struct MuxConfig {
    pub role: Role,
    /// The window agreed in `relay.enable`: the credit each side grants per stream.
    pub window: u32,
    /// The silence agreed in `relay.enable`.
    pub silence: Duration,
}

impl MuxConfig {
    /// A config with the window and silence clamped as `relay.enable` does.
    pub fn new(role: Role, window: u32, silence: Duration) -> MuxConfig {
        MuxConfig {
            role,
            window: window.clamp(WINDOW_MIN, WINDOW_MAX),
            silence: silence.clamp(SILENCE_MIN, SILENCE_MAX),
        }
    }

    fn pong_timeout(&self) -> Duration {
        self.silence * 3 / 5
    }

    fn stall_limit(&self) -> Duration {
        (self.silence * 3).max(Duration::from_secs(30))
    }
}

/// Why the session must end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MuxError {
    /// The peer broke a rule (`protocol_error`).
    Protocol(String),
    /// Two PINGs unanswered (`dead_peer`).
    DeadPeer,
}

impl MuxError {
    /// The reason word the session reports.
    pub fn reason(&self) -> &'static str {
        match self {
            MuxError::Protocol(_) => "protocol_error",
            MuxError::DeadPeer => "dead_peer",
        }
    }
}

impl fmt::Display for MuxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MuxError::Protocol(m) => write!(f, "protocol_error: {m}"),
            MuxError::DeadPeer => write!(f, "dead_peer: the other side stopped answering"),
        }
    }
}

impl std::error::Error for MuxError {}

fn perr<T>(m: impl Into<String>) -> Result<T, MuxError> {
    Err(MuxError::Protocol(m.into()))
}

/// Why this side cannot open a stream now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// Four streams live: keep the connection until one has ended.
    Busy,
    /// 65535 ids used: start a new relay session.
    IdsUsed,
    /// More than 256 opens in 10 s.
    TooFast,
    /// Only the computer opens streams.
    NotComputer,
}

/// Why DATA, FIN or RST cannot be queued for a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    /// The stream is not open (not yet, or ended).
    NotOpen,
    /// More than [`Mux::send_window`] allows.
    NoCredit,
    /// Empty, or over 16384 bytes.
    BadLength,
    /// After this side's FIN.
    AfterFin,
}

/// What the runtime must do about the peer's frames and the timers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Phone: connect to adbd on `port`, then [`Mux::accept`] or [`Mux::rst`].
    OpenRequest { sid: u16, port: u16, credit: u32 },
    /// Computer: the phone answered the OPEN; `first` is what adbd said.
    Opened { sid: u16, first: First },
    /// Write these bytes to the socket, then [`Mux::wrote`].
    Data { sid: u16, data: Vec<u8> },
    /// After the data before it was written: shut down the socket's output.
    PeerFin { sid: u16 },
    /// The peer reset the stream: abort the socket.
    PeerRst {
        sid: u16,
        code: RstCode,
        text: String,
    },
    /// Both ends done and everything written: close the socket (cleanly).
    Finished { sid: u16 },
    /// This side reset the stream by a timer: abort the socket.
    Aborted { sid: u16, code: RstCode },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum St {
    /// Computer: OPEN sent, no OPENED yet.
    Opening,
    /// Phone: OPEN received, adbd not connected yet.
    Connecting,
    Open,
}

struct Stream {
    st: St,
    send_credit: u32,
    on_wire: u32,
    recv_allowed: u32,
    unwritten: u32,
    owed: u32,
    fin_recv: bool,
    fin_pending: bool,
    fin_sent: bool,
    data_q: VecDeque<Vec<u8>>,
    born: Instant,
    last_activity: Instant,
    half_since: Option<Instant>,
    credit_wait_since: Option<Instant>,
    write_since: Option<Instant>,
}

impl Stream {
    fn new(st: St, now: Instant, send_credit: u32, recv_allowed: u32) -> Stream {
        Stream {
            st,
            send_credit,
            on_wire: 0,
            recv_allowed,
            unwritten: 0,
            owed: 0,
            fin_recv: false,
            fin_pending: false,
            fin_sent: false,
            data_q: VecDeque::new(),
            born: now,
            last_activity: now,
            half_since: None,
            credit_wait_since: None,
            write_since: None,
        }
    }
}

struct Linger {
    until: Instant,
    late_data: u32,
    late_credit: u32,
    late_fin: u32,
    late_opened: u32,
    late_other: u32,
}

/// Counters only (never a frame's content).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub frames_in: u64,
    pub frames_out: u64,
    pub data_in: u64,
    pub data_out: u64,
}

pub struct Mux {
    cfg: MuxConfig,
    streams: BTreeMap<u16, Stream>,
    linger: HashMap<u16, Linger>,
    last_sid: u16,
    ctl: VecDeque<Frame>,
    credit_out: BTreeMap<u16, u32>,
    effects: VecDeque<Effect>,
    opens: VecDeque<Instant>,
    rr: u16,
    last_rx: Instant,
    last_ping: Instant,
    outstanding: Vec<u64>,
    ping_deadline: Option<Instant>,
    misses: u32,
    token: u64,
    stats: Stats,
}

impl Mux {
    pub fn new(cfg: MuxConfig, now: Instant) -> Mux {
        Mux {
            cfg,
            streams: BTreeMap::new(),
            linger: HashMap::new(),
            last_sid: 0,
            ctl: VecDeque::new(),
            credit_out: BTreeMap::new(),
            effects: VecDeque::new(),
            opens: VecDeque::new(),
            rr: 0,
            last_rx: now,
            last_ping: now,
            outstanding: Vec::new(),
            ping_deadline: None,
            misses: 0,
            token: 0x5eed_0000_0000_0001,
            stats: Stats::default(),
        }
    }

    pub fn config(&self) -> &MuxConfig {
        &self.cfg
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Streams that are live (opening, open, or waiting for their writes).
    pub fn live(&self) -> usize {
        self.streams.len()
    }

    pub fn is_live(&self, sid: u16) -> bool {
        self.streams.contains_key(&sid)
    }

    pub fn is_open(&self, sid: u16) -> bool {
        self.streams.get(&sid).is_some_and(|s| s.st == St::Open)
    }

    pub fn live_sids(&self) -> Vec<u16> {
        self.streams.keys().copied().collect()
    }

    /// What this side holds for the peer's sake: queued DATA and received
    /// DATA not yet written, in cost. Never above `4 * window * 2`.
    pub fn held_cost(&self) -> u64 {
        self.streams
            .values()
            .map(|s| {
                s.unwritten as u64
                    + s.data_q
                        .iter()
                        .map(|d| codec::cost(d.len()) as u64)
                        .sum::<u64>()
            })
            .sum()
    }

    /// Effects since the last call.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        self.effects.drain(..).collect()
    }

    /// Whether a frame is waiting to go out.
    pub fn has_out(&self) -> bool {
        !self.ctl.is_empty()
            || !self.credit_out.is_empty()
            || self
                .streams
                .values()
                .any(|s| !s.data_q.is_empty() || (s.fin_pending && !s.fin_sent))
    }

    /// Whether a control frame (anything but DATA) is waiting.
    pub fn has_control_out(&self) -> bool {
        !self.ctl.is_empty()
            || !self.credit_out.is_empty()
            || self
                .streams
                .values()
                .any(|s| s.fin_pending && !s.fin_sent && s.data_q.is_empty())
    }

    // ---- local actions -------------------------------------------------

    /// Test hook: the ids run out (ids only rise, so this is a legal jump).
    #[doc(hidden)]
    pub fn use_up_ids(&mut self) {
        self.last_sid = u16::MAX;
    }

    /// Computer: opens a stream to `port` on the phone. The OPEN grants the window.
    pub fn open(&mut self, port: u16, now: Instant) -> Result<u16, OpenError> {
        if self.cfg.role != Role::Computer {
            return Err(OpenError::NotComputer);
        }
        if self.streams.len() >= MAX_STREAMS {
            return Err(OpenError::Busy);
        }
        if self.last_sid == u16::MAX {
            return Err(OpenError::IdsUsed);
        }
        self.trim_opens(now);
        if self.opens.len() >= OPENS_MAX {
            return Err(OpenError::TooFast);
        }
        self.opens.push_back(now);
        self.last_sid += 1;
        let sid = self.last_sid;
        let w = self.cfg.window;
        self.streams
            .insert(sid, Stream::new(St::Opening, now, 0, w));
        self.ctl.push_back(Frame::Open {
            sid,
            port,
            credit: w,
        });
        Ok(sid)
    }

    /// Phone: adbd answered; the stream is open and OPENED goes out with the window.
    pub fn accept(&mut self, sid: u16, first: First, now: Instant) -> bool {
        let w = self.cfg.window;
        match self.streams.get_mut(&sid) {
            Some(s) if s.st == St::Connecting => {
                s.st = St::Open;
                s.last_activity = now;
                self.ctl.push_back(Frame::Opened {
                    sid,
                    first,
                    credit: w,
                });
                true
            }
            _ => false,
        }
    }

    /// Bytes that may be read from the stream's socket now: at most one
    /// frame, at most the credit held; 0 below 256 (stop reading).
    pub fn send_window(&self, sid: u16) -> usize {
        match self.streams.get(&sid) {
            Some(s) if s.st == St::Open && !s.fin_pending && s.send_credit >= COST_MIN => {
                (s.send_credit as usize).min(FRAME_MAX)
            }
            _ => 0,
        }
    }

    /// Queues one DATA frame (1..=[`Mux::send_window`] bytes).
    pub fn send_data(&mut self, sid: u16, data: Vec<u8>, now: Instant) -> Result<(), SendError> {
        if data.is_empty() || data.len() > FRAME_MAX {
            return Err(SendError::BadLength);
        }
        let Some(s) = self.streams.get_mut(&sid) else {
            return Err(SendError::NotOpen);
        };
        if s.st != St::Open {
            return Err(SendError::NotOpen);
        }
        if s.fin_pending {
            return Err(SendError::AfterFin);
        }
        let c = codec::cost(data.len());
        if c > s.send_credit {
            return Err(SendError::NoCredit);
        }
        s.send_credit -= c;
        if s.send_credit < COST_MIN && s.credit_wait_since.is_none() {
            s.credit_wait_since = Some(now);
        }
        s.data_q.push_back(data);
        Ok(())
    }

    /// The socket read hit EOF (the adb server or adbd closed its side): FIN follows the data.
    pub fn local_eof(&mut self, sid: u16, now: Instant) -> Result<(), SendError> {
        let Some(s) = self.streams.get_mut(&sid) else {
            return Err(SendError::NotOpen);
        };
        if s.st != St::Open {
            return Err(SendError::NotOpen);
        }
        if s.fin_pending {
            return Err(SendError::AfterFin);
        }
        s.fin_pending = true;
        s.half_since.get_or_insert(now);
        Ok(())
    }

    /// The writer wrote `len` bytes of a DATA the peer sent: the credit for
    /// them is owed (batched), and the stream may be finished.
    pub fn wrote(&mut self, sid: u16, len: usize, now: Instant) {
        let window = self.cfg.window;
        let Some(s) = self.streams.get_mut(&sid) else {
            return;
        };
        let c = codec::cost(len);
        s.unwritten = s.unwritten.saturating_sub(c);
        s.owed += c;
        s.write_since = if s.unwritten > 0 { Some(now) } else { None };
        if s.owed >= window / 4 || (s.fin_recv && s.unwritten == 0 && s.owed > 0) {
            *self.credit_out.entry(sid).or_insert(0) += s.owed;
            s.owed = 0;
        }
        self.maybe_finish(sid, now);
    }

    /// This side ends the stream (socket error, timeout, stop): RST goes out, the
    /// queue is dropped, late frames are tolerated. A no-op for a stream that ended.
    pub fn rst(&mut self, sid: u16, code: RstCode, text: &str, now: Instant) {
        let Some(s) = self.streams.remove(&sid) else {
            return;
        };
        self.credit_out.remove(&sid);
        self.linger.insert(
            sid,
            Linger {
                until: now + LINGER,
                late_data: s.recv_allowed,
                late_credit: s.on_wire,
                late_fin: 1,
                late_opened: u32::from(s.st == St::Opening),
                late_other: 0,
            },
        );
        self.ctl.push_back(Frame::rst(sid, code, text));
    }

    /// RST(shutdown) with `text` on every live stream (the app or this side stopping).
    pub fn rst_all(&mut self, code: RstCode, text: &str, now: Instant) -> Vec<u16> {
        let sids = self.live_sids();
        for sid in &sids {
            self.rst(*sid, code, text, now);
        }
        sids
    }

    // ---- the peer's frames ---------------------------------------------

    /// One valid frame of the peer. An error ends the session.
    pub fn handle(&mut self, f: Frame, now: Instant) -> Result<(), MuxError> {
        self.stats.frames_in += 1;
        self.last_rx = now;
        match f {
            Frame::Ping { token } => {
                self.ctl.push_back(Frame::Pong { token });
                let pongs = self
                    .ctl
                    .iter()
                    .filter(|f| matches!(f, Frame::Pong { .. }))
                    .count();
                if pongs > PONGS_MAX
                    && let Some(i) = self
                        .ctl
                        .iter()
                        .position(|f| matches!(f, Frame::Pong { .. }))
                {
                    self.ctl.remove(i);
                }
                Ok(())
            }
            Frame::Pong { token } => {
                // (only a PONG of an outstanding PING counts; the rest is ignored)
                if self.outstanding.contains(&token) {
                    self.outstanding.clear();
                    self.ping_deadline = None;
                    self.misses = 0;
                }
                Ok(())
            }
            Frame::Open { sid, port, credit } => self.on_open(sid, port, credit, now),
            Frame::Opened { sid, first, credit } => self.on_opened(sid, first, credit, now),
            other => self.on_stream_frame(other, now),
        }
    }

    fn trim_opens(&mut self, now: Instant) {
        while self
            .opens
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= OPENS_WINDOW)
        {
            self.opens.pop_front();
        }
    }

    fn on_open(&mut self, sid: u16, port: u16, credit: u32, now: Instant) -> Result<(), MuxError> {
        if self.cfg.role == Role::Computer {
            return perr("OPEN to the computer");
        }
        if sid <= self.last_sid {
            return perr("stream id not above the last one");
        }
        if credit > self.cfg.window {
            return perr("OPEN credit above the window");
        }
        self.trim_opens(now);
        if self.opens.len() >= OPENS_MAX {
            return perr("more than 256 streams opened in 10 s");
        }
        self.opens.push_back(now);
        self.last_sid = sid;
        let w = self.cfg.window;
        if self.streams.len() >= MAX_STREAMS {
            // (never live: refused at once, the session goes on)
            self.linger.insert(
                sid,
                Linger {
                    until: now + LINGER,
                    late_data: w,
                    late_credit: 0,
                    late_fin: 1,
                    late_opened: 0,
                    late_other: 0,
                },
            );
            self.ctl
                .push_back(Frame::rst(sid, RstCode::Policy, "too many streams at once"));
            return Ok(());
        }
        self.streams
            .insert(sid, Stream::new(St::Connecting, now, credit, w));
        self.effects
            .push_back(Effect::OpenRequest { sid, port, credit });
        Ok(())
    }

    fn on_opened(
        &mut self,
        sid: u16,
        first: First,
        credit: u32,
        now: Instant,
    ) -> Result<(), MuxError> {
        if self.cfg.role == Role::Phone {
            return perr("OPENED to the phone");
        }
        if let Some(l) = self.linger.get_mut(&sid) {
            if now >= l.until {
                self.linger.remove(&sid);
                return perr("OPENED for a stream that ended");
            }
            if l.late_opened == 0 {
                return perr("OPENED for a stream that ended");
            }
            l.late_opened -= 1;
            l.late_other += 1;
            if l.late_other > LATE_FRAMES_MAX {
                return perr("too many late frames");
            }
            return Ok(());
        }
        let Some(s) = self.streams.get_mut(&sid) else {
            return perr("OPENED for an unknown stream");
        };
        if s.st != St::Opening {
            return perr("OPENED twice");
        }
        if credit > self.cfg.window {
            return perr("OPENED credit above the window");
        }
        s.st = St::Open;
        s.send_credit = credit;
        s.last_activity = now;
        self.effects.push_back(Effect::Opened { sid, first });
        Ok(())
    }

    fn on_stream_frame(&mut self, f: Frame, now: Instant) -> Result<(), MuxError> {
        let sid = f.sid();
        if let Some(l) = self.linger.get_mut(&sid) {
            if now >= l.until {
                self.linger.remove(&sid);
                return perr(format!("{} for a stream that ended", f.type_name()));
            }
            if !matches!(f, Frame::Data { .. }) {
                l.late_other += 1;
                if l.late_other > LATE_FRAMES_MAX {
                    return perr("too many late frames");
                }
            }
            match f {
                Frame::Data { data, .. } => {
                    let c = codec::cost(data.len());
                    if c > l.late_data {
                        return perr("late DATA beyond the credit given");
                    }
                    l.late_data -= c;
                }
                Frame::Credit { n, .. } => {
                    if n > l.late_credit {
                        return perr("late CREDIT beyond what was sent");
                    }
                    l.late_credit -= n;
                }
                Frame::Fin { .. } => {
                    if l.late_fin == 0 {
                        return perr("late FIN twice");
                    }
                    l.late_fin -= 1;
                }
                Frame::Rst { .. } => {
                    self.linger.remove(&sid);
                }
                _ => return perr(format!("{} for a stream that ended", f.type_name())),
            }
            return Ok(());
        }
        let Some(s) = self.streams.get_mut(&sid) else {
            return perr(format!("{} for an unknown stream", f.type_name()));
        };
        if let Frame::Rst { code, text, .. } = f {
            self.streams.remove(&sid);
            self.credit_out.remove(&sid);
            self.effects.push_back(Effect::PeerRst { sid, code, text });
            return Ok(());
        }
        if s.st != St::Open {
            return perr(format!("{} before the stream was open", f.type_name()));
        }
        match f {
            Frame::Data { data, .. } => {
                if s.fin_recv {
                    return perr("DATA after FIN");
                }
                let c = codec::cost(data.len());
                if c > s.recv_allowed {
                    return perr("DATA beyond the credit given");
                }
                s.recv_allowed -= c;
                if s.unwritten == 0 {
                    s.write_since = Some(now);
                }
                s.unwritten += c;
                s.last_activity = now;
                self.stats.data_in += data.len() as u64;
                self.effects.push_back(Effect::Data { sid, data });
            }
            Frame::Credit { n, .. } => {
                if n > s.on_wire {
                    return perr("CREDIT beyond what was sent");
                }
                s.on_wire -= n;
                s.send_credit += n;
                if s.send_credit >= COST_MIN {
                    s.credit_wait_since = None;
                }
            }
            Frame::Fin { .. } => {
                if s.fin_recv {
                    return perr("second FIN");
                }
                s.fin_recv = true;
                s.half_since.get_or_insert(now);
                if s.unwritten == 0 && s.owed > 0 {
                    // (the one last CREDIT, for the rest)
                    *self.credit_out.entry(sid).or_insert(0) += s.owed;
                    s.owed = 0;
                }
                self.effects.push_back(Effect::PeerFin { sid });
                self.maybe_finish(sid, now);
            }
            other => return perr(format!("unexpected {}", other.type_name())),
        }
        Ok(())
    }

    /// Both FINs and everything received written: the stream is done; only
    /// CREDIT for what was sent may still arrive.
    fn maybe_finish(&mut self, sid: u16, now: Instant) {
        let done = self
            .streams
            .get(&sid)
            .is_some_and(|s| s.fin_sent && s.fin_recv && s.unwritten == 0 && s.st == St::Open);
        if done {
            let s = self.streams.remove(&sid).unwrap();
            self.linger.insert(
                sid,
                Linger {
                    until: now + LINGER,
                    late_data: 0,
                    late_credit: s.on_wire,
                    late_fin: 0,
                    late_opened: 0,
                    late_other: 0,
                },
            );
            self.effects.push_back(Effect::Finished { sid });
        }
    }

    // ---- going out -----------------------------------------------------

    /// The next frame for the carrier: control first (a frame in flight is
    /// never preempted), then CREDIT, FIN once its stream's data is out,
    /// then one DATA frame, streams in turn.
    pub fn next_out(&mut self, now: Instant) -> Option<Frame> {
        self.next_out_within(now, usize::MAX)
    }

    /// [`Mux::next_out`], but None when the next frame is DATA of more than
    /// `room` bytes (it stays where it is).
    pub fn next_out_within(&mut self, now: Instant, room: usize) -> Option<Frame> {
        let f = self.pop(now, room)?;
        self.stats.frames_out += 1;
        Some(f)
    }

    fn pop(&mut self, now: Instant, room: usize) -> Option<Frame> {
        if let Some(f) = self.ctl.pop_front() {
            return Some(f);
        }
        if let Some((&sid, &n)) = self.credit_out.iter().next() {
            self.credit_out.remove(&sid);
            if let Some(s) = self.streams.get_mut(&sid) {
                s.recv_allowed += n;
            }
            return Some(Frame::Credit { sid, n });
        }
        let fin = self
            .streams
            .iter()
            .find(|(_, s)| s.fin_pending && !s.fin_sent && s.data_q.is_empty())
            .map(|(&sid, _)| sid);
        if let Some(sid) = fin {
            self.streams.get_mut(&sid).unwrap().fin_sent = true;
            self.maybe_finish(sid, now);
            return Some(Frame::Fin { sid });
        }
        let next = self
            .streams
            .range(self.rr.saturating_add(1)..)
            .chain(self.streams.range(..=self.rr))
            .find(|(_, s)| !s.data_q.is_empty())
            .map(|(&sid, _)| sid)?;
        if self.streams[&next]
            .data_q
            .front()
            .is_some_and(|d| d.len() > room)
        {
            return None;
        }
        self.rr = next;
        let s = self.streams.get_mut(&next).unwrap();
        let data = s.data_q.pop_front().unwrap();
        s.on_wire += codec::cost(data.len());
        s.last_activity = now;
        self.stats.data_out += data.len() as u64;
        Some(Frame::Data { sid: next, data })
    }

    // ---- time ----------------------------------------------------------

    /// The timers: stream timeouts (RST(timeout), an [`Effect::Aborted`]),
    /// late-frame expiry, and the liveness PINGs. `Err` ends the session.
    pub fn tick(&mut self, now: Instant) -> Result<(), MuxError> {
        self.linger.retain(|_, l| now < l.until);
        self.trim_opens(now);
        let stall = self.cfg.stall_limit();
        let answering = self.misses == 0;
        let mut dead: Vec<(u16, &'static str)> = Vec::new();
        for (&sid, s) in &self.streams {
            let age = |t: Instant| now.saturating_duration_since(t);
            if s.st != St::Open {
                if age(s.born) >= OPEN_TIMEOUT {
                    dead.push((sid, "no answer to the OPEN"));
                }
                continue;
            }
            if let Some(h) = s.half_since
                && !(s.fin_sent && s.fin_recv)
                && age(h.max(s.last_activity)) >= HALF_CLOSED
            {
                dead.push((sid, "half-closed with no data"));
                continue;
            }
            if answering {
                if s.credit_wait_since.is_some_and(|t| age(t) >= stall) {
                    dead.push((sid, "no credit came back"));
                } else if s.write_since.is_some_and(|t| age(t) >= stall) {
                    dead.push((sid, "a socket write did not finish"));
                }
            }
        }
        for (sid, why) in dead {
            self.rst(sid, RstCode::Timeout, why, now);
            self.effects.push_back(Effect::Aborted {
                sid,
                code: RstCode::Timeout,
            });
        }
        if let Some(d) = self.ping_deadline {
            if now >= d {
                self.misses += 1;
                if self.misses >= 2 {
                    return Err(MuxError::DeadPeer);
                }
                self.send_ping(now);
            }
        } else if now.saturating_duration_since(self.last_rx) >= self.cfg.silence
            || now.saturating_duration_since(self.last_ping) >= FORCE_PING
        {
            self.misses = 0;
            self.send_ping(now);
        }
        Ok(())
    }

    fn send_ping(&mut self, now: Instant) {
        self.token = self
            .token
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.outstanding.push(self.token);
        self.ctl.push_back(Frame::Ping { token: self.token });
        self.last_ping = now;
        self.ping_deadline = Some(now + self.cfg.pong_timeout());
    }
}
