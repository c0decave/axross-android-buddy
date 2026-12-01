//! Buddy review 2: N-L1 (the v1 wrapper's quoting counted against 4 KiB),
//! N-L2 (twins and a server restart), N-L11 (no user, no uninstall).

use std::time::Duration;

use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::files;
use buddy_device::{Device, packages};
use buddy_fake::{FakeServer, Phone};

fn device(f: &FakeServer, serial: &str, id: u64) -> Device {
    let adb = Adb::new(Server::new(f.addr).unwrap());
    Device::open(
        &adb,
        &Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap()
}

/// N-L1: every service an old adbd gets is at most 4095 bytes as sent,
/// the v1 wrapper's second quoting counted.
#[test]
fn an_old_adbd_never_gets_more_than_4k_as_sent() {
    let f = FakeServer::start();
    let mut p = Phone {
        shell_v2: false,
        features: "cmd,stat_v2,ls_v2".into(),
        ..Phone::default()
    };
    let paths: Vec<Vec<u8>> = (0..600)
        .map(|i| format!("/sdcard/a/it's {i}").into_bytes())
        .collect();
    for q in &paths {
        p.files.insert(q.clone(), buddy_fake::Node::file(b"x"));
    }
    let id = f.add_phone("OLD", p);
    let d = device(&f, "OLD", id);
    files::delete(&d, &paths, &Cancel::new()).unwrap();
    let longest = f.services().iter().map(|s| s.len()).max().unwrap_or(0);
    assert!(longest <= 4095, "{longest}");
    let ph = f.phone(id);
    assert!(!ph.lock().unwrap().files.contains_key(&paths[599][..]));
}

/// N-L2: twins with one serial, the server restarts and swaps their ids:
/// a delete on phone A never reaches phone B.
#[test]
fn twins_after_a_server_restart_never_get_each_others_delete() {
    let f = FakeServer::start();
    let mut pa = Phone::default();
    let mut pb = Phone::default();
    for p in [&mut pa, &mut pb] {
        p.files.insert(
            b"/sdcard/Download/f0".to_vec(),
            buddy_fake::Node::file(b"x"),
        );
    }
    let a = f.add_phone("0123456789ABCDEF", pa);
    let b = f.add_phone("0123456789ABCDEF", pb);
    let da = device(&f, "0123456789ABCDEF", a);
    assert!(da.android_id.is_some());
    let phone_b = f.phone(b);
    f.swap_ids(a, b);
    let e = files::delete(&da, &[b"/sdcard/Download/f0".to_vec()], &Cancel::new()).unwrap_err();
    assert!(e.to_string().contains("another phone"), "{e}");
    let pb = phone_b.lock().unwrap();
    assert!(
        !pb.commands.iter().any(|c| c.starts_with("rm ")),
        "{:?}",
        pb.commands
    );
    assert!(pb.files.contains_key(&b"/sdcard/Download/f0"[..]));
}

/// N-L11: when the phone can't say its current user, no uninstall.
#[test]
fn no_current_user_no_uninstall() {
    let f = FakeServer::start();
    let p = Phone {
        no_current_user: true,
        ..Phone::default()
    };
    let id = f.add_phone("NOUSER", p);
    let d = device(&f, "NOUSER", id);
    assert!(matches!(
        packages::current_user(&d),
        Err(AdbError::Fail(_)) | Err(AdbError::Exit { .. })
    ));
    let pk = packages::details(&d, "org.example.notes").unwrap();
    assert_eq!(pk.current_user, None);
}
