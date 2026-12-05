//! The window's spine of the 0.2.0 design (src/ui/nav.rs), driven as a
//! user would: the sidebar's pages and sections, the keys (Ctrl+K "go to
//! or do", Ctrl+P, Alt+digit, Ctrl+digit, Ctrl+comma, F1), All phones, the
//! start page - where the user left off - and reduce motion.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::settings::Settings;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type State = Option<App>;

fn harness(addr: std::net::SocketAddr, settings: Settings) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1280.0, 800.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        std::env::temp_dir(),
                        settings.clone(),
                    )
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(&done) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

fn tab(h: &Harness<'_, State>) -> Tab {
    let a = app(h);
    a.sessions[a.selected.as_ref().unwrap()].tab
}

fn opened(a: &App) -> bool {
    a.selected
        .as_ref()
        .and_then(|k| a.sessions.get(k))
        .is_some_and(|s| s.device.is_some())
}

#[test]
fn the_sidebar_and_the_keys_reach_every_page() {
    let f = FakeServer::start();
    f.add_phone("NAV1", Phone::new("Pixel_9"));
    let mut h = harness(f.addr, Settings::default());
    until(&mut h, "opened", opened);
    // every page is a row of the sidebar, named for a screen reader; the
    // sections too ("<name> pages")
    for t in Tab::ALL {
        assert!(
            h.query_all_by_label(t.label())
                .any(|n| n.accesskit_node().role() == egui::accesskit::Role::Button),
            "no sidebar row for {t:?}"
        );
    }
    for s in [
        "Phone pages",
        "Inspect pages",
        "Tools pages",
        "Boot and root pages",
    ] {
        assert!(h.query_by_label(s).is_some(), "{s}");
    }
    // (its count in its name: one phone connected)
    assert!(
        h.query_all_by_label("All phones, 1 connected")
            .next()
            .is_some()
    );
    assert!(h.query_all_by_label("Settings").next().is_some());
    // a click on a row: its page, its header
    h.get_by_label("Logcat").click();
    steps(&mut h, 3);
    assert_eq!(tab(&h), Tab::Logcat);
    // Ctrl+3: Files; Ctrl+2: Messages
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num3);
    steps(&mut h, 2);
    assert_eq!(tab(&h), Tab::Files);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num2);
    steps(&mut h, 2);
    assert_eq!(tab(&h), Tab::Messages);
    // Ctrl+K: go to or do - typed, then Enter
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    steps(&mut h, 2);
    assert!(app(&h).nav.palette.is_some());
    h.state_mut().as_mut().unwrap().nav.palette = Some(("certif".into(), 0));
    steps(&mut h, 2);
    assert!(
        h.query_all_by_label_contains("Certificates").count() >= 2,
        "not in the box"
    );
    h.key_press(egui::Key::Enter);
    steps(&mut h, 3);
    assert!(app(&h).nav.palette.is_none(), "the box stays open");
    assert_eq!(tab(&h), Tab::Certs);
    // Esc closes it with nothing done
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    steps(&mut h, 2);
    h.key_press(egui::Key::Escape);
    steps(&mut h, 2);
    assert!(app(&h).nav.palette.is_none());
    assert_eq!(tab(&h), Tab::Certs);
    // Ctrl+comma: Settings, a page; a row back to the phone
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
    steps(&mut h, 3);
    assert!(app(&h).appearance.settings_open);
    assert!(h.query_all_by_label("Reduce motion").next().is_some());
    h.get_by_label("Shell").click();
    steps(&mut h, 3);
    assert!(!app(&h).appearance.settings_open);
    assert_eq!(tab(&h), Tab::Shell);
    // F1: the keyboard sheet
    h.key_press(egui::Key::F1);
    steps(&mut h, 3);
    assert!(app(&h).nav.keys_open);
    assert!(
        h.query_all_by_label_contains("Go to, or do")
            .next()
            .is_some()
    );
    h.key_press(egui::Key::F1);
    steps(&mut h, 2);
    assert!(!app(&h).nav.keys_open);
    // no input without a name in the shell
    let unnamed = h.unnamed_widgets();
    assert!(unnamed.is_empty(), "{unnamed:?}");
    drop(h);
    f.close_streams(None);
}

#[test]
fn alt_digit_and_the_picker_switch_phones_and_each_keeps_its_page() {
    let f = FakeServer::start();
    f.add_phone("NAVA", Phone::new("Pixel_9"));
    f.add_phone("NAVB", Phone::new("Galaxy"));
    let mut h = harness(f.addr, Settings::default());
    until(&mut h, "both listed", |a| a.devices.len() == 2);
    steps(&mut h, 3);
    // several phones, nothing to restore: All phones is the start page
    assert!(app(&h).selected.is_none(), "a phone chosen with two phones");
    assert!(h.query_all_by_label("All phones page").next().is_some());
    assert!(
        h.query_all_by_label("Act on this phone with others")
            .count()
            == 2
    );
    // Alt+1: the first phone; its page
    h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::Num1);
    steps(&mut h, 2);
    until(&mut h, "the first opened", opened);
    let first = app(&h).selected.clone().unwrap();
    app_mut(&mut h).sessions.get_mut(&first).unwrap().tab = Tab::Network;
    // Alt+2: the second phone
    h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::Num2);
    steps(&mut h, 2);
    until(&mut h, "the second opened", opened);
    let second = app(&h).selected.clone().unwrap();
    assert_ne!(first, second);
    // Ctrl+P: the picker, the first phone in it
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
    steps(&mut h, 3);
    assert!(app(&h).nav.picker_open);
    assert!(h.query_all_by_label_contains("Pixel 9").next().is_some());
    h.key_press(egui::Key::Escape);
    steps(&mut h, 2);
    assert!(!app(&h).nav.picker_open);
    // back: the first phone at the page it had
    h.key_press_modifiers(egui::Modifiers::ALT, egui::Key::Num1);
    steps(&mut h, 3);
    assert_eq!(app(&h).selected.as_ref(), Some(&first));
    assert_eq!(tab(&h), Tab::Network);
    drop(h);
    f.close_streams(None);
}

/// The start page: where the user left off - the last phone (kept as a
/// hash of its serial, never the serial) at its page.
#[test]
fn the_start_page_is_where_the_user_left_off() {
    let f = FakeServer::start();
    f.add_phone("STARTA", Phone::new("Pixel_9"));
    f.add_phone("STARTB", Phone::new("Galaxy"));
    // the window of the last run: phone B, Logcat
    let mut h = harness(f.addr, Settings::default());
    until(&mut h, "both listed", |a| a.devices.len() == 2);
    steps(&mut h, 2);
    let b = app(&h)
        .sessions
        .keys()
        .find(|k| k.serial == "STARTB")
        .cloned()
        .unwrap();
    {
        let a = app_mut(&mut h);
        a.selected = Some(b.clone());
        a.multi.open = false;
        a.sessions.get_mut(&b).unwrap().tab = Tab::Logcat;
    }
    steps(&mut h, 3);
    let saved = app(&h).settings.clone();
    assert_eq!(saved.last_page.as_deref(), Some("logcat"));
    let phone = saved.last_phone.clone().unwrap();
    assert!(!phone.contains("STARTB"), "the serial itself kept: {phone}");
    drop(h);
    // the next start: there again
    let mut h = harness(f.addr, saved);
    until(&mut h, "B opened", |a| {
        a.selected.as_ref().is_some_and(|k| k.serial == "STARTB") && opened(a)
    });
    assert_eq!(tab(&h), Tab::Logcat);
    assert!(!app(&h).multi.open);
    drop(h);
    // one phone and a page kept: that phone at that page
    let g = FakeServer::start();
    g.add_phone("STARTC", Phone::new("Pixel_9"));
    let settings = Settings {
        last_page: Some("network".into()),
        ..Settings::default()
    };
    let mut h = harness(g.addr, settings);
    until(&mut h, "C opened", opened);
    assert_eq!(tab(&h), Tab::Network);
    drop(h);
    f.close_streams(None);
    g.close_streams(None);
}

/// Reduce motion: no animation time, and the setting overrides the
/// system's word.
#[test]
fn reduce_motion_takes_the_animations_away() {
    let f = FakeServer::start();
    let settings = Settings {
        reduce_motion: Some(true),
        ..Settings::default()
    };
    let mut h = harness(f.addr, settings);
    steps(&mut h, 3);
    assert_eq!(h.ctx.global_style().animation_time, 0.0);
    assert!(axross_android_buddy::theme::reduce_motion(&h.ctx));
    app_mut(&mut h).settings.reduce_motion = Some(false);
    steps(&mut h, 3);
    assert!(h.ctx.global_style().animation_time > 0.0);
    assert!(!axross_android_buddy::theme::reduce_motion(&h.ctx));
}
