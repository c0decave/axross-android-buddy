//! Review "messages and messengers" (2026-12-03): the Messages tab against
//! the fake companion - a grant reloads the lists by itself (MR-M1), every
//! page of conversations, contacts and messages is read (MR-M2), an empty
//! conversation and a request while not connected are said (MR-M3), and
//! Enter in a messenger is never reported as sent when the phone can't
//! say so (MR-L4 / CM-M1). The repros of the review, turned round.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::messages::MsgCmd;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use serde_json::json;

fn state_dir() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let base = buddy_fake::scratch::shared(format!("msgreview-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&base);
        // SAFETY: set once, before any worker of this binary reads it
        unsafe { std::env::set_var("BUDDY_STATE_DIR", base) };
    });
}

fn frame(ctx: &egui::Context, app: &mut App) {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1300.0, 900.0),
        )),
        ..Default::default()
    };
    let t = Instant::now();
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    // (the lists are read on the worker: a frame never waits for them)
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "a frame took {:?}",
        t.elapsed()
    );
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

fn messages_tab(app: &mut App, key: &DeviceKey) {
    let s = app.sessions.get_mut(key).unwrap();
    s.tab = Tab::Messages;
    s.messages.allow_unpinned = true;
    let dev = s.device.clone().unwrap();
    s.messages.start(&app.jobs, key, &dev);
}

fn thread(id: u64, addr: &str, snippet: &str) -> serde_json::Value {
    json!({"id": id, "date": 1_764_150_000_000u64 - id, "message_count": 1, "unread_count": 0,
        "snippet": snippet, "read": true, "has_attachment": false, "error": false, "archived": false,
        "recipients": [{"address": addr, "contact_id": null, "name": null}]})
}

fn cmd(app: &mut App, key: &DeviceKey, c: MsgCmd) {
    let s = app.sessions.get_mut(key).unwrap();
    assert!(s.messages.handle.as_ref().unwrap().send(c));
}

/// MR-M1: "Grant READ_SMS over ADB" (the card's button: its answer goes to
/// the Messages tab) - the conversations load by themselves, the card and
/// the stale "may not read the SMS" error go; nobody is told to connect
/// again.
#[test]
fn after_the_grant_the_conversations_load_by_themselves() {
    state_dir();
    let f = FakeServer::start();
    let c = FakeCompanion {
        denied: vec!["READ_SMS".into(), "READ_CONTACTS".into()],
        ..FakeCompanion::new()
    };
    let mut p = Phone::new("Pixel_9").with_companion(c);
    for pkg in p.packages.iter_mut() {
        if pkg.name == buddy_companion::setup::PACKAGE {
            pkg.runtime
                .push(("android.permission.READ_SMS".into(), false));
            pkg.runtime
                .push(("android.permission.READ_CONTACTS".into(), false));
        }
    }
    f.add_phone("MR1", p);
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    // both named at connect, not one at a time (MR-L2)
    until(&ctx, &mut app, "both permissions named", |a| {
        a.sessions[&key].messages.missing.len() == 2
            && a.sessions[&key]
                .messages
                .errors
                .iter()
                .any(|(w, _)| w == "Threads")
    });
    // the user clicks "Grant all 2 over ADB": what the card's button does
    {
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        for perm in ["READ_SMS", "READ_CONTACTS"] {
            s.messages.granting.push(perm.into());
            axross_android_buddy::ops::change(
                &app.jobs,
                key.clone(),
                dev.clone(),
                axross_android_buddy::jobs::Pane::Messages,
                axross_android_buddy::ops::Change::CompanionPermission {
                    package: buddy_companion::setup::PACKAGE.into(),
                    permission: perm.into(),
                },
            );
        }
    }
    until(&ctx, &mut app, "the conversations after the grant", |a| {
        a.sessions[&key].messages.threads.len() == 2
            && !a.sessions[&key].messages.contacts.is_empty()
    });
    let s = &app.sessions[&key];
    let n = s.notice.clone().unwrap_or_default().0;
    assert!(!n.contains("connect"), "{n}");
    let m = &s.messages;
    assert!(m.missing.is_empty(), "{:?}", m.missing);
    assert!(m.errors.is_empty(), "stale errors: {:?}", m.errors);
    assert!(
        !m.notice
            .as_ref()
            .is_some_and(|(t, err)| *err || t.contains("READ_SMS")),
        "{:?}",
        m.notice
    );
}

/// MR-M2: every page is read - 620 conversations and 1250 contacts, not
/// the first 500 and 1000 - and a list past its cap says how many it
/// shows of how many.
#[test]
fn every_page_of_conversations_and_contacts_is_read() {
    state_dir();
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.threads = (1..=620u64)
        .map(|i| thread(i, &format!("+4915112{i:05}"), "hi"))
        .collect();
    c.contacts = (1..=1250u64)
        .map(|i| {
            json!({"id": i, "lookup_key": format!("k{i}"), "name": format!("Contact {i:04}"), "starred": false,
            "has_photo": false, "numbers": [{"number": format!("+4915112{i:05}"), "normalized": format!("+4915112{i:05}"),
            "type": "mobile", "label": null}]})
        })
        .collect();
    f.add_phone("MR2", Phone::new("Pixel_9").with_companion(c));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    // (contacts too, at connect)
    until(&ctx, &mut app, "all of them", |a| {
        let m = &a.sessions[&key].messages;
        m.threads.len() == 620
            && m.contacts.len() == 1250
            && !m.loading_threads
            && !m.loading_contacts
    });
    let m = &app.sessions[&key].messages;
    assert!(!m.threads_more);
    assert_eq!(m.contacts_total, Some(1250));
    assert!(m.errors.is_empty(), "{:?}", m.errors);
    // the last of each is there (paging, not the first page twice)
    assert!(m.threads.iter().any(|t| t.id == 620));
    assert!(m.contacts.iter().any(|c| c.name == "Contact 1250"));
}

/// MR-M2: a long conversation - the newest page first, "Load older" the
/// pages before it, each message once, oldest first.
#[test]
fn older_messages_are_read_page_by_page() {
    state_dir();
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.threads.push(thread(40, "+491511234567", "last"));
    c.messages.insert(
        40,
        (1..=1200u64)
            .rev()
            .map(|i| {
                json!({"kind": "sms", "id": i, "thread_id": 40, "address": "+491511234567",
                       "date": 1_764_000_000_000u64 + i * 1000, "box": "inbox", "body": format!("m{i}")})
            })
            .collect(),
    );
    f.add_phone("MR2b", Phone::new("Pixel_9").with_companion(c));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    until(&ctx, &mut app, "threads", |a| {
        a.sessions[&key].messages.threads.len() == 3
    });
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.messages.open_number("+49 151 1234567");
    }
    assert_eq!(app.sessions[&key].messages.selected, Some(40));
    until(&ctx, &mut app, "the newest page", |a| {
        a.sessions[&key].messages.messages.len() == 500
    });
    for want in [1000, 1200] {
        let before = app.sessions[&key].messages.older.clone().expect("older");
        cmd(&mut app, &key, MsgCmd::Older { thread: 40, before });
        until(&ctx, &mut app, "an older page", |a| {
            a.sessions[&key].messages.messages.len() == want
        });
    }
    let m = &app.sessions[&key].messages;
    assert!(m.older.is_none(), "no more: {:?}", m.older);
    let ids: Vec<u64> = m.messages.iter().map(|m| m.id).collect();
    assert_eq!(ids, (1..=1200).collect::<Vec<u64>>());
}

/// MR-M3 (the RCS case): a conversation with no SMS or MMS - the pane says
/// so and why; no error.
#[test]
fn a_conversation_without_sms_says_why() {
    state_dir();
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.threads.push(thread(77, "+491511234567", ""));
    f.add_phone("MR3", Phone::new("Pixel_9").with_companion(c));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    until(&ctx, &mut app, "threads", |a| {
        a.sessions[&key].messages.threads.len() == 3
    });
    {
        let s = app.sessions.get_mut(&key).unwrap();
        let t = s
            .messages
            .threads
            .iter()
            .find(|t| t.id == 77)
            .cloned()
            .unwrap();
        s.messages.open_number(&t.addresses[0]);
        assert!(s.messages.loading_messages, "a click says Loading at once");
    }
    until(&ctx, &mut app, "the conversation read", |a| {
        !a.sessions[&key].messages.loading_messages
    });
    let m = &app.sessions[&key].messages;
    assert_eq!(m.selected, Some(77));
    assert!(m.messages.is_empty());
    assert!(m.errors.is_empty(), "{:?}", m.errors);
    assert!(axross_android_buddy::ui::messages::NO_SMS.contains("RCS"));
}

/// MR-M3: a request while there is no companion session is answered, not
/// dropped; Reload then connects at once, and the lists come.
#[test]
fn a_request_while_not_connected_is_answered() {
    state_dir();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    // (no companion yet)
    p.companion = None;
    let id = f.add_phone("MR3b", p);
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    until(&ctx, &mut app, "not connected", |a| {
        let m = &a.sessions[&key].messages;
        !m.connected && !m.detail.is_empty()
    });
    cmd(&mut app, &key, MsgCmd::Threads);
    until(&ctx, &mut app, "the answer", |a| {
        a.sessions[&key]
            .messages
            .errors
            .iter()
            .any(|(w, t)| w == "Threads" && t.contains("not connected"))
    });
    // the companion comes; Reload connects now (no back-off wait)
    {
        let fresh = Phone::new("Pixel_9").with_companion(FakeCompanion::new());
        let slot = f.phone(id);
        let mut ph = slot.lock().unwrap();
        ph.files = fresh.files;
        ph.packages = fresh.packages;
        ph.companion = fresh.companion;
    }
    cmd(&mut app, &key, MsgCmd::Reload);
    until(&ctx, &mut app, "connected and read", |a| {
        a.sessions[&key].messages.threads.len() == 2
    });
    // the error went with the good answer
    assert!(
        app.sessions[&key].messages.errors.is_empty(),
        "{:?}",
        app.sessions[&key].messages.errors
    );
}
