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
//!   adb server out by connecting first); so that a hostile program cannot
//!   keep the listener busy either, at most [`DENIED_PER_WINDOW`] denials are
//!   taken per window, after which the window is closed and said so
//!   ([`Refused::TooManyDenied`], a warning in the log).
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

use super::peer::{self, Checked, PeerPolicy, Verdict};
use super::sock;

/// How long a connection is awaited after `adb connect` was issued.
pub const WINDOW: Duration = Duration::from_secs(10);

/// How many connections the owner check may deny in one window before the
/// window is closed (a program that keeps connecting is not the adb server).
pub const DENIED_PER_WINDOW: u32 = 8;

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
    /// The owner check said no [`DENIED_PER_WINDOW`] times in one window: the
    /// window is closed.
    TooManyDenied,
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
    /// Owner-check denials since the window was opened.
    denied_in_window: u32,
    /// Accept errors in all, and the last one's text.
    accept_errors: u64,
    last_accept_error: Option<String>,
}

/// What [`Gate::take`] took: the window as it was, to put back when the
/// owner check denies the connection.
#[derive(Clone, Copy, Debug)]
struct Taken {
    window_until: Option<Instant>,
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
        g.denied_in_window = 0;
    }

    pub fn close_window(&self) {
        self.lock().window_until = None;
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
        r.map(|()| Taken { window_until: was })
    }

    /// An accepted connection failed the owner check: the slot is free again
    /// **and the window is as it was** (a denied connection uses nothing up),
    /// up to [`DENIED_PER_WINDOW`] denials, then the window is closed.
    fn give_back(&self, why: String, taken: Taken) {
        let mut g = self.lock();
        g.live = false;
        let push = |g: &mut GateState, r: Refused| {
            if g.refused.len() >= 32 {
                g.refused.remove(0);
            }
            g.refused.push(r);
        };
        push(&mut g, Refused::Peer(why));
        // (put back unless the window was opened or closed meanwhile)
        if taken.window_until.is_some() && g.window_until.is_none() {
            g.denied_in_window += 1;
            if g.denied_in_window >= DENIED_PER_WINDOW {
                log::warn!(
                    "relay listener: {} connections in one window failed the owner check; \
                     the window is closed (something else is connecting to this port)",
                    g.denied_in_window
                );
                push(&mut g, Refused::TooManyDenied);
            } else {
                g.window_until = taken.window_until;
            }
        }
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
    serve(&mut || l.accept(), local, policy, &gate, &stop, &tx);
}

/// The accept loop over any `accept` (a non-blocking one: `WouldBlock` means
/// "nothing now"), so a failing accept can be tested.
fn serve(
    accept: &mut dyn FnMut() -> io::Result<(TcpStream, SocketAddr)>,
    local: SocketAddr,
    policy: PeerPolicy,
    gate: &Gate,
    stop: &AtomicBool,
    tx: &Sender<Accepted>,
) {
    let mut pause = POLL;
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
                std::thread::sleep(pause);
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
                log::debug!("relay listener: connection refused ({why:?})");
                sock::abort(&stream);
                continue;
            }
        };
        match peer::check(policy, local, peer_addr) {
            Verdict::Allowed(checked) => {
                if let Checked::Unchecked(why) = &checked {
                    log::debug!("relay listener: peer unchecked ({why})");
                }
                let _ = stream.set_nodelay(true);
                if tx
                    .send(Accepted {
                        stream,
                        peer: peer_addr,
                        checked,
                    })
                    .is_err()
                {
                    return;
                }
            }
            Verdict::Denied(why) => {
                log::debug!("relay listener: peer refused ({why})");
                gate.give_back(why, taken);
                sock::abort(&stream);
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
    fn the_denials_in_one_window_are_capped_and_a_new_window_starts_again() {
        let now = Instant::now();
        let g = Gate::new();
        g.open_window(now);
        for i in 0..DENIED_PER_WINDOW {
            let t = g
                .take(addr("127.0.0.1:1"), now)
                .unwrap_or_else(|e| panic!("denial {i} was refused ({e:?}) before the cap"));
            g.give_back(format!("no {i}"), t);
        }
        assert_eq!(g.refused().last(), Some(&Refused::TooManyDenied));
        assert_eq!(
            g.take(addr("127.0.0.1:2"), now).map(|_| ()),
            Err(Refused::NoWindow),
            "the window is closed after the cap"
        );
        g.open_window(now);
        assert!(g.take(addr("127.0.0.1:3"), now).is_ok());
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
                    PeerPolicy::Any,
                    &gate,
                    &stop,
                    &tx,
                )
            })
        };
        std::thread::sleep(Duration::from_millis(600));
        stop.store(true, Ordering::SeqCst);
        t.join().unwrap();
        let n = calls.load(Ordering::SeqCst);
        // (50, 100, 200, 400 ms ... : a handful of tries, not a spin)
        assert!((2..=8).contains(&n), "{n} accept calls in 600 ms");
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
        assert!(t.elapsed() < Duration::from_millis(300));
    }
}
