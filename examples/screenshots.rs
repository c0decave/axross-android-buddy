//! The README's pictures (`docs/screenshots/*.png`), made again with one
//! command:
//!
//! ```sh
//! cargo run --example screenshots              # into docs/screenshots
//! cargo run --example screenshots -- <folder>  # somewhere else
//! ```
//!
//! The program's real window (egui_kittest on wgpu, 1400×900) runs against
//! buddy-fake's adb server with a demo phone whose data is all invented:
//! photos and folders, apps, SMS threads, contacts, sockets, CAs, a log and
//! a home screen drawn here. Nothing of this computer is shown: the PC side
//! is a demo folder made for the run (shown as `~/Pictures`, a relative
//! path inside it), and so are the settings and state folders
//! (`~/.config`, `~/.local/state`).
//!
//! The text is drawn as the real window draws it - the program's own
//! fonts (src/fonts.rs: egui's, its symbol fonts and Hack's arrows - every
//! symbol the window draws), then the system's fonts for what they lack
//! (eframe's "system_fonts"). A character no font can draw stops the run
//! instead of becoming a box.
//!
//! Needs a GPU adapter (Linux without one: Mesa's lavapipe, e.g.
//! `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json`).
// (the demo phone's own screen and photos are drawn in colours of their
// own: they are the phone's pictures, not the program's look)
#![allow(clippy::disallowed_types)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::ui::Tab;
use axross_android_buddy::{App, Window};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeLog, FakePackage, FakeServer, Node, Phone};
use egui::{Color32, Pos2, Rect, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

/// The window's size: a desktop's.
const SIZE: [f32; 2] = [1400.0, 900.0];
/// The demo phone's screen, as the companion streams it (half its pixels).
const PHONE: (u32, u32) = (540, 1200);
/// 2026-12-02 09:41 UTC, the demo's "now" (ms).
const NOW_MS: u64 = 1_796_204_460_000;

type State = Window;

fn main() {
    let out = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/screenshots"));
    std::fs::create_dir_all(&out).expect("the output folder");
    let out = out.canonicalize().expect("the output folder");

    // The run's own folder: the PC side's demo files, the settings, the
    // outbox and the journals - nothing of this computer's.
    let root = std::env::temp_dir().join(format!("buddy-readme-demo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    demo_pc_folder(&root.join("~"));
    std::fs::create_dir_all(root.join("~/.config")).unwrap();
    std::fs::create_dir_all(root.join("~/.local/state")).unwrap();
    std::env::set_current_dir(&root).unwrap();
    // (relative, inside the run's folder: the window shows them as
    // "~/.config/…" - never this computer's paths)
    // SAFETY: no other thread runs yet.
    unsafe {
        std::env::set_var("BUDDY_CONFIG_DIR", "~/.config");
        std::env::set_var("BUDDY_STATE_DIR", "~/.local/state");
    }

    let photo = photo(1080, 1920, 0);
    let home_screen = render_home_screen(&photo);

    let f = FakeServer::start();
    f.add_phone("NMB7A0425DEMO", demo_phone(home_screen));
    f.add_phone("ORB11T0718DEMO", tablet());

    let mut h = window(f.addr, PathBuf::from("~/Pictures"));
    steps_until(&mut h, "both devices listed", |a| a.sessions.len() == 2);
    {
        let app = &mut h.state_mut().app;
        let key = app
            .sessions
            .keys()
            .find(|k| k.serial == "NMB7A0425DEMO")
            .cloned()
            .unwrap();
        app.selected = Some(key);
    }
    steps_until(&mut h, "the demo phone open", |a| {
        session(a).device.is_some()
    });

    // (0.2.0: the design's Graphite and Daylight, High contrast, and a
    // theme of 0.1 in the new system - Neon Dusk)
    let shots: [(&str, &str, Shot); 10] = [
        ("screen", "graphite", Shot::Screen),
        ("files", "daylight", Shot::Files),
        ("apps", "neon-dusk", Shot::Apps),
        ("messages", "graphite", Shot::Messages),
        ("companion", "daylight", Shot::Companion),
        ("network", "daylight", Shot::Network),
        ("certificates", "high-contrast", Shot::Certs),
        ("modem", "graphite", Shot::Modem),
        ("phones", "daylight", Shot::Phones),
        ("settings", "graphite", Shot::Settings),
    ];
    for (name, theme, shot) in shots {
        prepare(&mut h, theme, shot);
        settle(&mut h);
        nothing_of_this_computer(&h, &root);
        let img = h.render().expect("rendered");
        let path = out.join(format!("{name}.png"));
        save_png(&img, &path);
        eprintln!(
            "{} ({} KB)",
            path.display(),
            std::fs::metadata(&path).unwrap().len() / 1024
        );
    }
    h.state_mut().app.shutdown();
    drop(h);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[derive(Clone, Copy)]
enum Shot {
    Screen,
    Files,
    Apps,
    Messages,
    Companion,
    Network,
    Certs,
    Modem,
    Phones,
    Settings,
}

fn window(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    Harness::builder()
        .with_size(SIZE)
        .with_render_cursor(false)
        // (the real window's fonts: the program's own, then the system's
        // for what they lack - eframe's "system_fonts")
        .with_context_setup(system_fonts)
        .wgpu()
        // (the real window: eframe's app, as main.rs starts it)
        .build_eframe(move |cc| {
            let mut app = App::with_settings(
                &cc.egui_ctx,
                Adb::new(Server::new(addr).unwrap()),
                home,
                Default::default(),
            );
            // (the local cache as a user has it, its key in a keyring of
            // the run's own - never this computer's keyring; the files in
            // the run's folder)
            app.cache = buddy_cache::Cache::new(
                axross_android_buddy::cache::root(),
                buddy_cache::keyring::Memory::new(),
            );
            Window { app }
        })
}

fn system_fonts(ctx: &egui::Context) {
    ctx.add_font_provider(Arc::new(
        egui_system_font_provider::SystemFontProvider::new().with_locale(Some("en")),
    ));
}

fn session(a: &App) -> &axross_android_buddy::ui::Session {
    &a.sessions[a.selected.as_ref().unwrap()]
}

fn session_mut(a: &mut App) -> &mut axross_android_buddy::ui::Session {
    let k = a.selected.clone().unwrap();
    a.sessions.get_mut(&k).unwrap()
}

fn steps_until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    loop {
        h.step();
        if done(&h.state().app) {
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn until_label(h: &mut Harness<'_, State>, label: &str) {
    let t = Instant::now();
    while h.query_all_by_label_contains(label).next().is_none() {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {label:?}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// No text in the window names this computer: the run's folder, the home
/// folder, the host's name, a temporary folder.
fn nothing_of_this_computer(h: &Harness<'_, State>, root: &Path) {
    let mut private = vec![root.display().to_string(), "/tmp/".to_owned()];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
        && home.components().count() > 1
    {
        private.push(home.display().to_string());
    }
    if let Ok(host) = std::fs::read_to_string("/etc/hostname")
        && host.trim().len() >= 4
    {
        private.push(host.trim().to_owned());
    }
    for p in &private {
        assert!(
            h.query_all_by_label_contains(p).next().is_none(),
            "the window shows {p:?}"
        );
    }
}

/// A few frames for the workers' answers and the layout to settle.
fn settle(h: &mut Harness<'_, State>) {
    for _ in 0..12 {
        h.step();
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn prepare(h: &mut Harness<'_, State>, theme: &str, shot: Shot) {
    {
        let app = &mut h.state_mut().app;
        app.settings.theme = theme.into();
        app.appearance.settings_open = matches!(shot, Shot::Settings);
        // (0.2.0) the several-phones view: both phones checked
        app.multi.open = matches!(shot, Shot::Phones);
        app.multi.checked = if app.multi.open {
            app.sessions.keys().cloned().collect()
        } else {
            Default::default()
        };
        let s = session_mut(app);
        s.tab = match shot {
            Shot::Screen | Shot::Settings => Tab::Screen,
            Shot::Files => Tab::Files,
            Shot::Apps => Tab::Apps,
            Shot::Messages => Tab::Messages,
            Shot::Companion => Tab::Companion,
            Shot::Network => Tab::Network,
            Shot::Certs => Tab::Certs,
            Shot::Modem => Tab::Modem,
            Shot::Phones => Tab::Files,
        };
    }
    settle(h);
    match shot {
        Shot::Screen => {
            {
                let app = &mut h.state_mut().app;
                let jobs = app.jobs.clone();
                let s = session_mut(app);
                s.screen.allow_unpinned = true;
                let (key, dev) = (s.key.clone(), s.device.clone().unwrap());
                s.screen.start(&jobs, &key, &dev);
            }
            steps_until(h, "the live picture", |a| session(a).screen.has_picture());
            steps_until(h, "the messenger row", |a| {
                !session(a).screen.messengers.is_empty()
            });
        }
        Shot::Files => {
            steps_until(h, "the PC folder listed", |a| {
                !session(a).files.local.items.is_empty()
            });
            {
                let app = &mut h.state_mut().app;
                let jobs = app.jobs.clone();
                let s = session_mut(app);
                let (key, dev) = (s.key.clone(), s.device.clone().unwrap());
                s.files
                    .open_phone_folder(&jobs, &key, &dev, b"/sdcard/DCIM/Camera");
            }
            steps_until(h, "the camera folder listed", |a| {
                let f = &session(a).files;
                f.remote_path == b"/sdcard/DCIM/Camera"
                    && f.remote
                        .items
                        .iter()
                        .any(|e| e.name == b"IMG_20261129_163512.jpg")
            });
            let i = {
                let a = &h.state().app;
                session(a)
                    .files
                    .remote
                    .items
                    .iter()
                    .position(|e| e.name == b"IMG_20261129_163512.jpg")
                    .expect("the photo listed")
            };
            session_mut(&mut h.state_mut().app).files.select(true, i);
            steps_until(h, "the preview", |a| session(a).files.preview.is_some());
            // (0.1.2) a copy to this computer done, in the job list, and a
            // second photo Ctrl-clicked: the status line's count and size
            {
                let app = &mut h.state_mut().app;
                let jobs = app.jobs.clone();
                let s = session_mut(app);
                let (key, dev) = (s.key.clone(), s.device.clone().unwrap());
                let job = axross_android_buddy::fileops::FileJob {
                    srcs: axross_android_buddy::fileops::Srcs::Phone(vec![
                        b"/sdcard/DCIM/Camera/IMG_20261124_190533.jpg".to_vec(),
                    ]),
                    dest: axross_android_buddy::fileops::Dest::Pc(s.files.local_path.clone()),
                    moving: false,
                    conflict: buddy_device::files::Conflict::Skip,
                };
                s.files.start_job(&jobs, &key, Some(&dev), job, None);
            }
            steps_until(h, "the copy done", |a| {
                session(a)
                    .files
                    .transfers
                    .iter()
                    .all(|t| t.result.is_some())
                    && session(a)
                        .files
                        .local
                        .items
                        .iter()
                        .any(|e| e.name == "IMG_20261124_190533.jpg")
                    && session(a).files.local.loading_since.is_none()
                    && session(a).files.remote.loading_since.is_none()
            });
            let j = {
                let a = &h.state().app;
                session(a)
                    .files
                    .remote
                    .items
                    .iter()
                    .position(|e| e.name == b"IMG_20261124_190533.jpg")
                    .expect("the second photo listed")
            };
            session_mut(&mut h.state_mut().app)
                .files
                .remote
                .click(j, egui::Modifiers::COMMAND);
        }
        Shot::Apps => {
            until_label(h, "com.fernweh.trails");
            h.get_by_label_contains("com.fernweh.trails").click();
            until_label(h, "ACCESS_FINE_LOCATION");
        }
        Shot::Settings => {
            // (0.2.0: Settings is a page - its themes as previews)
            until_label(h, "Neon Dusk");
        }
        Shot::Messages => {
            {
                let app = &mut h.state_mut().app;
                let jobs = app.jobs.clone();
                let s = session_mut(app);
                s.messages.allow_unpinned = true;
                let (key, dev) = (s.key.clone(), s.device.clone().unwrap());
                s.messages.start(&jobs, &key, &dev);
            }
            steps_until(h, "the conversations", |a| {
                session(a).messages.threads.len() > 4
            });
            h.get_by_label_contains("Lena Fischer").click();
            steps_until(h, "the conversation", |a| {
                session(a).messages.messages.len() > 4
            });
            // (the whole thread: from the local cache it lands in parts)
            steps_until(h, "the whole conversation", |a| {
                session(a).messages.messages.len() >= 8
            });
        }
        Shot::Companion => {
            use axross_android_buddy::companion_status::Install;
            steps_until(h, "the companion read", |a| {
                session(a).companion.probe.is_some()
            });
            // (the demo's companion is the test suite's fake APK, not the
            // release: shown as the release it stands for, its pinned
            // digest - what a user of the release sees)
            // - or, while the release the program needs is not out yet (a
            // preview), as the development build a user accepted)
            {
                use buddy_companion::setup::{NEEDED_RELEASE, PACKAGE, PINNED};
                let s = session_mut(&mut h.state_mut().app);
                let p = s.companion.probe.as_mut().unwrap();
                match PINNED.iter().find(|(v, _)| *v == NEEDED_RELEASE) {
                    Some(&(release, sha256)) => {
                        p.install = Install::Release {
                            package: PACKAGE.into(),
                            sha256: sha256.into(),
                            release,
                        }
                    }
                    None => {
                        if let Install::Unknown { accepted, .. } = &mut p.install {
                            *accepted = true;
                        }
                    }
                }
            }
            h.get_by_label("Test the connection").click();
            steps_until(h, "the test", |a| {
                session(a)
                    .companion
                    .hello
                    .as_ref()
                    .is_some_and(|r| r.is_ok())
            });
        }
        Shot::Network => {
            steps_until(h, "the sockets", |a| {
                let n = &session(a).network;
                n.sockets.len() > 8 && n.overview.is_some() && !n.names.is_empty()
            });
        }
        Shot::Certs => {
            until_label(h, "Meridian Global Root R3");
            h.get_by_label_contains("Meridian Global Root R3").click();
        }
        Shot::Modem => {
            // (the radio without root: dumpsys and the gsm.* properties of
            // the demo phone - a test network, MCC 001)
            steps_until(h, "the radio read", |a| {
                let m = &session(a).modem;
                m.info.is_some() && m.history.len() >= 2
            });
        }
        Shot::Phones => {
            steps_until(h, "the PC folder listed", |a| {
                !a.multi.local.items.is_empty()
            });
            // (two photos picked: "Push 2 item(s) to each phone's folder")
            let app = &mut h.state_mut().app;
            for (n, name) in ["first-snow.jpg", "harbour-at-dusk.jpg"].iter().enumerate() {
                let i = app
                    .multi
                    .local
                    .items
                    .iter()
                    .position(|e| e.name == *name)
                    .expect("the photo listed");
                let m = if n == 0 {
                    egui::Modifiers::NONE
                } else {
                    egui::Modifiers::COMMAND
                };
                app.multi.local.click(i, m);
            }
        }
    }
}

/// RGB (no alpha: the window is opaque), compressed as far as the PNG
/// encoder goes.
fn save_png(img: &image::RgbaImage, path: &Path) {
    use image::ImageEncoder;
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).into_rgb8();
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    image::codecs::png::PngEncoder::new_with_quality(
        file,
        image::codecs::png::CompressionType::Best,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )
    .unwrap();
}

// ---------------------------------------------------------------- the PC side

/// `~/Pictures` of the demo: a few photos and folders.
fn demo_pc_folder(home: &Path) {
    let pics = home.join("Pictures");
    for d in ["Lake trip 2026", "Screenshots", "Wallpapers"] {
        std::fs::create_dir_all(pics.join(d)).unwrap();
    }
    for (i, name) in [
        "harbour-at-dusk.jpg",
        "first-snow.jpg",
        "market-stall.jpg",
        "bike-tour-map.png",
    ]
    .iter()
    .enumerate()
    {
        let pic = photo(640, 480, i as u32 + 1);
        let data = if name.ends_with(".png") {
            let mut v = Vec::new();
            image::DynamicImage::ImageRgba8(pic)
                .write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png)
                .unwrap();
            v
        } else {
            padded(jpeg(&pic, 80), 2_400_000 + 173_000 * i)
        };
        std::fs::write(pics.join(name), data).unwrap();
    }
    std::fs::write(
        pics.join("notes.txt"),
        b"Pick the best five from the lake trip for the calendar.\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
}

// ------------------------------------------------------------ the demo phone

fn demo_phone(screen_jpeg: Vec<u8>) -> Phone {
    let mut p = Phone::new("Nimbus_7");
    for (k, v) in [
        ("ro.product.model", "Nimbus 7"),
        ("ro.product.manufacturer", "Nimbus"),
        ("ro.product.device", "nimbus7"),
        ("ro.serialno", "NMB7A0425DEMO"),
        ("ro.build.version.release", "15"),
        ("ro.build.version.sdk", "35"),
        ("ro.build.version.security_patch", "2026-11-05"),
        (
            "ro.build.fingerprint",
            "nimbus/nimbus7/nimbus7:15/AP4A.261105.002/4417305:user/release-keys",
        ),
    ] {
        p.props.insert(k.into(), v.into());
    }
    p.product = "nimbus7".into();
    p.device = "nimbus7".into();
    p.files.retain(|k, _| !k.starts_with(b"/sdcard"));
    sdcard(&mut p);
    cacerts(&mut p);
    network(&mut p);
    radio(&mut p);
    p.packages.retain(|x| x.name == "com.android.settings");
    p.packages.extend(apps());
    p.log = log();
    let (threads, messages) = (threads(), messages());
    let stats = demo_stats(&threads, &messages);
    let c = FakeCompanion {
        frames: Arc::new(vec![screen_jpeg]),
        frame_size: PHONE,
        display: (1080, 2400),
        fps: 5,
        foreground: "com.android.launcher3".into(),
        focus: None,
        contacts: contacts(),
        threads,
        messages,
        // (messages.stats: what the phone has, for the line under the
        // conversations - a companion that answers it, as 0.3.0 does)
        stats: Some(stats),
        // (two switches off, as a phone's user leaves them: the Companion
        // tab shows them with their way to the phone)
        share: false,
        keep_awake_optin: false,
        can_show_optin: true,
        // (0.3.0: telephony.info - the radio's state for the Modem tab; the
        // fake adds only that capability, its revision stays 4)
        telephony_info: Some(json!({
            "subscriptions": [{
                "sub_id": 1, "slot_index": 0, "operator_name": "Demo Mobile",
                "operator_numeric": "00101", "sim_state": "ready", "roaming": false,
                "data_network_type": "lte", "voice_network_type": "lte",
                "override_network_type": null,
                "signal": {"level": 3, "lte": {"rsrp": -96, "rsrq": -11, "rssnr": 14, "rssi": -65},
                           "nr": null, "gsm": null, "wcdma": null}
            }],
            "cells": null, "cells_reason": "no_location_permission"
        })),
        // (0.2.0: companion 0.3.1's thumbnails and thread.open)
        v031: true,
        part_data: [(
            901u64,
            ("image/jpeg".to_owned(), jpeg(&photo(640, 480, 2), 80)),
        )]
        .into_iter()
        .collect(),
        ..FakeCompanion::new()
    };
    let mut p = p.with_companion(c);
    for x in &mut p.packages {
        if x.name == buddy_companion::setup::PACKAGE {
            x.version_name = buddy_companion::setup::NEEDED_RELEASE.into();
            x.version_code = 300;
            x.runtime = [
                ("READ_SMS", true),
                ("SEND_SMS", true),
                ("RECEIVE_SMS", true),
                ("READ_CONTACTS", true),
                ("READ_PHONE_STATE", false),
                ("POST_NOTIFICATIONS", true),
            ]
            .iter()
            .map(|(n, g)| (format!("android.permission.{n}"), *g))
            .collect();
        }
    }
    let pkg = buddy_companion::setup::PACKAGE;
    p.dumpsys.insert(
        "accessibility".into(),
        format!("User state[\n    Enabled services:{{{{{pkg}/{pkg}.ControlService}}}}\n]\n"),
    );
    p.secure_settings.insert(
        "enabled_notification_listeners".into(),
        format!("{pkg}/{pkg}.NoteListener"),
    );
    p.secure_settings.insert(
        "sms_default_application".into(),
        "org.nimbus.messaging".into(),
    );
    p.dumpsys.insert(
        "deviceidle whitelist".into(),
        format!("system,com.android.shell,2000\nuser,{pkg},10200\n"),
    );
    p
}

/// A second device in the list: a tablet, no companion.
fn tablet() -> Phone {
    let mut p = Phone::new("Orbit_Tab_11");
    p.props
        .insert("ro.product.model".into(), "Orbit Tab 11".into());
    p.props
        .insert("ro.product.manufacturer".into(), "Orbit".into());
    p.props
        .insert("ro.serialno".into(), "ORB11T0718DEMO".into());
    p
}

fn mtime(day: u32, hour: u32, min: u32) -> u32 {
    // (days into November 2026, UTC)
    1_793_491_200 + (day - 1) * 86_400 + hour * 3600 + min * 60
}

fn sdcard(p: &mut Phone) {
    let dir = |m: u32| Node::Dir {
        mode: 0o771,
        mtime: m,
    };
    let file = |data: Vec<u8>, m: u32| Node::File {
        data,
        mode: 0o660,
        mtime: m,
    };
    for d in [
        "/sdcard",
        "/sdcard/Alarms",
        "/sdcard/Android",
        "/sdcard/Audiobooks",
        "/sdcard/DCIM",
        "/sdcard/DCIM/Camera",
        "/sdcard/Documents",
        "/sdcard/Download",
        "/sdcard/Movies",
        "/sdcard/Music",
        "/sdcard/Music/Morning Run Mix",
        "/sdcard/Notifications",
        "/sdcard/Pictures",
        "/sdcard/Pictures/Screenshots",
        "/sdcard/Podcasts",
        "/sdcard/Recordings",
        "/sdcard/Ringtones",
    ] {
        p.files
            .insert(d.as_bytes().to_vec(), dir(mtime(20, 8, d.len() as u32)));
    }
    let camera = [
        ("IMG_20261102_071405.jpg", 2, 7, 14),
        ("IMG_20261108_123020.jpg", 8, 12, 30),
        ("IMG_20261108_123157.jpg", 8, 12, 31),
        ("IMG_20261115_180244.jpg", 15, 18, 2),
        ("IMG_20261121_093811.jpg", 21, 9, 38),
        ("IMG_20261124_190533.jpg", 24, 19, 5),
        ("IMG_20261129_163512.jpg", 29, 16, 35),
        ("IMG_20261130_101947.jpg", 30, 10, 19),
        ("PXL_20261130_102210.mp4", 30, 10, 22),
    ];
    for (i, (name, d, hh, mm)) in camera.iter().enumerate() {
        let data = if name.ends_with(".mp4") {
            vec![0u8; 3_481_600]
        } else {
            padded(
                jpeg(&photo(800, 600, i as u32 + 2), 82),
                2_900_000 + 211_000 * i,
            )
        };
        p.files.insert(
            format!("/sdcard/DCIM/Camera/{name}").into_bytes(),
            file(data, mtime(*d, *hh, *mm)),
        );
    }
    for (path, size, d) in [
        ("/sdcard/Download/concert-tickets.pdf", 184_320usize, 27),
        ("/sdcard/Download/lemon-cake-recipe.pdf", 96_256, 19),
        ("/sdcard/Download/bike-light-manual.pdf", 1_310_720, 4),
        ("/sdcard/Documents/packing-list.txt", 812, 25),
        ("/sdcard/Documents/book-club-2027.odt", 24_576, 28),
        (
            "/sdcard/Music/Morning Run Mix/01 Sunrise Tempo.mp3",
            7_340_032,
            3,
        ),
        (
            "/sdcard/Music/Morning Run Mix/02 Harbour Lights.mp3",
            6_291_456,
            3,
        ),
        (
            "/sdcard/Pictures/Screenshots/Screenshot_20261126-084512.png",
            412_000,
            26,
        ),
        ("/sdcard/Recordings/Voice 014.m4a", 1_048_576, 22),
    ] {
        p.files.insert(
            path.as_bytes().to_vec(),
            file(vec![0u8; size], mtime(d, 11, 0)),
        );
    }
}

fn pkg(
    name: &str,
    version: &str,
    code: u64,
    uid: u32,
    system: bool,
    runtime: &[(&str, bool)],
) -> FakePackage {
    FakePackage {
        name: name.into(),
        path: if system {
            format!("/system/app/{name}/{name}.apk")
        } else {
            format!("/data/app/~~Q2xvdWQ=/{name}-b3JiaXQ=/base.apk")
        },
        version_code: code,
        uid,
        system,
        disabled: false,
        version_name: version.into(),
        runtime: runtime
            .iter()
            .map(|(n, g)| (format!("android.permission.{n}"), *g))
            .collect(),
    }
}

fn apps() -> Vec<FakePackage> {
    vec![
        pkg(
            "com.fernweh.trails",
            "4.2.1",
            40201,
            10231,
            false,
            &[
                ("ACCESS_FINE_LOCATION", true),
                ("ACCESS_BACKGROUND_LOCATION", false),
                ("ACTIVITY_RECOGNITION", true),
                ("CAMERA", true),
                ("POST_NOTIFICATIONS", true),
                ("READ_MEDIA_IMAGES", false),
            ],
        ),
        pkg(
            "app.breadbox.recipes",
            "2.9.0",
            290,
            10232,
            false,
            &[("CAMERA", false)],
        ),
        pkg(
            "io.cloudlark.weather",
            "7.1.3",
            7013,
            10233,
            false,
            &[("ACCESS_COARSE_LOCATION", true)],
        ),
        pkg("org.pinecone.notes", "1.14.2", 11402, 10234, false, &[]),
        pkg(
            "com.metrolink.tickets",
            "3.0.7",
            30007,
            10235,
            false,
            &[("ACCESS_FINE_LOCATION", true)],
        ),
        pkg(
            "net.lumacam.editor",
            "5.6.0",
            560,
            10236,
            false,
            &[("READ_MEDIA_IMAGES", true), ("CAMERA", true)],
        ),
        pkg("app.stillwater.meditate", "2.2.4", 224, 10237, false, &[]),
        pkg(
            "io.orbitcast.podcasts",
            "6.0.1",
            60001,
            10238,
            false,
            &[("POST_NOTIFICATIONS", true)],
        ),
        pkg("com.ledgerly.budget", "1.9.8", 198, 10239, false, &[]),
        pkg(
            "org.atlasfield.maps",
            "12.3.0",
            123000,
            10240,
            false,
            &[("ACCESS_FINE_LOCATION", true)],
        ),
        pkg(
            "com.parcelpal.tracking",
            "2.1.0",
            210,
            10241,
            false,
            &[("POST_NOTIFICATIONS", false)],
        ),
        pkg(
            "org.thoughtcrime.securesms",
            "7.24.2",
            1475,
            10242,
            false,
            &[("READ_CONTACTS", true), ("RECORD_AUDIO", true)],
        ),
        pkg(
            "org.telegram.messenger",
            "11.5.3",
            54321,
            10243,
            false,
            &[("READ_CONTACTS", false)],
        ),
        pkg("com.android.launcher3", "15", 35, 10100, true, &[]),
        pkg("com.android.systemui", "15", 35, 10101, true, &[]),
        pkg("com.android.messaging", "15", 35, 10102, true, &[]),
        pkg(
            "com.android.chrome",
            "131.0.6778.81",
            677808133,
            10103,
            true,
            &[],
        ),
    ]
}

fn log() -> Vec<FakeLog> {
    [
        (
            4,
            "ActivityManager",
            "Start proc 4182:com.fernweh.trails/u0a231 for top-activity",
            1201,
        ),
        (
            4,
            "WifiService",
            "Connected to \"Lakeside Guest\" (5 GHz, -54 dBm)",
            1201,
        ),
        (
            3,
            "TrailsLocation",
            "fix: accuracy 4.2 m, 12 satellites",
            4182,
        ),
        (4, "TrailsSync", "synced 3 recorded tracks", 4182),
        (
            5,
            "BatteryStats",
            "wakelock held 41 s by io.orbitcast.podcasts",
            1201,
        ),
        (4, "PodcastPlayer", "episode 112 downloaded (48.2 MB)", 4377),
        (3, "WeatherWidget", "updated: 14 °C, light wind", 4410),
        (
            6,
            "BudgetDb",
            "export failed: the folder is read-only",
            4521,
        ),
        (
            4,
            "ActivityManager",
            "Displayed com.ledgerly.budget/.MainActivity: +312ms",
            1201,
        ),
        (
            4,
            "axross.companion",
            "screen stream started (540x1200, 5 fps)",
            5012,
        ),
    ]
    .into_iter()
    .map(|(prio, tag, msg, pid)| FakeLog {
        prio,
        tag: tag.into(),
        msg: msg.into(),
        pid,
    })
    .collect()
}

// ------------------------------------------------------- messages, contacts

const PEOPLE: &[(&str, &str, bool)] = &[
    ("Lena Fischer", "+15555550142", true),
    ("Tom Becker", "+15555550178", false),
    ("Priya Raman", "+15555550123", true),
    ("Jonas Weber", "+15555550165", false),
    ("Maya Lindqvist", "+15555550191", false),
    ("Sam Okafor", "+15555550107", false),
    ("Climbing gym", "+15555550150", false),
    ("Noah Brandt", "+15555550133", false),
    ("Elif Demir", "+15555550186", true),
    ("Grandpa Karl", "+15555550119", true),
];

fn shown_number(n: &str) -> String {
    // +15555550142 -> +1 555-555-0142
    format!("+1 {}-{}-{}", &n[2..5], &n[5..8], &n[8..])
}

fn contacts() -> Vec<Value> {
    PEOPLE
        .iter()
        .enumerate()
        .map(|(i, (name, number, starred))| {
            json!({"id": 100 + i, "lookup_key": format!("k{}", 100 + i), "name": name,
                "starred": starred, "has_photo": false,
                "numbers": [{"number": shown_number(number), "normalized": number,
                    "type": "mobile", "label": null}]})
        })
        .collect()
}

/// (thread id, person, minutes before now of the last message, unread,
/// the messages: (mine, text, minutes before now)).
#[allow(clippy::type_complexity)]
fn conversations() -> Vec<(u64, usize, u32, Vec<(bool, &'static str, u64)>)> {
    vec![
        (
            11,
            0,
            1,
            vec![
                (
                    false,
                    "Morning! Are we still on for the lake trail on Saturday?",
                    95,
                ),
                (true, "Yes! Meet at the bakery at 8?", 90),
                (false, "Perfect. I'll bring the thermos and the map", 88),
                (
                    true,
                    "Great, I've got the snacks. Weather says 14 degrees and sunny",
                    60,
                ),
                (false, "Can you send me the photos from last time?", 4),
                (true, "Sure, sending the best ones from the laptop now", 2),
                (false, "Thanks! The one with the heron is my favourite", 1),
            ],
        ),
        (
            12,
            2,
            42,
            vec![
                (false, "The book club moved to Thursday, 7 pm", 50),
                (true, "Works for me. Whose turn is it to pick?", 45),
                (false, "Yours! No 900-page novels this time please", 42),
            ],
        ),
        (
            13,
            6,
            180,
            vec![(
                false,
                "Your 10-visit card has 2 visits left. See you on the wall!",
                180,
            )],
        ),
        (
            14,
            1,
            300,
            vec![
                (true, "Did you get home OK?", 320),
                (false, "Yes, the last bus was right on time", 300),
            ],
        ),
        (
            15,
            9,
            1440,
            vec![
                (
                    false,
                    "The tomatoes are finally ripe. Come and pick some",
                    1450,
                ),
                (true, "Tomorrow after lunch!", 1440),
            ],
        ),
        (
            16,
            3,
            2880,
            vec![(false, "Board game night at mine? I made a new map", 2880)],
        ),
        (
            17,
            8,
            4320,
            vec![(true, "Happy birthday Elif! Cake is on me next week", 4320)],
        ),
        (
            18,
            4,
            8640,
            vec![(
                false,
                "Here's the playlist for the run: Morning Run Mix",
                8640,
            )],
        ),
    ]
}

/// messages.stats for the demo: every conversation and message readable,
/// nothing hidden (the shape the companion answers).
fn demo_stats(threads: &[Value], messages: &std::collections::BTreeMap<u64, Vec<Value>>) -> Value {
    let all: Vec<&Value> = messages.values().flatten().collect();
    let kind = |k: &str| all.iter().filter(|m| m["kind"] == k).count();
    let (sms, mms) = (kind("sms"), kind("mms"));
    json!({
        "android": {"sdk_int": 35, "release": "15"},
        "default_sms_app": false,
        "default_sms_package": "com.google.android.apps.messaging",
        "restricted": true,
        "sub_filter": true,
        "profile": {"managed": false, "profiles": 1},
        "read_sms_op": "allow",
        "threads": {"total": threads.len(), "message_count_sum": all.len(),
                    "count_zero": 0, "empty": 0, "none_readable": 0,
                    "partly_readable": 0, "archived": 0, "no_recipients": 0},
        "sms": {"total": sms, "by_type": {}, "sub_ids": {}, "date_zero": 0, "no_thread": 0},
        "mms": {"total": mms, "listed": mms, "by_box": {}, "by_type": {}, "sub_ids": {},
                "date_zero": 0, "no_thread": 0},
        "orphans": {"threads": 0, "messages": 0},
        "hidden": 0,
        "vendor": {"deleted": null, "hidden": null},
        "canonical_addresses": threads.len(),
        "chat_copy": {"on": false, "kept": 0, "listening": true}
    })
}

fn threads() -> Vec<Value> {
    conversations()
        .into_iter()
        .map(|(id, who, ago, msgs)| {
            let (name, number, _) = PEOPLE[who];
            let unread = msgs.iter().rev().take_while(|m| !m.0).count();
            let last = msgs.last().unwrap();
            json!({"id": id, "date": NOW_MS - u64::from(ago) * 60_000,
                "message_count": msgs.len(), "unread_count": if id == 11 { 0 } else { unread.min(1) },
                "snippet": last.1, "read": unread == 0 || id == 11, "has_attachment": false,
                "error": false, "archived": false,
                "recipients": [{"address": number, "contact_id": 100 + who, "name": name}]})
        })
        .collect()
}

fn messages() -> std::collections::BTreeMap<u64, Vec<Value>> {
    let mut n = 500u64;
    conversations()
        .into_iter()
        .map(|(id, who, _, msgs)| {
            let number = PEOPLE[who].1;
            let mut list: Vec<Value> = msgs
                .iter()
                .rev()
                .map(|(mine, body, ago)| {
                    n += 1;
                    let date = NOW_MS - ago * 60_000;
                    json!({"kind": "sms", "id": n, "thread_id": id, "address": number,
                        "date": date, "date_sent": 0,
                        "box": if *mine { "sent" } else { "inbox" }, "read": true, "seen": true,
                        "status": if *mine { "complete" } else { "none" }, "body": body,
                        "sub_id": 1, "locked": false, "error_code": 0})
                })
                .collect();
            // (0.2.0: the first conversation's newest message is a picture -
            // its thumbnail made by the companion 0.3.1)
            if n <= 500 + msgs.len() as u64 {
                list.insert(
                    0,
                    json!({"kind": "mms", "id": 900, "thread_id": id, "date": NOW_MS - 60_000,
                        "date_sent": 0, "box": "inbox", "read": true, "seen": true,
                        "subject": null, "addresses": [{"address": number, "role": "from"}],
                        "text": "The heron one, from the lake",
                        "attachments": [{"part_id": 901, "mime": "image/jpeg", "name": "IMG_2041.jpg"}],
                        "sub_id": 1, "locked": false}),
                );
            }
            (id, list)
        })
        .collect()
}

// --------------------------------------------------------------- network

/// The radio the Modem tab reads without root: an invented operator on
/// the test network (MCC 001, MNC 01), LTE (tests/modem_gui.rs's dumpsys).
fn radio(p: &mut Phone) {
    p.dumpsys
        .insert("telephony.registry".into(), RADIO_REGISTRY.into());
    for (k, v) in [
        ("gsm.operator.alpha", "Demo Mobile"),
        ("gsm.operator.numeric", "00101"),
        ("gsm.network.type", "LTE"),
        ("gsm.sim.state", "READY"),
    ] {
        p.props.insert(k.into(), v.into());
    }
}

const RADIO_REGISTRY: &str = "last known state:
  Phone Id=0
  mServiceState={mVoiceRegState=0(IN_SERVICE), mDataRegState=0(IN_SERVICE), mChannelNumber=1300, mOperatorAlphaLong=Demo Mobile, mOperatorAlphaShort=Demo, getRilVoiceRadioTechnology=14(LTE), getRilDataRadioTechnology=14(LTE), isUsingCarrierAggregation=false, mNetworkRegistrationInfos=[NetworkRegistrationInfo{ domain=PS transportType=WWAN registrationState=HOME roamingType=NOT_ROAMING accessNetworkTechnology=LTE rejectCause=0 emergencyEnabled=false availableServices=[DATA] cellIdentity=CellIdentityLte:{ mCi=*** mPci=*** mTac=*** mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=001 mMnc=01 mAlphaLong=Demo Mobile mAlphaShort=Demo mAdditionalPlmns={} mCsgInfo=null} nrState=NONE rRplmn=00101 isUsingCarrierAggregation=false}], mNrFrequencyRange=0}
  mSignalStrength=SignalStrength:{mCdma=CellSignalStrengthCdma: cdmaDbm=2147483647 cdmaEcio=2147483647 evdoDbm=2147483647 evdoEcio=2147483647 evdoSnr=2147483647 level=0,mGsm=CellSignalStrengthGsm: rssi=2147483647 ber=2147483647 mTa=2147483647 mLevel=0,mWcdma=CellSignalStrengthWcdma: ss=2147483647 ber=2147483647 rscp=2147483647 ecno=2147483647 level=0,mTdscdma=CellSignalStrengthTdscdma: rssi=2147483647 ber=2147483647 rscp=2147483647 level=0,mLte=CellSignalStrengthLte: rssi=-65 rsrp=-96 rsrq=-11 rssnr=14 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0,mNr=CellSignalStrengthNr:{ csiRsrp = 2147483647 csiRsrq = 2147483647 csiCqiTableIndex = 2147483647 csiCqiReport = [] ssRsrp = 2147483647 ssRsrq = 2147483647 ssSinr = 2147483647 level = 0 parametersUseForLevel = 0 timingAdvance = 2147483647 },primary=CellSignalStrengthLte,voice RAT=13,data RAT=13}
  mCellInfo=[CellInfoLte:{mRegistered=YES mTimeStamp=1234567890ns mCellConnectionStatus=1 CellIdentityLte:{ mCi=26893313 mPci=287 mTac=48003 mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=001 mMnc=01 mAlphaLong=Demo Mobile mAlphaShort=Demo mAdditionalPlmns={} mCsgInfo=null} CellSignalStrengthLte: rssi=-65 rsrp=-96 rsrq=-11 rssnr=14 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0}, CellInfoLte:{mRegistered=NO mTimeStamp=1234567890ns mCellConnectionStatus=0 CellIdentityLte:{ mCi=2147483647 mPci=101 mTac=2147483647 mEarfcn=6300 mBands=[] mBandwidth=2147483647 mMcc=null mMnc=null mAlphaLong= mAlphaShort= mAdditionalPlmns={} mCsgInfo=null} CellSignalStrengthLte: rssi=2147483647 rsrp=-110 rsrq=-14 rssnr=2147483647 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=1 parametersUseForLevel=0}]
  mTelephonyDisplayInfo=TelephonyDisplayInfo {network=LTE, overrideNetwork=NONE, isRoaming=false}
";

fn network(p: &mut Phone) {
    // (addresses from the documentation ranges: 192.0.2.0/24,
    // 198.51.100.0/24, 203.0.113.0/24, 2001:db8::/32)
    let v4 = |a: [u8; 4], port: u16| {
        format!(
            "{:08X}:{port:04X}",
            u32::from_le_bytes(a) // (the kernel's order)
        )
    };
    let me = [192, 168, 1, 42];
    let tcp_rows = [
        (v4([127, 0, 0, 1], 5037), v4([0, 0, 0, 0], 0), "0A", 2000),
        (v4(me, 43122), v4([203, 0, 113, 24], 443), "01", 10231),
        (v4(me, 43130), v4([203, 0, 113, 24], 443), "01", 10231),
        (v4(me, 51874), v4([198, 51, 100, 7], 443), "01", 10238),
        (v4(me, 38410), v4([192, 0, 2, 80], 443), "01", 10233),
        (v4(me, 60212), v4([198, 51, 100, 61], 5228), "01", 1000),
        (v4(me, 44716), v4([203, 0, 113, 140], 443), "08", 10241),
        (v4(me, 49002), v4([192, 0, 2, 33], 993), "01", 10234),
    ];
    let mut tcp = String::from(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
    );
    for (i, (l, r, st, uid)) in tcp_rows.iter().enumerate() {
        tcp.push_str(&format!(
            "{i:4}: {l} {r} {st} 00000000:00000000 00:00000000 00000000 {uid:5}        0 {} 1\n",
            9000 + i
        ));
    }
    // 2001:db8::42 -> 2001:db8::1:443 (four little-endian words)
    let v6 = |last: u8, port: u16| {
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&[0x20, 0x01, 0x0d, 0xb8]);
        b[15] = last;
        let words: String = b
            .chunks(4)
            .map(|w| format!("{:08X}", u32::from_le_bytes([w[0], w[1], w[2], w[3]])))
            .collect();
        format!("{words}:{port:04X}")
    };
    let tcp6 = format!(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            0: {} {} 01 00000000:00000000 00:00000000 00000000 10242        0 9100 1\n\
            1: {} {} 01 00000000:00000000 00:00000000 00000000 10240        0 9101 1\n",
        v6(0x42, 40114),
        v6(0x11, 443),
        v6(0x42, 40118),
        v6(0x80, 443),
    );
    let udp = format!(
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops\n\
            0: {} {} 07 00000000:00000000 00:00000000 00000000  1051        0 9200 2\n\
            1: {} {} 01 00000000:00000000 00:00000000 00000000 10238        0 9201 2\n",
        v4([0, 0, 0, 0], 5353),
        v4([0, 0, 0, 0], 0),
        v4(me, 50112),
        v4([198, 51, 100, 7], 443),
    );
    for (f, t) in [
        ("tcp", tcp),
        ("tcp6", tcp6),
        ("udp", udp),
        ("udp6", "  sl  local_address rem_address   st\n".to_owned()),
    ] {
        p.files.insert(
            format!("/proc/net/{f}").into_bytes(),
            Node::file(t.as_bytes()),
        );
    }
    p.dumpsys.insert(
        "connectivity".into(),
        "NetworkProvider{...}\nActive default network: 112\nCurrent Networks:\n  \
         NetworkAgentInfo{network{112}  handle{...}  ni{WIFI CONNECTED}  Score(...)  Transports: WIFI Capabilities: INTERNET&NOT_METERED&VALIDATED\n  \
         NetworkAgentInfo{network{109}  handle{...}  ni{MOBILE CONNECTED}  Score(...)  Transports: CELLULAR Capabilities: INTERNET&NOT_ROAMING\n"
            .into(),
    );
}

// ---------------------------------------------------------- certificates

fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    let n = body.len();
    if n < 0x80 {
        v.push(n as u8);
    } else if n < 0x100 {
        v.extend([0x81, n as u8]);
    } else {
        v.extend([0x82, (n >> 8) as u8, n as u8]);
    }
    v.extend_from_slice(body);
    v
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

fn oid(dotted: &str) -> Vec<u8> {
    let n: Vec<u64> = dotted.split('.').map(|x| x.parse().unwrap()).collect();
    let mut body = vec![(n[0] * 40 + n[1]) as u8];
    for &x in &n[2..] {
        let mut stack = vec![(x & 0x7f) as u8];
        let mut y = x >> 7;
        while y > 0 {
            stack.push((y & 0x7f) as u8 | 0x80);
            y >>= 7;
        }
        body.extend(stack.iter().rev());
    }
    tlv(0x06, &body)
}

fn name(c: &str, o: &str, cn: &str) -> Vec<u8> {
    let rdn = |o_id: &str, tag: u8, v: &str| tlv(0x31, &seq(&[oid(o_id), tlv(tag, v.as_bytes())]));
    seq(&[
        rdn("2.5.4.6", 0x13, c),
        rdn("2.5.4.10", 0x0c, o),
        rdn("2.5.4.3", 0x0c, cn),
    ])
}

/// Deterministic bytes that look like key material.
fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

/// A self-signed CA, invented: the parser reads it like any other (its
/// signature is noise - nothing here checks one).
fn ca(i: u64, c: &str, o: &str, cn: &str, from: &str, to: &str, ec: bool) -> Vec<u8> {
    let (alg, spki) = if ec {
        let mut point = vec![0x04];
        point.extend(noise(i * 7 + 1, 96));
        (
            seq(&[oid("1.2.840.10045.4.3.3")]),
            seq(&[
                seq(&[oid("1.2.840.10045.2.1"), oid("1.3.132.0.34")]),
                tlv(0x03, &[&[0u8][..], &point].concat()),
            ]),
        )
    } else {
        let mut modulus = vec![0x00, 0xc3];
        modulus.extend(noise(i * 7 + 2, 511));
        let rsa = seq(&[tlv(0x02, &modulus), tlv(0x02, &[0x01, 0x00, 0x01])]);
        (
            seq(&[oid("1.2.840.113549.1.1.12"), vec![0x05, 0x00]]),
            seq(&[
                seq(&[oid("1.2.840.113549.1.1.1"), vec![0x05, 0x00]]),
                tlv(0x03, &[&[0u8][..], &rsa].concat()),
            ]),
        )
    };
    let n = name(c, o, cn);
    let mut serial = noise(i * 7 + 3, 16);
    serial[0] &= 0x7f;
    let tbs = seq(&[
        tlv(0xa0, &tlv(0x02, &[2])),
        tlv(0x02, &serial),
        alg.clone(),
        n.clone(),
        seq(&[tlv(0x17, from.as_bytes()), tlv(0x17, to.as_bytes())]),
        n,
        spki,
    ]);
    let sig = tlv(0x03, &[&[0u8][..], &noise(i * 7 + 4, 102)].concat());
    seq(&[tbs, alg, sig])
}

fn cacerts(p: &mut Phone) {
    let store = b"/system/etc/security/cacerts";
    p.files.insert(store.to_vec(), Node::dir());
    let cas = [
        (
            "US",
            "Meridian Trust Services",
            "Meridian Global Root R3",
            "180612000000Z",
            "430612000000Z",
            true,
        ),
        (
            "DE",
            "Harbor Trust GmbH",
            "Harbor Trust Root CA 2024",
            "240115000000Z",
            "490115000000Z",
            false,
        ),
        (
            "NL",
            "Polaris Secure B.V.",
            "Polaris Secure Root G2",
            "160301000000Z",
            "410301000000Z",
            false,
        ),
        (
            "GB",
            "Kestrel Certification Ltd",
            "Kestrel Root Certification Authority",
            "150920000000Z",
            "350920000000Z",
            false,
        ),
        (
            "CH",
            "Lumen Public Trust AG",
            "Lumen Root CA X2",
            "200904000000Z",
            "450904000000Z",
            true,
        ),
        (
            "JP",
            "Atlas Digital Trust",
            "Atlas Public Trust ECC Root",
            "191107000000Z",
            "441107000000Z",
            true,
        ),
        (
            "CA",
            "Northpine Certificates Inc.",
            "Northpine Root CA 1",
            "130521000000Z",
            "330521000000Z",
            false,
        ),
        (
            "FR",
            "Azur Confiance SAS",
            "Azur Confiance Racine 2021",
            "210630000000Z",
            "460630000000Z",
            false,
        ),
        (
            "SE",
            "Fjord Trust AB",
            "Fjord Trust Root R1",
            "170213000000Z",
            "420213000000Z",
            false,
        ),
        (
            "AU",
            "Southern Cross Security Pty",
            "Southern Cross Root CA G3",
            "190228000000Z",
            "440228000000Z",
            true,
        ),
        (
            "ES",
            "Sierra Certificados S.L.",
            "Sierra Raiz Global",
            "121010000000Z",
            "371010000000Z",
            false,
        ),
        (
            "US",
            "Bluefin Network Trust",
            "Bluefin TLS Root 2022",
            "220801000000Z",
            "470801000000Z",
            true,
        ),
    ];
    for (i, (c, o, cn, from, to, ec)) in cas.iter().enumerate() {
        let der = ca(i as u64 + 1, c, o, cn, from, to, *ec);
        let cert = buddy_cert::parse(&der).expect("an invented CA parses");
        let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
        let b64 = base64(&der);
        for line in b64.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(line).unwrap());
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
        let mut path = store.to_vec();
        path.extend(format!("/{}", cert.android_name()).as_bytes());
        p.files.insert(path, Node::file(pem.as_bytes()));
    }
}

fn base64(b: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            if k <= c.len() {
                s.push(A[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

// ------------------------------------------------------------- pictures

fn jpeg(img: &image::RgbaImage, q: u8) -> Vec<u8> {
    buddy_media::encode_jpeg(
        &buddy_media::Rgba {
            width: img.width(),
            height: img.height(),
            pixels: img.as_raw().clone(),
        },
        q,
    )
    .unwrap()
}

/// A photo the size a phone's camera writes (the bytes after its end are
/// never read by a decoder).
fn padded(mut jpeg: Vec<u8>, size: usize) -> Vec<u8> {
    jpeg.resize(size.max(jpeg.len()), 0);
    jpeg
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// An invented landscape: a sky, a sun, three ridges, a lake. `look`
/// picks the light (dusk, morning, noon, …).
fn photo(w: u32, h: u32, look: u32) -> image::RgbaImage {
    type Rgb = [f32; 3];
    let looks: [(Rgb, Rgb, Rgb, Rgb); 6] = [
        // sky top, horizon, near ridge, water
        (
            [38., 30., 92.],
            [246., 140., 92.],
            [40., 28., 62.],
            [72., 52., 110.],
        ),
        (
            [96., 160., 222.],
            [214., 232., 246.],
            [46., 84., 66.],
            [70., 128., 168.],
        ),
        (
            [24., 48., 96.],
            [238., 176., 120.],
            [34., 40., 58.],
            [60., 76., 112.],
        ),
        (
            [120., 186., 236.],
            [236., 242., 248.],
            [70., 102., 60.],
            [88., 150., 186.],
        ),
        (
            [60., 44., 110.],
            [250., 186., 120.],
            [52., 36., 70.],
            [96., 70., 120.],
        ),
        (
            [150., 196., 230.],
            [250., 236., 214.],
            [96., 120., 82.],
            [110., 170., 200.],
        ),
    ];
    let (top, horizon, ridge, water) = looks[look as usize % looks.len()];
    let sun = (0.30 + 0.07 * (look % 5) as f32, 0.38);
    let mut img = image::RgbaImage::new(w, h);
    let (wf, hf) = (w as f32, h as f32);
    let ridge_y = |x: f32, k: f32| {
        0.56 - 0.07 * k
            + 0.05 * (x * (5.0 + k) + look as f32 + k).sin()
            + 0.025 * (x * (13.0 + 2.0 * k) + 1.7 * k).sin()
    };
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / wf, y as f32 / hf);
            let lake = 0.64;
            let mut c = if v < lake {
                mix(top, horizon, (v / lake).powf(1.6))
            } else {
                // the lake: the sky mirrored and darker
                let m = mix(top, horizon, ((2.0 * lake - v) / lake).clamp(0.0, 1.0));
                let ripple = 0.04 * ((v * 220.0).sin() * (u * 9.0).cos());
                mix(mix(m, water, 0.55), [0.0, 0.0, 0.0], 0.15 + ripple)
            };
            // the sun and its glow (also in the water)
            let sv = if v < lake { v } else { 2.0 * lake - v };
            let d = ((u - sun.0) * wf / hf).hypot(sv - sun.1);
            if d < 0.05 {
                c = mix(c, [255., 236., 200.], if v < lake { 1.0 } else { 0.22 });
            } else {
                c = mix(c, [255., 210., 160.], 0.35 * (-(d - 0.05) * 9.0).exp());
            }
            if v < lake {
                for k in 0..3 {
                    let kf = k as f32;
                    if v > ridge_y(u, 2.0 - kf) && v < lake {
                        let haze = mix(ridge, horizon, 0.55 - 0.25 * kf);
                        c = mix(haze, ridge, 0.15 * kf + (v - 0.4) * 0.6);
                    }
                }
            }
            let px = [c[0] as u8, c[1] as u8, c[2] as u8, 255];
            img.put_pixel(x, y, image::Rgba(px));
        }
    }
    img
}

/// The demo phone's home screen: drawn with egui, rendered, a JPEG.
fn render_home_screen(wallpaper: &image::RgbaImage) -> Vec<u8> {
    let wall = egui::ColorImage::from_rgba_unmultiplied(
        [wallpaper.width() as usize, wallpaper.height() as usize],
        wallpaper.as_raw(),
    );
    let mut tex: Option<egui::TextureHandle> = None;
    let mut h = Harness::builder()
        .with_size([PHONE.0 as f32 / 1.5, PHONE.1 as f32 / 1.5])
        .with_pixels_per_point(1.5)
        .with_render_cursor(false)
        .with_context_setup(system_fonts)
        .wgpu()
        .build_ui(move |ui| {
            let t = tex.get_or_insert_with(|| {
                ui.ctx()
                    .load_texture("wallpaper", wall.clone(), egui::TextureOptions::LINEAR)
            });
            home_screen(ui, t.id());
        });
    for _ in 0..4 {
        h.step();
    }
    let img = h.render().expect("the home screen rendered");
    jpeg(&img, 86)
}

fn home_screen(ui: &mut egui::Ui, wall: egui::TextureId) {
    let r = ui.ctx().content_rect();
    let p = ui.painter();
    let white = Color32::WHITE;
    let soft = Color32::from_white_alpha(200);
    p.image(
        wall,
        r,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    // a shade behind the status bar and the dock
    p.rect_filled(
        Rect::from_min_size(r.min, vec2(r.width(), 28.0)),
        0.0,
        Color32::from_black_alpha(40),
    );
    let font = |s: f32| egui::FontId::proportional(s);
    // the status bar
    p.text(
        pos2(18.0, 14.0),
        egui::Align2::LEFT_CENTER,
        "9:41",
        font(13.0),
        white,
    );
    let right = r.right() - 16.0;
    // battery
    let b = Rect::from_min_size(pos2(right - 22.0, 8.0), vec2(20.0, 11.0));
    p.rect_stroke(
        b,
        2.5,
        egui::Stroke::new(1.2, white),
        egui::StrokeKind::Inside,
    );
    p.rect_filled(
        Rect::from_min_size(b.min + vec2(2.0, 2.0), vec2(14.0, 7.0)),
        1.0,
        white,
    );
    p.text(
        pos2(right - 27.0, 14.0),
        egui::Align2::RIGHT_CENTER,
        "87%",
        font(11.0),
        white,
    );
    // signal bars
    for i in 0..4 {
        let x = right - 68.0 + i as f32 * 4.5;
        let hgt = 3.0 + i as f32 * 2.5;
        p.rect_filled(
            Rect::from_min_max(pos2(x, 19.0 - hgt), pos2(x + 3.0, 19.0)),
            0.5,
            white,
        );
    }
    // wi-fi: three arcs as a fan
    let c = pos2(right - 80.0, 19.0);
    for (i, rad) in [3.0f32, 6.5, 10.0].iter().enumerate() {
        let pts: Vec<Pos2> = (0..=12)
            .map(|k| {
                let a = std::f32::consts::PI * (1.25 + 0.5 * k as f32 / 12.0);
                c + vec2(a.cos(), a.sin()) * *rad
            })
            .collect();
        if i == 0 {
            p.circle_filled(c + vec2(0.0, -1.5), 1.6, white);
        } else {
            p.add(egui::Shape::line(pts, egui::Stroke::new(1.6, white)));
        }
    }
    // the clock and the day
    let mid = r.center().x;
    p.text(
        pos2(mid, 120.0),
        egui::Align2::CENTER_CENTER,
        "9:41",
        font(76.0),
        white,
    );
    p.text(
        pos2(mid, 178.0),
        egui::Align2::CENTER_CENTER,
        "Wednesday, 2 December",
        font(17.0),
        white,
    );
    p.text(
        pos2(mid, 204.0),
        egui::Align2::CENTER_CENTER,
        "14° · light wind · Lakeside",
        font(14.0),
        soft,
    );
    // the apps
    let apps: [(&str, [u8; 3], Glyph); 12] = [
        ("Trails", [58, 160, 108], Glyph::Peak),
        ("Recipes", [236, 128, 64], Glyph::Bowl),
        ("Weather", [70, 150, 230], Glyph::Sun),
        ("Notes", [240, 196, 64], Glyph::Lines),
        ("Tickets", [214, 74, 96], Glyph::Ticket),
        ("Editor", [150, 92, 220], Glyph::Frame),
        ("Meditate", [64, 180, 190], Glyph::Ring),
        ("Podcasts", [190, 70, 170], Glyph::Wave),
        ("Budget", [56, 120, 90], Glyph::Bars),
        ("Maps", [60, 120, 200], Glyph::Pin),
        ("Parcels", [176, 120, 72], Glyph::Box),
        ("Companion", [40, 44, 60], Glyph::Link),
    ];
    let cols = 4;
    let cell = (r.width() - 32.0) / cols as f32;
    let icon = 50.0;
    for (i, (label, rgb, g)) in apps.iter().enumerate() {
        let (cx, cy) = (
            16.0 + cell * ((i % cols) as f32 + 0.5),
            370.0 + 92.0 * (i / cols) as f32,
        );
        let ir = Rect::from_center_size(pos2(cx, cy), vec2(icon, icon));
        p.rect_filled(
            ir.translate(vec2(0.0, 2.0)),
            14.0,
            Color32::from_black_alpha(50),
        );
        p.rect_filled(ir, 14.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
        glyph(p, ir, *g);
        p.text(
            pos2(cx, cy + icon / 2.0 + 12.0),
            egui::Align2::CENTER_CENTER,
            *label,
            font(12.5),
            white,
        );
    }
    // the dock and the search bar
    let dock = Rect::from_min_max(
        pos2(r.left() + 14.0, r.bottom() - 150.0),
        pos2(r.right() - 14.0, r.bottom() - 78.0),
    );
    p.rect_filled(dock, 26.0, Color32::from_white_alpha(46));
    let dock_apps: [([u8; 3], Glyph); 4] = [
        ([52, 168, 83], Glyph::Phone),
        ([66, 133, 244], Glyph::Bubble),
        ([245, 124, 0], Glyph::Globe),
        ([90, 90, 100], Glyph::Lens),
    ];
    let dcell = dock.width() / 4.0;
    for (i, (rgb, g)) in dock_apps.iter().enumerate() {
        let ir = Rect::from_center_size(
            pos2(dock.left() + dcell * (i as f32 + 0.5), dock.center().y),
            vec2(icon, icon),
        );
        p.rect_filled(ir, 25.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
        glyph(p, ir, *g);
    }
    let search = Rect::from_min_max(
        pos2(r.left() + 22.0, r.bottom() - 66.0),
        pos2(r.right() - 22.0, r.bottom() - 26.0),
    );
    p.rect_filled(search, 20.0, Color32::from_white_alpha(225));
    p.circle_stroke(
        search.left_center() + vec2(24.0, -1.0),
        6.5,
        egui::Stroke::new(2.0, Color32::from_gray(90)),
    );
    p.line_segment(
        [
            search.left_center() + vec2(29.0, 4.0),
            search.left_center() + vec2(33.0, 8.0),
        ],
        egui::Stroke::new(2.0, Color32::from_gray(90)),
    );
    p.text(
        search.left_center() + vec2(44.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "Search apps and the web",
        font(14.0),
        Color32::from_gray(90),
    );
    // the gesture bar
    p.rect_filled(
        Rect::from_center_size(pos2(mid, r.bottom() - 10.0), vec2(110.0, 4.0)),
        2.0,
        Color32::from_white_alpha(210),
    );
}

#[derive(Clone, Copy)]
enum Glyph {
    Peak,
    Bowl,
    Sun,
    Lines,
    Ticket,
    Frame,
    Ring,
    Wave,
    Bars,
    Pin,
    Box,
    Link,
    Phone,
    Bubble,
    Globe,
    Lens,
}

/// A simple white pictogram in an app icon.
fn glyph(p: &egui::Painter, r: Rect, g: Glyph) {
    let w = Color32::WHITE;
    let s = egui::Stroke::new(3.0, w);
    let c = r.center();
    let u = r.width() / 50.0;
    let at = |x: f32, y: f32| c + vec2(x * u, y * u);
    match g {
        Glyph::Peak => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    at(-15.0, 10.0),
                    at(-3.0, -10.0),
                    at(3.0, 0.0),
                    at(7.0, -5.0),
                    at(16.0, 10.0),
                ],
                w,
                egui::Stroke::NONE,
            ));
        }
        Glyph::Bowl => {
            p.add(egui::Shape::convex_polygon(
                vec![at(-14.0, -2.0), at(14.0, -2.0), at(9.0, 9.0), at(-9.0, 9.0)],
                w,
                egui::Stroke::NONE,
            ));
            p.line_segment([at(-4.0, -6.0), at(-1.0, -12.0)], s);
            p.line_segment([at(4.0, -6.0), at(7.0, -12.0)], s);
        }
        Glyph::Sun => {
            p.circle_filled(c, 7.0 * u, w);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::FRAC_PI_4;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * 11.0 * u, c + d * 15.0 * u], s);
            }
        }
        Glyph::Lines => {
            for k in 0..4 {
                let y = -9.0 + k as f32 * 6.0;
                p.line_segment([at(-11.0, y), at(if k == 3 { 3.0 } else { 11.0 }, y)], s);
            }
        }
        Glyph::Ticket => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(30.0 * u, 18.0 * u)),
                3.0,
                s,
                egui::StrokeKind::Middle,
            );
            p.line_segment([at(4.0, -9.0), at(4.0, 9.0)], egui::Stroke::new(2.0, w));
        }
        Glyph::Frame => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(26.0 * u, 22.0 * u)),
                3.0,
                s,
                egui::StrokeKind::Middle,
            );
            p.add(egui::Shape::convex_polygon(
                vec![at(-10.0, 8.0), at(-2.0, -2.0), at(4.0, 4.0), at(10.0, 8.0)],
                w,
                egui::Stroke::NONE,
            ));
        }
        Glyph::Ring => {
            p.circle_stroke(c, 11.0 * u, s);
            p.circle_filled(c, 4.0 * u, w);
        }
        Glyph::Wave => {
            for (k, hgt) in [6.0, 12.0, 18.0, 12.0, 6.0].iter().enumerate() {
                let x = -12.0 + k as f32 * 6.0;
                p.line_segment([at(x, -hgt / 2.0), at(x, hgt / 2.0)], s);
            }
        }
        Glyph::Bars => {
            for (k, hgt) in [8.0, 14.0, 20.0].iter().enumerate() {
                let x = -9.0 + k as f32 * 9.0;
                p.rect_filled(
                    Rect::from_min_max(at(x - 3.0, 10.0 - hgt), at(x + 3.0, 10.0)),
                    1.0,
                    w,
                );
            }
        }
        Glyph::Pin => {
            p.circle_filled(at(0.0, -4.0), 9.0 * u, w);
            p.add(egui::Shape::convex_polygon(
                vec![at(-7.0, 1.0), at(7.0, 1.0), at(0.0, 13.0)],
                w,
                egui::Stroke::NONE,
            ));
        }
        Glyph::Box => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(24.0 * u, 22.0 * u)),
                2.0,
                s,
                egui::StrokeKind::Middle,
            );
            p.line_segment([at(-12.0, -3.0), at(12.0, -3.0)], s);
        }
        Glyph::Link => {
            p.circle_stroke(at(-5.0, 0.0), 7.0 * u, s);
            p.circle_stroke(at(5.0, 0.0), 7.0 * u, s);
        }
        Glyph::Phone => {
            p.add(egui::Shape::line(
                vec![
                    at(-9.0, -11.0),
                    at(-4.0, -11.0),
                    at(-2.0, -5.0),
                    at(-5.0, -2.0),
                    at(2.0, 5.0),
                    at(5.0, 2.0),
                    at(11.0, 4.0),
                    at(11.0, 9.0),
                    at(6.0, 11.0),
                    at(-11.0, -6.0),
                    at(-9.0, -11.0),
                ],
                s,
            ));
        }
        Glyph::Bubble => {
            p.rect_filled(
                Rect::from_center_size(at(0.0, -2.0), vec2(26.0 * u, 18.0 * u)),
                8.0,
                w,
            );
            p.add(egui::Shape::convex_polygon(
                vec![at(-8.0, 5.0), at(-2.0, 5.0), at(-10.0, 12.0)],
                w,
                egui::Stroke::NONE,
            ));
        }
        Glyph::Globe => {
            p.circle_stroke(c, 12.0 * u, s);
            p.line_segment([at(-12.0, 0.0), at(12.0, 0.0)], egui::Stroke::new(2.0, w));
            p.add(egui::Shape::ellipse_stroke(
                c,
                vec2(5.0 * u, 12.0 * u),
                egui::Stroke::new(2.0, w),
            ));
        }
        Glyph::Lens => {
            p.circle_stroke(c, 11.0 * u, s);
            p.circle_filled(c, 5.0 * u, w);
            p.circle_filled(at(8.0, -8.0), 1.6 * u, w);
        }
    }
}
