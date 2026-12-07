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

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1400.0, 900.0])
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
            t.elapsed() < Duration::from_secs(40),
            "not within 40 s: {what}"
        );
        let s = Instant::now();
        h.step();
        assert!(
            s.elapsed() < Duration::from_millis(750),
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
    let d = std::env::temp_dir().join(format!("buddy-rgui-{name}-{}", std::process::id()));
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

/// Until the replace question is open and its phone checked.
fn asked(h: &mut Harness<'_, State>) {
    until(h, "asked", |h| {
        app(h).ask.as_ref().is_some_and(|q| {
            matches!(q.action, AskAction::ReplaceInstall(_)) && q.identity.is_some()
        })
    });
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
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let f = FakeServer::start();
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
    let f = FakeServer::start();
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
    let f = FakeServer::start();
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
