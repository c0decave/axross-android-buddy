//! Review 7's buddy findings, held: what `adb shell input text` types is
//! exactly what was typed, `%` and `%s` included (N7-L1); a held key's
//! burst reads the phone's switches again, before a run and with an older
//! companion (N7-L2).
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

/// What Android's `input text <arg>` types (InputShellCommand.sendText,
/// the same loop in Input.java of Android 8-10): "%s" becomes a space;
/// nothing else is unescaped - a backslash is typed as it is.
fn android_send_text(arg: &str) -> String {
    let mut t: Vec<char> = arg.chars().collect();
    let mut esc = false;
    let mut i: isize = 0;
    while (i as usize) < t.len() {
        if esc {
            esc = false;
            if t[i as usize] == 's' {
                t[i as usize] = ' ';
                i -= 1;
                t.remove(i as usize);
            }
        }
        if t[i as usize] == '%' {
            esc = true;
        }
        i += 1;
    }
    t.into_iter().collect()
}

/// N7-L1: the arguments round-trip through Android's own loop - `%`,
/// `%s`, `%%`, `%s%s`, spaces around them.
#[test]
fn input_text_round_trips() {
    use axross_android_buddy::link::input_text_args;
    for t in [
        "50% Rabatt",
        "100%sicher",
        "%",
        "%s",
        "%%",
        "%%s",
        "%s%s",
        "%s%%s",
        "a % b",
        "%% s",
        "s%",
        " %s ",
        "plain",
        "a b  c",
    ] {
        let args = input_text_args(t);
        let typed: String = args.iter().map(|a| android_send_text(a)).collect();
        assert_eq!(typed, t, "{t:?} -> {args:?}");
        for a in &args {
            assert!(!a.contains('\\'), "no escape: {a:?}");
            assert!(!a.is_empty());
        }
    }
    assert_eq!(input_text_args("50% Rabatt"), vec!["50%%sRabatt"]);
    assert_eq!(input_text_args("100%sicher"), vec!["100%", "sicher"]);
}

/// N7-L1 through the view, no companion: every piece the phone types is
/// the piece typed (Android's loop applied to each `input text`).
#[test]
fn what_the_phone_types_by_adb_is_what_was_typed() {
    let f = FakeServer::start();
    let (mut g, _key, id) = live_no_companion(&f);
    let pieces = [
        "a;touch /sdcard/x;",
        "c$(id)`id`${HOME}",
        "d'e\"f\\g",
        "100%sicher",
        "50% Rabatt",
        "%s%%s",
        "%%",
    ];
    for p in pieces {
        let before = commands(&f, id).len();
        g.events = vec![egui::Event::Text(p.into())];
        g.frame();
        g.for_time(Duration::from_millis(600));
        let on_phone: String = commands(&f, id)[before..]
            .iter()
            .filter_map(|c| c.strip_prefix("input text "))
            .map(android_send_text)
            .collect();
        assert_eq!(on_phone, p);
    }
}

/// R7-2 (an older companion: input.check, no input.key): Backspace held on a
/// slow phone. A coalesced burst (Cmd2::Keys) does not read the switches
/// again (cmd() refreshes them for Key, Global and Paste only), and
/// keys_allowed() needs a read within SWITCH_FRESH (1 s): a burst more than
/// a second after the last read is refused as "remote control is off" and
/// holds the run.
#[test]
fn a_held_key_with_an_older_companion_keeps_the_run_past_a_second() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        can_key: false,
        ..FakeCompanion::new()
    };
    let (mut g, key, id) = live_focused(&f, c);
    let anna = FakeField::chat("com.whatsapp", 1);
    let text =
        "Hallo Anna, wie gehts dirxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    g.events = vec![egui::Event::Text(text.into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed", |_| {
        typed(&f, id, &anna.name) == text
    });
    f.phone(id).lock().unwrap().shell_delay_ms = 150;
    let t = Instant::now();
    let mut sent = 0;
    let mut first_bad = None;
    while t.elapsed() < Duration::from_millis(3000) {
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
        if first_bad.is_none()
            && let Some((n, _)) = notice(&g, &key)
        {
            first_bad = Some((t.elapsed(), n));
        }
    }
    g.for_time(Duration::from_millis(2000));
    f.phone(id).lock().unwrap().shell_delay_ms = 0;
    let keys: usize = commands(&f, id)
        .iter()
        .filter(|c| c.starts_with("input keyevent 67"))
        .map(|c| c.split(' ').filter(|w| *w == "67").count())
        .sum();
    g.events = vec![egui::Event::Text("?".into())];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(800));
    let e = enters(&f, id);
    eprintln!(
        "repeats sent={sent} backspaces done by ADB={keys} enters={e:?}\nfirst notice: {first_bad:?}\nlast notice: {:?}",
        notice(&g, &key)
    );
    assert!(
        first_bad.is_none() && !e.is_empty(),
        "R7-2: a held Backspace in the run's own chat held the run: {first_bad:?}"
    );
}

/// R7-2b (the pinned companion, with input.key): click into a chat that has
/// a draft and hold Backspace to clear it, before typing anything. No run is
/// bound yet, so the keys go by ADB (the unchecked Cmd2::Keys arm); a
/// coalesced burst does not read the switches again, and after a second the
/// burst is refused and holds the run.
#[test]
fn a_held_backspace_clears_a_draft_before_typing() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    f.phone(id).lock().unwrap().shell_delay_ms = 80;
    let t = Instant::now();
    let mut sent = 0;
    let mut first_bad = None;
    let mut seen: Vec<String> = Vec::new();
    while t.elapsed() < Duration::from_millis(3000) {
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
        if let Some((n, _)) = notice(&g, &key) {
            if first_bad.is_none() {
                first_bad = Some((t.elapsed(), n.clone()));
            }
            if seen.last() != Some(&n) {
                seen.push(n);
            }
        }
    }
    g.for_time(Duration::from_millis(1500));
    f.phone(id).lock().unwrap().shell_delay_ms = 0;
    let keys: usize = commands(&f, id)
        .iter()
        .filter(|c| c.starts_with("input keyevent 67"))
        .map(|c| c.split(' ').filter(|w| *w == "67").count())
        .sum();
    let bursts = commands(&f, id)
        .iter()
        .filter(|c| c.starts_with("input keyevent 67 67"))
        .count();
    g.events = vec![egui::Event::Text("Neu".into())];
    g.frame();
    g.for_time(Duration::from_millis(500));
    let anna = FakeField::chat("com.whatsapp", 1);
    eprintln!(
        "repeats sent={sent} backspaces done by ADB={keys} (bursts {bursts})\nfirst notice: {first_bad:?}\ntyped after: {:?}\nnotices in order: {seen:#?}",
        typed(&f, id, &anna.name)
    );
    assert!(
        first_bad.is_none(),
        "R7-2b: clearing a draft with a held Backspace was refused: {first_bad:?}"
    );
}
