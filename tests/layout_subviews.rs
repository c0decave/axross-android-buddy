//! Review net-9 R9-9 (a probe made permanent): every sub-view - Settings, All
//! phones, the picker, jobs, the six Connect tabs, the four Modem views - at
//! the least window and at 1.0 / 1.25 / 1.5 has no control right of or left
//! of the screen. Controls only (labels and images that overflow sideways
//! are not seen by it); the three scales differ in text metrics, not in the
//! point size of the screen (egui divides the harness size by the zoom).
#![cfg(unix)]
use axross_android_buddy::App;
use axross_android_buddy::settings::Settings;
use axross_android_buddy::theme::MIN_WINDOW;
use axross_android_buddy::ui::{Tab, modem::View, wifi::WifiTab};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::NodeT;
use std::path::PathBuf;
use std::time::{Duration, Instant};
type State = Option<App>;

fn run(
    scale: f32,
    name: &str,
    setup: &dyn Fn(&mut App, &axross_android_buddy::jobs::DeviceKey),
) -> (String, usize, i32) {
    let f = FakeServer::start();
    f.add_phone("MP9", Phone::new("Pixel_9"));
    let home: PathBuf =
        buddy_fake::scratch::shared(format!("p9l-{name}-{scale}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let (addr, h2) = (f.addr, home.clone());
    let mut h: Harness<'static, State> = Harness::builder()
        .with_size([MIN_WINDOW.x * scale, MIN_WINDOW.y * scale])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        h2.clone(),
                        Settings {
                            ui_scale: scale,
                            ..Default::default()
                        },
                    );
                    a.settings_file = h2.join(".s.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    let t = Instant::now();
    while !h
        .state()
        .as_ref()
        .is_some_and(|a| a.sessions.values().any(|s| s.device.is_some()))
    {
        assert!(t.elapsed() < Duration::from_secs(30));
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..10 {
        h.step();
    }
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    setup(h.state_mut().as_mut().unwrap(), &key);
    for _ in 0..15 {
        h.step();
        std::thread::sleep(Duration::from_millis(8));
    }
    let screen = h.ctx.content_rect();
    let mut out = format!(
        "[{name} @{scale}] screen {:.0}x{:.0} pts;",
        screen.width(),
        screen.height()
    );
    let (mut n, mut right, mut below, mut left) = (0, Vec::new(), Vec::new(), 0);
    for nd in h.root().children_recursive() {
        let role = nd.accesskit_node().role();
        if !matches!(
            role,
            egui::accesskit::Role::Button
                | egui::accesskit::Role::TextInput
                | egui::accesskit::Role::CheckBox
                | egui::accesskit::Role::ComboBox
                | egui::accesskit::Role::RadioButton
                | egui::accesskit::Role::Link
                | egui::accesskit::Role::Tab
        ) {
            continue;
        }
        let r = nd.rect();
        if r.width() <= 1.0 || r.height() <= 1.0 {
            continue;
        }
        n += 1;
        if r.right() > screen.right() + 1.0 {
            right.push(format!(
                "{:?}:{:?}@{:.0}",
                role,
                nd.accesskit_node().label().unwrap_or_default(),
                r.right()
            ));
        }
        if r.left() < -1.0 {
            left += 1;
        }
        if r.bottom() > screen.bottom() + 1.0 {
            below.push(nd.accesskit_node().label().unwrap_or_default());
        }
    }
    out += &format!(
        " controls {n}, right-of-screen {} {:?}, left-of-screen {left}, below-screen {} {:?}",
        right.len(),
        right.iter().take(3).collect::<Vec<_>>(),
        below.len(),
        below.iter().take(3).collect::<Vec<_>>()
    );
    let _ = std::fs::remove_dir_all(&home);
    (out, right.len(), left)
}

#[test]
fn every_subview_fits_the_least_window_at_every_scale() {
    type Setup = Box<dyn Fn(&mut App, &axross_android_buddy::jobs::DeviceKey)>;
    let cases: Vec<(&str, Setup)> = vec![
        (
            "baseline-files",
            Box::new(|a, k| a.sessions.get_mut(k).unwrap().tab = Tab::Files),
        ),
        (
            "settings",
            Box::new(|a, _| a.appearance.settings_open = true),
        ),
        ("all-phones", Box::new(|a, _| a.multi.open = true)),
        ("picker", Box::new(|a, _| a.nav.picker_open = true)),
        ("jobs", Box::new(|a, _| a.nav.jobs_open = true)),
        (
            "connect-qr",
            Box::new(|a, _| {
                a.wifi.open = true;
                a.wifi.tab = WifiTab::Qr;
            }),
        ),
        (
            "connect-code",
            Box::new(|a, _| {
                a.wifi.open = true;
                a.wifi.tab = WifiTab::Code;
            }),
        ),
        (
            "connect-known",
            Box::new(|a, _| {
                a.wifi.open = true;
                a.wifi.tab = WifiTab::Known;
            }),
        ),
        (
            "connect-tcpip",
            Box::new(|a, _| {
                a.wifi.open = true;
                a.wifi.tab = WifiTab::Tcpip;
            }),
        ),
        (
            "connect-doctor",
            Box::new(|a, _| {
                a.wifi.open = true;
                a.wifi.tab = WifiTab::Doctor;
            }),
        ),
        (
            "connect-nowifi",
            Box::new(|a, _| {
                a.wifi.open = true;
                a.wifi.tab = WifiTab::NoWifi;
            }),
        ),
        (
            "modem-radio",
            Box::new(|a, k| {
                let s = a.sessions.get_mut(k).unwrap();
                s.tab = Tab::Modem;
                s.modem.view = View::Radio;
            }),
        ),
        (
            "modem-terminal",
            Box::new(|a, k| {
                let s = a.sessions.get_mut(k).unwrap();
                s.tab = Tab::Modem;
                s.modem.view = View::Terminal;
            }),
        ),
        (
            "modem-catalog",
            Box::new(|a, k| {
                let s = a.sessions.get_mut(k).unwrap();
                s.tab = Tab::Modem;
                s.modem.view = View::Catalog;
            }),
        ),
        (
            "modem-devinfo",
            Box::new(|a, k| {
                let s = a.sessions.get_mut(k).unwrap();
                s.tab = Tab::Modem;
                s.modem.view = View::Devinfo;
            }),
        ),
    ];
    for scale in [1.0f32, 1.25, 1.5] {
        for (n, s) in &cases {
            let (what, right, left) = run(scale, n, &**s);
            assert_eq!(right, 0, "a control right of the screen: {what}");
            assert_eq!(left, 0, "a control left of the screen: {what}");
        }
    }
}
