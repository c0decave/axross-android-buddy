//! Phone audio without its helper on this computer (a binary of its own:
//! no test pin and no `BUDDY_AUDIO_JAR` here): turning it on says why and
//! touches nothing on the phone; the output stream it opened is closed.
#![cfg(unix)]

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::audio::AudioState;
use axross_android_buddy::audio::output::Fake;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

fn step_until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(&done) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn without_the_helper_it_says_why_and_touches_nothing() {
    assert!(std::env::var_os("BUDDY_AUDIO_JAR").is_none());
    assert!(std::env::var_os("BUDDY_AUDIO_TEST_PIN").is_none());
    let f = FakeServer::start();
    let id = f.add_phone("NOHELPER", Phone::new("Pixel_9"));
    let addr = f.addr;
    let mut h = Harness::builder()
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
        );
    step_until(&mut h, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    let fake = Fake::new(&[("speakers", "Speakers")]);
    let out = fake.0.clone();
    {
        let a = h.state_mut().as_mut().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.use_companion = false;
        s.screen.audio.backend = Arc::new(fake);
        let dev = s.device.clone().unwrap();
        s.screen.start(&a.jobs, &key, &dev);
    }
    let frames = axross_android_buddy::diag::frames();
    for _ in 0..10 {
        h.step();
    }
    // (each frame - logic and ui - is a heartbeat of the GUI-stall
    // watchdog: src/diag.rs)
    assert!(axross_android_buddy::diag::frames() >= frames + 20);
    h.get_by_label("Phone audio here").click();
    step_until(&mut h, "refused", |a| {
        a.sessions[&key].screen.audio.state == AudioState::Failed
    });
    let audio = &h.state().as_ref().unwrap().sessions[&key].screen.audio;
    assert!(audio.need_helper);
    assert!(audio.detail.contains("helper"), "{}", audio.detail);
    assert_eq!(f.phone(id).lock().unwrap().audio.starts, 0);
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.contains("axross-adb-audio")),
        "nothing pushed or run"
    );
    // (the output it had opened is closed again)
    let t = Instant::now();
    while out.live.load(Ordering::SeqCst) != 0 {
        assert!(t.elapsed() < Duration::from_secs(5));
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
    for _ in 0..5 {
        h.step();
    }
    assert!(h.query_by_label("Download the audio helper").is_some());
}
