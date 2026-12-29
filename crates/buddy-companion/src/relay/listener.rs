//! The localhost listener the adb server connects to (design: "The
//! localhost listener"), and the registration with the adb server.
//!
//! - Binds **127.0.0.1**, an ephemeral port, never 5555-5585 (the adb
//!   server probes that range for emulators) - never `::` or 0.0.0.0.
//! - Accepts only while a **window** is open (opened for the 10 s after this
//!   program asked the server to connect, used up by the first connection
//!   **that passes the owner check**), or while the relay is **up** and no
//!   connection is live (the server's own reconnects). One live connection
//!   at a time; every other connect is reset at once.
//! - Checks who connected ([`super::peer`]): the owner of the socket, where
//!   the OS says. A connection the check denies is reset and does **not**
//!   use the window up (another program must not be able to shut the real
//!   adb server out by connecting first). No number of denials closes the
//!   window. What a hostile program can cost is bounded per time instead:
//!   after [`DENIAL_BURST`] owner checks in a row, one every
//!   [`DENIAL_EVERY`]. The program is named where the OS tells it
//!   ([`Gate::interference`], and a warning in the log).
//! - Binds an AF_INET socket on 127.0.0.1, so a dual-stack client that
//!   connects to `::ffff:127.0.0.1` arrives as 127.0.0.1 too (the check reads
//!   the v4-mapped rows of the system's IPv6 table for it, see [`super::peer`]);
//!   `::1` does not reach it at all.
//! - Its thread polls a non-blocking socket every [`POLL`] and the stop flag:
//!   dropping the listener needs no wake-up connection and cannot hang.
//!   A failing accept (no descriptors left) backs off and is counted and
//!   logged, never spun on ([`Gate::accept_errors`]).
//! - Registers with the server through the host protocol
//!   (`host:connect:127.0.0.1:N`), by [`register`]; the server's address is
//!   the [`Adb`] given, so tests use a fake server and never an adb binary.
//!
//! What it does not claim: it is not "only your adb can reach this". The
//! lock is adb's own key at the phone; this is a narrow door in front of it.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use buddy_adb::wifi::{ConnectError, Connected};
use buddy_adb::{Adb, Ctl};
use crossbeam_channel::{Receiver, Sender, unbounded};

use super::peer::{self, Checked, Intruder, PeerPolicy, Verdict};
use super::sock;

/// How long a connection is awaited after `adb connect` was issued.
pub const WINDOW: Duration = Duration::from_secs(10);

/// Denials taken at once, before they are spaced out (a full accept queue).
pub const DENIAL_BURST: u32 = 128;
/// Beyond the burst, one owner check of a denied connection per this long:
/// enough to empty the accept queue quickly, and not a busy core.
pub const DENIAL_EVERY: Duration = Duration::from_millis(2);
/// The program behind the denials is looked up (a scan of /proc) and written
/// to the log at most this often.
const NAME_EVERY: Duration = Duration::from_secs(1);

/// The accept thread looks at the socket and the stop flag this often.
const POLL: Duration = Duration::from_millis(50);
/// The longest a dropped listener waits for its thread (then it detaches:
/// the thread leaves at its next look at the stop flag).
const JOIN_WAIT: Duration = Duration::from_secs(1);

/// The adb server probes these ports for emulators: never bound here.
const EMULATOR_PORTS: std::ops::RangeInclusive<u16> = 5555..=5585;

/// Why a connection was not taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not from 127.0.0.1.
    NotLocal,
    /// No window open and no relay up with a free slot.
    NoWindow,
    /// A connection is live already.
    Busy,
    /// The owner check said no.
    Peer(String),
}

/// A connection the listener took.
#[derive(Debug)]
pub struct Accepted {
    pub stream: TcpStream,
    pub peer: SocketAddr,
    pub checked: Checked,
}

#[derive(Default)]
struct GateState {
    window_until: Option<Instant>,
    up: bool,
    live: bool,
    refused: Vec<Refused>,
    /// Counts the openings and closings of the window.
    window_seq: u64,
    /// Owner-check denials since the window was opened.
    denied: u64,
    intruder: Option<Intruder>,
    /// Accept errors in all, and the last one's text.
    accept_errors: u64,
    last_accept_error: Option<String>,
}

/// What [`Gate::take`] took: the window as it was, to put back when the
/// owner check denies the connection.
#[derive(Clone, Copy, Debug)]
struct Taken {
    window_until: Option<Instant>,
    window_seq: u64,
}

/// The rules of who may connect now. Shared by the listener's thread and
/// the relay that uses the connection.
#[derive(Clone, Default)]
pub struct Gate {
    s: Arc<Mutex<GateState>>,
}

impl Gate {
    pub fn new() -> Gate {
        Gate::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.s.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The next connection is awaited for [`WINDOW`] (call before `adb connect`).
    pub fn open_window(&self, now: Instant) {
        let mut g = self.lock();
        g.window_until = Some(now + WINDOW);
        g.window_seq += 1;
        g.denied = 0;
        g.intruder = None;
    }

    pub fn close_window(&self) {
        let mut g = self.lock();
        g.window_until = None;
        g.window_seq += 1;
    }

    /// What to tell the user when another program connects to the listener's
    /// port: how many connections were refused since the window was opened,
    /// and whose the last one looked at was.
    pub fn interference(&self) -> Option<String> {
        let g = self.lock();
        if g.denied == 0 {
            return None;
        }
        let who = match &g.intruder {
            Some(i) => i.to_string(),
            None => "not named by the system".into(),
        };
        Some(format!(
            "another program keeps connecting to the relay's port ({who}); \
             {} connections were refused",
            g.denied
        ))
    }

    /// The relay session is up: the adb server's own reconnects are taken
    /// while no connection is live.
    pub fn set_up(&self, up: bool) {
        self.lock().up = up;
    }

    /// The connection taken ended (its stream is gone).
    pub fn connection_ended(&self) {
        self.lock().live = false;
    }

    pub fn is_live(&self) -> bool {
        self.lock().live
    }

    /// How many accepts failed so far, and the last error (a persistent one
    /// is a problem to show: no descriptors left, say).
    pub fn accept_errors(&self) -> (u64, Option<String>) {
        let g = self.lock();
        (g.accept_errors, g.last_accept_error.clone())
    }

    fn accept_failed(&self, e: &io::Error) -> u64 {
        let mut g = self.lock();
        g.accept_errors += 1;
        g.last_accept_error = Some(e.to_string());
        g.accept_errors
    }

    /// What was refused so far (the last 32), for the log and the tests.
    pub fn refused(&self) -> Vec<Refused> {
        self.lock().refused.clone()
    }

    /// May a connection from `peer` be taken at `now`? Takes the slot when
    /// it says yes and uses the window up; a connection the owner check then
    /// denies gives both back ([`Gate::give_back`]).
    fn take(&self, peer: SocketAddr, now: Instant) -> Result<Taken, Refused> {
        let mut g = self.lock();
        let was = g.window_until;
        let seq = g.window_seq;
        let r = if !matches!(peer.ip(), IpAddr::V4(a) if a == Ipv4Addr::LOCALHOST) {
            Err(Refused::NotLocal)
        } else if g.live {
            Err(Refused::Busy)
        } else if g.window_until.is_some_and(|t| now < t) || g.up {
            Ok(())
        } else {
            Err(Refused::NoWindow)
        };
        match &r {
            Ok(()) => {
                g.live = true;
                g.window_until = None;
            }
            Err(e) => {
                if g.refused.len() >= 32 {
                    g.refused.remove(0);
                }
                g.refused.push(e.clone());
            }
        }
        r.map(|()| Taken {
            window_until: was,
            window_seq: seq,
        })
    }

    /// An accepted connection failed the owner check: the slot is free again
    /// **and the window is as it was** (a denied connection uses nothing up),
    /// unless it was opened or closed meanwhile.
    fn give_back(&self, why: String, taken: Taken) {
        let mut g = self.lock();
        g.live = false;
        if g.refused.len() >= 32 {
            g.refused.remove(0);
        }
        g.refused.push(Refused::Peer(why));
        g.denied += 1;
        if g.window_seq == taken.window_seq {
            g.window_until = taken.window_until;
        }
    }

    fn name_intruder(&self, i: Intruder) {
        self.lock().intruder = Some(i);
    }
}

/// The spacing of the owner checks that deny (a virtual scheduling time, so
/// the burst comes back while nothing is denied).
#[derive(Default)]
struct Rate {
    due: Option<Instant>,
}

impl Rate {
    /// One denial at `now`: how long to wait before the next accept.
    fn spend(&mut self, now: Instant) -> Duration {
        let due = self.due.map_or(now, |d| d.max(now)) + DENIAL_EVERY;
        self.due = Some(due);
        (due - now).saturating_sub(DENIAL_EVERY * DENIAL_BURST)
    }
}

pub struct Listener {
    addr: SocketAddr,
    pub gate: Gate,
    rx: Receiver<Accepted>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    /// Binds 127.0.0.1 on an ephemeral port (outside 5555-5585).
    pub fn bind(policy: PeerPolicy) -> io::Result<Listener> {
        let mut last = None;
        for _ in 0..16 {
            let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let addr = l.local_addr()?;
            if EMULATOR_PORTS.contains(&addr.port()) {
                last = Some(addr.port());
                continue;
            }
            return Ok(Listener::start(l, addr, policy));
        }
        Err(io::Error::other(format!(
            "no port outside the adb emulator range (last {last:?})"
        )))
    }

    fn start(l: TcpListener, addr: SocketAddr, policy: PeerPolicy) -> Listener {
        let gate = Gate::new();
        let (tx, rx) = unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (gate, stop) = (gate.clone(), stop.clone());
            std::thread::Builder::new()
                .name("relay-listener".into())
                .spawn(move || accept_loop(l, addr, policy, gate, stop, tx))
                .ok()
        };
        Listener {
            addr,
            gate,
            rx,
            stop,
            thread,
        }
    }

    /// The address to give `adb connect`: 127.0.0.1:N.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Connections taken, in order.
    pub fn accepted(&self) -> &Receiver<Accepted> {
        &self.rx
    }
}

impl Drop for Listener {
    /// Tells the thread to stop and waits for it for at most [`JOIN_WAIT`]
    /// (it looks at the flag every [`POLL`]; only a /proc scan in the owner
    /// check can take longer). A thread that is still busy is let go: it
    /// leaves at its next look at the flag and closes the socket.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let Some(t) = self.thread.take() else { return };
        let until = Instant::now() + JOIN_WAIT;
        while !t.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        if t.is_finished() {
            let _ = t.join();
        } else {
            log::warn!("relay listener: its thread is busy; detached, it ends by itself");
        }
        // (taken and never fetched: a reset, never a clean end)
        for a in self.rx.try_iter() {
            sock::abort(&a.stream);
        }
    }
}

fn accept_loop(
    l: TcpListener,
    local: SocketAddr,
    policy: PeerPolicy,
    gate: Gate,
    stop: Arc<AtomicBool>,
    tx: Sender<Accepted>,
) {
    if let Err(e) = l.set_nonblocking(true) {
        log::error!("relay listener: cannot poll the socket ({e}); not listening");
        return;
    }
    let check = |peer_addr| peer::check(policy, local, peer_addr);
    serve(&mut || l.accept(), local, &check, &gate, &stop, &tx);
}

/// Sleeps `d` in steps of [`POLL`], and no longer once the stop flag is set.
fn sleep_unless_stopped(d: Duration, stop: &AtomicBool) {
    let until = Instant::now() + d;
    while !stop.load(Ordering::SeqCst) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(POLL));
    }
}

/// The accept loop over any `accept` (a non-blocking one: `WouldBlock` means
/// "nothing now") and owner check, so a failing accept and a stream of
/// denials can be tested.
fn serve(
    accept: &mut dyn FnMut() -> io::Result<(TcpStream, SocketAddr)>,
    local: SocketAddr,
    check: &dyn Fn(SocketAddr) -> Verdict,
    gate: &Gate,
    stop: &AtomicBool,
    tx: &Sender<Accepted>,
) {
    let mut pause = POLL;
    let mut rate = Rate::default();
    let mut named: Option<Instant> = None;
    while !stop.load(Ordering::SeqCst) {
        let (stream, peer_addr) = match accept() {
            Ok(c) => {
                pause = POLL;
                c
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(POLL);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                // (EMFILE, ENOBUFS...: it comes again at once; wait, 50 ms
                // doubling to 2 s, and say so)
                let n = gate.accept_failed(&e);
                if n.is_power_of_two() {
                    log::warn!("relay listener: accept failed ({e}), {n} so far; backing off");
                }
                sleep_unless_stopped(pause, stop);
                pause = (pause * 2).min(Duration::from_secs(2));
                continue;
            }
        };
        // (an accepted socket may inherit the listener's non-blocking mode)
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        let taken = match gate.take(peer_addr, Instant::now()) {
            Ok(t) => t,
            Err(why) => {
                log::trace!("relay listener: connection refused ({why:?})");
                sock::abort(&stream);
                continue;
            }
        };
        match check(peer_addr) {
            Verdict::Allowed(checked) => {
                if let Checked::Unchecked(why) = &checked {
                    log::debug!("relay listener: peer unchecked ({why})");
                }
                let _ = stream.set_nodelay(true);
                if let Err(e) = tx.send(Accepted {
                    stream,
                    peer: peer_addr,
                    checked,
                }) {
                    sock::abort(&e.0.stream);
                    return;
                }
            }
            Verdict::Denied(why) => {
                let now = Instant::now();
                log::trace!("relay listener: peer refused ({why})");
                gate.give_back(why, taken);
                // (named while its socket is still there)
                if named.is_none_or(|t| now.duration_since(t) >= NAME_EVERY) {
                    named = Some(now);
                    if let Some(i) = peer::who(local, peer_addr) {
                        gate.name_intruder(i);
                    }
                    if let Some(text) = gate.interference() {
                        log::warn!("relay listener: {text}");
                    }
                }
                sock::abort(&stream);
                sleep_unless_stopped(rate.spend(Instant::now()), stop);
            }
        }
    }
}

/// Asks the adb server to connect to the listener (`host:connect:127.0.0.1:N`):
/// the window is open for the time it takes. The answer is the server's
/// own: "connected" or "already connected". Never starts an adb server or
/// runs an adb binary: `adb` names the server's address.
pub fn register(
    adb: &Adb,
    ctl: &Ctl,
    listener: &Listener,
) -> Result<(String, Connected), ConnectError> {
    let serial = listener.addr().to_string();
    listener.gate.open_window(Instant::now());
    let r = adb.connect(&serial, ctl);
    // (a server that said "connected" has made its connection, which the
    // listener's thread may not have taken yet: the first connection uses
    // the window up, or it runs out; a refusal or "already connected" made
    // none)
    if !matches!(r, Ok(Connected::Now)) {
        listener.gate.close_window();
    }
    r.map(|c| (serial, c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn tk(g: &Gate, peer: SocketAddr, now: Instant) -> Result<(), Refused> {
        g.take(peer, now).map(|_| ())
    }

    #[test]
    fn only_127_0_0_1_may_connect() {
        let g = Gate::new();
        g.set_up(true);
        g.open_window(Instant::now());
        for p in [
            "10.0.0.5:4000",
            "192.168.1.9:4000",
            "[::1]:4000",
            "127.0.0.2:4000",
            "0.0.0.0:1",
        ] {
            assert_eq!(
                tk(&g, addr(p), Instant::now()),
                Err(Refused::NotLocal),
                "{p}"
            );
        }
        assert!(!g.is_live(), "a refusal takes no slot");
        assert_eq!(tk(&g, addr("127.0.0.1:4000"), Instant::now()), Ok(()));
    }

    #[test]
    fn the_window_is_used_up_by_one_connection_and_runs_out() {
        let now = Instant::now();
        let g = Gate::new();
        assert_eq!(tk(&g, addr("127.0.0.1:1"), now), Err(Refused::NoWindow));
        g.open_window(now);
        assert_eq!(
            tk(&g, addr("127.0.0.1:2"), now + Duration::from_secs(9)),
            Ok(())
        );
        assert_eq!(
            tk(&g, addr("127.0.0.1:3"), now + Duration::from_secs(9)),
            Err(Refused::Busy)
        );
        g.connection_ended();
        // (used up: not open for a second connection)
        assert_eq!(
            tk(&g, addr("127.0.0.1:4"), now + Duration::from_secs(9)),
            Err(Refused::NoWindow)
        );
        g.open_window(now);
        assert_eq!(
            tk(&g, addr("127.0.0.1:5"), now + Duration::from_secs(11)),
            Err(Refused::NoWindow)
        );
    }

    #[test]
    fn while_up_the_servers_own_reconnect_is_taken_once_nothing_is_live() {
        let now = Instant::now();
        let g = Gate::new();
        g.set_up(true);
        assert_eq!(tk(&g, addr("127.0.0.1:1"), now), Ok(()));
        assert_eq!(tk(&g, addr("127.0.0.1:2"), now), Err(Refused::Busy));
        g.connection_ended();
        assert_eq!(tk(&g, addr("127.0.0.1:3"), now), Ok(()));
        g.connection_ended();
        g.set_up(false);
        assert_eq!(tk(&g, addr("127.0.0.1:4"), now), Err(Refused::NoWindow));
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn a_denied_connection_does_not_use_up_the_window() {
        let now = Instant::now();
        let g = Gate::new();
        g.open_window(now);
        // (a hostile program connects first and the owner check denies it)
        let taken = g.take(addr("127.0.0.1:1"), now).unwrap();
        g.give_back("not the adb server".into(), taken);
        assert!(!g.is_live());
        // the real server's connection, in the same window, is taken
        let t = g.take(addr("127.0.0.1:2"), now + Duration::from_secs(5));
        assert!(t.is_ok(), "{:?}", g.refused());
        // (and that one uses the window up)
        g.connection_ended();
        assert_eq!(
            g.take(addr("127.0.0.1:3"), now + Duration::from_secs(5))
                .map(|_| ()),
            Err(Refused::NoWindow)
        );
    }

    #[test]
    fn a_denied_connection_does_not_extend_the_window() {
        let now = Instant::now();
        let g = Gate::new();
        g.open_window(now);
        let taken = g
            .take(addr("127.0.0.1:1"), now + Duration::from_secs(9))
            .unwrap();
        g.give_back("x".into(), taken);
        assert_eq!(
            g.take(addr("127.0.0.1:2"), now + Duration::from_secs(11))
                .map(|_| ()),
            Err(Refused::NoWindow),
            "the window still ends at 10 s"
        );
    }

    #[test]
    fn no_number_of_denials_ends_the_window() {
        let now = Instant::now();
        let g = Gate::new();
        g.open_window(now);
        for i in 0..5000 {
            let t = g
                .take(addr("127.0.0.1:1"), now)
                .unwrap_or_else(|e| panic!("denial {i}: {e:?}"));
            g.give_back("no".into(), t);
        }
        assert!(g.take(addr("127.0.0.1:2"), now).is_ok());
        let text = g.interference().unwrap();
        assert!(text.contains("5000 connections"), "{text}");
        g.open_window(now);
        assert_eq!(g.interference(), None);
    }

    #[test]
    fn a_window_closed_while_a_connection_was_checked_stays_closed() {
        let now = Instant::now();
        let g = Gate::new();
        g.open_window(now);
        let t = g.take(addr("127.0.0.1:1"), now).unwrap();
        g.close_window();
        g.give_back("no".into(), t);
        assert_eq!(
            g.take(addr("127.0.0.1:2"), now).map(|_| ()),
            Err(Refused::NoWindow)
        );
    }

    #[test]
    fn denials_are_spaced_after_a_burst_and_the_burst_comes_back() {
        let now = Instant::now();
        let mut r = Rate::default();
        for i in 0..DENIAL_BURST {
            assert_eq!(r.spend(now), Duration::ZERO, "{i}");
        }
        assert_eq!(r.spend(now), DENIAL_EVERY);
        assert_eq!(r.spend(now), DENIAL_EVERY * 2);
        assert_eq!(r.spend(now + Duration::from_secs(5)), Duration::ZERO);
    }

    /// A listener that is served connections the owner check denies as fast
    /// as it takes them.
    #[test]
    fn the_accept_loop_spaces_its_denials() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let (gate, stop) = (Gate::new(), AtomicBool::new(false));
        gate.open_window(Instant::now());
        let (tx, _rx) = unbounded();
        let n = 1200u32;
        let mut served = 0;
        let started = Instant::now();
        serve(
            &mut || {
                if served == n {
                    stop.store(true, Ordering::SeqCst);
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                served += 1;
                let _c = TcpStream::connect(at)?;
                Ok((l.accept()?.0, addr("127.0.0.1:1")))
            },
            at,
            &|_| Verdict::Denied("no".into()),
            &gate,
            &stop,
            &tx,
        );
        let took = started.elapsed();
        assert!(took >= DENIAL_EVERY * (n - DENIAL_BURST - 1), "{took:?}");
    }

    /// Review 2 L3: a long back-off does not hold up the stop.
    #[test]
    fn a_stop_during_a_long_back_off_is_seen_at_once() {
        use std::sync::atomic::AtomicUsize;
        let gate = Gate::new();
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let (tx, _rx) = unbounded();
        let t = {
            let (stop, calls) = (stop.clone(), calls.clone());
            std::thread::spawn(move || {
                serve(
                    &mut || {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Err(io::Error::from_raw_os_error(24))
                    },
                    addr("127.0.0.1:1"),
                    &|_| Verdict::Allowed(Checked::Unchecked("test")),
                    &gate,
                    &stop,
                    &tx,
                )
            })
        };
        // (the sixth call begins a pause of 1.6 s)
        while calls.load(Ordering::SeqCst) < 6 {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(20));
        let asked = Instant::now();
        stop.store(true, Ordering::SeqCst);
        t.join().unwrap();
        let took = asked.elapsed();
        assert!(took < Duration::from_millis(800), "{took:?}");
    }

    #[test]
    fn connections_nobody_fetched_are_reset_when_the_listener_goes() {
        use std::io::Read;
        let l = Listener::bind(PeerPolicy::Any).unwrap();
        l.gate.open_window(Instant::now());
        let mut c = TcpStream::connect(l.addr()).unwrap();
        while l.accepted().is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(l);
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let e = c.read(&mut [0u8; 1]).expect_err("a reset, not an end");
        assert!(
            matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ),
            "{e:?}"
        );
    }

    #[test]
    fn a_persistent_accept_error_backs_off_and_is_counted() {
        use std::sync::atomic::AtomicUsize;
        let gate = Gate::new();
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let (tx, _rx) = unbounded();
        let t = {
            let (gate, stop, calls) = (gate.clone(), stop.clone(), calls.clone());
            std::thread::spawn(move || {
                serve(
                    &mut || {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Err(io::Error::from_raw_os_error(24)) // EMFILE
                    },
                    addr("127.0.0.1:1"),
                    &|_| Verdict::Allowed(Checked::Unchecked("test")),
                    &gate,
                    &stop,
                    &tx,
                )
            })
        };
        let started = Instant::now();
        while calls.load(Ordering::SeqCst) < 4 {
            std::thread::sleep(Duration::from_millis(5));
        }
        // (50 + 100 + 200 ms lie between the first and the fourth try, less
        // the little before the clock was read here: a spin takes no time)
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(250), "{waited:?}");
        stop.store(true, Ordering::SeqCst);
        t.join().unwrap();
        let n = calls.load(Ordering::SeqCst);
        let (count, last) = gate.accept_errors();
        assert_eq!(count as usize, n);
        assert!(last.is_some_and(|m| !m.is_empty()));
    }

    #[test]
    fn dropping_waits_a_bounded_time_for_a_busy_thread_and_lets_it_go() {
        // (a thread that is stuck for 4 s, as a long /proc scan would be)
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn(|| std::thread::sleep(Duration::from_secs(4)));
        let (_tx, rx) = unbounded();
        let l = Listener {
            addr: addr("127.0.0.1:1"),
            gate: Gate::new(),
            rx,
            stop: stop.clone(),
            thread: Some(thread),
        };
        let t = Instant::now();
        drop(l);
        let took = t.elapsed();
        assert!(stop.load(Ordering::SeqCst), "the thread was told to stop");
        assert!(took < Duration::from_millis(2500), "dropping took {took:?}");
        assert!(took >= JOIN_WAIT, "{took:?}");
        // (and one that is quick is joined at once)
        let thread = std::thread::spawn(|| {});
        let (_tx, rx) = unbounded();
        let l = Listener {
            addr: addr("127.0.0.1:1"),
            gate: Gate::new(),
            rx,
            stop: Arc::new(AtomicBool::new(false)),
            thread: Some(thread),
        };
        let t = Instant::now();
        drop(l);
        assert!(t.elapsed() < JOIN_WAIT);
    }
}
