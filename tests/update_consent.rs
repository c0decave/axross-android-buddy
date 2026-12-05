//! No network without consent (src/update.rs, src/ui/update.rs): with the
//! default settings the start asks the question and checks nothing; a "no"
//! or a check made less than a day ago checks nothing either; a packaged
//! program never asks. The window's frames run, and no request is made.
#![cfg(feature = "updater")]

use std::time::Duration;

use axross_android_buddy::App;
use axross_android_buddy::settings::Settings;
use axross_android_buddy::ui::update::{State, at_start};
use axross_android_buddy::update::{CHECKS, Install};
use buddy_adb::{Adb, Server};
use buddy_fake::FakeServer;

fn requests() -> (u64, u64) {
    (
        CHECKS.load(std::sync::atomic::Ordering::SeqCst),
        axross_android_buddy::companion_get::REQUESTS.load(std::sync::atomic::Ordering::SeqCst),
    )
}

fn started(f: &FakeServer, settings: Settings, packaged: bool) -> App {
    let ctx = egui::Context::default();
    let mut app = App::with_settings(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
        settings,
    );
    let install = Install::detect(
        "linux",
        "x86_64",
        std::path::Path::new("/opt/axross-android-buddy/axross-android-buddy"),
        packaged,
    );
    at_start(&mut app, install);
    // (frames: the window's logic, a while)
    for _ in 0..20 {
        let mut out = ctx.run_ui(Default::default(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        // (no renderer here: the font atlas is let go)
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(10));
    }
    app
}

#[test]
fn nothing_is_checked_without_consent() {
    let f = FakeServer::start();
    // the default: the question, no check
    let app = started(&f, Settings::default(), false);
    assert!(app.update.ask);
    assert!(matches!(app.update.state, State::Idle));
    assert_eq!(requests(), (0, 0));
    // "no"
    let app = started(
        &f,
        Settings {
            update_check: Some(false),
            ..Default::default()
        },
        false,
    );
    assert!(!app.update.ask);
    assert!(matches!(app.update.state, State::Idle));
    // "yes", checked an hour ago: not due
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let app = started(
        &f,
        Settings {
            update_check: Some(true),
            update_checked: Some(now - 3600),
            // (the companion's own daily check too: consent given, but
            // checked an hour ago - with the companion key pinned it would
            // otherwise ask GitHub here, as it should)
            companion_checked: Some(now - 3600),
            ..Default::default()
        },
        false,
    );
    assert!(matches!(app.update.state, State::Idle));
    // a packaged program: never asks, never checks
    let app = started(&f, Settings::default(), true);
    assert!(!app.update.ask);
    assert_eq!(requests(), (0, 0));
}
