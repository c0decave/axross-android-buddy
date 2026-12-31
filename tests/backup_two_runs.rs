//! Review 0.2.0 (robustness L1): two backup runs of one phone (USB and
//! Wi-Fi at once) never break each other - the second is refused while
//! the first goes on, and the first finishes every file.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::backup::{self, Config, PhoneId};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::{FakeServer, Node, Phone};

fn device_at(addr: std::net::SocketAddr, serial: &str, id: u64) -> Device {
    // (the user's answer is given: this test is about two runs, not the
    // question - review net-10 R10-1, the adb layer's gate)
    buddy_adb::gate::set(serial, true);
    let adb = Adb::new(Server::new(addr).unwrap());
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

fn tmpdir(name: &str) -> PathBuf {
    let d = buddy_fake::scratch::shared(format!("buddy-rev020c-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn add(p: &mut Phone, path: &str, data: &[u8], mtime: u32) {
    let b = path.as_bytes();
    let mut at = 1;
    while let Some(i) = b[at..].iter().position(|&c| c == b'/') {
        p.files
            .entry(b[..at + i].to_vec())
            .or_insert_with(Node::dir);
        at += i + 1;
    }
    p.files.insert(
        b.to_vec(),
        Node::File {
            data: data.to_vec(),
            mode: 0o660,
            mtime,
        },
    );
}

fn files(d: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut st = vec![d.to_path_buf()];
    while let Some(d) = st.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.file_type().unwrap().is_dir() {
                st.push(e.path());
            } else {
                out.push(e.path());
            }
        }
    }
    out
}

#[test]
fn two_backup_runs_of_one_phone_do_not_break_each_other() {
    let f = Arc::new(FakeServer::start());
    let mut p = Phone::new("Pixel_8");
    let big: Vec<u8> = (0..400_000u32).map(|i| (i % 249) as u8).collect();
    add(&mut p, "/sdcard/DCIM/Camera/VID_1.mp4", &big, 1_700_000_000);
    add(
        &mut p,
        "/sdcard/DCIM/Camera/IMG_2.jpg",
        b"jpeg",
        1_700_000_001,
    );
    p.stall_recv_at = Some((64 * 1024, 2500));
    let phone = Arc::new(Mutex::new(p));
    // one phone, two connections (USB and Wi-Fi)
    let usb = f.add("USB0001", "device", phone.clone());
    let wifi = f.add("192.168.1.50:5555", "device", phone.clone());
    let (da, db) = (
        device_at(f.addr, "USB0001", usb),
        device_at(f.addr, "192.168.1.50:5555", wifi),
    );
    let target = tmpdir("two-runs");
    let cfg = Config {
        target: Some(target.clone()),
        ..Config::default()
    };
    let id = PhoneId::new("SERIAL1", "aid1", "Pixel 8");
    let first = {
        let (cfg, id) = (cfg.clone(), id.clone());
        std::thread::spawn(move || {
            let c = Cancel::new();
            let plan = backup::plan(&da, &id, &cfg, &c, &mut |_| {}).unwrap();
            backup::run(&da, plan, 1, &c, &mut |_| {}).unwrap()
        })
    };
    // (the first run is in the middle of its big file: its part is there)
    let t = Instant::now();
    while phone.lock().unwrap().stall_recv_at.is_some() {
        assert!(t.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(200));
    let parts_mid = files(&target)
        .into_iter()
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".buddy-part-")
        })
        .count();
    assert_eq!(parts_mid, 1, "the first run's part file");
    let c = Cancel::new();
    let plan = backup::plan(&db, &id, &cfg, &c, &mut |_| {}).unwrap();
    let second = backup::run(&db, plan, 1, &c, &mut |_| {});
    let e = second.expect_err("the second run is refused while the first runs");
    assert!(e.contains("runs already"), "{e}");
    let first = first.join().unwrap();
    assert_eq!(first.failed(), 0, "{:?}", first.errors);
    assert!(first.copied >= 2, "{}", first.copied);
    // and once it ended, a run of the phone over the other connection goes
    let plan = backup::plan(&db, &id, &cfg, &c, &mut |_| {}).unwrap();
    let third = backup::run(&db, plan, 1, &c, &mut |_| {}).unwrap();
    assert_eq!((third.failed(), third.copied), (0, 0));
    let _ = std::fs::remove_dir_all(&target);
}

/// The run lock is the OS's: a second holder (another program) is told,
/// and the lock goes with its holder.
#[test]
fn the_run_lock_holds_between_holders() {
    let d = tmpdir("lock");
    let a = backup::RunLock::take(&d).unwrap();
    let e = backup::RunLock::take(&d).err().unwrap();
    assert!(e.contains("runs already"), "{e}");
    drop(a);
    let _b = backup::RunLock::take(&d).unwrap();
    let _ = std::fs::remove_dir_all(&d);
}
