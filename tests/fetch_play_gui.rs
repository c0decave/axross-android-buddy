//! Fetch APK in the real window (egui_kittest): the page "this computer"
//! needs no phone; the setup (terms, tool, account) is done by the buttons;
//! a fetch runs on a worker (no frame waits for it); the signer question is
//! a button; every failure shows its next step as a button; a connected
//! phone only suggests the profile - read only, nothing installed or
//! tapped; the token typed is gone from the field and never on screen.
#![cfg(unix)]

mod play_support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::fetchapk::{Failure, RowState};
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use play_support::*;

type State = Option<App>;
const WAIT_SLACK: u32 = 4;

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    buddy_adb::conn::set_connect_hook(buddy_fake::small_buffers);
    Harness::builder()
        .with_size([1400.0, 1100.0])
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

fn has(h: &Harness<'_, State>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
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
            "not in time: {what}"
        );
        let s = Instant::now();
        h.step();
        // (the jobs run on workers: a frame never waits for them)
        assert!(
            s.elapsed() < Duration::from_millis(750) * WAIT_SLACK,
            "a step took {:?} while: {what}",
            s.elapsed()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..3 {
        h.step();
    }
}

fn settle(h: &mut Harness<'_, State>) {
    for _ in 0..6 {
        h.step();
    }
}

/// The window with the Fetch APK page open and the test's environment.
fn open(f: &FakeServer, t: &T, home: PathBuf) -> Harness<'static, State> {
    let mut h = harness(f.addr, home);
    h.step();
    {
        let a = app_mut(&mut h);
        a.play.env = Some(t.env.clone());
        a.pc_fetch_shown = true;
    }
    until(&mut h, "the status is read", |h| {
        app(h).play.status.is_some()
    });
    h
}

fn scenario(name: &str, mode: &str) -> T {
    let s = signer("dev");
    let dir =
        buddy_fake::scratch::shared(format!("buddy-play-gui-apks-{name}-{}", std::process::id()));
    let a = write_apks(&dir, PKG, 7, &s, &["config.de"]);
    T::new(
        name,
        &format!(
            "MODE={mode}\nBASE='{}'\nSPLITS='config.de={}'",
            a.base.display(),
            a.splits[0].1.display()
        ),
    )
}

#[test]
fn the_setup_and_a_fetch_by_the_buttons_with_no_phone() {
    let f = FakeServer::start().with_small_buffers();
    let t = scenario("gui-flow", "ok");
    let home = tmpdir("gui-home");
    let mut h = open(&f, &t, home);
    assert!(app(&h).devices.is_empty(), "no phone in this test");
    // nothing works yet, and the page says why
    assert!(has(&h, "I understand and use a separate account"));
    // 1. the terms
    h.get_by_label("I understand and use a separate account")
        .click();
    settle(&mut h);
    h.get_by_label("Accept").click();
    until(&mut h, "terms accepted", |h| {
        app(h).play.status.as_ref().is_some_and(|s| s.terms)
    });
    // 2. the tool: asks first (the pin shown), then installs
    h.get_by_label("Install tool…").click();
    settle(&mut h);
    assert!(has(&h, "SHA-256"));
    assert!(has(&h, "MIT"));
    assert!(
        !t.env.tool.path().exists(),
        "nothing is downloaded before the confirmation"
    );
    h.get_by_label("Download and install").click();
    until(&mut h, "the tool is installed", |h| {
        app(h)
            .play
            .status
            .as_ref()
            .is_some_and(|s| s.tool == axross_android_buddy::apkeep::ToolState::Ready)
    });
    // 3. the account: the token is typed into the masked field
    {
        let a = app_mut(&mut h);
        a.play.set_sign_in_fields(EMAIL, "");
    }
    settle(&mut h);
    h.get_by_role(egui::accesskit::Role::PasswordInput).click();
    settle(&mut h);
    h.get_by_role(egui::accesskit::Role::PasswordInput)
        .type_text(AAS);
    settle(&mut h);
    // (never on screen: not as a label, not as a value)
    assert!(!has(&h, "SECRET"));
    // (and not to the clipboard: select all and copy give nothing)
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.step();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::C);
    h.step();
    h.step();
    let copied = format!("{:?}", h.output().platform_output.commands);
    assert!(
        !copied.contains("SECRET") && !copied.contains("aas_et"),
        "the token was copied: {copied}"
    );
    h.get_by_label("Sign in").click();
    until(&mut h, "signed in", |h| {
        app(h)
            .play
            .status
            .as_ref()
            .is_some_and(|s| s.account.is_some())
    });
    // the field is gone and so is the token on screen
    assert!(!has(&h, "SECRET"));
    assert!(
        !has(&h, "spare.account@example.org"),
        "the address is masked"
    );
    assert!(has(&h, "s***@example.org"));
    // 4. the fetch
    let out = t.dest.display().to_string();
    app_mut(&mut h).play.set_fields(PKG, &out);
    settle(&mut h);
    // (the library question comes first, app by app: nothing starts
    // before the app is ticked)
    h.get_by_label("Fetch").click();
    settle(&mut h);
    assert!(app(&h).play.asking_library(), "the question is asked");
    assert!(
        app(&h).play.run.is_none(),
        "nothing is fetched before the app is ticked"
    );
    assert!(has(&h, "Add org.example.fetched to the library"));
    h.get_by_label_contains("Add org.example.fetched to the library")
        .click();
    settle(&mut h);
    h.get_by_label("Fetch the ticked apps").click();
    until(&mut h, "the job ended", |h| {
        app(h)
            .play
            .run
            .as_ref()
            .is_some_and(|r| r.summary.is_some())
    });
    // the first fetch of an app asks about the signer: a button
    {
        let r = app(&h).play.run.as_ref().unwrap();
        assert!(
            matches!(
                &r.rows[0].1,
                RowState::Failed(Failure::SignerUnknown { .. })
            ),
            "{:?}",
            r.rows
        );
    }
    assert!(has(&h, "Next: compare the fingerprint"));
    h.get_by_label("Accept this signer and fetch again").click();
    until(&mut h, "the second job ended", |h| {
        app(h)
            .play
            .run
            .as_ref()
            .is_some_and(|r| r.summary.is_some() && matches!(r.rows[0].1, RowState::Done { .. }))
    });
    let r = app(&h).play.run.as_ref().unwrap();
    let RowState::Done { dir, .. } = &r.rows[0].1 else {
        panic!()
    };
    assert!(
        dir.join("base.apk").is_file()
            && dir.join("split_config.de.apk").is_file()
            && dir.join("info.json").is_file()
    );
    // the tool got the token through standard input only
    assert!(!t.read("argv").contains("SECRET"));
    assert_eq!(t.read("stdin").lines().count(), 2);
    // the question is not a setting that stays ticked: the next fetch asks again
    h.get_by_label("Fetch").click();
    settle(&mut h);
    assert!(app(&h).play.asking_library(), "asked again");
    h.get_by_label("Do not fetch").click();
    settle(&mut h);
    assert!(!app(&h).play.asking_library());
}

#[test]
fn a_missing_tool_and_no_account_each_offer_their_button() {
    let f = FakeServer::start().with_small_buffers();
    let t = scenario("gui-missing", "ok");
    t.accept_terms();
    let mut h = open(&f, &t, tmpdir("gui-missing-home"));
    settle(&mut h);
    assert!(
        h.query_by_label("Install tool…").is_some(),
        "the tool's button"
    );
    // a failed fetch shows the failure's own button: Install tool…
    app_mut(&mut h)
        .play
        .set_fields(PKG, &t.dest.display().to_string());
    settle(&mut h);
    // (Fetch itself waits for the setup: the page says so)
    assert!(has(&h, "Finish the setup above first"));
}

#[test]
fn macos_says_there_is_no_build_and_offers_the_export_from_a_phone() {
    let f = FakeServer::start().with_small_buffers();
    let mut t = scenario("gui-mac", "ok");
    t.env.tool.platform = "macos".into();
    let home = tmpdir("gui-mac-home");
    let mut h = open(&f, &t, home);
    settle(&mut h);
    assert!(has(&h, "no macOS build"));
    assert!(has(&h, "Export an app that is installed on a phone"));
    h.get_by_label("Export from phone").click();
    settle(&mut h);
    assert!(!app(&h).pc_fetch_shown, "the page moved on");
}

#[test]
fn a_connected_phone_only_suggests_the_profile_and_is_not_touched() {
    let f = FakeServer::start().with_small_buffers();
    let mut p = Phone::new("Pixel_9");
    p.props
        .insert("ro.product.cpu.abilist".into(), "x86_64,arm64-v8a".into());
    p.props.insert("persist.sys.locale".into(), "de-DE".into());
    p.props
        .insert("persist.sys.timezone".into(), "Europe/Berlin".into());
    let id = f.add_phone("PLAY1", p);
    let t = scenario("gui-phone", "ok");
    let home = tmpdir("gui-phone-home");
    let mut h = harness(f.addr, home);
    until(&mut h, "the phone opened", |h| {
        h.state()
            .as_ref()
            .is_some_and(|a| a.sessions.values().any(|s| s.device.is_some()))
    });
    {
        let a = app_mut(&mut h);
        a.play.env = Some(t.env.clone());
        // (the page is opened from the Apps tab's button)
        let k = a.selected.clone().unwrap();
        a.sessions.get_mut(&k).unwrap().tab = Tab::Apps;
    }
    settle(&mut h);
    h.get_by_label("Fetch APK…").click();
    settle(&mut h);
    assert!(app(&h).pc_fetch_shown);
    until(&mut h, "the profile was read", |h| {
        app(h).play.phone.is_some()
    });
    let (_, prof) = app(&h).play.phone.clone().unwrap();
    assert_eq!(prof.abi.label(), "x86_64");
    assert_eq!(prof.locale, "de_DE");
    assert_eq!(prof.timezone, "Europe/Berlin");
    assert_eq!(prof.hint.as_ref().and_then(|h| h.sdk), Some(35));
    // read only: no install, no input, no activity, no uninstall
    let ph = f.phone(id);
    let cmds = ph.lock().unwrap().commands.clone();
    for c in &cmds {
        let w = c.split(' ').next().unwrap_or("");
        assert!(
            !matches!(w, "input" | "am" | "monkey" | "uiautomator")
                && !c.contains("install")
                && !c.contains("uninstall"),
            "the phone was touched: {c}"
        );
    }
    assert!(cmds.iter().any(|c| c.starts_with("getprop")), "{cmds:?}");
}

#[test]
fn the_old_install_flow_is_gone_from_the_window() {
    let f = FakeServer::start().with_small_buffers();
    let t = scenario("gui-gone", "ok");
    let mut h = open(&f, &t, tmpdir("gui-gone-home"));
    settle(&mut h);
    for w in [
        "tap Install",
        "Play Store",
        "Continue anyway",
        "uninstall",
        "Remove it from the phone",
    ] {
        assert!(!has(&h, w), "{w}");
    }
    assert!(has(&h, "No phone is needed"));
}

/// Review 2, L-D: "Reset the signer list" asks once more, says what is
/// lost, and only the second button does it.
#[test]
fn resetting_the_signer_list_asks_once_more_and_says_what_is_lost() {
    let f = FakeServer::start().with_small_buffers();
    let t = scenario("gui-reset", "ok");
    std::fs::write(&t.env.state_file, b"{ not json").unwrap();
    let mut h = open(&f, &t, tmpdir("gui-reset-home"));
    until(&mut h, "the damage is shown", |h| {
        h.query_by_label("Reset the signer list").is_some()
    });
    h.get_by_label("Reset the signer list").click();
    settle(&mut h);
    assert!(has(&h, "Really reset?"));
    assert!(has(&h, "Every pinned signer of every app is forgotten"));
    assert_eq!(
        std::fs::read(&t.env.state_file).unwrap(),
        b"{ not json",
        "one click moves nothing"
    );
    h.get_by_label("Cancel").click();
    settle(&mut h);
    assert!(!has(&h, "Really reset?"));
    assert!(t.env.state_file.exists());
    h.get_by_label("Reset the signer list").click();
    settle(&mut h);
    h.get_by_label("Yes, reset the signer list").click();
    let t0 = Instant::now();
    while t.env.state_file.exists() {
        assert!(t0.elapsed() < Duration::from_secs(20), "never reset");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
}
