//! A phone on a slow link (review net-1 N5): the times of its calls are its
//! own, and a big transfer that fills the shared wire does not close the
//! companion's session - the ping behind the data is late, the link is not
//! dead.

use std::time::{Duration, Instant};

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::session::Timing;
use buddy_companion::setup::{self, Trust};
use buddy_companion::{Session, Token};
use buddy_device::Device;
use buddy_fake::{FakeCompanion, FakeServer, Phone};

const DEV: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

#[allow(dead_code)]
struct Rig {
    f: FakeServer,
    dev: Device,
    t: Transport,
    adb: Adb,
    token: Token,
}

/// A phone at 192.168.44.1:5555 on a Bluetooth-like link: 40 ms, 100 kB/s
/// - one wire for everything of that phone.
fn rig(shared: bool) -> Rig {
    rig_with(shared, FakeCompanion::new())
}

fn rig_with(shared: bool, c: FakeCompanion) -> Rig {
    rig_at(shared, c, 100_000)
}

fn rig_at(shared: bool, c: FakeCompanion, bps: u64) -> Rig {
    let mut f = FakeServer::start().with_link(Duration::from_millis(40), bps);
    if shared {
        f = f.with_shared_link();
    }
    // (a serial of its own: the link's state is per serial, per process)
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(10);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let serial = &format!("192.168.44.{n}:5555");
    let id = f.add_phone(serial, Phone::default().with_companion(c));
    // (the user's answer is given: these tests are about the link, not the
    // question - review net-10 R10-1, the adb layer's gate)
    buddy_adb::gate::set(serial, true);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let t = Transport {
        serial: serial.into(),
        transport_id: Some(id),
    };
    let dev = Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(10))).unwrap();
    let inst = setup::find(&dev, DEV).unwrap();
    let token = Token::generate();
    setup::start(&dev, &inst, &token).unwrap();
    Rig {
        f,
        dev,
        t,
        adb,
        token,
    }
}

/// A transfer of `bytes` to the phone, on a thread of its own.
fn push(r: &Rig, bytes: usize) -> std::thread::JoinHandle<Result<u64, buddy_adb::AdbError>> {
    let (adb, t) = (r.adb.clone(), r.t.clone());
    std::thread::spawn(move || {
        let ctl = Ctl::stall(Duration::from_secs(30));
        let feats = adb.features(&t, &ctl)?;
        let mut s = buddy_adb::sync::Sync::open(&adb, &t, &feats, &ctl)?;
        let body = vec![7u8; bytes];
        s.send(
            b"/data/local/tmp/big.bin",
            0o644,
            buddy_adb::sync::now_mtime(),
            &mut body.as_slice(),
            &mut |_| {},
        )
    })
}

/// After this the push's data is on the wire, also where its setup took
/// several round trips (over the sealed relay) on a busy computer; the push of
/// [`LONG_PUSH`] bytes stays there for eight seconds more.
const PUSH_UNDER_WAY: Duration = Duration::from_secs(2);
const LONG_PUSH: usize = 1_000_000;

/// Two pings, one straight after the other; how long the second took. The
/// first is sent at a moment of the transfer that chance picks, the second
/// right behind what the wire took next: over one connection that is a whole
/// piece of the transfer, on every run.
fn second_ping(s: &Session) -> Duration {
    let ping = || {
        s.call("ping", serde_json::json!({}), Duration::from_secs(20))
            .unwrap();
    };
    ping();
    let t = Instant::now();
    ping();
    t.elapsed()
}

fn quick() -> Timing {
    Timing {
        ping_after: Duration::from_millis(300),
        ping_timeout: Duration::from_millis(600),
        ping_misses: 2,
        input_expiry: Duration::from_millis(500),
        excused_misses: 40,
    }
}

#[test]
fn a_big_transfer_on_a_slow_link_keeps_the_companion_session_alive() {
    let r = rig(true);
    let s = Session::open_with(&r.adb, &r.t, &r.token, "test", quick()).unwrap();
    // 500 kB at 100 kB/s on one shared wire: the wire is busy for ~5 s
    let started = Instant::now();
    let h = push(&r, 500_000);
    // over that time the heartbeat asks, behind the data, again and again
    while started.elapsed() < Duration::from_secs(4) {
        assert!(
            s.is_open(),
            "closed after {:?}: {}",
            started.elapsed(),
            s.reason()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    h.join().unwrap().unwrap();
    // and afterwards it answers as before
    let v = s
        .call("ping", serde_json::json!({}), Duration::from_secs(10))
        .unwrap();
    assert_eq!(v["time"], 1);
    assert!(s.is_open());
    drop(s);
    drop(r.f);
}

/// The control: the excuse is for a link that moves bytes. A companion
/// that went silent while nothing else moves is still found.
#[test]
fn a_silent_companion_on_a_quiet_link_is_still_found() {
    let mut c = FakeCompanion::new();
    c.call_delay_ms.insert("ping".into(), 120_000);
    let r = rig_with(true, c);
    let s = Session::open_with(&r.adb, &r.t, &r.token, "test", quick()).unwrap();
    let closed = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        !s.is_open()
    });
    assert!(closed, "still open 10 s after the companion went silent");
}

/// Without the shared wire the fake cannot show contention: the other
/// connection is fast. (The point of the shared link.)
#[test]
fn without_a_shared_wire_the_ping_is_not_delayed_by_a_push() {
    let r = rig(false);
    let s = Session::open_with(&r.adb, &r.t, &r.token, "test", quick()).unwrap();
    let h = push(&r, LONG_PUSH);
    std::thread::sleep(PUSH_UNDER_WAY);
    let waited = second_ping(&s);
    assert!(waited < Duration::from_millis(700), "{waited:?}");
    h.join().unwrap().unwrap();
}

#[test]
fn a_ping_on_a_shared_wire_waits_behind_the_push() {
    let r = rig(true);
    let s = Session::open_with(
        &r.adb,
        &r.t,
        &r.token,
        "test",
        Timing {
            excused_misses: 40,
            ..quick()
        },
    )
    .unwrap();
    let h = push(&r, LONG_PUSH);
    std::thread::sleep(PUSH_UNDER_WAY);
    let waited = second_ping(&s);
    eprintln!("second ping {waited:?}");
    // (at least one whole piece of the transfer is in front of the second
    // ping: 64 KiB at 100 kB/s are 655 ms, less the up to 20 ms the fake's
    // wire makes up after a late wake-up; CI measured 662 ms)
    assert!(
        waited > Duration::from_millis(630),
        "the shared wire shows no contention: {waited:?}"
    );
    h.join().unwrap().unwrap();
}

#[test]
fn the_factor_is_one_phones() {
    buddy_adb::ctl::set_link_factor("192.168.44.1:5555", 3);
    let slow = Ctl::timeout(Duration::from_secs(10))
        .for_link(buddy_adb::ctl::link_factor("192.168.44.1:5555"));
    let usb =
        Ctl::timeout(Duration::from_secs(10)).for_link(buddy_adb::ctl::link_factor("USB0001"));
    assert!(slow.remaining().unwrap() > Duration::from_secs(25));
    assert!(usb.remaining().unwrap() < Duration::from_secs(11));
    // the session's times of that phone only
    assert_eq!(
        Timing::for_link(buddy_adb::ctl::link_factor("192.168.44.1:5555")).ping_after,
        Duration::from_secs(15)
    );
    assert_eq!(
        Timing::for_link(buddy_adb::ctl::link_factor("USB0001")),
        Timing::DEFAULT
    );
    buddy_adb::ctl::set_link_factor("192.168.44.1:5555", 1);
}

/// What the excuse is for: with none, the same push closes the session
/// (the ping waited behind the data, twice).
#[test]
fn without_the_excuse_the_same_push_closes_the_session() {
    let r = rig(true);
    let s = Session::open_with(
        &r.adb,
        &r.t,
        &r.token,
        "test",
        Timing {
            excused_misses: 0,
            ..quick()
        },
    )
    .unwrap();
    let h = push(&r, 500_000);
    let closed = (0..60).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        !s.is_open()
    });
    let _ = h.join();
    assert!(
        closed,
        "the session survived without the excuse: the model shows no contention"
    );
}

/// R4-2: a Bluetooth PAN moves about 1 Mbit/s (125 kB/s). One 64 kB chunk
/// then holds the wire for half a second - longer than the heartbeat's
/// timeout of a quick session (150 ms). The chunk being written is a
/// transfer under way: the session lives (its writes in flight count as
/// the link's activity, not only the bytes that already left).
#[test]
fn a_chunk_longer_than_the_ping_timeout_at_one_mbit_keeps_the_session() {
    let r = rig_at(true, FakeCompanion::new(), 125_000);
    let t = Timing {
        ping_after: Duration::from_millis(100),
        ping_timeout: Duration::from_millis(150),
        ping_misses: 2,
        input_expiry: Duration::from_millis(500),
        excused_misses: 60,
    };
    let s = Session::open_with(&r.adb, &r.t, &r.token, "test", t).unwrap();
    let started = Instant::now();
    let h = push(&r, 500_000);
    while started.elapsed() < Duration::from_secs(3) {
        assert!(
            s.is_open(),
            "closed after {:?}: {}",
            started.elapsed(),
            s.reason()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    h.join().unwrap().unwrap();
    assert!(s.is_open());
}

fn tight() -> Timing {
    Timing {
        ping_after: Duration::from_millis(100),
        ping_timeout: Duration::from_millis(150),
        ping_misses: 2,
        input_expiry: Duration::from_millis(500),
        excused_misses: 60,
    }
}

/// Review net-5 R5-1: an APK install is not a sync transfer, and was not
/// activity: the session closed in the middle of it. Every bulk write is
/// a transfer now, whatever service it goes through.
#[test]
fn an_install_over_a_slow_link_keeps_the_companion_session() {
    let r = rig(true);
    let s = Session::open_with(&r.adb, &r.t, &r.token, "test", tight()).unwrap();
    let (adb, t) = (r.adb.clone(), r.t.clone());
    let t0 = Instant::now();
    let h = std::thread::spawn(move || {
        let ctl = Ctl::stall(Duration::from_secs(30));
        let body = vec![7u8; 500_000];
        buddy_adb::shell::exec_with_input(
            &adb,
            &t,
            b"cmd package install -S 500000",
            &ctl,
            &mut body.as_slice(),
            500_000,
            &mut |_| {},
        )
    });
    while !h.is_finished() {
        assert!(
            s.is_open(),
            "closed after {:?}: {}",
            t0.elapsed(),
            s.reason()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    h.join().unwrap().unwrap();
    assert!(
        t0.elapsed() > Duration::from_secs(3),
        "the wire was not slow"
    );
    // nothing went over the wire twice
    for _ in 0..100 {
        if !r.f.extra_input().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(r.f.extra_input(), [0]);
    assert!(s.is_open());
}

/// The excuse of a busy link has an end: a push cut half-open ends in
/// bounded time, and the session with it.
#[test]
fn a_push_cut_half_open_ends_the_session_and_the_push_in_bounded_time() {
    use buddy_fake::chaos::{ChaosProxy, Cut};
    let f = FakeServer::start()
        .with_link(Duration::from_millis(40), 125_000)
        .with_shared_link();
    let serial = "192.168.55.9:5555";
    let id = f.add_phone(
        serial,
        Phone::default().with_companion(FakeCompanion::new()),
    );
    buddy_adb::gate::set(serial, true);
    let px = ChaosProxy::start(f.addr);
    let adb = Adb::new(Server::new(px.addr).unwrap());
    let t = Transport {
        serial: serial.into(),
        transport_id: Some(id),
    };
    let dev = Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(10))).unwrap();
    let inst = setup::find(&dev, DEV).unwrap();
    let token = Token::generate();
    setup::start(&dev, &inst, &token).unwrap();
    let mut tm = tight();
    tm.excused_misses = 12;
    let s = Session::open_with(&adb, &t, &token, "test", tm).unwrap();
    let (a2, t2) = (adb.clone(), t.clone());
    let h = std::thread::spawn(move || {
        let ctl = Ctl::stall(Duration::from_secs(8));
        let feats = a2.features(&t2, &ctl)?;
        let mut s = buddy_adb::sync::Sync::open(&a2, &t2, &feats, &ctl)?;
        let body = vec![7u8; 5_000_000];
        s.send(
            b"/data/local/tmp/big.bin",
            0o644,
            buddy_adb::sync::now_mtime(),
            &mut body.as_slice(),
            &mut |n| {
                SEEN.fetch_max(n, std::sync::atomic::Ordering::SeqCst);
            },
        )
    });
    std::thread::sleep(Duration::from_millis(1500));
    px.cut_all(Cut::HalfOpen);
    let cut = Instant::now();
    while cut.elapsed() < Duration::from_secs(30) && (s.is_open() || !h.is_finished()) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!s.is_open(), "the session outlived the cut");
    assert!(h.is_finished(), "the push outlived the stall limit");
    assert!(h.join().unwrap().is_err());
    // the bar never read "done": the phone never said OKAY
    let seen = SEEN.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        seen < 5_000_000,
        "progress reached {seen} of 5000000 before any OKAY"
    );
}

static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
