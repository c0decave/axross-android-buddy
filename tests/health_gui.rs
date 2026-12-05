//! The Health tab (0.2.0) in the real window, driven as a user would
//! (egui_kittest) against fake phones made after Android 14 and 7: every
//! frame within a time budget while it reads, polls only while shown,
//! the battery history saved per phone (0600) and read back, a force stop
//! and freeing the caches asked first, a scanned folder opened in Files.
// (0.2.0: buttons are pressed as a screen reader presses them -
// click_accesskit - a page of the design's 32 pt rows may reach below the
// test window's fold; what is asserted is unchanged)
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::health::View;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Mode, Phone, health as fake};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

/// The longest a frame may take on the wall clock (a busy machine: a
/// blocking call is caught by buddy-adb's guard at once anyway).
const FRAME_WALL: Duration = Duration::from_millis(300);
/// The most CPU time a frame's GUI thread may use.
const FRAME_CPU: Duration = Duration::from_millis(60);

fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write into, a clock id libc defines
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(r, 0);
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

fn tmpdir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("buddy-hgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 900.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home.clone(),
                        Default::default(),
                    );
                    a.settings_file = home.join("cfg").join("settings.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

fn session<'a>(h: &'a Harness<'_, State>) -> &'a axross_android_buddy::ui::Session {
    let a = app(h);
    a.sessions.get(a.selected.as_ref().unwrap()).unwrap()
}

fn session_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut axross_android_buddy::ui::Session {
    let a = app_mut(h);
    let k = a.selected.clone().unwrap();
    a.sessions.get_mut(&k).unwrap()
}

/// One frame, within the budgets.
fn step(h: &mut Harness<'_, State>) {
    let t = Instant::now();
    let c = thread_cpu();
    h.step();
    let (wall, cpu) = (t.elapsed(), thread_cpu().saturating_sub(c));
    assert!(wall < FRAME_WALL, "a frame took {wall:?}");
    assert!(cpu < FRAME_CPU, "a frame used {cpu:?} of CPU");
    std::thread::sleep(Duration::from_millis(10));
}

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        step(h);
    }
}

fn until(
    h: &mut Harness<'_, State>,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        step(h);
    }
    steps(h, 2);
}

fn click(h: &mut Harness<'_, State>, label: &str) {
    let n = h
        .query_all_by_label(label)
        .next()
        .unwrap_or_else(|| panic!("no {label:?}"));
    // (as a screen reader presses it: a page may reach below the window -
    // the design's 32 pt rows)
    n.click_accesskit();
    steps(h, 2);
}

fn has(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn opened(f: &FakeServer, p: Phone, home: PathBuf) -> (Harness<'static, State>, Arc<Mutex<Phone>>) {
    let ph = Arc::new(Mutex::new(p));
    f.add("HEALTH1", "device", ph.clone());
    let mut h = harness(f.addr, home);
    until(&mut h, "the phone opened", |h| {
        app(h)
            .selected
            .as_ref()
            .and_then(|k| app(h).sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    (h, ph)
}

fn count(ph: &Arc<Mutex<Phone>>, prefix: &str) -> usize {
    ph.lock()
        .unwrap()
        .commands
        .iter()
        .filter(|c| c.starts_with(prefix))
        .count()
}

#[test]
fn every_view_reads_and_acts() {
    let f = FakeServer::start();
    let mut p = fake::android14("Pixel_14");
    fake::storage_tree(&mut p);
    let home = tmpdir("views");
    let (mut h, ph) = opened(&f, p, home.clone());
    session_mut(&mut h).tab = Tab::Health;
    // battery: health and cycles, said where they came from
    until(&mut h, "the battery read", |h| {
        session(h).health.battery.is_some()
    });
    assert!(has(&h, "Battery health"));
    assert!(has(&h, "89 %  (4123 of 4614 mAh)"));
    assert!(has(&h, "412"));
    assert!(!session(&h).health.history.is_empty());
    // CPU, memory, processes
    click(&mut h, "CPU, memory, processes");
    until(&mut h, "loads and processes", |h| {
        let s = &session(h).health;
        !s.loads.is_empty() && !s.procs.is_empty() && s.thermal.is_some()
    });
    assert_eq!(session(&h).health.loads.len(), 8);
    assert!(has(&h, "Temperatures"));
    // a force stop is asked first, then sent
    assert!(
        session(&h)
            .health
            .procs
            .iter()
            .any(|r| r.name == "org.example.notes" && r.package.is_some())
    );
    session_mut(&mut h).health.confirm_stop = Some("org.example.notes".into());
    steps(&mut h, 2);
    assert_eq!(count(&ph, "am force-stop"), 0);
    click(&mut h, "Force stop");
    until(&mut h, "force-stopped", |_| {
        count(&ph, "am force-stop org.example.notes") == 1
    });
    // storage: volumes, Android's breakdown, a scan opened in Files
    click(&mut h, "Storage");
    until(&mut h, "volumes and diskstats", |h| {
        let s = &session(h).health;
        !s.volumes.is_empty() && s.disk.is_some()
    });
    assert!(has(&h, "Free all caches…"));
    click(&mut h, "Scan");
    until(&mut h, "the scan", |h| session(h).health.scan.is_some());
    let first_child = session(&h)
        .health
        .scan
        .as_ref()
        .unwrap()
        .scan
        .dirs
        .iter()
        .find(|d| d.depth == 1)
        .unwrap()
        .path
        .clone();
    assert_eq!(first_child, b"/sdcard/DCIM");
    let buttons: Vec<_> = h.query_all_by_label("Open in Files").collect();
    assert!(buttons.len() >= 2);
    // (the second row: the largest folder below)
    buttons[1].click_accesskit();
    steps(&mut h, 3);
    assert_eq!(session(&h).tab, Tab::Files);
    until(&mut h, "Files at the folder", |h| {
        session(h).files.remote_path == b"/sdcard/DCIM"
    });
    // signal
    session_mut(&mut h).tab = Tab::Health;
    steps(&mut h, 2);
    click(&mut h, "Signal");
    until(&mut h, "the signal", |h| {
        !session(h).health.radio.is_empty()
    });
    assert!(has(&h, "-89 dBm"));
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn polls_only_while_shown() {
    let f = FakeServer::start();
    let home = tmpdir("poll");
    let (mut h, ph) = opened(&f, fake::android14("Pixel_14"), home.clone());
    // never opened: no health read at all
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) {
        step(&mut h);
    }
    assert_eq!(count(&ph, "cat /proc/stat"), 0);
    assert_eq!(count(&ph, "dumpsys battery"), 0);
    // the CPU view: reads every 2-5 s
    session_mut(&mut h).tab = Tab::Health;
    session_mut(&mut h).health.view = View::System;
    session_mut(&mut h).health.sys_every_s = 2;
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(4500) {
        step(&mut h);
    }
    let shown = count(&ph, "cat /proc/stat");
    assert!((2..=4).contains(&shown), "{shown} reads in 4.5 s");
    // another tab: the CPU is no longer read; the battery only at its
    // interval (a minute), not now
    session_mut(&mut h).tab = Tab::Files;
    steps(&mut h, 3);
    let (stat, bat) = (count(&ph, "cat /proc/stat"), count(&ph, "dumpsys battery"));
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        step(&mut h);
    }
    assert_eq!(
        count(&ph, "cat /proc/stat"),
        stat,
        "no CPU reads while hidden"
    );
    assert_eq!(
        count(&ph, "dumpsys battery"),
        bat,
        "no battery read before its interval"
    );
    // "Keep recording" off: nothing at all, even when due
    session_mut(&mut h).health.record = false;
    session_mut(&mut h).health.interval_s = 10;
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) {
        step(&mut h);
    }
    assert_eq!(count(&ph, "dumpsys battery"), bat);
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_slow_phone_never_slows_a_frame() {
    let f = FakeServer::start();
    let home = tmpdir("slow");
    let (mut h, _ph) = opened(&f, fake::android7("Nexus_Fake"), home.clone());
    session_mut(&mut h).tab = Tab::Health;
    until(&mut h, "the battery read", |h| {
        session(h).health.battery.is_some()
    });
    // from now on every answer comes a byte per 100 ms
    f.set_mode(Mode::Trickle(100));
    for v in [View::System, View::Storage, View::Radio, View::Battery] {
        session_mut(&mut h).health.view = v;
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(800) {
            step(&mut h);
        }
    }
    f.set_mode(Mode::Normal);
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn freeing_the_caches_is_asked_first() {
    let f = FakeServer::start();
    let home = tmpdir("cache");
    let (mut h, ph) = opened(&f, fake::android14("Pixel_14"), home.clone());
    session_mut(&mut h).tab = Tab::Health;
    session_mut(&mut h).health.view = View::Storage;
    until(&mut h, "diskstats", |h| session(h).health.disk.is_some());
    click(&mut h, "Free all caches…");
    until(&mut h, "asked", |h| app(h).ask.is_some());
    assert_eq!(count(&ph, "pm trim-caches"), 0, "nothing before the yes");
    until(&mut h, "the phone checked", |h| {
        app(h).ask.as_ref().is_some_and(|a| a.identity.is_some())
    });
    click(&mut h, "Free caches");
    until(&mut h, "freed", |_| count(&ph, "pm trim-caches 999G") == 1);
    until(&mut h, "said", |h| {
        session(h)
            .notice
            .as_ref()
            .is_some_and(|(t, _)| t.contains("caches freed"))
    });
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_history_is_saved_per_phone_and_read_back() {
    use std::os::unix::fs::PermissionsExt;
    let f = FakeServer::start();
    let home = tmpdir("history");
    let phone = fake::android14("Pixel_14");
    let id = phone.android_id.clone();
    let (mut h, _ph) = opened(&f, phone.clone(), home.clone());
    session_mut(&mut h).tab = Tab::Health;
    until(&mut h, "a sample", |h| {
        !session(h).health.history.is_empty()
    });
    assert!(!session(&h).health.save, "not saved unless asked");
    let file = axross_android_buddy::health::history_path(
        &home.join("cfg").join("settings.json"),
        "HEALTH1",
        Some(&id),
    );
    assert!(!file.exists());
    click(&mut h, "Save on this PC");
    let t = Instant::now();
    while !file.exists() {
        assert!(t.elapsed() < Duration::from_secs(10), "not saved");
        step(&mut h);
    }
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    drop(h);
    f.close_streams(None);
    // another run, the same phone: the history comes back, saving on
    let f = FakeServer::start();
    let (mut h, _ph) = opened(&f, phone, home.clone());
    session_mut(&mut h).tab = Tab::Health;
    until(&mut h, "read back", |h| session(h).health.save);
    assert!(!session(&h).health.history.is_empty());
    // unticked: the file is deleted
    click(&mut h, "Save on this PC");
    let t = Instant::now();
    while file.exists() {
        assert!(t.elapsed() < Duration::from_secs(10), "not deleted");
        step(&mut h);
    }
    drop(h);
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&home);
}
