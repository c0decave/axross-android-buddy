//! The companion 0.3.1's additions within revision 5, as the Messages page
//! uses them - and how it does without them with a companion 0.3.0: MMS
//! thumbnails (`mms.thumbnail`; else the whole part on a click), the whole
//! phone's search (`messages.search`), a conversation opened on the phone
//! (`thread.open`; else `am start` over ADB). Each by capability.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::messages::MsgCmd;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};

fn state_dir() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let base = buddy_fake::scratch::shared(format!("msg031-{}", std::process::id()));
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

/// A real 4 x 4 PNG (the fake's part data; the worker decodes it).
fn png() -> Vec<u8> {
    use image::ImageEncoder;
    let px: Vec<u8> = (0..16).flat_map(|i| [i * 16, 80, 200, 255]).collect();
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&px, 4, 4, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn connected(v031: bool) -> (FakeServer, u64, egui::Context, App, DeviceKey) {
    state_dir();
    let f = FakeServer::start();
    let mut c = FakeCompanion {
        v031,
        ..FakeCompanion::new()
    };
    c.part_data.insert(301, ("image/png".into(), png()));
    let id = f.add_phone(
        if v031 { "M031A" } else { "M030A" },
        Phone::new("Pixel_9").with_companion(c),
    );
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
    );
    until(&ctx, &mut app, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = app.selected.clone().unwrap();
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Messages;
        s.messages.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.messages.start(&app.jobs, &key, &dev);
    }
    until(&ctx, &mut app, "connected", |a| {
        let m = &a.sessions[a.selected.as_ref().unwrap()].messages;
        m.connected && !m.threads.is_empty()
    });
    (f, id, ctx, app, key)
}

fn cmd(app: &mut App, key: &DeviceKey, c: MsgCmd) {
    let s = app.sessions.get_mut(key).unwrap();
    assert!(s.messages.handle.as_ref().unwrap().send(c));
}

#[test]
fn a_companion_0_3_1_makes_thumbnails_searches_and_opens_a_conversation() {
    let (f, id, ctx, mut app, key) = connected(true);
    until(&ctx, &mut app, "its capabilities", |a| {
        a.sessions[&key].messages.caps.thumbnails
    });
    let caps = app.sessions[&key].messages.caps;
    assert!(caps.search && caps.open, "{caps:?}");
    // a thumbnail: asked, decoded on the worker, a texture on the GUI
    cmd(
        &mut app,
        &key,
        MsgCmd::Thumb {
            part_id: 301,
            full: false,
        },
    );
    until(&ctx, &mut app, "the thumbnail", |a| {
        a.sessions[&key]
            .messages
            .thumb_state(301)
            .is_some_and(|s| s == "decoded" || s == "ready")
    });
    // the whole phone searched
    cmd(&mut app, &key, MsgCmd::SearchPhone("hello".into()));
    until(&ctx, &mut app, "the phone's search", |a| {
        a.sessions[&key].messages.phone_found.is_some()
    });
    let (q, r) = app.sessions[&key].messages.phone_found.clone().unwrap();
    assert_eq!(q, "hello");
    let hits = r.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].body, "Hello Ada");
    assert_eq!(hits[0].thread_id, 5, "the hit knows its conversation");
    // the conversation opened on the phone by the companion, not by ADB
    cmd(&mut app, &key, MsgCmd::OpenThread(5));
    until(&ctx, &mut app, "opened on the phone", |_| {
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .opened_threads
            == vec![5]
    });
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.contains("mms-sms/conversations")),
        "opened over ADB as well"
    );
    app.shutdown();
}

#[test]
fn a_companion_0_3_0_degrades_gracefully() {
    let (f, id, ctx, mut app, key) = connected(false);
    until(&ctx, &mut app, "its capabilities", |a| {
        a.sessions[&key].messages.caps.part_data
    });
    let caps = app.sessions[&key].messages.caps;
    assert!(!caps.thumbnails && !caps.open, "{caps:?}");
    // no thumbnails: said, and the whole part on a click instead
    cmd(
        &mut app,
        &key,
        MsgCmd::Thumb {
            part_id: 301,
            full: false,
        },
    );
    until(&ctx, &mut app, "the refusal", |a| {
        a.sessions[&key].messages.thumb_state(301).is_some()
    });
    let st = app.sessions[&key].messages.thumb_state(301).unwrap();
    assert!(st.contains("click to load"), "{st}");
    // the click: the whole part, decoded on the worker
    cmd(
        &mut app,
        &key,
        MsgCmd::Thumb {
            part_id: 301,
            full: true,
        },
    );
    until(&ctx, &mut app, "the whole picture", |a| {
        a.sessions[&key]
            .messages
            .thumb_state(301)
            .is_some_and(|s| s == "decoded" || s == "ready")
    });
    // opened on the phone over ADB: Android's own intent
    cmd(&mut app, &key, MsgCmd::OpenThread(5));
    until(&ctx, &mut app, "opened over ADB", |_| {
        f.phone(id).lock().unwrap().commands.iter().any(|c| {
            c.contains("am start")
                && c.contains("android.intent.action.VIEW")
                && c.contains("content://mms-sms/conversations/5")
        })
    });
    app.shutdown();
}
