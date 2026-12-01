//! The job runtime behind the window (design S2): a job that panics is
//! said and nothing waits for it (F1); every job runs on the scheduler and
//! ends with the window.

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};

fn frame(ctx: &egui::Context, app: &mut App) {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    let t = Instant::now();
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    // (no renderer here: the font atlas is let go)
    out.textures_delta.clear();
    assert!(
        t.elapsed() < Duration::from_millis(250),
        "a frame took {:?}",
        t.elapsed()
    );
}

fn until(ctx: &egui::Context, app: &mut App, what: &str, f: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !f(app) {
        assert!(t.elapsed() < Duration::from_secs(10), "never: {what}");
        frame(ctx, app);
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// F1: the open job panics - "opening" ends with an error, the window
/// says so, and the next open works.
#[test]
fn a_panicking_job_is_said_and_nothing_waits_for_it() {
    let f = FakeServer::start();
    // (two phones: none is opened by itself)
    f.add_phone("PANIC1", Phone::default());
    f.add_phone("PANIC2", Phone::default());
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
    );
    until(&ctx, &mut app, "listed", |a| a.sessions.len() == 2);
    let keys: Vec<_> = app.sessions.keys().cloned().collect();
    app.jobs.panic_next_spawn("open");
    app.selected = Some(keys[0].clone());
    until(&ctx, &mut app, "said", |a| a.spawn_error.is_some());
    let e = app.spawn_error.clone().unwrap();
    assert!(e.contains("open: stopped by an internal error at "), "{e}");
    let s = &app.sessions[&keys[0]];
    assert!(!s.opening, "still opening");
    assert!(
        s.open_error
            .as_ref()
            .is_some_and(|e| e.contains("internal error")),
        "{:?}",
        s.open_error
    );
    // the pool lives on: the other phone opens
    app.selected = Some(keys[1].clone());
    until(&ctx, &mut app, "the other opened", |a| {
        a.sessions[&keys[1]].device.is_some()
    });
    let t = app.jobs.table();
    assert!(t.panicked >= 1);
}

/// The jobs run on the scheduler (the hub as a stream of its own), and
/// closing the window ends them all.
#[test]
fn jobs_end_with_the_window() {
    let f = FakeServer::start();
    f.add_phone("RT1", Phone::default());
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
    );
    until(&ctx, &mut app, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let sched = app.jobs.scheduler().clone();
    // (the table is published at most every 50 ms)
    until(&ctx, &mut app, "published", |a| {
        let t = a.jobs.table();
        t.streams >= 1
            && t.rows
                .iter()
                .any(|r| r.label == "hub" && r.class == buddy_rt::Class::Stream)
            && t.rows
                .iter()
                .any(|r| r.label == "open" && r.state == buddy_rt::JobState::Done)
    });
    drop(app);
    let started = Instant::now();
    while !(sched.table().shutting_down && sched.table().running == 0) {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            sched.table()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Review 4, N4-L8: the short reads the user waits for are Interactive -
/// the pool's reserve keeps them going while 32 long jobs (transfers,
/// backups, exports, sync, shares) fill it; the long ones are not.
#[test]
fn listings_are_interactive_and_long_jobs_are_not() {
    use axross_android_buddy::jobs::legacy_spec;
    use buddy_rt::Priority;
    for short in [
        "remote-list",
        "local-list",
        "open",
        "info",
        "packages",
        "preview",
        "screenshot",
    ] {
        assert_eq!(
            legacy_spec(short).priority,
            Priority::Interactive,
            "{short}"
        );
    }
    for long in [
        "transfer",
        "backup",
        "export",
        "sync-run",
        "sync-plan",
        "share",
        "install",
    ] {
        assert_ne!(legacy_spec(long).priority, Priority::Interactive, "{long}");
    }
}
