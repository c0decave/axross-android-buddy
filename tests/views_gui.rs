//! The views' notices and windows through the real widgets (egui_kittest):
//! nothing starts before the notice's button, the notice says shell rights
//! and the camera indicator, the camera's window says the camera is on and
//! the Screen tab too, and its Close ends the helper. Every step of the
//! window under a time budget: the GUI never waits for the phone.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

/// The longest one step of the window may take (wall clock, debug build,
/// a busy machine: the GUI tests' frames are measured in ms).
const STEP: Duration = Duration::from_millis(750);

fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 900.0])
        .allow_missing_glyphs()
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
        )
}

fn step(h: &mut Harness<'_, State>) {
    let t = Instant::now();
    h.step();
    let used = t.elapsed();
    assert!(used < STEP, "a step of the window took {used:?}");
    std::thread::sleep(Duration::from_millis(15));
}

fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App, &Harness<'_, State>) -> bool) {
    let t = Instant::now();
    loop {
        if h.state().as_ref().is_some_and(|a| done(a, h)) {
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        step(h);
    }
}

#[test]
fn the_camera_starts_from_its_notice_says_so_and_ends_with_its_window() {
    axross_android_buddy::openh264_get::set_for_tests(std::sync::Arc::new(|| {
        Ok(Box::new(buddy_fake::h264::TestDecoder::default())
            as Box<dyn buddy_media::FrameDecoder>)
    }));
    let dir = buddy_fake::scratch::shared(format!("buddy-views-gui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("axross-adb-mirror-0.3.1.jar");
    std::fs::write(&jar, buddy_fake::mirror::JAR).unwrap();
    // SAFETY: this test binary's only readers of these are the views' workers, later
    unsafe {
        std::env::set_var("BUDDY_MIRROR_JAR", &jar);
        std::env::set_var(
            "BUDDY_MIRROR_TEST_PIN",
            buddy_fake::companion::sha256_hex(buddy_fake::mirror::JAR),
        );
    }
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    phone.mirror.fps = 15;
    let id = f.add_phone("CAMGUI", phone);
    let mut h = harness(f.addr);
    until(&mut h, "opened", |a, _| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    h.state_mut()
        .as_mut()
        .unwrap()
        .sessions
        .get_mut(&key)
        .unwrap()
        .tab = Tab::Screen;
    step(&mut h);

    // the notice: what it means, before anything runs
    h.get_by_label("📷 Camera…").click();
    step(&mut h);
    step(&mut h);
    assert!(h.query_by_label_contains("ADB's shell rights").is_some());
    assert!(h.query_by_label_contains("camera indicator").is_some());
    assert!(h.query_by_label_contains("companion's switches").is_some());
    assert_eq!(f.phone(id).lock().unwrap().mirror.starts, 0);

    // started from its button: the camera's window, the indicators
    h.get_by_label("Show the camera (shell rights)").click();
    until(&mut h, "the camera's picture", |a, _| {
        a.sessions[&key]
            .views
            .windows
            .iter()
            .any(|w| w.has_picture())
    });
    step(&mut h);
    assert!(
        h.query_by_label_contains("The phone's camera is on")
            .is_some(),
        "no indicator in the camera's window"
    );
    assert!(
        h.query_by_label("● camera on").is_some(),
        "no indicator in the Screen tab"
    );
    assert_eq!(f.phone(id).lock().unwrap().mirror.running().len(), 1);

    // its Close: the window goes, the helper ends
    h.get_by_label("Close").click();
    until(&mut h, "the window closed", |a, _| {
        a.sessions[&key].views.windows.is_empty()
    });
    until(&mut h, "the helper's end", |_, _| {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        p.mirror.running().is_empty()
    });
    step(&mut h);
    assert!(h.query_by_label("● camera on").is_none());
    let _ = std::fs::remove_dir_all(dir);
}
