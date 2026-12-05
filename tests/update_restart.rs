//! "Restart now" after an update (src/ui/update.rs) and the question that
//! closing a busy window asks (src/ui/mod.rs): review 9, L2. The restart
//! is armed only when the window really closes - "Keep waiting" at the
//! question takes it back, so a later, unrelated close never starts the
//! program again; "Quit, let it finish" keeps it.
#![cfg(feature = "updater")]

use std::path::PathBuf;

use axross_android_buddy::ui::update::State;
use axross_android_buddy::update::{Installed, Version, restart_requested};
use axross_android_buddy::{App, Window};
use buddy_adb::{Adb, Server};
use buddy_fake::FakeServer;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type Slot = Option<App>;

fn harness(addr: std::net::SocketAddr) -> Harness<'static, Slot> {
    Harness::builder()
        .with_size([1300.0, 900.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut Slot| {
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

fn app<'a>(h: &'a mut Harness<'_, Slot>) -> &'a mut App {
    h.state_mut().as_mut().expect("the window's app")
}

/// A window whose update is in place, "Restart now" clicked while a
/// change runs (the close asked first), the question answered with
/// *button*: the window's app.
fn restart_now_then(f: &FakeServer, exe: &str, button: &str) -> App {
    let mut h = harness(f.addr);
    h.run_steps(2);
    app(&mut h).update.state = State::Installed(Installed {
        version: Version(9, 9, 9).into(),
        exe: PathBuf::from(exe),
        note: None,
    });
    h.run_steps(2);
    h.get_by_label("Restart now").click();
    h.run_steps(2);
    // (the close of a busy window: cancelled, and the question asked - as
    // tests/gui_fastboot.rs shows with a real flash)
    app(&mut h).quit_ask = true;
    h.run_steps(2);
    h.get_by_label(button).click();
    h.run_steps(2);
    assert!(!app(&mut h).quit_ask, "{button}: the question answered");
    h.state_mut().take().expect("the window's app")
}

/// The window closes (eframe's on_exit), as at any quit.
fn close(app: App) {
    let mut w = Window { app };
    eframe::App::on_exit(&mut w);
}

#[test]
fn keep_waiting_takes_the_restart_back() {
    let f = FakeServer::start();
    // "Keep waiting": the window stays; a later quit (the change done)
    // does not start the program again
    let app = restart_now_then(&f, "/nowhere/keep", "Keep waiting");
    assert_eq!(restart_requested(), None, "armed before the window closed");
    close(app);
    assert_eq!(restart_requested(), None, "a later close restarts");
    // "Quit, let it finish": the window closes, the new program starts
    let app = restart_now_then(&f, "/nowhere/quit", "Quit, let it finish");
    close(app);
    assert_eq!(
        restart_requested().map(|p| p.as_path()),
        Some(std::path::Path::new("/nowhere/quit"))
    );
}
