//! `adb sideload` against the fake recovery: the host protocol's blocks
//! (one asked twice), the old protocol, a refused package, an unplug and a
//! Stop in the middle.

use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use buddy_adb::sideload::{Outcome, sideload};
use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_fake::{FakeServer, FakeSideload, Phone};

fn package(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 256) as u8).collect()
}

fn setup(cfg: FakeSideload) -> (FakeServer, Adb, Transport, Arc<Mutex<Phone>>) {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_6");
    p.sideload = Some(cfg);
    let phone = Arc::new(Mutex::new(p));
    let id = f.add("SIDE1", "sideload", phone.clone());
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let t = Transport {
        serial: "SIDE1".into(),
        transport_id: Some(id),
    };
    (f, adb, t, phone)
}

#[test]
fn the_host_protocol_sends_every_block_asked_for() {
    let (_f, adb, t, phone) = setup(FakeSideload::default());
    let data = package(65_536 * 3 + 1000);
    let mut seen = Vec::new();
    let r = sideload(
        &adb,
        &t,
        &mut Cursor::new(data.clone()),
        data.len() as u64,
        &Ctl::timeout(Duration::from_secs(20)),
        &mut |n, total| seen.push((n, total)),
    )
    .unwrap();
    assert_eq!(r, Outcome::Installed);
    let p = phone.lock().unwrap();
    let sl = p.sideload.as_ref().unwrap();
    assert_eq!(sl.received, data);
    // 4 blocks and the first one again
    assert_eq!(sl.requests, 5);
    assert_eq!(seen.len(), 5);
    assert!(
        seen.last().unwrap().0 > data.len() as u64,
        "a block asked twice counts twice"
    );
}

#[test]
fn a_refused_package_and_the_old_protocol() {
    let (_f, adb, t, _) = setup(FakeSideload {
        refuse: true,
        ..Default::default()
    });
    let data = package(70_000);
    let r = sideload(
        &adb,
        &t,
        &mut Cursor::new(data.clone()),
        data.len() as u64,
        &Ctl::timeout(Duration::from_secs(20)),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(r, Outcome::Refused);
    let (_f, adb, t, phone) = setup(FakeSideload {
        legacy_only: true,
        ..Default::default()
    });
    let r = sideload(
        &adb,
        &t,
        &mut Cursor::new(data.clone()),
        data.len() as u64,
        &Ctl::timeout(Duration::from_secs(20)),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(r, Outcome::Installed);
    assert_eq!(
        phone.lock().unwrap().sideload.as_ref().unwrap().received,
        data
    );
}

#[test]
fn an_unplug_in_the_middle_is_said_and_nothing_counts_as_installed() {
    let (_f, adb, t, phone) = setup(FakeSideload {
        drop_after: Some(2),
        ..Default::default()
    });
    let data = package(65_536 * 5);
    let e = sideload(
        &adb,
        &t,
        &mut Cursor::new(data.clone()),
        data.len() as u64,
        &Ctl::timeout(Duration::from_secs(20)),
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(e, AdbError::Lost(_)), "{e:?}");
    assert_eq!(phone.lock().unwrap().sideload.as_ref().unwrap().ended, None);
}

#[test]
fn stop_in_the_middle() {
    let (_f, adb, t, phone) = setup(FakeSideload {
        block_delay_ms: 200,
        ..Default::default()
    });
    let data = package(65_536 * 30);
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        c2.cancel();
    });
    let t0 = std::time::Instant::now();
    let e = sideload(
        &adb,
        &t,
        &mut Cursor::new(data.clone()),
        data.len() as u64,
        &Ctl::timeout(Duration::from_secs(30)).with_cancel(&cancel),
        &mut |_, _| {},
    )
    .unwrap_err();
    assert_eq!(e, AdbError::Cancelled);
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!(phone.lock().unwrap().sideload.as_ref().unwrap().ended, None);
}

/// (review 020-robustness L3) recovery installs for minutes after the last
/// block, asking for nothing: that silence is no stall - the answer is
/// waited for, and the caller is told the phone is installing.
#[test]
fn the_silence_while_the_phone_installs_is_no_stall() {
    let (_f, adb, t, phone) = setup(FakeSideload {
        done_delay_ms: 1500,
        ..Default::default()
    });
    let data = package(65_536 * 2 + 10);
    let mut installing = 0;
    let r = buddy_adb::sideload::sideload_with(
        &adb,
        &t,
        &mut Cursor::new(data.clone()),
        data.len() as u64,
        &Ctl::stall(Duration::from_millis(400)),
        &mut |_, _| {},
        &mut || installing += 1,
    )
    .unwrap();
    assert_eq!(r, Outcome::Installed);
    assert_eq!(installing, 1, "said once: the phone installs");
    assert_eq!(
        phone.lock().unwrap().sideload.as_ref().unwrap().received,
        data
    );
}

/// A stall before the last block still ends it.
#[test]
fn a_stall_before_the_last_block_still_ends_it() {
    let (_f, adb, t, _) = setup(FakeSideload {
        block_delay_ms: 1500,
        ..Default::default()
    });
    let data = package(65_536 * 2 + 10);
    let mut installing = 0;
    let r = buddy_adb::sideload::sideload_with(
        &adb,
        &t,
        &mut Cursor::new(data.clone()),
        data.len() as u64,
        &Ctl::stall(Duration::from_millis(400)),
        &mut |_, _| {},
        &mut || installing += 1,
    );
    assert!(r.is_err(), "{r:?}");
    assert_eq!(installing, 0);
}
