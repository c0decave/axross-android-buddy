//! Review "messages and messengers" (2026-12-03), MR-L4 / CM-M1: Enter in
//! a messenger. WhatsApp and Telegram ship with "Enter is send" off, so
//! does the live view (a new line is the harmless failure; the user's
//! choice is kept); and an Enter that went as the field's keyboard action
//! is never reported as a send the phone did not confirm: the companion's
//! `sent`, else the field's focus after it (`input.check`), else said once
//! that the phone can't confirm it.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeField, FakeServer, Phone};

/// How much longer than its limit a wait on the workers may take before it
/// fails (v0.1.2's release build: `until(5 s, "said")` missed on a loaded
/// ubuntu runner, the program at fault nowhere). The limits stay the
/// expected times; only the failure is put off.
const WAIT_SLACK: u32 = 4;

struct Gui {
    ctx: egui::Context,
    app: App,
    events: Vec<egui::Event>,
}

impl Gui {
    fn new(f: &FakeServer) -> Gui {
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            std::env::temp_dir(),
        );
        let mut g = Gui {
            ctx,
            app,
            events: Vec::new(),
        };
        for _ in 0..3 {
            g.frame();
        }
        g
    }
    fn frame(&mut self) {
        let events = std::mem::take(&mut self.events);
        let raw = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(15));
    }
    fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            // (a wait on the workers - their threads, not this one: a
            // loaded machine, as a release build's CI runner, slows them
            // without a fault here; the limit is stretched by WAIT_SLACK,
            // while every frame's CPU time stays asserted - the freeze rule)
            assert!(
                t.elapsed() < limit * WAIT_SLACK,
                "not within {:?}: {what}",
                limit * WAIT_SLACK
            );
            self.frame();
        }
    }
    fn for_time(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.frame();
        }
    }
}

fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn key_ev(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

type Key = axross_android_buddy::jobs::DeviceKey;

fn live_with(f: &FakeServer, c: FakeCompanion, keep_awake: bool) -> (Gui, Key, u64) {
    let id = f.add_phone("REV5", Phone::new("Pixel_9").with_companion(c));
    let mut g = Gui::new(f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    {
        let s = g.app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        s.screen.keep_awake = keep_awake;
        let dev = s.device.clone().unwrap();
        s.screen.start(&g.app.jobs, &key, &dev);
    }
    g.until(Duration::from_secs(10), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    g.for_time(Duration::from_millis(200));
    let c = g.app.sessions[&key].screen.view_rect.unwrap().center();
    g.events = vec![egui::Event::PointerMoved(c), press(c, true)];
    g.frame();
    g.events = vec![press(c, false)];
    g.frame();
    (g, key, id)
}

fn live_focused(f: &FakeServer, c: FakeCompanion) -> (Gui, Key, u64) {
    live_with(f, c, false)
}

fn typed(f: &FakeServer, id: u64, field: &str) -> String {
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .typed
        .get(field)
        .cloned()
        .unwrap_or_default()
}

fn enters(f: &FakeServer, id: u64) -> Vec<String> {
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .enters
        .clone()
}

fn notice(g: &Gui, key: &Key) -> Option<(String, bool)> {
    g.app.sessions[key].screen.notice.clone()
}

fn shift_enter() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::SHIFT,
    }
}

/// Types "hi", then the key; waits until the phone saw what it does.
fn type_then(g: &mut Gui, f: &FakeServer, id: u64, key: egui::Event) {
    let anna = FakeField::chat("com.whatsapp", 1);
    g.events = vec![egui::Event::Text("hi".into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed", |_| {
        typed(f, id, &anna.name).starts_with("hi")
    });
    g.events = vec![key];
    g.frame();
    g.for_time(Duration::from_millis(600));
}

/// WhatsApp as it ships: Enter is a new line, Shift+Enter sends; the
/// user's saved choice wins.
#[test]
fn enter_in_whatsapp_is_a_new_line_unless_the_user_chose_otherwise() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let anna = FakeField::chat("com.whatsapp", 1);
    type_then(&mut g, &f, id, key_ev(egui::Key::Enter));
    assert!(enters(&f, id).is_empty(), "Enter sent by default");
    assert_eq!(typed(&f, id, &anna.name), "hi\n");
    type_then(&mut g, &f, id, shift_enter());
    assert_eq!(enters(&f, id).len(), 1, "Shift+Enter did not send");
    // the user's choice (saved): Enter sends
    g.app
        .sessions
        .get_mut(&key)
        .unwrap()
        .screen
        .enter_sends
        .insert("com.whatsapp".into(), true);
    g.for_time(Duration::from_millis(100));
    type_then(&mut g, &f, id, key_ev(egui::Key::Enter));
    assert_eq!(enters(&f, id).len(), 2, "the saved choice was not used");
}

/// The companion says the app did not send (a later companion): said,
/// never "sent".
#[test]
fn an_enter_the_app_did_not_send_is_said() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        enter_sent: Some(false),
        ..FakeCompanion::new()
    };
    let (mut g, key, id) = live_focused(&f, c);
    type_then(&mut g, &f, id, shift_enter());
    g.until(Duration::from_secs(5), "said", |a| {
        a.sessions[&key]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, err)| *err && t.contains("did not send") && t.contains("send button"))
    });
}

/// Companion 0.2.1 (no `sent`): the field lost the focus after Enter (the
/// app took it as "done") - not sent, said.
#[test]
fn a_field_that_lost_the_focus_after_enter_did_not_send() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        focus_after_enter: Some(None),
        ..FakeCompanion::new()
    };
    let (mut g, key, id) = live_focused(&f, c);
    type_then(&mut g, &f, id, shift_enter());
    // (input.check answered focus_changed)
    g.until(Duration::from_secs(5), "said", |a| {
        a.sessions[&key]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, err)| {
                *err && t.contains("did not send") && t.contains("lost the focus")
            })
    });
    assert_eq!(enters(&f, id).len(), 1);
}

/// Companion 0.2.1, the field kept: the phone can't confirm - said once
/// for the app (not "sent"), quiet after.
#[test]
fn an_unconfirmed_enter_is_said_once_per_app() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    type_then(&mut g, &f, id, shift_enter());
    g.until(Duration::from_secs(5), "said", |a| {
        a.sessions[&key]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, err)| !*err && t.contains("can't confirm") && t.contains("WhatsApp"))
    });
    g.app.sessions.get_mut(&key).unwrap().screen.notice = None;
    type_then(&mut g, &f, id, shift_enter());
    assert_eq!(enters(&f, id).len(), 2);
    assert!(notice(&g, &key).is_none(), "{:?}", notice(&g, &key));
}
