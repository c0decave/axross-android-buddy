//! Fault injection for the flaky-connection tests: a TCP chaos proxy, leak
//! probes and a time budget.
//!
//! [`ChaosProxy`] sits between the buddy and a (fake) adb server. Every
//! accepted connection becomes a [`Link`] with two directions, each a reader
//! and a writer thread joined by a queue of timestamped chunks, so latency
//! and jitter delay bytes without reordering them (TCP never reorders; lost
//! packets show as retransmit stalls, [`Faults::stall_every`]). Faults are
//! set for new and running links at any time:
//!
//! - latency, jitter, a bandwidth cap, trickling (one byte at a time);
//! - a cut after N bytes in one direction: FIN (a truncated frame), RST, or
//!   half-open (the peer vanishes: nothing more in either direction, no FIN,
//!   no RST);
//! - per link: hold the client's bytes (they are read and kept, as in a
//!   buffer on the way), stop a direction, reset the client side while the
//!   held bytes still reach the server later;
//! - refuse or black-hole new connections (a dead or hung server), retarget
//!   to another server (a restarted one on a new port).
//!
//! [`Probe`] counts this process's threads and file descriptors (Linux:
//! `/proc/self`), [`within`] fails a test that exceeds its budget instead of
//! hanging it, and [`serial`] runs the leak-checked tests one at a time.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};

/// Which way bytes go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    /// From the buddy (client) to the server.
    Up,
    /// From the server to the buddy.
    Down,
}

/// How a connection is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    /// Both sides closed in order (FIN): the reader sees a clean end - mid
    /// frame, a truncated frame.
    Fin,
    /// Both sides reset (RST): the reader sees "connection reset".
    Rst,
    /// The peer vanishes: nothing moves any more, nothing is closed.
    HalfOpen,
}

/// What a direction of a link does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Flow {
    Pass = 0,
    /// Read and kept (not forwarded) until [`Link::release`].
    Hold = 1,
    /// Not read at all (the sender's buffers fill up).
    Stop = 2,
}

/// Faults for every link (new ones and, where it makes sense, running ones).
#[derive(Clone, Debug, Default)]
pub struct Faults {
    pub latency: Duration,
    pub jitter: Duration,
    /// Bytes per second per direction (None: no cap).
    pub bandwidth: Option<u64>,
    /// One byte at a time, this far apart (a slowloris peer).
    pub trickle: Option<Duration>,
    /// Which direction trickles (None: both).
    pub trickle_dir: Option<Dir>,
    /// A stall of `.1` after every `.0`-th chunk (a lost packet's
    /// retransmit timeout).
    pub stall_every: Option<(u64, Duration)>,
    /// Lost packets as stalls, at places drawn from the proxy's seed: a
    /// stall of `.1` after about every `.0` bytes (between half and one and
    /// a half times that) of each direction of each link. The same seed and
    /// the same bytes give the same places.
    pub loss: Option<(u64, Duration)>,
    /// New links: cut after this many bytes in that direction.
    pub cut_after: Option<(Dir, u64, Cut)>,
    /// New connections are closed at once (the server is gone).
    pub refuse: bool,
    /// New connections are accepted and never answered (a hung server).
    pub blackhole: bool,
    /// The server's answers on links whose request contains `.0` come `.1`
    /// late (a server slow to answer one kind of request - its probes -
    /// while the rest flows).
    pub slow: Option<(Vec<u8>, Duration)>,
}

impl Faults {
    /// A link of `kbit` kbit/s (each direction) with `latency` each way, and
    /// a lost packet's stall about every `lost_every` bytes (0: none).
    pub fn link(kbit: u64, latency: Duration, lost_every: u64) -> Faults {
        Faults {
            latency,
            bandwidth: Some(kbit * 1000 / 8),
            loss: (lost_every > 0).then_some((lost_every, Duration::from_millis(200))),
            ..Faults::default()
        }
    }
}

const OPEN: u8 = 0;
const DEAD: u8 = 1;

/// One proxied connection.
pub struct Link {
    pub id: u64,
    client: Mutex<Option<TcpStream>>,
    server: Mutex<Option<TcpStream>>,
    state: AtomicU8,
    up: AtomicU8,
    down: AtomicU8,
    /// The client side is gone (reset), the server side lives on.
    client_gone: AtomicBool,
    held: Mutex<Vec<u8>>,
    /// The first bytes the client sent (to find a link by its request).
    pub head: Mutex<Vec<u8>>,
    pub up_bytes: AtomicU64,
    pub down_bytes: AtomicU64,
    /// When the last bytes went on to the client (a test of a heartbeat
    /// counts its silence from here, not from when it stopped the flow).
    last_down: Mutex<Option<Instant>>,
    cut_after: Mutex<Option<(Dir, u64, Cut)>>,
}

impl Link {
    fn flow(&self, d: Dir) -> Flow {
        let v = match d {
            Dir::Up => self.up.load(Ordering::SeqCst),
            Dir::Down => self.down.load(Ordering::SeqCst),
        };
        match v {
            1 => Flow::Hold,
            2 => Flow::Stop,
            _ => Flow::Pass,
        }
    }

    pub fn set_flow(&self, d: Dir, f: Flow) {
        match d {
            Dir::Up => self.up.store(f as u8, Ordering::SeqCst),
            Dir::Down => self.down.store(f as u8, Ordering::SeqCst),
        }
    }

    /// How long since the last bytes went on to the client (None: none yet).
    pub fn quiet_down_for(&self) -> Option<Duration> {
        self.last_down.lock().unwrap().map(|t| t.elapsed())
    }

    pub fn is_dead(&self) -> bool {
        self.state.load(Ordering::SeqCst) == DEAD
    }

    /// Whether the client sent this (in its first bytes).
    pub fn head_contains(&self, needle: &[u8]) -> bool {
        let h = self.head.lock().unwrap();
        h.windows(needle.len()).any(|w| w == needle)
    }

    /// Cuts this link once `total` bytes went in `d` (counted from its
    /// start: read `up_bytes`/`down_bytes` for where it is now).
    pub fn cut_at(&self, d: Dir, total: u64, how: Cut) {
        *self.cut_after.lock().unwrap() = Some((d, total, how));
    }

    /// Cuts the link now.
    pub fn cut(&self, how: Cut) {
        match how {
            Cut::HalfOpen => {
                self.set_flow(Dir::Up, Flow::Stop);
                self.set_flow(Dir::Down, Flow::Stop);
            }
            Cut::Fin => {
                self.state.store(DEAD, Ordering::SeqCst);
                for s in [&self.client, &self.server] {
                    if let Some(s) = s.lock().unwrap().take() {
                        let _ = s.shutdown(Shutdown::Both);
                    }
                }
            }
            Cut::Rst => {
                self.state.store(DEAD, Ordering::SeqCst);
                for s in [&self.client, &self.server] {
                    if let Some(s) = s.lock().unwrap().take() {
                        rst(s);
                    }
                }
            }
        }
    }

    /// Resets the client's side only: the buddy sees "connection reset"
    /// while the bytes held on the way can still reach the server
    /// ([`Link::release`]) - a request in flight outliving its connection.
    pub fn reset_client(&self) {
        self.client_gone.store(true, Ordering::SeqCst);
        if let Some(s) = self.client.lock().unwrap().take() {
            rst(s);
        }
    }

    /// The held bytes, sent on to the server now; the client's direction
    /// passes from here on.
    pub fn release(&self) {
        let held = std::mem::take(&mut *self.held.lock().unwrap());
        if let Some(s) = self.server.lock().unwrap().as_ref() {
            let mut s = s;
            let _ = s.write_all(&held);
            let _ = s.flush();
        }
        self.set_flow(Dir::Up, Flow::Pass);
    }

    pub fn held_len(&self) -> usize {
        self.held.lock().unwrap().len()
    }
}

/// A reset on close: SO_LINGER 0, then the descriptor closed.
fn rst(s: TcpStream) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let l = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        // SAFETY: a valid socket descriptor and a linger struct of its size
        unsafe {
            libc::setsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                &l as *const libc::linger as *const libc::c_void,
                std::mem::size_of::<libc::linger>() as libc::socklen_t,
            );
        }
    }
    // (the RST goes when the last duplicate closes: the pumps see the
    // link's state within 20 ms and drop theirs - no shutdown, which would
    // send a FIN first)
    drop(s);
}

struct Inner {
    target: Mutex<SocketAddr>,
    faults: Mutex<Faults>,
    links: Mutex<Vec<Arc<Link>>>,
    next: AtomicU64,
    stop: AtomicBool,
    accepted: AtomicU64,
    seed: AtomicU64,
    /// [`ChaosProxy::keep_the_answer`].
    one_way: AtomicBool,
}

/// A TCP proxy that injects faults. Dropping it stops it and closes every
/// link.
pub struct ChaosProxy {
    pub addr: SocketAddr,
    inner: Arc<Inner>,
}

impl ChaosProxy {
    /// [`ChaosProxy::start`] whose drawn faults ([`Faults::loss`], jitter)
    /// follow `seed`.
    pub fn start_seeded(target: SocketAddr, seed: u64) -> ChaosProxy {
        let p = ChaosProxy::start(target);
        // (xorshift has no way out of 0)
        p.inner.seed.store(seed.max(1), Ordering::SeqCst);
        p
    }

    pub fn start(target: SocketAddr) -> ChaosProxy {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().unwrap();
        let inner = Arc::new(Inner {
            target: Mutex::new(target),
            faults: Mutex::new(Faults::default()),
            links: Mutex::new(Vec::new()),
            next: AtomicU64::new(1),
            stop: AtomicBool::new(false),
            accepted: AtomicU64::new(0),
            seed: AtomicU64::new(0x9e37_79b9_7f4a_7c15),
            one_way: AtomicBool::new(false),
        });
        let i = inner.clone();
        thread::Builder::new()
            .name("chaos-accept".into())
            .spawn(move || {
                for c in listener.incoming() {
                    if i.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(c) = c else { continue };
                    i.accepted.fetch_add(1, Ordering::SeqCst);
                    accept(&i, c);
                }
            })
            .unwrap();
        ChaosProxy { addr, inner }
    }

    /// A write that fails ends only its own direction: what the other side
    /// had sent before it closed still arrives (as over a plain TCP
    /// connection read by a busy reader), instead of the whole link being
    /// dropped with it.
    pub fn keep_the_answer(&self) {
        self.inner.one_way.store(true, Ordering::SeqCst);
    }

    pub fn set(&self, f: Faults) {
        *self.inner.faults.lock().unwrap() = f;
    }

    pub fn faults(&self) -> Faults {
        self.inner.faults.lock().unwrap().clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut Faults)) {
        f(&mut self.inner.faults.lock().unwrap());
    }

    /// Later connections go to `target` (a server restarted elsewhere).
    pub fn retarget(&self, target: SocketAddr) {
        *self.inner.target.lock().unwrap() = target;
    }

    /// The links so far (dead ones included).
    pub fn links(&self) -> Vec<Arc<Link>> {
        self.inner.links.lock().unwrap().clone()
    }

    /// Links still open.
    pub fn open_links(&self) -> usize {
        self.links().iter().filter(|l| !l.is_dead()).count()
    }

    /// Connections accepted so far.
    pub fn accepted(&self) -> u64 {
        self.inner.accepted.load(Ordering::SeqCst)
    }

    /// The newest link whose first bytes contain `needle`.
    pub fn find(&self, needle: &[u8]) -> Option<Arc<Link>> {
        self.links()
            .into_iter()
            .rev()
            .find(|l| l.head_contains(needle))
    }

    /// Cuts every open link.
    pub fn cut_all(&self, how: Cut) {
        for l in self.links() {
            if !l.is_dead() {
                l.cut(how);
            }
        }
    }
}

impl Drop for ChaosProxy {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        for l in self.links() {
            l.cut(Cut::Fin);
        }
    }
}

fn accept(i: &Arc<Inner>, client: TcpStream) {
    let f = i.faults.lock().unwrap().clone();
    if f.refuse {
        let _ = client.shutdown(Shutdown::Both);
        return;
    }
    let id = i.next.fetch_add(1, Ordering::SeqCst);
    let server = if f.blackhole {
        None
    } else {
        let target = *i.target.lock().unwrap();
        match TcpStream::connect_timeout(&target, Duration::from_secs(2)) {
            Ok(s) => Some(s),
            Err(_) => {
                // (the server is not there: as the client would see it)
                rst(client);
                return;
            }
        }
    };
    client.set_nodelay(true).ok();
    let link = Arc::new(Link {
        id,
        client: Mutex::new(client.try_clone().ok()),
        server: Mutex::new(server.as_ref().and_then(|s| s.try_clone().ok())),
        state: AtomicU8::new(OPEN),
        up: AtomicU8::new(if f.blackhole {
            Flow::Stop as u8
        } else {
            Flow::Pass as u8
        }),
        down: AtomicU8::new(Flow::Pass as u8),
        client_gone: AtomicBool::new(false),
        held: Mutex::new(Vec::new()),
        head: Mutex::new(Vec::new()),
        up_bytes: AtomicU64::new(0),
        down_bytes: AtomicU64::new(0),
        last_down: Mutex::new(None),
        cut_after: Mutex::new(f.cut_after),
    });
    i.links.lock().unwrap().push(link.clone());
    let Some(server) = server else {
        // a black hole: the client's bytes are never read; the link lives
        // until it is cut or the proxy goes
        let _keep = client;
        let l = link.clone();
        let i2 = i.clone();
        let _ = thread::Builder::new()
            .name("chaos-hole".into())
            .spawn(move || {
                while !l.is_dead() && !i2.stop.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(20));
                }
                drop(_keep);
            });
        return;
    };
    server.set_nodelay(true).ok();
    for d in [Dir::Up, Dir::Down] {
        let (src, dst) = match d {
            Dir::Up => (client.try_clone(), server.try_clone()),
            Dir::Down => (server.try_clone(), client.try_clone()),
        };
        let (Ok(src), Ok(dst)) = (src, dst) else {
            link.cut(Cut::Fin);
            return;
        };
        let (tx, rx) = unbounded::<(Instant, Vec<u8>)>();
        let (l, i2) = (link.clone(), i.clone());
        let _ = thread::Builder::new()
            .name("chaos-read".into())
            .spawn(move || reader(&l, &i2, d, src, tx));
        let (l, i2) = (link.clone(), i.clone());
        let _ = thread::Builder::new()
            .name("chaos-write".into())
            .spawn(move || writer(&l, &i2, d, dst, rx));
    }
}

fn rand(i: &Inner) -> u64 {
    // xorshift: the same faults in every run
    let mut x = i.seed.load(Ordering::SeqCst);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    i.seed.store(x, Ordering::SeqCst);
    x
}

fn reader(l: &Link, i: &Inner, d: Dir, mut src: TcpStream, tx: Sender<(Instant, Vec<u8>)>) {
    src.set_read_timeout(Some(Duration::from_millis(20))).ok();
    let mut buf = vec![0u8; 16 * 1024];
    let mut due = Instant::now();
    loop {
        if l.is_dead() || i.stop.load(Ordering::SeqCst) {
            return;
        }
        // (the client was reset: nothing more from it, nothing to it - its
        // descriptors go, so the RST goes; what is held stays held)
        if l.client_gone.load(Ordering::SeqCst) {
            return;
        }
        if l.flow(d) == Flow::Stop {
            thread::sleep(Duration::from_millis(20));
            continue;
        }
        match src.read(&mut buf) {
            Ok(0) => {
                // the end, passed on in order
                let _ = tx.send((due, Vec::new()));
                return;
            }
            Ok(n) => {
                if d == Dir::Up {
                    let mut h = l.head.lock().unwrap();
                    if h.len() < 512 {
                        let take = n.min(512 - h.len());
                        h.extend_from_slice(&buf[..take]);
                    }
                }
                let f = i.faults.lock().unwrap().clone();
                let mut delay = f.latency;
                if d == Dir::Down
                    && let Some((needle, late)) = &f.slow
                    && l.head_contains(needle)
                {
                    delay += *late;
                }
                if !f.jitter.is_zero() {
                    delay += Duration::from_micros(rand(i) % (f.jitter.as_micros() as u64 + 1));
                }
                // (never before the chunk ahead of it: no reordering)
                due = due.max(Instant::now() + delay);
                if tx.send((due, buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => {
                if d == Dir::Up && l.client_gone.load(Ordering::SeqCst) {
                    // (the client was reset: what is held may still go)
                    return;
                }
                let _ = tx.send((due, Vec::new()));
                return;
            }
        }
    }
}

/// How much of a sleep that ran long a capped link makes up for.
const LATE: Duration = Duration::from_millis(20);

fn writer(l: &Link, i: &Inner, d: Dir, mut dst: TcpStream, rx: Receiver<(Instant, Vec<u8>)>) {
    let mut chunks = 0u64;
    // the losses' places: a generator of this link's direction alone
    let mut draw = (i.seed.load(Ordering::SeqCst) ^ (l.id << 1) ^ (d == Dir::Down) as u64).max(1);
    let mut lose_at: Option<u64> = None;
    // the cap's clock: when the link is free again. Counted from the bytes,
    // not from each sleep's end: a machine whose sleeps run long (CI's macOS
    // runners) would otherwise get a slower link than asked for
    let mut free_at = Instant::now();
    loop {
        if l.is_dead() || i.stop.load(Ordering::SeqCst) {
            return;
        }
        if d == Dir::Down && l.client_gone.load(Ordering::SeqCst) {
            return;
        }
        let (due, data) = match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(x) => x,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(_) => return,
        };
        let now = Instant::now();
        if due > now {
            thread::sleep(due - now);
        }
        if data.is_empty() {
            // the source ended: a FIN on to the other side
            if d == Dir::Up && l.flow(d) == Flow::Hold {
                // (kept: the held bytes go first, at release)
                return;
            }
            let _ = dst.shutdown(Shutdown::Write);
            return;
        }
        // stopped meanwhile: wait (a half-open link moves nothing)
        while l.flow(d) == Flow::Stop && !l.is_dead() && !i.stop.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(20));
        }
        if l.flow(d) == Flow::Hold {
            l.held.lock().unwrap().extend_from_slice(&data);
            continue;
        }
        if d == Dir::Down && l.client_gone.load(Ordering::SeqCst) {
            return;
        }
        let f = i.faults.lock().unwrap().clone();
        chunks += 1;
        if let Some((every, stall)) = f.stall_every
            && every > 0
            && chunks.is_multiple_of(every)
        {
            thread::sleep(stall);
        }
        let counter = match d {
            Dir::Up => &l.up_bytes,
            Dir::Down => &l.down_bytes,
        };
        if let Some((every, stall)) = f.loss
            && every > 0
        {
            let sent = counter.load(Ordering::SeqCst) + data.len() as u64;
            let mut next = || {
                draw ^= draw << 13;
                draw ^= draw >> 7;
                draw ^= draw << 17;
                every / 2 + draw % every.max(1)
            };
            let mut at = lose_at.unwrap_or_else(&mut next);
            while sent >= at {
                thread::sleep(stall);
                at += next().max(1);
            }
            lose_at = Some(at);
        }
        // a cut after N bytes: only up to N goes
        let mut data = &data[..];
        let mut cut_now = None;
        if let Some((cd, n, how)) = *l.cut_after.lock().unwrap()
            && cd == d
        {
            let sent = counter.load(Ordering::SeqCst);
            if sent + data.len() as u64 >= n {
                data = &data[..(n.saturating_sub(sent)) as usize];
                cut_now = Some(how);
            }
        }
        let trickle = f.trickle.filter(|_| f.trickle_dir.is_none_or(|td| td == d));
        let piece = if trickle.is_some() {
            1
        } else if f.bandwidth.is_some() {
            4096
        } else {
            data.len().max(1)
        };
        for c in data.chunks(piece) {
            if l.is_dead() {
                return;
            }
            if dst.write_all(c).is_err() {
                if !i.one_way.load(Ordering::SeqCst) {
                    l.cut(Cut::Fin);
                }
                return;
            }
            counter.fetch_add(c.len() as u64, Ordering::SeqCst);
            if d == Dir::Down {
                *l.last_down.lock().unwrap() = Some(Instant::now());
            }
            if let Some(gap) = trickle {
                thread::sleep(gap);
            } else if let Some(bps) = f.bandwidth {
                // (an idle link saves nothing up beyond one late wake-up)
                let now = Instant::now();
                free_at = free_at.max(now.checked_sub(LATE).unwrap_or(now))
                    + Duration::from_micros(c.len() as u64 * 1_000_000 / bps.max(1));
                thread::sleep(free_at.saturating_duration_since(now));
            }
        }
        if let Some(how) = cut_now {
            *l.cut_after.lock().unwrap() = None;
            l.cut(how);
            if how != Cut::HalfOpen {
                return;
            }
        }
    }
}

// ---------------------------------------------------------------------
// Leak probes and time budgets
// ---------------------------------------------------------------------

/// The names of this process's threads (Linux; empty elsewhere).
pub fn thread_names() -> Vec<String> {
    crate::relaypath::take_down_idle();
    let Ok(rd) = std::fs::read_dir("/proc/self/task") else {
        return Vec::new();
    };
    rd.filter_map(|e| e.ok())
        .filter_map(|e| std::fs::read_to_string(e.path().join("comm")).ok())
        .map(|s| s.trim().to_owned())
        .collect()
}

/// Threads whose name starts with `prefix` (names are cut to 15 bytes).
pub fn threads_named(prefix: &str) -> usize {
    thread_names()
        .iter()
        .filter(|n| n.starts_with(prefix))
        .count()
}

/// Open file descriptors of this process (Linux; 0 elsewhere).
pub fn fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .map(|rd| rd.count())
        .unwrap_or(0)
}

/// Open TCP sockets of this process to `port` (either end), from
/// /proc/self/net/tcp - a leaked connection to the server shows here.
pub fn sockets_to(port: u16) -> usize {
    let mine: std::collections::HashSet<u64> = std::fs::read_dir("/proc/self/fd")
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| std::fs::read_link(e.path()).ok())
                .filter_map(|p| {
                    let s = p.to_string_lossy().into_owned();
                    s.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
                })
                .collect()
        })
        .unwrap_or_default();
    let hex = format!(":{port:04X}");
    let mut n = 0;
    for f in ["/proc/self/net/tcp", "/proc/self/net/tcp6"] {
        let Ok(t) = std::fs::read_to_string(f) else {
            continue;
        };
        for line in t.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 10 {
                continue;
            }
            let inode: u64 = cols[9].parse().unwrap_or(0);
            // (state 0A: listening - not a connection)
            if mine.contains(&inode)
                && cols[3] != "0A"
                && (cols[1].ends_with(&hex) || cols[2].ends_with(&hex))
            {
                n += 1;
            }
        }
    }
    n
}

/// Thread and descriptor counts at one moment.
#[derive(Clone, Debug)]
pub struct Probe {
    pub threads: usize,
    pub fds: usize,
    pub names: Vec<String>,
}

impl Probe {
    pub fn now() -> Probe {
        // (libtest's own threads - one per test, most waiting in serial() -
        // come and go while a test runs: they are not the code's)
        let tests = TEST_THREADS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let names: Vec<String> = thread_names()
            .into_iter()
            .filter(|n| !tests.contains(n))
            .collect();
        Probe {
            threads: names.len(),
            fds: fd_count(),
            names,
        }
    }

    /// Waits up to `wait` for the counts to come back to this probe's
    /// (plus `slack`); Err with what is left over.
    pub fn settles(&self, slack: usize, wait: Duration) -> Result<(), String> {
        let until = Instant::now() + wait;
        loop {
            let now = Probe::now();
            if now.threads <= self.threads + slack && now.fds <= self.fds + slack {
                return Ok(());
            }
            if Instant::now() >= until {
                let mut extra = now.names.clone();
                for n in &self.names {
                    if let Some(i) = extra.iter().position(|x| x == n) {
                        extra.remove(i);
                    }
                }
                return Err(format!(
                    "leak: threads {} -> {} (extra: {:?}), fds {} -> {}",
                    self.threads, now.threads, extra, self.fds, now.fds
                ));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The (15-byte) names of libtest's test threads seen in [`serial`].
static TEST_THREADS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// One leak-checked test at a time (the counts are per process). The
/// calling thread - libtest's, named after its test - is left out of every
/// [`Probe`] from now on: a test started while another runs is not a leak.
pub fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    if let Some(name) = thread::current().name() {
        let mut cut = name.len().min(15);
        while !name.is_char_boundary(cut) {
            cut -= 1;
        }
        let mut t = TEST_THREADS.lock().unwrap_or_else(|e| e.into_inner());
        if !t.iter().any(|x| x == &name[..cut]) {
            t.push(name[..cut].to_owned());
        }
    }
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs `f` on a thread of its own and fails when it takes longer than
/// `budget` - a hang fails the test instead of hanging the suite. A panic
/// in `f` is passed on.
pub fn within<T: Send + 'static>(budget: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let h = thread::Builder::new()
        .name("chaos-test".into())
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            let _ = tx.send(r);
        })
        .unwrap();
    match rx.recv_timeout(budget) {
        Ok(Ok(v)) => {
            let _ = h.join();
            v
        }
        Ok(Err(p)) => std::panic::resume_unwind(p),
        Err(_) => panic!("HANG: the test did not finish within its budget of {budget:?}"),
    }
}

/// Polls `cond` every 20 ms for up to `wait`.
pub fn eventually(wait: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + wait;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}
