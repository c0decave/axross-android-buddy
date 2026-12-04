//! Device health against the fake phone made after Android 5, 7, 10 and
//! 14: one command per tick, what each version gives (and says it does
//! not), the storage scan and its cancel, the caches' safety gate, the
//! slow battery reads.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::health::{self, Plan, battery, storage, system};
use buddy_fake::{FakeServer, Phone, health as fake};

fn open(p: Phone) -> (FakeServer, Device, Arc<Mutex<Phone>>) {
    let f = FakeServer::start();
    let ph = Arc::new(Mutex::new(p));
    let id = f.add("H1", "device", ph.clone());
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let dev = Device::open(
        &adb,
        &Transport {
            serial: "H1".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    ph.lock().unwrap().commands.clear();
    (f, dev, ph)
}

fn ctl() -> Ctl {
    Ctl::timeout(health::TICK_TIMEOUT)
}

/// The plan a live view runs: the first tick learns the SDK and the
/// cores, the next ones read everything.
fn two_ticks(dev: &Device) -> (health::Tick, health::Tick) {
    let first = Plan {
        cpu: true,
        max_freq: true,
        mem: true,
        procs: true,
        thermal: true,
        battery: true,
        radio: true,
        volumes: true,
        ..Plan::default()
    };
    let a = health::tick(dev, &first, &ctl()).unwrap();
    let next = Plan {
        sdk: a.sdk,
        cores: a.cores.clone().unwrap_or_default(),
        max_freq: false,
        ..first
    };
    let _ = health::tick(dev, &next, &ctl()).unwrap();
    let b = health::tick(dev, &next, &ctl()).unwrap();
    (a, b)
}

#[test]
fn android_14_gives_the_most() {
    let (_f, dev, _ph) = open(fake::android14("Pixel_14"));
    let (a, b) = two_ticks(&dev);
    assert_eq!(a.sdk, Some(34));
    assert_eq!(a.cores.as_deref(), Some(&[0, 1, 2, 3, 4, 5, 6, 7][..]));
    let bat = b.battery.unwrap();
    assert_eq!(bat.level, Some(78));
    assert_eq!(bat.cycles, Some(412));
    assert_eq!(bat.full_mah, Some(4123));
    assert_eq!(bat.design_mah, Some(4614));
    assert!((bat.health_percent().unwrap() - 89.4).abs() < 0.1);
    assert_eq!(bat.current_now_ma, Some(1234));
    assert_eq!(bat.charge_type.as_deref(), Some("Fast"));
    assert_eq!(bat.charging_state, Some(1));
    assert!(bat.missing().is_empty(), "{:?}", bat.missing());
    // the CPU: per core, frequencies, a load from two reads
    let s = b.stat.unwrap();
    assert_eq!(s.cores.len(), 8);
    assert_eq!(b.freqs.len(), 8);
    assert!(b.mem.unwrap().available_kib > 0);
    let procs = b.procs.unwrap();
    assert_eq!(procs.source, system::ProcSource::Ps);
    assert!(procs.list.iter().any(|p| p.name == "org.example.notes"));
    let t = b.thermal.unwrap();
    assert_eq!(t.source, "thermal service (HAL)");
    assert!(t.temps.iter().any(|x| x.kind == "skin"));
    let r = b.radio.unwrap();
    assert_eq!(r[0].tech, "LTE");
    let v = b.volumes.unwrap();
    assert!(v.iter().any(|v| v.mount == "/data"));
    assert!(v.iter().any(|v| v.kind == storage::VolKind::Removable));
}

#[test]
fn one_shell_call_per_tick() {
    let (f, dev, _ph) = open(fake::android14("Pixel_14"));
    let plan = Plan {
        sdk: Some(34),
        cpu: true,
        cores: (0..8).collect(),
        mem: true,
        procs: true,
        thermal: true,
        battery: true,
        ..Plan::default()
    };
    let before = f
        .services()
        .iter()
        .filter(|s| s.starts_with("shell"))
        .count();
    health::tick(&dev, &plan, &ctl()).unwrap();
    let after = f
        .services()
        .iter()
        .filter(|s| s.starts_with("shell"))
        .count();
    assert_eq!(after - before, 1, "one shell service for the whole tick");
}

#[test]
fn android_10_samsung_vendor_fields() {
    let (_f, dev, _ph) = open(fake::android10("SM_Fake"));
    let (_, b) = two_ticks(&dev);
    let bat = b.battery.unwrap();
    assert_eq!(bat.plugged, vec!["AC"]);
    assert_eq!(bat.current_now_ma, Some(1450));
    assert_eq!(bat.cycles, Some(287));
    assert_eq!(bat.sources["cycle count"], "sysfs battery/battery_cycle");
    // honest: the capacities are not readable here
    assert!(bat.missing().contains(&"full-charge capacity"));
    assert!(bat.missing().contains(&"design capacity"));
    assert_eq!(bat.health_percent(), None);
    let t = b.thermal.unwrap();
    assert_eq!(t.source, "thermal service (cached)");
    assert_eq!(t.temps[0].celsius, 36.5);
    // the German build's meminfo summary
    let m = system::mem_summary(&dev, &ctl()).unwrap();
    assert_eq!(m.total_kib, Some(5_765_432));
}

#[test]
fn android_7_zones_top_and_old_radio() {
    let (_f, dev, _ph) = open(fake::android7("Nexus_Fake"));
    let (a, b) = two_ticks(&dev);
    assert_eq!(a.sdk, Some(24));
    assert_eq!(b.stat.unwrap().cores.len(), 4);
    let p = b.procs.unwrap();
    assert_eq!(p.source, system::ProcSource::Top);
    assert!(p.list.iter().any(|x| x.cpu_pct.is_some()));
    let t = b.thermal.unwrap();
    assert_eq!(t.source, "thermal zones (sysfs)");
    assert_eq!(t.temps.len(), 2);
    assert_eq!(t.temps[1].celsius, 28.7);
    let r = b.radio.unwrap();
    assert_eq!((r[0].tech, r[0].dbm), ("LTE", Some(-95)));
    let bat = b.battery.unwrap();
    assert_eq!(bat.status, Some(5));
    assert_eq!(bat.cycles, None);
    let d = storage::diskstats(&dev).unwrap();
    assert!(d.categories.is_empty() && d.apps.is_empty());
    assert!(d.data.is_some());
}

#[test]
fn android_5_without_shell_v2() {
    let (_f, dev, _ph) = open(fake::android5("Old_Fake"));
    assert!(!dev.features.shell_v2);
    let (_, b) = two_ticks(&dev);
    let bat = b.battery.unwrap();
    assert_eq!(bat.level, Some(55));
    assert_eq!(bat.status, Some(3));
    // (every unreadable sysfs file: nothing made up from error text)
    assert_eq!(bat.cycles, None);
    assert_eq!(bat.full_mah, None);
    let m = b.mem.unwrap();
    assert!(m.estimated);
    let v = b.volumes.unwrap();
    let data = v.iter().find(|v| v.mount == "/data").unwrap();
    assert_eq!(data.total_kib, 13_107_200);
    assert!(v.iter().any(|v| v.kind == storage::VolKind::Removable));
    assert!(b.thermal.is_none());
}

#[test]
fn the_storage_scan_lists_folders_and_big_files() {
    let mut p = fake::android14("Pixel_14");
    fake::storage_tree(&mut p);
    let (_f, dev, _ph) = open(p);
    let mut seen = Vec::new();
    let s = storage::scan(
        &dev,
        &storage::ScanOptions {
            root: b"/sdcard".to_vec(),
            depth: 2,
            big_kib: 1024,
        },
        &Cancel::new(),
        &mut |n| seen.push(n),
    )
    .unwrap();
    assert_eq!(s.root, b"/sdcard");
    // the largest first: the folder itself, then DCIM (3.6 MiB)
    assert_eq!(s.dirs[0].path, b"/sdcard");
    assert_eq!(s.dirs[1].path, b"/sdcard/DCIM");
    assert!(
        s.dirs
            .iter()
            .any(|d| d.path == b"/sdcard/DCIM/Camera" && d.depth == 2)
    );
    assert!(!s.dirs.iter().any(|d| d.depth > 2));
    let names: Vec<&[u8]> = s.files.iter().map(|f| f.path.as_slice()).collect();
    assert_eq!(
        names,
        vec![
            &b"/sdcard/DCIM/Camera/VID_0001.mp4"[..],
            b"/sdcard/Movies/clip.mkv",
            b"/sdcard/Download/archive.zip"
        ]
    );
    assert!(!seen.is_empty());
    // a folder that is not there
    let e = storage::scan(
        &dev,
        &storage::ScanOptions {
            root: b"/sdcard/nothing".to_vec(),
            depth: 1,
            big_kib: 1024,
        },
        &Cancel::new(),
        &mut |_| {},
    );
    assert!(e.is_err());
}

#[test]
fn the_storage_scan_is_cancelled_at_once() {
    let mut p = fake::android14("Pixel_14");
    fake::storage_tree(&mut p);
    let (_f, dev, ph) = open(p);
    // the phone takes 20 s to answer anything
    ph.lock().unwrap().shell_delay_ms = 20_000;
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        c2.cancel();
    });
    let t = Instant::now();
    let r = storage::scan(
        &dev,
        &storage::ScanOptions {
            root: b"/sdcard".to_vec(),
            depth: 3,
            big_kib: 1024,
        },
        &cancel,
        &mut |_| {},
    );
    assert_eq!(r, Err(AdbError::Cancelled));
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "cancel took {:?}",
        t.elapsed()
    );
}

#[test]
fn per_app_cache_clear_only_where_pm_has_cache_only() {
    // Android 13: `pm clear --cache-only` would clear ALL data there -
    // refused before anything is sent
    let mut p = fake::android14("Pixel_13");
    p.props.insert("ro.build.version.sdk".into(), "33".into());
    let (_f, dev, ph) = open(p);
    let e = storage::clear_app_cache(&dev, "org.example.notes").unwrap_err();
    assert!(e.to_string().contains("Android 14"), "{e}");
    assert!(
        !ph.lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("pm clear")),
        "no pm clear sent"
    );
    // Android 14: sent with the option
    let (_f, dev, ph) = open(fake::android14("Pixel_14"));
    assert_eq!(
        storage::clear_app_cache(&dev, "org.example.notes").unwrap(),
        "cache cleared"
    );
    assert!(
        ph.lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c == "pm clear --cache-only org.example.notes")
    );
    // a name that is not a package: refused
    assert!(storage::clear_app_cache(&dev, "x;rm -rf /").is_err());
    // all caches
    let r = storage::trim_caches(&dev).unwrap();
    assert!(r.starts_with("caches freed"), "{r}");
    assert!(
        ph.lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c == "pm trim-caches 999G")
    );
}

#[test]
fn diskstats_per_app() {
    let (_f, dev, _ph) = open(fake::android14("Pixel_14"));
    let d = storage::diskstats(&dev).unwrap();
    assert_eq!(d.apps.len(), 3);
    assert_eq!(d.apps[0].package, "com.example.video");
    let g = storage::groups(&d.categories);
    assert_eq!(g[0].0, "Media");
    assert!(d.data.is_some());
}

#[test]
fn the_slow_battery_reads() {
    let (_f, dev, _ph) = open(fake::android14("Pixel_14"));
    let now = battery::Battery::default();
    let d = battery::deep(&dev, Some(34), &now, &Ctl::timeout(battery::DEEP_TIMEOUT)).unwrap();
    assert_eq!(d.battery.cycles, Some(412));
    assert_eq!(d.battery.sources["cycle count"], "health HAL dump");
    let st = d.stats.unwrap();
    assert_eq!(st.learned_mah, Some(4123));
    assert_eq!(st.estimated_mah, Some(4614));
    assert!(st.history.len() >= 5);
    // nothing of the history's wake locks kept: numbers only
    assert!(st.history.iter().all(|h| h.level <= 100));
    // a phone where none of them answers
    let (_f, dev, _ph) = open(fake::android5("Old_Fake"));
    let d = battery::deep(&dev, Some(22), &now, &Ctl::timeout(battery::DEEP_TIMEOUT));
    match d {
        Ok(d) => {
            assert!(d.silent.contains(&"health HAL dump"));
            assert!(d.stats.is_some(), "the fake's default batterystats");
        }
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn kill_background() {
    let (_f, dev, ph) = open(fake::android14("Pixel_14"));
    system::kill_background(&dev, "org.example.notes").unwrap();
    assert!(
        ph.lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c == "am kill org.example.notes")
    );
    assert!(system::kill_background(&dev, "not a package").is_err());
}
