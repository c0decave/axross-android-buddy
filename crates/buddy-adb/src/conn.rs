//! One TCP connection to the adb server, read and written in slices so that
//! the deadline, the stall limit and the cancel flag are looked at at least
//! every [`SLICE`] - a peer that sends one byte a second cannot hold a call
//! past its deadline (axross review A4:R4-L6).
//!
//! A cancel does not wait for the next slice: the connection registers a
//! hook on its [`Ctl`]'s tokens (its own and the ambient scope's) that shuts
//! the socket down, so a blocked read or write ends at once.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::ctl::{Ctl, HookGuard};
use crate::error::{AdbError, Result};
use crate::guard;
use crate::text;

/// The longest a single socket read or write blocks.
pub const SLICE: Duration = Duration::from_millis(250);
/// The longest a read blocks when the call has no deadline and no stall
/// limit (the device list followed for hours): nothing is looked at on
/// waking but the cancel flag, which a cancel's hook shuts the socket down
/// for anyway - the wake-up is only a net under that hook, and each one
/// costs the idle program a wake-up (4 a second at [`SLICE`]).
///
/// Not on Windows: there a `shutdown` from another thread does not wake a
/// blocked `recv` reliably (CI: a cancel waited 0.56-1.4 s), so the read
/// timeout is the only thing that ends the wait and stays at [`SLICE`],
/// exactly as before round 4.
#[cfg(not(windows))]
pub const IDLE_SLICE: Duration = Duration::from_secs(2);
#[cfg(windows)]
pub const IDLE_SLICE: Duration = SLICE;
/// The longest a connect to the server may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The largest host request (the adb server's own limit is near this).
pub const MAX_REQUEST: usize = 16 * 1024;

pub struct Conn {
    /// Shared with the cancel hooks (no second descriptor).
    stream: Arc<TcpStream>,
    ctl: Ctl,
    last: Instant,
    /// The socket's shutdown, registered on the tokens of `ctl`.
    _hooks: Vec<HookGuard>,
    /// The server, once it answered on this connection (OKAY or FAIL): its
    /// bytes count as its liveness from then on (crate::live).
    answered: Option<SocketAddr>,
    peer: Option<SocketAddr>,
    touched: Option<Instant>,
    /// The socket's read timeout as set now (SLICE or IDLE_SLICE) in
    /// milliseconds. The timeout belongs to the socket, so every clone of
    /// the connection shares this one (review F6).
    read_slice: Arc<AtomicU64>,
    /// The serial of the phone this stream leads to: a stream that breaks
    /// mid-way voids remembered identity answers for it (review F4).
    noting: Option<String>,
    /// Where this stream's bytes are counted as the phone's link being
    /// alive ([`crate::ctl::since_activity`]).
    activity: Option<Arc<AtomicU64>>,
    /// The phone's count of transfers under way: every bulk write of this
    /// stream (whatever path it is - install, backup, restore, sync, a
    /// screen or shell stream) holds it, so a new long path is covered by
    /// being written through [`Conn::write_all`] (review net-5 R5-1).
    busy: Option<Arc<AtomicU32>>,
    /// A bulk write is a transfer under way until the peer says something
    /// (its ack, its answer) or the connection ends: the data is still on
    /// the wire when the write returns.
    /// (shared by a stream's clones: the reader half's answer ends what
    /// the writer half began, review net-6 R6-1)
    transfer: Arc<Mutex<Option<(crate::ctl::Busy, Instant)>>>,
}

/// A write of at least this many bytes is a transfer: it keeps the link
/// busy and a late answer to a ping behind it is the transfer's traffic.
const BULK: usize = 4096;

/// A bulk write nobody answered is no transfer after this long (a small
/// write ends it; a stalled one ends by its stall limit anyway).
const TRANSFER_MAX: Duration = Duration::from_secs(60);

/// Shuts `stream` down when any token of `ctl` is cancelled.
fn shutdown_on_cancel(stream: &Arc<TcpStream>, ctl: &Ctl) -> Vec<HookGuard> {
    ctl.tokens()
        .map(|t| {
            let s = stream.clone();
            t.on_cancel(move || {
                let _ = s.shutdown(Shutdown::Both);
            })
        })
        .collect()
}

/// The socket's write timeout on Windows: a last resort only (see
/// [`may_repeat`]); the slices are [`ready`]'s there.
const WINDOWS_WRITE_LIMIT: Duration = Duration::from_secs(30);

fn write_timeout(windows: bool) -> Duration {
    if windows { WINDOWS_WRITE_LIMIT } else { SLICE }
}

/// Whether a socket call that failed with `kind` may be made again. Winsock
/// calls a socket's state indeterminate after a send that ran into its
/// timeout: what was sent is not known, so sending the same bytes again can
/// put them on the wire twice. Such a write is not repeated there.
fn may_repeat(kind: ErrorKind, write: bool, windows: bool) -> bool {
    match kind {
        ErrorKind::Interrupted => true,
        ErrorKind::WouldBlock | ErrorKind::TimedOut => !(write && windows),
        _ => false,
    }
}

/// Waits up to `slice` until the socket can be written (or read). Windows
/// only: there the slices are waited here, so that no send runs into the
/// socket's timeout (and a read only when the peer is silent beyond it).
/// Elsewhere the socket's own timeouts are the slices.
#[cfg(windows)]
fn ready(s: &TcpStream, write: bool, slice: Duration) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock as ws;
    let mut fd = ws::WSAPOLLFD {
        fd: s.as_raw_socket() as ws::SOCKET,
        events: if write {
            ws::POLLWRNORM
        } else {
            ws::POLLRDNORM
        },
        revents: 0,
    };
    let ms = i32::try_from(slice.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: one descriptor, valid for the call; the socket is borrowed
    match unsafe { ws::WSAPoll(&mut fd, 1, ms) } {
        0 => Ok(false),
        // (an error or a hang-up counts: the call that follows says which)
        n if n > 0 => Ok(true),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(not(windows))]
fn ready(_: &TcpStream, _: bool, _: Duration) -> std::io::Result<bool> {
    Ok(true)
}

/// What setting a socket's timeout came to. macOS answers "invalid
/// argument" once the other side has closed the connection, although what it
/// sent is still to be read: that is no failure, or the answer would be lost
/// and the peer read as unreachable. The read or write that follows cannot
/// block then (it gives the rest, the end, or the real error).
#[doc(hidden)]
pub fn timeout_set(r: std::io::Result<()>) -> std::io::Result<()> {
    timeout_set_on(cfg!(target_vendor = "apple"), r)
}

fn timeout_set_on(apple: bool, r: std::io::Result<()>) -> std::io::Result<()> {
    /// EINVAL (a duration std itself refuses carries no code).
    const EINVAL: i32 = 22;
    match r {
        Err(e) if apple && e.raw_os_error() == Some(EINVAL) => Ok(()),
        r => r,
    }
}

// The rules above for a crate that runs sliced sockets of its own (the
// companion's relay): one copy, not a second one. Not part of the API.

/// Read slices of `slice`; writes sliced too, except on Windows
/// ([`write_timeout`]). Through [`timeout_set`].
#[doc(hidden)]
pub fn set_slices(s: &TcpStream, slice: Duration) -> std::io::Result<()> {
    let write = if cfg!(windows) {
        write_timeout(true)
    } else {
        slice
    };
    timeout_set(s.set_read_timeout(Some(slice)))?;
    timeout_set(s.set_write_timeout(Some(write)))
}

/// Before each read or write of a [`set_slices`] socket ([`ready`]).
#[doc(hidden)]
pub fn slice_ready(s: &TcpStream, write: bool, slice: Duration) -> std::io::Result<bool> {
    ready(s, write, slice)
}

/// Whether a failed read or write of such a socket may be made again.
#[doc(hidden)]
pub fn slice_again(kind: ErrorKind, write: bool) -> bool {
    may_repeat(kind, write, cfg!(windows))
}

/// A function each new connection's socket goes through (tests: the
/// fake's smallest buffers on this side too - a write/write deadlock then
/// shows on every system). None in the program.
static CONNECT_HOOK: std::sync::OnceLock<fn(&TcpStream)> = std::sync::OnceLock::new();

/// Sets [`CONNECT_HOOK`] (once a process; tests only - not part of the
/// crate's API: review 0.2.2 final, N-9).
#[doc(hidden)]
pub fn set_connect_hook(f: fn(&TcpStream)) {
    let _ = CONNECT_HOOK.set(f);
}

impl Conn {
    pub fn connect(addr: SocketAddr, ctl: &Ctl) -> Result<Conn> {
        guard::assert_worker();
        if ctl.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let limit = match ctl.remaining() {
            Some(left) if left.is_zero() => return Err(AdbError::Timeout),
            Some(left) => left.min(CONNECT_TIMEOUT),
            None => CONNECT_TIMEOUT,
        };
        let stream = TcpStream::connect_timeout(&addr, limit).map_err(|e| {
            // (a server that is gone may come back as another one)
            crate::link::note_server(addr);
            match e.kind() {
                ErrorKind::TimedOut | ErrorKind::WouldBlock => {
                    AdbError::NoServer(format!("{addr}: no answer"))
                }
                _ => AdbError::NoServer(format!("{addr}: {e}")),
            }
        })?;
        stream.set_nodelay(true).ok();
        if let Some(hook) = CONNECT_HOOK.get() {
            hook(&stream);
        }
        set_slices(&stream, SLICE).map_err(|e| AdbError::Io(e.to_string()))?;
        let mut c = Conn::new(stream, ctl.clone());
        c.peer = Some(addr);
        Ok(c)
    }

    fn new(stream: TcpStream, ctl: Ctl) -> Conn {
        let stream = Arc::new(stream);
        Conn {
            _hooks: shutdown_on_cancel(&stream, &ctl),
            stream,
            ctl,
            last: Instant::now(),
            answered: None,
            peer: None,
            touched: None,
            read_slice: Arc::new(AtomicU64::new(SLICE.as_millis() as u64)),
            noting: None,
            activity: None,
            busy: None,
            transfer: Arc::new(Mutex::new(None)),
        }
    }

    /// The server is alive (said at most every 250 ms per connection).
    fn alive(&mut self) {
        if let Some(addr) = self.answered
            && self.touched.is_none_or(|t| t.elapsed() >= SLICE)
        {
            self.touched = Some(Instant::now());
            crate::live::touch(addr);
        }
    }

    /// A second handle on the same connection (one thread reads, another
    /// writes), with its own limits.
    pub fn try_clone(&self, ctl: Ctl) -> Result<Conn> {
        let stream = self
            .stream
            .try_clone()
            .map_err(|e| AdbError::Io(e.to_string()))?;
        let mut c = Conn::new(stream, ctl);
        c.peer = self.peer;
        c.answered = self.answered;
        c.read_slice = self.read_slice.clone();
        c.noting = self.noting.clone();
        c.activity = self.activity.clone();
        c.busy = self.busy.clone();
        c.transfer = self.transfer.clone();
        let ctl = c.ctl.for_link(c.link_factor());
        c.set_ctl_raw(ctl);
        Ok(c)
    }

    /// Closes both directions (the other handle's reads end).
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    pub fn ctl(&self) -> &Ctl {
        &self.ctl
    }

    /// New limits for what follows (a stream opened with a short deadline
    /// that then carries a transfer).
    pub fn set_ctl(&mut self, ctl: Ctl) {
        // (the new hooks first: no moment without one)
        // (a stream to a phone on a slow link gets the link's longer times)
        let ctl = ctl.for_link(self.link_factor());
        let hooks = shutdown_on_cancel(&self.stream, &ctl);
        self._hooks = hooks;
        self.ctl = ctl;
        self.last = Instant::now();
    }

    /// An I/O error that a cancel caused (its hook shut the socket down)
    /// is the cancel.
    fn failed(&self, e: AdbError) -> AdbError {
        if self.ctl.is_cancelled() {
            AdbError::Cancelled
        } else {
            self.note_broken();
            e
        }
    }

    /// This stream leads to phone `serial`: if it breaks, the phone's link
    /// may have changed.
    pub(crate) fn note_for(&mut self, serial: &str) {
        self.noting = Some(serial.to_owned());
        self.activity = Some(crate::ctl::activity_cell(serial));
        self.busy = Some(crate::ctl::busy_cell(serial));
    }

    /// The factor of the link this stream leads over (1: none known).
    fn link_factor(&self) -> u32 {
        self.noting.as_deref().map_or(1, crate::ctl::link_factor)
    }

    fn set_ctl_raw(&mut self, ctl: Ctl) {
        let hooks = shutdown_on_cancel(&self.stream, &ctl);
        self._hooks = hooks;
        self.ctl = ctl;
    }

    /// The peer said something: no bulk write of this stream (or its
    /// clones) is unanswered any more.
    fn end_transfer(&self) {
        let mut t = self.transfer.lock().unwrap_or_else(|e| e.into_inner());
        *t = None;
    }

    fn moved(&self) {
        if let Some(a) = &self.activity {
            crate::ctl::mark_activity(a);
        }
    }

    fn note_broken(&self) {
        if let (Some(addr), Some(serial)) = (self.peer, &self.noting) {
            crate::link::note_serial(addr, serial);
        }
    }

    /// The read timeout this connection's socket has now.
    pub fn read_slice(&self) -> Duration {
        Duration::from_millis(self.read_slice.load(Ordering::Relaxed))
    }

    fn check(&self) -> Result<()> {
        if self.ctl.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if self.ctl.expired() {
            return Err(AdbError::Timeout);
        }
        if let Some(stall) = self.ctl.stall
            && self.last.elapsed() > stall
        {
            return Err(AdbError::Timeout);
        }
        Ok(())
    }

    /// Some bytes, or 0 at the end of the stream.
    pub fn read_some(&mut self, buf: &mut [u8]) -> Result<usize> {
        loop {
            self.check()?;
            // (a call with a deadline or a stall limit looks at it every
            // SLICE; one without waits longer: only a cancel ends it)
            let want = if self.ctl.deadline.is_none() && self.ctl.stall.is_none() {
                IDLE_SLICE
            } else {
                SLICE
            };
            if want != self.read_slice() {
                // (a failure keeps the slice that was: the loop wakes as before)
                if self.stream.set_read_timeout(Some(want)).is_ok() {
                    self.read_slice
                        .store(want.as_millis() as u64, Ordering::Relaxed);
                }
            }
            match ready(&self.stream, false, want) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => return Err(self.failed(AdbError::Io(e.to_string()))),
            }
            match (&*self.stream).read(buf) {
                Ok(n) => {
                    if n > 0 {
                        self.last = Instant::now();
                        self.end_transfer();
                        self.moved();
                        self.alive();
                        return Ok(n);
                    }
                    // (a socket shut down by a cancel reads as its end)
                    if self.ctl.is_cancelled() {
                        return Err(AdbError::Cancelled);
                    }
                    return Ok(0);
                }
                Err(e) if may_repeat(e.kind(), false, cfg!(windows)) => {}
                Err(e) => return Err(self.failed(AdbError::Io(e.to_string()))),
            }
        }
    }

    pub fn read_exact(&mut self, buf: &mut [u8]) -> Result<()> {
        let mut off = 0;
        while off < buf.len() {
            let n = self.read_some(&mut buf[off..])?;
            if n == 0 {
                self.note_broken();
                return Err(AdbError::Protocol("the connection ended early".into()));
            }
            off += n;
        }
        Ok(())
    }

    pub fn read_u32_le(&mut self) -> Result<u32> {
        let mut b = [0u8; 4];
        self.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    /// Everything up to the end of the stream, at most `max` bytes.
    pub fn read_to_end(&mut self, max: usize, what: &'static str) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = self.read_some(&mut buf)?;
            if n == 0 {
                return Ok(out);
            }
            if out.len() + n > max {
                return Err(AdbError::TooLarge(what));
            }
            out.extend_from_slice(&buf[..n]);
        }
    }

    pub fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        // (a bulk write is a transfer under way while it lasts, and counts
        // as activity when a chunk is through: the gap to the next chunk is
        // no silence. A half-open link still ends: the excuse is capped by
        // the heartbeat and the stall limit ends the transfer.)
        if let Some(cell) = &self.busy {
            let mut t = self.transfer.lock().unwrap_or_else(|e| e.into_inner());
            if buf.len() >= BULK {
                if t.is_none() {
                    *t = Some((crate::ctl::Busy::begin(cell), Instant::now()));
                }
            } else if t
                .as_ref()
                .is_some_and(|(_, since)| since.elapsed() > TRANSFER_MAX)
            {
                *t = None;
            }
        }
        let r = self.write_all_inner(buf);
        if buf.len() >= BULK
            && r.is_ok()
            && let Some(a) = &self.activity
        {
            crate::ctl::mark_activity(a);
        }
        r
    }

    fn write_all_inner(&mut self, mut buf: &[u8]) -> Result<()> {
        while !buf.is_empty() {
            self.check()?;
            match ready(&self.stream, true, SLICE) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => return Err(self.failed(AdbError::Io(e.to_string()))),
            }
            match (&*self.stream).write(buf) {
                Ok(0) => {
                    return Err(self.failed(AdbError::Io("the connection was closed".into())));
                }
                Ok(n) => {
                    buf = &buf[n..];
                    self.last = Instant::now();
                    // (no `moved()` here: a byte written into a half-open
                    // link proves nothing about the phone - the heartbeat's
                    // own ping would excuse itself; what comes back does,
                    // and a transfer under way is `ctl::Busy`)
                }
                Err(e) if may_repeat(e.kind(), true, cfg!(windows)) => {}
                Err(e) => return Err(self.failed(AdbError::Io(e.to_string()))),
            }
        }
        Ok(())
    }

    /// A smart-socket request: four hex digits of length, then the bytes.
    pub fn send_request(&mut self, req: &[u8]) -> Result<()> {
        if req.len() > MAX_REQUEST {
            return Err(AdbError::Refused("the request is too long".into()));
        }
        if req.contains(&0) {
            return Err(AdbError::Refused("a NUL byte in the request".into()));
        }
        let mut msg = format!("{:04x}", req.len()).into_bytes();
        msg.extend_from_slice(req);
        self.write_all(&msg)
    }

    /// `OKAY`, or the `FAIL` text as an error.
    pub fn read_status(&mut self) -> Result<()> {
        let mut id = [0u8; 4];
        self.read_exact(&mut id)?;
        if matches!(&id, b"OKAY" | b"FAIL") && self.answered.is_none() {
            self.answered = self.peer;
            self.touched = None;
            self.alive();
        }
        match &id {
            b"OKAY" => Ok(()),
            b"FAIL" => {
                let msg = self.read_hex_block(64 * 1024, "a FAIL text")?;
                Err(AdbError::Fail(text::show_bytes(&msg, 300)))
            }
            _ => Err(AdbError::Protocol("neither OKAY nor FAIL".into())),
        }
    }

    /// A block prefixed by four hex digits of length.
    pub fn read_hex_block(&mut self, max: usize, what: &'static str) -> Result<Vec<u8>> {
        let mut hex = [0u8; 4];
        self.read_exact(&mut hex)?;
        let len = parse_hex4(&hex)?;
        if len > max {
            return Err(AdbError::TooLarge(what));
        }
        let mut buf = vec![0u8; len];
        self.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Like [`Conn::read_hex_block`], but `None` at a clean end of the stream.
    pub fn read_hex_block_or_end(
        &mut self,
        max: usize,
        what: &'static str,
    ) -> Result<Option<Vec<u8>>> {
        let mut hex = [0u8; 4];
        let n = self.read_some(&mut hex)?;
        if n == 0 {
            return Ok(None);
        }
        self.read_exact(&mut hex[n..])?;
        let len = parse_hex4(&hex)?;
        if len > max {
            return Err(AdbError::TooLarge(what));
        }
        let mut buf = vec![0u8; len];
        self.read_exact(&mut buf)?;
        Ok(Some(buf))
    }

    /// Ends our sending side (the peer sees the end of its input).
    pub fn shutdown_write(&self) {
        let _ = self.stream.shutdown(Shutdown::Write);
    }
}

/// Exactly four hex digits.
pub fn parse_hex4(b: &[u8; 4]) -> Result<usize> {
    let mut v = 0usize;
    for &c in b {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return Err(AdbError::Protocol("a length that is not hex".into())),
        };
        v = v * 16 + d as usize;
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctl::{Cancel, Scope, with_scope};
    use std::net::TcpListener;

    /// A server that accepts one connection and says nothing; the test gets
    /// the server's side to watch.
    fn silent() -> (SocketAddr, std::thread::JoinHandle<TcpStream>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        (addr, std::thread::spawn(move || l.accept().unwrap().0))
    }

    #[test]
    fn a_timeout_refused_after_the_peer_closed_is_no_failure_on_apple() {
        let refused = || Err(std::io::Error::from_raw_os_error(22));
        assert!(timeout_set_on(true, refused()).is_ok());
        assert!(timeout_set_on(false, refused()).is_err());
        // any other error, and std's own refusal of a zero duration, stay
        for apple in [true, false] {
            assert!(timeout_set_on(apple, Ok(())).is_ok());
            assert!(timeout_set_on(apple, Err(std::io::Error::from_raw_os_error(9))).is_err());
            let zero = std::io::Error::from(ErrorKind::InvalidInput);
            assert!(timeout_set_on(apple, Err(zero)).is_err());
        }
    }

    #[test]
    fn a_timed_out_send_is_not_repeated_on_windows() {
        use ErrorKind::{BrokenPipe, Interrupted, TimedOut, WouldBlock};
        for kind in [TimedOut, WouldBlock] {
            assert!(!may_repeat(kind, true, true));
            assert!(may_repeat(kind, true, false));
            assert!(may_repeat(kind, false, true));
        }
        assert!(may_repeat(Interrupted, true, true));
        assert!(!may_repeat(BrokenPipe, false, false));
        assert_eq!(write_timeout(false), SLICE);
        assert!(write_timeout(true) > SLICE);
    }

    /// A peer that takes nothing: the write ends at the call's deadline
    /// (the slices are waited, on every system), with nothing sent twice.
    #[test]
    fn a_write_to_a_peer_that_reads_nothing_ends_at_the_deadline() {
        let (addr, server) = silent();
        let mut c = Conn::connect(addr, &Ctl::timeout(Duration::from_millis(800))).unwrap();
        let _peer = server.join().unwrap();
        let t = Instant::now();
        // (how much a system buffers is its own affair - Windows' loopback
        // takes a whole 32 MB send at once, CI run 52741574184 - so more is
        // written until a write fails: that must be the deadline)
        let piece = vec![0u8; 1 << 20];
        let r = loop {
            if let Err(e) = c.write_all(&piece) {
                break e;
            }
            assert!(t.elapsed() < Duration::from_secs(5), "no deadline");
        };
        assert!(matches!(r, AdbError::Timeout), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    /// R4 chaos flake: what this side writes is not the phone's sign of
    /// life (the heartbeat's own ping, written into a half-open link,
    /// excused its own silence); what the phone sends is.
    #[test]
    fn only_what_comes_from_the_phone_marks_the_link_alive() {
        let (addr, server) = silent();
        let mut c = Conn::connect(addr, &Ctl::timeout(Duration::from_secs(5))).unwrap();
        let mut peer = server.join().unwrap();
        c.note_for("192.168.77.1:5555");
        c.write_all(b"ping").unwrap();
        assert!(crate::ctl::since_activity("192.168.77.1:5555").is_none());
        std::io::Write::write_all(&mut peer, b"pong").unwrap();
        let mut b = [0u8; 4];
        c.read_some(&mut b).unwrap();
        assert!(crate::ctl::since_activity("192.168.77.1:5555").is_some());
    }

    /// A cancel ends a blocked read at once (the socket is shut down: the
    /// peer sees the end at once), and it reads as the cancel, not an end.
    #[test]
    fn a_cancel_shuts_the_socket_down() {
        let (addr, server) = silent();
        let cancel = Cancel::new();
        let mut c = Conn::connect(addr, &Ctl::until_cancelled().with_cancel(&cancel)).unwrap();
        let mut peer = server.join().unwrap();
        let reader = std::thread::spawn(move || {
            let mut b = [0u8; 4];
            c.read_some(&mut b)
        });
        std::thread::sleep(Duration::from_millis(50));
        cancel.cancel();
        let t = Instant::now();
        assert!(matches!(reader.join().unwrap(), Err(AdbError::Cancelled)));
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut b = [0u8; 1];
        assert_eq!(peer.read(&mut b).unwrap(), 0, "the peer sees the end");
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    /// A read of a call with no deadline wakes rarely (IDLE_SLICE), and a
    /// cancel still ends it at once; one with a deadline keeps SLICE.
    #[test]
    fn an_idle_read_wakes_rarely_and_a_cancel_is_still_at_once() {
        let (addr, server) = silent();
        let cancel = Cancel::new();
        let mut c = Conn::connect(addr, &Ctl::until_cancelled().with_cancel(&cancel)).unwrap();
        let _peer = server.join().unwrap();
        let reader = std::thread::spawn(move || {
            let mut b = [0u8; 4];
            let r = c.read_some(&mut b);
            (r, c.read_slice())
        });
        std::thread::sleep(Duration::from_millis(600));
        cancel.cancel();
        let t = Instant::now();
        let (r, slice) = reader.join().unwrap();
        assert!(matches!(r, Err(AdbError::Cancelled)));
        assert_eq!(slice, IDLE_SLICE);
        // (a cancel's hook shuts the socket: at once; where that does not
        // wake a read, within one SLICE)
        let limit = if cfg!(windows) { 700 } else { 200 };
        assert!(
            t.elapsed() < Duration::from_millis(limit),
            "{:?}",
            t.elapsed()
        );
        let (addr, server) = silent();
        let mut c = Conn::connect(addr, &Ctl::timeout(Duration::from_millis(400))).unwrap();
        let _peer = server.join().unwrap();
        let t = Instant::now();
        let mut b = [0u8; 4];
        assert!(matches!(c.read_some(&mut b), Err(AdbError::Timeout)));
        assert_eq!(c.read_slice(), SLICE);
        assert!(
            t.elapsed() < Duration::from_millis(900),
            "{:?}",
            t.elapsed()
        );
    }

    /// The read timeout belongs to the socket: a clone with a deadline
    /// still notices it within a SLICE after another clone put the socket
    /// to IDLE_SLICE (review F6). Not on Windows: there IDLE_SLICE is SLICE,
    /// so the case cannot arise, and two threads waiting in recv on one
    /// socket with SO_RCVTIMEO leave it in a state Winsock calls
    /// indeterminate after a timeout.
    #[cfg(not(windows))]
    #[test]
    fn a_clone_with_a_deadline_is_not_late_after_an_idle_clone() {
        let (addr, server) = silent();
        let cancel = Cancel::new();
        let mut idle = Conn::connect(addr, &Ctl::until_cancelled().with_cancel(&cancel)).unwrap();
        let _peer = server.join().unwrap();
        let mut timed = idle
            .try_clone(Ctl::timeout(Duration::from_millis(400)))
            .unwrap();
        let reader = std::thread::spawn(move || {
            let mut b = [0u8; 4];
            let r = idle.read_some(&mut b);
            (r, idle.read_slice())
        });
        std::thread::sleep(Duration::from_millis(300));
        // (the idle clone's read set the socket to IDLE_SLICE; the clone
        // that shares it sees that)
        assert_eq!(timed.read_slice(), IDLE_SLICE);
        let t = Instant::now();
        let mut b = [0u8; 4];
        assert!(matches!(timed.read_some(&mut b), Err(AdbError::Timeout)));
        assert!(
            t.elapsed() < Duration::from_millis(900),
            "{:?}",
            t.elapsed()
        );
        // (no assertion on the slice now: the idle clone's reader may wake
        // in between and put the shared socket back to IDLE_SLICE - seen on
        // macOS; the guarantee is the bounded wait above)
        cancel.cancel();
        assert!(matches!(reader.join().unwrap().0, Err(AdbError::Cancelled)));
    }

    /// The job's scope reaches a connection made inside it; a connection
    /// dropped before the cancel leaves no hook behind.
    #[test]
    fn the_scope_cancel_reaches_the_connection() {
        let job = Cancel::new();
        let (addr, server) = silent();
        let scope = Scope {
            cancel: job.clone(),
            deadline: None,
        };
        let mut c = with_scope(scope.clone(), || {
            Conn::connect(addr, &Ctl::timeout(Duration::from_secs(30))).unwrap()
        });
        let _peer = server.join().unwrap();
        assert_eq!(job.pending_hooks(), 1);
        let (addr2, server2) = silent();
        let other = with_scope(scope, || {
            Conn::connect(addr2, &Ctl::until_cancelled()).unwrap()
        });
        let _peer2 = server2.join().unwrap();
        assert_eq!(job.pending_hooks(), 2);
        drop(other);
        assert_eq!(job.pending_hooks(), 1);
        // a new Ctl moves the hook
        let mine = Cancel::new();
        c.set_ctl(Ctl::until_cancelled().with_cancel(&mine));
        assert_eq!(job.pending_hooks(), 0);
        assert_eq!(mine.pending_hooks(), 1);
        let t = std::thread::spawn(move || {
            let mut b = [0u8; 4];
            c.read_some(&mut b)
        });
        std::thread::sleep(Duration::from_millis(50));
        mine.cancel();
        assert!(matches!(t.join().unwrap(), Err(AdbError::Cancelled)));
    }

    /// Cancelled before the connect: nothing is opened.
    #[test]
    fn cancelled_scope_refuses_to_connect() {
        let job = Cancel::new();
        job.cancel();
        let r = with_scope(
            Scope {
                cancel: job,
                deadline: None,
            },
            || {
                Conn::connect(
                    "127.0.0.1:9".parse().unwrap(),
                    &Ctl::timeout(Duration::from_secs(1)),
                )
            },
        );
        assert!(matches!(r, Err(AdbError::Cancelled)));
    }

    #[test]
    fn hex4() {
        assert_eq!(parse_hex4(b"001f").unwrap(), 31);
        assert_eq!(parse_hex4(b"FFFF").unwrap(), 65535);
        assert!(parse_hex4(b"00 1").is_err());
        assert!(parse_hex4(b"+001").is_err());
    }
}
