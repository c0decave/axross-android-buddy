//! The main screens rendered in every built-in theme (egui_kittest with
//! wgpu): the phone's Files, Apps, Shell, Logcat, Info and Certificates
//! tabs, and the Settings window with its previews. Each picture is checked
//! (the window's background is the theme's, the picture is not blank) and
//! kept in `<target>/theme-snapshots/<theme>-<screen>.png` (CI keeps
//! them as an artifact to look at).
//!
//! Needs a GPU adapter (CI: Mesa's lavapipe). Without one the test says so
//! and passes, unless BUDDY_REQUIRE_GPU=1 (as in CI).
// (it reads the pictures' pixels as egui colours: no colour is written)
#![allow(clippy::disallowed_types)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::theme;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;

fn gpu() -> bool {
    let ok = std::panic::catch_unwind(egui_kittest::wgpu::WgpuTestRenderer::new).is_ok();
    if !ok {
        assert!(
            std::env::var("BUDDY_REQUIRE_GPU").as_deref() != Ok("1"),
            "no GPU adapter, and BUDDY_REQUIRE_GPU is set"
        );
        eprintln!("theme snapshots: no GPU adapter here - not rendered");
    }
    ok
}

fn out_dir() -> std::path::PathBuf {
    let d = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .unwrap()
        .join("theme-snapshots");
    std::fs::create_dir_all(&d).unwrap();
    d
}

type State = Option<App>;

fn steps_until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    loop {
        h.step();
        if h.state().as_ref().is_some_and(&done) {
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn near(a: [u8; 4], b: egui::Color32) -> bool {
    (a[0] as i32 - b.r() as i32).abs() <= 3
        && (a[1] as i32 - b.g() as i32).abs() <= 3
        && (a[2] as i32 - b.b() as i32).abs() <= 3
}

#[test]
fn the_main_screens_in_every_theme() {
    if !gpu() {
        return;
    }
    let f = FakeServer::start();
    f.add_phone("SNAP1", Phone::new("Pixel_9"));
    let addr = f.addr;
    let mut h = Harness::builder()
        .with_size([1200.0, 780.0])
        // (the program's arrows and icons come from the system's fonts in
        // the real window; the test's are egui's own)
        .allow_missing_glyphs()
        // (kittest's accessibility check is on: every input named - review
        // 3, N3-L7)
        .wgpu()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        std::env::temp_dir(),
                        Default::default(),
                    )
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    steps_until(&mut h, "the phone opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let dir = out_dir();
    let screens = [
        ("files", Some(Tab::Files)),
        ("apps", Some(Tab::Apps)),
        ("shell", Some(Tab::Shell)),
        ("logcat", Some(Tab::Logcat)),
        ("info", Some(Tab::Info)),
        ("certs", Some(Tab::Certs)),
        ("modem", Some(Tab::Modem)),
        ("settings", None),
    ];
    for (id, _) in theme::BUILT_IN.iter().filter(|(id, _)| *id != "system") {
        let p = theme::built_in(id).unwrap();
        for (screen, tab) in screens {
            {
                let app = h.state_mut().as_mut().unwrap();
                app.settings.theme = (*id).into();
                app.appearance.settings_open = tab.is_none();
                let key = app.selected.clone().unwrap();
                if let Some(t) = tab {
                    app.sessions.get_mut(&key).unwrap().tab = t;
                }
            }
            for _ in 0..8 {
                h.step();
                std::thread::sleep(Duration::from_millis(10));
            }
            let img = h.render().expect("rendered");
            let path = dir.join(format!("{id}-{screen}.png"));
            img.save(&path).unwrap();
            // the window's background is the theme's (a corner of the top bar)
            let corner = img.get_pixel(img.width() - 40, 20).0;
            assert!(
                near(corner, p.bg),
                "{id}/{screen}: {corner:?} is not {:?}",
                p.bg
            );
            // and the picture is not one colour
            let first = img.get_pixel(img.width() / 2, img.height() / 2).0;
            assert!(img.pixels().any(|px| px.0 != first), "{id}/{screen}: blank");
        }
    }
    eprintln!("theme snapshots in {}", dir.display());
}
