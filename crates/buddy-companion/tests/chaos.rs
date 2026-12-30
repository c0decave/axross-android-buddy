//! The companion session over a flaky path: the chaos proxy between the
//! session and the fake adb server (which carries `localabstract:`). RST
//! and FIN mid-frame, a peer that vanishes (half-open: a phone asleep, the
//! companion frozen by the OS, Wi-Fi gone without a FIN), a slowloris
//! handshake, long latency, answers out of order, a reconnect storm. Every
//! test has a time budget and a thread/descriptor leak check.

use std::sync::Arc;
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::setup::{self, Trust};
use buddy_companion::{Error, Session, Token};
use buddy_device::Device;
use buddy_fake::chaos::{
    ChaosProxy, Cut, Dir, Faults, Probe, eventually, serial, threads_named, within,
};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use serde_json::json;

const DEV: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

fn tap(s: &Session) -> Result<serde_json::Value, Error> {
    s.call(
        "input.tap",
        json!({"point": [540, 960]}),
        Duration::from_secs(5),
    )
}

fn expired(r: &Result<serde_json::Value, Error>) -> bool {
    matches!(r, Err(Error::Remote { code, .. }) if code == "expired")
}

/// A session that is closed from here is closed at once, not when its
/// reader learns of it (on Windows up to a read slice later: CI run
/// 52741574184, "the session never ends"): no request goes into it any more.
/// Many rounds, so that a close that waits for the reader is caught where
/// the reader is quick, too.
#[test]
fn a_closed_session_is_closed_before_its_reader_knows() {
    chaos(Duration::from_secs(60), || {
        let r = Rig::new(FakeCompanion::new());
        for i in 0..40 {
            let s = r.session();
            s.close();
            assert!(!s.is_open(), "round {i}: still open after close()");
            assert!(matches!(tap(&s), Err(Error::NotWritten(_))), "round {i}");
        }
        r.end();
    });
}

/// The phone's clock runs on further than this computer's after `hello`
/// (drift, a suspend): input must not stay refused for good. A little
/// apart: the expiry is moved on, after two refusals input works again. Far
/// apart: the session ends, and a new one has the clocks together.
#[test]
fn clocks_that_drift_apart_do_not_kill_input() {
    chaos(Duration::from_secs(30), || {
        let r = Rig::new(FakeCompanion::new());
        let ahead = |ms: u64| {
            r.f.phone(r.id)
                .lock()
                .unwrap()
                .companion
                .as_mut()
                .unwrap()
                .clock_ahead_ms = ms;
        };
        let s = r.session();
        tap(&s).unwrap();
        // a real stall (expired, and the answer was long in coming) moves
        // nothing: the protection stays as it was
        let l = r.link();
        l.set_flow(Dir::Up, buddy_fake::chaos::Flow::Hold);
        std::thread::scope(|t| {
            t.spawn(|| {
                std::thread::sleep(Duration::from_millis(900));
                l.release();
                l.set_flow(Dir::Up, buddy_fake::chaos::Flow::Pass);
            });
            assert!(expired(&tap(&s)));
        });
        ahead(700);
        assert!(expired(&tap(&s)), "a stall moved the expiry");
        ahead(0);
        drop(s);
        let s = r.session();
        ahead(1_200);
        // (500 ms of expiry, then moved on by 500 and by 1000)
        assert!(expired(&tap(&s)));
        assert!(expired(&tap(&s)));
        tap(&s).expect("input stays refused");
        assert!(s.is_open());
        ahead(3_600_000);
        let mut tries = 0;
        while s.is_open() {
            tries += 1;
            assert!(tries <= 4, "the session never ends");
            assert!(tap(&s).is_err());
        }
        ahead(0);
        drop(s);
        let s = r.session();
        tap(&s).unwrap();
        drop(s);
        r.end();
    });
}

fn chaos(budget: Duration, f: impl FnOnce() + Send + 'static) {
    let _g = serial();
    let before = Probe::now();
    within(budget, f);
    // (a dropped session's reader and heartbeat end at once - its socket is
    // shut down, its stop channel gone - but a thread that has ended may
    // still be counted for a moment on a busy runner (CI run 48549086145):
    // waited for, as the leak check itself waits, never more than 5 s)
    let ended = eventually(Duration::from_secs(5), || {
        threads_named("buddy-companion") == 0
    });
    assert!(
        ended,
        "a reader thread is left: {} after 5 s",
        threads_named("buddy-companion")
    );
    before.settles(1, Duration::from_secs(5)).unwrap();
}

struct Rig {
    f: FakeServer,
    px: ChaosProxy,
    dev: Device,
    id: u64,
    inst: setup::Installed,
    token: Token,
}

impl Rig {
    fn new(c: FakeCompanion) -> Rig {
        let f = FakeServer::start();
        let id = f.add_phone("CC1", Phone::default().with_companion(c));
        let px = ChaosProxy::start(f.addr);
        let adb = Adb::new(Server::new(px.addr).unwrap());
        let t = Transport {
            serial: "CC1".into(),
            transport_id: Some(id),
        };
        let dev = Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(5))).unwrap();
        let inst = setup::find(&dev, DEV).unwrap();
        let token = Token::generate();
        setup::start(&dev, &inst, &token).unwrap();
        Rig {
            f,
            px,
            dev,
            id,
            inst,
            token,
        }
    }

    fn session(&self) -> Session {
        setup::connect(
            &self.dev,
            &self.inst,
            &self.token,
            "chaos",
            Duration::from_secs(5),
        )
        .unwrap()
    }

    /// The proxy link that carries the newest companion session.
    fn link(&self) -> Arc<buddy_fake::chaos::Link> {
        self.px.find(b"localabstract:axross-companion").unwrap()
    }

    fn end(self) {
        drop(self.px);
        self.f.close_streams(None);
        drop(self.f);
    }
}

fn ping(s: &Session, t: Duration) -> Result<serde_json::Value, Error> {
    s.call("ping", json!({}), t)
}

/// BUG-06: nothing finds out that the companion went silent. The session's
/// reader waits "until cancelled" and there is no heartbeat, so a peer that
/// vanishes without FIN or RST (Wi-Fi gone, the phone asleep in Doze, the
/// companion frozen by the OS) leaves `is_open()` true for ever: the live
/// view says "Streaming" over a frozen picture, the Messages tab says
/// "connected", and the supervisors never reconnect. Calls time out one by
/// one, but none of them closes the session.
#[test]
fn a_silent_companion_is_noticed_and_the_session_closes() {
    chaos(Duration::from_secs(60), || {
        let r = Rig::new(FakeCompanion::new());
        let s = r.session();
        ping(&s, Duration::from_secs(5)).unwrap();
        r.link().cut(Cut::HalfOpen);
        // a call times out, as it should
        assert!(matches!(
            ping(&s, Duration::from_secs(2)),
            Err(Error::Timeout)
        ));
        // ... but the session should close within a liveness bound
        let closed = eventually(Duration::from_secs(30), || !s.is_open());
        let why = s.reason();
        drop(s);
        r.end();
        assert!(
            closed,
            "the session still says open 30 s after the peer went silent"
        );
        assert!(why.contains("no answer from the phone"), "{why}");
    });
}

/// BUG-06, the other side: a quiet but live companion (nothing to say for
/// longer than the heartbeat's silence limit) is pinged, answers, and the
/// session stays open - the heartbeat never closes a live peer.
#[test]
fn a_quiet_live_session_stays_open() {
    chaos(Duration::from_secs(30), || {
        let r = Rig::new(FakeCompanion::new());
        let s = r.session();
        ping(&s, Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_secs(13));
        assert!(s.is_open(), "closed: {}", s.reason());
        assert!(s.last_ping().is_some(), "the heartbeat never asked");
        assert!(s.silent_for() < Duration::from_secs(6));
        drop(s);
        r.end();
    });
}

/// RST and FIN in the middle of an answer frame: the waiting call fails at
/// once (not after its 30 s timeout), the session says closed with a
/// reason, its reader ends.
#[test]
fn a_cut_mid_frame_fails_the_waiting_call_at_once() {
    chaos(Duration::from_secs(40), || {
        for how in [Cut::Rst, Cut::Fin] {
            let r = Rig::new(FakeCompanion::new());
            let s = r.session();
            ping(&s, Duration::from_secs(5)).unwrap();
            let l = r.link();
            let at = l.down_bytes.load(std::sync::atomic::Ordering::SeqCst);
            // the next answer: cut after its first 7 bytes (inside the frame)
            l.cut_at(Dir::Down, at + 7, how);
            let t0 = Instant::now();
            let e = ping(&s, Duration::from_secs(30)).unwrap_err();
            assert!(
                t0.elapsed() < Duration::from_secs(3),
                "{how:?}: {:?}",
                t0.elapsed()
            );
            assert!(
                matches!(e, Error::Closed(_) | Error::Adb(_)),
                "{how:?}: {e:?}"
            );
            assert!(eventually(Duration::from_secs(2), || !s.is_open()));
            assert!(!s.reason().is_empty());
            // a call after the end is "not written": certainly not sent
            assert!(matches!(
                ping(&s, Duration::from_secs(1)),
                Err(Error::NotWritten(_))
            ));
            drop(s);
            r.end();
        }
    });
}

/// A slowloris companion (one byte every 150 ms) cannot hold the handshake
/// past its 10 s deadline.
#[test]
fn a_trickling_handshake_ends_at_its_deadline() {
    chaos(Duration::from_secs(30), || {
        let r = Rig::new(FakeCompanion::new());
        r.px.set(Faults {
            trickle: Some(Duration::from_millis(150)),
            trickle_dir: Some(Dir::Down),
            ..Faults::default()
        });
        let t0 = Instant::now();
        let s = Session::open(&r.dev.adb, &r.dev.t, &r.token, "chaos");
        assert!(matches!(s, Err(Error::Timeout)), "{s:?}");
        assert!(
            t0.elapsed() < Duration::from_millis(11_000),
            "{:?}",
            t0.elapsed()
        );
        r.end();
    });
}

/// BUG-07: the handshake has one fixed 10 s deadline for four round trips
/// (the transport switch, the service, hello, auth). At about 1.3 s each
/// way (ADB over a bad Wi-Fi) it can never finish; the supervisors retry
/// for ever, each time with a new token and an `am start`.
#[test]
fn a_handshake_succeeds_over_a_slow_link() {
    chaos(Duration::from_secs(40), || {
        let r = Rig::new(FakeCompanion::new());
        r.px.set(Faults {
            latency: Duration::from_millis(1300),
            ..Faults::default()
        });
        let s = Session::open(&r.dev.adb, &r.dev.t, &r.token, "chaos");
        let ok = s.is_ok();
        drop(s);
        r.end();
        assert!(ok, "no session over a 2.6 s round trip");
    });
}

/// 600 ms each way with 400 ms jitter: the handshake and calls work.
#[test]
fn calls_work_over_latency_and_jitter() {
    chaos(Duration::from_secs(40), || {
        let r = Rig::new(FakeCompanion::new());
        r.px.set(Faults {
            latency: Duration::from_millis(600),
            jitter: Duration::from_millis(400),
            ..Faults::default()
        });
        let s = r.session();
        for _ in 0..3 {
            ping(&s, Duration::from_secs(10)).unwrap();
        }
        drop(s);
        r.end();
    });
}

/// Answers out of order (a slow sms.send, a quick ping after it): each call
/// gets its own answer, by id.
#[test]
fn answers_out_of_order_reach_their_own_callers() {
    chaos(Duration::from_secs(30), || {
        let r = Rig::new(FakeCompanion {
            send_delay_ms: 1500,
            ..FakeCompanion::new()
        });
        let s = Arc::new(r.session());
        let s2 = s.clone();
        let send = std::thread::spawn(move || {
            s2.call(
                "sms.send",
                json!({"recipients": ["+15555215554"], "text": "hi", "client_ref": "r-order-1"}),
                Duration::from_secs(10),
            )
        });
        std::thread::sleep(Duration::from_millis(300));
        let t0 = Instant::now();
        let p = ping(&s, Duration::from_secs(10)).unwrap();
        assert_eq!(p["time"], 1);
        let v = send.join().unwrap().unwrap();
        assert_eq!(v["client_ref"], "r-order-1");
        assert!(v.get("send_id").is_some());
        let _ = t0;
        drop(s);
        r.end();
    });
}

/// A reconnect storm: 40 sessions, each cut (RST, FIN or half-open) right
/// after its handshake and dropped: no reader thread, no socket is left.
#[test]
fn a_reconnect_storm_leaves_nothing_behind() {
    chaos(Duration::from_secs(90), || {
        let r = Rig::new(FakeCompanion::new());
        for i in 0..40 {
            let s = r.session();
            let how = [Cut::Rst, Cut::Fin, Cut::HalfOpen][i % 3];
            r.link().cut(how);
            if how != Cut::HalfOpen {
                assert!(eventually(Duration::from_secs(3), || !s.is_open()));
            }
            drop(s);
        }
        // (the proxy's own links: all closed by the session's drop)
        assert!(eventually(Duration::from_secs(5), || {
            threads_named("buddy-companion") == 0
        }));
        let _ = r.id;
        r.end();
    });
}

/// BUG-15: input sent while the link stalls (Wi-Fi ADB in power save, a
/// congested hub) is reported to the user as failed ("did not answer in
/// time") - and then done anyway when the link recovers: the bytes were
/// already on their way. The user, seeing nothing happen on a frozen
/// picture, taps again; every tap lands at once, late, on whatever the
/// screen shows by then. Requests carry no expiry the companion could
/// check, and the client keeps writing input into a stalled link.
#[test]
fn input_that_timed_out_is_never_done_later() {
    chaos(Duration::from_secs(30), || {
        let r = Rig::new(FakeCompanion::new());
        let s = r.session();
        ping(&s, Duration::from_secs(5)).unwrap();
        let l = r.link();
        // the link stalls: what is written waits on the way
        l.set_flow(Dir::Up, buddy_fake::chaos::Flow::Hold);
        let e = s
            .call(
                "input.tap",
                json!({"point": [540, 960]}),
                Duration::from_millis(1500),
            )
            .unwrap_err();
        assert!(matches!(e, Error::Timeout), "{e:?}");
        // ... and recovers
        l.release();
        std::thread::sleep(Duration::from_millis(800));
        let done =
            r.f.phone(r.id)
                .lock()
                .unwrap()
                .companion
                .as_ref()
                .unwrap()
                .inputs
                .iter()
                .filter(|(m, _)| m == "input.tap")
                .count();
        drop(s);
        r.end();
        assert_eq!(done, 0, "a tap the user was told failed was done after all");
    });
}
