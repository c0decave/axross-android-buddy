//! A fake adb server with fake phones, for the tests.
//!
//! It speaks the server's host protocol byte for byte (smart sockets,
//! `host:devices-l`, `host:track-devices-l`, `host:transport-id:`, features)
//! and the device services the buddy uses (`shell,v2`, `shell:`, `exec:`,
//! `sync:`, `reboot:`), each connection on a thread of its own - so streams
//! have independent timing, as on a real server. A small argv interpreter
//! stands in for the phone's shell (it parses the quoting the buddy sends;
//! it is not a real sh).
//!
//! Hostile modes ([`Mode`]) make it never answer, trickle, answer garbage or
//! flood - what the freeze tests need. The phone model has what bit axross's
//! fakes: two phones with one serial, replugs (a new transport id), state
//! changes.

pub mod adbd;
pub mod adbhost;
pub mod adbwire;
pub mod apk;
pub mod audio;
pub mod chaos;
pub mod clipboard;
pub mod companion;
mod findexpr;
pub mod h264;
pub mod health;
pub mod keyguard;
pub mod mirror;
pub mod modem;
mod phone;
pub mod pty;
pub mod relay;
pub mod relaypath;
pub mod scratch;
pub mod screen;
pub mod secure;
mod shell;
mod sync;
pub mod telephony;
pub mod tools;
mod wifi;

pub use wifi::MdnsMode;

pub use companion::{Consent, FakeCompanion, FakeField};
pub use keyguard::{FakeKeyguard, FakeLock};
pub use modem::{FakeModem, Reply};
pub use phone::{FakeCall, FakeLog, FakePackage, FakeSideload, Hook, Node, Phone};
pub use relay::FakeRelay;
pub use screen::BenchScreen;
pub use secure::FakeIdentity;
pub use tools::{FakeBugreport, FakeTools};

pub mod zipw;

/// The 1x1 PNG the fake's screencap gives.
pub fn phone_png() -> &'static [u8] {
    phone::PNG_1X1
}

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How the server behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// Accepts connections, reads, never answers.
    Mute,
    /// Answers one byte at a time, this many ms apart.
    Trickle(u64),
    /// Answers bytes that are not the protocol.
    Garbage,
    /// Closes every connection at once.
    Refuse,
}

/// One phone as the server lists it.
#[derive(Clone)]
pub struct Slot {
    pub serial: String,
    pub transport_id: u64,
    pub state: String,
    pub phone: Arc<Mutex<Phone>>,
}

struct State {
    slots: Vec<Slot>,
    next_transport: u64,
    mode: Mode,
    /// Bumped on every change of the list (track-devices waits on it).
    generation: u64,
    /// Requests seen (service names, for the tests' checks).
    log: Vec<String>,
    /// [`FakeServer::extra_input`].
    extra_input: Vec<u64>,
    /// What `host:version` answers (adb 1.0.41: 0x29).
    version: u32,
    /// Phones on the network (wireless debugging, `adb tcpip`).
    net: Vec<wifi::NetPhone>,
    mdns: MdnsMode,
    /// `host:pair` never answers (a phone that took the connection and
    /// then went quiet).
    pair_hang: bool,
    /// After a pairing the server connects to the phone by itself through
    /// its mDNS (as adb does).
    auto_connect: bool,
}

/// An open connection: its number, the transport it switched to, its
/// socket (shared with its thread).
type LiveConn = (u64, Option<u64>, Arc<TcpStream>);

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    stop: AtomicBool,
    addr: SocketAddr,
    /// Every phone's services go over the sealed relay.
    relay_all: AtomicBool,
    /// The relay paths, by phone.
    routes: Mutex<std::collections::HashMap<usize, Arc<Route>>>,
    /// Answers of `tcpip:`/`usb:` still on their way through a relay:
    /// adbd's restart waits for them ([`Shared::restart_answers_out`]).
    restart_answers: AtomicUsize,
    /// Phones a `host:connect` reaches over a relay's listener.
    expected: Mutex<std::collections::HashMap<String, Arc<Mutex<Phone>>>>,
    /// Open connections: (connection, the transport it was switched to,
    /// a handle to close it) - an unplug or a restart closes them, as the
    /// real server does.
    live: Mutex<Vec<LiveConn>>,
    next_conn: std::sync::atomic::AtomicU64,
    /// Each accepted connection's socket buffers at the minimum (see
    /// [`small_buffers`]).
    small: AtomicBool,
    lat_us: AtomicU64,
    bps: AtomicU64,
    /// Every connection to one phone shares one wire (the real adb server
    /// carries all of a phone's streams on one TCP connection to adbd):
    /// [`FakeServer::with_shared_link`].
    shared_link: AtomicBool,
    wires: Mutex<std::collections::HashMap<u64, Wire>>,
    /// The connections lately: what each asked for and how long it took
    /// (a hang's diagnosis: [`FakeServer::diagnose`]).
    conns: Mutex<std::collections::VecDeque<ConnRecord>>,
}

/// A connection's work, run on a pooled thread.
type Job = Box<dyn FnOnce() + Send>;

/// The connections' threads, on Windows kept and reused: a thread is
/// started only when none waits (on the Windows runners a new thread takes
/// 0.6-1.6 s to start - a bare spawn and join measured in CI run
/// 48282743125, and every connection paid it). One pool for every fake
/// server of the process: a test's server finds the threads the tests
/// before it started. Each job sent has a waiting thread claimed for it
/// first, so a long connection (a stream, track-devices) never holds up
/// another. A thread idle for [`Pool::IDLE`] ends. (The leak tests count
/// threads on Linux only, where a connection has a thread of its own.)
struct Pool {
    tx: crossbeam_channel::Sender<Job>,
    rx: crossbeam_channel::Receiver<Job>,
    idle: Arc<std::sync::atomic::AtomicUsize>,
}

impl Pool {
    /// How long a thread waits for a connection before it ends: long - a
    /// start costs seconds on the Windows runners.
    const IDLE: Duration = Duration::from_secs(120);

    /// The process's pool (Windows).
    fn shared() -> &'static Pool {
        static POOL: std::sync::OnceLock<Pool> = std::sync::OnceLock::new();
        POOL.get_or_init(Pool::new)
    }

    fn new() -> Pool {
        let (tx, rx) = crossbeam_channel::unbounded();
        Pool {
            tx,
            rx,
            idle: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    fn run(&self, job: Job) {
        // (only on Windows, where a thread is slow to start: elsewhere a
        // thread a connection, gone with it - the leak tests count the
        // threads of a test binary, and a pool's idle ones would be another
        // test's left over)
        if !cfg!(windows) {
            let _ = thread::Builder::new()
                .name("fake-adb-conn".into())
                .spawn(job);
            return;
        }
        // a waiting thread claimed, or a new one for this job
        let claimed = self
            .idle
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if claimed {
            let _ = self.tx.send(job);
            return;
        }
        let (rx, idle) = (self.rx.clone(), self.idle.clone());
        let _ = thread::Builder::new()
            .name("fake-adb-conn".into())
            .spawn(move || {
                job();
                loop {
                    idle.fetch_add(1, Ordering::SeqCst);
                    loop {
                        match rx.recv_timeout(Pool::IDLE) {
                            Ok(next) => {
                                next();
                                break;
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                                // (idle too long: gone - unless a job was
                                // claimed for it meanwhile, which then comes)
                                let left = idle
                                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                                        n.checked_sub(1)
                                    })
                                    .is_ok();
                                if left {
                                    return;
                                }
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }
            });
    }
}

/// One connection, as [`FakeServer::diagnose`] tells it.
#[derive(Clone, Debug)]
struct ConnRecord {
    cid: u64,
    accepted: Instant,
    /// The host request, then the device service (where there is one).
    what: String,
    /// When the accept loop asked for its thread.
    spawning: Option<Instant>,
    /// When the serving thread started.
    started: Option<Instant>,
    ended: Option<Instant>,
}

impl Shared {
    fn conn_note(&self, cid: u64, f: impl FnOnce(&mut ConnRecord)) {
        if let Ok(mut c) = self.conns.lock()
            && let Some(r) = c.iter_mut().rev().find(|r| r.cid == cid)
        {
            f(r);
        }
    }
}

/// The smallest socket buffers the system takes (`SO_SNDBUF`,
/// `SO_RCVBUF`) on `s` - Linux and macOS give loopback sockets large,
/// growing buffers, Windows small ones: a side that writes a large answer
/// or stream before reading what the other one sends blocks only there.
/// With these, it blocks on every system (review 0.2.2, Windows CI runs
/// 47840592558 to 47871269807). Unix only (no-op elsewhere).
pub fn small_buffers(s: &TcpStream) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        for opt in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
            socket_buffer(s.as_raw_fd(), opt, 1);
        }
    }
    #[cfg(not(unix))]
    let _ = s;
}

#[cfg(unix)]
fn socket_buffer(fd: std::os::fd::RawFd, opt: libc::c_int, bytes: libc::c_int) {
    // SAFETY: a valid socket descriptor and an int of its size
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            opt,
            &bytes as *const libc::c_int as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

/// `s` sends with a buffer of about `bytes` (the send side only: a receive
/// buffer shrunk on an established connection can stall it). Unix only.
pub(crate) fn send_buffer(s: &TcpStream, bytes: i32) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        socket_buffer(s.as_raw_fd(), libc::SO_SNDBUF, bytes);
    }
    #[cfg(not(unix))]
    let _ = (s, bytes);
}

/// A connection to `addr` (IPv4) whose buffers are about `bytes`, set before
/// the handshake. Elsewhere than on Unix, a plain connect.
pub(crate) fn connect_with_buffers(addr: SocketAddr, bytes: i32) -> io::Result<TcpStream> {
    #[cfg(unix)]
    if let SocketAddr::V4(a) = addr {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        // SAFETY: a new descriptor, owned at once
        let fd = unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            OwnedFd::from_raw_fd(fd)
        };
        for opt in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
            socket_buffer(fd.as_raw_fd(), opt, bytes);
        }
        // SAFETY: all-zero is a valid sockaddr_in
        let mut sa: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        sa.sin_family = libc::AF_INET as libc::sa_family_t;
        sa.sin_port = a.port().to_be();
        sa.sin_addr.s_addr = u32::from_ne_bytes(a.ip().octets());
        // SAFETY: the descriptor, and an address of the size given
        let r = unsafe {
            libc::connect(
                fd.as_raw_fd(),
                (&sa as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            )
        };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        return Ok(TcpStream::from(fd));
    }
    let _ = bytes;
    TcpStream::connect(addr)
}

/// Whether `BUDDY_FAKE_SMALL_SOCKBUF` asks every fake server for small
/// buffers (a whole test run so).
fn small_from_env() -> bool {
    std::env::var_os("BUDDY_FAKE_SMALL_SOCKBUF").is_some_and(|v| v != "0" && !v.is_empty())
}

fn env_u64(k: &str) -> u64 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// A running fake server. Dropping it stops it.
pub struct FakeServer {
    pub addr: SocketAddr,
    shared: Arc<Shared>,
}

impl FakeServer {
    pub fn start() -> FakeServer {
        Self::start_on("127.0.0.1:0")
    }

    /// As [`FakeServer::start`], on a given loopback address (the fake adb
    /// program's `start-server`: the port a program asked for).
    pub fn start_on(addr: &str) -> FakeServer {
        // (a whole test run so: every phone's services go through the relay)
        let all =
            std::env::var_os("BUDDY_FAKE_OVER_RELAY").is_some_and(|v| v != "0" && !v.is_empty());
        Self::start_with(addr, all)
    }

    /// A server whose phones are never reached over the relay, whatever the
    /// environment says (the relay's own carrier).
    pub fn start_direct() -> FakeServer {
        Self::start_with("127.0.0.1:0", false)
    }

    /// A server every phone of which is reached over the sealed relay (or
    /// not): see [`crate::relaypath`].
    pub fn over_relay(self, on: bool) -> FakeServer {
        self.shared.relay_all.store(on, Ordering::SeqCst);
        self
    }

    /// The next `host:connect:<serial>` (the relay's listener) connects to
    /// it as an adb server does, and lists `phone` under that serial, served
    /// over that one connection.
    pub fn expect_connect(&self, serial: &str, phone: Arc<Mutex<Phone>>) {
        self.shared
            .expected
            .lock()
            .unwrap()
            .insert(serial.to_owned(), phone);
    }

    /// The adb connection this server made to the relay listener `serial`
    /// (the harness opens its services on it).
    pub(crate) fn relay_connection(&self, serial: &str) -> Option<Arc<adbhost::AdbHost>> {
        let key = self
            .shared
            .state
            .lock()
            .unwrap()
            .slots
            .iter()
            .find(|s| s.serial == serial)
            .map(|s| phone_key(&s.phone))?;
        match self.shared.routes.lock().unwrap().get(&key).map(|r| &**r) {
            Some(Route::Adb(h)) => Some(h.clone()),
            _ => None,
        }
    }

    /// Streams open on the relay path of transport `id` (tests).
    pub fn relayed_streams(&self, id: u64) -> usize {
        let key = phone_key(&self.phone(id));
        let r = self.shared.routes.lock().unwrap().get(&key).cloned();
        r.map_or(0, |r| r.live())
    }

    fn start_with(addr: &str, relay_all: bool) -> FakeServer {
        let listener = TcpListener::bind(addr).expect("bind");
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                slots: Vec::new(),
                next_transport: 1,
                mode: Mode::Normal,
                generation: 0,
                log: Vec::new(),
                extra_input: Vec::new(),
                version: 0x29,
                net: Vec::new(),
                mdns: MdnsMode::On,
                pair_hang: false,
                auto_connect: true,
            }),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
            addr,
            relay_all: AtomicBool::new(relay_all),
            routes: Mutex::new(std::collections::HashMap::new()),
            restart_answers: AtomicUsize::new(0),
            expected: Mutex::new(std::collections::HashMap::new()),
            live: Mutex::new(Vec::new()),
            next_conn: std::sync::atomic::AtomicU64::new(1),
            small: AtomicBool::new(small_from_env()),
            lat_us: AtomicU64::new(env_u64("BUDDY_FAKE_LATENCY_US")),
            bps: AtomicU64::new(env_u64("BUDDY_FAKE_BPS")),
            shared_link: AtomicBool::new(false),
            wires: Mutex::new(std::collections::HashMap::new()),
            conns: Mutex::new(std::collections::VecDeque::new()),
        });
        let s = shared.clone();
        thread::Builder::new()
            .name("fake-adb-accept".into())
            .spawn(move || {
                let pool = Pool::shared();
                for conn in listener.incoming() {
                    if s.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(conn) = conn else { continue };
                    if s.small.load(Ordering::SeqCst) {
                        small_buffers(&conn);
                    }
                    let s = s.clone();
                    let cid = s.next_conn.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut c) = s.conns.lock() {
                        if c.len() >= 256 {
                            c.pop_front();
                        }
                        c.push_back(ConnRecord {
                            cid,
                            accepted: Instant::now(),
                            what: String::new(),
                            spawning: None,
                            started: None,
                            ended: None,
                        });
                    }
                    // (the socket shared, not duplicated: `try_clone` is
                    // WSADuplicateSocket on Windows - slow, and done here it
                    // held up every connection behind it)
                    let conn = Arc::new(conn);
                    s.live.lock().unwrap().push((cid, None, conn.clone()));
                    s.conn_note(cid, |r| r.spawning = Some(Instant::now()));
                    // (the connection leaves the open list however its
                    // serving ends - a panic too, or a job never run: its
                    // client is not left waiting for its own timeout -
                    // review 0.2.2 final, N-9)
                    struct Live(Arc<Shared>, u64);
                    impl Drop for Live {
                        fn drop(&mut self) {
                            let cid = self.1;
                            self.0.conn_note(cid, |r| r.ended = Some(Instant::now()));
                            if let Ok(mut l) = self.0.live.lock() {
                                l.retain(|(c, _, _)| *c != cid);
                            }
                        }
                    }
                    let live = Live(s.clone(), cid);
                    let job: Job = Box::new(move || {
                        let live = live;
                        s.conn_note(cid, |r| r.started = Some(Instant::now()));
                        let _ = serve(conn, &s, cid);
                        drop(live);
                    });
                    pool.run(job);
                }
            })
            .unwrap();
        FakeServer { addr, shared }
    }

    /// A hang's diagnosis, in words: the connections not ended (what each
    /// asked, how long since its accept, how long the accept loop took to
    /// start serving it), the slowest of the last ones, and how the locks
    /// look over `sample` - the share of 1 ms samples the phone's and the
    /// server's state lock were held, and the longest streak held.
    pub fn diagnose(&self, transport_id: u64, sample: Duration) -> String {
        let now = Instant::now();
        let recs: Vec<ConnRecord> = self
            .shared
            .conns
            .lock()
            .map(|c| c.iter().cloned().collect())
            .unwrap_or_default();
        let ms = |d: Duration| d.as_millis();
        // (accept -> asked for its thread -> the thread running)
        let waits = |r: &ConnRecord| {
            let at = |t: Option<Instant>, from: Instant| {
                t.map(|t| format!("{}ms", (t - from).as_millis()))
                    .unwrap_or_else(|| "not yet".into())
            };
            format!(
                "accept loop {}, thread start {}",
                at(r.spawning, r.accepted),
                r.spawning
                    .map(|sp| at(r.started, sp))
                    .unwrap_or_else(|| "-".into())
            )
        };
        let open: Vec<String> = recs
            .iter()
            .filter(|r| r.ended.is_none())
            .map(|r| {
                format!(
                    "#{} {:?} open {}ms ({})",
                    r.cid,
                    r.what,
                    ms(now - r.accepted),
                    waits(r)
                )
            })
            .collect();
        let mut done: Vec<&ConnRecord> = recs.iter().filter(|r| r.ended.is_some()).collect();
        done.sort_by_key(|r| std::cmp::Reverse(r.ended.unwrap() - r.accepted));
        let slow: Vec<String> = done
            .iter()
            .take(4)
            .map(|r| {
                format!(
                    "#{} {:?} {}ms ({})",
                    r.cid,
                    r.what,
                    ms(r.ended.unwrap() - r.accepted),
                    waits(r)
                )
            })
            .collect();
        let phone = {
            let st = self.shared.state.lock().unwrap();
            st.slots
                .iter()
                .find(|s| s.transport_id == transport_id)
                .map(|s| s.phone.clone())
        };
        let (mut held_p, mut held_s, mut n) = (0u32, 0u32, 0u32);
        let (mut streak_p, mut streak_s, mut max_p, mut max_s) = (0u32, 0u32, 0u32, 0u32);
        let until = Instant::now() + sample;
        while Instant::now() < until {
            n += 1;
            let p_busy = phone
                .as_ref()
                .is_some_and(|p| matches!(p.try_lock(), Err(std::sync::TryLockError::WouldBlock)));
            let s_busy = matches!(
                self.shared.state.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            );
            if p_busy {
                held_p += 1;
                streak_p += 1;
                max_p = max_p.max(streak_p);
            } else {
                streak_p = 0;
            }
            if s_busy {
                held_s += 1;
                streak_s += 1;
                max_s = max_s.max(streak_s);
            } else {
                streak_s = 0;
            }
            thread::sleep(Duration::from_millis(1));
        }
        format!(
            "open: [{}]; slowest of the last {}: [{}]; over {n} samples the phone lock was held {held_p} (longest {max_p} in a row), the state lock {held_s} (longest {max_s})",
            open.join("; "),
            recs.len(),
            slow.join("; ")
        )
    }

    /// Where a slow test's time went, in one line (a CI notice): over the
    /// connections since the server started (the last 256) - how many,
    /// the accept loop's and the thread start's waits (sum and worst),
    /// the time serving, and the time with none open (the client's own
    /// time between commands, its connects included); then the machine
    /// now - a bare thread start and join, a loopback connect to this
    /// server, a fixed CPU loop.
    pub fn timing(&self) -> String {
        let recs: Vec<ConnRecord> = self
            .shared
            .conns
            .lock()
            .map(|c| c.iter().cloned().collect())
            .unwrap_or_default();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let (mut loop_sum, mut loop_max, mut start_sum, mut start_max) = (0.0, 0.0f64, 0.0, 0.0f64);
        let mut serve_sum = 0.0;
        for r in &recs {
            if let Some(sp) = r.spawning {
                let w = ms(sp - r.accepted);
                loop_sum += w;
                loop_max = loop_max.max(w);
                if let Some(st) = r.started {
                    let w = ms(st - sp);
                    start_sum += w;
                    start_max = start_max.max(w);
                    if let Some(e) = r.ended {
                        serve_sum += ms(e - st);
                    }
                }
            }
        }
        // (the time no connection was open, from the first accept to the
        // last end: the client's)
        let mut spans: Vec<(Instant, Instant)> = recs
            .iter()
            .filter_map(|r| r.ended.map(|e| (r.accepted, e)))
            .collect();
        spans.sort_by_key(|s| s.0);
        let (mut idle, mut reach) = (0.0, None::<Instant>);
        for (a, e) in &spans {
            if let Some(r) = reach
                && *a > r
            {
                idle += ms(*a - r);
            }
            reach = Some(reach.map_or(*e, |r: Instant| r.max(*e)));
        }
        let wall = match (spans.first(), reach) {
            (Some(f), Some(r)) => ms(r - f.0),
            _ => 0.0,
        };
        let t = Instant::now();
        let _ = thread::Builder::new().spawn(|| ()).map(|h| h.join());
        let spawn = ms(t.elapsed());
        let t = Instant::now();
        let connect = TcpStream::connect_timeout(&self.addr, Duration::from_secs(10)).map(drop);
        let connect = format!(
            "{:.1}ms{}",
            ms(t.elapsed()),
            if connect.is_ok() { "" } else { " (failed)" }
        );
        let t = Instant::now();
        let mut x = 0u64;
        for i in 0..20_000_000u64 {
            x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(i));
        }
        let cpu = ms(t.elapsed());
        format!(
            "{n} conns over {wall:.0}ms: accept loop {loop_sum:.0}ms (worst {loop_max:.0}), thread start {start_sum:.0}ms (worst {start_max:.0}), serving {serve_sum:.0}ms, none open {idle:.0}ms; now: thread spawn+join {spawn:.1}ms, connect {connect}, cpu loop {cpu:.0}ms",
            n = recs.len()
        )
    }

    /// The connections open now (a test's diagnosis of a hang).
    pub fn connections(&self) -> usize {
        self.shared.live.lock().map(|l| l.len()).unwrap_or(0)
    }

    /// Every connection accepted from now on with the smallest socket
    /// buffers ([`small_buffers`]).
    pub fn with_small_buffers(self) -> FakeServer {
        self.shared.small.store(true, Ordering::SeqCst);
        self
    }

    /// Every connection accepted from now on behaves like a USB link: this
    /// round-trip `latency` and at most `bytes_per_s` (0 = no cap).
    pub fn with_link(self, latency: Duration, bytes_per_s: u64) -> FakeServer {
        self.shared
            .lat_us
            .store(latency.as_micros() as u64, Ordering::SeqCst);
        self.shared.bps.store(bytes_per_s, Ordering::SeqCst);
        self
    }

    /// The link's bytes per second are shared by every connection to one
    /// phone (its transport), as on a real link where a push, a backup and
    /// the companion's ping all queue on one wire: a big transfer delays
    /// everything else of that phone, and nothing of another phone. Needs
    /// [`FakeServer::with_link`] with a byte rate.
    pub fn with_shared_link(self) -> FakeServer {
        self.shared.shared_link.store(true, Ordering::SeqCst);
        self
    }

    /// Adds a phone (state "device"); returns its transport id.
    pub fn add_phone(&self, serial: &str, phone: Phone) -> u64 {
        self.add(serial, "device", Arc::new(Mutex::new(phone)))
    }

    pub fn add(&self, serial: &str, state: &str, phone: Arc<Mutex<Phone>>) -> u64 {
        self.shared.add(serial, state, phone)
    }

    pub fn remove(&self, transport_id: u64) {
        self.shared.remove(transport_id)
    }

    /// Unplugs and plugs a phone back in: same serial, a new transport id.
    pub fn replug(&self, transport_id: u64) -> u64 {
        let slot = {
            let st = self.shared.state.lock().unwrap();
            st.slots
                .iter()
                .find(|s| s.transport_id == transport_id)
                .cloned()
        };
        let slot = slot.expect("no such transport");
        self.remove(transport_id);
        self.add(&slot.serial, &slot.state, slot.phone)
    }

    /// Pulls the cable: the phone leaves the list and every stream to it
    /// closes at once (as the real server does when a transport goes).
    pub fn unplug(&self, transport_id: u64) {
        self.shared.unplug(transport_id)
    }

    /// Closes the open streams to one transport (Some) or every
    /// connection, the device list's included (None).
    pub fn close_streams(&self, transport_id: Option<u64>) {
        self.shared.close_streams(transport_id)
    }

    /// Open streams to a transport now.
    pub fn open_streams(&self, transport_id: u64) -> usize {
        self.shared
            .live
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, t, _)| *t == Some(transport_id))
            .count()
    }

    /// As an adb server restart: every connection closed, the transports
    /// numbered anew from 1 (in list order). Returns the new ids.
    pub fn restart(&self) -> Vec<u64> {
        self.close_streams(None);
        let mut st = self.shared.state.lock().unwrap();
        let mut ids = Vec::new();
        for (i, s) in st.slots.iter_mut().enumerate() {
            s.transport_id = i as u64 + 1;
            ids.push(s.transport_id);
        }
        st.next_transport = st.slots.len() as u64 + 1;
        st.generation += 1;
        self.shared.changed.notify_all();
        ids
    }

    /// The device services opened so far (as requested, in order).
    pub fn services(&self) -> Vec<String> {
        self.shared.state.lock().unwrap().log.clone()
    }

    /// As after an adb server restart that numbered the transports anew:
    /// the two transports swap their ids (each id now leads to the other
    /// phone).
    pub fn swap_ids(&self, a: u64, b: u64) {
        let mut st = self.shared.state.lock().unwrap();
        for s in st.slots.iter_mut() {
            if s.transport_id == a {
                s.transport_id = b;
            } else if s.transport_id == b {
                s.transport_id = a;
            }
        }
        st.generation += 1;
        self.shared.changed.notify_all();
    }

    /// What `host:version` answers from now on (as another adb's server).
    pub fn set_version(&self, version: u32) {
        self.shared.state.lock().unwrap().version = version;
    }

    pub fn set_state(&self, transport_id: u64, state: &str) {
        let mut st = self.shared.state.lock().unwrap();
        for s in st.slots.iter_mut() {
            if s.transport_id == transport_id {
                s.state = state.to_owned();
            }
        }
        st.generation += 1;
        self.shared.changed.notify_all();
    }

    pub fn phone(&self, transport_id: u64) -> Arc<Mutex<Phone>> {
        let st = self.shared.state.lock().unwrap();
        st.slots
            .iter()
            .find(|s| s.transport_id == transport_id)
            .map(|s| s.phone.clone())
            .expect("no such transport")
    }

    pub fn set_mode(&self, mode: Mode) {
        self.shared.state.lock().unwrap().mode = mode;
    }

    /// For each `exec:` command that read its input and has ended: the
    /// bytes the client sent beyond what the command asked for.
    pub fn extra_input(&self) -> Vec<u64> {
        self.shared.state.lock().unwrap().extra_input.clone()
    }

    /// The requests seen so far (host requests and services).
    pub fn requests(&self) -> Vec<String> {
        self.shared.state.lock().unwrap().log.clone()
    }
}

impl Shared {
    /// The relay path of a transport, made at its first service (every phone
    /// in a run over the relay, recovery and sideload apart).
    fn route(&self, slot: &Slot) -> Option<Arc<Route>> {
        let mut g = self.routes.lock().unwrap();
        let key = phone_key(&slot.phone);
        if let Some(r) = g.get(&key) {
            return Some(r.clone());
        }
        if !self.relay_all.load(Ordering::SeqCst) || slot.state != "device" {
            return None;
        }
        let link = (
            Duration::from_micros(self.lat_us.load(Ordering::Relaxed)),
            self.bps.load(Ordering::Relaxed),
        );
        let serial = slot
            .phone
            .lock()
            .unwrap()
            .props
            .get("ro.serialno")
            .cloned()
            .unwrap_or_default();
        let r = Arc::new(Route::Whole(Box::new(relaypath::RoutedPhone::new(
            self.addr, key, serial, link,
        ))));
        g.insert(key, r.clone());
        Some(r)
    }

    fn add(&self, serial: &str, state: &str, phone: Arc<Mutex<Phone>>) -> u64 {
        let mut st = self.state.lock().unwrap();
        let id = st.next_transport;
        st.next_transport += 1;
        st.slots.push(Slot {
            serial: serial.to_owned(),
            transport_id: id,
            state: state.to_owned(),
            phone,
        });
        st.generation += 1;
        self.changed.notify_all();
        id
    }

    fn remove(&self, transport_id: u64) {
        let mut st = self.state.lock().unwrap();
        // (a relay path stays: it goes over the network, not over the
        // transport that left - `tcpip:` answers over it while its USB
        // transport goes)
        st.slots.retain(|s| s.transport_id != transport_id);
        st.generation += 1;
        self.changed.notify_all();
    }

    /// Returns once no answer to a restart is on its way through a relay.
    /// The service writes it and ends before the restart; over a relay it
    /// still has a way to go, and closing the client's connection then loses
    /// it (bounded: a client that never reads does not hold the restart).
    pub(crate) fn restart_answers_out(&self) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.restart_answers.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn unplug(&self, transport_id: u64) {
        self.remove(transport_id);
        self.close_streams(Some(transport_id));
    }

    fn close_streams(&self, transport_id: Option<u64>) {
        for (_, t, h) in self.live.lock().unwrap().iter() {
            if transport_id.is_none() || *t == transport_id {
                let _ = h.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.changed.notify_all();
        let routes = std::mem::take(&mut *self.shared.routes.lock().unwrap());
        drop(routes);
        // (wakes the accept loop)
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }
}

/// What the client's side looks like to the handlers: hostile modes applied
/// on writes.
/// A connection's socket, shared with the server's list of open ones (an
/// unplug shuts it down).
pub(crate) struct Sock {
    s: Arc<TcpStream>,
    link: LinkModel,
}

/// A read that took this long had to wait for its bytes.
const BLOCKED: Duration = Duration::from_millis(1);

/// A USB-like link on a connection (off by default): one `latency` per
/// round trip (a burst of pipelined requests pays it once: the answer
/// waits only when the server's read had to block for the client) and a
/// `bps` cap on the bytes both ways. Set with [`FakeServer::with_link`]
/// or `BUDDY_FAKE_LATENCY_US` / `BUDDY_FAKE_BPS`.
/// A phone's wire when its connections share it: the earliest time it is
/// free again.
type Wire = Arc<Mutex<Option<Instant>>>;

#[derive(Clone, Default)]
struct LinkModel {
    latency: Duration,
    bps: u64,
    /// The phone's shared wire (set when the connection switches to it).
    shared: Option<Wire>,
    /// When a read last returned after it blocked (an answer is due
    /// `latency` later).
    arrived: Option<Instant>,
    /// The earliest time the wire is free again.
    free: Option<Instant>,
    /// A clone that only reads (a companion's or a stream's request
    /// reader): each request pays the round trip here, since the answer's
    /// writer is another clone that never saw it arrive.
    read_delay: Duration,
}

impl LinkModel {
    fn on(&self) -> bool {
        !self.latency.is_zero() || self.bps > 0
    }
    fn wire(&mut self, n: usize) {
        if self.bps == 0 || n == 0 {
            return;
        }
        let now = Instant::now();
        let cost = Duration::from_nanos(n as u64 * 1_000_000_000 / self.bps);
        let end = match &self.shared {
            Some(w) => {
                let mut free = w.lock().unwrap_or_else(|e| e.into_inner());
                let start = free.filter(|f| *f > now).unwrap_or(now);
                *free = Some(start + cost);
                start + cost
            }
            None => {
                let start = self.free.filter(|f| *f > now).unwrap_or(now);
                self.free = Some(start + cost);
                start + cost
            }
        };
        // (sleeps only once the backlog is over a millisecond: finer
        // sleeps are not reliable)
        if end > now + Duration::from_millis(1) {
            thread::sleep(end - now);
        }
    }
}

impl Sock {
    /// A second handle on the connection for a reader thread or a writer
    /// thread, on the same link: the same latency and byte rate, and the
    /// phone's shared wire where there is one. (A plain `try_clone` would
    /// hand out the raw socket and leave the link model behind.)
    pub(crate) fn linked_clone(&self, reader: bool) -> io::Result<Sock> {
        let s = Arc::new((*self.s).try_clone()?);
        let link = LinkModel {
            latency: self.link.latency,
            bps: self.link.bps,
            shared: self.link.shared.clone(),
            arrived: None,
            free: None,
            read_delay: if reader {
                self.link.latency
            } else {
                Duration::ZERO
            },
        };
        Ok(Sock { s, link })
    }

    /// This handle's reads do not queue on the phone's shared wire.
    pub(crate) fn own_uplink(mut self) -> Sock {
        self.link.shared = None;
        self
    }

    fn new(s: Arc<TcpStream>, shared: &Shared) -> Sock {
        let link = LinkModel {
            latency: Duration::from_micros(shared.lat_us.load(Ordering::Relaxed)),
            bps: shared.bps.load(Ordering::Relaxed),
            ..LinkModel::default()
        };
        Sock { s, link }
    }
}

impl From<TcpStream> for Sock {
    fn from(s: TcpStream) -> Sock {
        Sock {
            s: Arc::new(s),
            link: LinkModel::default(),
        }
    }
}

impl Read for Sock {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if !self.link.on() {
            return (&*self.s).read(b);
        }
        let waiting = Instant::now();
        let n = (&*self.s).read(b)?;
        // (only a read that had to wait pays: bytes already there travelled
        // with the ones before them - a burst crosses a link once, not once
        // for every piece it is read in)
        if n > 0 && !self.link.read_delay.is_zero() && waiting.elapsed() >= BLOCKED {
            thread::sleep(self.link.read_delay);
        }
        // (every request read starts the latency's clock: on a loopback a
        // read rarely blocks long enough to tell a request from a stream's
        // next piece, and a link with a long round trip has it for every
        // turn-around)
        if n > 0 {
            self.link.arrived = Some(Instant::now());
        }
        self.link.wire(n);
        Ok(n)
    }
}

impl Write for Sock {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.link.on() {
            if let Some(a) = self.link.arrived.take() {
                let due = a + self.link.latency;
                let now = Instant::now();
                if due > now {
                    thread::sleep(due - now);
                }
            }
            self.link.wire(b.len());
        }
        (&*self.s).write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&*self.s).flush()
    }
}

impl std::ops::Deref for Sock {
    type Target = TcpStream;
    fn deref(&self) -> &TcpStream {
        &self.s
    }
}

pub(crate) struct Peer {
    pub stream: Sock,
    pub mode: Mode,
}

impl Peer {
    pub fn send(&mut self, b: &[u8]) -> io::Result<()> {
        match self.mode {
            Mode::Trickle(ms) => {
                for &c in b {
                    self.stream.write_all(&[c])?;
                    thread::sleep(Duration::from_millis(ms));
                }
                Ok(())
            }
            Mode::Garbage => self.stream.write_all(&vec![b'?'; b.len().max(4)]),
            _ => self.stream.write_all(b),
        }
    }

    pub fn okay(&mut self) -> io::Result<()> {
        self.send(b"OKAY")
    }

    pub fn fail(&mut self, msg: &str) -> io::Result<()> {
        let mut m = format!("FAIL{:04x}", msg.len()).into_bytes();
        m.extend_from_slice(msg.as_bytes());
        self.send(&m)
    }

    pub fn hex_block(&mut self, b: &[u8]) -> io::Result<()> {
        let mut m = format!("{:04x}", b.len()).into_bytes();
        m.extend_from_slice(b);
        self.send(&m)
    }

    pub fn read_exact(&mut self, b: &mut [u8]) -> io::Result<()> {
        self.stream.read_exact(b)
    }

    pub fn read_request(&mut self) -> io::Result<Vec<u8>> {
        let mut hex = [0u8; 4];
        self.stream.read_exact(&mut hex)?;
        let s = std::str::from_utf8(&hex).map_err(|_| io::ErrorKind::InvalidData)?;
        let len = usize::from_str_radix(s, 16).map_err(|_| io::ErrorKind::InvalidData)?;
        let mut b = vec![0u8; len];
        self.stream.read_exact(&mut b)?;
        Ok(b)
    }
}

fn devices_text(slots: &[Slot]) -> String {
    let mut s = String::new();
    for d in slots {
        let p = d.phone.lock().unwrap();
        // (as the real server prints it: a USB transport has a `usb:` field,
        // a network one and an emulator have none)
        let network = d.serial.contains(':')
            || d.serial.starts_with('[')
            || d.serial.contains('%')
            || d.serial.contains("._adb-tls-connect.");
        let usb = if !p.usb.unwrap_or(true)
            || (p.usb.is_none() && (network || d.serial.starts_with("emulator-")))
        {
            String::new()
        } else {
            format!("usb:1-{} ", d.transport_id)
        };
        s.push_str(&format!(
            "{:<22} {} {usb}product:{} model:{} device:{} transport_id:{}\n",
            d.serial, d.state, p.product, p.model, p.device, d.transport_id
        ));
    }
    s
}

fn serve(stream: Arc<TcpStream>, shared: &Arc<Shared>, cid: u64) -> io::Result<()> {
    stream.set_nodelay(true).ok();
    let mode = shared.state.lock().unwrap().mode;
    let mut peer = Peer {
        stream: Sock::new(stream, shared),
        mode,
    };
    match mode {
        Mode::Refuse => return Ok(()),
        Mode::Mute => {
            // read whatever comes, answer nothing, until the client gives up
            let mut b = [0u8; 4096];
            while peer.stream.read(&mut b)? > 0 {}
            return Ok(());
        }
        _ => {}
    }
    let req = peer.read_request()?;
    let req = String::from_utf8_lossy(&req).into_owned();
    shared.conn_note(cid, |r| r.what = req.chars().take(80).collect());
    if let Some(id) = req.strip_prefix("host:direct:") {
        return direct(peer, shared, cid, id.parse().unwrap_or(0));
    }
    shared.state.lock().unwrap().log.push(req.clone());
    match req.as_str() {
        "host:version" => {
            let v = format!("{:04x}", shared.state.lock().unwrap().version);
            peer.okay()?;
            peer.hex_block(v.as_bytes())
        }
        "host:devices-l" | "host:devices" => {
            let text = devices_text(&shared.state.lock().unwrap().slots);
            peer.okay()?;
            peer.hex_block(text.as_bytes())
        }
        "host:track-devices-l" | "host:track-devices" => track(peer, shared),
        "host:mdns:check" => wifi::mdns_check(peer, shared),
        "host:mdns:services" => wifi::mdns_services(peer, shared),
        r if r.starts_with("host:pair:") => wifi::pair(peer, shared, r),
        r if r.starts_with("host:connect:") => wifi::connect(peer, shared, r),
        r if r.starts_with("host:disconnect:") => wifi::disconnect(peer, shared, r),
        r if r.starts_with("host-transport-id:") || r.starts_with("host-serial:") => {
            let Some(slot) = find_host_prefixed(r, shared) else {
                return peer.fail("device not found");
            };
            if r.ends_with(":features") {
                let f = slot.phone.lock().unwrap().features.clone();
                peer.okay()?;
                peer.hex_block(f.as_bytes())
            } else if r.ends_with(":get-serialno") {
                peer.okay()?;
                peer.hex_block(slot.serial.as_bytes())
            } else {
                peer.fail("unknown host service")
            }
        }
        r if r.starts_with("host:transport-id:") || r.starts_with("host:transport:") => {
            let slot = {
                let st = shared.state.lock().unwrap();
                if let Some(id) = r.strip_prefix("host:transport-id:") {
                    let id: u64 = id.parse().unwrap_or(0);
                    st.slots.iter().find(|s| s.transport_id == id).cloned()
                } else {
                    let serial = r.strip_prefix("host:transport:").unwrap();
                    let hits: Vec<_> = st.slots.iter().filter(|s| s.serial == serial).collect();
                    if hits.len() > 1 {
                        drop(hits);
                        drop(st);
                        return peer.fail("more than one device");
                    }
                    hits.first().map(|s| (*s).clone())
                }
            };
            let Some(slot) = slot else {
                return peer.fail("device not found");
            };
            if slot.state != "device" && slot.state != "recovery" && slot.state != "sideload" {
                return peer.fail(&format!("device {}", slot.state));
            }
            for (c, t, _) in shared.live.lock().unwrap().iter_mut() {
                if *c == cid {
                    *t = Some(slot.transport_id);
                }
            }
            if shared.shared_link.load(Ordering::Relaxed) {
                let w = shared
                    .wires
                    .lock()
                    .unwrap()
                    .entry(slot.transport_id)
                    .or_default()
                    .clone();
                peer.stream.link.shared = Some(w);
            }
            peer.okay()?;
            let service = peer.read_request()?;
            shared.conn_note(cid, |r| {
                r.what.push_str(" | ");
                r.what
                    .extend(String::from_utf8_lossy(&service).chars().take(100));
            });
            shared
                .state
                .lock()
                .unwrap()
                .log
                .push(String::from_utf8_lossy(&service).into_owned());
            if let Some(route) = shared.route(&slot) {
                if matches!(*route, Route::Whole(_)) {
                    // (the link is the carrier's: the adb server's own
                    // connections are on the computer)
                    peer.stream.link = LinkModel::default();
                }
                let restart = service.starts_with(b"tcpip:") || service == b"usb:";
                let count = restart.then(|| Answering::new(shared));
                let ended = relayed(peer, &route, &service);
                drop(count);
                return ended;
            }
            device_service(peer, &slot, &service, shared)
        }
        _ => peer.fail("unknown host service"),
    }
}

/// The relay path's end at the phone: the service as the phone runs it, not
/// logged and on no modelled link (the request in front was both).
fn direct(mut peer: Peer, shared: &Arc<Shared>, cid: u64, key: usize) -> io::Result<()> {
    peer.stream.link = LinkModel::default();
    send_buffer(&peer.stream, relaypath::SERVICE_BUFFER);
    let slot = shared
        .state
        .lock()
        .unwrap()
        .slots
        .iter()
        .find(|s| phone_key(&s.phone) == key)
        .cloned();
    let Some(slot) = slot else {
        return peer.fail("device not found");
    };
    for (c, t, _) in shared.live.lock().unwrap().iter_mut() {
        if *c == cid {
            *t = Some(slot.transport_id);
        }
    }
    peer.okay()?;
    let service = peer.read_request()?;
    device_service(peer, &slot, &service, shared)
}

/// One answer counted in [`Shared::restart_answers`] while it lives.
struct Answering<'a>(&'a Shared);

impl<'a> Answering<'a> {
    fn new(s: &'a Shared) -> Self {
        s.restart_answers.fetch_add(1, Ordering::SeqCst);
        Answering(s)
    }
}

impl Drop for Answering<'_> {
    fn drop(&mut self) {
        self.0.restart_answers.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The service goes over the relay: bytes both ways until either side ends.
fn relayed(mut peer: Peer, route: &Route, service: &[u8]) -> io::Result<()> {
    let mut far = match route.open(service) {
        Ok(s) => s,
        Err(_) => return peer.fail("closed"),
    };
    peer.okay()?;
    let mut back = far.try_clone()?;
    let mut from_client = peer.stream.linked_clone(true)?;
    let up = thread::Builder::new()
        .name("fake-adb-relayed".into())
        .spawn(move || {
            let mut b = vec![0u8; 64 * 1024];
            loop {
                match from_client.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if back.write_all(&b[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = back.shutdown(std::net::Shutdown::Write);
        })?;
    let mut b = vec![0u8; 64 * 1024];
    let ended = loop {
        match far.read(&mut b) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                if let Err(e) = peer.stream.write_all(&b[..n]) {
                    break Err(e);
                }
            }
            Err(e) => {
                // (never a clean end of a stream that broke)
                let _ = buddy_companion::relay::sock::abort(&peer.stream);
                break Err(e);
            }
        }
    };
    let _ = peer.stream.shutdown(std::net::Shutdown::Both);
    let _ = far.shutdown(std::net::Shutdown::Both);
    let _ = up.join();
    ended
}

/// A phone, whatever transport id it has now.
pub(crate) fn phone_key(p: &Arc<Mutex<Phone>>) -> usize {
    Arc::as_ptr(p) as usize
}

/// How a transport's services are carried.
pub(crate) enum Route {
    /// The harness's own whole path.
    Whole(Box<relaypath::RoutedPhone>),
    /// An adb connection the server made to a relay's listener.
    Adb(Arc<adbhost::AdbHost>),
}

impl Route {
    fn open(&self, service: &[u8]) -> io::Result<TcpStream> {
        match self {
            Route::Whole(r) => r.open(service),
            Route::Adb(h) => h.open(service),
        }
    }

    fn live(&self) -> usize {
        match self {
            Route::Whole(r) => r.live(),
            Route::Adb(h) => h.open_streams(),
        }
    }
}

fn find_host_prefixed(r: &str, shared: &Arc<Shared>) -> Option<Slot> {
    let st = shared.state.lock().unwrap();
    if let Some(rest) = r.strip_prefix("host-transport-id:") {
        let id: u64 = rest.split(':').next()?.parse().ok()?;
        st.slots.iter().find(|s| s.transport_id == id).cloned()
    } else {
        let rest = r.strip_prefix("host-serial:")?;
        let serial = rest.rsplit_once(':')?.0;
        st.slots.iter().find(|s| s.serial == serial).cloned()
    }
}

fn track(mut peer: Peer, shared: &Arc<Shared>) -> io::Result<()> {
    peer.okay()?;
    let mut seen = u64::MAX;
    loop {
        let (text, generation) = {
            let mut st = shared.state.lock().unwrap();
            while st.generation == seen && !shared.stop.load(Ordering::SeqCst) {
                st = shared
                    .changed
                    .wait_timeout(st, Duration::from_millis(200))
                    .unwrap()
                    .0;
            }
            if shared.stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            (devices_text(&st.slots), st.generation)
        };
        seen = generation;
        peer.hex_block(text.as_bytes())?;
    }
}

fn device_service(
    mut peer: Peer,
    slot: &Slot,
    service: &[u8],
    shared: &Arc<Shared>,
) -> io::Result<()> {
    let s = String::from_utf8_lossy(service).into_owned();
    if let Some(port) = s.strip_prefix("tcpip:") {
        return wifi::tcpip(peer, slot, port, shared);
    }
    if s == "usb:" {
        return wifi::usb(peer, slot, shared);
    }
    if let Some((opts, cmd)) = pty::v2_pty(service) {
        let refuse = {
            let p = slot.phone.lock().unwrap();
            !p.shell_v2 || p.pty.refuse_v2_pty
        };
        if refuse {
            return peer.fail("unknown service");
        }
        peer.okay()?;
        return pty::serve(&mut peer, slot, pty::Wire::V2, &opts, cmd);
    }
    if service == b"shell:" {
        peer.okay()?;
        return pty::serve(&mut peer, slot, pty::Wire::Legacy, "", b"");
    }
    if let Some(rest) = strip(service, b"shell,v2,raw:").or_else(|| shell_v2_args(service)) {
        if !slot.phone.lock().unwrap().shell_v2 {
            return peer.fail("unknown service");
        }
        peer.okay()?;
        return shell::run_v2(&mut peer, slot, rest);
    }
    if let Some(cmd) = strip(service, b"shell:") {
        peer.okay()?;
        return shell::run_raw(&mut peer, slot, cmd, true);
    }
    if let Some(cmd) = strip(service, b"exec:") {
        peer.okay()?;
        if modem::is_relay(cmd) {
            return modem::serve(&mut peer, slot, cmd);
        }
        if let Some(extra) = shell::run_exec(&mut peer, slot, cmd)? {
            shared.state.lock().unwrap().extra_input.push(extra);
        }
        return Ok(());
    }
    if service == b"sync:" {
        peer.okay()?;
        return sync::serve(&mut peer, slot);
    }
    if let Some(rest) = s.strip_prefix("sideload-host:") {
        return sideload_host(peer, slot, rest);
    }
    if let Some(size) = s.strip_prefix("sideload:") {
        return sideload_legacy(peer, slot, size);
    }
    if let Some(target) = s.strip_prefix("reboot:") {
        peer.okay()?;
        slot.phone.lock().unwrap().reboots.push(target.to_owned());
        return Ok(());
    }
    if let Some(name) = s.strip_prefix("localabstract:") {
        let (listening, companion) = {
            let p = slot.phone.lock().unwrap();
            (p.abstract_sockets.contains(name), p.companion.is_some())
        };
        if !listening {
            return peer.fail("connection refused");
        }
        peer.okay()?;
        if companion && name == "axross-companion" {
            return companion::serve(&mut peer, slot);
        }
        if audio::listening(slot, name) {
            return audio::serve(&mut peer, slot);
        }
        if mirror::listening(slot, name) {
            return mirror::serve(&mut peer, slot, name);
        }
        // an echo service: what comes is sent back
        let mut b = [0u8; 4096];
        loop {
            let n = peer.stream.read(&mut b)?;
            if n == 0 {
                return Ok(());
            }
            peer.send(&b[..n])?;
        }
    }
    peer.fail("unknown service")
}

fn strip<'a>(b: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    b.strip_prefix(prefix)
}

/// `shell,v2,<opts>:cmd` with other options than `raw`.
fn shell_v2_args(b: &[u8]) -> Option<&[u8]> {
    let rest = b.strip_prefix(b"shell,v2,")?;
    let colon = rest.iter().position(|&c| c == b':')?;
    Some(&rest[colon + 1..])
}

/// Files for a phone, from (path, content) pairs; folders made as needed.
pub fn tree(files: &[(&[u8], &[u8])]) -> BTreeMap<Vec<u8>, Node> {
    let mut t = BTreeMap::new();
    t.insert(b"/".to_vec(), Node::dir());
    for (path, content) in files {
        let mut at = 1;
        while let Some(i) = path[at..].iter().position(|&c| c == b'/') {
            t.entry(path[..at + i].to_vec()).or_insert_with(Node::dir);
            at += i + 1;
        }
        t.insert(path.to_vec(), Node::file(content));
    }
    t
}

/// `sideload-host:<size>:<block>`: blocks asked for in order, the first
/// one twice (as a real recovery re-reads), then DONEDONE or FAILFAIL.
fn sideload_host(mut peer: Peer, slot: &Slot, rest: &str) -> io::Result<()> {
    let cfg = slot.phone.lock().unwrap().sideload.clone();
    let Some(cfg) = cfg else {
        return peer.fail("not in sideload mode");
    };
    if cfg.legacy_only {
        return peer.fail("unknown service");
    }
    let mut it = rest.split(':');
    let size: u64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let block: u64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    if size == 0 || block == 0 {
        return peer.fail("bad sideload request");
    }
    peer.okay()?;
    let blocks = size.div_ceil(block);
    let mut order: Vec<u64> = (0..blocks).collect();
    order.push(0);
    let mut got = vec![0u8; size as usize];
    for (k, n) in order.into_iter().enumerate() {
        if cfg.drop_after == Some(k as u64) {
            return Ok(());
        }
        if cfg.block_delay_ms > 0 {
            thread::sleep(Duration::from_millis(cfg.block_delay_ms));
        }
        peer.send(format!("{n:08}").as_bytes())?;
        let off = (n * block) as usize;
        let len = (size - n * block).min(block) as usize;
        peer.read_exact(&mut got[off..off + len])?;
        let mut p = slot.phone.lock().unwrap();
        if let Some(sl) = p.sideload.as_mut() {
            sl.requests += 1;
        }
    }
    if cfg.done_delay_ms > 0 {
        thread::sleep(Duration::from_millis(cfg.done_delay_ms));
    }
    let ok = !cfg.refuse;
    // (recorded before the answer: a client that has DONEDONE may read the
    // fake at once - CI saw it empty)
    {
        let mut p = slot.phone.lock().unwrap();
        if let Some(sl) = p.sideload.as_mut() {
            sl.received = got;
            sl.ended = Some(ok);
        }
    }
    peer.send(if ok { b"DONEDONE" } else { b"FAILFAIL" })?;
    Ok(())
}

/// The old `sideload:<size>`: the whole file, then OKAY (or FAIL).
fn sideload_legacy(mut peer: Peer, slot: &Slot, size: &str) -> io::Result<()> {
    let cfg = slot.phone.lock().unwrap().sideload.clone();
    let Some(cfg) = cfg else {
        return peer.fail("not in sideload mode");
    };
    let size: usize = size.parse().unwrap_or(0);
    peer.okay()?;
    let mut got = vec![0u8; size];
    peer.read_exact(&mut got)?;
    let ok = !cfg.refuse;
    {
        let mut p = slot.phone.lock().unwrap();
        if let Some(sl) = p.sideload.as_mut() {
            sl.received = got;
            sl.ended = Some(ok);
        }
    }
    if ok {
        peer.okay()
    } else {
        peer.fail("installation aborted")
    }
}
