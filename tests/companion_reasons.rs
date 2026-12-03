//! What needs the companion says why there is none, and what to do (the
//! user's U1: "reading the phone's clipboard needs the companion" though it
//! was installed); a permission the companion lacks is named with how to
//! grant it, and a button grants it over ADB on a click only (U2); and the
//! computer never taps the companion's own switches (012-security L4).
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::link::Cmd2;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};

fn frame(ctx: &egui::Context, app: &mut App) {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1300.0, 900.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    std::thread::sleep(Duration::from_millis(10));
}

fn until(ctx: &egui::Context, app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !done(app) {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what}"
        );
        frame(ctx, app);
    }
}

fn opened(f: &FakeServer, ctx: &egui::Context) -> (App, DeviceKey) {
    let mut app = App::new(
        ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
    );
    until(ctx, &mut app, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = app.selected.clone().unwrap();
    (app, key)
}

fn live(app: &mut App, key: &DeviceKey, unpinned: bool) {
    let s = app.sessions.get_mut(key).unwrap();
    s.tab = Tab::Screen;
    s.screen.allow_unpinned = unpinned;
    let dev = s.device.clone().unwrap();
    s.screen.start(&app.jobs, key, &dev);
}

fn notice(app: &App, key: &DeviceKey) -> String {
    app.sessions[key]
        .screen
        .notice
        .as_ref()
        .map(|(t, _)| t.clone())
        .unwrap_or_default()
}

/// U1: a companion that is not a release this buddy knows (here: not
/// pinned, not accepted) - the clipboard says so, with its version and
/// what to do, never just "needs the companion".
#[test]
fn the_clipboard_says_why_the_companion_is_not_used() {
    let f = FakeServer::start();
    f.add_phone(
        "U1A",
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
    );
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    live(&mut app, &key, false);
    until(&ctx, &mut app, "a picture (screenshots)", |a| {
        a.sessions[&key].screen.has_picture()
    });
    app.sessions[&key]
        .screen
        .send(Cmd2::ClipboardGet(std::env::temp_dir()));
    until(&ctx, &mut app, "the answer", |a| {
        notice(a, &key).contains("clipboard")
    });
    let n = notice(&app, &key);
    assert!(n.contains("not a release this buddy knows"), "{n}");
    assert!(n.contains("0.2.0"), "no version: {n}");
    assert!(n.contains("update buddy"), "{n}");
}

/// U1: a trusted companion without the screen stream (before revision 3)
/// keeps its session: what it can do still works, and what it can't says
/// why (never "needs the companion").
#[test]
fn a_companion_without_the_screen_stream_keeps_its_session() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        revision: 2,
        ..FakeCompanion::new()
    };
    f.add_phone("U1B", Phone::new("Pixel_9").with_companion(c));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    live(&mut app, &key, true);
    until(&ctx, &mut app, "a picture (screenshots)", |a| {
        a.sessions[&key].screen.has_picture()
    });
    app.sessions[&key]
        .screen
        .send(Cmd2::ClipboardGet(std::env::temp_dir()));
    until(&ctx, &mut app, "the answer", |a| {
        notice(a, &key).contains("clipboard")
    });
    let n = notice(&app, &key);
    assert!(!n.contains("needs the companion"), "{n}");
}

/// L4: with the companion's own screen in front, a tap from the live view
/// is refused and never reaches the companion.
#[test]
fn the_computer_never_taps_the_companions_own_screen() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        foreground: buddy_companion::setup::PACKAGE.into(),
        focus: None,
        ..FakeCompanion::new()
    };
    let id = f.add_phone("L4", Phone::new("Pixel_9").with_companion(c));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    live(&mut app, &key, true);
    until(&ctx, &mut app, "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.5));
    until(&ctx, &mut app, "the refusal", |a| {
        notice(a, &key).contains("companion's own screen")
    });
    let taps: Vec<String> = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .inputs
        .iter()
        .map(|(m, _)| m.clone())
        .filter(|m| m.starts_with("input."))
        .filter(|m| m != "input.focus")
        .collect();
    assert!(taps.is_empty(), "{taps:?}");
    // another app in front: the tap goes
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .foreground = "com.whatsapp".into();
    std::thread::sleep(Duration::from_millis(400));
    app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.5));
    until(&ctx, &mut app, "the tap", |_| {
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .inputs
            .iter()
            .any(|(m, _)| m == "input.tap")
    });
}

/// N3 (confirmation review 0.1.2): without the companion's session - taps
/// over ADB `input` - the window in front is read over ADB (`dumpsys
/// window windows`, on the link's thread): a tap on the companion's own
/// screen is refused the same way; another app in front, it goes.
#[test]
fn adb_taps_never_reach_the_companions_own_screen() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    let own = format!(
        "  mCurrentFocus=Window{{4f2a1b3 u0 {0}/{0}.MainActivity}}\n  mFocusedApp=ActivityRecord{{1c2d u0 {0}/.MainActivity t42}}\n",
        buddy_companion::setup::PACKAGE
    );
    p.dumpsys.insert("window windows".into(), own);
    let id = f.add_phone("N3", p);
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    live(&mut app, &key, true);
    until(&ctx, &mut app, "a picture (screenshots)", |a| {
        a.sessions[&key].screen.has_picture()
    });
    app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.5));
    until(&ctx, &mut app, "the refusal", |a| {
        notice(a, &key).contains("companion's own screen")
    });
    let taps = |f: &FakeServer| {
        f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|c| c.starts_with("input "))
            .count()
    };
    assert_eq!(taps(&f), 0);
    // another app in front: the tap goes
    f.phone(id).lock().unwrap().dumpsys.insert(
        "window windows".into(),
        "  mCurrentFocus=Window{9 u0 com.whatsapp/com.whatsapp.Main}\n".into(),
    );
    std::thread::sleep(Duration::from_millis(400));
    app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.5));
    until(&ctx, &mut app, "the tap", |_| taps(&f) == 1);
    assert!(
        axross_android_buddy::link::window_focus(
            "  mCurrentFocus=null\n  mFocusedApp=ActivityRecord{1 u0 com.a.b/.M t3}\n"
        ) == Some("com.a.b".into())
    );
    assert_eq!(
        axross_android_buddy::link::window_focus("mCurrentFocus=Window{2 u0 NotificationShade}"),
        Some("NotificationShade".into())
    );
    assert_eq!(axross_android_buddy::link::window_focus("nothing"), None);
}

/// U2: the companion lacks READ_SMS - the Messages tab names it, says how
/// to grant it, and "Grant over ADB" grants it on the click (only then);
/// where Android refuses it as hard restricted, it says to install the
/// companion from here.
#[test]
fn a_missing_permission_is_named_and_granted_on_a_click() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        denied: vec!["READ_SMS".into()],
        ..FakeCompanion::new()
    };
    let mut p = Phone::new("Pixel_9").with_companion(c);
    for pkg in p.packages.iter_mut() {
        if pkg.name == buddy_companion::setup::PACKAGE {
            pkg.runtime
                .push(("android.permission.READ_SMS".into(), false));
        }
    }
    let id = f.add_phone("U2", p);
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Messages;
        s.messages.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.messages.start(&app.jobs, &key, &dev);
    }
    // (named from hello at connect, and by the request it failed)
    until(&ctx, &mut app, "the permission named", |a| {
        !a.sessions[&key].messages.missing.is_empty() && a.sessions[&key].messages.notice.is_some()
    });
    let m = &app.sessions[&key].messages;
    assert_eq!(
        m.missing,
        vec![(
            buddy_companion::setup::PACKAGE.to_owned(),
            "READ_SMS".to_owned()
        )]
    );
    let n = m
        .notice
        .as_ref()
        .map(|(t, _)| t.clone())
        .unwrap_or_default();
    assert!(
        n.contains("READ_SMS")
            && n.contains("Permissions")
            && n.contains("Allow restricted settings"),
        "{n}"
    );
    // nothing granted by itself
    for _ in 0..20 {
        frame(&ctx, &mut app);
    }
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("pm grant")),
        "granted without a click"
    );
    // the click: granted
    {
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        axross_android_buddy::ops::change(
            &app.jobs,
            key.clone(),
            dev,
            axross_android_buddy::jobs::Pane::Apps,
            axross_android_buddy::ops::Change::CompanionPermission {
                package: buddy_companion::setup::PACKAGE.into(),
                permission: "READ_SMS".into(),
            },
        );
    }
    until(&ctx, &mut app, "granted", |_| {
        f.phone(id).lock().unwrap().packages.iter().any(|p| {
            p.name == buddy_companion::setup::PACKAGE
                && p.runtime
                    .iter()
                    .any(|(n, g)| n == "android.permission.READ_SMS" && *g)
        })
    });
    // hard restricted: said, with the way out
    f.phone(id)
        .lock()
        .unwrap()
        .hard_restricted
        .push("android.permission.SEND_SMS".into());
    {
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        axross_android_buddy::ops::change(
            &app.jobs,
            key.clone(),
            dev,
            axross_android_buddy::jobs::Pane::Apps,
            axross_android_buddy::ops::Change::CompanionPermission {
                package: buddy_companion::setup::PACKAGE.into(),
                permission: "SEND_SMS".into(),
            },
        );
    }
    until(&ctx, &mut app, "the refusal said", |a| {
        a.sessions[&key].notice.as_ref().is_some_and(|(t, err)| {
            *err && t.contains("hard-restricted") && t.contains("Companion pane")
        })
    });
    // never another permission
    assert!(!axross_android_buddy::messages::GRANTABLE.contains(&"CAMERA"));
}
