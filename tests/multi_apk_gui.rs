//! Several apps at once in the real window (egui_kittest): the Apps list
//! picks several with the mouse and the keys (Ctrl-click, Shift-click,
//! Ctrl+A), one question names every app - the system app apart, left
//! out unless ticked - and a double click on its red confirm uninstalls
//! each app once; several APKs dropped on the window install as one job,
//! the apps installed already asked about one after another, "Skip all".
#![cfg(unix)]

mod common;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::{AskAction, Tab};
use buddy_adb::{Adb, Server};
use buddy_fake::apk::base;
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeServer, Phone};
use egui::Modifiers;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

/// How many times the expected time a wait may take (a busy runner, as
/// tests/install_replace_gui.rs's).
const WAIT_SLACK: u32 = 4;

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn harness_sized(
    addr: std::net::SocketAddr,
    home: PathBuf,
    size: [f32; 2],
) -> Harness<'static, State> {
    buddy_adb::conn::set_connect_hook(buddy_fake::small_buffers);
    Harness::builder()
        .with_size(size)
        // (a frame's time as a window's at 60 Hz: the confirm's dwell is in
        // the window's time)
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

fn session<'a>(h: &'a Harness<'_, State>) -> &'a axross_android_buddy::ui::Session {
    let a = app(h);
    &a.sessions[a.selected.as_ref().unwrap()]
}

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
        let s = common::Wall::now();
        h.step();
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
    let d = buddy_fake::scratch::shared(format!("buddy-mgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The window with the phone opened on its Apps tab, the list read.
fn open(f: &FakeServer, home: PathBuf) -> Harness<'static, State> {
    open_sized(f, home, [1400.0, 900.0], 1.0)
}

fn open_sized(f: &FakeServer, home: PathBuf, size: [f32; 2], zoom: f32) -> Harness<'static, State> {
    let mut h = harness_sized(f.addr, home, size);
    h.ctx.set_zoom_factor(zoom);
    until(&mut h, "opened", |h| {
        h.state()
            .as_ref()
            .is_some_and(|a| a.sessions.values().any(|s| s.device.is_some()))
    });
    let key = app(&h).selected.clone().unwrap();
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Apps;
    until(&mut h, "listed", |h| !session(h).apps.list.is_empty());
    h
}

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

fn picked(h: &Harness<'_, State>) -> Vec<String> {
    session(h).apps.picked()
}

fn notice(h: &Harness<'_, State>) -> String {
    session(h).notice.clone().map(|n| n.0).unwrap_or_default()
}

const A: &str = "org.example.a";
const B: &str = "org.example.b";
const C: &str = "org.example.c";
const D: &str = "org.example.d";
const SYS: &str = "org.example.sys";

/// A row of the list, by its package (its name for a screen reader is the
/// package, then its version).
fn row(p: &str) -> String {
    format!("{p}   v")
}

#[test]
fn several_apps_are_picked_with_the_keys_asked_once_and_uninstalled_once() {
    let a = TestSigner::new("a");
    let mut phone = Phone::new("Pixel_9");
    for p in [A, B, C, D, SYS] {
        phone = phone.with_app(&[base(p, 1, &a)], &[0]);
    }
    let mut phone = phone.as_system(SYS);
    // (the job keeps running while the second answer is tried)
    phone.uninstall_delay_ms = 150;
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone("MGUI1", phone);
    let home = tmpdir("keys");
    let mut h = open(&f, home.clone());
    // a click, Shift-click: a range; Ctrl-click: one out again
    h.get_by_label_contains(&row(A)).click();
    h.step();
    assert_eq!(picked(&h), vec![A]);
    h.get_by_label_contains(&row(C))
        .click_modifiers(Modifiers::SHIFT);
    h.step();
    assert_eq!(picked(&h), vec![A, B, C]);
    h.get_by_label_contains(&row(B))
        .click_modifiers(Modifiers::COMMAND);
    h.step();
    assert_eq!(picked(&h), vec![A, C]);
    // Ctrl+A: every app shown (the system ones are not shown)
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.step();
    h.step();
    assert_eq!(picked(&h), vec![A, B, C, D, "org.example.notes"]);
    assert!(h.query_by_label("5 apps selected").is_some());
    h.get_by_label_contains(&row("org.example.notes"))
        .click_modifiers(Modifiers::COMMAND);
    // the system apps shown, the system app picked too
    h.get_by_label("System apps").click();
    h.step();
    h.step();
    h.get_by_label_contains(&row(SYS))
        .click_modifiers(Modifiers::COMMAND);
    h.step();
    h.step();
    assert_eq!(picked(&h), vec![A, B, C, D, SYS]);
    // a double click on "Uninstall 5 apps…": one read, the question - its
    // confirm not armed by the second click
    let pos = h.get_by_label("Uninstall 5 apps…").rect().center();
    click_at(&h, pos);
    h.step();
    click_at(&h, pos);
    until(&mut h, "asked, the phone checked", |h| {
        app(h).ask.as_ref().is_some_and(|q| {
            matches!(q.action, AskAction::UninstallMany(_)) && q.identity.is_some()
        })
    });
    // (the title counts what the confirm uninstalls: the system app left
    // out, four - review 0.2.2 final, N-6)
    assert_eq!(
        h.query_all_by_label("Uninstall 4 apps").count(),
        2,
        "the title and the confirm"
    );
    for text in [
        "Uninstall the apps below for user 0 on Pixel 9 (MGUI1)?",
        "Each app's data is deleted for user 0",
        "Apps (4):",
        "org.example.a · version 1.1 (1) · user app",
        "System apps (1) - left out unless ticked below:",
        "org.example.sys · version 1.1 (1) · system app",
        "cmd package install-existing --user 0 <package>",
        "Also uninstall the 1 system app(s) - not recommended",
        "First back up each app's APK(s) to this computer",
    ] {
        assert!(
            h.query_by_label_contains(text).is_some(),
            "the question does not say \"{text}\""
        );
    }
    // within the dwell: the confirm and the question's own controls take
    // no click (review 0.2.2 final, N-3 and the mutation gap)
    assert!(!app(&h).ask.as_ref().unwrap().armed, "armed at once");
    let tick = h
        .get_by_label_contains("Also uninstall the 1 system app(s)")
        .rect()
        .center();
    let backup = h
        .get_by_label_contains("First back up each app's APK(s)")
        .rect()
        .center();
    for at in [tick, backup] {
        click_at(&h, at);
        h.step();
    }
    let pos = h
        .query_all_by_label("Uninstall 4 apps")
        .map(|n| n.rect())
        .max_by(|a, b| a.center().y.total_cmp(&b.center().y))
        .unwrap()
        .center();
    click_at(&h, pos);
    h.step();
    {
        let q = app(&h).ask.as_ref().expect("answered within the dwell");
        assert!(!q.armed, "the clicks above took longer than the dwell");
        match &q.action {
            AskAction::UninstallMany(r) => {
                assert!(!r.system, "the tick took a click within the dwell");
                assert!(r.backup, "the backup took a click within the dwell");
            }
            _ => panic!("another question"),
        }
    }
    assert!(f.phone(id).lock().unwrap().uninstalls.is_empty());
    until(&mut h, "armed", |h| {
        app(h).ask.as_ref().is_some_and(|q| q.armed)
    });
    // ticked: five, the title too; back out again
    h.get_by_label_contains("Also uninstall the 1 system app(s)")
        .click();
    h.step();
    h.step();
    assert_eq!(h.query_all_by_label("Uninstall 5 apps").count(), 2);
    h.get_by_label_contains("Also uninstall the 1 system app(s)")
        .click();
    // (no backup: no files left here)
    h.get_by_label_contains("First back up each app's APK(s)")
        .click();
    h.step();
    h.step();
    assert!(
        f.phone(id).lock().unwrap().uninstalls.is_empty(),
        "uninstalled before the confirm"
    );
    // the same question kept, to answer it again while its job runs
    let again = app(&h).ask.clone();
    // a double click on the red confirm
    // (the confirm: the lower of the two labels - the title is above)
    let pos = h
        .query_all_by_label("Uninstall 4 apps")
        .map(|n| n.rect())
        .max_by(|a, b| a.center().y.total_cmp(&b.center().y))
        .unwrap()
        .center();
    click_at(&h, pos);
    h.step();
    click_at(&h, pos);
    h.step();
    assert!(app(&h).ask.is_none());
    // a second answer while the job runs: nothing more is started
    app_mut(&mut h).ask = again;
    app_mut(&mut h).ask_yes();
    assert!(
        notice(&h).contains("runs on this phone already"),
        "{}",
        notice(&h)
    );
    until(&mut h, "the job's end", |h| {
        session(h).apps.batches.iter().any(|b| b.summary.is_some())
    });
    let mut u = f.phone(id).lock().unwrap().uninstalls.clone();
    u.sort();
    assert_eq!(
        u,
        vec![
            format!("{A} Some(0)"),
            format!("{B} Some(0)"),
            format!("{C} Some(0)"),
            format!("{D} Some(0)")
        ],
        "each once, the system app not"
    );
    assert_eq!(session(&h).apps.batches.len(), 1);
    assert!(
        h.query_by_label_contains("Uninstall of 4 apps ended")
            .is_some()
    );
    assert!(
        notice(&h).contains("4 of 4 uninstalled for user 0."),
        "{}",
        notice(&h)
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn several_apks_dropped_install_as_one_job_and_skip_all_leaves_the_installed_ones() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone(
        "MGUI2",
        Phone::new("Pixel_9")
            .with_app(&[base(A, 5, &a)], &[0])
            .with_app(&[base(B, 5, &a)], &[0]),
    );
    let home = tmpdir("drop");
    let mut files = Vec::new();
    for (file, pkg, signer) in [("a.apk", A, &b), ("b.apk", B, &b), ("c.apk", C, &a)] {
        let p = home.join(file);
        std::fs::write(&p, base(pkg, 6, signer)).unwrap();
        files.push(p);
    }
    let mut h = open(&f, home.clone());
    h.input_mut().dropped_files = files
        .iter()
        .map(|p| Arc::new(Dropped(p.clone())) as Arc<dyn egui::DroppedFile + Send + Sync>)
        .collect();
    h.step();
    h.input_mut().dropped_files.clear();
    until(&mut h, "the first question", |h| {
        app(h).ask.as_ref().is_some_and(|q| {
            matches!(q.action, AskAction::ReplaceInstall(_)) && q.identity.is_some() && q.armed
        })
    });
    assert!(h.query_by_label_contains("(1 of 2)").is_some());
    // the job's rows: one per app
    until(&mut h, "the job's end", |h| {
        session(h).apps.batches.iter().any(|b| b.summary.is_some())
    });
    assert!(
        h.query_by_label_contains("Install of 3 apps ended")
            .is_some()
    );
    assert!(
        h.query_all_by_label_contains("installed already - asked about")
            .count()
            == 2
    );
    h.get_by_label("Skip all 2 waiting").click();
    until(&mut h, "skipped", |h| app(h).ask.is_none());
    for _ in 0..10 {
        h.step();
    }
    assert!(app(&h).ask.is_none(), "asked after Skip all");
    assert!(notice(&h).contains("2 installs skipped"), "{}", notice(&h));
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(p.uninstalls.is_empty());
    assert!(p.apps.contains_key(C), "the new app not installed");
    assert_eq!(
        p.apps[A].signer,
        a.cert_sha256(),
        "replaced without an answer"
    );
    drop(p);
    let _ = std::fs::remove_dir_all(&home);
}

/// One app's "Uninstall…" is a batch of one: the same question - the
/// backup on, checked; a system app left out until ticked - the same armed
/// confirm and job.
#[test]
fn one_app_is_uninstalled_as_a_batch_of_one_with_its_backup() {
    let a = TestSigner::new("a");
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone(
        "MGUI3",
        Phone::new("Pixel_9")
            .with_app(&[base(A, 1, &a)], &[0])
            .with_app(&[base(SYS, 1, &a)], &[0])
            .as_system(SYS),
    );
    let home = tmpdir("one");
    let mut h = open(&f, home.clone());
    h.get_by_label_contains(&row(A)).click();
    h.step();
    h.step();
    h.get_by_label("Uninstall…").click();
    until(&mut h, "asked, armed", |h| {
        app(h)
            .ask
            .as_ref()
            .is_some_and(|q| matches!(q.action, AskAction::UninstallMany(_)) && q.armed)
    });
    for text in [
        "Uninstall the app below for user 0 on Pixel 9 (MGUI3)? Its data is deleted for user 0",
        "org.example.a · version 1.1 (1) · user app",
        "First back up the app's APK(s) to this computer",
    ] {
        assert!(
            h.query_by_label_contains(text).is_some(),
            "the question does not say \"{text}\""
        );
    }
    assert!(
        h.query_by_label("Uninstall org.example.a").is_some(),
        "the title"
    );
    // (the backup on: kept)
    h.get_by_label("Uninstall 1 app").click();
    until(&mut h, "the job's end", |h| {
        session(h).apps.batches.iter().any(|b| b.summary.is_some())
    });
    assert_eq!(
        f.phone(id).lock().unwrap().uninstalls,
        vec![format!("{A} Some(0)")]
    );
    assert!(
        h.query_by_label_contains("Uninstall of 1 app ended")
            .is_some()
    );
    let backup = session(&h).files.local_path.join(format!("{A}-1"));
    assert!(
        backup.join("meta.json").is_file(),
        "no backup at {}",
        backup.display()
    );
    assert!(
        notice(&h).contains("1 of 1 uninstalled for user 0"),
        "{}",
        notice(&h)
    );
    // a system app alone: nothing until it is ticked
    // (each step waited for, not a fixed number of frames: a loaded macOS
    // runner took more than two - CI 48423886333)
    h.get_by_label("System apps").click();
    until(&mut h, "the system apps listed", |h| {
        h.query_by_label_contains(&row(SYS)).is_some()
    });
    h.get_by_label_contains(&row(SYS)).click();
    until(&mut h, "the system app picked", |h| {
        h.query_by_label("Uninstall…").is_some()
    });
    h.get_by_label("Uninstall…").click();
    until(&mut h, "asked, armed", |h| {
        app(h)
            .ask
            .as_ref()
            .is_some_and(|q| matches!(q.action, AskAction::UninstallMany(_)) && q.armed)
    });
    assert!(
        h.query_by_label_contains("Nothing to uninstall: tick the system apps")
            .is_some()
    );
    assert!(h.query_by_label("Uninstall 1 app").is_none());
    h.get_by_label_contains("Also uninstall the 1 system app(s)")
        .click();
    h.step();
    h.step();
    assert!(h.query_by_label("Uninstall 1 app").is_some());
    h.get_by_label("Cancel").click();
    until(&mut h, "closed", |h| app(h).ask.is_none());
    assert_eq!(
        f.phone(id).lock().unwrap().uninstalls.len(),
        1,
        "the system app kept"
    );
    let _ = std::fs::remove_dir_all(&home);
}

/// One app's question, asked and armed; its confirm's centre.
fn ask_one(h: &mut Harness<'_, State>, p: &str) -> egui::Pos2 {
    // (picked as a click does, through the pane: the list read again after
    // the last uninstall moves the rows under a click)
    until(h, "the list read again", |h| {
        session(h).apps.list.iter().any(|x| x.name == p)
            && session(h).apps.batches.iter().all(|b| b.summary.is_some())
    });
    {
        let a = app_mut(h);
        let k = a.selected.clone().unwrap();
        a.sessions.get_mut(&k).unwrap().apps.select(p);
    }
    until(h, "its actions", |h| {
        h.query_by_label("Uninstall…").is_some()
    });
    // (as "Uninstall…" does: what is tested here is the confirm, not the
    // button - the read and the question opened through the pane)
    {
        let a = app_mut(h);
        let jobs = a.jobs.clone();
        let k = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&k).unwrap();
        let dev = s.device.clone().unwrap();
        s.apps.ask_uninstall_many(&jobs, &k, &dev);
    }
    let t = Instant::now();
    while !app(h)
        .ask
        .as_ref()
        .is_some_and(|q| matches!(q.action, AskAction::UninstallMany(_)) && q.armed)
    {
        if t.elapsed() > Duration::from_secs(10) * WAIT_SLACK {
            let a = app(h);
            panic!(
                "{p} not asked and armed: reading {:?}, question {:?} (checked {}, armed {}), notice {:?}",
                session(h).apps.plan_wait,
                a.ask.as_ref().map(|q| q.title.clone()),
                a.ask.as_ref().is_some_and(|q| q.identity.is_some()),
                a.ask.as_ref().is_some_and(|q| q.armed),
                session(h).notice
            );
        }
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..2 {
        h.step();
    }
    let q = app(h).ask.as_ref().unwrap();
    assert_eq!(
        q.confirm, "Uninstall 1 app",
        "{p}: {} / {}",
        q.title, q.body
    );
    h.get_by_label("Uninstall 1 app").rect().center()
}

fn key(h: &Harness<'_, State>, key: egui::Key, pressed: bool, repeat: bool) {
    h.event(egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    });
}

/// Review 0.2.2 final, N-1: a keyboard and a screen reader can confirm -
/// Enter or Space pressed on the armed, focused confirm, an accesskit
/// click on it - while a key held through the dwell (its repeats) and a
/// pointer press that began within the dwell never answer.
#[test]
fn the_keyboard_and_a_screen_reader_confirm_once_armed() {
    let a = TestSigner::new("a");
    let mut phone = Phone::new("Pixel_9");
    for p in [A, B, C, D] {
        phone = phone.with_app(&[base(p, 1, &a)], &[0]);
    }
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone("MGUIKEY", phone);
    let home = tmpdir("keys-a11y");
    let mut h = open(&f, home.clone());
    let uninstalls = |f: &FakeServer| f.phone(id).lock().unwrap().uninstalls.clone();
    let done = |h: &mut Harness<'_, State>, n: usize| {
        until(h, "uninstalled", |_| uninstalls(&f).len() == n);
        until(h, "the job's end", |h| {
            session(h).apps.batches.iter().all(|b| b.summary.is_some())
        });
    };
    // Enter on the focused confirm
    ask_one(&mut h, A);
    h.get_by_label("Uninstall 1 app").focus();
    h.step();
    key(&h, egui::Key::Enter, true, false);
    key(&h, egui::Key::Enter, false, false);
    h.step();
    h.step();
    done(&mut h, 1);
    // Space
    ask_one(&mut h, B);
    h.get_by_label("Uninstall 1 app").focus();
    h.step();
    key(&h, egui::Key::Space, true, false);
    key(&h, egui::Key::Space, false, false);
    h.step();
    h.step();
    done(&mut h, 2);
    // a screen reader's click
    ask_one(&mut h, C);
    h.get_by_label("Uninstall 1 app").click_accesskit();
    h.step();
    h.step();
    done(&mut h, 3);
    // a key held through the dwell: Enter already down when the question
    // opens (egui marks what comes while it is held as repeats) - its
    // repeats on the armed, focused confirm do nothing; a pointer press
    // that began within the dwell, released after it, does nothing either
    // (Enter goes down with nothing focused: it presses nothing in the pane)
    until(&mut h, "the list read again", |h| {
        session(h).apps.list.iter().all(|x| x.name != C)
            && session(h).apps.batches.iter().all(|b| b.summary.is_some())
    });
    if let Some(id) = h.ctx.memory(|m| m.focused()) {
        // (the focus only - no style option: what the lint keeps to
        // src/theme.rs)
        #[allow(clippy::disallowed_methods)]
        h.ctx.memory_mut(|m| m.surrender_focus(id));
    }
    h.step();
    key(&h, egui::Key::Enter, true, false);
    h.step();
    h.step();
    assert!(
        app(&h).ask.is_none() && session(&h).apps.plan_wait.is_none(),
        "the held Enter pressed something"
    );
    let pos = ask_one(&mut h, D);
    h.get_by_label("Uninstall 1 app").focus();
    h.step();
    for _ in 0..3 {
        key(&h, egui::Key::Enter, true, true);
        h.step();
    }
    key(&h, egui::Key::Enter, false, false);
    h.step();
    assert!(
        app(&h).ask.is_some(),
        "a held key's repeat answered: {} uninstalls, notice {}",
        uninstalls(&f).len(),
        notice(&h)
    );
    app_mut(&mut h).ask.as_mut().unwrap().arm_at = Some(1.0e9);
    app_mut(&mut h).ask.as_mut().unwrap().armed = false;
    h.event(egui::Event::PointerMoved(pos));
    h.event(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.step();
    app_mut(&mut h).ask.as_mut().unwrap().arm_at = None;
    until(&mut h, "armed again", |h| {
        app(h).ask.as_ref().is_some_and(|q| q.armed)
    });
    h.event(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    for _ in 0..4 {
        h.step();
    }
    assert!(
        app(&h).ask.is_some(),
        "a press from within the dwell answered"
    );
    assert_eq!(uninstalls(&f).len(), 3);
    let _ = std::fs::remove_dir_all(&home);
}

/// An app hidden by the search is no longer picked: never acted on unseen
/// (the mutation gap of review 0.2.2 final, N-10).
#[test]
fn a_picked_app_the_search_hides_is_left_out() {
    let a = TestSigner::new("a");
    let mut phone = Phone::new("Pixel_9");
    for p in [A, B] {
        phone = phone.with_app(&[base(p, 1, &a)], &[0]);
    }
    let f = FakeServer::start().with_small_buffers();
    f.add_phone("MGUIHIDE", phone);
    let home = tmpdir("hide");
    let mut h = open(&f, home.clone());
    h.get_by_label_contains(&row(A)).click();
    h.step();
    h.get_by_label_contains(&row(B))
        .click_modifiers(Modifiers::COMMAND);
    h.step();
    assert_eq!(picked(&h), vec![A, B]);
    {
        let a = app_mut(&mut h);
        let k = a.selected.clone().unwrap();
        a.sessions.get_mut(&k).unwrap().apps.focus_filter();
    }
    h.step();
    h.step();
    h.event(egui::Event::Text("example.a".into()));
    h.step();
    h.step();
    assert_eq!(picked(&h), vec![A], "a hidden app stayed picked");
    h.get_by_label("Uninstall…").click();
    until(&mut h, "asked", |h| {
        app(h)
            .ask
            .as_ref()
            .is_some_and(|q| matches!(q.action, AskAction::UninstallMany(_)))
    });
    match &app(&h).ask.as_ref().unwrap().action {
        AskAction::UninstallMany(r) => {
            let names: Vec<&str> = r.plan.apps.iter().map(|a| a.package.as_str()).collect();
            assert_eq!(names, vec![A]);
        }
        _ => unreachable!(),
    }
    let _ = std::fs::remove_dir_all(&home);
}

/// The y of a label's rect.
fn top_of(h: &Harness<'_, State>, label: &str) -> Option<f32> {
    h.query_by_label(label).map(|n| n.rect().top())
}

/// Review net-6 R6-2: the details block must not shift after it was seen
/// (the list's height came from the previous frame's measured details: the
/// "Uninstall…" button moved tens of pixels a few frames after the click and
/// a click aimed at it hit "Enabled" or "Back up"). Once a row is picked,
/// the action buttons keep their place from one frame to the next, while
/// the details load and the filter changes.
#[test]
fn the_action_buttons_do_not_move_between_frames_when_details_appear() {
    let a = TestSigner::new("a");
    let mut phone = Phone::new("Pixel_9");
    for p in [A, B] {
        phone = phone.with_app(&[base(p, 1, &a)], &[0]);
    }
    let f = FakeServer::start().with_small_buffers();
    f.add_phone("MGUISHIFT", phone);
    let home = tmpdir("shift");
    let mut h = open(&f, home.clone());
    // one app picked, then two: the buttons' places over every frame
    h.get_by_label_contains(&row(A)).click();
    let mut seen: Vec<Option<f32>> = Vec::new();
    for _ in 0..40 {
        h.step();
        seen.push(top_of(&h, "Uninstall…"));
        std::thread::sleep(Duration::from_millis(15));
    }
    let first = seen.iter().position(|y| y.is_some()).expect("no button");
    let ys: Vec<f32> = seen[first..].iter().flatten().copied().collect();
    assert!(
        ys.windows(2).all(|w| (w[0] - w[1]).abs() < 0.5),
        "the button moved between frames (single): {ys:?}"
    );
    h.get_by_label_contains(&row(B))
        .click_modifiers(Modifiers::COMMAND);
    let mut seen: Vec<Option<f32>> = Vec::new();
    for _ in 0..40 {
        h.step();
        seen.push(top_of(&h, "Uninstall 2 apps…"));
        std::thread::sleep(Duration::from_millis(15));
    }
    let first = seen.iter().position(|y| y.is_some()).expect("no button");
    let ys: Vec<f32> = seen[first..].iter().flatten().copied().collect();
    assert!(
        ys.windows(2).all(|w| (w[0] - w[1]).abs() < 0.5),
        "the button moved between frames (several): {ys:?}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

fn many_apps(n: usize, tag: &str) -> (FakeServer, PathBuf) {
    let a = TestSigner::new("a");
    let mut phone = Phone::new("Pixel_9");
    for i in 0..n {
        phone = phone.with_app(&[base(&format!("org.example.p{i:02}"), 1, &a)], &[0]);
    }
    let f = FakeServer::start();
    f.add_phone("MLAYOUT7", phone);
    (f, tmpdir(tag))
}

fn p_row(i: usize) -> String {
    row(&format!("org.example.p{i:02}"))
}

/// Rows of the list lying fully inside the window.
fn rows_on_screen(h: &Harness<'_, State>, n: usize) -> usize {
    let screen = h.ctx.content_rect();
    (0..n)
        .filter(|i| {
            h.query_by_label_contains(&p_row(*i)).is_some_and(|node| {
                let r = node.rect();
                r.top() >= screen.top() && r.bottom() <= screen.bottom()
            })
        })
        .count()
}

/// Review net-7 R7-2: with nothing picked the list takes the room (the
/// details' reserve is for a picked app only): at 1400x900 well over the
/// 7 rows the fixed reserve left.
#[test]
fn the_list_keeps_its_room_when_nothing_is_picked() {
    let (f, home) = many_apps(30, "room");
    let mut h = open(&f, home.clone());
    for _ in 0..5 {
        h.step();
    }
    let n = rows_on_screen(&h, 30);
    assert!(n >= 12, "only {n} rows are on screen with nothing picked");
    let _ = std::fs::remove_dir_all(&home);
}

/// Scroll the central area (wheel over its edge) until part of `want` lies
/// inside what the central area shows (right of `origin_x`, above the
/// status bar), and return where to click on it; None when it never does. A
/// control wider than the window can only be reached that way.
fn scroll_to(h: &mut Harness<'static, State>, want: &str, origin_x: f32) -> Option<egui::Pos2> {
    let screen = h.ctx.content_rect();
    // (what the central panel shows: the window less the sidebar and the
    // status bar - which wraps and grows in a narrow window - less the
    // panel's margin and its scrollbar)
    let bar_top = h
        .query_all_by_label_contains("device(s)")
        .map(|n| n.rect().top())
        .fold(screen.bottom(), f32::min);
    let shown = egui::Rect::from_min_max(
        egui::pos2(origin_x + 4.0, screen.top()),
        egui::pos2(screen.right() - 28.0, bar_top - 8.0),
    );
    let (mut dx, mut dy) = (-30.0f32, -30.0f32);
    let mut seen = false;
    for i in 0..200 {
        // (a wheel's scroll glides: let it settle before looking)
        for _ in 0..25 {
            h.step();
        }
        match h
            .query_by_label(want)
            .or_else(|| h.query_by_label_contains(want))
        {
            Some(n) => {
                seen = true;
                let r = n.rect();
                let vis = r.intersect(shown);
                if vis.width() >= 24.0 && vis.height() >= 16.0 {
                    // (the near edge: the part of a wide control the window shows)
                    return Some(egui::pos2(vis.left() + 8.0, vis.center().y));
                }
                // (towards it, a step at a time: one that overshoots would
                // take the row out of the drawn range)
                // (a wide control needs only its near part in: no sideways
                // scroll while any of it is across)
                dx = if r.left() > shown.right() - 24.0 {
                    -30.0
                } else if r.right() < shown.left() + 24.0 {
                    30.0
                } else {
                    0.0
                };
                dy = if r.top() > shown.bottom() - 16.0 {
                    -30.0
                } else if r.bottom() < shown.top() + 16.0 {
                    30.0
                } else {
                    0.0
                };
            }
            // (not drawn: it was passed - go back; or not reached yet)
            None if seen => {
                dx = -dx;
                dy = -dy;
            }
            None => {}
        }
        // (over the central area's own edge, which a list's scroll does not
        // take: the pointer alternates between two places)
        let px = if i % 2 == 0 {
            screen.right() - 12.0
        } else {
            screen.right() - 40.0
        };
        h.event(egui::Event::PointerMoved(egui::pos2(px, screen.center().y)));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(dx, dy),
            modifiers: Modifiers::default(),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        });
    }
    None
}

/// A primary-button click at `pos` (a point inside the window, which
/// `click()` on a node wider than the window would not give).
fn click_pos(h: &mut Harness<'static, State>, pos: egui::Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        });
        h.step();
    }
    h.step();
}

/// Review net-7 R7-2: at the minimum window and at 200 % zoom every control
/// can be brought into the window and clicked: the first row of the list,
/// then the details' last buttons ("Uninstall…" opens its confirmation).
fn reach_all(size: [f32; 2], zoom: f32, tag: &str, pointer: bool) {
    let (f, home) = many_apps(30, tag);
    let mut h = open_sized(&f, home.clone(), size, zoom);
    for _ in 0..5 {
        h.step();
    }
    // (where the central area starts: the left edge of a row, unscrolled)
    let first = "org.example.notes   v";
    let origin_x = h.get_by_label_contains(first).rect().left();
    let at = scroll_to(&mut h, first, origin_x).unwrap_or_else(|| {
        panic!("the first row of the list cannot be brought into the window ({tag})")
    });
    if pointer {
        click_pos(&mut h, at);
    } else {
        h.get_by_label_contains(first).click_accesskit();
        h.step();
    }
    until(&mut h, "picked", |h| {
        session(h).apps.picked() == vec!["org.example.notes".to_string()]
    });
    let mut at = None;
    for last in ["Back up", "Uninstall…"] {
        at = Some(
            scroll_to(&mut h, last, origin_x)
                .unwrap_or_else(|| panic!("{last} cannot be brought into the window ({tag})")),
        );
    }
    if pointer {
        click_pos(&mut h, at.unwrap());
    } else {
        h.get_by_label("Uninstall…").click_accesskit();
        h.step();
    }
    until(&mut h, "the confirmation", |h| {
        app(h)
            .ask
            .as_ref()
            .is_some_and(|q| matches!(q.action, AskAction::UninstallMany(_)))
    });
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn every_control_is_reachable_at_the_minimum_window() {
    reach_all([720.0, 480.0], 1.0, "reach-min", true);
}

#[test]
fn every_control_is_reachable_at_200_percent_zoom() {
    // (at 200 % the central area is a sliver ~50 points wide: egui scrolls a
    // 550-point row sideways when a press focuses it, so the pointer's
    // release misses; every control is still brought into view by the
    // scroll, and the activation is the screen reader's)
    reach_all([720.0, 480.0], 2.0, "reach-z2", false);
}
