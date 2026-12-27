//! Review net-6 R6-1: a frame of 4 KiB or more written by the session's
//! writer must not leave the phone's "busy" mark set once the peer has
//! answered on the reader's clone (it excused late pings for 60 s and made
//! dead-link detection about four times slower).
use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::session::Timing;
use buddy_companion::setup::{self, Trust};
use buddy_companion::{Session, Token};
use buddy_device::Device;
use buddy_fake::chaos::{ChaosProxy, Cut};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use std::time::{Duration, Instant};

const DEV: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

/// (time to close after a half-open cut, silence before it)
fn run(serial: &str, big: bool) -> (Duration, Duration) {
    let f = FakeServer::start();
    let id = f.add_phone(
        serial,
        Phone::default().with_companion(FakeCompanion::new()),
    );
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
    let tm = Timing {
        ping_after: Duration::from_millis(100),
        ping_timeout: Duration::from_millis(150),
        ping_misses: 2,
        input_expiry: Duration::from_millis(500),
        excused_misses: 12,
    };
    let s = Session::open_with(&adb, &t, &token, "test", tm).unwrap();
    if big {
        let blob = "a".repeat(9000);
        // (the fake answers an unknown method: an answer all the same)
        let _ = s.call(
            "echo",
            serde_json::json!({ "x": blob }),
            Duration::from_secs(3),
        );
    }
    // (the longest silence over a while: stuck busy reads 0 every time; the
    // pings' answers keep it short but not zero)
    let mut quiet = Duration::ZERO;
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(20));
        quiet = quiet.max(buddy_adb::ctl::since_activity(serial).unwrap_or(Duration::ZERO));
    }
    px.cut_all(Cut::HalfOpen);
    let cut = Instant::now();
    while cut.elapsed() < Duration::from_secs(20) {
        if !s.is_open() {
            return (cut.elapsed(), quiet);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    (Duration::from_secs(20), quiet)
}

#[test]
fn an_answered_big_call_leaves_the_phone_idle_and_detection_as_fast() {
    let (base, _) = run("192.168.66.1:5555", false);
    let (after, quiet) = run("192.168.66.2:5555", true);
    // (it was busy at 0 forever before the fix)
    assert!(
        quiet >= Duration::from_millis(20),
        "still busy after the answer: {quiet:?}"
    );
    // (4.7 s against 0.5 s before the fix)
    assert!(
        after <= base + Duration::from_millis(1500),
        "detection after a big answered call {after:?}, plain {base:?}"
    );
}
