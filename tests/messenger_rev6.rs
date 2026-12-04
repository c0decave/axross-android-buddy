//! Review 6's messenger findings, held: a failed piece holds the run like
//! a dropped one and a piece goes whole or not at all (N6-M1); a held
//! Backspace is one checked command (N6-L1); the companion makes the edit
//! itself after its check, in one call (N6-L2); text goes in at the
//! cursor (N6-L4).
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::link::Cmd2;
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
        // (written when WhatsApp's Enter sent: now the user's choice - as
        // it ships, Enter is a new line there: review "messages", MR-L4)
        s.screen.enter_sends.insert("com.whatsapp".into(), true);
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

fn commands(f: &FakeServer, id: u64) -> Vec<String> {
    f.phone(id).lock().unwrap().commands.clone()
}

/// The live view on a phone with NO companion (screencap mirror, input by
/// `adb shell input`), the view focused by a click.
fn live_no_companion(f: &FakeServer) -> (Gui, Key, u64) {
    let id = f.add_phone("REV6ADB", Phone::new("Pixel_9"));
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
        let dev = s.device.clone().unwrap();
        s.screen.start(&g.app.jobs, &key, &dev);
    }
    g.until(Duration::from_secs(20), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    let c = g.app.sessions[&key].screen.view_rect.unwrap().center();
    g.events = vec![egui::Event::PointerMoved(c), press(c, true)];
    g.frame();
    g.events = vec![press(c, false)];
    g.frame();
    g.for_time(Duration::from_millis(500));
    (g, key, id)
}

/// N6-M1 (no companion): "schöne" can't go by `adb shell input`: the
/// piece goes whole or not at all, and the run is held - neither the rest
/// nor Enter goes.
#[test]
fn a_piece_that_cant_go_whole_holds_the_run_without_the_companion() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_no_companion(&f);
    let before = commands(&f, id).len();
    g.events = vec![
        egui::Event::Text("Ich komme heute nicht, schöne ".into()),
        key_ev(egui::Key::Enter),
    ];
    g.frame();
    g.for_time(Duration::from_millis(400));
    g.events = vec![egui::Event::Text("Gruesse".into())];
    g.frame();
    g.for_time(Duration::from_millis(400));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(1500));
    let cmds: Vec<String> = commands(&f, id)[before..]
        .iter()
        .filter(|c| c.starts_with("input "))
        .cloned()
        .collect();
    let n = notice(&g, &key);
    assert!(
        cmds.is_empty(),
        "nothing of it typed, no Enter: {cmds:?}; {n:?}"
    );
    assert!(
        n.as_ref().is_some_and(|(t, _)| t.contains("none of it was typed") && t.contains("Enter is held")),
        "{n:?}"
    );
}

/// N6-M1 (with the companion): a piece the field did not take
/// (gesture_failed) holds the run: the rest and its Enter don't go.
#[test]
fn a_failed_piece_holds_the_run_with_the_companion() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let anna = FakeField::chat("com.whatsapp", 1);
    g.events = vec![egui::Event::Text("Ich komme heute ".into())];
    g.frame();
    g.until(Duration::from_secs(5), "first piece", |_| {
        typed(&f, id, &anna.name) == "Ich komme heute "
    });
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .fail_text = 1;
    g.events = vec![egui::Event::Text("nicht ".into())];
    g.frame();
    g.for_time(Duration::from_millis(400));
    g.events = vec![egui::Event::Text("mehr vorbei.".into())];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(800));
    assert_eq!(typed(&f, id, &anna.name), "Ich komme heute ");
    assert!(enters(&f, id).is_empty());
    let n = notice(&g, &key);
    assert!(
        n.as_ref().is_some_and(|(t, _)| t.contains("Enter is held")),
        "{n:?}"
    );
}

/// N6-L1: Backspace held down on a slow phone in the run's own chat: the
/// repeats go as few checked commands, every one done, the run goes on.
#[test]
fn holding_backspace_on_a_slow_phone_keeps_the_run() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let anna = FakeField::chat("com.whatsapp", 1);
    let text = "Hallo Anna, wie gehts dirxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    g.events = vec![egui::Event::Text(text.into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed", |_| {
        typed(&f, id, &anna.name) == text
    });
    f.phone(id).lock().unwrap().shell_delay_ms = 150;
    let t = Instant::now();
    let mut sent = 0;
    while t.elapsed() < Duration::from_millis(1500) {
        g.events = vec![egui::Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: sent > 0,
            modifiers: egui::Modifiers::NONE,
        }];
        g.frame();
        g.frame();
        sent += 1;
    }
    g.for_time(Duration::from_millis(1500));
    f.phone(id).lock().unwrap().shell_delay_ms = 0;
    g.events = vec![egui::Event::Text("?".into())];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(800));
    let (calls, deleted): (usize, u64) = {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let keys: Vec<&serde_json::Value> = p
            .companion
            .as_ref()
            .unwrap()
            .inputs
            .iter()
            .filter(|(m, _)| m == "input.key")
            .map(|(_, v)| v)
            .collect();
        (
            keys.len(),
            keys.iter().map(|v| v["count"].as_u64().unwrap()).sum(),
        )
    };
    let n = notice(&g, &key);
    assert_eq!(
        deleted, sent as u64,
        "every repeat done once: {calls} calls; {n:?}"
    );
    assert_eq!(enters(&f, id), vec![anna.name.clone()], "{n:?}");
    let left: String = text.chars().take(text.chars().count() - sent).collect();
    assert_eq!(typed(&f, id, &anna.name), format!("{left}?"));
}

/// N6-L2: with input.key the companion makes the edit right after its
/// check, in one call: no raw key goes by ADB, so none can land in
/// another chat between the two.
#[test]
fn an_editing_key_is_made_by_the_companion_in_one_checked_call() {
    let f = FakeServer::start();
    let (mut g, _key, id) = live_focused(&f, FakeCompanion::new());
    let anna = FakeField::chat("com.whatsapp", 1);
    g.events = vec![egui::Event::Text("Hallo Annax".into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed", |_| {
        !typed(&f, id, &anna.name).is_empty()
    });
    f.phone(id).lock().unwrap().shell_delay_ms = 150;
    g.events = vec![key_ev(egui::Key::Backspace)];
    g.frame();
    g.for_time(Duration::from_millis(500));
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        !p.commands.iter().any(|c| c.starts_with("input keyevent")),
        "{:?}",
        p.commands
    );
    let c = p.companion.as_ref().unwrap();
    assert!(!c.inputs.iter().any(|(m, _)| m == "input.check"));
    assert!(
        c.inputs
            .iter()
            .any(|(m, v)| m == "input.key" && v["key"] == "backspace")
    );
    assert_eq!(c.typed[&anna.name], "Hallo Anna");
}

/// N6-L2: the field moved to another chat before the key: the companion's
/// one call refuses it, nothing is deleted there, the run is held.
#[test]
fn an_editing_key_into_another_chat_is_refused_whole() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let (anna, ben) = (
        FakeField::chat("com.whatsapp", 1),
        FakeField::chat("com.whatsapp", 2),
    );
    g.events = vec![egui::Event::Text("Hallo Anna".into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed", |_| {
        !typed(&f, id, &anna.name).is_empty()
    });
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        c.typed.insert(ben.name.clone(), "Bens Entwurf".into());
        c.focus = Some(ben.clone());
    }
    g.events = vec![key_ev(egui::Key::Backspace)];
    g.frame();
    g.for_time(Duration::from_millis(500));
    assert_eq!(typed(&f, id, &ben.name), "Bens Entwurf");
    let n = notice(&g, &key);
    assert!(
        n.as_ref().is_some_and(|(t, _)| t.contains("Enter is held")),
        "{n:?}"
    );
}

/// N6-L4: text goes in at the cursor: "Ich kann nicht", five times left,
/// "heute " gives "Ich kann heute nicht".
#[test]
fn text_goes_in_at_the_cursor() {
    let f = FakeServer::start();
    let (mut g, _key, id) = live_focused(&f, FakeCompanion::new());
    let anna = FakeField::chat("com.whatsapp", 1);
    g.events = vec![egui::Event::Text("Ich kann nicht".into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed", |_| {
        typed(&f, id, &anna.name) == "Ich kann nicht"
    });
    g.events = (0..5).map(|_| key_ev(egui::Key::ArrowLeft)).collect();
    g.frame();
    g.for_time(Duration::from_millis(400));
    g.events = vec![egui::Event::Text("heute ".into())];
    g.frame();
    g.for_time(Duration::from_millis(400));
    assert_eq!(typed(&f, id, &anna.name), "Ich kann heute nicht");
}

/// N6-L1: a held key's repeats in the queue are one command each run,
/// timed by the newest; other commands keep their place.
#[test]
fn repeats_are_coalesced_in_order() {
    use axross_android_buddy::link::coalesce_keys;
    let t0 = Instant::now();
    let t = |ms| t0 + Duration::from_millis(ms);
    let out = coalesce_keys(vec![
        (t(0), Cmd2::Key(67)),
        (t(30), Cmd2::Key(67)),
        (t(60), Cmd2::Key(67)),
        (t(70), Cmd2::Text("a".into())),
        (t(80), Cmd2::Key(21)),
        (t(90), Cmd2::Key(21)),
        (t(95), Cmd2::Key(67)),
        (t(96), Cmd2::Key(26)),
        (t(97), Cmd2::Key(26)),
    ]);
    let cmds: Vec<&Cmd2> = out.iter().map(|(_, c)| c).collect();
    assert_eq!(
        cmds,
        vec![
            &Cmd2::Keys(67, 3),
            &Cmd2::Text("a".into()),
            &Cmd2::Keys(21, 2),
            &Cmd2::Key(67),
            &Cmd2::Key(26),
            &Cmd2::Key(26),
        ]
    );
    assert_eq!(out[0].0, t(60), "timed by the newest press");
}
