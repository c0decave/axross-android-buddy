//! Every feature over a network transport (an `ip:port` serial, the
//! phone's own network's Bluetooth-like link: a long round trip, a few
//! hundred kB/s) against the fakes - what works as over a cable, what
//! works slowly, what says it needs a cable. The matrix of docs/
//! PHONE-NETWORK.md is this file's list: a feature that has no test here
//! has no code that depends on how the phone is connected (it runs through
//! the same transport id and streams) and is marked so there.
#![cfg(unix)]

mod stream_gui;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use axross_android_buddy::fastmode::Source;
use axross_android_buddy::fileops::{Dest, FileJob, Srcs};
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::link::LinkState;
use axross_android_buddy::ui::Tab;
use buddy_device::Cmd;
use buddy_device::files::Conflict;
use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Phone};
use stream_gui::{Gui, fixture_decoder};

const PHONE: &str = "192.168.44.1:5555";

/// The computer's network is the process's: this test binary's tests take
/// turns, each on the Bluetooth network.
static NET: Mutex<()> = Mutex::new(());

fn on_bluetooth() -> (MutexGuard<'static, ()>, axross_android_buddy::hostnet::Turn) {
    let g = NET.lock().unwrap_or_else(|e| e.into_inner());
    let turn = axross_android_buddy::hostnet::Turn::exclusive();
    set_override(Some(Snapshot {
        ifaces: vec![Iface {
            name: "bnep0".into(),
            label: String::new(),
            kind: IfaceKind::Bluetooth,
            addrs: vec![],
            gateway_serves: false,
            ssid: None,
        }],
        routes: vec![
            Route {
                iface: "bnep0".into(),
                dest: "0.0.0.0".parse().unwrap(),
                prefix: 0,
                gateway: Some("192.168.44.1".parse().unwrap()),
            },
            Route {
                iface: "bnep0".into(),
                dest: "192.168.44.0".parse().unwrap(),
                prefix: 24,
                gateway: None,
            },
        ],
        ..Default::default()
    }));
    (g, turn)
}

/// A fake server whose connections behave as over Bluetooth: a long round
/// trip, 300 kB/s (a good Bluetooth network; the stream's pictures need
/// room).
fn bt_server() -> FakeServer {
    FakeServer::start().with_link(Duration::from_millis(40), 300_000)
}

fn helper() {
    static JAR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    JAR.get_or_init(|| {
        let dir = buddy_fake::scratch::shared(format!("buddy-netmode-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("axross-adb-mirror-0.3.1.jar");
        std::fs::write(&jar, buddy_fake::mirror::JAR).unwrap();
        // SAFETY: set once, before any view's worker reads them
        unsafe {
            std::env::set_var("BUDDY_MIRROR_JAR", &jar);
            std::env::set_var(
                "BUDDY_MIRROR_TEST_PIN",
                buddy_fake::companion::sha256_hex(buddy_fake::mirror::JAR),
            );
        }
        dir
    });
}

/// The phone opened, and its link measured and known to the panes.
fn open_measured(g: &mut Gui) -> DeviceKey {
    g.until(Duration::from_secs(20), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    g.until(Duration::from_secs(60), "the link measured", |a| {
        a.sessions[&key]
            .screen
            .net
            .is_some_and(|n| n.quality.is_some())
    });
    assert!(
        g.app.sessions[&key].screen.net.unwrap().slow(),
        "{:?}",
        g.app.sessions[&key].screen.net
    );
    // (the fake lists the phone as a plain ip:port: plaintext, and a tab
    // with private data asks first - the user's word for this session,
    // review net-1 N3)
    g.app.wifi.plain_ack.insert(key.serial.clone());
    // (and the adb layer's own: the test's threads call the phone before
    // the next frame says it)
    buddy_adb::gate::set(&key.serial, true);
    key
}

/// Files (push, pull, list), the shell and the phone's info: the same
/// calls as over a cable, the answers the same; the big job asked about
/// first (a slow link).
#[test]
fn files_shell_and_info_work_over_the_network() {
    let _net = on_bluetooth();
    let f = bt_server();
    f.add_phone(PHONE, Phone::new("Pixel_8"));
    let mut g = Gui::new(&f);
    let key = open_measured(&mut g);
    let dir = buddy_fake::scratch::shared(format!("buddy-netmode-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let up = dir.join("up.bin");
    let body: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&up, &body).unwrap();
    let jobs = g.app.jobs.clone();
    let s = g.app.sessions.get_mut(&key).unwrap();
    let dev = s.device.clone().unwrap();
    // shell and info
    // (from a thread of its own: the window's thread never calls the phone)
    let d2 = dev.clone();
    std::thread::spawn(move || {
        let out = d2.text(&Cmd::new("echo").lit("hello")).unwrap();
        assert_eq!(out.trim(), "hello");
        let p = buddy_device::info::props(&d2, &["ro.product.model"]).unwrap();
        assert_eq!(p[0].1.trim(), "Pixel_8");
    })
    .join()
    .unwrap();
    // push (asked about first: its size is not in a listing), then pull back
    let job = FileJob {
        srcs: Srcs::Pc(vec![up.clone()]),
        dest: Dest::Phone(b"/sdcard/".to_vec()),
        moving: false,
        conflict: Conflict::Skip,
    };
    s.files.start_job(&jobs, &key, Some(&dev), job, None);
    assert!(s.files.slow_held().is_some(), "a slow link asks first");
    s.files.confirm_slow(&jobs);
    g.until(Duration::from_secs(60), "the push ended", |a| {
        a.sessions[&key]
            .files
            .transfers
            .first()
            .is_some_and(|t| t.result.is_some())
    });
    let t = &g.app.sessions[&key].files.transfers[0];
    assert!(
        matches!(&t.result, Some(Ok(r)) if r.failed() == 0),
        "{:?}",
        t.result
    );
    let down = dir.join("down");
    std::fs::create_dir_all(&down).unwrap();
    let job = FileJob {
        srcs: Srcs::Phone(vec![b"/sdcard/up.bin".to_vec()]),
        dest: Dest::Pc(down.clone()),
        moving: false,
        conflict: Conflict::Skip,
    };
    let s = g.app.sessions.get_mut(&key).unwrap();
    s.files.start_job(&jobs, &key, Some(&dev), job, None);
    // (a file of the listing's size is not known here: asked the same)
    s.files.confirm_slow(&jobs);
    g.until(Duration::from_secs(60), "the pull ended", |a| {
        a.sessions[&key]
            .files
            .transfers
            .get(1)
            .is_some_and(|t| t.result.is_some())
    });
    assert_eq!(std::fs::read(down.join("up.bin")).unwrap(), body);
}

/// The live view through the companion, over the network: it starts small
/// on a slow link, and shows pictures.
#[test]
fn the_live_view_runs_small_over_the_network() {
    let _net = on_bluetooth();
    fixture_decoder();
    let f = bt_server();
    let mut phone = Phone::new("Pixel_9");
    phone.bench = Some(BenchScreen::new(270, 600, 8));
    let id = f.add_phone(
        PHONE,
        phone.with_companion(FakeCompanion {
            fps: 8,
            stream_extras: true,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    let key = open_measured(&mut g);
    let s = g.app.sessions.get_mut(&key).unwrap();
    s.tab = Tab::Screen;
    s.screen.allow_unpinned = true;
    let dev = s.device.clone().unwrap();
    s.screen.start(&g.app.jobs, &key, &dev);
    g.until(Duration::from_secs(30), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    assert_eq!(g.app.sessions[&key].screen.state, LinkState::Streaming);
    assert_eq!(
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .streams_started,
        1
    );
}

/// A camera view (the helper over ADB): over the network it asks for a
/// small picture and few frames.
#[test]
fn a_camera_view_over_the_network_asks_for_little() {
    let _net = on_bluetooth();
    fixture_decoder();
    helper();
    let f = bt_server();
    let mut p = Phone::new("Pixel_9");
    p.mirror.fps = 8;
    let id = f.add_phone(PHONE, p);
    let mut g = Gui::new(&f);
    let key = open_measured(&mut g);
    g.frame();
    let s = g.app.sessions.get_mut(&key).unwrap();
    let dev = s.device.clone().unwrap();
    s.views
        .start(
            &g.app.jobs,
            &key,
            &dev,
            Source::Camera {
                id: None,
                facing: Some(axross_android_buddy::fastmode::wire::Facing::Back),
                size: None,
            },
        )
        .unwrap();
    g.until(Duration::from_secs(60), "the camera's picture", |a| {
        a.sessions[&key]
            .views
            .windows
            .iter()
            .any(|w| w.has_picture())
    });
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let r = p.mirror.running();
    assert_eq!(r.len(), 1);
    let n = |k: &str| {
        r[0].args
            .get(k)
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap()
    };
    assert!(n("bit_rate") <= 600_000, "{:?}", r[0].args);
    assert!(n("max_fps") <= 10, "{:?}", r[0].args);
    assert!(n("max_size") <= 720, "{:?}", r[0].args);
}

/// The USB-only things say so, and nothing is sent: the bootloader, recovery
/// and sideload need a cable (the phone would be gone from the network).
#[test]
fn the_usb_only_modes_say_a_cable_is_needed() {
    let _net = on_bluetooth();
    let f = bt_server();
    f.add_phone(PHONE, Phone::new("Pixel_8"));
    let mut g = Gui::new(&f);
    let key = open_measured(&mut g);
    for t in [
        buddy_adb::RebootTarget::Bootloader,
        buddy_adb::RebootTarget::Recovery,
        buddy_adb::RebootTarget::Fastboot,
        buddy_adb::RebootTarget::Sideload,
    ] {
        g.app.open_ask(
            &key,
            (
                "Restart".into(),
                "x".into(),
                "Restart".into(),
                axross_android_buddy::ui::AskAction::Reboot(t),
            ),
        );
        let s = &g.app.sessions[&key];
        assert!(
            s.notice
                .as_ref()
                .is_some_and(|n| n.1 && n.0.starts_with("Needs a USB cable")),
            "{t:?}: {:?}",
            s.notice
        );
        assert!(g.app.ask.is_none(), "no question is asked: {t:?}");
    }
    // a plain restart is possible (the phone comes back on the cable or
    // by itself)
    g.app.sessions.get_mut(&key).unwrap().notice = None;
    g.app.open_ask(
        &key,
        (
            "Restart".into(),
            "x".into(),
            "Restart".into(),
            axross_android_buddy::ui::AskAction::Reboot(buddy_adb::RebootTarget::System),
        ),
    );
    assert!(
        g.app.sessions[&key]
            .notice
            .as_ref()
            .is_none_or(|n| !n.0.starts_with("Needs a USB cable"))
    );
}

/// The shell's PTY over the network: a prompt, a typed command, its answer
/// (each turn costs the link's round trip) - the same session as over a
/// cable.
#[test]
fn the_terminal_works_over_the_network() {
    use std::sync::mpsc;
    use std::time::Instant;
    let _net = on_bluetooth();
    let f = bt_server();
    f.add_phone(PHONE, Phone::default());
    let adb = buddy_adb::Adb::new(buddy_adb::Server::new(f.addr).unwrap());
    // (the user's answer is given: this test is about the terminal - review
    // net-10 R10-1, the adb layer's gate)
    buddy_adb::gate::set(PHONE, true);
    std::thread::spawn(move || {
        let e = adb
            .devices(&buddy_adb::Ctl::timeout(Duration::from_secs(5)))
            .unwrap()
            .into_iter()
            .find(|e| e.serial == PHONE)
            .unwrap();
        let dev = buddy_device::Device::open(
            &adb,
            &e.transport(),
            &buddy_adb::Ctl::timeout(Duration::from_secs(20)),
        )
        .unwrap();
        let req = buddy_adb::pty::PtyRequest::new(b"", 24, 80);
        let s = buddy_adb::pty::open(
            &dev.adb,
            &dev.t,
            &dev.features,
            &req,
            &buddy_adb::Ctl::timeout(Duration::from_secs(20)),
        )
        .expect("a session over the network");
        let (mut r, mut w) = s
            .split(
                buddy_adb::Ctl::until_cancelled(),
                buddy_adb::Ctl::until_cancelled(),
            )
            .unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = r.run(&mut |d| tx.send(d.to_vec()).is_ok());
        });
        let t = Instant::now();
        let mut seen = String::new();
        let mut typed = false;
        while !seen.contains("hello-bt") {
            assert!(
                t.elapsed() < Duration::from_secs(40),
                "no answer over the network: {seen:?}"
            );
            if let Ok(d) = rx.recv_timeout(Duration::from_millis(50)) {
                seen.push_str(&String::from_utf8_lossy(&d));
            }
            if !typed && seen.contains("fake:/ $") {
                w.input(b"echo hello-bt\r").unwrap();
                typed = true;
            }
        }
    })
    .join()
    .unwrap();
}
