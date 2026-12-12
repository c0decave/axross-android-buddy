//! The fastboot pane against the fake fastboot program (a process of its
//! own: these tests set process-wide variables). Gate A, the identity
//! check, a replug, and the window's close while a change is written.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use buddy_adb::{Adb, Server};
use buddy_fake::FakeServer;
use buddy_fastboot::{Change, Lock};
use serde_json::json;

fn fake_fastboot() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let name = if cfg!(windows) {
        "fake-fastboot.exe"
    } else {
        "fake-fastboot"
    };
    exe.ancestors()
        .map(|a| a.join(name))
        .find(|p| p.is_file())
        .expect("the fake fastboot: run `cargo test --workspace` (it builds buddy-fastboot's test binary)")
}

struct Env {
    state: PathBuf,
    dir: PathBuf,
}

fn env(flash_ms: u64) -> Env {
    let dir = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-guifb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("state.json");
    write_state(
        &state,
        json!([{"serial": "FB1", "usb": "1-2", "vars": {
        "product": "fake", "serialno": "FB1", "unlocked": "no", "current-slot": "a",
        "is-userspace": "no", "partition-size:boot_a": "0x4000000"}}]),
        flash_ms,
    );
    // SAFETY: set once, before any thread of this test process reads them
    unsafe {
        std::env::set_var("BUDDY_FASTBOOT", fake_fastboot());
        std::env::set_var("FAKE_FASTBOOT_STATE", &state);
        std::env::set_var("BUDDY_STATE_DIR", dir.join("state"));
    }
    Env { state, dir }
}

fn write_state(path: &PathBuf, devices: serde_json::Value, flash_ms: u64) {
    // (the fake fastboot's lock: the app's watcher runs it meanwhile)
    let lock = std::fs::File::create(format!("{}.lock", path.display())).unwrap();
    lock.lock().unwrap();
    let old: serde_json::Value = std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(json!({"log": []}));
    let s = json!({"devices": devices, "log": old["log"], "flash_ms": flash_ms});
    std::fs::write(path, serde_json::to_vec(&s).unwrap()).unwrap();
}

fn log(e: &Env) -> Vec<Vec<String>> {
    let s: serde_json::Value = serde_json::from_slice(&std::fs::read(&e.state).unwrap()).unwrap();
    serde_json::from_value(s["log"].clone()).unwrap()
}

fn frame(ctx: &egui::Context, app: &mut App, raw: egui::RawInput) -> egui::FullOutput {
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    out
}

fn raw() -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    }
}

fn until(ctx: &egui::Context, app: &mut App, what: &str, mut done: impl FnMut(&App) -> bool) {
    let t = Instant::now();
    while !done(app) {
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "not within 15 s: {what}"
        );
        frame(ctx, app, raw());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn gate_a_identity_replug_and_the_close_guard() {
    let e = env(0);
    let f = FakeServer::start();
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
    );
    until(&ctx, &mut app, "the fastboot phone listed", |a| {
        !a.fb_devices.is_empty()
    });
    let key = axross_android_buddy::fb::FbKey::of(&app.fb_devices[0]);
    app.selected_fb = Some(key.clone());
    until(&ctx, &mut app, "its variables", |a| {
        a.fb_panes[&key].vars.is_some()
    });
    let fbt = app.fastboot.clone().unwrap();
    let jobs = app.jobs.clone();

    // an erase needs the serial typed; a wrong one is refused
    let p = app.fb_panes.get_mut(&key).unwrap();
    p.ask_for(Change::Erase("userdata".into()));
    assert!(p.ask.as_ref().unwrap().typed_needed);
    p.ask.as_mut().unwrap().typed = "FB2".into();
    assert!(p.confirm(&jobs, &fbt).is_err());
    assert!(p.running.is_none());
    p.ask.as_mut().unwrap().typed = "FB1".into();
    p.confirm(&jobs, &fbt).unwrap();
    until(&ctx, &mut app, "the erase done", |a| {
        a.fb_panes[&key].running.is_none()
    });
    let n = &app.fb_panes[&key].notice;
    assert!(
        n.as_ref()
            .is_some_and(|(t, err)| !err && t.contains("journal")),
        "{n:?}"
    );
    assert!(
        log(&e)
            .iter()
            .any(|a| a == &["-s", "FB1", "erase", "userdata"])
    );

    // the phone changes between the question and the yes: nothing runs
    until(&ctx, &mut app, "its variables again", |a| {
        a.fb_panes[&key].vars.is_some()
    });
    let p = app.fb_panes.get_mut(&key).unwrap();
    p.ask_for(Change::Flashing(Lock::Unlock));
    p.ask.as_mut().unwrap().typed = "FB1".into();
    write_state(
        &e.state,
        json!([{"serial": "FB1", "usb": "1-2", "vars": {
        "product": "fake", "serialno": "FB1", "unlocked": "no", "current-slot": "b",
        "is-userspace": "no"}}]),
        0,
    );
    p.confirm(&jobs, &fbt).unwrap();
    until(&ctx, &mut app, "the refusal", |a| {
        a.fb_panes[&key].running.is_none()
    });
    let n = app.fb_panes[&key].notice.clone().unwrap();
    assert!(n.1 && n.0.contains("nothing was done"), "{n:?}");
    assert!(!log(&e).iter().any(|a| a.iter().any(|w| w == "flashing")));

    // a replug while the question is open: refused here, before the worker
    until(&ctx, &mut app, "its variables again", |a| {
        a.fb_panes[&key].vars.is_some()
    });
    app.fb_panes
        .get_mut(&key)
        .unwrap()
        .ask_for(Change::Erase("cache".into()));
    write_state(&e.state, json!([]), 0);
    until(&ctx, &mut app, "the phone gone", |a| {
        !a.fb_panes[&key].present
    });
    write_state(
        &e.state,
        json!([{"serial": "FB1", "usb": "1-2", "vars": {"product": "fake"}}]),
        0,
    );
    until(&ctx, &mut app, "the phone back", |a| {
        a.fb_panes[&key].present
    });
    let p = app.fb_panes.get_mut(&key).unwrap();
    assert!(p.ask.is_none(), "the question went with the phone");

    // closing while a flash is written: asked, the close cancelled
    write_state(
        &e.state,
        json!([{"serial": "FB1", "usb": "1-2", "vars": {"product": "fake", "partition-size:boot_a": "0x4000000"}}]),
        5000,
    );
    until(&ctx, &mut app, "its variables again", |a| {
        a.fb_panes[&key].vars.is_some()
    });
    let img = e.dir.join("boot.img");
    std::fs::write(&img, [b"ANDROID!".as_slice(), &[0u8; 2000]].concat()).unwrap();
    let p = app.fb_panes.get_mut(&key).unwrap();
    p.image = img.display().to_string();
    p.partition = "boot_a".into();
    let check = buddy_fastboot::check_image(&img, "boot_a", Some(0x4000000)).unwrap();
    // review 2, N-L7: the slot changed while the check ran - the answer
    // (for the current slot) is not taken for slot b
    p.slot = Some(buddy_fastboot::Slot::B);
    p.event(axross_android_buddy::fb::FbEvent::Checked {
        key: key.clone(),
        image: img.clone(),
        partition: "boot_a".into(),
        slot: None,
        result: Ok(check.clone()),
    });
    p.ask_for(Change::Flash {
        partition: "boot_a".into(),
        image: img.clone(),
        slot: Some(buddy_fastboot::Slot::B),
    });
    assert!(
        p.ask.is_none(),
        "a check of the current slot taken for slot b"
    );
    p.slot = None;
    p.ask_for(Change::Flash {
        partition: "boot_a".into(),
        image: img.clone(),
        slot: None,
    });
    assert!(
        !p.ask.as_ref().unwrap().typed_needed,
        "boot is on the allow-list"
    );
    p.confirm(&jobs, &fbt).unwrap();
    assert!(app.busy());
    let mut close = raw();
    close
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    let out = frame(&ctx, &mut app, close);
    assert!(app.quit_ask, "closing asked");
    let cancelled = out.viewport_output.values().any(|v| {
        v.commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::CancelClose))
    });
    assert!(cancelled, "the close was cancelled");
    until(&ctx, &mut app, "the flash done", |a| !a.busy());
    until(&ctx, &mut app, "the journals listed", |a| {
        a.journals.iter().filter(|j| j.outcome == Some(0)).count() >= 2
    });
    assert!(
        app.journals.iter().all(|j| j.title.starts_with("FB1: ")),
        "{:?}",
        app.journals
    );

    // a change that never said how it ended (the program was killed): said
    // at the next start
    let jdir = axross_android_buddy::fb::journal_dir();
    std::fs::write(
        jdir.join("change-9999999999999-deadbeef.log"),
        "BUDDY-JOURNAL deadbeefdeadbeef FB1 -s FB1 flash boot_a /x.img\nSending OKAY\n",
    )
    .unwrap();
    let ctx2 = egui::Context::default();
    let mut app2 = App::new(
        &ctx2,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
    );
    until(&ctx2, &mut app2, "the journals at the start", |a| {
        !a.journals.is_empty()
    });
    assert_eq!(app2.journals[0].outcome, None, "{:?}", app2.journals[0]);
    assert_eq!(app2.journals[0].title, "FB1: flash boot_a /x.img");
    let _ = std::fs::remove_dir_all(&e.dir);
}
