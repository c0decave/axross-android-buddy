//! The send rules against the fake companion: lost answers, refusals, the
//! clock-free proof, a lost store, a dropped send, two processes, and a
//! real SIGKILL of a sending process (a child of this test binary).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::setup::{self, Trust};
use buddy_companion::{Session, Token};
use buddy_device::Device;
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use buddy_messages::{
    Entry, Outbox, Phase, SendResult, State, Summary, queue, resolve, send, send_leased,
};

const DEV: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

fn connect(addr: std::net::SocketAddr, serial: &str, id: u64) -> Session {
    let adb = Adb::new(Server::new(addr).unwrap());
    let t = Transport {
        serial: serial.into(),
        transport_id: Some(id),
    };
    let d = Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(5))).unwrap();
    let i = setup::find(&d, DEV).unwrap();
    let token = Token::generate();
    setup::start(&d, &i, &token).unwrap();
    setup::connect(&d, &i, &token, "test", Duration::from_secs(5)).unwrap()
}

fn tmp(n: &str) -> PathBuf {
    let d = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-msg-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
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

#[test]
fn a_send_and_its_events() {
    let f = FakeServer::start();
    let id = f.add_phone("M1", Phone::default().with_companion(FakeCompanion::new()));
    let s = connect(f.addr, "M1", id);
    let ob = Outbox::open(&tmp("plain"), "phone:M1").unwrap();
    let mut e = entry(&s);
    let lease = queue(&ob, &e).unwrap();
    assert!(matches!(
        send_leased(&s, &ob, &mut e, lease),
        SendResult::Sent {
            duplicate: false,
            ..
        }
    ));
    assert_eq!(e.summary(), Summary::Sending);
    let ev = s.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(ev.name, "sms.sent");
    assert!(buddy_messages::apply_event(&mut e, &ev.name, &ev.data));
    assert_eq!(e.summary(), Summary::Sent);
    assert_eq!(transmitted(&f, id, &e.client_ref), 1);
}

#[test]
fn a_refusal_is_proof_but_a_lost_answer_is_not() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        refuse_send: Some("rate_limited".into()),
        ..FakeCompanion::new()
    };
    let id = f.add_phone("M2", Phone::default().with_companion(c));
    let s = connect(f.addr, "M2", id);
    let ob = Outbox::open(&tmp("refuse"), "phone:M2").unwrap();
    let mut e = entry(&s);
    assert_eq!(
        send(&s, &ob, &mut e),
        SendResult::NotSent("rate_limited".into())
    );
    assert_eq!(e.summary(), Summary::NotSent);
    // the answer lost: "?" - then the phone is asked, and it was sent once
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        c.refuse_send = None;
        c.drop_send_answer = true;
    }
    let mut e = entry(&s);
    assert!(matches!(send(&s, &ob, &mut e), SendResult::Uncertain(_)));
    assert_eq!(e.summary(), Summary::Uncertain);
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .drop_send_answer = false;
    let s2 = connect(f.addr, "M2", id);
    assert!(resolve(&s2, &ob, &mut e));
    assert_eq!(e.summary(), Summary::Sent);
    // sending it again (same ref) is refused before anything goes: it is
    // sent (on disk) - never a second SMS, even once the phone has dropped
    // its record (review 1, H2)
    let r = send(&s2, &ob, &mut e);
    assert!(matches!(r, SendResult::Refused(_)), "{r:?}");
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .drop_all_sends();
    let r = send(&s2, &ob, &mut e);
    assert!(matches!(r, SendResult::Refused(_)), "{r:?}");
    assert_eq!(transmitted(&f, id, &e.client_ref), 1);
}

#[test]
fn not_sent_only_once_the_carrying_session_is_closed() {
    let f = FakeServer::start();
    let id = f.add_phone("M3", Phone::default().with_companion(FakeCompanion::new()));
    let s = connect(f.addr, "M3", id);
    let ob = Outbox::open(&tmp("proof"), "phone:M3").unwrap();
    // handed over on `s`, but the phone never got it
    let mut e = entry(&s);
    e.phase = Phase::Handed;
    e.set_all(State::Unknown);
    e.session = s.hello.session.clone().unwrap();
    ob.put(&e).unwrap();
    // `s` is open: a request of it may still arrive - "?", however often
    // and however long one asks (no timer: chaos BUG-08)
    for _ in 0..3 {
        resolve(&s, &ob, &mut e);
        assert_eq!(e.summary(), Summary::Uncertain);
    }
    // asked over a new session once `s` is closed: proven at once
    let s2 = connect(f.addr, "M3", id);
    drop(s);
    let closed = |f: &FakeServer, name: &str| {
        !f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .open_sessions
            .iter()
            .any(|x| x == name)
    };
    let t = Instant::now();
    while !closed(&f, &e.session) {
        assert!(t.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(resolve(&s2, &ob, &mut e));
    assert_eq!(e.summary(), Summary::NotSent);
    assert_eq!(e.note, buddy_messages::send::NEVER_ACCEPTED);
    // a send without the session that carried it (made before, or by a
    // companion that does not say): never proven - "?"
    let mut e = entry(&s2);
    e.phase = Phase::Handed;
    e.set_all(State::Unknown);
    ob.put(&e).unwrap();
    resolve(&s2, &ob, &mut e);
    assert_eq!(e.summary(), Summary::Uncertain);
    // another store (app data cleared): never "not sent"
    let mut e = entry(&s2);
    e.phase = Phase::Handed;
    e.set_all(State::Unknown);
    e.session = "gone:1".into();
    ob.put(&e).unwrap();
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .lose_store();
    resolve(&s2, &ob, &mut e);
    resolve(&s2, &ob, &mut e);
    assert_eq!(e.summary(), Summary::Uncertain);
}

#[test]
fn a_dropped_send_is_uncertain_not_unsent() {
    let f = FakeServer::start();
    let id = f.add_phone("M4", Phone::default().with_companion(FakeCompanion::new()));
    let s = connect(f.addr, "M4", id);
    let ob = Outbox::open(&tmp("dropped"), "phone:M4").unwrap();
    let mut e = entry(&s);
    assert!(matches!(send(&s, &ob, &mut e), SendResult::Sent { .. }));
    // the store dropped it (a phone clock set forward): dropped_through >= floor
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .drop_all_sends();
    e.set_all(State::Unknown);
    resolve(&s, &ob, &mut e);
    resolve(&s, &ob, &mut e);
    assert_eq!(e.summary(), Summary::Uncertain);
}

#[test]
fn another_process_never_proves_a_send_it_does_not_hold() {
    let f = FakeServer::start();
    // (A holds its lease for 4 s: B's three tries - each looks at a lease
    // that seems held for outbox::LOCK_SETTLE before it gives up - all fall
    // while A holds it)
    let c = FakeCompanion {
        send_delay_ms: 4000,
        no_pending: true,
        ..FakeCompanion::new()
    };
    let id = f.add_phone("M5", Phone::default().with_companion(c));
    let root = tmp("race");
    let a = Outbox::open(&root, "phone:M5").unwrap();
    let s_a = connect(f.addr, "M5", id);
    let mut e = entry(&s_a);
    let lease = queue(&a, &e).unwrap();
    let mut ea = e.clone();
    let sender = std::thread::spawn(move || send_leased(&s_a, &a, &mut ea, lease));
    std::thread::sleep(Duration::from_millis(300));
    // process B: the same folder, its own files and locks
    let b = Outbox::open(&root, "phone:M5").unwrap();
    let s_b = connect(f.addr, "M5", id);
    let (loaded, _) = b.load().unwrap();
    let mut eb = loaded
        .into_iter()
        .find(|x| x.client_ref == e.client_ref)
        .unwrap();
    for _ in 0..3 {
        assert!(
            !resolve(&s_b, &b, &mut eb),
            "B must leave it alone while A holds it"
        );
    }
    assert!(matches!(sender.join().unwrap(), SendResult::Sent { .. }));
    let (loaded, _) = b.load().unwrap();
    e = loaded
        .into_iter()
        .find(|x| x.client_ref == e.client_ref)
        .unwrap();
    resolve(&s_b, &b, &mut e);
    assert_eq!(e.summary(), Summary::Sent);
    assert_eq!(transmitted(&f, id, &e.client_ref), 1);
}

// --- a real SIGKILL ---

/// The child: sends one message (or stops before) and waits to be killed.
#[test]
fn sigkill_child() {
    let Ok(mode) = std::env::var("BUDDY_SIGKILL_CHILD") else {
        return;
    };
    let addr = std::env::var("BUDDY_FAKE_ADDR").unwrap().parse().unwrap();
    let id: u64 = std::env::var("BUDDY_FAKE_ID").unwrap().parse().unwrap();
    let dir = PathBuf::from(std::env::var("BUDDY_OUTBOX").unwrap());
    let s = connect(addr, "KILL", id);
    let ob = Outbox::open(&dir, "phone:KILL").unwrap();
    let mut e = entry(&s);
    let lease = queue(&ob, &e).unwrap();
    if mode == "before" {
        std::thread::sleep(Duration::from_secs(60));
    }
    send_leased(&s, &ob, &mut e, lease);
    std::thread::sleep(Duration::from_secs(60));
}

fn the_entry(dir: &Path) -> Option<Entry> {
    let ob = Outbox::open(dir, "phone:KILL").ok()?;
    ob.load().ok()?.0.into_iter().next()
}

fn kill_at(mode: &str, when: impl Fn(&Entry) -> bool) -> (FakeServer, u64, PathBuf) {
    let f = FakeServer::start();
    let c = FakeCompanion {
        send_delay_ms: 2000,
        ..FakeCompanion::new()
    };
    let id = f.add_phone("KILL", Phone::default().with_companion(c));
    let dir = tmp(&format!("kill-{mode}"));
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sigkill_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("BUDDY_SIGKILL_CHILD", mode)
        .env("BUDDY_FAKE_ADDR", f.addr.to_string())
        .env("BUDDY_FAKE_ID", id.to_string())
        .env("BUDDY_OUTBOX", &dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let t = Instant::now();
    while !the_entry(&dir).is_some_and(|e| when(&e)) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the child did not get there"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    // SIGKILL on unix (TerminateProcess on Windows): no destructor runs
    child.kill().unwrap();
    child.wait().unwrap();
    (f, id, dir)
}

#[test]
fn killed_before_the_hand_over_is_not_sent() {
    let (f, id, dir) = kill_at("before", |e| e.phase == Phase::Queued);
    let mut e = the_entry(&dir).unwrap();
    let s = connect(f.addr, "KILL", id);
    let ob = Outbox::open(&dir, "phone:KILL").unwrap();
    assert!(resolve(&s, &ob, &mut e));
    assert_eq!(e.summary(), Summary::NotSent);
    assert_eq!(transmitted(&f, id, &e.client_ref), 0);
}

#[test]
fn killed_while_the_phone_accepts_is_found_sent_once() {
    let (f, id, dir) = kill_at("during", |e| e.phase == Phase::Handed);
    let mut e = the_entry(&dir).unwrap();
    // after a restart: "?" until the phone says
    assert_eq!(e.states, vec![State::Sending]);
    let s = connect(f.addr, "KILL", id);
    let ob = Outbox::open(&dir, "phone:KILL").unwrap();
    let t = Instant::now();
    while e.summary() != Summary::Sent {
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", e.summary());
        resolve(&s, &ob, &mut e);
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(transmitted(&f, id, &e.client_ref), 1);
}

/// Chaos BUG-08: a send proven never accepted is asked about once more at
/// the next connect - if the phone has it after all, the outbox says so.
#[test]
fn a_not_sent_send_is_asked_about_again_and_corrected() {
    let f = FakeServer::start();
    let id = f.add_phone("M11", Phone::default().with_companion(FakeCompanion::new()));
    let s = connect(f.addr, "M11", id);
    let ob = Outbox::open(&tmp("m11"), "phone:M11").unwrap();
    let mut e = entry(&s);
    assert!(matches!(send(&s, &ob, &mut e), SendResult::Sent { .. }));
    // (as if it had been proven never accepted)
    e.phase = Phase::Done;
    e.set_all(State::NotSent);
    e.note = buddy_messages::send::NEVER_ACCEPTED.into();
    ob.put(&e).unwrap();
    assert!(buddy_messages::recheck_not_sent(&s, &ob, &mut e));
    assert!(
        matches!(e.summary(), Summary::Sent | Summary::Sending),
        "{:?}",
        e.summary()
    );
    let mut kept = buddy_messages::outbox::kept_form(&e);
    let disk = ob.get(&e.client_ref).unwrap().unwrap();
    kept.done_ms = disk.done_ms;
    assert_eq!(disk, kept);
    // (sent: its text and number are not kept on this computer)
    assert!(disk.text.is_empty() && disk.recipients.iter().all(|r| r == "•••"));
    // asked again: nothing more to correct
    assert!(!buddy_messages::recheck_not_sent(&s, &ob, &mut e));
    assert_eq!(transmitted(&f, id, &e.client_ref), 1);
}

/// Review 1, H2 under stress (CI run 48631013349): a send resolved as sent
/// is refused again and again - 1000 times, from two connections in turn,
/// resolved again now and then - while this process starts child processes
/// all the time (each holds a copy of the open lease files until its exec:
/// a lease let go looked held, and a resend answered "busy"). Every time:
/// refused, never sent again, never "busy".
#[cfg(unix)]
#[test]
fn a_sent_send_is_refused_a_thousand_times_while_processes_start() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let f = FakeServer::start();
    let c = FakeCompanion {
        drop_send_answer: true,
        ..FakeCompanion::new()
    };
    let id = f.add_phone("M12", Phone::default().with_companion(c));
    let s = connect(f.addr, "M12", id);
    let ob = Outbox::open(&tmp("hammer"), "phone:M12").unwrap();
    let mut e = entry(&s);
    assert!(matches!(send(&s, &ob, &mut e), SendResult::Uncertain(_)));
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .drop_send_answer = false;
    let s2 = connect(f.addr, "M12", id);
    assert!(resolve(&s2, &ob, &mut e));
    assert_eq!(e.summary(), Summary::Sent);
    // child processes started all the time, beside it
    let stop = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicUsize::new(0));
    let spawner = {
        let (stop, started) = (stop.clone(), started.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let _ = std::process::Command::new("true").status();
                started.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    let mut other = Vec::new();
    for i in 0..1000 {
        let on = if i % 2 == 0 { &s } else { &s2 };
        if i % 100 == 50 {
            resolve(on, &ob, &mut e);
            assert_eq!(e.summary(), Summary::Sent, "resolved again, try {i}");
        }
        match send(on, &ob, &mut e) {
            SendResult::Refused(_) => {}
            r => other.push((i, r)),
        }
    }
    stop.store(true, Ordering::SeqCst);
    spawner.join().unwrap();
    eprintln!(
        "1000 resends, {} child processes started meanwhile",
        started.load(Ordering::SeqCst)
    );
    assert!(started.load(Ordering::SeqCst) > 0);
    assert!(other.is_empty(), "not refused: {other:?}");
    assert_eq!(transmitted(&f, id, &e.client_ref), 1);
}
