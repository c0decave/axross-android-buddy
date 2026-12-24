//! Perf round 5: the identity guard remembers "same phone" for 2 s, never
//! past a device-list change, reconnect, transport change, server restart
//! or failed command, and never a failed check.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::{Device, IDENTITY_TTL};
use buddy_fake::{FakeServer, Phone};

fn adb(f: &FakeServer) -> Adb {
    Adb::new(Server::new(f.addr).unwrap())
}

fn open(f: &FakeServer, serial: &str, id: u64) -> Device {
    Device::open(
        &adb(f),
        &Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap()
}

/// A device-list follower, as the GUI always runs one. The answer of the
/// identity guard is only remembered while it runs.
struct Follower(Cancel, Option<std::thread::JoinHandle<()>>);

fn follow(a: &Adb) -> Follower {
    let cancel = Cancel::new();
    let (a2, c2) = (a.clone(), cancel.clone());
    let h = std::thread::spawn(move || {
        let _ = a2.track_devices(&Ctl::until_cancelled().with_cancel(&c2), |_| true);
    });
    // (its counted start is before its first connect: wait for it to show)
    let t0 = Instant::now();
    while !a.following() && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(a.following());
    std::thread::sleep(Duration::from_millis(100));
    Follower(cancel, Some(h))
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.0.cancel();
        if let Some(h) = self.1.take() {
            let _ = h.join();
        }
    }
}

fn reads(f: &FakeServer, id: u64) -> u32 {
    f.phone(id).lock().unwrap().android_id_reads
}

fn same(d: &Device) -> Result<(), String> {
    d.still_same(&Cancel::new()).map_err(|e| e.to_string())
}

#[test]
fn a_second_check_within_two_seconds_does_not_ask_the_phone() {
    let f = FakeServer::start();
    let id = f.add_phone("C1", Phone::default());
    let _fl = follow(&adb(&f));
    let d = open(&f, "C1", id);
    let base = reads(&f, id);
    for _ in 0..50 {
        same(&d).unwrap();
    }
    assert_eq!(reads(&f, id), base + 1);
    // a clone shares the answer
    same(&d.clone()).unwrap();
    assert_eq!(reads(&f, id), base + 1);
}

#[test]
fn the_answer_expires_after_two_seconds() {
    let f = FakeServer::start();
    let id = f.add_phone("C2", Phone::default());
    let _fl = follow(&adb(&f));
    let d = open(&f, "C2", id);
    let base = reads(&f, id);
    same(&d).unwrap();
    std::thread::sleep(IDENTITY_TTL + Duration::from_millis(150));
    same(&d).unwrap();
    assert_eq!(reads(&f, id), base + 2);
}

#[test]
fn a_change_of_the_device_list_for_this_phone_asks_again_another_phones_does_not() {
    let f = FakeServer::start();
    let id = f.add_phone("C3", Phone::default());
    let a = adb(&f);
    let _fl = follow(&a);
    let ctl = Ctl::timeout(Duration::from_secs(5));
    a.devices(&ctl).unwrap();
    let d = open(&f, "C3", id);
    let base = reads(&f, id);
    same(&d).unwrap();
    // another phone appears: not this phone's business
    f.add_phone("OTHER", Phone::default());
    a.devices(&ctl).unwrap();
    same(&d).unwrap();
    assert_eq!(reads(&f, id), base + 1);
    // this phone goes offline and comes back
    f.set_state(id, "offline");
    a.devices(&ctl).unwrap();
    f.set_state(id, "device");
    a.devices(&ctl).unwrap();
    same(&d).unwrap();
    assert_eq!(reads(&f, id), base + 2);
}

#[test]
fn a_new_transport_id_is_refused_and_the_new_one_is_read_afresh() {
    let f = FakeServer::start();
    let id = f.add_phone("C4", Phone::default());
    let a = adb(&f);
    let _fl = follow(&a);
    let ctl = Ctl::timeout(Duration::from_secs(5));
    a.devices(&ctl).unwrap();
    let d = open(&f, "C4", id);
    same(&d).unwrap();
    let id2 = f.replug(id);
    assert_ne!(id, id2);
    assert!(same(&d).is_err(), "the old transport is gone");
    a.devices(&ctl).unwrap();
    let d2 = open(&f, "C4", id2);
    let base = reads(&f, id2);
    same(&d2).unwrap();
    assert_eq!(reads(&f, id2), base + 1);
}

#[test]
fn a_swap_of_twins_is_caught_before_the_next_command() {
    let f = FakeServer::start();
    let ida = f.add_phone("TWIN", Phone::new("A"));
    let idb = f.add_phone("TWIN", Phone::new("B"));
    let a = adb(&f);
    let _fl = follow(&a);
    let ctl = Ctl::timeout(Duration::from_secs(5));
    a.devices(&ctl).unwrap();
    let d = open(&f, "TWIN", ida);
    same(&d).unwrap();
    // the ids swap behind the serial (as after a server restart)
    f.swap_ids(ida, idb);
    // the list is followed: the change is seen, the next check asks
    a.devices(&ctl).unwrap();
    let e = same(&d).unwrap_err();
    assert!(e.contains("identity changed"), "{e}");
    // and a failed check is not remembered
    let e = same(&d).unwrap_err();
    assert!(e.contains("identity changed"), "{e}");
}

#[test]
fn a_followed_list_that_ends_with_a_server_restart_voids_the_answer() {
    let f = FakeServer::start();
    let ida = f.add_phone("TW2", Phone::new("A"));
    let idb = f.add_phone("TW2", Phone::new("B"));
    let a = adb(&f);
    let cancel = Cancel::new();
    let (a2, c2) = (a.clone(), cancel.clone());
    let h = std::thread::spawn(move || {
        a2.track_devices(
            &Ctl::timeout(Duration::from_secs(10)).with_cancel(&c2),
            |_| true,
        )
    });
    std::thread::sleep(Duration::from_millis(300));
    let d = open(&f, "TW2", ida);
    same(&d).unwrap();
    // restart: ids anew from 1 in list order, then the two swap
    f.restart();
    f.swap_ids(1, 2);
    let t0 = Instant::now();
    while !h.is_finished() && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(h.is_finished());
    let _ = h.join().unwrap();
    cancel.cancel();
    let _ = idb;
    // transport ida (1) now leads to B
    let e = same(&d).unwrap_err();
    assert!(e.contains("identity changed"), "{e}");
}

#[test]
fn a_failed_command_voids_the_answer() {
    let f = FakeServer::start();
    let id = f.add_phone("C6", Phone::default());
    let _fl = follow(&adb(&f));
    let d = open(&f, "C6", id);
    let base = reads(&f, id);
    same(&d).unwrap();
    f.set_state(id, "offline");
    let r = d.text(&buddy_device::Cmd::new("echo").lit("x"));
    assert!(r.is_err());
    f.set_state(id, "device");
    f.phone(id).lock().unwrap().android_id = "0123456789abcdef".into();
    let e = same(&d).unwrap_err();
    assert!(e.contains("identity changed"), "{e}");
    assert!(reads(&f, id) > base + 1);
}

#[test]
fn a_failed_check_is_never_remembered() {
    let f = FakeServer::start();
    let id = f.add_phone("C7", Phone::default());
    let _fl = follow(&adb(&f));
    let d = open(&f, "C7", id);
    f.phone(id).lock().unwrap().android_id_glitches = 2;
    let e = same(&d).unwrap_err();
    assert!(e.contains("did not say"), "{e}");
    // the very next one asks again (no glitch left) and is fine
    same(&d).unwrap();
    // and now it is remembered
    let n = reads(&f, id);
    same(&d).unwrap();
    assert_eq!(reads(&f, id), n);
}

#[test]
fn many_threads_share_one_device() {
    let f = FakeServer::start();
    let id = f.add_phone("C8", Phone::default());
    let _fl = follow(&adb(&f));
    let d = Arc::new(open(&f, "C8", id));
    let base = reads(&f, id);
    let bad = Arc::new(AtomicBool::new(false));
    let hs: Vec<_> = (0..8)
        .map(|_| {
            let (d, bad) = (d.clone(), bad.clone());
            std::thread::spawn(move || {
                for _ in 0..100 {
                    if d.still_same(&Cancel::new()).is_err() {
                        bad.store(true, Ordering::SeqCst);
                    }
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert!(!bad.load(Ordering::SeqCst));
    // (threads that start together may each read once; never one per call)
    let n = reads(&f, id) - base;
    assert!((1..=8).contains(&n), "{n} reads for 800 checks");
}

#[test]
fn without_a_follower_every_check_asks_the_phone() {
    let f = FakeServer::start();
    let id = f.add_phone("N1", Phone::default());
    let a = adb(&f);
    assert!(!a.following());
    let d = open(&f, "N1", id);
    let base = reads(&f, id);
    for _ in 0..5 {
        same(&d).unwrap();
    }
    assert_eq!(reads(&f, id), base + 5);
}

#[test]
fn a_follower_that_ends_ends_the_remembering() {
    let f = FakeServer::start();
    let id = f.add_phone("N2", Phone::default());
    let a = adb(&f);
    let d = open(&f, "N2", id);
    let base = reads(&f, id);
    {
        let _fl = follow(&a);
        same(&d).unwrap();
        same(&d).unwrap();
        assert_eq!(reads(&f, id), base + 1);
    }
    assert!(!a.following());
    same(&d).unwrap();
    same(&d).unwrap();
    assert_eq!(reads(&f, id), base + 3);
}

#[test]
fn twins_swapped_by_a_server_restart_are_caught_without_a_follower() {
    let f = FakeServer::start();
    let ida = f.add_phone("TW3", Phone::new("A"));
    let _idb = f.add_phone("TW3", Phone::new("B"));
    let d = open(&f, "TW3", ida);
    same(&d).unwrap();
    // restart (ids anew from 1) and the two swap, nobody follows the list:
    // the very next check, well within the 2 s, sees another phone
    f.restart();
    f.swap_ids(1, 2);
    let e = same(&d).unwrap_err();
    assert!(e.contains("identity changed"), "{e}");
}

#[test]
fn a_transport_without_an_id_is_read_strictly() {
    let f = FakeServer::start();
    let id = f.add_phone("N3", Phone::default());
    let a = adb(&f);
    let _fl = follow(&a);
    let d = Device::open(
        &a,
        &Transport {
            serial: "N3".into(),
            transport_id: None,
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    let base = reads(&f, id);
    for _ in 0..4 {
        same(&d).unwrap();
    }
    assert_eq!(reads(&f, id), base + 4);
}

#[test]
fn a_stream_that_breaks_midway_voids_the_answer() {
    // (review F4) not only shell: a sync connection that dies
    let f = FakeServer::start();
    let id = f.add_phone("N4", Phone::default());
    let a = adb(&f);
    let _fl = follow(&a);
    let d = open(&f, "N4", id);
    same(&d).unwrap();
    let ep = a.link_epoch(&d.t);
    let mut c = a
        .open(&d.t, b"sync:", &Ctl::timeout(Duration::from_secs(5)))
        .unwrap();
    f.restart();
    let mut b = [0u8; 8];
    assert!(c.read_exact(&mut b).is_err());
    assert_ne!(a.link_epoch(&d.t), ep);
}
