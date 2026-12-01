//! The SMS outbox over a flaky connection: the cable pulled while the
//! request goes or while its answer comes, a request that outlives its
//! connection, and a reconnect after each. The rule under test: one
//! transmission at most, and "not sent" only when it is true.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::setup::{self, Trust};
use buddy_companion::{Session, Token};
use buddy_device::Device;
use buddy_fake::chaos::{ChaosProxy, Cut, Dir, Flow, Probe, eventually, serial, within};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use buddy_messages::{Entry, Outbox, SendResult, Summary, queue, resolve, send_again, send_leased};

const DEV: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

/// The proof's gap, short for the tests (the program uses 3000 ms).
const GAP: u64 = 600;

fn chaos(budget: Duration, f: impl FnOnce() + Send + 'static) {
    let _g = serial();
    let before = Probe::now();
    within(budget, f);
    before.settles(1, Duration::from_secs(5)).unwrap();
}

fn connect(addr: std::net::SocketAddr, id: u64) -> Session {
    let adb = Adb::new(Server::new(addr).unwrap());
    let t = Transport {
        serial: "SMS1".into(),
        transport_id: Some(id),
    };
    let d = Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(5))).unwrap();
    let i = setup::find(&d, DEV).unwrap();
    let token = Token::generate();
    setup::start(&d, &i, &token).unwrap();
    setup::connect(&d, &i, &token, "chaos", Duration::from_secs(5)).unwrap()
}

fn tmp(n: &str) -> PathBuf {
    let d = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-msgchaos-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn entry(s: &Session) -> Entry {
    let sends = s.hello.sends.clone().unwrap();
    Entry::new(
        vec!["+15555215554".into()],
        "Hello".into(),
        -1,
        sends.store,
        sends.next_id,
    )
}

fn transmitted(f: &FakeServer, id: u64, r: &str) -> usize {
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .transmitted
        .iter()
        .filter(|x| *x == r)
        .count()
}

/// Asks until the send is final or `wait` passed.
fn settle(s: &Session, ob: &Outbox, e: &mut Entry, wait: Duration) {
    let until = std::time::Instant::now() + wait;
    while !e.is_final() && std::time::Instant::now() < until {
        resolve(s, ob, e, GAP);
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn end(px: ChaosProxy, f: FakeServer) {
    drop(px);
    f.close_streams(None);
    drop(f);
}

/// The cable is pulled while the answer comes (RST inside the answer
/// frame): "?" - never "not sent"; after the reconnect the phone is asked
/// and says sent: one transmission, and "Send again" is refused.
#[test]
fn a_cut_answer_is_uncertain_then_found_sent_once() {
    chaos(Duration::from_secs(40), || {
        let f = FakeServer::start();
        let id = f.add_phone(
            "SMS1",
            Phone::default().with_companion(FakeCompanion::new()),
        );
        let px = ChaosProxy::start(f.addr);
        let s = connect(px.addr, id);
        let l = px.find(b"localabstract:axross-companion").unwrap();
        let at = l.down_bytes.load(Ordering::SeqCst);
        l.cut_at(Dir::Down, at + 6, Cut::Rst);
        let ob = Outbox::open(&tmp("cutanswer"), "phone:SMS1").unwrap();
        let mut e = entry(&s);
        let lease = queue(&ob, &e).unwrap();
        let r = send_leased(&s, &ob, &mut e, lease);
        assert!(matches!(r, SendResult::Uncertain(_)), "{r:?}");
        assert_eq!(e.summary(), Summary::Uncertain);
        drop(s);
        // reconnected (a new session, directly)
        let s2 = connect(f.addr, id);
        settle(&s2, &ob, &mut e, Duration::from_secs(5));
        assert!(
            matches!(e.summary(), Summary::Sent | Summary::Sending),
            "{:?}",
            e.summary()
        );
        let (r, _) = send_again(&s2, &ob, &e.client_ref);
        assert!(matches!(r, SendResult::Refused(_)), "{r:?}");
        assert_eq!(transmitted(&f, id, &e.client_ref), 1);
        drop(s2);
        end(px, f);
    });
}

/// The cable is pulled while the request goes (RST after 3 bytes of its
/// frame): the phone never had it. "?" first; then proven not sent (twice
/// not_found); "Send again" sends it, once.
#[test]
fn a_cut_request_is_proven_not_sent_and_sent_again_once() {
    chaos(Duration::from_secs(40), || {
        let f = FakeServer::start();
        let id = f.add_phone(
            "SMS1",
            Phone::default().with_companion(FakeCompanion::new()),
        );
        let px = ChaosProxy::start(f.addr);
        let s = connect(px.addr, id);
        let l = px.find(b"localabstract:axross-companion").unwrap();
        let at = l.up_bytes.load(Ordering::SeqCst);
        l.cut_at(Dir::Up, at + 3, Cut::Rst);
        let ob = Outbox::open(&tmp("cutrequest"), "phone:SMS1").unwrap();
        let mut e = entry(&s);
        let lease = queue(&ob, &e).unwrap();
        let r = send_leased(&s, &ob, &mut e, lease);
        assert!(
            matches!(r, SendResult::Uncertain(_) | SendResult::NotSent(_)),
            "{r:?}"
        );
        drop(s);
        let s2 = connect(f.addr, id);
        settle(&s2, &ob, &mut e, Duration::from_secs(5));
        assert_eq!(e.summary(), Summary::NotSent, "{:?}", e.note);
        assert_eq!(transmitted(&f, id, &e.client_ref), 0);
        let (r, _) = send_again(&s2, &ob, &e.client_ref);
        assert!(matches!(r, SendResult::Sent { .. }), "{r:?}");
        assert_eq!(transmitted(&f, id, &e.client_ref), 1);
        drop(s2);
        end(px, f);
    });
}

/// BUG-08: "never accepted" is proven by two `not_found` answers 3 s
/// apart: a time guess about requests still on their way. A request that
/// outlives its connection (held in a buffer on the way: a frozen
/// companion thread, a stalled transport, while the program already
/// reconnected) lands after the proof. The outbox says "not sent: never
/// accepted by the phone" and the SMS went. Send again is safe (the
/// client_ref dedups it), but the user was told a falsehood and may write
/// the message anew.
#[test]
#[ignore = "BUG-08: the time-based not_found proof is wrong when the request lands after it"]
fn a_request_that_outlives_its_connection_is_never_proven_not_sent() {
    chaos(Duration::from_secs(40), || {
        let f = FakeServer::start();
        let id = f.add_phone(
            "SMS1",
            Phone::default().with_companion(FakeCompanion::new()),
        );
        let px = ChaosProxy::start(f.addr);
        let s = connect(px.addr, id);
        let l = px.find(b"localabstract:axross-companion").unwrap();
        // what the program writes from here is kept on the way
        l.set_flow(Dir::Up, Flow::Hold);
        let ob = Outbox::open(&tmp("late"), "phone:SMS1").unwrap();
        let mut e = entry(&s);
        let lease = queue(&ob, &e).unwrap();
        let l2 = l.clone();
        let cutter = std::thread::spawn(move || {
            assert!(eventually(Duration::from_secs(3), || l2.held_len() > 0));
            // the program's side is reset; the request is still on its way
            l2.reset_client();
        });
        let r = send_leased(&s, &ob, &mut e, lease);
        cutter.join().unwrap();
        assert!(matches!(r, SendResult::Uncertain(_)), "{r:?}");
        drop(s);
        let s2 = connect(f.addr, id);
        settle(&s2, &ob, &mut e, Duration::from_secs(5));
        let proven = e.summary();
        // ... and now the request arrives
        l.release();
        assert!(eventually(Duration::from_secs(3), || transmitted(
            &f,
            id,
            &e.client_ref
        ) == 1));
        settle(&s2, &ob, &mut e, Duration::from_secs(1));
        let after = ob.get(&e.client_ref).unwrap().unwrap().summary();
        drop(s2);
        end(px, f);
        assert_ne!(
            proven,
            Summary::NotSent,
            "proven \"never accepted\" - then the phone sent it (now {after:?})"
        );
    });
}

/// A companion killed by the OS right after it took the send (the answer
/// never comes): "?" first, then - the companion restarted with its store -
/// the send is found: sent once, never twice.
#[test]
fn a_companion_killed_after_accepting_is_found_sent() {
    chaos(Duration::from_secs(40), || {
        let f = FakeServer::start();
        let c = FakeCompanion {
            drop_send_answer: true,
            ..FakeCompanion::new()
        };
        let id = f.add_phone("SMS1", Phone::default().with_companion(c));
        let px = ChaosProxy::start(f.addr);
        let s = connect(px.addr, id);
        let ob = Outbox::open(&tmp("killed"), "phone:SMS1").unwrap();
        let mut e = entry(&s);
        let lease = queue(&ob, &e).unwrap();
        let r = send_leased(&s, &ob, &mut e, lease);
        assert!(matches!(r, SendResult::Uncertain(_)), "{r:?}");
        drop(s);
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_mut()
            .unwrap()
            .drop_send_answer = false;
        let s2 = connect(f.addr, id);
        settle(&s2, &ob, &mut e, Duration::from_secs(5));
        assert!(matches!(e.summary(), Summary::Sent | Summary::Sending));
        let (r, _) = send_again(&s2, &ob, &e.client_ref);
        assert!(matches!(r, SendResult::Refused(_)), "{r:?}");
        assert_eq!(transmitted(&f, id, &e.client_ref), 1);
        drop(s2);
        end(px, f);
    });
}
