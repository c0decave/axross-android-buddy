//! The localhost listener the adb server connects to (design: "The
//! localhost listener"), and the registration with the adb server.
//!
//! - Binds **127.0.0.1**, an ephemeral port, never 5555-5585 (the adb
//!   server probes that range for emulators) - never `::` or 0.0.0.0.
//! - Accepts only while a **window** is open (opened for the 10 s after this
//!   program asked the server to connect, used up by the first connection),
//!   or while the relay is **up** and no connection is live (the server's
//!   own reconnects). One live connection at a time; every other connect is
//!   reset at once.
//! - Checks who connected ([`super::peer`]): the owner of the socket, where
//!   the OS says.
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
        self.lock().window_until = Some(now + WINDOW);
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

    /// What was refused so far (the last 32), for the log and the tests.
    pub fn refused(&self) -> Vec<Refused> {
        self.lock().refused.clone()
    }

    /// May a connection from `peer` be taken at `now`? Takes the slot when
    /// it says yes (the window is used up).
    fn take(&self, peer: SocketAddr, now: Instant) -> Result<(), Refused> {
        let mut g = self.lock();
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
        r
    }

    /// An accepted connection failed the owner check: the slot is free again.
    fn give_back(&self, why: String) {
        let mut g = self.lock();
        g.live = false;
        if g.refused.len() >= 32 {
            g.refused.remove(0);
        }
        g.refused.push(Refused::Peer(why));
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
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // (wakes the blocked accept)
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(500));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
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
    for conn in l.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = conn else { continue };
        let Ok(peer_addr) = stream.peer_addr() else {
            continue;
        };
        if let Err(why) = gate.take(peer_addr, Instant::now()) {
            log::debug!("relay listener: connection refused ({why:?})");
            sock::reset_on_close(&stream);
            continue;
        }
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
                gate.give_back(why);
                sock::reset_on_close(&stream);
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
                g.take(addr(p), Instant::now()),
                Err(Refused::NotLocal),
                "{p}"
            );
        }
        assert!(!g.is_live(), "a refusal takes no slot");
        assert_eq!(g.take(addr("127.0.0.1:4000"), Instant::now()), Ok(()));
    }

    #[test]
    fn the_window_is_used_up_by_one_connection_and_runs_out() {
        let now = Instant::now();
        let g = Gate::new();
        assert_eq!(g.take(addr("127.0.0.1:1"), now), Err(Refused::NoWindow));
        g.open_window(now);
        assert_eq!(
            g.take(addr("127.0.0.1:2"), now + Duration::from_secs(9)),
            Ok(())
        );
        assert_eq!(
            g.take(addr("127.0.0.1:3"), now + Duration::from_secs(9)),
            Err(Refused::Busy)
        );
        g.connection_ended();
        // (used up: not open for a second connection)
        assert_eq!(
            g.take(addr("127.0.0.1:4"), now + Duration::from_secs(9)),
            Err(Refused::NoWindow)
        );
        g.open_window(now);
        assert_eq!(
            g.take(addr("127.0.0.1:5"), now + Duration::from_secs(11)),
            Err(Refused::NoWindow)
        );
    }

    #[test]
    fn while_up_the_servers_own_reconnect_is_taken_once_nothing_is_live() {
        let now = Instant::now();
        let g = Gate::new();
        g.set_up(true);
        assert_eq!(g.take(addr("127.0.0.1:1"), now), Ok(()));
        assert_eq!(g.take(addr("127.0.0.1:2"), now), Err(Refused::Busy));
        g.connection_ended();
        assert_eq!(g.take(addr("127.0.0.1:3"), now), Ok(()));
        g.connection_ended();
        g.set_up(false);
        assert_eq!(g.take(addr("127.0.0.1:4"), now), Err(Refused::NoWindow));
    }
}
