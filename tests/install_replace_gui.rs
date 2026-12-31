//! 0.2.2: the question for an install whose app is on the phone already,
//! in the real window (egui_kittest: the widgets by their names, clicked
//! as a user would). Another signer: the question says DIFFERENT and that
//! the data is deleted, offers only the uninstall, its backup on; Cancel
//! changes nothing; the confirm uninstalls for the current user and
//! installs. A newer version: "Update in place" first, the uninstall a
//! radio away (its button and backup then shown). The same file: Reinstall
//! or Skip. Several held at once: one question after another, "Skip all".
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::{AskAction, Tab};
use buddy_adb::{Adb, Server};
use buddy_fake::apk::base;
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

const PKG: &str = "org.example.notes";

/// The tests that replace PKG, one at a time: the replaces at work are one
/// list for the process (install_check::replacing), which the quit
/// question's test reads (review 0.2.2 confirmation, C-2).
static REPLACES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn replaces_turn() -> std::sync::MutexGuard<'static, ()> {
    REPLACES.lock().unwrap_or_else(|e| e.into_inner())
}

/// How many times the expected time a wait may take (a busy runner, as
/// tests/gui.rs's).
const WAIT_SLACK: u32 = 4;

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    // (this side's sockets with the smallest buffers too - the fake's
    // servers here are started with them: as on Windows)
    buddy_adb::conn::set_connect_hook(buddy_fake::small_buffers);
    Harness::builder()
        .with_size([1400.0, 900.0])
        // (a frame's time as a window's at 60 Hz: the confirm's dwell is
        // in the window's time - kittest's default steps a quarter second)
        .with_step_dt(1.0 / 60.0)
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home.clone(),
                        Default::default(),
                    );
                    a.settings_file = home.join(".buddy-settings.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

/// Steps of the window until `done`: each step under its budget (the
/// window never waits for the phone).
fn until(
    h: &mut Harness<'_, State>,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(
            t.elapsed() < Duration::from_secs(10) * WAIT_SLACK,
            "not within {:?}: {what}",
            Duration::from_secs(10) * WAIT_SLACK
        );
        let s = Instant::now();
        h.step();
        // (stretched by WAIT_SLACK: a busy CI runner - review L-8)
        assert!(
            s.elapsed() < Duration::from_millis(750) * WAIT_SLACK,
            "a step took {:?}",
            s.elapsed()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..2 {
        h.step();
    }
}

fn tmpdir(name: &str) -> PathBuf {
    let d = buddy_fake::scratch::shared(format!("buddy-rgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The window with the phone opened on its Apps tab.
fn open(f: &FakeServer, home: PathBuf) -> Harness<'static, State> {
    let mut h = harness(f.addr, home);
    until(&mut h, "opened", |h| {
        h.state()
            .as_ref()
            .is_some_and(|a| a.sessions.values().any(|s| s.device.is_some()))
    });
    let key = app(&h).selected.clone().unwrap();
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Apps;
    h
}

fn install(h: &mut Harness<'_, State>, apks: Vec<PathBuf>, replace: bool) {
    let a = app_mut(h);
    let key = a.selected.clone().unwrap();
    let jobs = a.jobs.clone();
    let s = a.sessions.get_mut(&key).unwrap();
    let dev = s.device.clone().unwrap();
    s.apps.set_replace(replace);
    let q = s.apps.install_src(
        &jobs,
        &key,
        &dev,
        axross_android_buddy::ops::ApkSource::Pc(apks),
    );
    assert!(q.is_none(), "asked before the install");
}

/// Until the replace question is open, its phone checked and its confirm
/// armed (after its dwell).
fn asked(h: &mut Harness<'_, State>) {
    until(h, "asked", |h| {
        app(h).ask.as_ref().is_some_and(|q| {
            matches!(q.action, AskAction::ReplaceInstall(_)) && q.identity.is_some() && q.armed
        })
    });
}

/// A click (press and release) at `pos`, as a mouse sends it.
fn click_at(h: &Harness<'_, State>, pos: egui::Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
    }
}

fn notice(h: &Harness<'_, State>) -> String {
    let a = app(h);
    let key = a.selected.clone().unwrap();
    a.sessions[&key]
        .notice
        .clone()
        .map(|n| n.0)
        .unwrap_or_default()
}

#[test]
fn another_signer_is_asked_cancel_changes_nothing_and_the_confirm_replaces() {
    let _turn = replaces_turn();
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone(
        "RGUI1",
        Phone::new("Pixel_9").with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let home = tmpdir("signer");
    let apk = home.join("notes.apk");
    std::fs::write(&apk, base(PKG, 6, &b)).unwrap();
    let mut h = open(&f, home.clone());
    install(&mut h, vec![apk.clone()], true);
    asked(&mut h);
    // what it says
    for text in [
        "Replace an installed app?",
        "Signer: DIFFERENT",
        "Installed: version 1.5 (5)",
        "New APK: version 1.6 (6)",
        "DELETES the app's data for user 0",
        "its data can't be kept in any way",
    ] {
        assert!(
            h.query_by_label_contains(text).is_some(),
            "the question does not say \"{text}\""
        );
    }
    // one choice: no radio; the backup offered and on
    assert!(h.query_by_label_contains("Update in place").is_none());
    assert!(
        h.query_by_label_contains("First back up the installed APK(s)")
            .is_some()
    );
    assert!(matches!(
        &app(&h).ask.as_ref().unwrap().action,
        AskAction::ReplaceInstall(r) if r.backup
    ));
    // the same APK installed again meanwhile: asked about once (L-6)
    {
        let a = app_mut(&mut h);
        let key = a.selected.clone().unwrap();
        a.sessions.get_mut(&key).unwrap().notice = None;
    }
    install(&mut h, vec![apk.clone()], true);
    until(&mut h, "the second install's outcome", |h| {
        notice(h).contains("see the question")
    });
    for _ in 0..5 {
        h.step();
    }
    assert!(app(&h).install_questions.is_empty(), "asked twice");
    // Cancel: nothing happens
    h.get_by_label("Cancel").click();
    until(&mut h, "closed", |h| app(h).ask.is_none());
    assert!(notice(&h).contains("left as it is"), "{}", notice(&h));
    assert!(f.phone(id).lock().unwrap().uninstalls.is_empty());
    // again, the backup off, confirmed
    install(&mut h, vec![apk], true);
    asked(&mut h);
    h.get_by_label_contains("First back up the installed APK(s)")
        .click();
    h.step();
    h.get_by_label("Uninstall old, then install").click();
    until(&mut h, "replaced", |h| notice(h).contains("Replace"));
    let n = notice(&h);
    assert!(
        n.contains("uninstalled for user 0") && !n.contains("backed up"),
        "{n}"
    );
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert_eq!(p.uninstalls, vec![format!("{PKG} Some(0)")]);
    assert_eq!(p.apps[PKG].signer, b.cert_sha256());
    drop(p);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_newer_version_updates_in_place_or_uninstalls_on_the_radio() {
    let a = TestSigner::new("a");
    let f = FakeServer::start().with_small_buffers();
    let installed = base(PKG, 5, &a);
    let id = f.add_phone(
        "RGUI2",
        Phone::new("Pixel_9").with_app(std::slice::from_ref(&installed), &[0]),
    );
    let home = tmpdir("newer");
    let newer = home.join("notes-6.apk");
    std::fs::write(&newer, base(PKG, 6, &a)).unwrap();
    let mut h = open(&f, home.clone());
    install(&mut h, vec![newer.clone()], false);
    asked(&mut h);
    assert!(
        h.query_by_label_contains("The new APK is a newer version.")
            .is_some()
    );
    // in place first: its button, no backup offered
    assert!(h.query_by_label("Update").is_some());
    assert!(h.query_by_label_contains("First back up").is_none());
    // the uninstall a radio away
    h.get_by_label_contains("Uninstall the old version for user 0")
        .click();
    h.step();
    h.step();
    assert!(h.query_by_label("Uninstall old, then install").is_some());
    assert!(h.query_by_label_contains("First back up").is_some());
    // back to in place, confirmed: data kept, nothing uninstalled
    h.get_by_label_contains("Update in place").click();
    h.step();
    h.step();
    h.get_by_label("Update").click();
    until(&mut h, "updated", |h| notice(h).contains("data was kept"));
    assert!(f.phone(id).lock().unwrap().uninstalls.is_empty());
    assert_eq!(
        f.phone(id)
            .lock()
            .unwrap()
            .packages
            .iter()
            .find(|p| p.name == PKG)
            .map(|p| p.version_code),
        Some(6)
    );
    // the same file again: Reinstall or Skip
    install(&mut h, vec![newer], true);
    asked(&mut h);
    assert!(h.query_by_label("Already installed").is_some());
    assert!(h.query_by_label("Reinstall").is_some());
    h.get_by_label("Skip").click();
    until(&mut h, "skipped", |h| app(h).ask.is_none());
    assert!(notice(&h).contains("left as it is"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn several_held_installs_are_asked_one_after_another_and_skipped_at_once() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone(
        "RGUI3",
        Phone::new("Pixel_9")
            .with_app(&[base(PKG, 5, &a)], &[0])
            .with_app(&[base("org.example.maps", 5, &a)], &[0]),
    );
    let home = tmpdir("batch");
    let p1 = home.join("notes.apk");
    let p2 = home.join("maps.apk");
    std::fs::write(&p1, base(PKG, 6, &b)).unwrap();
    std::fs::write(&p2, base("org.example.maps", 6, &b)).unwrap();
    let mut h = open(&f, home.clone());
    install(&mut h, vec![p1, p2], true);
    asked(&mut h);
    assert!(
        h.query_by_label_contains("1 more install(s) wait for an answer")
            .is_some()
    );
    // Cancel: the next one is asked
    h.get_by_label("Cancel").click();
    until(&mut h, "the next asked", |h| {
        app(h).ask.as_ref().is_some_and(|q| match &q.action {
            AskAction::ReplaceInstall(r) => r.held.package() == "org.example.maps",
            _ => false,
        })
    });
    app_mut(&mut h).ask = None;
    // again, both skipped at once
    install(
        &mut h,
        vec![home.join("notes.apk"), home.join("maps.apk")],
        true,
    );
    asked(&mut h);
    h.get_by_label("Skip all 2 waiting").click();
    until(&mut h, "skipped", |h| app(h).ask.is_none());
    for _ in 0..10 {
        h.step();
    }
    assert!(app(&h).ask.is_none(), "asked after Skip all");
    assert!(notice(&h).contains("2 installs skipped"), "{}", notice(&h));
    assert!(f.phone(id).lock().unwrap().uninstalls.is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

/// Review H-1: a double click on one question's red confirm never answers
/// the next question, which opens at the same place - its confirm takes a
/// click only after its dwell, and only one whose press began after.
#[test]
fn a_double_click_answers_one_question_only() {
    let _turn = replaces_turn();
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone(
        "RGUIDBL",
        Phone::new("Pixel_9")
            .with_app(&[base(PKG, 5, &a)], &[0])
            .with_app(&[base("org.example.maps", 5, &a)], &[0])
            .with_app(&[base("org.example.chat", 5, &a)], &[0]),
    );
    let home = tmpdir("dbl");
    let mut apks = Vec::new();
    for (file, pkg) in [
        ("notes.apk", PKG),
        ("maps.apk", "org.example.maps"),
        ("chat.apk", "org.example.chat"),
    ] {
        let p = home.join(file);
        std::fs::write(&p, base(pkg, 6, &b)).unwrap();
        apks.push(p);
    }
    let mut h = open(&f, home.clone());
    install(&mut h, apks, true);
    asked(&mut h);
    assert!(h.query_by_label_contains("(1 of 3)").is_some());
    // (the backup off: no files left here)
    h.get_by_label_contains("First back up the installed APK(s)")
        .click();
    h.step();
    let pos = h
        .get_by_label("Uninstall old, then install")
        .rect()
        .center();
    // a double click: two clicks at one place, the second while the next
    // question is open and its phone checked
    click_at(&h, pos);
    h.step();
    until(&mut h, "the second question, its phone checked", |h| {
        app(h).ask.as_ref().is_some_and(|q| {
            q.identity.is_some()
                && matches!(&q.action, AskAction::ReplaceInstall(r) if r.held.package() == "org.example.maps")
        })
    });
    assert!(h.query_by_label_contains("(2 of 3)").is_some());
    click_at(&h, pos);
    for _ in 0..6 {
        h.step();
    }
    // a press while the confirm was not armed, released after it armed:
    // still not taken
    let q = app(&h).ask.as_ref().unwrap();
    assert!(!q.armed, "armed within its dwell");
    h.event(egui::Event::PointerMoved(pos));
    h.event(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    h.step();
    until(&mut h, "armed", |h| {
        app(h).ask.as_ref().is_some_and(|q| q.armed)
    });
    h.event(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    for _ in 0..4 {
        h.step();
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(
        f.phone(id).lock().unwrap().uninstalls,
        vec![format!("{PKG} Some(0)")],
        "a second app uninstalled without its own click"
    );
    assert!(app(&h).ask.as_ref().is_some_and(|q| matches!(
        &q.action,
        AskAction::ReplaceInstall(r) if r.held.package() == "org.example.maps"
    )));
    // a fresh click after the dwell answers it
    click_at(&h, pos);
    until(&mut h, "the second answered", |_| {
        f.phone(id).lock().unwrap().uninstalls.len() == 2
    });
    let _ = std::fs::remove_dir_all(&home);
}

/// Review L-9: "Skip all" skips that phone's waiting questions only;
/// another phone's are asked.
#[test]
fn skip_all_leaves_another_phones_questions() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let f = FakeServer::start().with_small_buffers();
    let phone = || {
        Phone::new("Pixel_9")
            .with_app(&[base(PKG, 5, &a)], &[0])
            .with_app(&[base("org.example.maps", 5, &a)], &[0])
    };
    let ida = f.add_phone("RGUIA", phone());
    let idb = f.add_phone("RGUIB", phone());
    let home = tmpdir("twophones");
    let p1 = home.join("notes.apk");
    let p2 = home.join("maps.apk");
    std::fs::write(&p1, base(PKG, 6, &b)).unwrap();
    std::fs::write(&p2, base("org.example.maps", 6, &b)).unwrap();
    let mut h = harness(f.addr, home.clone());
    until(&mut h, "listed", |h| {
        h.state().as_ref().is_some_and(|a| a.sessions.len() == 2)
    });
    let keys: Vec<_> = app(&h).sessions.keys().cloned().collect();
    for k in &keys {
        app_mut(&mut h).selected = Some(k.clone());
        until(&mut h, "opened", |h| app(h).sessions[k].device.is_some());
    }
    // phone A's two held installs: its first question open
    app_mut(&mut h).selected = Some(keys[0].clone());
    install(&mut h, vec![p1.clone(), p2.clone()], true);
    until(&mut h, "A asked", |h| {
        app(h).ask.as_ref().is_some_and(|q| q.key == keys[0]) && app(h).install_questions.len() == 1
    });
    // phone B's two, queued behind
    app_mut(&mut h).selected = Some(keys[1].clone());
    install(&mut h, vec![p1, p2], true);
    until(&mut h, "B queued", |h| app(h).install_questions.len() == 3);
    app_mut(&mut h).selected = Some(keys[0].clone());
    asked(&mut h);
    h.get_by_label("Skip all 2 waiting").click();
    until(&mut h, "the other phone asked", |h| {
        app(h).ask.as_ref().is_some_and(|q| q.key == keys[1])
    });
    assert_eq!(
        app(&h).install_questions.len(),
        1,
        "the other phone's second one kept"
    );
    for id in [ida, idb] {
        assert!(f.phone(id).lock().unwrap().uninstalls.is_empty());
    }
    let _ = std::fs::remove_dir_all(&home);
}

/// Review 0.2.2 release, R-2: quitting while an app is being replaced
/// asks with its own words - its old version uninstalled, the new one not
/// installed yet, where the backup is - "Let it finish" first; never the
/// system CA's text.
#[test]
fn quitting_during_a_replace_says_what_it_would_leave() {
    let _turn = replaces_turn();
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let f = FakeServer::start().with_small_buffers();
    let mut phone = Phone::new("Pixel_9").with_app(&[base(PKG, 5, &a)], &[0]);
    phone.uninstall_delay_ms = 2500;
    let id = f.add_phone("RGUIQUIT", phone);
    let home = tmpdir("quit");
    let apk = home.join("notes.apk");
    std::fs::write(&apk, base(PKG, 6, &b)).unwrap();
    let mut h = open(&f, home.clone());
    install(&mut h, vec![apk], true);
    asked(&mut h);
    // (the backup on)
    h.get_by_label("Uninstall old, then install").click();
    // (this replace's own entry: PKG, its backup made, its uninstall sent)
    let mine = || {
        axross_android_buddy::install_check::replacing()
            .into_iter()
            .find(|r| r.package == PKG && r.uninstalled && r.backup.is_some())
    };
    until(&mut h, "the uninstall under way", |_| mine().is_some());
    let backup = mine()
        .and_then(|r| r.backup)
        .expect("backed up before the uninstall");
    let ctx = h.ctx.clone();
    app_mut(&mut h).request_quit(&ctx);
    for _ in 0..3 {
        h.step();
    }
    assert!(app(&h).quit_ask, "quitting did not ask");
    for text in [
        "An app is being replaced",
        "its old version is uninstalled already, and the new one is not installed yet",
        "leaves the phone without the app",
        &backup.display().to_string(),
    ] {
        assert!(
            h.query_by_label_contains(text).is_some(),
            "the quit question does not say \"{text}\""
        );
    }
    assert!(h.query_by_label_contains("system CA").is_none());
    assert!(h.query_by_label("Quit anyway").is_some());
    h.get_by_label("Let it finish").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(!app(&h).quit_ask, "Let it finish kept the question");
    until(&mut h, "replaced", |_| {
        f.phone(id)
            .lock()
            .unwrap()
            .apps
            .get(PKG)
            .is_some_and(|x| x.signer == b.cert_sha256())
    });
    let _ = std::fs::remove_dir_all(&home);
}
