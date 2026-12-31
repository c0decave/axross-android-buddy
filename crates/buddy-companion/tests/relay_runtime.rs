//! The relay's runtime with real sockets: the computer's host and the
//! phone's half (the same runtime, in the phone's role) over an in-memory
//! carrier, a fake adbd on loopback behind the phone, and a client standing
//! for the adb server in front of the computer. Flow control with a stalled
//! adbd, many streams, a reset in the middle, the carrier cut without a
//! FIN, every end reason, a hostile companion. No adb server and no adb
//! binary is ever started.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use buddy_companion::relay::codec::{self, First, Frame, RstCode};
use buddy_companion::relay::enable::Agreed;
use buddy_companion::relay::end::{Auto, EndCause, EndReason, Reconnect};
use buddy_companion::relay::host::{
    Carrier, Clock, Connector, DRAIN, HostConfig, HostEvent, OnCnxn, RelayEnd, RelayHost,
    StreamEnd, memory, real_clock,
};
use buddy_companion::relay::listener::Accepted;
#[cfg(unix)]
use buddy_companion::relay::listener::Listener;
use buddy_companion::relay::mux::MuxError;
use buddy_companion::relay::peer::Checked;
#[cfg(unix)]
use buddy_companion::relay::peer::PeerPolicy;
use buddy_companion::relay::sock;
use crossbeam_channel::{Sender, unbounded};

const SEC: Duration = Duration::from_secs(1);

fn bytes(n: usize, salt: usize) -> Vec<u8> {
    (0..n)
        .map(|i| (i.wrapping_mul(31).wrapping_add(salt * 17) / 3) as u8)
        .collect()
}

/// How a fake adbd connection ended, as it saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Saw {
    Eof,
    Reset,
}

#[derive(Clone)]
// (the two that hold buffers back are used by the Unix tests of the buffers)
#[cfg_attr(not(unix), allow(dead_code))]
enum Adbd {
    /// Writes back what it reads.
    Echo,
    /// Takes nothing until released.
    Stall(Arc<AtomicBool>),
    /// Reads `n` bytes, then resets the connection.
    ResetAfter(usize),
    /// Reads everything and counts it.
    Count,
    /// Takes this many bytes, then nothing more.
    StallAfter(usize),
    /// Writes as fast as it is taken; `received` counts what went out.
    Produce,
}

struct FakeAdbd {
    addr: SocketAddr,
    received: Arc<AtomicU64>,
    ended: Arc<Mutex<Vec<Saw>>>,
}

fn fake_adbd(kind: Adbd) -> FakeAdbd {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    if matches!(kind, Adbd::StallAfter(_)) {
        sock::limit_listener(&l);
    }
    let received = Arc::new(AtomicU64::new(0));
    let ended = Arc::new(Mutex::new(Vec::new()));
    let (r2, e2) = (received.clone(), ended.clone());
    thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { return };
            let (kind, received, ended) = (kind.clone(), r2.clone(), e2.clone());
            thread::spawn(move || {
                let mut buf = vec![0u8; 8192];
                let mut total = 0usize;
                if let Adbd::Produce = kind {
                    // (its own buffers small: what is held is the relay's)
                    sock::limit_buffers(&c, 1);
                    let chunk = vec![5u8; 8192];
                    while let Ok(n) = c.write(&chunk) {
                        received.fetch_add(n as u64, Ordering::SeqCst);
                    }
                    return;
                }
                if let Adbd::Stall(go) = &kind {
                    while !go.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(20));
                    }
                }
                loop {
                    if let Adbd::StallAfter(limit) = kind
                        && total >= limit
                    {
                        // (the socket stays open and is not read again)
                        loop {
                            thread::sleep(Duration::from_secs(60));
                        }
                    }
                    match c.read(&mut buf) {
                        Ok(0) => {
                            ended.lock().unwrap().push(Saw::Eof);
                            let _ = c.shutdown(Shutdown::Write);
                            return;
                        }
                        Ok(n) => {
                            total += n;
                            received.fetch_add(n as u64, Ordering::SeqCst);
                            if matches!(kind, Adbd::Echo) && c.write_all(&buf[..n]).is_err() {
                                ended.lock().unwrap().push(Saw::Reset);
                                return;
                            }
                            if let Adbd::ResetAfter(limit) = kind
                                && total >= limit
                            {
                                sock::abort(&c);
                                return;
                            }
                        }
                        Err(_) => {
                            ended.lock().unwrap().push(Saw::Reset);
                            return;
                        }
                    }
                }
            });
        }
    });
    FakeAdbd {
        addr,
        received,
        ended,
    }
}

/// A carrier that can lose what is sent through it (a half-open link).
struct Lossy {
    inner: Arc<memory::MemoryCarrier>,
    lose_sends: AtomicBool,
}

impl Carrier for Lossy {
    fn send(&self, frame: &[u8]) -> std::io::Result<()> {
        if self.lose_sends.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.inner.send(frame)
    }
    fn recv(&self) -> std::io::Result<Vec<u8>> {
        self.inner.recv()
    }
    fn close(&self) {
        self.inner.close()
    }
}

fn agreed(window: u32) -> Agreed {
    Agreed {
        max_streams: 4,
        silence: Duration::from_secs(10),
        window,
    }
}

fn to_adbd(addr: SocketAddr, first: First) -> Connector {
    Box::new(move |_port| {
        TcpStream::connect_timeout(&addr, Duration::from_secs(2))
            .map(|s| (s, first))
            .map_err(|e| (RstCode::Refused, e.to_string()))
    })
}

struct Rig {
    host: RelayHost,
    phone: RelayHost,
    accept: Sender<Accepted>,
    adbd: FakeAdbd,
    events: Vec<HostEvent>,
    lossy: Arc<Lossy>,
}

impl Rig {
    fn new(window: u32, kind: Adbd) -> Rig {
        let adbd = fake_adbd(kind);
        let connector = to_adbd(adbd.addr, First::Auth);
        Rig::with(window, adbd, connector, OnCnxn::Refuse)
    }

    fn with(window: u32, adbd: FakeAdbd, connector: Connector, on_cnxn: OnCnxn) -> Rig {
        let (a, b) = memory::pair();
        let lossy = Arc::new(Lossy {
            inner: a,
            lose_sends: AtomicBool::new(false),
        });
        let (tx, rx) = unbounded();
        let host = RelayHost::computer(
            lossy.clone(),
            HostConfig {
                agreed: agreed(window),
                adbd_port: 5555,
                on_cnxn,
                gate: None,
            },
            rx,
        );
        let phone = RelayHost::phone(b, agreed(window), connector);
        Rig {
            host,
            phone,
            accept: tx,
            adbd,
            events: vec![],
            lossy,
        }
    }

    /// The adb server connects: the client end.
    fn connect(&self) -> TcpStream {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, peer) = l.accept().unwrap();
        self.accept
            .send(Accepted {
                stream: s,
                peer,
                checked: Checked::Unchecked("test"),
            })
            .unwrap();
        c
    }

    /// Waits for an event of the computer's host.
    fn wait_for(
        &mut self,
        what: &str,
        f: impl Fn(&HostEvent) -> bool,
        within: Duration,
    ) -> HostEvent {
        let end = Instant::now() + within;
        loop {
            if let Some(e) = self.events.iter().find(|e| f(e)) {
                return e.clone();
            }
            let left = end.saturating_duration_since(Instant::now());
            match self
                .host
                .events()
                .recv_timeout(left.max(Duration::from_millis(1)))
            {
                Ok(e) => self.events.push(e),
                Err(_) => panic!("no event: {what}; seen {:?}", self.events),
            }
        }
    }
}

fn read_all(mut c: TcpStream, n: usize) -> std::io::Result<Vec<u8>> {
    c.set_read_timeout(Some(30 * SEC)).unwrap();
    let mut v = vec![0u8; n];
    c.read_exact(&mut v)?;
    Ok(v)
}

/// The next read of a client whose connection the relay ended: a reset,
/// never a clean end of file. (macOS refuses the timeout on a socket that is
/// reset already - [`buddy_adb::conn::timeout_set`]; the read then does not
/// block, and a clean end still fails.)
fn expect_reset(c: &mut TcpStream) {
    buddy_adb::conn::timeout_set(c.set_read_timeout(Some(10 * SEC))).unwrap();
    let mut b = [0u8; 4096];
    loop {
        match c.read(&mut b) {
            Ok(0) => {
                panic!("a clean end of file: the adb server would take it for a finished transfer")
            }
            Ok(_) => continue,
            Err(e) => {
                assert!(
                    matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                    ),
                    "{e:?}"
                );
                return;
            }
        }
    }
}

#[test]
fn bytes_go_through_both_ways_and_memory_stays_bounded() {
    let w = 65536;
    let mut rig = Rig::new(w, Adbd::Echo);
    let c = rig.connect();
    let e = rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    assert_eq!(
        e,
        HostEvent::Opened {
            sid: 1,
            first: First::Auth
        }
    );
    let data = bytes(3 << 20, 1);
    let reader = {
        let c = c.try_clone().unwrap();
        let n = data.len();
        thread::spawn(move || read_all(c, n))
    };
    let mut wr = c.try_clone().unwrap();
    let d2 = data.clone();
    let writer = thread::spawn(move || wr.write_all(&d2));
    let mut worst = 0;
    while !reader.is_finished() {
        worst = worst.max(rig.host.held_cost()).max(rig.phone.held_cost());
        thread::sleep(Duration::from_millis(2));
    }
    writer.join().unwrap().unwrap();
    assert_eq!(reader.join().unwrap().unwrap(), data);
    assert!(
        worst <= 8 * w as u64,
        "held {worst} above 4 streams * window * 2"
    );
    let st = rig.host.stats();
    assert!(st.data_out >= data.len() as u64 && st.data_in >= data.len() as u64);
    // a clean end: FIN both ways, no reset anywhere
    c.shutdown(Shutdown::Write).unwrap();
    rig.wait_for(
        "done",
        |e| {
            matches!(
                e,
                HostEvent::StreamEnded {
                    how: StreamEnd::Done,
                    ..
                }
            )
        },
        5 * SEC,
    );
    assert_eq!(rig.adbd.ended.lock().unwrap().as_slice(), [Saw::Eof]);
}

#[test]
fn the_end_of_a_transfer_arrives_although_the_relay_has_closed_already() {
    let mut rig = Rig::new(65536, Adbd::Echo);
    let mut c = rig.connect();
    let data = bytes(1 << 20, 7);
    let mut w = c.try_clone().unwrap();
    let d2 = data.clone();
    let t = thread::spawn(move || {
        w.write_all(&d2).unwrap();
        w.shutdown(Shutdown::Write).unwrap();
    });
    c.set_read_timeout(Some(30 * SEC)).unwrap();
    // all but the last 16 KiB; those wait in the kernel while the stream ends
    let mut got = vec![0u8; data.len() - 16384];
    c.read_exact(&mut got).unwrap();
    t.join().unwrap();
    rig.wait_for(
        "done",
        |e| {
            matches!(
                e,
                HostEvent::StreamEnded {
                    how: StreamEnd::Done,
                    ..
                }
            )
        },
        10 * SEC,
    );
    // (the relay's threads let go of their handles within one slice)
    thread::sleep(Duration::from_millis(500));
    // no reset: every byte, then a clean end
    c.read_to_end(&mut got).unwrap();
    assert_eq!(got, data);
}

#[test]
fn a_stalled_adbd_holds_the_sender_back_and_nothing_is_lost() {
    let w = 16384;
    let go = Arc::new(AtomicBool::new(false));
    let mut rig = Rig::new(w, Adbd::Stall(go.clone()));
    let mut c = rig.connect();
    rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    // the adb server writes as much as it can for 1.5 s: the socket buffers and one
    // window absorb a few MiB, then the write blocks (TCP backpressure all the way).
    // Non-blocking writes, never a write timeout: a send that runs into its timeout
    // on Windows may have put its bytes on the wire all the same, and they would
    // be sent twice and counted once.
    c.set_nonblocking(true).unwrap();
    let chunk = bytes(64 * 1024, 2);
    let mut written = 0usize;
    let mut off = 0;
    let start = Instant::now();
    let mut worst = 0;
    while start.elapsed() < Duration::from_millis(1500) && written < (128 << 20) {
        match c.write(&chunk[off..]) {
            Ok(n) => {
                written += n;
                off = (off + n) % chunk.len();
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                worst = worst.max(rig.host.held_cost()).max(rig.phone.held_cost());
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("{e}"),
        }
    }
    c.set_nonblocking(false).unwrap();
    assert!(
        written < (64 << 20),
        "the sender was never held back ({written} bytes taken)"
    );
    assert!(worst <= 8 * w as u64);
    // adbd wakes up: every byte the adb server was allowed to write arrives
    go.store(true, Ordering::SeqCst);
    c.shutdown(Shutdown::Write).unwrap();
    let end = Instant::now() + 30 * SEC;
    while rig.adbd.received.load(Ordering::SeqCst) < written as u64 {
        assert!(
            Instant::now() < end,
            "{} of {written}",
            rig.adbd.received.load(Ordering::SeqCst)
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rig.adbd.received.load(Ordering::SeqCst), written as u64);
}

#[test]
fn eight_connections_at_once_four_live_and_the_rest_wait() {
    let mut rig = Rig::new(65536, Adbd::Echo);
    let mut clients = vec![];
    for _ in 0..8 {
        clients.push(rig.connect());
    }
    let mut jobs = vec![];
    for (i, c) in clients.into_iter().enumerate() {
        let data = bytes(150_000 + i * 1000, i + 10);
        jobs.push(thread::spawn(move || {
            let mut w = c.try_clone().unwrap();
            let d2 = data.clone();
            let t = thread::spawn(move || {
                w.write_all(&d2).unwrap();
                w.shutdown(Shutdown::Write).unwrap();
            });
            let mut c = c;
            c.set_read_timeout(Some(30 * SEC)).unwrap();
            let mut got = vec![];
            let end = c.read_to_end(&mut got).map(|_| ());
            let sent = t.join().is_ok();
            (i, end, sent, got.len(), data.len(), got == data)
        }));
    }
    let mut max_live = 0;
    while jobs.iter().any(|j| !j.is_finished()) {
        max_live = max_live.max(rig.host.live_streams());
        thread::sleep(Duration::from_millis(2));
    }
    for j in jobs {
        let (i, end, sent, got, of, same) = j.join().unwrap();
        // (a reset here: how much had arrived, and what both halves say why)
        assert!(
            end.is_ok() && sent && same,
            "client {i}: {end:?} after {got} of {of} bytes, all sent: {sent}; \
             computer: {:?} {:?}; phone: {:?}",
            rig.events,
            rig.host.events().try_iter().collect::<Vec<_>>(),
            rig.phone.events().try_iter().collect::<Vec<_>>()
        );
    }
    assert!(max_live <= 4, "{max_live} streams live at once");
    let mut opened = 0;
    while let Ok(e) = rig.host.events().recv_timeout(Duration::from_millis(200)) {
        rig.events.push(e);
    }
    for e in &rig.events {
        if matches!(e, HostEvent::Opened { .. }) {
            opened += 1;
        }
    }
    assert_eq!(opened, 8);
}

#[test]
fn adbd_resetting_in_the_middle_is_a_reset_for_the_adb_server_and_the_session_goes_on() {
    let mut rig = Rig::new(65536, Adbd::ResetAfter(100_000));
    let mut c = rig.connect();
    rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    let data = bytes(1 << 20, 3);
    let mut c2 = c.try_clone().unwrap();
    let t = thread::spawn(move || {
        let _ = c2.write_all(&data);
    });
    expect_reset(&mut c);
    let e = rig.wait_for(
        "ended",
        |e| matches!(e, HostEvent::StreamEnded { .. }),
        5 * SEC,
    );
    assert!(
        matches!(
            e,
            HostEvent::StreamEnded {
                how: StreamEnd::PeerReset { .. },
                ..
            }
        ),
        "{e:?}"
    );
    t.join().unwrap();
    // the session is alive: a new connection opens a new stream (the id is new)
    let _c = rig.connect();
    let e = rig.wait_for(
        "second",
        |e| matches!(e, HostEvent::Opened { sid: 2, .. }),
        5 * SEC,
    );
    assert_eq!(
        e,
        HostEvent::Opened {
            sid: 2,
            first: First::Auth
        }
    );
    assert!(rig.host.is_running() && rig.phone.is_running());
}

#[test]
fn the_adb_server_resetting_reaches_adbd_as_a_reset() {
    let mut rig = Rig::new(65536, Adbd::Count);
    let c = rig.connect();
    rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    (&c).write_all(&bytes(50_000, 4)).unwrap();
    let end = Instant::now() + 10 * SEC;
    while rig.adbd.received.load(Ordering::SeqCst) < 50_000 {
        assert!(Instant::now() < end, "the bytes never arrived");
        thread::sleep(Duration::from_millis(5));
    }
    sock::abort(&c);
    drop(c);
    let end = Instant::now() + 5 * SEC;
    loop {
        if let Some(s) = rig.adbd.ended.lock().unwrap().first() {
            assert_eq!(*s, Saw::Reset, "adbd must see a reset, not a clean end");
            break;
        }
        assert!(Instant::now() < end, "adbd never saw the end");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_carrier_that_ends_without_fin_is_a_reset_and_may_be_retried() {
    let mut rig = Rig::new(65536, Adbd::Count);
    let mut c = rig.connect();
    rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    (&c).write_all(&bytes(10_000, 5)).unwrap();
    // the app is killed: the carrier's stream closes, no frame
    rig.lossy.close();
    expect_reset(&mut c);
    let e = rig.wait_for("end", |e| matches!(e, HostEvent::Ended(_)), 5 * SEC);
    let HostEvent::Ended(RelayEnd { cause, .. }) = e else {
        unreachable!()
    };
    assert_eq!(cause, EndCause::TransportEnded);
    let mut r = Reconnect::new();
    r.ended(&cause, Duration::from_secs(1));
    assert!(r.may_auto_connect());
}

#[test]
fn every_end_reason_the_phone_gives_and_the_rule_about_reconnecting() {
    for reason in EndReason::ALL {
        let mut rig = Rig::new(65536, Adbd::Count);
        let mut c = rig.connect();
        rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
        rig.phone.stop_with(reason);
        // (the phone then tells the session layer: session.closing relay_<reason>)
        rig.host.note_closing(&format!("relay_{}", reason.word()));
        expect_reset(&mut c);
        let e = rig.wait_for("end", |e| matches!(e, HostEvent::Ended(_)), 5 * SEC);
        let HostEvent::Ended(RelayEnd { cause, .. }) = e else {
            unreachable!()
        };
        assert_eq!(cause, EndCause::Phone(reason), "{reason:?}");
        let mut r = Reconnect::new();
        r.ended(&cause, Duration::from_secs(30));
        let must_wait = matches!(
            reason,
            EndReason::StoppedByUser | EndReason::SwitchedOff | EndReason::Forgotten
        );
        assert_eq!(r.may_auto_connect(), !must_wait, "{reason:?}");
        if must_wait {
            // however long we wait and however often the carrier or timers fail: held
            assert_eq!(r.next_delay(), None);
            r.ended(&EndCause::TransportEnded, Duration::from_secs(0));
            assert!(!r.may_auto_connect());
            r.user_acted();
            assert!(r.may_auto_connect());
        }
    }
}

#[test]
fn the_reason_comes_from_the_streams_text_without_the_closing_event_too() {
    let mut rig = Rig::new(65536, Adbd::Count);
    let c = rig.connect();
    rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    rig.phone.stop_with(EndReason::StoppedByUser);
    drop(c);
    let e = rig.wait_for("end", |e| matches!(e, HostEvent::Ended(_)), 5 * SEC);
    let HostEvent::Ended(RelayEnd { cause, .. }) = e else {
        unreachable!()
    };
    assert_eq!(cause, EndCause::Phone(EndReason::StoppedByUser));
    // an unknown reason of a newer phone is a plain shutdown
    let (a, b) = memory::pair();
    let (_tx, rx) = unbounded();
    let host = RelayHost::computer(
        a,
        HostConfig {
            agreed: agreed(65536),
            adbd_port: 5555,
            on_cnxn: OnCnxn::Refuse,
            gate: None,
        },
        rx,
    );
    let _ = b;
    host.note_closing("relay_from_the_future");
    drop(host);
}

#[test]
fn an_adbd_without_authentication_is_refused_unless_told_to_warn() {
    let adbd = fake_adbd(Adbd::Count);
    let addr = adbd.addr;
    let mut rig = Rig::with(65536, adbd, to_adbd(addr, First::Cnxn), OnCnxn::Refuse);
    let mut c = rig.connect();
    expect_reset(&mut c);
    let e = rig.wait_for(
        "ended",
        |e| matches!(e, HostEvent::StreamEnded { .. }),
        5 * SEC,
    );
    assert!(
        matches!(
            e,
            HostEvent::StreamEnded {
                how: StreamEnd::Reset(_),
                ..
            }
        ),
        "{e:?}"
    );
    assert!(rig.host.is_running());
    // warn: the stream opens and says CNXN
    let adbd = fake_adbd(Adbd::Count);
    let addr = adbd.addr;
    let mut rig = Rig::with(65536, adbd, to_adbd(addr, First::Cnxn), OnCnxn::Warn);
    let _c = rig.connect();
    let e = rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    assert_eq!(
        e,
        HostEvent::Opened {
            sid: 1,
            first: First::Cnxn
        }
    );
}

#[test]
fn a_refused_connect_is_a_reset_and_the_next_open_waits() {
    let connector: Connector = Box::new(|_| Err((RstCode::Refused, "connection refused".into())));
    let adbd = fake_adbd(Adbd::Count);
    let mut rig = Rig::with(65536, adbd, connector, OnCnxn::Refuse);
    // (read before the refusal can happen: what follows is never shorter
    // than the hold, however slow this thread is)
    let t0 = Instant::now();
    let mut c = rig.connect();
    expect_reset(&mut c);
    rig.wait_for(
        "refused",
        |e| {
            matches!(
                e,
                HostEvent::StreamEnded {
                    how: StreamEnd::PeerReset {
                        code: RstCode::Refused,
                        ..
                    },
                    ..
                }
            )
        },
        5 * SEC,
    );
    let mut c2 = rig.connect();
    expect_reset(&mut c2);
    rig.wait_for(
        "second refused",
        |e| matches!(e, HostEvent::StreamEnded { sid: 2, .. }),
        8 * SEC,
    );
    assert!(
        t0.elapsed() >= Duration::from_millis(1800),
        "the second OPEN did not wait: {:?}",
        t0.elapsed()
    );
}

/// The computer's host against a hand-driven peer: what a hostile companion can try.
struct Evil {
    host: RelayHost,
    peer: Arc<memory::MemoryCarrier>,
    client: TcpStream,
    events: Vec<HostEvent>,
    tx: Sender<Accepted>,
}

impl Evil {
    fn new(window: u32) -> Evil {
        Evil::with_clock(window, real_clock())
    }

    fn with_clock(window: u32, clock: Clock) -> Evil {
        let (a, b) = memory::pair();
        let (tx, rx) = unbounded();
        let host = RelayHost::computer_with_clock(
            a,
            HostConfig {
                agreed: agreed(window),
                adbd_port: 5555,
                on_cnxn: OnCnxn::Refuse,
                gate: None,
            },
            rx,
            clock,
        );
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, peer) = l.accept().unwrap();
        tx.send(Accepted {
            stream: s,
            peer,
            checked: Checked::Unchecked("test"),
        })
        .unwrap();
        // (the computer asks to open sid 1)
        let first = b.recv().unwrap();
        assert!(
            matches!(codec::decode(&first), Ok(Frame::Open { sid: 1, port: 5555, credit }) if credit == window)
        );
        Evil {
            tx,
            host,
            peer: b,
            client,
            events: vec![],
        }
    }

    /// Another connection of the adb server.
    fn connect(&self) -> TcpStream {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, peer) = l.accept().unwrap();
        self.tx
            .send(Accepted {
                stream: s,
                peer,
                checked: Checked::Unchecked("test"),
            })
            .unwrap();
        c
    }

    fn send(&self, f: &Frame) {
        self.peer.send(&codec::encode(f)).unwrap();
    }

    fn opened(&self, credit: u32) {
        self.send(&Frame::Opened {
            sid: 1,
            first: First::Auth,
            credit,
        });
    }

    /// The session must end with `protocol_error`, every socket aborted.
    fn must_end_protocol_error(mut self, what: &str) {
        let end = Instant::now() + 5 * SEC;
        let cause = loop {
            let left = end.saturating_duration_since(Instant::now());
            match self
                .host
                .events()
                .recv_timeout(left.max(Duration::from_millis(1)))
            {
                Ok(HostEvent::Ended(e)) => break e.cause,
                Ok(e) => self.events.push(e),
                Err(_) => panic!("{what}: the session did not end; {:?}", self.events),
            }
        };
        assert!(
            matches!(cause, EndCause::Mux(MuxError::Protocol(_))),
            "{what}: ended as {cause:?}"
        );
        if !what.contains("FIN") {
            // (a FIN the peer sent first is a half-close the client saw as such)
            expect_reset(&mut self.client);
        }
    }
}

#[test]
fn a_hostile_companion_cannot_make_the_computer_hold_or_do_what_the_rules_forbid() {
    let raw = |t: u8, sid: u16, body: &[u8]| {
        let mut v = vec![t];
        v.extend_from_slice(&sid.to_be_bytes());
        v.extend_from_slice(body);
        v
    };
    // oversized frames: a DATA of 16385 bytes, a payload longer than any frame
    let e = Evil::new(16384);
    e.opened(16384);
    e.peer.send(&raw(3, 1, &vec![0u8; 16385])).unwrap();
    e.must_end_protocol_error("DATA of 16385 bytes");

    let e = Evil::new(16384);
    e.peer.send(&vec![3u8; 70_000]).unwrap();
    e.must_end_protocol_error("a 70 kB payload");

    // credit overflow: OPENED above the window, below one frame's cost
    let e = Evil::new(16384);
    e.opened(16385);
    e.must_end_protocol_error("OPENED credit above the window");
    let e = Evil::new(16384);
    e.peer.send(&raw(2, 1, &[2, 0, 0, 0, 255])).unwrap();
    e.must_end_protocol_error("OPENED credit 255");

    // CREDIT for bytes never sent (nothing was sent yet), then after real data one byte too many
    let e = Evil::new(16384);
    e.opened(16384);
    e.send(&Frame::Credit { sid: 1, n: 1 });
    e.must_end_protocol_error("CREDIT for nothing");

    // DATA beyond the grant: 16384 granted, 17000 sent in frames
    let e = Evil::new(16384);
    e.opened(16384);
    e.send(&Frame::Data {
        sid: 1,
        data: vec![1; 16384],
    });
    e.send(&Frame::Data {
        sid: 1,
        data: vec![1; 1],
    });
    e.must_end_protocol_error("DATA beyond the credit");

    // DATA before OPENED
    let e = Evil::new(16384);
    e.send(&Frame::Data {
        sid: 1,
        data: vec![1; 10],
    });
    e.must_end_protocol_error("DATA before OPENED");

    // unknown stream ids
    for f in [
        Frame::Data {
            sid: 9,
            data: vec![1],
        },
        Frame::Credit { sid: 9, n: 256 },
        Frame::Fin { sid: 9 },
        Frame::rst(9, RstCode::Reset, "x"),
        Frame::Opened {
            sid: 9,
            first: First::Auth,
            credit: 256,
        },
    ] {
        let e = Evil::new(16384);
        e.opened(16384);
        e.send(&f);
        e.must_end_protocol_error(&format!("{f:?} for an unknown stream"));
    }

    // frames the computer may never get
    let e = Evil::new(16384);
    e.send(&Frame::Open {
        sid: 2,
        port: 5555,
        credit: 256,
    });
    e.must_end_protocol_error("OPEN to the computer");

    // a second OPENED, a second FIN, DATA after FIN, a frame for an ended stream
    let e = Evil::new(16384);
    e.opened(16384);
    e.opened(16384);
    e.must_end_protocol_error("OPENED twice");
    let e = Evil::new(16384);
    e.opened(16384);
    e.send(&Frame::Fin { sid: 1 });
    e.send(&Frame::Fin { sid: 1 });
    e.must_end_protocol_error("FIN twice");
    let e = Evil::new(16384);
    e.opened(16384);
    e.send(&Frame::Fin { sid: 1 });
    e.send(&Frame::Data {
        sid: 1,
        data: vec![1],
    });
    e.must_end_protocol_error("DATA after FIN");
    let e = Evil::new(16384);
    e.opened(16384);
    e.send(&Frame::rst(1, RstCode::Reset, "gone"));
    e.send(&Frame::Data {
        sid: 1,
        data: vec![1],
    });
    e.must_end_protocol_error("DATA after the peer's RST");

    // frames that do not decode
    for (name, p) in [
        ("unknown type", raw(9, 1, &[])),
        ("PING on a stream", raw(7, 1, &[0; 8])),
        (
            "a control character in an RST text",
            raw(6, 1, &[6, b'a', 0x0a]),
        ),
        ("RST code 10", raw(6, 1, &[10])),
        ("an empty payload", vec![]),
    ] {
        let e = Evil::new(16384);
        e.peer.send(&p).unwrap();
        e.must_end_protocol_error(name);
    }
}

#[test]
fn an_honest_peer_after_its_own_reset_is_not_punished_for_what_was_in_flight() {
    let mut e = Evil::new(16384);
    e.opened(16384);
    e.send(&Frame::Data {
        sid: 1,
        data: vec![7; 100],
    });
    // the computer's side resets the stream (the client goes away); frames of
    // the peer in flight are fine
    let other = e.connect();
    sock::abort(&e.client);
    // (dropping the client closes it: a reset)
    e.client = other;
    let frames = pump(&e);
    loop {
        let f = frames.recv_timeout(10 * SEC).expect("no RST");
        if matches!(codec::decode(&f), Ok(Frame::Rst { sid: 1, .. })) {
            break;
        }
    }
    e.send(&Frame::Data {
        sid: 1,
        data: vec![7; 100],
    });
    // (the PONG says the reader has handled every frame before the PING)
    e.send(&Frame::Ping { token: 99 });
    loop {
        let f = frames.recv_timeout(10 * SEC).expect("no PONG");
        if matches!(codec::decode(&f), Ok(Frame::Pong { token: 99 })) {
            break;
        }
    }
    assert!(
        e.host.is_running(),
        "the late DATA within the grant ended the session"
    );
}

/// A clock that moves only when told to.
#[derive(Clone)]
struct Virtual {
    base: Instant,
    ms: Arc<AtomicU64>,
}

impl Virtual {
    fn new() -> Virtual {
        Virtual {
            base: Instant::now(),
            ms: Arc::new(AtomicU64::new(0)),
        }
    }
    fn clock(&self) -> Clock {
        let v = self.clone();
        Arc::new(move || v.base + Duration::from_millis(v.ms.load(Ordering::SeqCst)))
    }
    fn advance(&self, d: Duration) {
        self.ms.fetch_add(d.as_millis() as u64, Ordering::SeqCst);
    }
}

/// Everything the computer sends from now on, on one thread (a second
/// reader of the carrier would take frames away).
fn pump(e: &Evil) -> crossbeam_channel::Receiver<Vec<u8>> {
    let (tx, rx) = unbounded();
    let p = e.peer.clone();
    thread::spawn(move || {
        while let Ok(f) = p.recv() {
            if tx.send(f).is_err() {
                return;
            }
        }
    });
    rx
}

/// The next OPEN the computer sends, looked for for `real` of real time
/// (the virtual clock does not move meanwhile). Other frames are skipped.
fn next_open(frames: &crossbeam_channel::Receiver<Vec<u8>>, real: Duration) -> Option<u16> {
    let until = Instant::now() + real;
    while let Ok(f) = frames.recv_timeout(until.saturating_duration_since(Instant::now())) {
        if let Ok(Frame::Open { sid, .. }) = codec::decode(&f) {
            return Some(sid);
        }
    }
    None
}

/// The wait for `StreamEnded` of `sid` (the reader has handled the RST: the
/// hold for the next OPEN is set before this event is sent).
fn wait_ended(e: &Evil, sid: u16) {
    let until = Instant::now() + 10 * SEC;
    loop {
        match e
            .host
            .events()
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            Ok(HostEvent::StreamEnded { sid: s, .. }) if s == sid => return,
            Ok(HostEvent::Ended(x)) => panic!("ended: {x:?}"),
            Ok(_) => {}
            Err(_) => panic!("stream {sid} never ended"),
        }
    }
}

/// On a virtual clock: PING after 10 s of silence, a second one 6 s later,
/// dead 6 s after that.
#[test]
fn a_silent_phone_ends_the_relay_at_22_seconds_and_every_socket_is_reset() {
    let v = Virtual::new();
    // the peer opens the stream and then says nothing, ever
    let mut e = Evil::with_clock(65536, v.clock());
    let frames = pump(&e);
    e.opened(65536);
    loop {
        if matches!(
            e.host.events().recv_timeout(10 * SEC),
            Ok(HostEvent::Opened { .. })
        ) {
            break;
        }
    }
    let next_ping = || loop {
        let f = frames.recv_timeout(10 * SEC).expect("no PING");
        if matches!(codec::decode(&f), Ok(Frame::Ping { .. })) {
            break;
        }
    };
    v.advance(10 * SEC);
    next_ping();
    v.advance(6 * SEC);
    next_ping();
    v.advance(Duration::from_millis(5999));
    thread::sleep(Duration::from_millis(300));
    assert!(e.host.is_running(), "given up 1 ms early");
    v.advance(Duration::from_millis(1));
    let end = wait_end(&e);
    assert_eq!(end.cause, EndCause::Mux(MuxError::DeadPeer));
    expect_reset(&mut e.client);
    // it may be retried by itself: nobody said "not now"
    let mut r = Reconnect::new();
    r.ended(&end.cause, Duration::from_secs(5));
    assert!(r.may_auto_connect());
}

/// On a virtual clock: no race (the connection is queued only after the
/// reader handled the refusal, so the hold is set), no waiting for 2 s.
/// (The first version queued the connection at once: when the housekeeper
/// won the race against the reader, OPEN 2 went out before any hold was set.)
#[test]
fn three_policy_refusals_in_a_row_stop_the_opening_until_the_user_acts() {
    let v = Virtual::new();
    let e = Evil::with_clock(16384, v.clock());
    let frames = pump(&e);
    // the phone refuses the OPEN of sid 1, 2 and 3 (what it says is not read)
    e.send(&Frame::rst(1, RstCode::Policy, "the switch is off"));
    wait_ended(&e, 1);
    let mut keep = vec![e.connect()];
    for sid in 2..=3u16 {
        // (the next OPEN waits at least 2 s: no time has passed, none goes out)
        assert_eq!(
            next_open(&frames, Duration::from_millis(400)),
            None,
            "OPEN {sid} went out inside the 2 s after a refusal"
        );
        v.advance(Duration::from_millis(1999));
        assert_eq!(
            next_open(&frames, Duration::from_millis(400)),
            None,
            "OPEN {sid} went out 1 ms early"
        );
        v.advance(Duration::from_millis(1));
        assert_eq!(
            next_open(&frames, 10 * SEC),
            Some(sid),
            "the OPEN did not go out after 2 s"
        );
        e.send(&Frame::rst(sid, RstCode::Policy, "retry in 1 s"));
        if sid == 2 {
            wait_ended(&e, 2);
            keep.push(e.connect());
        }
    }
    loop {
        match e.host.events().recv_timeout(10 * SEC) {
            Ok(HostEvent::PhoneRefuses) => break,
            Ok(HostEvent::Ended(x)) => panic!("a policy refusal ended the relay: {x:?}"),
            Ok(_) => {}
            Err(_) => panic!("the user was never told"),
        }
    }
    assert!(e.host.is_running(), "RST(policy) never ends the session");
    // a fourth connection is reset and no OPEN goes out, however long we wait
    let mut c4 = e.connect();
    expect_reset(&mut c4);
    v.advance(Duration::from_secs(3600));
    assert_eq!(
        next_open(&frames, Duration::from_millis(800)),
        None,
        "an OPEN went out while the phone refuses"
    );
    e.host.stop();
    let _ = e.events.len();
}

#[test]
fn after_the_users_next_act_the_phone_is_asked_again() {
    let e = Evil::new(16384);
    for sid in 1..=3u16 {
        if sid > 1 {
            let _c = e.connect();
            let f = codec::decode(&e.peer.recv().unwrap()).unwrap();
            assert!(matches!(f, Frame::Open { sid: s, .. } if s == sid), "{f:?}");
        }
        e.send(&Frame::rst(sid, RstCode::Policy, "no"));
    }
    loop {
        if let Ok(HostEvent::PhoneRefuses) = e.host.events().recv_timeout(10 * SEC) {
            break;
        }
    }
    e.host.user_acted();
    let _c = e.connect();
    // the next frame the phone gets that is an OPEN names sid 4
    let end = Instant::now() + 6 * SEC;
    loop {
        let f = codec::decode(&e.peer.recv().unwrap()).unwrap();
        if let Frame::Open { sid, .. } = f {
            assert_eq!(sid, 4);
            break;
        }
        assert!(Instant::now() < end, "no OPEN after the user acted");
    }
}

// ---- fix round 1 of the review of the core (M3) -------------------------

fn wait_end(e: &Evil) -> RelayEnd {
    loop {
        match e.host.events().recv_timeout(10 * SEC) {
            Ok(HostEvent::Ended(x)) => return x,
            Ok(_) => {}
            Err(_) => panic!("the relay never ended"),
        }
    }
}

/// Review F3a: an earlier RST(shutdown) with a text nobody knows (read as
/// `shutdown`) must not hide the word that follows.
#[test]
fn a_hold_word_wins_over_an_earlier_unknown_shutdown_text() {
    for (first, closing) in [
        (
            "something a newer phone says",
            Some("relay_stopped_by_user"),
        ),
        ("shutdown", Some("relay_switched_off")),
        ("shutdown", Some("forgotten")),
        // (and the other order: the hold word first, a plain one after)
        ("stopped_by_user", Some("relay_shutdown")),
        ("forgotten", None),
    ] {
        let e = Evil::new(16384);
        e.send(&Frame::rst(1, RstCode::Shutdown, first));
        if let Some(c) = closing {
            e.host.note_closing(c);
        }
        e.peer.close();
        let end = wait_end(&e);
        let reason = end.reason.expect("the phone's word is kept");
        assert!(
            !reason.auto_reconnect(),
            "{first:?} then {closing:?}: {reason:?}"
        );
        let mut r = Reconnect::new();
        r.relay_ended(&end, Duration::from_secs(3));
        assert!(!r.may_auto_connect(), "{first:?} then {closing:?}");
    }
}

/// Review F3b: the phone said `stopped_by_user` and then this side ended the
/// session itself (a stop, a dead peer, a protocol error): the word stays.
#[test]
fn the_phones_word_is_kept_whatever_ended_the_session() {
    // by this side's own stop
    let e = Evil::new(16384);
    e.send(&Frame::rst(1, RstCode::Shutdown, "stopped_by_user"));
    wait_ended(&e, 1);
    e.host.stop();
    let end = wait_end(&e);
    assert_eq!(end.cause, EndCause::Local);
    assert_eq!(end.reason, Some(EndReason::StoppedByUser));
    let mut r = Reconnect::new();
    r.relay_ended(&end, Duration::from_secs(5));
    assert_eq!(r.held_for(), Some(EndReason::StoppedByUser));
    // by a broken rule (the phone's own frame for a stream that is not there)
    let e = Evil::new(16384);
    e.send(&Frame::rst(1, RstCode::Shutdown, "switched_off"));
    wait_ended(&e, 1);
    e.send(&Frame::Data {
        sid: 77,
        data: vec![1],
    });
    let end = wait_end(&e);
    assert!(matches!(end.cause, EndCause::Mux(_)), "{:?}", end.cause);
    assert_eq!(end.reason, Some(EndReason::SwitchedOff));
    let mut r = Reconnect::new();
    r.relay_ended(&end, Duration::from_secs(5));
    assert!(!r.may_auto_connect());
    // no word, no hold
    let e = Evil::new(16384);
    e.host.stop();
    let end = wait_end(&e);
    assert_eq!(end.reason, None);
}

/// A carrier whose `close` takes the relay's own lock (through a call on
/// the host), as a real one that waits for a stuck send would stall on it.
struct Probe {
    inner: Arc<memory::MemoryCarrier>,
    host: Arc<Mutex<Option<Arc<RelayHost>>>>,
    done: Sender<usize>,
}

impl Carrier for Probe {
    fn send(&self, f: &[u8]) -> std::io::Result<()> {
        self.inner.send(f)
    }
    fn recv(&self) -> std::io::Result<Vec<u8>> {
        self.inner.recv()
    }
    fn close(&self) {
        // (under the relay's lock this never returns: the lock is not reentrant)
        let h = self.host.lock().unwrap().clone();
        let n = h.map(|h| h.live_streams()).unwrap_or(99);
        self.inner.close();
        let _ = self.done.send(n);
    }
}

/// M4 contract: `carrier.close()` is never called with the machine's lock held.
#[test]
fn the_carrier_is_closed_off_the_lock() {
    // every way a session ends calls close: our stop, the carrier's end
    for how in ["stop", "transport ended"] {
        let (a, b) = memory::pair();
        let slot = Arc::new(Mutex::new(None));
        let (done, done_rx) = unbounded();
        let probe = Arc::new(Probe {
            inner: a,
            host: slot.clone(),
            done,
        });
        let (_tx, rx) = unbounded();
        let host = Arc::new(RelayHost::computer(
            probe,
            HostConfig {
                agreed: agreed(16384),
                adbd_port: 5555,
                on_cnxn: OnCnxn::Refuse,
                gate: None,
            },
            rx,
        ));
        *slot.lock().unwrap() = Some(host.clone());
        if how == "stop" {
            // (on a thread of its own: a stop that deadlocks must not hang the test)
            let h = host.clone();
            thread::spawn(move || h.stop());
        } else {
            b.close();
        }
        if done_rx.recv_timeout(5 * SEC).is_err() {
            // (a host that deadlocked cannot be dropped: leak it, then fail)
            std::mem::forget(host);
            panic!("close() stalled ({how}): it ran under the lock");
        }
        *slot.lock().unwrap() = None;
    }
}

/// Review F8 / section 14, "Ids": when the ids are used up, new connections
/// are refused with a clear event, the live one is let finish and only then
/// does the session end (`ids_used`).
#[test]
fn when_the_ids_run_out_the_live_connection_finishes_and_new_ones_are_refused() {
    let mut e = Evil::new(65536);
    e.opened(65536);
    // the one live connection works
    e.client.write_all(b"hello").unwrap();
    let got = loop {
        let f = codec::decode(&e.peer.recv().unwrap()).unwrap();
        if let Frame::Data { data, .. } = f {
            break data;
        }
    };
    assert_eq!(got, b"hello");
    e.host.use_up_ids();
    // the next connection finds no id: reset, told once, the session lives on
    let mut c2 = e.connect();
    expect_reset(&mut c2);
    let until = Instant::now() + 5 * SEC;
    loop {
        match e
            .host
            .events()
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            Ok(HostEvent::IdsExhausted) => break,
            Ok(HostEvent::Ended(x)) => panic!("running out of ids killed the live stream: {x:?}"),
            Ok(_) => {}
            Err(_) => panic!("no IdsExhausted event"),
        }
    }
    assert!(
        e.host.is_running(),
        "the live connection must be let finish"
    );
    assert_eq!(e.host.live_streams(), 1);
    // it still carries data, both ways
    e.send(&Frame::Data {
        sid: 1,
        data: b"world".to_vec(),
    });
    let mut buf = [0u8; 5];
    e.client.set_read_timeout(Some(5 * SEC)).unwrap();
    e.client.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"world");
    // a third and fourth connection are refused too, the session still lives
    let mut c3 = e.connect();
    expect_reset(&mut c3);
    assert!(e.host.is_running());
    // when the live one ends cleanly the session ends with ids_used
    e.client.shutdown(Shutdown::Write).unwrap();
    e.send(&Frame::Fin { sid: 1 });
    let end = wait_end(&e);
    assert_eq!(end.cause, EndCause::IdsUsed);
}

// ---- fix round 2: a send that fails before the phone's word is read ------

/// The computer's end of a carrier that can hold back what it receives (a
/// busy reader) and says when a send failed.
struct Held {
    inner: Arc<memory::MemoryCarrier>,
    hold: AtomicBool,
    send_failed: AtomicBool,
    fail_sends: AtomicBool,
    slow_send: AtomicBool,
}

impl Carrier for Held {
    fn send(&self, f: &[u8]) -> std::io::Result<()> {
        if self.slow_send.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(100));
        }
        let r = if self.fail_sends.load(Ordering::SeqCst) {
            Err(std::io::ErrorKind::BrokenPipe.into())
        } else {
            self.inner.send(f)
        };
        if r.is_err() {
            self.send_failed.store(true, Ordering::SeqCst);
        }
        r
    }
    fn recv(&self) -> std::io::Result<Vec<u8>> {
        let r = self.inner.recv();
        while self.hold.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
        r
    }
    fn close(&self) {
        self.inner.close()
    }
}

struct HeldRig {
    host: RelayHost,
    phone: RelayHost,
    carrier: Arc<Held>,
    far: Arc<memory::MemoryCarrier>,
    accept: Sender<Accepted>,
    client: TcpStream,
}

fn client_into(tx: &Sender<Accepted>) -> TcpStream {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (s, peer) = l.accept().unwrap();
    tx.send(Accepted {
        stream: s,
        peer,
        checked: Checked::Unchecked("test"),
    })
    .unwrap();
    c
}

/// A computer and a phone with one open stream, the computer on `clock`.
fn held_rig(clock: Clock) -> HeldRig {
    let adbd = fake_adbd(Adbd::Count);
    let (a, b) = memory::pair();
    let carrier = Arc::new(Held {
        inner: a,
        hold: AtomicBool::new(false),
        send_failed: AtomicBool::new(false),
        fail_sends: AtomicBool::new(false),
        slow_send: AtomicBool::new(false),
    });
    let (tx, rx) = unbounded();
    let host = RelayHost::computer_with_clock(
        carrier.clone(),
        HostConfig {
            agreed: agreed(65536),
            adbd_port: 5555,
            on_cnxn: OnCnxn::Refuse,
            gate: None,
        },
        rx,
        clock,
    );
    let phone = RelayHost::phone(b.clone(), agreed(65536), to_adbd(adbd.addr, First::Auth));
    let client = client_into(&tx);
    loop {
        if let HostEvent::Opened { .. } = host.events().recv_timeout(10 * SEC).unwrap() {
            break;
        }
    }
    HeldRig {
        host,
        phone,
        carrier,
        far: b,
        accept: tx,
        client,
    }
}

impl HeldRig {
    /// The adb server writes until this side's send has failed.
    fn write_until_a_send_fails(&self) {
        let end = Instant::now() + 10 * SEC;
        while !self.carrier.send_failed.load(Ordering::SeqCst) {
            let _ = (&self.client).write_all(b"keystroke");
            assert!(Instant::now() < end, "no send failed");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The phone says Stop and closes, while this side's reader is held.
    fn stop_on_the_phone_unread(&self) {
        self.carrier.hold.store(true, Ordering::SeqCst);
        self.phone.stop_with(EndReason::StoppedByUser);
        // (the phone's closer thread closes the carrier)
        let end = Instant::now() + 10 * SEC;
        // (a PING says nothing: only whether the carrier still takes it)
        let ping = codec::encode(&Frame::Ping { token: 1 });
        while self.far.send(&ping).is_ok() {
            assert!(Instant::now() < end, "the phone never closed");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn ended_event(h: &RelayHost) -> RelayEnd {
    loop {
        match h.events().recv_timeout(10 * SEC) {
            Ok(HostEvent::Ended(x)) => return x,
            Ok(_) => {}
            Err(_) => panic!("the relay never ended"),
        }
    }
}

/// Review 2 M1: the send fails first, the reader takes the word afterwards.
#[test]
fn a_failed_send_does_not_lose_the_phones_stop() {
    let v = Virtual::new();
    let r = held_rig(v.clock());
    r.stop_on_the_phone_unread();
    r.write_until_a_send_fails();
    thread::sleep(Duration::from_millis(300));
    assert!(r.host.is_running(), "ended before the reader was done");
    // (and no stream is opened meanwhile: the connection is reset)
    let mut late = client_into(&r.accept);
    expect_reset(&mut late);
    r.carrier.hold.store(false, Ordering::SeqCst);
    let end = ended_event(&r.host);
    assert_eq!(end.cause, EndCause::Phone(EndReason::StoppedByUser));
    let mut rc = Reconnect::new();
    rc.relay_ended(&end, Duration::from_secs(30));
    assert!(!rc.may_auto_connect(), "the user tapped Stop");
}

#[test]
fn a_word_that_cannot_be_read_after_a_failed_send_holds_the_relay() {
    let v = Virtual::new();
    let mut r = held_rig(v.clock());
    r.stop_on_the_phone_unread();
    r.write_until_a_send_fails();
    // (the drain's time is noted right after the failure)
    thread::sleep(Duration::from_millis(300));
    v.advance(DRAIN - Duration::from_millis(1));
    thread::sleep(Duration::from_millis(300));
    assert!(r.host.is_running(), "ended before the drain's time");
    v.advance(Duration::from_millis(1));
    let end = ended_event(&r.host);
    assert_eq!(end.cause, EndCause::WordUnread);
    expect_reset(&mut r.client);
    let mut rc = Reconnect::new();
    rc.relay_ended(&end, Duration::from_secs(3600));
    assert_eq!(rc.auto(), Auto::WordUnread);
    assert_eq!(rc.next_delay(), None);
    rc.ended(&EndCause::TransportEnded, Duration::from_secs(3600));
    assert!(!rc.may_auto_connect(), "only the user lifts it");
    rc.user_acted();
    assert!(rc.may_auto_connect());
    r.carrier.hold.store(false, Ordering::SeqCst);
}

#[test]
fn a_failed_send_and_an_end_read_without_a_word_may_be_retried() {
    let v = Virtual::new();
    let r = held_rig(v.clock());
    r.carrier.fail_sends.store(true, Ordering::SeqCst);
    r.write_until_a_send_fails();
    // (the app was killed: the carrier ends with nothing more to read)
    r.far.close();
    let end = ended_event(&r.host);
    assert_eq!(end.cause, EndCause::TransportEnded);
    let mut rc = Reconnect::new();
    rc.relay_ended(&end, Duration::from_secs(5));
    assert!(rc.may_auto_connect());
}

#[test]
fn this_sides_stop_waits_for_the_word_after_a_failed_send() {
    let v = Virtual::new();
    let r = held_rig(v.clock());
    r.stop_on_the_phone_unread();
    r.write_until_a_send_fails();
    let carrier = r.carrier.clone();
    let release = thread::spawn(move || {
        // (longer than a flush would wait, shorter than the drain)
        thread::sleep(Duration::from_millis(750));
        carrier.hold.store(false, Ordering::SeqCst);
    });
    r.host.stop();
    let end = ended_event(&r.host);
    release.join().unwrap();
    assert_eq!(
        end.reason,
        Some(EndReason::StoppedByUser),
        "{:?}",
        end.cause
    );
}

/// The word of an RST for a stream this side had already reset counts too.
#[test]
fn the_word_on_a_stream_already_reset_here_is_heard() {
    let mut e = Evil::new(16384);
    e.opened(16384);
    let other = e.connect();
    sock::abort(&e.client);
    // (dropping the client closes it: a reset)
    e.client = other;
    let frames = pump(&e);
    loop {
        let f = frames.recv_timeout(10 * SEC).expect("no RST");
        if matches!(codec::decode(&f), Ok(Frame::Rst { sid: 1, .. })) {
            break;
        }
    }
    e.send(&Frame::rst(1, RstCode::Shutdown, "stopped_by_user"));
    e.peer.close();
    let end = wait_end(&e);
    assert_eq!(
        end.reason,
        Some(EndReason::StoppedByUser),
        "{:?}",
        end.cause
    );
}

/// A stop flushes its RSTs on the real clock, wherever the machine's is.
#[test]
fn a_stop_flushes_whatever_the_machines_clock_says() {
    let long = Duration::from_secs(3600);
    let behind: Clock = Arc::new(move || Instant::now().checked_sub(long).unwrap());
    let r = held_rig(behind);
    r.carrier.slow_send.store(true, Ordering::SeqCst);
    r.host.stop();
    let end = ended_event(&r.phone);
    assert_eq!(end.reason, Some(EndReason::Shutdown), "{:?}", end.cause);
}

/// Two things are bounded while one of the ends does not read.
///
/// What the program holds: at most one window of the stream, on every system
/// (the credit; [`RelayHost::held_cost`]).
///
/// What waits between the two ends altogether, the kernels' buffers included,
/// on Linux only: there a socket holds at most twice what was asked for
/// (socket(7)), and the four buffers on the way (64 KiB asked for each, the
/// test's own send buffer and adbd's receive buffer too; the client's receive
/// queue is counted) with one window come to 576 KiB. No other system
/// promises that: macOS was seen with about 500 KiB on each side of the relay
/// (1,056,768 bytes in all, 49,408 of them the relay's).
#[cfg(unix)]
const WAITING_BOUND: u64 = 1 << 20;
#[cfg(unix)]
const WARM: u64 = 48 << 20;

/// A connection through a real [`Listener`], as the adb server's.
#[cfg(unix)]
fn through_the_listener(rig: &Rig) -> (TcpStream, Listener) {
    let l = Listener::bind(PeerPolicy::Any).unwrap();
    l.gate.open_window(Instant::now());
    let c = TcpStream::connect(l.addr()).unwrap();
    let a = l.accepted().recv_timeout(5 * SEC).unwrap();
    rig.accept.send(a).unwrap();
    (c, l)
}

/// Bytes that arrived for `c` and were not read yet.
#[cfg(unix)]
fn unread(c: &TcpStream) -> u64 {
    use std::os::fd::AsRawFd;
    let mut n: libc::c_int = 0;
    // SAFETY: a valid socket and a pointer to an int that lives through it
    let r = unsafe { libc::ioctl(c.as_raw_fd(), libc::FIONREAD, &mut n) };
    assert_eq!(r, 0);
    n as u64
}

#[cfg(unix)]
#[test]
fn the_kernel_buffers_toward_a_stalled_adbd_are_held_to_the_window() {
    let rig = &mut Rig::new(65536, Adbd::StallAfter(WARM as usize));
    let (mut c, _l) = through_the_listener(rig);
    sock::limit_buffers(&c, 1);
    rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    c.set_write_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let chunk = vec![3u8; 8192];
    let mut written = 0u64;
    // until a write makes no progress for half a second (the failure says
    // how much was where)
    while let Ok(n) = c.write(&chunk) {
        written += n as u64;
        let waiting = written.saturating_sub(rig.adbd.received.load(Ordering::SeqCst));
        let held = rig.host.held_cost().max(rig.phone.held_cost());
        assert!(held <= 65536, "the relay itself holds {held}");
        let taken = rig.host.stats().data_out;
        assert!(written < 2 * WARM, "the sender is never held back");
        assert!(
            !cfg!(target_os = "linux") || written < WARM || waiting <= WAITING_BOUND,
            "{waiting} bytes wait for a stalled adbd: {} before the relay took them, {} behind \
             that, {held} of them in the relay's queues",
            written.saturating_sub(taken),
            taken.saturating_sub(rig.adbd.received.load(Ordering::SeqCst))
        );
    }
    assert!(written >= WARM, "only {written}");
}

#[cfg(unix)]
#[test]
fn the_kernel_buffers_toward_a_stalled_adb_server_are_held_to_the_window() {
    let rig = &mut Rig::new(65536, Adbd::Produce);
    let (mut c, _l) = through_the_listener(rig);
    rig.wait_for("opened", |e| matches!(e, HostEvent::Opened { .. }), 5 * SEC);
    c.set_read_timeout(Some(30 * SEC)).unwrap();
    let mut b = vec![0u8; 65536];
    let mut read = 0u64;
    while read < WARM {
        read += c.read(&mut b).unwrap() as u64;
    }
    // nobody reads now: the producer stops once every buffer is full
    let mut last = 0;
    loop {
        let now = rig.adbd.received.load(Ordering::SeqCst);
        if now == last {
            break;
        }
        assert!(now < 2 * WARM, "the producer is never held back");
        last = now;
        thread::sleep(Duration::from_millis(500));
    }
    let held = rig.host.held_cost().max(rig.phone.held_cost());
    assert!(held <= 65536, "the relay itself holds {held}");
    let waiting = last - read - unread(&c);
    assert!(
        !cfg!(target_os = "linux") || waiting <= WAITING_BOUND,
        "{waiting} bytes wait for a stalled adb server"
    );
}

/// The listener's connections keep a small receive buffer however busy they
/// are (a busy loopback connection's grows to megabytes by itself).
#[cfg(target_os = "linux")]
#[test]
fn a_busy_connection_through_the_listener_keeps_a_small_receive_buffer() {
    use std::os::fd::AsRawFd;
    let l = Listener::bind(PeerPolicy::Any).unwrap();
    l.gate.open_window(Instant::now());
    let mut c = TcpStream::connect(l.addr()).unwrap();
    let a = l.accepted().recv_timeout(5 * SEC).unwrap();
    let mut s = a.stream;
    let n = WARM as usize;
    let writer = thread::spawn(move || c.write_all(&vec![1u8; n]).map(|()| c));
    let mut b = vec![0u8; 1 << 20];
    let mut got = 0;
    while got < n {
        got += s.read(&mut b).unwrap();
    }
    writer.join().unwrap().unwrap();
    let mut v: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: a valid socket, an int and its size
    let r = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&mut v as *mut libc::c_int).cast(),
            &mut len,
        )
    };
    assert_eq!(r, 0);
    assert!(
        v as usize <= 2 * sock::BUFFER_MIN,
        "the receive buffer grew to {v}"
    );
}
