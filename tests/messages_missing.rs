//! "Not all messages are shown" (2026-12-04): the Messages tab against a
//! fake companion that reads Android's store as the real one does - the
//! provider's restricted views and SIM filter, MessageOrder's paging with
//! its ties, orphaned messages (crates/buddy-fake/src/telephony.rs) - and
//! what this release adds: messages.stats ("why are messages missing"),
//! orphan threads, the chat copy, and Google Messages' database through
//! root. A companion of revision 4 (0.2.1) is the "before".
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::messages::{MsgCmd, Part};
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::messages::Source;
use buddy_adb::{Adb, Server};
use buddy_fake::telephony::{FakeTelephony, Mms, Sms, ThreadRow};
use buddy_fake::{FakeCompanion, FakeServer, Node, Phone};
use serde_json::json;

fn state_dir() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let base = buddy_fake::scratch::shared(format!("msgmissing-{}", std::process::id()));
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
    // (the root read runs on a job of its own: a frame never waits for it)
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
            t.elapsed() < Duration::from_secs(40),
            "not within 40 s: {what}"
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

fn cmd(app: &mut App, key: &DeviceKey, c: MsgCmd) {
    let s = app.sessions.get_mut(key).unwrap();
    assert!(s.messages.handle.as_ref().unwrap().send(c));
}

const T: i64 = 1_764_150_000;
const ADA: &str = "+15555550101";

fn sms(id: u64, thread: Option<u64>, date_ms: i64, kind: u8) -> Sms {
    Sms {
        id,
        thread_id: thread,
        address: ADA.into(),
        date: date_ms,
        kind,
        body: format!("sms {id}"),
        sub_id: 1,
    }
}

fn mms(id: u64, thread: u64, date_s: i64, msg_box: u8, m_type: u32) -> Mms {
    Mms {
        id,
        thread_id: Some(thread),
        address: ADA.into(),
        date: date_s,
        msg_box,
        m_type,
        text: format!("mms {id}"),
        sub_id: 1,
    }
}

fn row(id: u64, date: i64) -> ThreadRow {
    ThreadRow {
        id,
        date,
        addresses: vec![ADA.into()],
    }
}

fn companion(t: FakeTelephony, revision: u64) -> FakeCompanion {
    FakeCompanion {
        revision,
        telephony: Some(t),
        ..FakeCompanion::new()
    }
}

/// Every message of a long conversation, with ties everywhere (SMS of one
/// millisecond, MMS of one second, an SMS at the very millisecond an MMS's
/// second starts), comes once through "Load older messages" - the
/// companion's cursor and buddy's merge of pages agree.
#[test]
fn every_message_comes_once_through_load_older_with_ties() {
    state_dir();
    let mut t = FakeTelephony::default();
    t.threads.push(row(1, T * 1000));
    let mut want = 0;
    for i in 1..=1300u64 {
        let sec = T - (i as i64 % 7);
        if i % 3 == 0 {
            t.mms
                .push(mms(i, 1, sec, if i % 2 == 0 { 1 } else { 2 }, 132));
        } else {
            t.sms
                .push(sms(i, Some(1), sec * 1000 + [0, 0, 500][i as usize % 3], 1));
        }
        want += 1;
    }
    let f = FakeServer::start();
    f.add_phone(
        "TIES",
        Phone::new("Pixel_9").with_companion(companion(t, 5)),
    );
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    until(&ctx, &mut app, "the conversation", |a| {
        a.sessions[&key].messages.threads.len() == 1
    });
    {
        let m = &mut app.sessions.get_mut(&key).unwrap().messages;
        m.selected = Some(1);
    }
    cmd(&mut app, &key, MsgCmd::Messages(1));
    until(&ctx, &mut app, "the newest page", |a| {
        a.sessions[&key].messages.messages.len() == 500
    });
    while let Some(before) = app.sessions[&key].messages.older.clone() {
        let n = app.sessions[&key].messages.messages.len();
        cmd(&mut app, &key, MsgCmd::Older { thread: 1, before });
        until(&ctx, &mut app, "an older page", |a| {
            a.sessions[&key].messages.messages.len() > n
        });
    }
    let m = &app.sessions[&key].messages.messages;
    assert_eq!(m.len(), want);
    let mut ids: Vec<(String, u64)> = m.iter().map(|x| (x.kind.clone(), x.id)).collect();
    // oldest first, in the protocol's order
    assert!(m.windows(2).all(|w| {
        axross_android_buddy::messages::Before::of(&w[0]).key()
            < axross_android_buddy::messages::Before::of(&w[1]).key()
    }));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), want, "a message twice");
    let _ = Part::Older;
}

/// Messages whose thread_id names no thread (an app wrote its own; the
/// provider keeps a given one) were never shown: with revision 5 they come
/// as conversations of their own. With 0.2.1 (revision 4): missing - the
/// bug, as it was.
#[test]
fn orphaned_messages_get_a_conversation_of_their_own() {
    state_dir();
    for (revision, shown) in [(4u64, 1usize), (5, 2)] {
        let mut t = FakeTelephony::default();
        t.threads.push(row(1, T * 1000));
        t.sms.push(sms(1, Some(1), T * 1000, 1));
        // thread 77 is not in the threads table
        t.sms.push(sms(2, Some(77), T * 1000 - 5, 1));
        t.sms.push(sms(3, Some(77), T * 1000 - 9, 2));
        let f = FakeServer::start();
        f.add_phone(
            "ORPH",
            Phone::new("Pixel_9").with_companion(companion(t, revision)),
        );
        let ctx = egui::Context::default();
        let (mut app, key) = opened(&f, &ctx);
        messages_tab(&mut app, &key);
        until(&ctx, &mut app, "the conversations", |a| {
            let m = &a.sessions[&key].messages;
            !m.threads.is_empty() && !m.loading_threads
        });
        assert_eq!(
            app.sessions[&key].messages.threads.len(),
            shown,
            "revision {revision}"
        );
        if revision >= 5 {
            {
                let m = &mut app.sessions.get_mut(&key).unwrap().messages;
                m.selected = Some(77);
            }
            cmd(&mut app, &key, MsgCmd::Messages(77));
            until(&ctx, &mut app, "the orphans' messages", |a| {
                a.sessions[&key].messages.messages.len() == 2
            });
        }
    }
}

/// What the restricted views hide (a failed SMS, an MMS not downloaded
/// yet) is counted and said; an MMS delivery report is no message; a
/// conversation with nothing in the store on a phone whose SMS app is
/// Google Messages is "RCS likely" - the card opens by itself.
#[test]
fn what_cannot_be_read_is_counted_and_said() {
    state_dir();
    let mut t = FakeTelephony::default();
    t.threads.push(row(1, T * 1000));
    // an RCS chat: in the threads table, nothing in the store
    t.threads.push(row(2, T * 1000 - 1));
    t.sms.push(sms(1, Some(1), T * 1000 - 3000, 1));
    t.sms.push(sms(2, Some(1), T * 1000 - 2000, 2));
    t.sms.push(sms(3, Some(1), T * 1000 - 1000, 5));
    t.mms.push(mms(4, 1, T - 4, 1, 130));
    t.mms.push(mms(5, 1, T - 5, 1, 134));
    let f = FakeServer::start();
    f.add_phone(
        "STATS",
        Phone::new("Pixel_9").with_companion(companion(t, 5)),
    );
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    until(&ctx, &mut app, "the counts", |a| {
        a.sessions[&key].messages.stats.is_some()
    });
    let m = &app.sessions[&key].messages;
    let s = m.stats.as_ref().unwrap();
    assert_eq!(s.hidden, 2);
    assert!(s.rcs_likely());
    assert!(m.show_why, "RCS likely opens the card by itself");
    let e = s.explain(m.threads.len());
    let all = e.reasons.join("\n");
    assert!(all.contains("Not readable: 2 message(s)"), "{all}");
    assert!(all.contains("RCS likely"), "{all}");
    assert!(
        all.contains("1 MMS row(s) are delivery or read reports"),
        "{all}"
    );
    // the report is not listed (revision 5)
    {
        let m = &mut app.sessions.get_mut(&key).unwrap().messages;
        m.selected = Some(1);
    }
    cmd(&mut app, &key, MsgCmd::Messages(1));
    until(&ctx, &mut app, "the readable messages", |a| {
        a.sessions[&key].messages.messages.len() == 2
    });
}

/// An older companion has no counts: the tab says to update it, never a
/// silent nothing.
#[test]
fn an_older_companion_is_told_to_update_for_the_counts() {
    state_dir();
    let mut t = FakeTelephony::default();
    t.threads.push(row(1, T * 1000));
    let f = FakeServer::start();
    f.add_phone("OLD", Phone::new("Pixel_9").with_companion(companion(t, 4)));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    until(&ctx, &mut app, "the note", |a| {
        a.sessions[&key].messages.stats_error.is_some()
    });
    let e = app.sessions[&key].messages.stats_error.clone().unwrap();
    assert!(e.contains("update it (0.3.0 or later)"), "{e}");
}

/// The chat copy: off - the tab says how to turn it on (and can open the
/// switch); on - its messages as conversations, the phone's own on the
/// right.
#[test]
fn the_chat_copy_shows_the_kept_chats() {
    state_dir();
    let conv = "0123456789abcdef0123456789abcdef";
    let mut c = companion(FakeTelephony::default(), 5);
    c.chats = vec![
        json!({"id": 2, "app": "com.google.android.apps.messaging", "conversation": conv, "title": "Ada",
               "sender": null, "text": "see you", "when": T * 1000 + 2, "group": false}),
        json!({"id": 1, "app": "com.google.android.apps.messaging", "conversation": conv, "title": "Ada",
               "sender": "Ada", "text": "hi (RCS)", "when": T * 1000 + 1, "group": false}),
    ];
    let f = FakeServer::start();
    let id = f.add_phone("CHAT", Phone::new("Pixel_9").with_companion(c));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    until(&ctx, &mut app, "connected", |a| {
        a.sessions[&key].messages.connected
    });
    app.sessions
        .get_mut(&key)
        .unwrap()
        .messages
        .set_source(Source::ChatCopy);
    until(&ctx, &mut app, "the switch's note", |a| {
        a.sessions[&key].messages.chats_error.is_some()
    });
    let e = app.sessions[&key].messages.chats_error.clone().unwrap();
    assert!(e.contains("is off on the phone"), "{e}");
    // the user turns it on on the phone
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("chat_copy", true);
    app.sessions
        .get_mut(&key)
        .unwrap()
        .messages
        .set_source(Source::ChatCopy);
    until(&ctx, &mut app, "the kept chats", |a| {
        a.sessions[&key].messages.src_threads.len() == 1
    });
    let m = &app.sessions[&key].messages;
    assert_eq!(m.src_threads[0].title, "Ada");
    assert_eq!(m.chats.len(), 2);
    assert!(m.chats_error.is_none());
}

fn rooted_phone_with_google_messages() -> Phone {
    let data = |n: &str| {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("crates/buddy-messages/tests/data")
                .join(n),
        )
        .unwrap()
    };
    let mut p = Phone::new("Pixel_9").with_companion(companion(FakeTelephony::default(), 5));
    p.su = true;
    for d in [
        "/data",
        "/data/data",
        "/data/data/com.google.android.apps.messaging",
        "/data/data/com.google.android.apps.messaging/databases",
    ] {
        p.files
            .entry(d.as_bytes().to_vec())
            .or_insert_with(Node::dir);
    }
    let db = axross_android_buddy::rcs::DB_DIR;
    p.files.insert(
        format!("{db}/bugle_db").into_bytes(),
        Node::file(&data("bugle_synthetic.db")),
    );
    p.files.insert(
        format!("{db}/bugle_db-wal").into_bytes(),
        Node::file(&data("bugle_synthetic.db-wal")),
    );
    p
}

/// Root: Google Messages' database is copied by su (only read: cp),
/// pulled, read, and its copy deleted on the phone and here; the RCS chats
/// are shown with the SMS and MMS, read-only.
#[test]
fn root_reads_google_messages_and_leaves_no_copy() {
    state_dir();
    let f = FakeServer::start();
    let id = f.add_phone("ROOT", rooted_phone_with_google_messages());
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    // (the user said yes to the question: what its button sends)
    cmd(&mut app, &key, MsgCmd::ReadRcs);
    until(&ctx, &mut app, "Google Messages' database", |a| {
        let m = &a.sessions[&key].messages;
        m.rcs.is_some() || m.rcs_error.is_some()
    });
    let m = &app.sessions[&key].messages;
    assert_eq!(m.rcs_error, None);
    assert_eq!(m.source, Source::Root);
    assert_eq!(m.src_threads.len(), 3);
    let b = m.rcs.as_ref().unwrap();
    assert_eq!(b.counts.rcs, 406);
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        // the copy's folder is gone; Google Messages' files are as they were
        assert!(
            !p.files
                .keys()
                .any(|k| String::from_utf8_lossy(k).contains("axross-rcs-")),
            "a copy was left on the phone"
        );
        assert!(
            p.files
                .contains_key(format!("{}/bugle_db", axross_android_buddy::rcs::DB_DIR).as_bytes())
        );
        assert_eq!(p.su_scripts.len(), 1);
        assert!(p.su_scripts[0].starts_with("umask 077 && mkdir /data/local/tmp/axross-rcs-"));
    }
    let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("axross-rcs-"))
        .collect();
    assert!(left.is_empty(), "a copy was left here: {left:?}");
}

/// No root: said, with the way without it (the chat copy); nothing copied.
#[test]
fn without_root_it_says_so() {
    state_dir();
    let mut p = rooted_phone_with_google_messages();
    p.su = false;
    let f = FakeServer::start();
    let id = f.add_phone("NOROOT", p);
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx);
    messages_tab(&mut app, &key);
    cmd(&mut app, &key, MsgCmd::ReadRcs);
    until(&ctx, &mut app, "the answer", |a| {
        a.sessions[&key].messages.rcs_error.is_some()
    });
    let e = app.sessions[&key].messages.rcs_error.clone().unwrap();
    assert!(e.contains("gives no root"), "{e}");
    assert!(e.contains("chat copy"), "{e}");
    assert!(f.phone(id).lock().unwrap().su_scripts.is_empty());
}
