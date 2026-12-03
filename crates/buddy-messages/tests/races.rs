//! Buddy review 1, H2/H3/M10/L15: two processes on one outbox, twins, the
//! proof's clock, recipients reported already, and the outbox's upkeep.
//! Each `Outbox` handle stands for one process: leases are locks on their
//! own open file, so two handles in one process conflict exactly as two
//! processes do. R1-R4 are the review's repros (repro/msg/tests/races.rs),
//! kept close to their words; `old_worker_send_again` is the worker's send
//! again as it was, decided on a copy held in memory.

use std::path::PathBuf;
use std::time::Duration;

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::setup::{self, Trust};
use buddy_companion::{Session, Token};
use buddy_device::Device;
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use buddy_messages::{
    Entry, Outbox, Phase, SendResult, State, Summary, queue, resolve, send, send_again, send_leased,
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
        .join(format!("buddy-race-{n}-{}", std::process::id()));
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

fn on_disk(ob: &Outbox, r: &str) -> Entry {
    ob.get(r).unwrap().unwrap()
}

/// The GUI worker's send again before the fix: decided on its own copy.
fn old_worker_send_again(s: &Session, ob: &Outbox, mine: &Entry) -> Option<SendResult> {
    if mine.summary() != Summary::NotSent {
        return None;
    }
    let mut e = mine.clone();
    e.phase = Phase::Queued;
    e.set_all(State::Queued);
    e.note.clear();
    let lease = queue(ob, &e).ok()?;
    Some(send_leased(s, ob, &mut e, lease))
}

/// R1: B loaded the send while it was Queued; A sends it. B's check with
/// its stale copy must not prove it "not sent".
#[test]
fn r1_stale_queued_copy_never_proves_a_sent_send_not_sent() {
    let f = FakeServer::start();
    let id = f.add_phone("R1", Phone::default().with_companion(FakeCompanion::new()));
    let root = tmp("r1");
    let a = Outbox::open(&root, "phone:R1").unwrap();
    let b = Outbox::open(&root, "phone:R1").unwrap();
    let s_a = connect(f.addr, "R1", id);
    let s_b = connect(f.addr, "R1", id);
    let mut e = entry(&s_a);
    let lease = queue(&a, &e).unwrap();
    let mut stale = on_disk(&b, &e.client_ref);
    assert_eq!(stale.phase, Phase::Queued);
    assert!(matches!(
        send_leased(&s_a, &a, &mut e, lease),
        SendResult::Sent { .. }
    ));
    assert_eq!(transmitted(&f, id, &e.client_ref), 1);
    resolve(&s_b, &b, &mut stale);
    let disk = on_disk(&a, &e.client_ref);
    assert_ne!(disk.summary(), Summary::NotSent, "{:?}", disk);
    assert!(
        matches!(disk.summary(), Summary::Sending | Summary::Sent),
        "{:?}",
        disk.summary()
    );
    // and B's copy is the one on disk now (as it is kept: a sent send's
    // text and number are not - 012-privacy L4)
    let mut kept = buddy_messages::outbox::kept_form(&stale);
    kept.done_ms = disk.done_ms;
    assert_eq!(kept, disk);
}

/// R2: both saw a refusal; A sends again (sent). B's stale "not sent"
/// must never send a second SMS, also after the phone dropped its record.
#[test]
fn r2_stale_not_sent_copy_never_sends_twice() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        refuse_send: Some("rate_limited".into()),
        ..FakeCompanion::new()
    };
    let id = f.add_phone("R2", Phone::default().with_companion(c));
    let root = tmp("r2");
    let a = Outbox::open(&root, "phone:R2").unwrap();
    let b = Outbox::open(&root, "phone:R2").unwrap();
    let s_a = connect(f.addr, "R2", id);
    let mut e = entry(&s_a);
    assert!(matches!(send(&s_a, &a, &mut e), SendResult::NotSent(_)));
    let b_copy = on_disk(&b, &e.client_ref);
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .refuse_send = None;
    let (r, _) = send_again(&s_a, &a, &e.client_ref);
    assert!(
        matches!(
            r,
            SendResult::Sent {
                duplicate: false,
                ..
            }
        ),
        "{r:?}"
    );
    assert_eq!(transmitted(&f, id, &e.client_ref), 1);
    // a day later the phone has dropped it
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .drop_all_sends();
    let s_b = connect(f.addr, "R2", id);
    // the worker as it was (its own copy): refused when queued
    assert_eq!(old_worker_send_again(&s_b, &b, &b_copy), None);
    // the worker now: decided on disk
    let (r, _) = send_again(&s_b, &b, &e.client_ref);
    assert!(matches!(r, SendResult::Refused(_)), "{r:?}");
    assert_eq!(transmitted(&f, id, &e.client_ref), 1, "one SMS");
}

/// R3: two phones, one serial, both attached, one outbox folder (as the
/// old key "phone:<serial>" made it): phone B never sends phone A's
/// message and never rewrites A's sends.
#[test]
fn r3_twins_never_act_on_each_others_sends() {
    let f = FakeServer::start();
    let ca = FakeCompanion {
        refuse_send: Some("rate_limited".into()),
        ..FakeCompanion::new()
    };
    let cb = FakeCompanion {
        store: "b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0".into(),
        ..FakeCompanion::new()
    };
    let serial = "0123456789ABCDEF";
    let ia = f.add_phone(serial, Phone::default().with_companion(ca));
    let ib = f.add_phone(serial, Phone::default().with_companion(cb));
    let root = tmp("r3");
    let key = format!("phone:{serial}");
    let oa = Outbox::open(&root, &key).unwrap();
    let ob = Outbox::open(&root, &key).unwrap();
    let sa = connect(f.addr, serial, ia);
    let sb = connect(f.addr, serial, ib);
    // (a) A's send, refused (proven not sent); B tries to send it again
    let mut e = entry(&sa);
    assert!(matches!(send(&sa, &oa, &mut e), SendResult::NotSent(_)));
    let seen_by_b = on_disk(&ob, &e.client_ref);
    let r = old_worker_send_again(&sb, &ob, &seen_by_b);
    assert!(
        !matches!(r, Some(SendResult::Sent { .. })),
        "the old worker's way: {r:?}"
    );
    assert_eq!(transmitted(&f, ib, &e.client_ref), 0, "B never sends A's");
    let (r, _) = send_again(&sb, &ob, &e.client_ref);
    assert!(matches!(r, SendResult::Refused(_)), "{r:?}");
    assert_eq!(transmitted(&f, ib, &e.client_ref), 0, "B never sends A's");
    // A still can
    f.phone(ia)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .refuse_send = None;
    let (r, _) = send_again(&sa, &oa, &e.client_ref);
    assert!(matches!(r, SendResult::Sent { .. }), "{r:?}");
    assert_eq!(transmitted(&f, ia, &e.client_ref), 1);
    // (b) A's accepted send; B's check never touches it
    let mut e2 = entry(&sa);
    assert!(matches!(send(&sa, &oa, &mut e2), SendResult::Sent { .. }));
    let before = on_disk(&oa, &e2.client_ref);
    let mut b2 = before.clone();
    b2.set_all(State::Unknown); // (B saw it as "?")
    for _ in 0..3 {
        resolve(&sb, &ob, &mut b2);
    }
    assert_eq!(on_disk(&oa, &e2.client_ref), before, "B rewrote A's send");
}

/// R4: a not_found without proof leaves recipients reported "sent" alone.
#[test]
fn r4_unproven_not_found_keeps_sent_recipients() {
    let f = FakeServer::start();
    let id = f.add_phone("R4", Phone::default().with_companion(FakeCompanion::new()));
    let ob = Outbox::open(&tmp("r4"), "phone:R4").unwrap();
    let s = connect(f.addr, "R4", id);
    let sends = s.hello.sends.clone().unwrap();
    let mut e = Entry::new(
        vec!["+1555".into(), "+1556".into()],
        "x".into(),
        -1,
        sends.store,
        sends.next_id,
    );
    assert!(matches!(send(&s, &ob, &mut e), SendResult::Sent { .. }));
    e.states = vec![State::Sent, State::Accepted];
    ob.put(&e).unwrap();
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .lose_store();
    resolve(&s, &ob, &mut e);
    assert_eq!(e.states, vec![State::Sent, State::Unknown]);
    assert_eq!(on_disk(&ob, &e.client_ref).states, e.states);
}

/// M10, and chaos BUG-08: nothing of a proof is taken from disk or from a
/// clock - an old file carrying a "first seen" time from long ago proves
/// nothing, and neither do repeated sightings while the session that
/// carried the send is open.
#[test]
fn the_not_found_proof_takes_no_time_from_disk() {
    let f = FakeServer::start();
    let id = f.add_phone("M10", Phone::default().with_companion(FakeCompanion::new()));
    let s = connect(f.addr, "M10", id);
    let ob = Outbox::open(&tmp("m10"), "phone:M10").unwrap();
    let mut e = entry(&s);
    e.phase = Phase::Handed;
    e.set_all(State::Unknown);
    e.session = s.hello.session.clone().unwrap();
    ob.put(&e).unwrap();
    // as the old format wrote it: first seen at 1 ms after 1970
    let p = ob.dir.join(format!("{}.json", e.client_ref));
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    v["not_found_at"] = serde_json::json!(1);
    std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
    for _ in 0..3 {
        resolve(&s, &ob, &mut e);
        assert_eq!(
            e.summary(),
            Summary::Uncertain,
            "proven while its session is open"
        );
    }
    // nothing of the proof is written
    let text = std::fs::read_to_string(&p).unwrap();
    assert!(!text.contains("not_found_at"), "{text}");
}

/// One process serves an outbox; the others look only.
#[test]
fn one_owner_per_outbox() {
    let root = tmp("owner");
    let a = Outbox::open(&root, "phone:O").unwrap();
    let b = Outbox::open(&root, "phone:O").unwrap();
    let ca = a.claim().unwrap();
    assert!(ca.is_some());
    assert!(b.claim().unwrap().is_none());
    drop(ca);
    assert!(b.claim().unwrap().is_some());
}

/// L15: a file that can't be read now is not torn: it stays and is said;
/// a torn one goes to .corrupt.
#[test]
fn an_unreadable_file_is_not_called_torn() {
    let ob = Outbox::open(&tmp("unread"), "phone:U").unwrap();
    // (a folder where the file should be: reading fails, as a busy or
    // permission-denied file does)
    std::fs::create_dir(ob.dir.join("abcdef.json")).unwrap();
    std::fs::write(ob.dir.join("torn.json"), b"{\"client_ref\": ").unwrap();
    let (l, c) = ob.load().unwrap();
    assert!(l.is_empty());
    assert!(
        c.iter()
            .any(|n| n.starts_with("abcdef.json (could not be read")),
        "{c:?}"
    );
    assert!(c.contains(&"torn.json".to_owned()), "{c:?}");
    assert!(ob.dir.join("abcdef.json").is_dir(), "moved away");
    assert!(!ob.dir.join("torn.json").exists());
}

/// L15: Done sends from long ago and lease files of sends that are gone
/// are tidied up; open sends and held leases never.
#[test]
fn the_outbox_is_tidied_up() {
    let ob = Outbox::open(&tmp("tidy"), "phone:T").unwrap();
    let claim = ob.claim().unwrap().unwrap();
    let mut old = Entry::new(vec!["+1".into()], "old".into(), -1, "s".into(), 1);
    old.phase = Phase::Done;
    old.set_all(State::Sent);
    old.created_ms = 1_000;
    // (done long ago: kept 30 days from when it was done)
    old.done_ms = 2_000;
    ob.put(&old).unwrap();
    let mut open = Entry::new(vec!["+1".into()], "open".into(), -1, "s".into(), 1);
    open.phase = Phase::Handed;
    open.set_all(State::Unknown);
    open.created_ms = 1_000;
    ob.put(&open).unwrap();
    drop(ob.lease("gone1").unwrap());
    let held = ob.lease("gone2").unwrap();
    assert_eq!(ob.tidy(&claim).unwrap(), 1);
    let (l, _) = ob.load().unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].client_ref, open.client_ref, "an open send stays");
    assert!(!ob.dir.join("gone1.lease").exists());
    assert!(ob.dir.join("gone2.lease").exists(), "a held lease stays");
    drop(held);
}

/// L15: stopped between queueing and the hand-over: proven not sent.
#[test]
fn cancelled_before_the_hand_over_is_not_sent() {
    let ob = Outbox::open(&tmp("cancel"), "phone:C").unwrap();
    let mut e = Entry::new(vec!["+1".into()], "x".into(), -1, "s".into(), 1);
    let lease = queue(&ob, &e).unwrap();
    buddy_messages::cancel_queued(&ob, &mut e, lease, "stopped before sending it");
    let d = on_disk(&ob, &e.client_ref);
    assert_eq!(d.summary(), Summary::NotSent);
    assert_eq!(d.phase, Phase::Done);
}

/// Review 2, N-L3: Forget takes the send's lease; a send in flight is not
/// forgotten under its owner.
#[test]
fn forget_waits_for_the_lease() {
    let root = tmp("forget");
    let owner = Outbox::open(&root, "phone:X:android_id:abc").unwrap();
    let view = Outbox::open(&root, "phone:X:android_id:abc").unwrap();
    let mut e = Entry::new(vec!["+15550100".into()], "hi".into(), -1, "store".into(), 5);
    owner.put(&e).unwrap();
    let lease = owner.lease(&e.client_ref).unwrap().expect("lease");
    e.phase = Phase::Handed;
    e.set_all(State::Sending);
    owner.put(&e).unwrap();
    let err = view.forget(&e.client_ref).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
    e.set_all(State::Accepted);
    owner.put(&e).unwrap();
    drop(lease);
    assert!(owner.get(&e.client_ref).unwrap().is_some());
    // once nobody holds it: forgotten
    view.forget(&e.client_ref).unwrap();
    assert!(owner.get(&e.client_ref).unwrap().is_none());
}
