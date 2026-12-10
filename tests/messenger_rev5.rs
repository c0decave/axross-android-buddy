//! Review 5's messenger findings, held (the reviewer's repros, adapted):
//! an editing key never ends a typing run nor lets a held Enter go
//! (N5-M1); a dropped piece holds the rest and its Enter (N5-M2); a
//! password correction (N5-L1), keep-awake after a reconnect (N5-L2), a
//! reply with "control over ADB" chosen (N5-L3).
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

fn set_focus(f: &FakeServer, id: u64, to: FakeField) {
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .focus = Some(to);
}

fn notice(g: &Gui, key: &Key) -> Option<(String, bool)> {
    g.app.sessions[key].screen.notice.clone()
}

// ---------------------------------------------------------------- new: M1

/// The reviewer-4 scenario plus one editing key: the user fixes a typo with
/// Backspace (or moves the cursor) after Ben's chat came up on the phone.
fn split_with_key(k: egui::Key) -> (String, String, Vec<String>, Option<(String, bool)>) {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let (anna, ben) = (
        FakeField::chat("com.whatsapp", 1),
        FakeField::chat("com.whatsapp", 2),
    );
    g.events = vec![egui::Event::Text("Ich kann heute nicht,x".into())];
    g.frame();
    g.until(Duration::from_secs(5), "first piece in Anna's chat", |_| {
        !typed(&f, id, &anna.name).is_empty()
    });
    // on the phone: a notification is tapped, Ben's chat opens
    set_focus(&f, id, ben.clone());
    g.for_time(Duration::from_millis(150));
    // the PC user fixes the typo, finishes the sentence, presses Enter
    g.events = vec![key_ev(k)];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![egui::Event::Text(" ich liebe dich.".into())];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(1500));
    let r = (
        typed(&f, id, &anna.name),
        typed(&f, id, &ben.name),
        enters(&f, id),
        notice(&g, &key),
    );
    eprintln!(
        "key={k:?} anna={:?} ben={:?} enters={:?} notice={:?}",
        r.0, r.1, r.2, r.3
    );
    r
}

#[test]
fn a_backspace_never_rebinds_the_run_to_another_chat() {
    let (_anna, ben, enters, notice) = split_with_key(egui::Key::Backspace);
    assert!(
        notice
            .as_ref()
            .is_some_and(|(t, _)| t.contains("Enter is held")),
        "{notice:?}"
    );
    assert!(
        ben.is_empty() && enters.is_empty(),
        "N5-M1: after one Backspace the rest of the sentence went into Ben's chat ({ben:?}) and \
         Enter sent it there ({enters:?}); notice={notice:?}"
    );
}

#[test]
fn an_arrow_key_never_rebinds_the_run_to_another_chat() {
    let (_anna, ben, enters, notice) = split_with_key(egui::Key::ArrowLeft);
    assert!(
        notice
            .as_ref()
            .is_some_and(|(t, _)| t.contains("Enter is held")),
        "{notice:?}"
    );
    assert!(
        ben.is_empty() && enters.is_empty(),
        "N5-M1: after one arrow key the rest went into Ben's chat ({ben:?}), Enter sent it \
         ({enters:?}); notice={notice:?}"
    );
}

/// After a refusal ("Enter is held - click into the view"), a Backspace -
/// not a click - releases the hold; the next Enter sends in Ben's chat
/// whatever stands there.
#[test]
fn a_key_after_a_refusal_never_releases_the_held_enter() {
    let f = FakeServer::start();
    let ben = FakeField::chat("com.whatsapp", 2);
    let c = FakeCompanion {
        focus_moves_to: Some(Some(ben.clone())),
        ..FakeCompanion::new()
    };
    let (mut g, key, id) = live_focused(&f, c);
    g.events = vec![egui::Event::Text("Bis gleich".into())];
    g.frame();
    g.until(Duration::from_secs(5), "refused and said", |a| {
        a.sessions[&key]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, _)| t.contains("Enter is held"))
    });
    g.events = vec![key_ev(egui::Key::Backspace)];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(1200));
    let e = enters(&f, id);
    eprintln!("enters after the hold + Backspace: {e:?}");
    assert!(
        e.is_empty(),
        "N5-M1c: the held Enter was released by a Backspace and sent in Ben's chat: {e:?}"
    );
}

// ---------------------------------------------------------------- new: M2

/// A piece of the sentence waits > 1 s behind a slow call: typing in a
/// checked run may wait up to TYPING_QUEUE_EXPIRY (the user's report after
/// 0.2.1 - typing stopped again and again on a slow phone), so it goes,
/// whole and in its place: no hole, the Enter after it goes too.
#[test]
fn a_piece_that_waited_goes_whole_and_in_order() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let anna = FakeField::chat("com.whatsapp", 1);
    g.events = vec![egui::Event::Text("Ich komme heute ".into())];
    g.frame();
    g.until(Duration::from_secs(5), "first piece", |_| {
        typed(&f, id, &anna.name) == "Ich komme heute "
    });
    {
        // the phone is slow for 1.3 s (a GC pause, Wi-Fi ADB, a slow call
        // ahead): the companion answers nothing meanwhile
        let phone = f.phone(id);
        let _slow = phone.lock().unwrap();
        g.app.sessions[&key]
            .screen
            .send(Cmd2::ClipboardSet("x".into()));
        std::thread::sleep(Duration::from_millis(50));
        g.events = vec![egui::Event::Text("nicht ".into())];
        g.frame();
        g.for_time(Duration::from_millis(1300));
    }
    g.for_time(Duration::from_millis(300));
    g.events = vec![egui::Event::Text("mehr vorbei.".into())];
    g.frame();
    g.for_time(Duration::from_millis(200));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.until(Duration::from_secs(5), "the Enter", |_| {
        !enters(&f, id).is_empty()
    });
    let t = typed(&f, id, &anna.name);
    let n = notice(&g, &key);
    assert_eq!(t, "Ich komme heute nicht mehr vorbei.", "{n:?}");
    assert_eq!(enters(&f, id), vec![anna.name.clone()]);
}

/// A piece that waited past TYPING_QUEUE_EXPIRY is dropped (chaos BUG-15
/// still holds for typing, only later): the rest of the run and its Enter
/// are held - never a message with a hole (N5-M2).
#[test]
fn a_dropped_piece_holds_the_rest_and_its_enter() {
    use axross_android_buddy::link::TYPING_QUEUE_EXPIRY;
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let anna = FakeField::chat("com.whatsapp", 1);
    g.events = vec![egui::Event::Text("Ich komme heute ".into())];
    g.frame();
    g.until(Duration::from_secs(5), "first piece", |_| {
        typed(&f, id, &anna.name) == "Ich komme heute "
    });
    {
        // the phone answers nothing for longer than typing may wait
        let phone = f.phone(id);
        let _slow = phone.lock().unwrap();
        g.app.sessions[&key]
            .screen
            .send(Cmd2::ClipboardSet("x".into()));
        std::thread::sleep(Duration::from_millis(50));
        g.events = vec![egui::Event::Text("nicht ".into())];
        g.frame();
        g.for_time(TYPING_QUEUE_EXPIRY + Duration::from_millis(600));
    }
    g.for_time(Duration::from_millis(300));
    g.events = vec![egui::Event::Text("mehr vorbei.".into())];
    g.frame();
    g.for_time(Duration::from_millis(200));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(1500));
    let t = typed(&f, id, &anna.name);
    let e = enters(&f, id);
    let n = notice(&g, &key);
    eprintln!("anna={t:?} enters={e:?} notice={n:?}");
    assert_eq!(t, "Ich komme heute ", "nothing after the hole is typed");
    assert!(
        g.app.sessions[&key].screen.typing_held,
        "the view says typing is held"
    );
    assert!(
        e.is_empty(),
        "N5-M2: a piece was dropped and the rest of the run plus its Enter still went: \
         sent {t:?} (typed: \"Ich komme heute nicht mehr vorbei.\"); notice={n:?}"
    );
}

// ---------------------------------------------------------------- new: Lows

/// A password field is set whole; a Backspace (raw ADB key) ends the run and
/// clears what was kept, so the next character replaces the whole field.
#[test]
fn a_password_correction_takes_one_character_off() {
    let f = FakeServer::start();
    let pw = FakeField {
        password: true,
        ..FakeField::chat("com.example.bank", 9)
    };
    let c = FakeCompanion {
        focus: Some(pw.clone()),
        ..FakeCompanion::new()
    };
    let (mut g, _key, id) = live_focused(&f, c);
    g.events = vec![egui::Event::Text("hunter3".into())];
    g.frame();
    g.until(Duration::from_secs(5), "set", |_| {
        typed(&f, id, &pw.name) == "hunter3"
    });
    g.events = vec![key_ev(egui::Key::Backspace)];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![egui::Event::Text("2".into())];
    g.frame();
    g.for_time(Duration::from_millis(800));
    let last = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .inputs
        .iter()
        .rev()
        .find(|(m, _)| m == "input.text")
        .map(|(_, p)| p["text"].as_str().unwrap_or("").len());
    eprintln!("last set's length: {last:?} (the phone's field had 6 characters before it)");
    assert_ne!(
        last,
        Some(1),
        "N5-L: the correction set the password field to one character"
    );
    assert_eq!(
        typed(&f, id, &pw.name),
        "hunter2",
        "Backspace took one character off"
    );
}

/// Keep-awake: after a reconnect (a new control session; the old one's
/// wake lock went with it) the lock is not asked for again for up to
/// AWAKE_RENEW (4 min): `awake_at` is never reset.
#[test]
fn keep_awake_is_asked_again_after_a_reconnect() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        keep_awake_optin: true,
        close_after_frames: Some(60),
        ..FakeCompanion::new()
    };
    let id = f.add_phone("AWAKE5", Phone::new("Pixel_9").with_companion(c));
    let mut g = Gui::new(&f);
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
        s.screen.keep_awake = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&g.app.jobs, &key, &dev);
    }
    let awake = |f: &FakeServer| {
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .awake
    };
    g.until(Duration::from_secs(10), "kept on", |_| awake(&f));
    // the next session lives: no more drops
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .close_after_frames = None;
    g.until(Duration::from_secs(10), "the first session ended", |_| {
        !awake(&f)
    });
    let t = Instant::now();
    let mut back = false;
    while t.elapsed() < Duration::from_secs(8) {
        g.frame();
        if awake(&f) {
            back = true;
            break;
        }
    }
    let state = g.app.sessions[&key].screen.state;
    eprintln!("kept on again within 8 s of the reconnect: {back} (state {state:?})");
    assert!(
        back,
        "N5-L: after a reconnect the screen is no longer kept on (for up to 4 min)"
    );
}

/// With "control over ADB" chosen (and the companion's control switch ON),
/// a notification reply is refused with a wrong reason: refresh_switches
/// returns early when input goes by ADB, so `switches_at` stays None.
#[test]
fn a_reply_goes_with_control_on_and_adb_control_chosen() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let k = "e".repeat(32);
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .post_note(&k, "com.whatsapp", "Anna", "Kommst du?", true);
    g.app.sessions.get_mut(&key).unwrap().screen.mirror = true;
    g.app.sessions[&key].screen.send(Cmd2::Mirror(true));
    g.until(Duration::from_secs(5), "listed", |a| {
        !a.sessions[&key].screen.notes.is_empty()
    });
    g.app.sessions[&key].screen.send(Cmd2::AdbControl(true));
    g.app.sessions[&key]
        .screen
        .send(Cmd2::NoteReply(k.clone(), "Ja".into()));
    g.for_time(Duration::from_millis(1500));
    let replies = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .replies
        .clone();
    let n = notice(&g, &key);
    eprintln!("replies={replies:?} notice={n:?}");
    assert!(
        !replies.is_empty(),
        "N5-L: control is ON, yet the reply was refused ({n:?}) because ADB control was chosen"
    );
}

// ------------------------------------------------------ what still works

/// In the run's own field an editing key goes (checked first) and the run
/// goes on: the corrected sentence and its Enter go where it began.
#[test]
fn a_correction_in_the_same_chat_goes_and_the_run_goes_on() {
    let f = FakeServer::start();
    // (a companion with input.check but not input.key: checked, then the
    // key by ADB)
    let c = FakeCompanion {
        can_key: false,
        ..FakeCompanion::new()
    };
    let (mut g, _key, id) = live_focused(&f, c);
    let anna = FakeField::chat("com.whatsapp", 1);
    g.events = vec![egui::Event::Text("Hallo Anna,x".into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed", |_| {
        !typed(&f, id, &anna.name).is_empty()
    });
    g.events = vec![key_ev(egui::Key::Backspace)];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![egui::Event::Text(" bis gleich".into())];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(800));
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let c = p.companion.as_ref().unwrap();
    assert!(
        p.commands.iter().any(|c| c == "input keyevent 67"),
        "{:?}",
        p.commands
    );
    assert!(
        c.inputs.iter().any(|(m, _)| m == "input.check"),
        "checked first"
    );
    assert_eq!(c.enters, vec![anna.name.clone()]);
    assert!(c.typed[&anna.name].ends_with(" bis gleich"));
}

/// Tab chooses another field: the run ends, the next text binds there.
#[test]
fn tab_ends_the_run() {
    use axross_android_buddy::link::Cmd2 as C;
    assert!(C::Key(61).ends_run());
    for k in [67, 112, 19, 20, 21, 22, 122, 123, 92, 93] {
        assert!(!C::Key(k).ends_run(), "{k}");
        assert!(C::Key(k).is_typing(), "{k}");
    }
    for k in [24, 25, 26] {
        assert!(!C::Key(k).ends_run(), "volume and power choose no field");
    }
    assert!(C::Tap(1.0, 1.0).ends_run());
    assert!(C::Global("back").ends_run());
}

/// A companion without input.check: an editing key in a run goes, but the
/// run is held - nothing more is typed, Enter waits for a click.
#[test]
fn without_input_check_a_key_holds_the_run() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        can_check: false,
        can_key: false,
        ..FakeCompanion::new()
    };
    let (mut g, key, id) = live_focused(&f, c);
    let anna = FakeField::chat("com.whatsapp", 1);
    g.events = vec![egui::Event::Text("abc".into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed", |_| {
        typed(&f, id, &anna.name) == "abc"
    });
    g.events = vec![key_ev(egui::Key::Backspace)];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![egui::Event::Text("d".into())];
    g.frame();
    g.for_time(Duration::from_millis(300));
    g.events = vec![key_ev(egui::Key::Enter)];
    g.frame();
    g.for_time(Duration::from_millis(800));
    assert_eq!(typed(&f, id, &anna.name), "abc");
    assert!(enters(&f, id).is_empty());
    assert!(
        notice(&g, &key).is_some_and(|(t, _)| t.contains("Enter is held")),
        "{:?}",
        notice(&g, &key)
    );
}

/// Unticking "Keep the screen on" mid-view lets the lock go at once.
#[test]
fn unticking_keep_awake_lets_the_lock_go_at_once() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        keep_awake_optin: true,
        ..FakeCompanion::new()
    };
    let (mut g, key, id) = live_with(&f, c, true);
    let awake = |f: &FakeServer| {
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .awake
    };
    g.until(Duration::from_secs(10), "kept on", |_| awake(&f));
    g.app.sessions[&key].screen.send(Cmd2::KeepAwake(false));
    g.until(Duration::from_secs(3), "let go", |_| !awake(&f));
}

/// N5-L4: where the companion finds no chat title, the view says that
/// another chat in the same view would not be noticed; with one, nothing.
#[test]
fn a_chat_without_a_readable_title_is_said() {
    for (context, said) in [("", true), ("chat 1", false)] {
        let f = FakeServer::start();
        let field = FakeField {
            context: context.into(),
            ..FakeField::chat("com.example.chat", 1)
        };
        let c = FakeCompanion {
            focus: Some(field.clone()),
            ..FakeCompanion::new()
        };
        let (mut g, key, id) = live_focused(&f, c);
        g.events = vec![egui::Event::Text("hi".into())];
        g.frame();
        g.until(Duration::from_secs(5), "typed", |_| {
            typed(&f, id, &field.name) == "hi"
        });
        g.for_time(Duration::from_millis(200));
        let n = notice(&g, &key);
        assert_eq!(
            n.as_ref()
                .is_some_and(|(t, _)| t.contains(axross_android_buddy::link::WEAK_CHAT)),
            said,
            "{context:?}: {n:?}"
        );
    }
}

/// Review 0.2.2 confirmation, M16 (release L-4): a companion switch shown
/// or the accessibility settings opened bring another screen up - the
/// typing run ends, and what is typed after them binds where it lands
/// (another field than the run's), not refused as the run's.
#[test]
fn a_switch_shown_or_the_accessibility_settings_opened_end_the_run() {
    let f = FakeServer::start();
    let (mut g, key, id) = live_focused(&f, FakeCompanion::new());
    let (anna, ben, carl) = (
        FakeField::chat("com.whatsapp", 1),
        FakeField::chat("com.whatsapp", 2),
        FakeField::chat("com.whatsapp", 3),
    );
    g.events = vec![egui::Event::Text("eins".into())];
    g.frame();
    g.until(Duration::from_secs(5), "eins in Anna's chat", |_| {
        typed(&f, id, &anna.name) == "eins"
    });
    for (to, cmd, word) in [
        (&ben, Cmd2::ShowSwitch("control"), "zwei"),
        (&carl, Cmd2::OpenAccessibility, "drei"),
    ] {
        set_focus(&f, id, to.clone());
        g.app.sessions[&key].screen.send(cmd);
        g.for_time(Duration::from_millis(500));
        g.events = vec![egui::Event::Text(word.into())];
        g.frame();
        g.until(Duration::from_secs(5), word, |_| {
            typed(&f, id, &to.name) == word
        });
    }
    assert_eq!(typed(&f, id, &anna.name), "eins");
    assert!(
        !g.app.sessions[&key].screen.typing_held,
        "{:?}",
        notice(&g, &key)
    );
}
