//! Work on many files and apps, against buddy-fake's adb server with a
//! USB-like link and a phone's own costs (`sh` fork 20 ms a shell service,
//! Java tools `settings pm am cmd dumpsys` 150 ms - modelled, not measured):
//! the recursive size of a 10,000-file tree, copy, move, delete and
//! SHA-256 of it, the app list and an app's details and backup, and a
//! file backup run (first and unchanged).
//!
//! ```sh
//! BUDDY_FAKE_LATENCY_US=1500 BUDDY_FAKE_BPS=35000000 \
//!   cargo run --release --example bench_ops
//! ```

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::backup::{self, Config, PhoneId};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::fileops;
use buddy_device::transfer::{Conflict, Opts};
use buddy_device::{Device, files, packages};
use buddy_fake::{FakeServer, Node, Phone};

const DIRS: usize = 100;
const PER: usize = 100;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    let dir: PathBuf = std::env::temp_dir().join(format!("buddy-bench-ops-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: before any thread of this process reads the environment
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", dir.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", dir.join("config"));
        std::env::set_var("BUDDY_CACHE_DIR", dir.join("cache"));
    }
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_Bench");
    phone.files.insert(b"/sdcard/tree".to_vec(), Node::dir());
    for d in 0..DIRS {
        phone
            .files
            .insert(format!("/sdcard/tree/d{d:03}").into_bytes(), Node::dir());
        for i in 0..PER {
            phone.files.insert(
                format!("/sdcard/tree/d{d:03}/f{i:03}.dat").into_bytes(),
                Node::file(&vec![(d + i) as u8; 1024]),
            );
        }
    }
    // a file backup's source: 2000 pictures of 8 KiB
    phone.files.insert(b"/sdcard/DCIM".to_vec(), Node::dir());
    phone
        .files
        .insert(b"/sdcard/DCIM/Camera".to_vec(), Node::dir());
    for i in 0..2000 {
        phone.files.insert(
            format!("/sdcard/DCIM/Camera/IMG_{i:05}.jpg").into_bytes(),
            Node::file(&vec![(i * 3) as u8; 8192]),
        );
    }
    // 300 apps (one with a real file for its APK)
    for i in 0..300 {
        phone.packages.push(buddy_fake::FakePackage {
            name: format!("org.example.app{i:03}"),
            path: format!("/data/app/~~x{i}==/org.example.app{i:03}-y==/base.apk"),
            version_code: 100 + i as u64,
            uid: 10200 + i,
            system: i % 5 == 0,
            disabled: i % 17 == 0,
            version_name: format!("1.{i}"),
            runtime: Vec::new(),
        });
    }
    phone.files.insert(
        b"/data/app/~~x7==/org.example.app007-y==/base.apk".to_vec(),
        Node::file(&vec![9u8; 4 << 20]),
    );
    // BENCH_NO_COSTS=1: the link only, no phone costs
    if std::env::var_os("BENCH_NO_COSTS").is_none() {
        phone.shell_delay_ms = 20;
        for c in ["settings", "pm", "am", "cmd", "dumpsys"] {
            phone.cmd_delay_ms.insert(c.to_owned(), 150);
        }
    }
    let id = f.add_phone("BENCHOPS", phone);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    // The GUI always follows the device list, which is what lets the
    // identity guard remember "same phone" for 2 s; BENCH_FOLLOW=0 is a
    // CLI/library user without a follower (every check asks the phone).
    let follow_cancel = Cancel::new();
    if std::env::var("BENCH_FOLLOW").as_deref() != Ok("0") {
        let (a, c) = (adb.clone(), follow_cancel.clone());
        std::thread::spawn(move || {
            let _ = a.track_devices(&Ctl::until_cancelled().with_cancel(&c), |_| true);
        });
        while !adb.following() {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let dev = Device::open(
        &adb,
        &Transport {
            serial: "BENCHOPS".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(10)),
    )
    .unwrap();
    let cancel = Cancel::new();
    println!("| measure | value |\n|---|---|");

    let t = Instant::now();
    let size = fileops::tree_size(&dev, b"/sdcard/tree", &cancel).unwrap();
    println!(
        "| recursive size of {} files in {} folders | {:.0} ms |",
        size.files,
        size.folders,
        ms(t)
    );
    let t = Instant::now();
    let h = fileops::sha256_many(
        &dev,
        &(0..DIRS)
            .flat_map(|d| {
                (0..PER).map(move |i| format!("/sdcard/tree/d{d:03}/f{i:03}.dat").into_bytes())
            })
            .collect::<Vec<_>>(),
        &cancel,
    )
    .unwrap();
    assert!(h.iter().all(Option::is_some));
    println!("| SHA-256 of 10,000 files (one call) | {:.0} ms |", ms(t));

    files::mkdir(&dev, b"/sdcard/copy").unwrap();
    let t = Instant::now();
    let (rep, pairs) = fileops::copy_within(
        &dev,
        &[b"/sdcard/tree".to_vec()],
        b"/sdcard/copy",
        &Opts::manager(Conflict::Overwrite),
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    println!(
        "| copy a tree of 10,000 files on the phone (+verify) | {:.0} ms ({} pairs, {} errors) |",
        ms(t),
        pairs.len(),
        rep.errors.len()
    );
    files::mkdir(&dev, b"/sdcard/moved").unwrap();
    let t = Instant::now();
    let rep = fileops::move_within(
        &dev,
        &[b"/sdcard/copy/tree".to_vec()],
        b"/sdcard/moved",
        Conflict::Overwrite,
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    println!(
        "| move that tree (same file system) | {:.0} ms ({} errors) |",
        ms(t),
        rep.errors.len()
    );
    let t = Instant::now();
    files::delete(&dev, &[b"/sdcard/moved".to_vec()], &cancel).unwrap();
    println!(
        "| delete a tree of 10,000 files (one folder) | {:.0} ms |",
        ms(t)
    );
    // a selection of 3000 files (their paths fill many commands)
    let sel: Vec<Vec<u8>> = (0..30)
        .flat_map(|d| {
            (0..PER).map(move |i| format!("/sdcard/tree/d{d:03}/f{i:03}.dat").into_bytes())
        })
        .collect();
    let t = Instant::now();
    files::delete(&dev, &sel, &cancel).unwrap();
    println!("| delete 3000 selected files | {:.0} ms |", ms(t));

    let t = Instant::now();
    let l = packages::list(&dev, &cancel).unwrap();
    println!("| app list ({} apps) | {:.0} ms |", l.len(), ms(t));
    let t = Instant::now();
    packages::details(&dev, "org.example.app007").unwrap();
    println!("| one app's details | {:.0} ms |", ms(t));
    let t = Instant::now();
    buddy_device::info::read(&dev).unwrap();
    println!("| Info tab's read | {:.0} ms |", ms(t));
    let t = Instant::now();
    buddy_device::net::overview(&dev).unwrap();
    println!("| Network tab's overview | {:.0} ms |", ms(t));
    let t = Instant::now();
    let b = packages::backup(
        &dev,
        "org.example.app007",
        &dir.join("apps"),
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    println!(
        "| backup of one app (4 MiB APK) | {:.0} ms ({}) |",
        ms(t),
        b.file_name().unwrap().to_string_lossy()
    );

    let target = dir.join("backup");
    let cfg = Config {
        target: Some(target),
        ..Config::default()
    };
    let who = PhoneId::new("BENCHOPS", "aid", "Pixel");
    for what in ["first run", "second run, nothing changed"] {
        let t = Instant::now();
        let plan = backup::plan(&dev, &who, &cfg, &cancel, &mut |_| {}).unwrap();
        let planned = ms(t);
        let n = plan.items.len();
        let out = backup::run(&dev, plan, 4, &cancel, &mut |_| {}).unwrap();
        let total = ms(t);
        println!(
            "| file backup, {what}: plan / whole | {planned:.0} / {total:.0} ms ({n} planned, {} copied, {} failed, {:.1} MiB/s) |",
            out.copied,
            out.failed(),
            out.copied as f64 * 8192.0 / (1 << 20) as f64 / (total / 1000.0)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
