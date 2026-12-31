//! The local cache in the program (docs/CACHE.md), against the fake phone
//! and its fake companion: a second run shows the conversations from the
//! cache and reads no message again (the companion's requests counted);
//! one new message reads one short page; privacy mode reads and writes
//! nothing; without the companion the tab shows the kept lists, marked
//! "From cache"; the call log; clear from the Settings page.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::messages::MsgCmd;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_cache::Cache;
use buddy_cache::keyring::Memory;
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use serde_json::{Value, json};

const NAME: &str = "Quentin Zarathustra";
const NUMBER: &str = "+15557654321";
const SECRET: &str = "marmalade-at-the-lighthouse";
const ANDROID_ID: &str = "a1b2c3d4e5f60718";

fn state_dir() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let base = buddy_fake::scratch::shared(format!("cacheapp-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&base);
        // SAFETY: set once, before any worker of this binary reads it
        unsafe { std::env::set_var("BUDDY_STATE_DIR", &base) };
        base
    })
    .clone()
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
    // (the cache is read on the worker: a frame never waits for it)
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

fn msg(id: u64, date: u64, thread: u64, body: &str) -> Value {
    json!({"kind": "sms", "id": id, "date": date, "box": "inbox", "address": NUMBER,
           "body": body, "status": "complete", "thread_id": thread})
}

/// The companion's store and its conversation list, as Android counts.
fn set_store(c: &mut FakeCompanion, store: &BTreeMap<u64, Vec<Value>>) {
    c.messages.clear();
    let mut threads = Vec::new();
    for (t, msgs) in store {
        let mut m = msgs.clone();
        m.sort_by_key(|x| std::cmp::Reverse((x["date"].as_u64(), x["id"].as_u64())));
        let date = m.first().map(|x| x["date"].as_u64().unwrap()).unwrap_or(0);
        threads.push(
            json!({"id": t, "date": date, "message_count": m.len(), "unread_count": 0,
            "snippet": SECRET, "recipients": [{"address": NUMBER, "name": NAME}]}),
        );
        c.messages.insert(*t, m);
    }
    threads.sort_by_key(|t| std::cmp::Reverse(t["date"].as_u64()));
    c.threads = threads;
}

fn store() -> BTreeMap<u64, Vec<Value>> {
    let mut s = BTreeMap::new();
    for t in 1..=6u64 {
        s.insert(
            t,
            (0..30u64)
                .map(|i| msg(t * 1000 + i, 1_764_000_000_000 + t * 100_000 + i, t, SECRET))
                .collect::<Vec<_>>(),
        );
    }
    s
}

fn phone(companion: bool) -> Phone {
    let mut p = Phone::new("Pixel_9");
    p.android_id = ANDROID_ID.into();
    if companion {
        let mut c = FakeCompanion::new();
        set_store(&mut c, &store());
        c.contacts = vec![
            json!({"id": 1, "lookup_key": "k1", "name": NAME, "starred": false,
            "has_photo": false, "numbers": [{"number": NUMBER, "normalized": NUMBER, "type": "mobile", "label": null}]}),
        ];
        p = p.with_companion(c);
    }
    p
}

fn opened(f: &FakeServer, ctx: &egui::Context, cache: Cache, privacy: bool) -> (App, DeviceKey) {
    let settings = axross_android_buddy::settings::Settings {
        privacy,
        ..Default::default()
    };
    let mut app = App::with_settings(
        ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
        settings,
    );
    app.cache = cache;
    until(ctx, &mut app, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = app.selected.clone().unwrap();
    // (a frame: the pane is given the cache)
    frame(ctx, &mut app);
    let s = app.sessions.get_mut(&key).unwrap();
    s.tab = Tab::Messages;
    s.messages.allow_unpinned = true;
    let dev = s.device.clone().unwrap();
    s.messages.start(&app.jobs, &key, &dev);
    (app, key)
}

fn requests(f: &FakeServer, id: u64) -> Vec<(String, Value)> {
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .map(|c| c.requests.clone())
        .unwrap_or_default()
}

fn synced(a: &App, key: &DeviceKey) -> bool {
    let m = &a.sessions[key].messages;
    m.cache_view.as_ref().is_some_and(|v| {
        v.off.is_none() && !v.from_cache && v.progress.is_none() && v.synced_ms.is_some()
    }) && !m.loading_threads
        && !m.loading_contacts
}

fn cache_files(dir: &std::path::Path) -> Vec<u8> {
    let mut all = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        all.extend(std::fs::read(e.path()).unwrap_or_default());
    }
    all
}

fn has(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// The first run reads every conversation once and keeps it; the second
/// shows them from the cache and reads no message again - opening one
/// reads nothing either; one new message reads one short page.
#[test]
fn a_second_run_reads_only_what_is_new() {
    let dir = state_dir().join("second-run");
    let k = Memory::new();
    let f = FakeServer::start();
    let id = f.add_phone("CA1", phone(true));
    let ctx = egui::Context::default();
    {
        let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
        until(&ctx, &mut app, "the first sync", |a| {
            synced(a, &key) && a.sessions[&key].messages.threads.len() == 6
        });
        let r = requests(&f, id);
        let lists = r.iter().filter(|(m, _)| m == "messages.list").count();
        assert_eq!(lists, 6, "each conversation read once: {r:?}");
    }
    let bytes = cache_files(&dir);
    assert!(bytes.len() > 4096);
    for needle in [NAME, NUMBER, SECRET, "Pixel_9", "CA1"] {
        assert!(!has(&bytes, needle), "{needle:?} in the cache file");
    }
    // the second run: a new process (a new Cache over the same folder and keyring)
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .requests
        .clear();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "the second sync", |a| {
        synced(a, &key) && a.sessions[&key].messages.threads.len() == 6
    });
    let m = &app.sessions[&key].messages;
    assert_eq!(m.contacts.len(), 1);
    let r = requests(&f, id);
    assert!(
        !r.iter().any(|(m, _)| m == "messages.list"),
        "no message read again: {r:?}"
    );
    assert!(r.iter().any(|(m, _)| m == "threads.list"));
    // a conversation opened: from the cache, no read
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.messages.selected = Some(3);
        assert!(
            s.messages
                .handle
                .as_ref()
                .unwrap()
                .send(MsgCmd::Messages(3))
        );
    }
    until(&ctx, &mut app, "the conversation shown", |a| {
        a.sessions[&key].messages.messages.len() == 30
    });
    assert_eq!(app.sessions[&key].messages.messages[0].body, SECRET);
    assert!(
        !requests(&f, id).iter().any(|(m, _)| m == "messages.list"),
        "opened from the cache"
    );
    // one new message in conversation 3: one short page of it
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        let mut s = store();
        s.get_mut(&3)
            .unwrap()
            .push(msg(9999, 1_765_000_000_000, 3, "the new one"));
        set_store(c, &s);
        c.requests.clear();
    }
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    until(&ctx, &mut app, "the new message", |a| {
        a.sessions[&key]
            .messages
            .messages
            .last()
            .is_some_and(|m| m.body == "the new one")
    });
    until(&ctx, &mut app, "synced", |a| synced(a, &key));
    let r = requests(&f, id);
    let lists: Vec<&Value> = r
        .iter()
        .filter(|(m, _)| m == "messages.list")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(lists.len(), 1, "{r:?}");
    assert_eq!(lists[0]["thread_id"], 3);
    assert_eq!(lists[0]["limit"], json!(buddy_cache::sync::FIRST_PAGE));
    assert_eq!(app.sessions[&key].messages.messages.len(), 31);
}

/// Privacy mode: the keyring is not asked, no file is made; turned off,
/// the cache opens and fills; on again, it is left alone at once.
#[test]
fn privacy_mode_reads_and_writes_nothing() {
    let dir = state_dir().join("privacy");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("CA2", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), true);
    until(&ctx, &mut app, "the lists, live", |a| {
        let m = &a.sessions[&key].messages;
        m.threads.len() == 6 && !m.loading_threads && !m.loading_contacts
    });
    for _ in 0..20 {
        frame(&ctx, &mut app);
    }
    assert!(
        k.calls().is_empty(),
        "the keyring was asked: {:?}",
        k.calls()
    );
    assert!(cache_files(&dir).is_empty(), "a file was made");
    let v = app.sessions[&key].messages.cache_view.clone().unwrap();
    assert!(v.off.as_deref().unwrap().contains("privacy"), "{v:?}");
    // privacy off (the pane's strip): the cache opens and is filled
    app.sessions.get_mut(&key).unwrap().messages.privacy = false;
    until(&ctx, &mut app, "synced after privacy off", |a| {
        synced(a, &key)
    });
    assert!(!k.calls().is_empty());
    assert!(!cache_files(&dir).is_empty());
    // on again: off at once, said
    app.settings.privacy = true;
    until(&ctx, &mut app, "off again", |a| {
        a.sessions[&key]
            .messages
            .cache_view
            .as_ref()
            .and_then(|v| v.off.clone())
            .is_some_and(|o| o.contains("privacy"))
    });
    let calls = k.calls().len();
    let size = cache_files(&dir).len();
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    for _ in 0..60 {
        frame(&ctx, &mut app);
    }
    assert_eq!(k.calls().len(), calls, "the keyring asked in privacy mode");
    assert_eq!(cache_files(&dir).len(), size, "written in privacy mode");
}

/// Without the companion: the kept conversations are shown, marked "From
/// cache, last synced …" in the tab itself.
#[test]
fn without_the_companion_the_kept_lists_show_marked_from_cache() {
    let dir = state_dir().join("marker");
    let k = Memory::new();
    let ctx = egui::Context::default();
    {
        let f = FakeServer::start();
        f.add_phone("CA3", phone(true));
        let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
        until(&ctx, &mut app, "filled", |a| synced(a, &key));
    }
    // the same phone, its companion gone
    let f = FakeServer::start();
    f.add_phone("CA3", phone(false));
    let (app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    let mut h = egui_kittest::Harness::builder()
        .with_size([1300.0, 900.0])
        .build_ui_state(
            |ui, app: &mut App| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    let t = Instant::now();
    loop {
        h.run_steps(2);
        let m = &h.state().sessions[&key].messages;
        if m.threads.len() == 6 && m.cache_view.as_ref().is_some_and(|v| v.from_cache) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "the kept lists");
        std::thread::sleep(Duration::from_millis(20));
    }
    h.run_steps(2);
    use egui_kittest::kittest::Queryable as _;
    assert!(
        h.query_by_label_contains("From cache, last synced")
            .is_some(),
        "the marker is shown"
    );
    assert!(!h.state().sessions[&key].messages.connected);
}

/// The call log: a second read shows the kept calls at once and reads only
/// the new ones.
#[test]
fn the_call_log_is_kept() {
    let dir = state_dir().join("calls");
    let k = Memory::new();
    let f = FakeServer::start();
    let mut p = phone(true);
    {
        let c = p.companion.as_mut().unwrap();
        c.revision = 5;
        c.calls = Some(
            (1..=120u64)
                .rev()
                .map(|i| {
                    json!({"id": i, "number": NUMBER, "name": NAME, "type": "incoming", "date": 1_000 * i,
                           "duration": 5, "presentation": "allowed", "sim_slot": 0, "account": "a1", "video": false})
                })
                .collect(),
        );
    }
    let id = f.add_phone("CA4", p);
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    let read = |app: &mut App| {
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        let trust = buddy_companion::setup::Trust {
            allow_unpinned: true,
            allow_debug: false,
            accept: None,
        };
        s.backup.read_calls(&app.jobs, &key, &dev, trust, true);
    };
    read(&mut app);
    until(&ctx, &mut app, "the calls", |a| {
        a.sessions[&key].backup.calls_for_tests().is_some_and(|l| {
            l.calls.len() == 120 && l.via == axross_android_buddy::calllog::Via::Companion
        })
    });
    let first = requests(&f, id)
        .iter()
        .filter(|(m, _)| m == "calls.list")
        .count();
    assert!(first >= 1);
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .requests
        .clear();
    read(&mut app);
    until(&ctx, &mut app, "read again", |a| {
        a.sessions[&key]
            .backup
            .calls_for_tests()
            .is_some_and(|l| l.via == axross_android_buddy::calllog::Via::Companion)
            && !a.sessions[&key].backup.calls_reading()
    });
    let again: Vec<Value> = requests(&f, id)
        .into_iter()
        .filter(|(m, _)| m == "calls.list")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(again.len(), 1, "one short page: {again:?}");
    assert_eq!(again[0]["limit"], json!(buddy_cache::sync::FIRST_PAGE));
    assert!(!has(&cache_files(&dir), NUMBER));
}

/// Settings → Clear every phone's cache: the files and the keys go.
#[test]
fn clear_from_the_settings_page() {
    let dir = state_dir().join("clear");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("CA5", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    assert_eq!(k.accounts().len(), 1);
    axross_android_buddy::cache::clear(
        &app.jobs,
        &app.cache,
        axross_android_buddy::cache::Clear::All,
    );
    until(&ctx, &mut app, "cleared", |a| {
        a.cache_panel
            .note
            .as_ref()
            .is_some_and(|(t, err)| !err && t.contains("deleted"))
    });
    assert!(k.accounts().is_empty(), "the keys are gone");
    assert!(
        std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0) == 0,
        "the files are gone"
    );
    // the worker says so; Reload fills it again (the cache is on)
    until(&ctx, &mut app, "the worker knows", |a| {
        let m = &a.sessions[&key].messages;
        // (it notices at its next use: a Reload)
        m.cache_view.is_some()
    });
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    until(&ctx, &mut app, "filled again", |a| {
        synced(a, &key) && k.accounts().len() == 1
    });
    let _ = Arc::clone(&k);
}

/// The strip's words: from the cache with its time, the progress, off and
/// why (nothing while it is only not open yet).
#[test]
fn the_cache_strip_says_what_is_shown() {
    use axross_android_buddy::messages::CacheView;
    use axross_android_buddy::ui::messages::cache_text;
    let clock = |_| "2026-12-09 14:02".to_owned();
    let v = CacheView {
        from_cache: true,
        synced_ms: Some(1),
        progress: Some((3, 40)),
        ..Default::default()
    };
    assert_eq!(
        cache_text(&v, clock),
        "From cache, last synced 2026-12-09 14:02 · syncing 3 of 40 conversations"
    );
    let v = CacheView {
        synced_ms: Some(1),
        ..Default::default()
    };
    assert_eq!(
        cache_text(&v, clock),
        "Cached · last synced 2026-12-09 14:02"
    );
    let v = CacheView {
        from_cache: true,
        ..Default::default()
    };
    assert_eq!(cache_text(&v, clock), "From cache, not synced yet");
    let v = CacheView {
        off: Some("no keyring: no Secret Service on the session bus".into()),
        ..Default::default()
    };
    assert_eq!(
        cache_text(&v, clock),
        "Not cached: no keyring: no Secret Service on the session bus"
    );
    let v = CacheView {
        off: Some("not open yet".into()),
        ..Default::default()
    };
    assert_eq!(cache_text(&v, clock), "");
}

// ---- review cache-030: the reviewer's repros (they fail on cd9c6d0) and
// the fixes' own tests ----

fn changed(f: &FakeServer, id: u64, edit: impl FnOnce(&mut BTreeMap<u64, Vec<Value>>)) {
    let p = f.phone(id);
    let mut p = p.lock().unwrap();
    let c = p.companion.as_mut().unwrap();
    let mut s = store();
    edit(&mut s);
    set_store(c, &s);
    c.requests.clear();
    let fr = buddy_fake::companion::json_frame(&json!({"event": "messages.changed", "data": {}}));
    for tx in c.hub.lock().unwrap().iter() {
        let _ = tx.try_send(fr.clone());
    }
}

/// H1: privacy mode turned on in Settings while the phone's Messages tab
/// is not shown; a message arrives (messages.changed): the cache is not
/// written, not read, the keyring not asked.
#[test]
fn review_privacy_on_in_settings_while_the_tab_is_not_shown() {
    let dir = state_dir().join("review-hidden");
    let k = Memory::new();
    let f = FakeServer::start();
    let id = f.add_phone("CR1", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    for _ in 0..50 {
        frame(&ctx, &mut app);
    }
    // the Settings page, privacy mode on there
    app.appearance.settings_open = true;
    app.settings.privacy = true;
    for _ in 0..30 {
        frame(&ctx, &mut app);
    }
    let before = cache_files(&dir);
    let calls = k.calls().len();
    changed(&f, id, |s| {
        s.get_mut(&3)
            .unwrap()
            .push(msg(9999, 1_765_000_000_000, 3, "arrived in privacy mode"));
    });
    for _ in 0..300 {
        frame(&ctx, &mut app);
    }
    assert_eq!(
        before,
        cache_files(&dir),
        "the cache was written in privacy mode"
    );
    assert_eq!(
        k.calls().len(),
        calls,
        "the keyring was asked in privacy mode"
    );
    let v = app.sessions[&key].messages.cache_view.clone().unwrap();
    assert!(v.off.as_deref().unwrap_or("").contains("privacy"), "{v:?}");
    // Clear in privacy mode: deleted, and nothing made again - no key, no file
    axross_android_buddy::cache::clear(
        &app.jobs,
        &app.cache,
        axross_android_buddy::cache::Clear::All,
    );
    until(&ctx, &mut app, "cleared", |a| a.cache_panel.note.is_some());
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    for _ in 0..300 {
        frame(&ctx, &mut app);
    }
    assert!(k.accounts().is_empty(), "a new key in privacy mode");
    assert!(cache_files(&dir).is_empty(), "a new file in privacy mode");
}

/// H1: a second phone, not selected, whose worker runs: privacy mode
/// stops its cache too.
#[test]
fn privacy_stops_every_phones_cache() {
    let dir = state_dir().join("review-two");
    let k = Memory::new();
    let f = FakeServer::start();
    let mut p2 = phone(true);
    p2.android_id = "0011223344556677".into();
    let id1 = f.add_phone("CR6", phone(true));
    let id2 = f.add_phone("CR7", p2);
    let ctx = egui::Context::default();
    let mut app = App::with_settings(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
        Default::default(),
    );
    app.cache = Cache::new(dir.clone(), k.clone());
    until(&ctx, &mut app, "two listed", |a| a.devices.len() == 2);
    let keys: Vec<DeviceKey> = [("CR6", id1), ("CR7", id2)]
        .iter()
        .map(|(s, i)| DeviceKey {
            serial: (*s).into(),
            transport_id: Some(*i),
        })
        .collect();
    for k in &keys {
        app.selected = Some(k.clone());
        until(&ctx, &mut app, "opened", |a| {
            a.sessions.get(k).is_some_and(|s| s.device.is_some())
        });
        frame(&ctx, &mut app);
        let s = app.sessions.get_mut(k).unwrap();
        s.tab = Tab::Messages;
        s.messages.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.messages.start(&app.jobs, k, &dev);
    }
    let (key, other) = (keys[0].clone(), keys[1].clone());
    // (the first one shown; the second's worker runs unseen)
    app.selected = Some(key.clone());
    until(&ctx, &mut app, "both filled", |a| {
        synced(a, &key) && synced(a, &other)
    });
    app.settings.privacy = true;
    for _ in 0..30 {
        frame(&ctx, &mut app);
    }
    let before = cache_files(&dir);
    changed(&f, id2, |s| {
        s.get_mut(&2)
            .unwrap()
            .push(msg(8888, 1_765_000_000_000, 2, "x"));
    });
    for _ in 0..300 {
        frame(&ctx, &mut app);
    }
    assert_eq!(
        before,
        cache_files(&dir),
        "the other phone's cache written in privacy mode"
    );
}

/// M1: Settings → Privacy and messages in privacy mode: the phones are
/// listed by their files; the keyring is not asked, no label read.
#[test]
fn review_settings_page_in_privacy_mode_asks_the_keyring() {
    let dir = state_dir().join("review-settings");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("CR2", phone(true));
    let ctx = egui::Context::default();
    {
        let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
        until(&ctx, &mut app, "filled", |a| synced(a, &key));
    }
    // a new run, privacy mode on from the start
    let (mut app, _key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), true);
    for _ in 0..20 {
        frame(&ctx, &mut app);
    }
    let calls = k.calls().len();
    app.appearance.settings_open = true;
    app.appearance.section = axross_android_buddy::ui::appearance::Section::Messages;
    until(&ctx, &mut app, "listed", |a| a.cache_panel.list.is_some());
    assert_eq!(
        k.calls().len(),
        calls,
        "the keyring was asked in privacy mode: {:?}",
        &k.calls()[calls..]
    );
    let l = app.cache_panel.list.clone().unwrap();
    assert_eq!(l.len(), 1);
    assert!(l[0].label.is_none(), "a label read in privacy mode");
}

fn open_three(app: &mut App, ctx: &egui::Context, key: &DeviceKey) {
    {
        let s = app.sessions.get_mut(key).unwrap();
        s.messages.selected = Some(3);
        assert!(
            s.messages
                .handle
                .as_ref()
                .unwrap()
                .send(MsgCmd::Messages(3))
        );
    }
    until(ctx, app, "shown", |a| {
        a.sessions[key].messages.messages.len() == 30
    });
    for _ in 0..50 {
        frame(ctx, app);
    }
}

/// M2: a status change in the open conversation (date and count as they
/// were) is shown after the phone's messages.changed - one short page read.
#[test]
fn review_status_change_of_the_open_conversation() {
    for with_cache in [true, false] {
        let dir = state_dir().join(format!("review-status-{with_cache}"));
        let k = Memory::new();
        let f = FakeServer::start();
        let id = f.add_phone("CR3", phone(true));
        let ctx = egui::Context::default();
        let cache = if with_cache {
            Cache::new(dir.clone(), k.clone())
        } else {
            axross_android_buddy::cache::none()
        };
        let (mut app, key) = opened(&f, &ctx, cache, false);
        until(&ctx, &mut app, "listed", |a| {
            a.sessions[&key].messages.threads.len() == 6 && (!with_cache || synced(a, &key))
        });
        open_three(&mut app, &ctx, &key);
        changed(&f, id, |s| {
            for m in s.get_mut(&3).unwrap().iter_mut() {
                m["status"] = json!("failed");
            }
        });
        until(&ctx, &mut app, "the new status", |a| {
            let m = &a.sessions[&key].messages.messages;
            m.len() == 30 && m.iter().rev().take(3).all(|m| m.status == "failed")
        });
        if with_cache {
            let lists: Vec<Value> = requests(&f, id)
                .into_iter()
                .filter(|(m, _)| m == "messages.list")
                .map(|(_, p)| p)
                .collect();
            assert_eq!(lists.len(), 1, "{lists:?}");
            assert_eq!(lists[0]["limit"], json!(buddy_cache::sync::FIRST_PAGE));
        }
    }
}

/// M4: a conversation whose read fails is not "synced now": it stays
/// marked, the strip says so, and opening it reads it from the phone.
#[test]
fn a_failed_read_is_never_shown_as_synced() {
    let dir = state_dir().join("stale");
    let k = Memory::new();
    let f = FakeServer::start();
    let id = f.add_phone("CR5", phone(true));
    let ctx = egui::Context::default();
    {
        let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
        until(&ctx, &mut app, "filled", |a| synced(a, &key));
    }
    // a new message in conversation 4, whose read now fails
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        let mut s = store();
        s.get_mut(&4)
            .unwrap()
            .push(msg(7777, 1_765_100_000_000, 4, "new"));
        set_store(c, &s);
        c.fail_threads = vec![4];
    }
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "the sync pass done", |a| {
        a.sessions[&key]
            .messages
            .cache_view
            .as_ref()
            .is_some_and(|v| v.progress.is_none() && v.stale == [4])
    });
    let v = app.sessions[&key].messages.cache_view.clone().unwrap();
    assert!(v.from_cache, "still marked as from the cache: {v:?}");
    let text = axross_android_buddy::ui::messages::cache_text(&v, |_| "T".into());
    assert!(text.contains("1 conversation not synced"), "{text}");
    // the read works again: the next Reload brings it, the mark goes
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .fail_threads
        .clear();
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    until(&ctx, &mut app, "synced", |a| {
        synced(a, &key)
            && a.sessions[&key]
                .messages
                .cache_view
                .as_ref()
                .is_some_and(|v| v.stale.is_empty())
    });
}

/// Q7: Forget of a connected phone is not undone by its next sync.
#[test]
fn forget_of_a_connected_phone_holds() {
    let dir = state_dir().join("forget");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("CR8", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    let id = app.sessions[&key]
        .messages
        .cache_view
        .clone()
        .unwrap()
        .id
        .unwrap();
    axross_android_buddy::cache::forget(&app.jobs, &app.cache, id);
    until(&ctx, &mut app, "forgotten", |a| {
        a.cache_panel.note.is_some()
    });
    assert!(k.accounts().is_empty());
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    until(&ctx, &mut app, "listed again", |a| {
        !a.sessions[&key].messages.loading_threads
    });
    for _ in 0..200 {
        frame(&ctx, &mut app);
    }
    assert!(k.accounts().is_empty(), "made again after Forget");
    let dbs = std::fs::read_dir(&dir)
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().ends_with(".db"))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(dbs, 0, "a file made again after Forget");
}

/// H1: the call log read while privacy mode is on writes nothing.
#[test]
fn the_call_log_in_privacy_mode_is_not_kept() {
    let dir = state_dir().join("calls-privacy");
    let k = Memory::new();
    let f = FakeServer::start();
    let mut p = phone(true);
    {
        let c = p.companion.as_mut().unwrap();
        c.revision = 5;
        c.calls = Some(
            (1..=20u64)
                .rev()
                .map(|i| json!({"id": i, "number": NUMBER, "name": NAME, "type": "incoming", "date": 1_000 * i,
                               "duration": 5, "presentation": "allowed", "sim_slot": 0, "account": "a1", "video": false}))
                .collect(),
        );
    }
    f.add_phone("CR9", p);
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), true);
    for _ in 0..10 {
        frame(&ctx, &mut app);
    }
    {
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        let trust = buddy_companion::setup::Trust {
            allow_unpinned: true,
            allow_debug: false,
            accept: None,
        };
        s.backup.read_calls(&app.jobs, &key, &dev, trust, true);
    }
    until(&ctx, &mut app, "the calls", |a| {
        a.sessions[&key]
            .backup
            .calls_for_tests()
            .is_some_and(|l| l.calls.len() == 20)
    });
    assert!(
        k.calls().is_empty(),
        "the keyring was asked: {:?}",
        k.calls()
    );
    assert!(
        cache_files(&dir).is_empty(),
        "the call log kept in privacy mode"
    );
}

// ---- confirmation review of cache-030: its repros (they fail on
// b228b6a) and the app-side mutation survivors' tests ----

/// A frame in which privacy mode is switched on during the UI pass (as
/// the Settings switch, a pane's switch or the palette do).
fn frame_toggling(ctx: &egui::Context, app: &mut App) {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1300.0, 900.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.settings.privacy = true;
        app.ui(ui);
    });
    out.textures_delta.clear();
}

/// C2: privacy mode switched on with Settings → Privacy and messages open:
/// the list made in that frame asks no keyring, decrypts no label.
#[test]
fn confirm_settings_toggle_lists_with_the_keyring() {
    let dir = state_dir().join("confirm-settings");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("CC1", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    // a second run with another phone: the first one's file closed, its
    // label comes through the keyring
    drop(app);
    let f = FakeServer::start();
    let mut p2 = phone(true);
    p2.android_id = "0011223344556677".into();
    f.add_phone("CC9", p2);
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    app.appearance.settings_open = true;
    app.appearance.section = axross_android_buddy::ui::appearance::Section::Messages;
    until(&ctx, &mut app, "listed", |a| {
        a.cache_panel.list.is_some() && !a.cache_panel.listing
    });
    for _ in 0..20 {
        frame(&ctx, &mut app);
    }
    let calls = k.calls().len();
    frame_toggling(&ctx, &mut app);
    for _ in 0..50 {
        frame(&ctx, &mut app);
    }
    assert_eq!(
        k.calls().len(),
        calls,
        "the keyring was asked after privacy mode went on: {:?}",
        &k.calls()[calls..]
    );
}

/// C1: nothing is written between the frame that turns privacy mode on
/// and the next one (a busy machine's slow next frame) - with the phone's
/// page shown, and with the Settings page shown (no phone drawn).
#[test]
fn confirm_worker_writes_between_toggle_and_next_frame() {
    for settings in [false, true] {
        worker_writes_between_toggle_and_next_frame(settings);
    }
}

fn worker_writes_between_toggle_and_next_frame(settings: bool) {
    let dir = state_dir().join(format!("confirm-window-{settings}"));
    let k = Memory::new();
    let f = FakeServer::start();
    let id = f.add_phone("CC2", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    app.appearance.settings_open = settings;
    for _ in 0..30 {
        frame(&ctx, &mut app);
    }
    changed(&f, id, |s| {
        for t in 1..=6u64 {
            s.get_mut(&t)
                .unwrap()
                .push(msg(90_000 + t, 1_766_000_000_000 + t, t, "x"));
        }
    });
    let before = cache_files(&dir);
    frame_toggling(&ctx, &mut app);
    // (the next frame comes later than usual: a busy machine)
    // (long enough for the worker to read the change: the listing comes
    // 0.8 s after the phone's event)
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let after = cache_files(&dir);
    for _ in 0..30 {
        frame(&ctx, &mut app);
    }
    assert_eq!(
        before, after,
        "written between the toggle and the next frame"
    );
}

/// C1: the palette's (and shortcut's) privacy switch blocks the cache in
/// the same frame - App::set_privacy.
#[test]
fn set_privacy_blocks_the_cache_at_once() {
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("CC5", phone(true));
    let ctx = egui::Context::default();
    let (mut app, _key) = opened(
        &f,
        &ctx,
        Cache::new(state_dir().join("set-privacy"), k.clone()),
        false,
    );
    assert_eq!(app.cache.blocked(), None);
    app.set_privacy(true);
    assert_eq!(app.cache.blocked(), Some(buddy_cache::Block::Privacy));
    assert!(app.sessions.values().all(|s| s.messages.privacy));
    app.set_privacy(false);
    assert_eq!(app.cache.blocked(), None);
}

/// C6: a conversation whose read failed and that is then deleted on the
/// phone: its "not synced" mark goes.
#[test]
fn confirm_stale_mark_of_a_deleted_conversation() {
    let dir = state_dir().join("confirm-stale");
    let k = Memory::new();
    let f = FakeServer::start();
    let id = f.add_phone("CC3", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        let mut s = store();
        s.get_mut(&4)
            .unwrap()
            .push(msg(7777, 1_765_100_000_000, 4, "new"));
        set_store(c, &s);
        c.fail_threads = vec![4];
    }
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    until(&ctx, &mut app, "marked", |a| {
        a.sessions[&key]
            .messages
            .cache_view
            .as_ref()
            .is_some_and(|v| v.progress.is_none() && v.stale == [4])
    });
    // conversation 4 deleted on the phone; reads work again
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        let mut s = store();
        s.remove(&4);
        set_store(c, &s);
        c.fail_threads.clear();
    }
    for _ in 0..3 {
        {
            let s = app.sessions.get_mut(&key).unwrap();
            assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
        }
        for _ in 0..150 {
            frame(&ctx, &mut app);
        }
    }
    let v = app.sessions[&key].messages.cache_view.clone().unwrap();
    assert!(v.stale.is_empty(), "still marked: {v:?}");
}

/// C9 (A5): a conversation whose read failed is read from the phone when
/// opened (never served from the cache as if it were up to date).
#[test]
fn a_marked_conversation_opened_is_read_from_the_phone() {
    let dir = state_dir().join("open-stale");
    let k = Memory::new();
    let f = FakeServer::start();
    let id = f.add_phone("CC6", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        let mut s = store();
        s.get_mut(&4)
            .unwrap()
            .push(msg(7777, 1_765_100_000_000, 4, "new"));
        set_store(c, &s);
        c.fail_threads = vec![4];
    }
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    until(&ctx, &mut app, "marked", |a| {
        a.sessions[&key]
            .messages
            .cache_view
            .as_ref()
            .is_some_and(|v| v.progress.is_none() && v.stale == [4])
    });
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .requests
        .clear();
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.messages.selected = Some(4);
        assert!(
            s.messages
                .handle
                .as_ref()
                .unwrap()
                .send(MsgCmd::Messages(4))
        );
    }
    until(&ctx, &mut app, "asked the phone", |_| {
        requests(&f, id)
            .iter()
            .any(|(m, p)| m == "messages.list" && p["thread_id"] == 4)
    });
}

/// C9 (A4): after the keyring failed, a reconnect does not ask it again
/// (a Keychain dialog at every connect); the user's Reload does.
#[test]
fn a_failed_keyring_is_asked_again_only_on_reload() {
    let dir = state_dir().join("keyring-retry");
    let k = Memory::new();
    k.set_mode(buddy_cache::keyring::Mode::Gone);
    let f = FakeServer::start();
    let id = f.add_phone("CC7", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "connected, no cache", |a| {
        let m = &a.sessions[&key].messages;
        m.connected
            && m.cache_view
                .as_ref()
                .and_then(|v| v.off.clone())
                .is_some_and(|o| o.contains("keyring"))
    });
    let calls = k.calls().len();
    assert!(calls > 0);
    // the companion's connection drops: the worker connects again
    f.close_streams(Some(id));
    until(&ctx, &mut app, "dropped", |a| {
        !a.sessions[&key].messages.connected
    });
    until(&ctx, &mut app, "connected again", |a| {
        a.sessions[&key].messages.connected
    });
    for _ in 0..50 {
        frame(&ctx, &mut app);
    }
    assert_eq!(k.calls().len(), calls, "asked again at a reconnect");
    {
        let s = app.sessions.get_mut(&key).unwrap();
        assert!(s.messages.handle.as_ref().unwrap().send(MsgCmd::Reload));
    }
    until(&ctx, &mut app, "asked on Reload", |_| {
        k.calls().len() > calls
    });
}

/// C10 (A10): a forgotten phone's cache is made again when its Messages
/// worker starts anew (the phone or its companion connected anew) - not
/// before.
#[test]
fn a_forgotten_phone_is_kept_again_after_a_new_connect() {
    let dir = state_dir().join("forget-again");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("CC8", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    let id = app.sessions[&key]
        .messages
        .cache_view
        .clone()
        .unwrap()
        .id
        .unwrap();
    axross_android_buddy::cache::forget(&app.jobs, &app.cache, id);
    until(&ctx, &mut app, "forgotten", |a| {
        a.cache_panel.note.is_some()
    });
    assert!(k.accounts().is_empty());
    // the worker starts anew (its companion connected again)
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.messages.stop();
        let dev = s.device.clone().unwrap();
        s.messages.start(&app.jobs, &key, &dev);
    }
    until(&ctx, &mut app, "kept again", |a| {
        synced(a, &key) && k.accounts().len() == 1
    });
}

/// Another window (a quitting one) still holds the phone's file when this
/// one starts: the cache is tried again shortly and then filled - not off
/// for the whole run (CI 48463131543: the second run of a test met the
/// first one's lock).
#[test]
fn a_file_held_by_another_window_is_opened_once_free() {
    let dir = state_dir().join("busy");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("CC10", phone(true));
    let ctx = egui::Context::default();
    let id = {
        let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
        until(&ctx, &mut app, "filled", |a| synced(a, &key));
        app.sessions[&key]
            .messages
            .cache_view
            .clone()
            .unwrap()
            .id
            .unwrap()
    };
    // (the other window: its own Cache holding the file)
    let other = Cache::new(dir.clone(), k.clone());
    let held = {
        let t = Instant::now();
        loop {
            match other.open(&id, &buddy_cache::Label::default()) {
                Ok(d) => break d,
                Err(e) => {
                    assert!(t.elapsed() < Duration::from_secs(30), "{e}");
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    };
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "told busy", |a| {
        a.sessions[&key]
            .messages
            .cache_view
            .as_ref()
            .and_then(|v| v.off.clone())
            .is_some_and(|o| o.contains("another window"))
    });
    drop(held);
    drop(other);
    until(&ctx, &mut app, "opened once free, synced", |a| {
        synced(a, &key)
    });
}

// ---- confirmation review 2 of cache-030: its repros (they fail on
// 63d9de1) and the mutation survivors' tests ----

/// The other window: its own Cache holding the phone's file (tried until
/// the first window let go of it).
fn hold(dir: &std::path::Path, k: &Arc<Memory>, id: &str) -> (Cache, buddy_cache::Device) {
    let other = Cache::new(dir.to_path_buf(), k.clone());
    let t = Instant::now();
    loop {
        match other.open(id, &buddy_cache::Label::default()) {
            Ok(d) => return (other, d),
            Err(e) => {
                assert!(t.elapsed() < Duration::from_secs(30), "{e}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// The phone's id in the cache, once a first window filled it.
fn filled(f: &FakeServer, ctx: &egui::Context, dir: &std::path::Path, k: &Arc<Memory>) -> String {
    let (mut app, key) = opened(f, ctx, Cache::new(dir.to_path_buf(), k.clone()), false);
    until(ctx, &mut app, "filled", |a| synced(a, &key));
    app.sessions[&key]
        .messages
        .cache_view
        .clone()
        .unwrap()
        .id
        .unwrap()
}

fn off_text(a: &App, key: &DeviceKey) -> Option<String> {
    a.sessions[key]
        .messages
        .cache_view
        .as_ref()
        .and_then(|v| v.off.clone())
}

/// D2: another window that keeps the file: the open is tried again after
/// 1, 2, 4 ... s - the phone asked for its id once, the keyring never -
/// and not at all in privacy mode.
#[test]
fn confirm2_a_held_file_is_tried_less_often_and_the_phone_asked_once() {
    let dir = state_dir().join("c2-busy");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("C2B", phone(true));
    let ctx = egui::Context::default();
    let id = filled(&f, &ctx, &dir, &k);
    let (other, held) = hold(&dir, &k, &id);
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "told busy", |a| {
        off_text(a, &key).is_some_and(|o| o.contains("another window"))
    });
    let ids = |f: &FakeServer| {
        f.requests()
            .iter()
            .filter(|r| r.contains("android_id"))
            .count()
    };
    let (p0, k0) = (ids(&f), k.calls().len());
    let mut waits = std::collections::BTreeSet::new();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(9) {
        frame(&ctx, &mut app);
        if let Some(o) = off_text(&app, &key)
            && let Some(w) = o.split("tried again in ").nth(1)
        {
            waits.insert(w.trim_end_matches(" s").parse::<u64>().unwrap());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(ids(&f) - p0, 0, "the phone asked for its id again");
    assert_eq!(k.calls().len() - k0, 0, "the keyring asked while busy");
    assert!(
        waits.contains(&2) && waits.contains(&4),
        "not doubled: {waits:?}"
    );
    assert!(waits.len() <= 5, "tried too often: {waits:?}");
    // privacy mode: no more tries
    app.set_privacy(true);
    for _ in 0..3 {
        frame(&ctx, &mut app);
    }
    let p2 = f.requests().len();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        frame(&ctx, &mut app);
        std::thread::sleep(Duration::from_millis(20));
    }
    let tried: Vec<String> = f.requests()[p2..]
        .iter()
        .filter(|r| r.contains("android_id") || r.contains("ro.serialno"))
        .cloned()
        .collect();
    assert!(tried.is_empty(), "tried in privacy mode: {tried:?}");
    drop(held);
    drop(other);
}

/// a5: the file let go by the other window once this one is connected
/// and has read its lists: it is opened by itself (the retry timer, no
/// reconnect, no Reload) and filled.
#[test]
fn confirm2_a_held_file_opens_by_itself_once_free() {
    let dir = state_dir().join("c2-free");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("C2F", phone(true));
    let ctx = egui::Context::default();
    let id = filled(&f, &ctx, &dir, &k);
    let (other, held) = hold(&dir, &k, &id);
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "connected, lists read, told busy", |a| {
        let m = &a.sessions[&key].messages;
        m.connected
            && !m.loading_threads
            && !m.loading_contacts
            && !m.threads.is_empty()
            && off_text(a, &key).is_some_and(|o| o.contains("another window"))
    });
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(1500) {
        frame(&ctx, &mut app);
    }
    assert!(off_text(&app, &key).is_some_and(|o| o.contains("another window")));
    drop(held);
    drop(other);
    until(&ctx, &mut app, "opened by itself once free, synced", |a| {
        synced(a, &key)
    });
}

/// D1, D12: the call log read through the shell: a read of none while
/// calls are kept is held back on the program's read - the kept calls
/// shown and said so - and taken on the user's Read again.
#[test]
fn confirm2_a_call_log_of_none_waits_unless_read_again() {
    let dir = state_dir().join("c2-calls");
    let k = Memory::new();
    let f = FakeServer::start();
    let mut p = phone(false);
    p.call_log = (1..=10u64)
        .map(|i| buddy_fake::FakeCall {
            id: i,
            number: Some(NUMBER.into()),
            name: None,
            kind: 1,
            date: 1_700_000_000_000 + i,
            duration: 3,
            account: None,
            video: false,
        })
        .collect();
    let id = f.add_phone("C2C", p);
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    let read = |app: &mut App| {
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        let trust = buddy_companion::setup::Trust {
            allow_unpinned: true,
            allow_debug: false,
            accept: None,
        };
        s.backup.read_calls(&app.jobs, &key, &dev, trust, true);
    };
    let done = |a: &App| {
        !a.sessions[&key].backup.calls_reading()
            && a.sessions[&key]
                .backup
                .calls_for_tests()
                .is_some_and(|l| l.via == axross_android_buddy::calllog::Via::Shell)
    };
    read(&mut app);
    until(&ctx, &mut app, "the calls", done);
    assert_eq!(
        app.sessions[&key]
            .backup
            .calls_for_tests()
            .unwrap()
            .calls
            .len(),
        10
    );
    f.phone(id).lock().unwrap().call_log.clear();
    // (a new window's first read: the program's)
    app.sessions.get_mut(&key).unwrap().backup.calls = None;
    read(&mut app);
    until(&ctx, &mut app, "read of none", done);
    let l = app.sessions[&key].backup.calls_for_tests().unwrap().clone();
    assert_eq!(
        l.calls.len(),
        10,
        "a read of none emptied the kept call log"
    );
    assert!(
        l.note
            .as_deref()
            .is_some_and(|n| n.contains("kept from the cache")),
        "{:?}",
        l.note
    );
    // the user's Read again: taken
    read(&mut app);
    until(&ctx, &mut app, "read again", done);
    assert!(
        app.sessions[&key]
            .backup
            .calls_for_tests()
            .unwrap()
            .calls
            .is_empty()
    );
    app.sessions.get_mut(&key).unwrap().backup.calls = None;
    read(&mut app);
    until(&ctx, &mut app, "read once more", done);
    assert!(
        app.sessions[&key]
            .backup
            .calls_for_tests()
            .unwrap()
            .calls
            .is_empty(),
        "the user's read was not kept"
    );
}

/// D1: Google Messages read on the user's click is kept as read, even far
/// shorter than the kept read.
#[test]
fn confirm2_google_messages_read_on_click_is_kept_as_read() {
    use buddy_messages::bugle::{Bugle, BugleThread};
    let dir = state_dir().join("c2-bugle");
    let k = Memory::new();
    let f = FakeServer::start();
    let mut p = phone(true);
    p.su = true;
    for d in [
        "/data",
        "/data/data",
        "/data/data/com.google.android.apps.messaging",
        "/data/data/com.google.android.apps.messaging/databases",
    ] {
        p.files
            .entry(d.as_bytes().to_vec())
            .or_insert_with(buddy_fake::Node::dir);
    }
    let data = |n: &str| {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("crates/buddy-messages/tests/data")
                .join(n),
        )
        .unwrap()
    };
    let db = axross_android_buddy::rcs::DB_DIR;
    p.files.insert(
        format!("{db}/bugle_db").into_bytes(),
        buddy_fake::Node::file(&data("bugle_synthetic.db")),
    );
    p.files.insert(
        format!("{db}/bugle_db-wal").into_bytes(),
        buddy_fake::Node::file(&data("bugle_synthetic.db-wal")),
    );
    f.add_phone("C2G", p);
    let ctx = egui::Context::default();
    let cache = Cache::new(dir.clone(), k.clone());
    let (mut app, key) = opened(&f, &ctx, cache.clone(), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    let id = app.sessions[&key]
        .messages
        .cache_view
        .clone()
        .unwrap()
        .id
        .unwrap();
    // (a kept read of ten conversations)
    let threads: Vec<BugleThread> = (1001..=1010u64)
        .map(|t| BugleThread {
            thread: buddy_messages::Thread {
                id: t,
                date: t,
                ..Default::default()
            },
            ..Default::default()
        })
        .collect();
    let label = buddy_cache::Label::default();
    let dev = cache.open(&id, &label).unwrap();
    assert!(
        dev.put_bugle(
            &Bugle::from_parts(threads, Default::default(), Default::default()),
            false
        )
        .unwrap()
    );
    assert!(
        app.sessions[&key]
            .messages
            .handle
            .as_ref()
            .unwrap()
            .send(MsgCmd::ReadRcs)
    );
    until(&ctx, &mut app, "Google Messages' database", |a| {
        let m = &a.sessions[&key].messages;
        m.rcs.is_some() || m.rcs_error.is_some()
    });
    assert_eq!(app.sessions[&key].messages.rcs_error, None);
    let kept = dev.bugle().unwrap().unwrap();
    assert_eq!(kept.threads.len(), 3, "the user's read not kept");
}

fn contacts_shown(a: &App, key: &DeviceKey) -> usize {
    a.sessions[key].messages.contacts.len()
}

fn held(a: &App, key: &DeviceKey) -> Vec<String> {
    a.sessions[key]
        .messages
        .cache_view
        .as_ref()
        .map(|v| v.held.clone())
        .unwrap_or_default()
}

/// a6, D1: the phone's contacts read as none: held back on Reload (the
/// kept ones shown, the strip says so), taken by the Full re-check.
#[test]
fn confirm2_full_check_takes_contacts_of_none() {
    let dir = state_dir().join("c2-contacts");
    let k = Memory::new();
    let f = FakeServer::start();
    let id = f.add_phone("C2K", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| {
        synced(a, &key) && contacts_shown(a, &key) == 1
    });
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .contacts
        .clear();
    let send = |app: &mut App, c: MsgCmd| {
        assert!(app.sessions[&key].messages.handle.as_ref().unwrap().send(c));
    };
    send(&mut app, MsgCmd::Reload);
    until(&ctx, &mut app, "held back", |a| !held(a, &key).is_empty());
    until(&ctx, &mut app, "read", |a| synced(a, &key));
    assert_eq!(contacts_shown(&app, &key), 1);
    let text = axross_android_buddy::ui::messages::cache_text(
        app.sessions[&key].messages.cache_view.as_ref().unwrap(),
        |_| "now".into(),
    );
    assert!(text.contains("kept from the cache: contacts"), "{text}");
    send(&mut app, MsgCmd::FullCheck);
    until(&ctx, &mut app, "taken", |a| {
        held(a, &key).is_empty() && contacts_shown(a, &key) == 0 && synced(a, &key)
    });
}

/// D11: a Full re-check whose contacts read failed leaves no re-check
/// armed: the next read of none is the program's own, held back.
#[test]
fn confirm2_a_failed_recheck_arms_nothing() {
    let dir = state_dir().join("c2-armed");
    let k = Memory::new();
    let f = FakeServer::start();
    let id = f.add_phone("C2A", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| {
        synced(a, &key) && contacts_shown(a, &key) == 1
    });
    let set = |deny: bool| {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        c.denied = if deny {
            vec!["READ_CONTACTS".into()]
        } else {
            vec![]
        };
        c.contacts.clear();
    };
    set(true);
    let asked = |f: &FakeServer| {
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .asked("contacts.list")
    };
    let n = asked(&f);
    assert!(
        app.sessions[&key]
            .messages
            .handle
            .as_ref()
            .unwrap()
            .send(MsgCmd::FullCheck)
    );
    until(&ctx, &mut app, "the re-check's contacts read failed", |a| {
        asked(&f) > n && !a.sessions[&key].messages.loading_contacts && synced(a, &key)
    });
    set(false);
    assert!(
        app.sessions[&key]
            .messages
            .handle
            .as_ref()
            .unwrap()
            .send(MsgCmd::Reload)
    );
    until(&ctx, &mut app, "held back", |a| !held(a, &key).is_empty());
    assert_eq!(
        contacts_shown(&app, &key),
        1,
        "a read of none taken after a failed re-check"
    );
}

/// A frame up to its end-of-frame sync (App::ui_before_sync).
fn frame_before_sync(ctx: &egui::Context, app: &mut App) {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1300.0, 900.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui_before_sync(ui);
    });
    out.textures_delta.clear();
}

/// Privacy mode set in the settings between two frames (not through
/// set_privacy): blocked within the next frame, before its end-of-frame
/// sync. (Its first line, App::tighten_cache, is backed by the sync at
/// the start of App::logic - mutation a4 is equivalent while logic runs
/// before every ui.)
#[test]
fn confirm2_settings_privacy_blocks_before_the_frame_draws() {
    let dir = state_dir().join("c2-tighten");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("C2T", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    assert_eq!(app.cache.blocked(), None);
    app.settings.privacy = true;
    frame_before_sync(&ctx, &mut app);
    assert_eq!(app.cache.blocked(), Some(buddy_cache::Block::Privacy));
}

/// a2: privacy mode switched in the Messages tab's own header (the pane's
/// flag, as its switch sets it): the cache is blocked by the header itself
/// - drawn alone, no App sync at all.
#[test]
fn confirm2_the_tabs_privacy_switch_blocks_within_the_frame() {
    let dir = state_dir().join("c2-pane");
    let k = Memory::new();
    let f = FakeServer::start();
    f.add_phone("C2P", phone(true));
    let ctx = egui::Context::default();
    let (mut app, key) = opened(&f, &ctx, Cache::new(dir.clone(), k.clone()), false);
    until(&ctx, &mut app, "filled", |a| synced(a, &key));
    assert_eq!(app.cache.blocked(), None);
    let pane = &mut app.sessions.get_mut(&key).unwrap().messages;
    pane.privacy = true;
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1300.0, 900.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        let _ = pane.header_tools(ui);
    });
    out.textures_delta.clear();
    assert_eq!(app.cache.blocked(), Some(buddy_cache::Block::Privacy));
}
