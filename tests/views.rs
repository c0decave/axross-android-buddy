//! The views of their own against the fake phone's helper (buddy-fake's
//! mirror: several sessions, a camera source, an app's display, a UHID
//! sink): a camera's stream and its switch, an app's window with input on
//! that app's display (two windows, each its own), the HID keyboard's and
//! gamepad's reports, the Android version each needs, and every view
//! ending with its window or with the phone. Every frame of the real App
//! under the GUI tests' CPU budget (tests/stream_gui).
#![cfg(unix)]

mod stream_gui;

use std::path::PathBuf;
use std::time::Duration;

use axross_android_buddy::fastmode::{Source, wire::Facing};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::views::{Phase, ViewCmd, ViewKind};
use buddy_fake::{FakeServer, Phone};
use stream_gui::{Gui, fixture_decoder};

/// The fake helper as the pinned one (as tests/stream.rs does it): one
/// jar for the whole test binary (the tests run at once and share the
/// environment), left in the temporary folder.
fn helper() -> PathBuf {
    static JAR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    JAR.get_or_init(|| {
        let dir = buddy_fake::scratch::shared(format!("buddy-views-test-{}", std::process::id()));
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
    })
    .clone()
}

/// The fake's helper at 15 pictures a second (the tests' decoder is
/// plain Rust: several windows at 60 would measure the machine).
fn slow(mut p: Phone) -> Phone {
    p.mirror.fps = 15;
    p
}

/// The phone opened on the Screen tab (no live view).
fn open(g: &mut Gui) -> DeviceKey {
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    g.app.sessions.get_mut(&key).unwrap().tab = Tab::Screen;
    key
}

fn start(g: &mut Gui, key: &DeviceKey, source: Source) -> u64 {
    let s = g.app.sessions.get_mut(key).unwrap();
    let dev = s.device.clone().unwrap();
    s.views.start(&g.app.jobs, key, &dev, source).unwrap()
}

fn window<'a>(
    g: &'a Gui,
    key: &DeviceKey,
    id: u64,
) -> Option<&'a axross_android_buddy::ui::views::ViewWindow> {
    g.app.sessions[key]
        .views
        .windows
        .iter()
        .find(|w| w.id == id)
}

fn send(g: &Gui, key: &DeviceKey, id: u64, c: ViewCmd) {
    assert!(window(g, key, id).unwrap().send(c));
}

fn close(g: &mut Gui, key: &DeviceKey, id: u64) {
    let v = &mut g.app.sessions.get_mut(key).unwrap().views;
    assert!(v.close(id), "no window {id}");
}

/// A camera: only the camera's session (control off), CAMERAS offered,
/// the back camera's stream at its size; another camera and size on
/// CAMERA; the indicator while it runs; the helper's end with the window.
#[test]
fn a_camera_view_streams_switches_and_ends_with_its_window() {
    fixture_decoder();
    helper();
    let f = FakeServer::start();
    let id = f.add_phone("CAM", slow(Phone::new("Pixel_9")));
    let mut g = Gui::new(&f);
    let key = open(&mut g);
    let v = start(
        &mut g,
        &key,
        Source::Camera {
            id: None,
            facing: Some(Facing::Back),
            size: None,
        },
    );
    g.until(Duration::from_secs(15), "the camera's picture", |a| {
        a.sessions[&key]
            .views
            .windows
            .iter()
            .any(|w| w.has_picture() && w.size == [320, 240])
    });
    assert!(
        g.app.sessions[&key].views.camera_on(),
        "no camera indicator"
    );
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let s = p.mirror.running();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].args.get("source").map(String::as_str), Some("camera"));
        assert_eq!(
            s[0].args.get("camera_facing").map(String::as_str),
            Some("back")
        );
        assert_eq!(s[0].args.get("control").map(String::as_str), Some("0"));
        assert_eq!(s[0].camera.as_deref(), Some("0"));
    }
    // (the camera list is its own packet: it may come after the first
    // picture on a slow runner)
    g.until(Duration::from_secs(10), "the camera list", |a| {
        a.sessions[&key]
            .views
            .windows
            .iter()
            .any(|w| w.info.cameras.len() == 2)
    });
    let w = window(&g, &key, v).unwrap();
    assert_eq!(w.kind, ViewKind::Camera);
    assert_eq!(w.info.cameras.len(), 2);
    assert_eq!(w.info.cameras[1].facing, Facing::Front);
    // the front camera, at its smaller size
    send(&g, &key, v, ViewCmd::Camera("1".into(), 160, 112));
    g.until(Duration::from_secs(10), "the front camera", |a| {
        a.sessions[&key]
            .views
            .windows
            .iter()
            .any(|w| w.size == [160, 112] && w.info.source.as_ref().is_some_and(|s| s.name == "1"))
    });
    assert_eq!(
        f.phone(id).lock().unwrap().mirror.running()[0]
            .camera
            .as_deref(),
        Some("1")
    );
    // the window closed: the helper ends (BYE), the camera is off
    close(&mut g, &key, v);
    assert!(!g.app.sessions[&key].views.camera_on());
    g.until(Duration::from_secs(10), "the helper's end", |_| {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        p.mirror.running().is_empty() && p.mirror.sessions.iter().all(|s| s.ended)
    });
}

/// Two app windows: each its own display (7, 8) with its app, input to
/// each goes to its own display, closing one leaves the other.
/// The app windows' body, on a cable or over a Bluetooth-like link.
fn app_run(f: FakeServer, serial: &str, patience: u32) {
    fixture_decoder();
    helper();
    let id = f.add_phone(serial, slow(Phone::new("Pixel_9")));
    let mut g = Gui::new(&f);
    let key = open(&mut g);
    g.app.wifi.plain_ack.insert(key.serial.clone());
    let a = start(
        &mut g,
        &key,
        Source::App {
            package: "org.example.notes".into(),
            size: Some((400, 720)),
            dpi: None,
        },
    );
    let b = start(
        &mut g,
        &key,
        Source::App {
            package: "org.example.maps".into(),
            size: Some((360, 640)),
            dpi: None,
        },
    );
    g.until(
        Duration::from_secs(15) * patience,
        "both apps' pictures",
        |app| {
            app.sessions[&key]
                .views
                .windows
                .iter()
                .filter(|w| w.has_picture() && w.info.source.is_some())
                .count()
                == 2
        },
    );
    let display = |g: &Gui, w: u64| window(g, &key, w).unwrap().info.source.clone().unwrap();
    let (da, db) = (display(&g, a), display(&g, b));
    assert_eq!(da.kind, axross_android_buddy::fastmode::wire::SOURCE_APP);
    assert_eq!(da.name, "org.example.notes");
    assert_eq!(db.name, "org.example.maps");
    assert_ne!(da.display, db.display);
    assert!(
        da.display != 0 && db.display != 0,
        "an app on the main display"
    );
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let s = p
            .mirror
            .running()
            .into_iter()
            .find(|s| s.args.get("start_app").map(String::as_str) == Some("org.example.notes"))
            .unwrap();
        assert_eq!(s.args.get("source").map(String::as_str), Some("app"));
        assert_eq!(
            s.args.get("display_size").map(String::as_str),
            Some("400x720")
        );
        assert_eq!(s.args.get("control").map(String::as_str), Some("1"));
    }
    // a press and a release on window a's picture: a touch on a's display
    let rect = window(&g, &key, a).unwrap().view_rect.unwrap();
    let c = rect.center();
    g.events = vec![
        egui::Event::PointerMoved(c),
        egui::Event::PointerButton {
            pos: c,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        },
    ];
    g.frame();
    g.events = vec![egui::Event::PointerButton {
        pos: c,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    }];
    g.frame();
    // Back in window b: a key on b's display
    send(&g, &key, b, ViewCmd::Key(4));
    g.until(
        Duration::from_secs(5) * patience,
        "the input at the helpers",
        |_| {
            let p = f.phone(id);
            let p = p.lock().unwrap();
            let touches: Vec<(u8, u32)> = p
                .mirror
                .sessions
                .iter()
                .flat_map(|s| s.touches.iter().map(|t| (t.0, t.3)))
                .collect();
            let keys: Vec<(bool, u32, u32)> = p
                .mirror
                .sessions
                .iter()
                .flat_map(|s| s.keys.iter().copied())
                .collect();
            touches == [(0, da.display), (1, da.display)]
                && keys == [(true, 4, db.display), (false, 4, db.display)]
        },
    );
    // the touch at the picture's middle is the display's middle
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let t = p
            .mirror
            .sessions
            .iter()
            .flat_map(|s| s.touches.iter())
            .next()
            .unwrap();
        assert!(
            (t.1 as i32 - 32768).abs() < 1200 && (t.2 as i32 - 32768).abs() < 1200,
            "{t:?}"
        );
    }
    // window a closed: its helper ends, b's goes on
    close(&mut g, &key, a);
    g.until(
        Duration::from_secs(10) * patience,
        "a's helper's end",
        |_| {
            let p = f.phone(id);
            let p = p.lock().unwrap();
            let r = p.mirror.running();
            r.len() == 1
                && r[0].args.get("start_app").map(String::as_str) == Some("org.example.maps")
        },
    );
    let shown = window(&g, &key, b).unwrap().frames_shown;
    g.for_time(Duration::from_millis(400));
    // (b goes on: on a slow shared wire its next picture may be a moment away)
    g.until(Duration::from_secs(5) * patience, "b goes on", |a| {
        a.sessions[&key]
            .views
            .windows
            .iter()
            .find(|w| w.id == b)
            .is_some_and(|w| w.frames_shown > shown)
    });
    close(&mut g, &key, b);
}

#[test]
fn app_windows_route_input_to_their_own_display() {
    app_run(FakeServer::start(), "APP", 1);
}

/// Two app windows over the phone's own network: the helper's streams and
/// the input of both on one shared wire (review net-1).
#[test]
fn app_windows_over_a_bluetooth_link() {
    let f = FakeServer::start()
        .with_link(Duration::from_millis(40), 600_000)
        .with_shared_link();
    app_run(f, "192.168.44.1:5555", 4);
}

/// The HID keyboard: opened on the phone (the UHID sink), keys as usage
/// IDs with their modifiers, a release when the focus goes; text is not
/// sent while it is on. The gamepad: opened as its own device, its neutral
/// report when it is turned off, then closed.
/// The HID test's body: on a cable and over a Bluetooth-like link (a
/// network transport, one shared wire, a long round trip) - `patience`
/// scales its waits.
fn hid_run(f: FakeServer, serial: &str, patience: u32) {
    fixture_decoder();
    helper();
    let id = f.add_phone(serial, slow(Phone::new("Pixel_9")));
    let mut g = Gui::new(&f);
    let key = open(&mut g);
    // (a plaintext transport asks first: the user's word, this session)
    g.app.wifi.plain_ack.insert(key.serial.clone());
    let v = start(
        &mut g,
        &key,
        Source::App {
            package: "org.example.notes".into(),
            size: Some((360, 640)),
            dpi: None,
        },
    );
    g.until(
        Duration::from_secs(15) * patience,
        "the app's picture",
        |a| {
            a.sessions[&key].views.windows.iter().any(|w| {
                w.has_picture() && w.info.has(axross_android_buddy::fastmode::wire::CAP_UHID)
            })
        },
    );
    g.app.sessions.get_mut(&key).unwrap().views.windows[0].set_keyboard(true);
    g.until(
        Duration::from_secs(5) * patience,
        "the keyboard on the phone",
        |a| a.sessions[&key].views.windows[0].info.keyboard,
    );
    // the picture gets the focus with a click, then Shift+A, a typed "A"
    let c = window(&g, &key, v).unwrap().view_rect.unwrap().center();
    g.events = vec![
        egui::Event::PointerMoved(c),
        egui::Event::PointerButton {
            pos: c,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        },
    ];
    g.frame();
    g.events = vec![egui::Event::PointerButton {
        pos: c,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    }];
    g.frame();
    let shift = egui::Modifiers {
        shift: true,
        ..Default::default()
    };
    let key_ev = |k: egui::Key, pressed: bool, repeat: bool, m: egui::Modifiers| egui::Event::Key {
        key: k,
        physical_key: Some(k),
        pressed,
        repeat,
        modifiers: m,
    };
    g.events = vec![
        egui::Event::ModifiersChanged(shift),
        key_ev(egui::Key::ShiftLeft, true, false, shift),
        key_ev(egui::Key::A, true, false, shift),
        egui::Event::Text("A".into()),
        // (a repeat: the phone's own)
        key_ev(egui::Key::A, true, true, shift),
    ];
    g.frame();
    g.events = vec![key_ev(egui::Key::A, false, false, shift)];
    g.frame();
    g.events = vec![
        key_ev(egui::Key::ShiftLeft, false, false, Default::default()),
        egui::Event::ModifiersChanged(Default::default()),
    ];
    g.frame();
    // a key held when the keyboard is turned off is let go first
    g.events = vec![key_ev(egui::Key::Z, true, false, Default::default())];
    g.frame();
    g.app.sessions.get_mut(&key).unwrap().views.windows[0].set_keyboard(false);
    g.until(
        Duration::from_secs(5) * patience,
        "the reports at the helper, then the close",
        |_| {
            let p = f.phone(id);
            let p = p.lock().unwrap();
            let s = &p.mirror.sessions[0];
            s.hid_reports.len() >= 6 && !s.hid_open.contains_key(&1)
        },
    );
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let s = &p.mirror.sessions[0];
        assert_eq!(s.hid_made, vec![(1, 1)]);
        let reports: Vec<Vec<u8>> = s.hid_reports.iter().map(|(_, r)| r.clone()).collect();
        assert_eq!(
            reports[..5],
            [
                vec![0x02, 0, 0, 0, 0, 0, 0, 0],
                vec![0x02, 0, 0x04, 0, 0, 0, 0, 0],
                vec![0x02, 0, 0, 0, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 0, 0, 0, 0],
                vec![0, 0, 0x1D, 0, 0, 0, 0, 0],
            ]
        );
        assert_eq!(reports.last().unwrap(), &vec![0u8; 8], "Z was not let go");
        // no text and no key codes while the keyboard is a HID one
        assert!(
            !s.controls.iter().any(|(t, _)| *t == 3 || *t == 2),
            "text or a key code went besides the HID keyboard"
        );
    }
    // the gamepad: its own device; off - a neutral report, then closed
    send(&g, &key, v, ViewCmd::Gamepad(true));
    g.until(
        Duration::from_secs(5) * patience,
        "the gamepad made",
        |_| {
            f.phone(id).lock().unwrap().mirror.sessions[0]
                .hid_made
                .contains(&(2, 2))
        },
    );
    g.for_time(Duration::from_millis(200));
    send(&g, &key, v, ViewCmd::Gamepad(false));
    g.until(
        Duration::from_secs(5) * patience,
        "the gamepad closed",
        |_| {
            let p = f.phone(id);
            let p = p.lock().unwrap();
            let s = &p.mirror.sessions[0];
            !s.hid_open.contains_key(&2)
        },
    );
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let s = &p.mirror.sessions[0];
        if let Some((_, r)) = s.hid_reports.iter().rev().find(|(id, _)| *id == 2) {
            assert_eq!(
                r,
                &axross_android_buddy::hid::Pad::default().report().to_vec(),
                "the last gamepad report is not neutral"
            );
        }
    }
    close(&mut g, &key, v);
    g.until(
        Duration::from_secs(10) * patience,
        "the helper's end: its devices gone",
        |_| {
            let p = f.phone(id);
            let p = p.lock().unwrap();
            p.mirror.sessions[0].ended && p.mirror.sessions[0].hid_open.is_empty()
        },
    );
}

#[test]
fn hid_keyboard_and_gamepad_reports() {
    hid_run(FakeServer::start(), "HID", 1);
}

/// The same over the phone's own network: an `ip:port` transport and a
/// Bluetooth-like link, every connection of the phone on one wire (review
/// net-1: HID over the network, one-way reports behind a long round trip).
#[test]
fn hid_reports_over_a_bluetooth_link() {
    let f = FakeServer::start()
        .with_link(Duration::from_millis(40), 300_000)
        .with_shared_link();
    hid_run(f, "192.168.44.1:5555", 4);
}

/// A camera needs Android 12, an app's display Android 10: on an older
/// phone the helper says so before it makes anything, and the window says
/// it ended and why.
#[test]
fn each_view_needs_its_android() {
    fixture_decoder();
    helper();
    let f = FakeServer::start();
    let mut phone = slow(Phone::new("Pixel_3"));
    phone.mirror.sdk = 30;
    let id = f.add_phone("OLD", phone);
    let mut g = Gui::new(&f);
    let key = open(&mut g);
    let v = start(
        &mut g,
        &key,
        Source::Camera {
            id: None,
            facing: None,
            size: None,
        },
    );
    g.until(Duration::from_secs(10), "the camera refused", |a| {
        a.sessions[&key]
            .views
            .windows
            .iter()
            .any(|w| matches!(&w.info.phase, Phase::Ended(why) if why.contains("Android 12")))
    });
    assert!(!g.app.sessions[&key].views.camera_on());
    close(&mut g, &key, v);
    // an app's display works on 11
    let a = start(
        &mut g,
        &key,
        Source::App {
            package: "org.example.notes".into(),
            size: Some((360, 640)),
            dpi: None,
        },
    );
    g.until(Duration::from_secs(15), "the app on Android 11", |app| {
        app.sessions[&key]
            .views
            .windows
            .iter()
            .any(|w| w.has_picture())
    });
    close(&mut g, &key, a);
    f.phone(id).lock().unwrap().mirror.sdk = 28;
    let a = start(
        &mut g,
        &key,
        Source::App {
            package: "org.example.notes".into(),
            size: Some((360, 640)),
            dpi: None,
        },
    );
    g.until(
        Duration::from_secs(10),
        "the app refused on Android 9",
        |app| {
            app.sessions[&key].views.windows.iter().any(|w| {
                w.id == a
                    && matches!(&w.info.phase, Phase::Ended(why) if why.contains("Android 10"))
            })
        },
    );
}

/// The phone goes: every view's window closes, said once, and the helpers
/// end on the phone (their connection is gone).
#[test]
fn views_end_when_the_phone_goes() {
    fixture_decoder();
    helper();
    let f = FakeServer::start();
    let id = f.add_phone("GONE", slow(Phone::new("Pixel_9")));
    let mut g = Gui::new(&f);
    let key = open(&mut g);
    start(
        &mut g,
        &key,
        Source::Camera {
            id: None,
            facing: None,
            size: None,
        },
    );
    start(
        &mut g,
        &key,
        Source::App {
            package: "org.example.notes".into(),
            size: Some((360, 640)),
            dpi: None,
        },
    );
    g.until(Duration::from_secs(15), "both views live", |a| {
        a.sessions[&key]
            .views
            .windows
            .iter()
            .filter(|w| w.has_picture())
            .count()
            == 2
    });
    // (the phone's state, kept: the fake forgets an unplugged transport)
    let phone = f.phone(id);
    f.unplug(id);
    g.until(Duration::from_secs(10), "the windows closed", |a| {
        a.sessions
            .get(&key)
            .is_none_or(|s| s.views.windows.is_empty() && s.views.notice.is_some())
    });
    g.until(Duration::from_secs(10), "the helpers' end", |_| {
        phone
            .lock()
            .unwrap()
            .mirror
            .sessions
            .iter()
            .all(|s| s.ended)
    });
}

/// Nothing starts by itself: no helper without the notice's button, and
/// a package that is not one never reaches the phone.
#[test]
fn nothing_runs_without_the_users_start() {
    fixture_decoder();
    helper();
    let f = FakeServer::start();
    let id = f.add_phone("IDLE", slow(Phone::new("Pixel_9")));
    let mut g = Gui::new(&f);
    let key = open(&mut g);
    g.for_time(Duration::from_millis(500));
    assert_eq!(f.phone(id).lock().unwrap().mirror.starts, 0);
    let s = g.app.sessions.get_mut(&key).unwrap();
    let dev = s.device.clone().unwrap();
    for bad in ["notes", "org.example;reboot", "org.example $(id)"] {
        let r = s.views.start(
            &g.app.jobs,
            &key,
            &dev,
            Source::App {
                package: bad.into(),
                size: None,
                dpi: None,
            },
        );
        assert!(r.is_err(), "{bad} taken");
    }
    assert!(s.views.windows.is_empty());
    g.for_time(Duration::from_millis(300));
    assert_eq!(f.phone(id).lock().unwrap().mirror.starts, 0);
}
