//! Typing into the live view on a slow phone (the user's report after
//! 0.2.1: "typing stops again and again, a second later it goes on").
//! Keys are typed through the real Screen tab's input code - egui events,
//! the view's batching, the link's queue - at a person's speed (about 10
//! keys a second, bursts of 20 at 25 a second) into a fake phone whose
//! every injection takes as long as a real phone's. Every key must arrive
//! once and in order, whatever way it goes: the companion, `adb shell
//! input`, the fast mode's helper.
#![cfg(unix)]

mod stream_gui;

use std::time::{Duration, Instant};

use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::link::LinkState;
use buddy_fake::chaos::serial;
use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Phone};
use stream_gui::{Gui, fixture_decoder};

/// `dumpsys window windows` of a phone with a terminal app in front.
const TERMUX_FRONT: &str =
    "  mCurrentFocus=Window{4f2a1b3 u0 com.termux/com.termux.app.TermuxActivity}\n";

/// Backspace and Enter in the streams compared (text is itself).
const BS: char = '\u{8}';
const ENTER: char = '\n';

/// What is typed, when: (ms from the start, the key).
fn script() -> Vec<(u64, char)> {
    let mut out = Vec::new();
    let mut t = 0u64;
    // (a steady person, ~10 keys a second with a little jitter)
    let steady = |out: &mut Vec<(u64, char)>, t: &mut u64, s: &str| {
        for (i, c) in s.chars().enumerate() {
            *t += 85 + (i as u64 * 37) % 40;
            out.push((*t, c));
        }
    };
    // (a burst: 20 keys at 25 a second - a word typed fast, a held key)
    let burst = |out: &mut Vec<(u64, char)>, t: &mut u64, s: &str| {
        for c in s.chars() {
            *t += 40;
            out.push((*t, c));
        }
    };
    steady(&mut out, &mut t, "ls -la /sdcard/Download && echo done");
    steady(&mut out, &mut t, &ENTER.to_string());
    burst(&mut out, &mut t, "grep -rn needle src/");
    steady(&mut out, &mut t, &format!("xx{BS}{BS} | head -n 20"));
    burst(&mut out, &mut t, "cat notes.txt | wc -l");
    steady(&mut out, &mut t, &ENTER.to_string());
    // (a pause, then more: the queue must not hold what came before)
    t += 1500;
    steady(&mut out, &mut t, "git status --short; git log -3");
    steady(&mut out, &mut t, &ENTER.to_string());
    out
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

fn key_up(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// The events one key makes, as egui-winit gives them.
fn events_of(c: char) -> Vec<egui::Event> {
    match c {
        BS => vec![key_ev(egui::Key::Backspace), key_up(egui::Key::Backspace)],
        ENTER => vec![key_ev(egui::Key::Enter), key_up(egui::Key::Enter)],
        ' ' => vec![
            key_ev(egui::Key::Space),
            egui::Event::Text(" ".into()),
            key_up(egui::Key::Space),
        ],
        c => vec![egui::Event::Text(c.to_string())],
    }
}

/// The view clicked (it takes the keys).
fn focus_view(g: &mut Gui, key: &DeviceKey) {
    let c = g.app.sessions[key].screen.view_rect.unwrap().center();
    let press = |pressed| egui::Event::PointerButton {
        pos: c,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    g.events = vec![egui::Event::PointerMoved(c), press(true)];
    g.frame();
    g.events = vec![press(false)];
    g.frame();
}

/// Types the script into the view, frame by frame at its times; every
/// notice the view showed meanwhile is gathered.
fn type_script(g: &mut Gui, key: &DeviceKey, keys: &[(u64, char)]) -> (Instant, Vec<String>) {
    let t0 = Instant::now();
    let shown = g.app.sessions[key].screen.frames_shown;
    let mut i = 0;
    let mut notices = Vec::new();
    let mut last: Option<(String, bool)> = None;
    while i < keys.len() {
        let now = t0.elapsed().as_millis() as u64;
        while i < keys.len() && keys[i].0 <= now {
            g.events.extend(events_of(keys[i].1));
            i += 1;
        }
        g.frame();
        // (the view keeps the focus while its pictures change)
        assert_eq!(
            g.ctx.memory(|m| m.focused()),
            g.app.sessions[key].screen.view_id,
            "the live view lost the keyboard's focus while typing"
        );
        let s = &g.app.sessions[key].screen;
        let n = s.notice.clone();
        if n.is_some() && n != last {
            notices.push(n.clone().unwrap().0);
        }
        last = n;
        if s.typing_behind > 0 {
            let note = format!("(behind {} ms)", s.typing_behind);
            if notices.last() != Some(&note) {
                notices.push(note);
            }
        }
    }
    notices.push(format!(
        "(pictures shown while typing: {})",
        g.app.sessions[key].screen.frames_shown - shown
    ));
    (t0, notices)
}

/// Waits (frames on) until `arrived` gives `want`, or the time is up; the
/// notices said meanwhile are added.
fn settle(
    g: &mut Gui,
    key: &DeviceKey,
    notices: &mut Vec<String>,
    limit: Duration,
    mut arrived: impl FnMut() -> String,
    want: &str,
) {
    let t = Instant::now();
    let mut last = g.app.sessions[key].screen.notice.clone();
    while t.elapsed() < limit && arrived() != want {
        g.frame();
        let n = g.app.sessions[key].screen.notice.clone();
        if n.is_some() && n != last {
            notices.push(n.clone().unwrap().0);
        }
        last = n;
    }
    // (a moment more: nothing may come twice)
    g.for_time(Duration::from_millis(300));
}

/// The typed stream as the script makes it (Backspace and Enter as keys).
fn sent(keys: &[(u64, char)]) -> String {
    keys.iter().map(|k| k.1).collect()
}

/// Sent against arrived: the counts, and each arrived key's delay from
/// when it was typed to when the phone did it.
struct Outcome {
    sent: usize,
    arrived: usize,
    missing: usize,
    in_order: bool,
    delay_p50_ms: u128,
    delay_max_ms: u128,
    /// Keys that took longer than 700 ms (the user's "it stops").
    late_keys: usize,
    dropped_notices: usize,
}

fn outcome(
    keys: &[(u64, char)],
    t0: Instant,
    arrivals: &[(Instant, String)],
    notices: &[String],
) -> Outcome {
    let want = sent(keys);
    let got: String = arrivals.iter().map(|a| a.1.as_str()).collect();
    let flat: Vec<(Instant, char)> = arrivals
        .iter()
        .flat_map(|(at, s)| s.chars().map(move |c| (*at, c)))
        .collect();
    // (each typed key matched to the next arrival of it, in order)
    let mut j = 0;
    let mut delays = Vec::new();
    for (t, c) in keys {
        if let Some(k) = flat[j..].iter().position(|(_, x)| x == c) {
            let at = flat[j + k].0;
            let typed = t0 + Duration::from_millis(*t);
            delays.push(at.saturating_duration_since(typed).as_millis());
            j += k + 1;
        }
    }
    let mut sorted = delays.clone();
    sorted.sort_unstable();
    Outcome {
        sent: want.chars().count(),
        arrived: got.chars().count(),
        missing: want.chars().count() - delays.len(),
        in_order: got == want,
        delay_p50_ms: sorted.get(sorted.len() / 2).copied().unwrap_or(0),
        delay_max_ms: sorted.last().copied().unwrap_or(0),
        late_keys: delays.iter().filter(|d| **d > 700).count(),
        dropped_notices: notices
            .iter()
            .filter(|n| n.contains("dropped") || n.contains("not typed"))
            .count(),
    }
}

fn report(what: &str, o: &Outcome, notices: &[String]) {
    eprintln!(
        "[{what}] sent {} keys, arrived {}, missing {}, exactly in order: {}; \
         delay typed->done p50 {} ms, max {} ms, keys later than 700 ms: {}; drop notices: {}",
        o.sent,
        o.arrived,
        o.missing,
        o.in_order,
        o.delay_p50_ms,
        o.delay_max_ms,
        o.late_keys,
        o.dropped_notices
    );
    for n in notices.iter().take(6) {
        eprintln!("[{what}]   notice: {n}");
    }
}

fn assert_all_once_in_order(what: &str, keys: &[(u64, char)], got: &str, notices: &[String]) {
    let want = sent(keys);
    assert_eq!(
        got, want,
        "{what}: every key once and in order (notices: {notices:?})"
    );
    assert!(
        !notices
            .iter()
            .any(|n| n.contains("dropped") || n.contains("not typed")),
        "{what}: nothing dropped: {notices:?}"
    );
}

// ---------------------------------------------------------------------------
// the three ways typing goes
// ---------------------------------------------------------------------------

/// The companion's arrivals: input.text's text, input.key's Backspace,
/// input.enter's Enter - each when it was done.
fn companion_arrivals(f: &FakeServer, id: u64) -> Vec<(Instant, String)> {
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let c = p.companion.as_ref().unwrap();
    c.input_log
        .iter()
        .filter(|(_, _, _, done)| *done)
        .filter_map(|(at, m, params, _)| {
            let s = match m.as_str() {
                "input.text" => params.get("text")?.as_str()?.to_owned(),
                "input.key" if params.get("key")?.as_str()? == "backspace" => {
                    let n = params.get("count").and_then(|v| v.as_u64()).unwrap_or(1);
                    BS.to_string().repeat(n as usize)
                }
                "input.enter" => ENTER.to_string(),
                _ => return None,
            };
            Some((*at, s))
        })
        .collect()
}

/// `adb shell input`'s arrivals: `input text` (its %s a space), Enter and
/// Backspace as key events.
fn adb_arrivals(f: &FakeServer, id: u64) -> Vec<(Instant, String)> {
    let p = f.phone(id);
    let p = p.lock().unwrap();
    p.input_log
        .iter()
        .filter_map(|(at, words)| {
            let s = match words.strip_prefix("text ") {
                Some(t) => t.replace("%s", " "),
                None => words
                    .strip_prefix("keyevent ")?
                    .split(' ')
                    .map(|c| match c {
                        "66" => ENTER,
                        "67" => BS,
                        _ => '?',
                    })
                    .collect(),
            };
            Some((*at, s))
        })
        .collect()
}

/// The fast mode's helper's arrivals: TEXT, and KEY downs of Enter and
/// Backspace.
fn fast_arrivals(f: &FakeServer, id: u64) -> Vec<(Instant, String)> {
    let p = f.phone(id);
    let p = p.lock().unwrap();
    p.mirror
        .controls_at
        .iter()
        .filter_map(|(at, t, body)| {
            let s = match t {
                3 => String::from_utf8_lossy(body).into_owned(),
                2 if body.len() >= 5 && body[0] == 0 => {
                    match u32::from_be_bytes([body[1], body[2], body[3], body[4]]) {
                        66 => ENTER.to_string(),
                        67 => BS.to_string(),
                        _ => return None,
                    }
                }
                _ => return None,
            };
            Some((*at, s))
        })
        .collect()
}

fn joined(a: &[(Instant, String)]) -> String {
    a.iter().map(|x| x.1.as_str()).collect()
}

/// The live view through the companion, its every input.text taking
/// `text_ms` on the phone (accessibility work on a real phone: 50-300 ms).
fn run_companion(text_ms: u64, other_ms: u64) -> (Outcome, String, Vec<String>, Vec<(u64, char)>) {
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.call_delay_ms.insert("input.text".into(), text_ms);
    c.call_delay_ms.insert("input.key".into(), text_ms);
    c.call_delay_ms.insert("input.focus".into(), other_ms);
    c.call_delay_ms.insert("window.foreground".into(), other_ms);
    let id = f.add_phone("TYPEC", Phone::new("Pixel_9").with_companion(c));
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(20), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(500));
    let keys = script();
    let (t0, mut notices) = type_script(&mut g, &key, &keys);
    let want = sent(&keys);
    settle(
        &mut g,
        &key,
        &mut notices,
        Duration::from_secs(20),
        || joined(&companion_arrivals(&f, id)),
        &want,
    );
    let arrivals = companion_arrivals(&f, id);
    let o = outcome(&keys, t0, &arrivals, &notices);
    (o, joined(&arrivals), notices, keys)
}

/// The live view without the companion (screenshots, keys by `adb shell
/// input`), every `input` taking `input_ms` and every `dumpsys` (the look
/// at the window in front before input) `dumpsys_ms`.
fn run_adb(input_ms: u64, dumpsys_ms: u64) -> (Outcome, String, Vec<String>, Vec<(u64, char)>) {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.cmd_delay_ms.insert("input".into(), input_ms);
    p.cmd_delay_ms.insert("dumpsys".into(), dumpsys_ms);
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("TYPEA", p);
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(30), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(1500));
    let keys = script();
    let (t0, mut notices) = type_script(&mut g, &key, &keys);
    let want = sent(&keys);
    settle(
        &mut g,
        &key,
        &mut notices,
        Duration::from_secs(30),
        || joined(&adb_arrivals(&f, id)),
        &want,
    );
    let arrivals = adb_arrivals(&f, id);
    let o = outcome(&keys, t0, &arrivals, &notices);
    (o, joined(&arrivals), notices, keys)
}

fn helper_jar() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let dir = buddy_fake::scratch::shared(format!("buddy-typing-jar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jar = dir.join(axross_android_buddy::fastmode::jar_name(
            axross_android_buddy::fastmode::MIRROR_RELEASE,
        ));
        std::fs::write(&jar, buddy_fake::mirror::JAR).unwrap();
        // SAFETY: set once, before any worker reads them (serial())
        unsafe {
            std::env::set_var("BUDDY_MIRROR_JAR", &jar);
            std::env::set_var(
                "BUDDY_MIRROR_TEST_PIN",
                buddy_fake::companion::sha256_hex(buddy_fake::mirror::JAR),
            );
        }
    });
}

/// The fast mode (the helper injects at once), the look at the window in
/// front (`dumpsys window`) taking `dumpsys_ms`.
fn run_fast(dumpsys_ms: u64) -> (Outcome, String, Vec<String>, Vec<(u64, char)>) {
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p.cmd_delay_ms.insert("dumpsys".into(), dumpsys_ms);
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("TYPEF", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(500));
    let keys = script();
    let (t0, mut notices) = type_script(&mut g, &key, &keys);
    let want = sent(&keys);
    settle(
        &mut g,
        &key,
        &mut notices,
        Duration::from_secs(20),
        || joined(&fast_arrivals(&f, id)),
        &want,
    );
    let arrivals = fast_arrivals(&f, id);
    let o = outcome(&keys, t0, &arrivals, &notices);
    (o, joined(&arrivals), notices, keys)
}

/// Through the companion, input.text taking 150 ms on the phone (an
/// accessibility insert in a busy app) and its other calls 20 ms.
#[test]
fn typing_through_the_companion_on_a_slow_phone_loses_nothing() {
    let _s = serial();
    let (o, got, notices, keys) = run_companion(150, 20);
    report("companion 150 ms", &o, &notices);
    assert_all_once_in_order("companion", &keys, &got, &notices);
}

/// By `adb shell input` (no companion), each `input` taking 250 ms and the
/// look at the window in front 300 ms - a real phone's times.
#[test]
fn typing_by_adb_input_on_a_slow_phone_loses_nothing() {
    let _s = serial();
    let (o, got, notices, keys) = run_adb(250, 300);
    report("adb input 250 ms, dumpsys 300 ms", &o, &notices);
    assert_all_once_in_order("adb input", &keys, &got, &notices);
}

/// The fast mode: the helper types at once, but the look at the window in
/// front before input (`dumpsys window`, no companion to ask) takes 600 ms.
#[test]
fn typing_in_the_fast_mode_on_a_slow_phone_loses_nothing() {
    let _s = serial();
    let (o, got, notices, keys) = run_fast(600);
    report("fast mode, dumpsys 600 ms", &o, &notices);
    assert_all_once_in_order("fast mode", &keys, &got, &notices);
}

/// Through the companion into a heavy app: input.text takes 400 ms.
#[test]
fn typing_through_the_companion_into_a_very_slow_app_loses_nothing() {
    let _s = serial();
    let (o, got, notices, keys) = run_companion(400, 40);
    report("companion 400 ms", &o, &notices);
    assert_all_once_in_order("companion 400 ms", &keys, &got, &notices);
    // (the view said typing is behind, rather than nothing)
    assert!(
        notices.iter().any(|n| n.starts_with("(behind")),
        "{notices:?}"
    );
}

// ---------------------------------------------------------------------------
// the pieces: joined in order, never cut
// ---------------------------------------------------------------------------

#[test]
fn queued_text_is_joined_in_order_and_nothing_else_moves() {
    use axross_android_buddy::link::{Cmd2, TEXT_PIECE_MAX, coalesce_text};
    let t0 = Instant::now();
    let t1 = t0 + Duration::from_millis(5);
    let q = vec![
        (t0, Cmd2::Text("ab".into())),
        (t1, Cmd2::Text("c ".into())),
        (t1, Cmd2::Key(67)),
        (t1, Cmd2::Text("ä€".into())),
        (t1, Cmd2::Text("@".into())),
        (t1, Cmd2::Enter { shift: false }),
        (t1, Cmd2::Paste("p".into())),
        (t1, Cmd2::Text("z".into())),
    ];
    let out = coalesce_text(q);
    let cmds: Vec<Cmd2> = out.iter().map(|x| x.1.clone()).collect();
    assert_eq!(
        cmds,
        vec![
            Cmd2::Text("abc ".into()),
            Cmd2::Key(67),
            Cmd2::Text("ä€@".into()),
            Cmd2::Enter { shift: false },
            Cmd2::Paste("p".into()),
            Cmd2::Text("z".into()),
        ]
    );
    // (a joined piece keeps its first part's time: its wait counts)
    assert_eq!(out[0].0, t0);
    // (no piece grows past TEXT_PIECE_MAX: the rest is a piece of its own)
    let big: Vec<(Instant, Cmd2)> = (0..3)
        .map(|_| (t0, Cmd2::Text("x".repeat(TEXT_PIECE_MAX / 2 + 1))))
        .collect();
    let out = coalesce_text(big);
    assert_eq!(out.len(), 3);
    let total: usize = out
        .iter()
        .map(|(_, c)| match c {
            Cmd2::Text(t) => t.len(),
            _ => 0,
        })
        .sum();
    assert_eq!(total, 3 * (TEXT_PIECE_MAX / 2 + 1));
}

#[test]
fn long_text_goes_in_pieces_cut_between_characters() {
    use axross_android_buddy::link::text_chunks;
    let t = "aä€😀".repeat(500);
    let parts = text_chunks(&t, 4096);
    assert!(parts.len() > 1);
    assert!(parts.iter().all(|p| p.len() <= 4096 && !p.is_empty()));
    assert_eq!(parts.concat(), t);
    assert_eq!(text_chunks("", 4096), Vec::<String>::new());
    assert_eq!(text_chunks("😀😀", 1), vec!["😀", "😀"]);
}

// ---------------------------------------------------------------------------
// what is typed arrives as typed: special characters, umlauts, AltGr, IME
// ---------------------------------------------------------------------------

/// A key with AltGr held, as egui-winit gives it: the Key event (on
/// Windows AltGr can come as Ctrl+Alt) and the character as Text.
fn altgr(key: egui::Key, ch: &str, ctrl_too: bool) -> Vec<egui::Event> {
    let modifiers = egui::Modifiers {
        alt: true,
        ctrl: ctrl_too,
        command: ctrl_too,
        ..Default::default()
    };
    vec![
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        },
        egui::Event::Text(ch.into()),
    ]
}

fn special_events() -> (Vec<Vec<egui::Event>>, String) {
    let mut evs: Vec<Vec<egui::Event>> = Vec::new();
    let mut want = String::new();
    for t in ["Grüße ", "äöüÄÖÜß ", "€ ", "ñ ", "😀 "] {
        evs.push(vec![egui::Event::Text(t.into())]);
        want.push_str(t);
    }
    for (k, c, ctrl) in [
        (egui::Key::Q, "@", false),
        (egui::Key::Num7, "{", true),
        (egui::Key::Num8, "[", false),
        (egui::Key::Num9, "]", true),
        (egui::Key::Num0, "}", false),
        (egui::Key::Minus, "\\", true),
        (egui::Key::Plus, "~", false),
        (egui::Key::E, "€", true),
    ] {
        evs.push(altgr(k, c, ctrl));
        want.push_str(c);
    }
    // (a dead key's accent composed by an input method)
    evs.push(vec![egui::Event::Ime(egui::ImeEvent::Commit("ê".into()))]);
    want.push('ê');
    let shell = " a%sb 'q' \"d\" $HOME `x`; & | < > ( ) * ? # !";
    evs.push(vec![egui::Event::Text(shell.into())]);
    want.push_str(shell);
    (evs, want)
}

fn type_events(g: &mut Gui, evs: Vec<Vec<egui::Event>>) {
    for e in evs {
        g.events = e;
        g.frame();
        g.for_time(Duration::from_millis(40));
    }
}

/// Umlauts, emoji, AltGr's characters (with Ctrl+Alt on the Key event, as
/// Windows may give it), an IME's commit and the shell's characters go
/// through the companion exactly as typed - none twice, none lost.
#[test]
fn special_characters_umlauts_and_altgr_arrive_as_typed_through_the_companion() {
    let _s = serial();
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.call_delay_ms.insert("input.text".into(), 80);
    let id = f.add_phone("TYPES", Phone::new("Pixel_9").with_companion(c));
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(20), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(300));
    let (evs, want) = special_events();
    type_events(&mut g, evs);
    let mut notices = Vec::new();
    settle(
        &mut g,
        &key,
        &mut notices,
        Duration::from_secs(10),
        || joined(&companion_arrivals(&f, id)),
        &want,
    );
    assert_eq!(joined(&companion_arrivals(&f, id)), want, "{notices:?}");
}

/// The same in the fast mode (the helper's TEXT carries UTF-8).
#[test]
fn special_characters_umlauts_and_altgr_arrive_as_typed_in_the_fast_mode() {
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("TYPESF", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(300));
    let (evs, want) = special_events();
    type_events(&mut g, evs);
    let mut notices = Vec::new();
    settle(
        &mut g,
        &key,
        &mut notices,
        Duration::from_secs(10),
        || joined(&fast_arrivals(&f, id)),
        &want,
    );
    assert_eq!(joined(&fast_arrivals(&f, id)), want, "{notices:?}");
}

/// `adb shell input text`: the shell's characters and a typed "%s" arrive
/// exactly (spaces as %s, a "%" before an "s" in calls of their own).
#[test]
fn shell_characters_arrive_as_typed_by_adb_input() {
    let _s = serial();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.cmd_delay_ms.insert("input".into(), 120);
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("TYPESA", p);
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(30), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(1000));
    // (">" first: the first piece begins with it - a quoted '>' is an
    // argument, never a redirection)
    let want = "> a%sb 'q' \"d\" $HOME `x`; & | < > ( ) * ? # ! 100% sure";
    let evs: Vec<Vec<egui::Event>> = want
        .chars()
        .map(|c| vec![egui::Event::Text(c.to_string())])
        .collect();
    for e in evs {
        g.events = e;
        g.frame();
    }
    let mut notices = Vec::new();
    settle(
        &mut g,
        &key,
        &mut notices,
        Duration::from_secs(15),
        || joined(&adb_arrivals(&f, id)),
        want,
    );
    assert_eq!(joined(&adb_arrivals(&f, id)), want, "{notices:?}");
}

// ---------------------------------------------------------------------------
// the focus stays on the view
// ---------------------------------------------------------------------------

fn frame_at(g: &mut Gui, width: f32, events: Vec<egui::Event>) {
    let raw = egui::RawInput {
        events,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 800.0),
        )),
        ..Default::default()
    };
    let app = &mut g.app;
    let mut out = g.ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    std::thread::sleep(Duration::from_millis(15));
}

/// Clicked once, the view keeps the keyboard's focus while pictures come,
/// while the link reconnects (a state and a notice shown above it), when
/// the view is stopped and started again, and when the window gets narrow
/// (the side panel goes below the view) and wide again.
#[test]
fn the_view_keeps_the_focus_across_pictures_restarts_and_layouts() {
    use axross_android_buddy::link::LinkEvent;
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("FOCUS", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    focus_view(&mut g, &key);
    let focused = |g: &Gui| g.ctx.memory(|m| m.focused()) == g.app.sessions[&key].screen.view_id;
    assert!(focused(&g), "a click gives the view the focus");
    let shown = g.app.sessions[&key].screen.frames_shown;
    // pictures (each key typed changes the bench screen's picture)
    for i in 0..40 {
        g.events = vec![egui::Event::Text(
            ((b'a' + (i % 26) as u8) as char).to_string(),
        )];
        g.frame();
        assert!(focused(&g), "lost with picture {i}");
    }
    g.until(Duration::from_secs(10), "new pictures", |a| {
        a.sessions[&key].screen.frames_shown > shown + 2
    });
    assert!(focused(&g));
    // a reconnect said above the view, and a notice
    {
        let s = &mut g.app.sessions.get_mut(&key).unwrap().screen;
        s.event(LinkEvent::State(LinkState::Reconnecting, "a moment".into()));
        s.event(LinkEvent::Done("Tap".into(), Err("a long notice".into())));
    }
    for _ in 0..10 {
        g.frame();
        assert!(focused(&g), "lost while reconnecting");
    }
    // stopped and started again (the last picture stays)
    {
        let s = g.app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.screen.stop();
        s.screen.fast = true;
        s.screen.start(&g.app.jobs, &key, &dev);
    }
    for _ in 0..10 {
        g.frame();
        assert!(focused(&g), "lost by a restart");
    }
    // narrow and wide again
    for w in [700.0, 700.0, 700.0, 1200.0, 1200.0] {
        frame_at(&mut g, w, Vec::new());
        assert!(focused(&g), "lost at a width of {w}");
    }
    // and typing still goes
    g.until(Duration::from_secs(20), "streaming again", |a| {
        a.sessions[&key].screen.state == LinkState::Streaming
    });
    g.events = vec![egui::Event::Text("Z".into())];
    g.frame();
    g.until(Duration::from_secs(5), "typed after it all", |_| {
        joined(&fast_arrivals(&f, id)).ends_with('Z')
    });
}

// ---------------------------------------------------------------------------
// the guards: typing waits longer only where it can't land elsewhere
// ---------------------------------------------------------------------------

/// Without the companion (no field check), a piece that waited past the
/// 1 s limit goes only into the app the run began in: another app in
/// front by then - it is dropped and the run held, said.
#[test]
fn a_late_piece_never_goes_into_another_app() {
    let _s = serial();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("GUARD1", p);
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(30), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(1000));
    g.events = vec![egui::Event::Text("abc".into())];
    g.frame();
    g.until(Duration::from_secs(5), "abc", |_| {
        joined(&adb_arrivals(&f, id)) == "abc"
    });
    // another app comes to the front, and `input` turns slow: the next
    // piece waits behind the one before it, past a second
    {
        let ph = f.phone(id);
        let mut ph = ph.lock().unwrap();
        ph.dumpsys.insert(
            "window windows".into(),
            "  mCurrentFocus=Window{1 u0 com.bank.app/com.bank.app.Pay}\n".into(),
        );
        ph.cmd_delay_ms.insert("input".into(), 1600);
    }
    g.events = vec![egui::Event::Text("d".into())];
    g.frame();
    g.for_time(Duration::from_millis(200));
    g.events = vec![egui::Event::Text("e".into())];
    g.frame();
    g.for_time(Duration::from_millis(4500));
    let got = joined(&adb_arrivals(&f, id));
    let s = &g.app.sessions[&key].screen;
    assert!(
        !got.contains('e'),
        "a late piece went into another app: {got:?}"
    );
    assert!(s.typing_held, "the run is held, said in the view");
    assert!(
        s.notice
            .as_ref()
            .is_some_and(|(t, e)| *e && t.contains("dropped")),
        "{:?}",
        s.notice
    );
}

/// A tap that waited past the 1 s limit is dropped (chaos BUG-15) - and
/// typing after it is held: it would go to the field the tap meant to
/// leave.
#[test]
fn typing_after_a_dropped_tap_is_held() {
    use axross_android_buddy::link::Cmd2;
    let _s = serial();
    let f = FakeServer::start();
    let id = f.add_phone(
        "GUARD2",
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
    );
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(20), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(300));
    g.events = vec![egui::Event::Text("one ".into())];
    g.frame();
    g.until(Duration::from_secs(5), "one", |_| {
        joined(&companion_arrivals(&f, id)) == "one "
    });
    {
        // the phone answers nothing for 1.3 s; a tap and a word wait
        let phone = f.phone(id);
        let _slow = phone.lock().unwrap();
        g.app.sessions[&key]
            .screen
            .send(Cmd2::ClipboardSet("x".into()));
        std::thread::sleep(Duration::from_millis(50));
        g.app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.2));
        g.events = vec![egui::Event::Text("two".into())];
        g.frame();
        g.for_time(Duration::from_millis(1300));
    }
    g.for_time(Duration::from_millis(1500));
    let got = joined(&companion_arrivals(&f, id));
    assert_eq!(got, "one ", "typed after a dropped tap");
    assert!(g.app.sessions[&key].screen.typing_held);
    // a click into the view: typing goes again
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(300));
    g.events = vec![egui::Event::Text("three".into())];
    g.frame();
    g.until(Duration::from_secs(5), "three", |_| {
        joined(&companion_arrivals(&f, id)).ends_with("three")
    });
    g.for_time(Duration::from_millis(300));
    assert!(!g.app.sessions[&key].screen.typing_held);
}

// ---------------------------------------------------------------------------
// input to picture, by stage
// ---------------------------------------------------------------------------

/// The view's "input to picture" is told by stage: the wait, the look at
/// the window in front, the call that injects it, the phone, decoding,
/// showing - each as the fake phone was made to take it, and together
/// the whole.
#[test]
fn input_to_picture_is_told_by_stage() {
    use axross_android_buddy::link::Cmd2;
    let _s = serial();
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.call_delay_ms.insert("input.tap".into(), 120);
    c.call_delay_ms.insert("window.foreground".into(), 40);
    let mut p = Phone::new("Pixel_9").with_companion(c);
    p.bench = Some(BenchScreen::new(270, 600, 8));
    f.add_phone("STAGES", p);
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(20), "pictures", |a| {
        a.sessions[&key].screen.frames_shown > 3
    });
    // (idle a moment: the look at the window in front is not fresh)
    g.for_time(Duration::from_millis(500));
    g.app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.5));
    let t = Instant::now();
    while g.app.sessions[&key].screen.input_stages.is_none() && t.elapsed() < Duration::from_secs(5)
    {
        g.frame();
    }
    let s = &g.app.sessions[&key].screen;
    assert!(
        s.input_stages.is_some(),
        "no stages: tap_to_photon {:?}, notice {:?}",
        s.tap_to_photon,
        s.notice
    );
    let s = &g.app.sessions[&key].screen;
    let st = s.input_stages.unwrap();
    eprintln!(
        "input to picture {} ms: {}",
        s.tap_to_photon.unwrap(),
        st.text()
    );
    assert!(st.look >= 40, "{st:?}");
    assert!(st.inject >= 120, "{st:?}");
    assert!(st.wait < 200, "{st:?}");
    let sum = st.wait + st.look + st.inject + st.phone + st.decode + st.show;
    // (the stages after the call may overlap it: never more than the whole)
    assert!(st.wait + st.look + st.inject <= st.total + 8, "{st:?}");
    // (each stage rounded down to its ms: a few ms apart at most)
    assert!(sum + 8 >= st.total, "{st:?}: the stages leave time out");
    assert_eq!(s.tap_to_photon, Some(st.total));
}

/// The same through the fast mode's (fake) helper: the touch goes to the
/// helper without waiting for it (inject ~0), and nothing waits for a look
/// at the window in front (a touch has none - the front watch is for keys).
#[test]
fn input_to_picture_by_stage_in_the_fast_mode() {
    use axross_android_buddy::link::{Cmd2, TouchPhase};
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    f.add_phone("STAGESF", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.frames_shown > 3
    });
    g.for_time(Duration::from_millis(500));
    for (i, phase) in [TouchPhase::Down, TouchPhase::Up].into_iter().enumerate() {
        g.app.sessions[&key]
            .screen
            .send(Cmd2::Touch(phase, 0.5, 0.5));
        let t = Instant::now();
        while g.app.sessions[&key].screen.input_stages.is_none()
            && t.elapsed() < Duration::from_secs(5)
        {
            g.frame();
        }
        let s = &g.app.sessions[&key].screen;
        let st = s.input_stages.expect("stages");
        eprintln!(
            "fast mode, touch {i}: input to picture {} ms: {}",
            st.total,
            st.text()
        );
        assert!(st.inject < 50, "the helper is not waited for: {st:?}");
        assert!(st.look < 50, "a touch waits for no look: {st:?}");
        g.app.sessions.get_mut(&key).unwrap().screen.input_stages = None;
    }
}

// ---------------------------------------------------------------------------
// touches as they happen: never on the companion's own screen
// ---------------------------------------------------------------------------

fn touches(f: &FakeServer, id: u64) -> usize {
    f.phone(id)
        .lock()
        .unwrap()
        .mirror
        .controls_at
        .iter()
        .filter(|(_, t, _)| *t == 1)
        .count()
}

/// The fast mode's touches (a tap is one: down, up) are checked against
/// the window in front like taps and keys (012-security L4): on the
/// companion's own screen nothing of the stroke is done, said; elsewhere
/// the stroke goes - first, before what was typed after it.
#[test]
fn touches_never_land_on_the_companions_own_screen_in_the_fast_mode() {
    use axross_android_buddy::link::{Cmd2, TouchPhase};
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    let own = format!(
        "  mCurrentFocus=Window{{9 u0 {}/{}.MainActivity}}\n",
        buddy_companion::setup::PACKAGE,
        buddy_companion::setup::PACKAGE
    );
    p.dumpsys.insert("window windows".into(), own);
    let id = f.add_phone("OWNTOUCH", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    let before = touches(&f, id);
    let stroke = |g: &mut Gui| {
        let s = &g.app.sessions[&key].screen;
        s.send(Cmd2::Touch(TouchPhase::Down, 0.5, 0.5));
        s.send(Cmd2::Touch(TouchPhase::Move, 0.5, 0.6));
        s.send(Cmd2::Touch(TouchPhase::Up, 0.5, 0.6));
    };
    stroke(&mut g);
    g.for_time(Duration::from_millis(1500));
    let n = g.app.sessions[&key].screen.notice.clone();
    assert_eq!(
        touches(&f, id),
        before,
        "a touch on the companion's own screen: {n:?}"
    );
    assert!(
        n.as_ref()
            .is_some_and(|(t, e)| *e && t.contains("companion's own screen")),
        "{n:?}"
    );
    // another app in front: the stroke goes, and what is typed after it
    // comes after it
    f.phone(id)
        .lock()
        .unwrap()
        .dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    g.for_time(Duration::from_millis(800));
    stroke(&mut g);
    g.app.sessions[&key].screen.send(Cmd2::Text("x".into()));
    g.until(Duration::from_secs(5), "the stroke and the text", |_| {
        fast_arrivals(&f, id).iter().any(|a| a.1 == "x")
    });
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let order: Vec<u8> = p
        .mirror
        .controls_at
        .iter()
        .map(|c| c.1)
        .filter(|t| *t == 1 || *t == 3)
        .collect();
    let tail = &order[order.len() - 4..];
    assert_eq!(
        tail,
        &[1, 1, 1, 3],
        "the stroke whole, then the text: {order:?}"
    );
}

/// A touch after a quiet while (no fresh look yet) waits for the front
/// watch's look - on its worker, not on the link's thread - and goes.
#[test]
fn a_touch_after_a_quiet_while_waits_for_its_look_and_goes() {
    use axross_android_buddy::link::{Cmd2, TouchPhase};
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    p.cmd_delay_ms.insert("dumpsys".into(), 400);
    let id = f.add_phone("QUIETTOUCH", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    g.for_time(Duration::from_millis(1000));
    let before = touches(&f, id);
    let t = Instant::now();
    g.app.sessions[&key]
        .screen
        .send(Cmd2::Touch(TouchPhase::Down, 0.5, 0.5));
    g.app.sessions[&key]
        .screen
        .send(Cmd2::Touch(TouchPhase::Up, 0.5, 0.5));
    g.until(Duration::from_secs(5), "the touch", |_| {
        touches(&f, id) >= before + 2
    });
    let took = t.elapsed();
    eprintln!("a touch after a quiet while: {took:?} (a look takes 400 ms)");
    assert!(took < Duration::from_millis(1000), "{took:?}");
}

/// Review 0.2.2 release, R-3: the first piece of typing after a tap is
/// bound to no field yet - it waits only the 1 s limit through the
/// companion, never the typing run's 5 s: by the time it would land,
/// another app's field could have the focus (a dialog, a heads-up).
#[test]
fn a_first_piece_after_a_tap_never_waits_into_another_app() {
    use axross_android_buddy::link::Cmd2;
    use buddy_fake::FakeField;
    let _s = serial();
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    let chat = FakeField::chat("org.example.chat", 1);
    c.focus = Some(chat.clone());
    let id = f.add_phone("GUARDR3", Phone::new("Pixel_9").with_companion(c));
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(20), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(300));
    // a tap: the next piece begins a new run, bound where it lands
    g.app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.4));
    g.for_time(Duration::from_millis(400));
    let bank = FakeField::chat("com.bank.app", 2);
    {
        // the phone answers nothing for 1.6 s; meanwhile another app's
        // field comes to the front
        let phone = f.phone(id);
        let mut p = phone.lock().unwrap();
        g.events = vec![egui::Event::Text("secret".into())];
        g.frame();
        g.for_time(Duration::from_millis(1600));
        p.companion.as_mut().unwrap().focus = Some(bank.clone());
    }
    g.for_time(Duration::from_millis(2500));
    let got = joined(&companion_arrivals(&f, id));
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let typed = &p.companion.as_ref().unwrap().typed;
    assert!(
        !typed.get(&bank.name).is_some_and(|t| t.contains("secret")),
        "typed into another app's field: {typed:?}"
    );
    assert!(!got.contains("secret"), "a late first piece went: {got:?}");
}

/// Review 0.2.2 release, M-2: in the fast mode too, typing after a dropped
/// tap is held - the rest of the run and its Enter go nowhere until the
/// user clicks into the view again.
#[test]
fn typing_after_a_dropped_tap_is_held_in_the_fast_mode() {
    use axross_android_buddy::link::Cmd2;
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("GUARDF", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(500));
    g.events = vec![egui::Event::Text("one ".into())];
    g.frame();
    g.until(Duration::from_secs(5), "one", |_| {
        joined(&fast_arrivals(&f, id)) == "one "
    });
    // the look at the window in front takes 4 s (past every limit of a
    // look: C-1): a tap after a quiet while is dropped
    f.phone(id)
        .lock()
        .unwrap()
        .cmd_delay_ms
        .insert("dumpsys".into(), 4000);
    g.for_time(Duration::from_millis(3000));
    g.app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.4));
    g.until(
        Duration::from_secs(8),
        "the tap dropped, typing held",
        |a| a.sessions[&key].screen.typing_held,
    );
    f.phone(id).lock().unwrap().cmd_delay_ms.remove("dumpsys");
    g.for_time(Duration::from_millis(600));
    // typed after it, and its Enter: nothing goes
    g.events = vec![egui::Event::Text("two".into())];
    g.frame();
    g.app.sessions[&key]
        .screen
        .send(Cmd2::Enter { shift: false });
    g.for_time(Duration::from_millis(1500));
    assert_eq!(
        joined(&fast_arrivals(&f, id)),
        "one ",
        "typed or sent after a dropped tap"
    );
    assert!(g.app.sessions[&key].screen.typing_held);
}

/// Review 0.2.2 release, M9: a touch right after a look that saw the
/// companion's own screen (fresh: no wait for another) is refused at once
/// - the direct path, not only the held one.
#[test]
fn a_touch_right_after_a_look_at_the_own_screen_never_goes() {
    use axross_android_buddy::link::{Cmd2, TouchPhase};
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    let own = format!(
        "  mCurrentFocus=Window{{9 u0 {}/{}.MainActivity}}\n",
        buddy_companion::setup::PACKAGE,
        buddy_companion::setup::PACKAGE
    );
    p.dumpsys.insert("window windows".into(), own);
    let id = f.add_phone("OWNDIRECT", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    let before = touches(&f, id);
    // Back looks at the window in front (refused there), and a stroke
    // right behind it finds that look fresh
    let s = &g.app.sessions[&key].screen;
    s.send(Cmd2::Key(4));
    s.send(Cmd2::Touch(TouchPhase::Down, 0.5, 0.5));
    s.send(Cmd2::Touch(TouchPhase::Up, 0.5, 0.5));
    g.for_time(Duration::from_millis(1500));
    assert_eq!(
        touches(&f, id),
        before,
        "a touch on the companion's own screen"
    );
}

/// A phone whose look at the window in front takes longer than the link's
/// own 700 ms limit (a slow phone, a slow CI runner): the front watch's
/// look - on its own worker, with its longer limit - says it, and nothing
/// typed is lost.
#[test]
fn typing_in_the_fast_mode_with_a_look_slower_than_its_limit_loses_nothing() {
    let _s = serial();
    let (o, got, notices, keys) = run_fast(900);
    report("fast mode, dumpsys 900 ms", &o, &notices);
    assert_all_once_in_order("fast mode, dumpsys 900 ms", &keys, &got, &notices);
}

/// Review 0.2.2 release, L-2: a phone whose look at the window in front
/// never comes in time - nothing typed goes (it could be the companion's
/// own screen), and that is said; never taken as "not the companion".
#[test]
fn typing_goes_nowhere_while_the_window_in_front_is_not_known() {
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("FRONTUNK", p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    focus_view(&mut g, &key);
    // the look stops answering in time, long enough for every recent one to
    // age out
    f.phone(id)
        .lock()
        .unwrap()
        .cmd_delay_ms
        .insert("dumpsys".into(), 4000);
    g.for_time(Duration::from_millis(4500));
    g.events = vec![egui::Event::Text("secret".into())];
    g.frame();
    let mut notices = Vec::new();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(4) {
        g.frame();
        if let Some((n, _)) = &g.app.sessions[&key].screen.notice
            && !notices.contains(n)
        {
            notices.push(n.clone());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        !joined(&fast_arrivals(&f, id)).contains("secret"),
        "typed with the window in front not known"
    );
    assert!(
        notices.iter().any(|n| n.contains("could not be read")),
        "{notices:?}"
    );
}

// ---------------------------------------------------------------------------
// review 0.2.2 confirmation, C-1: a slow look after a pause
// ---------------------------------------------------------------------------

/// The taps done: `input tap` (ADB input), or the fast mode's touches.
fn taps_done(f: &FakeServer, id: u64, fast: bool) -> usize {
    if fast {
        touches(f, id)
    } else {
        f.phone(id)
            .lock()
            .unwrap()
            .input_log
            .iter()
            .filter(|(_, w)| w.starts_with("tap "))
            .count()
    }
}

/// A phone whose look at the window in front (`dumpsys window windows`)
/// takes *look_ms* (an older phone, ADB over Wi-Fi): a click into the view
/// after a pause of 3 s, then typing - three times. Every click and every
/// key goes, and typing is never held. Then the companion's own screen in
/// front: a click and typing after a pause - nothing goes.
fn click_after_a_pause(fast: bool, look_ms: u64, serial_no: &str) {
    let what = format!(
        "{}, look {look_ms} ms",
        if fast { "fast mode" } else { "ADB input" }
    );
    if fast {
        fixture_decoder();
        helper_jar();
    }
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    if fast {
        p.bench = Some(BenchScreen::new(270, 600, 8));
    }
    p.cmd_delay_ms.insert("dumpsys".into(), look_ms);
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone(serial_no, p);
    let mut g = Gui::new(&f);
    let key = g.start(fast);
    g.until(Duration::from_secs(30), "a picture", |a| {
        let s = &a.sessions[&key].screen;
        s.has_picture() && (!fast || s.state == LinkState::Streaming)
    });
    let arrived = |f: &FakeServer| {
        joined(&if fast {
            fast_arrivals(f, id)
        } else {
            adb_arrivals(f, id)
        })
    };
    let mut want = String::new();
    let mut notices: Vec<String> = Vec::new();
    let mut held = false;
    let watch = |g: &mut Gui, notices: &mut Vec<String>, held: &mut bool| {
        let s = &g.app.sessions[&key].screen;
        *held |= s.typing_held;
        if let Some((n, _)) = &s.notice
            && !notices.contains(n)
        {
            notices.push(n.clone());
        }
    };
    for round in 0..3 {
        // (the pause: the front watch has no recent look any more)
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(3000) {
            g.frame();
            watch(&mut g, &mut notices, &mut held);
            std::thread::sleep(Duration::from_millis(15));
        }
        let taps = taps_done(&f, id, fast);
        focus_view(&mut g, &key);
        let word = format!("hello{round} ");
        g.events = vec![egui::Event::Text(word.clone())];
        g.frame();
        want.push_str(&word);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(8)
            && (arrived(&f) != want || taps_done(&f, id, fast) == taps)
        {
            g.frame();
            watch(&mut g, &mut notices, &mut held);
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            taps_done(&f, id, fast) > taps,
            "{what}: the click after a pause was not done ({notices:?})"
        );
        assert_eq!(
            arrived(&f),
            want,
            "{what}: typing after the click ({notices:?})"
        );
    }
    assert!(!held, "{what}: typing was held ({notices:?})");
    assert!(
        !notices
            .iter()
            .any(|n| n.contains("could not") || n.contains("not typed")),
        "{what}: {notices:?}"
    );
    // the companion's own screen in front, its look as slow: after a
    // pause, nothing clicked or typed goes there
    let own = format!(
        "  mCurrentFocus=Window{{9 u0 {}/{}.MainActivity}}\n",
        buddy_companion::setup::PACKAGE,
        buddy_companion::setup::PACKAGE
    );
    f.phone(id)
        .lock()
        .unwrap()
        .dumpsys
        .insert("window windows".into(), own);
    g.for_time(Duration::from_millis(3000));
    let taps = taps_done(&f, id, fast);
    focus_view(&mut g, &key);
    g.events = vec![egui::Event::Text("secret".into())];
    g.frame();
    g.for_time(Duration::from_millis(4000));
    assert_eq!(
        taps_done(&f, id, fast),
        taps,
        "{what}: a click landed on the companion's own screen"
    );
    assert!(
        !arrived(&f).contains("secret"),
        "{what}: typed into the companion's own screen"
    );
}

#[test]
fn a_click_after_a_pause_on_a_phone_with_a_900_ms_look_loses_nothing_by_adb_input() {
    let _s = serial();
    click_after_a_pause(false, 900, "SLOWLOOKA9");
}

#[test]
fn a_click_after_a_pause_on_a_phone_with_a_1200_ms_look_loses_nothing_by_adb_input() {
    let _s = serial();
    click_after_a_pause(false, 1200, "SLOWLOOKA12");
}

#[test]
fn a_click_after_a_pause_on_a_phone_with_a_900_ms_look_loses_nothing_in_the_fast_mode() {
    let _s = serial();
    click_after_a_pause(true, 900, "SLOWLOOKF9");
}

#[test]
fn a_click_after_a_pause_on_a_phone_with_a_1200_ms_look_loses_nothing_in_the_fast_mode() {
    let _s = serial();
    click_after_a_pause(true, 1200, "SLOWLOOKF12");
}

// ---------------------------------------------------------------------------
// review 0.2.2 confirmation: the mutation survivors' tests
// ---------------------------------------------------------------------------

/// The fast mode streaming on a phone with *front* in front; its key.
fn fast_phone(serial_no: &str, front: &str) -> (FakeServer, u64, Gui, DeviceKey) {
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p.dumpsys.insert("window windows".into(), front.into());
    let id = f.add_phone(serial_no, p);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    (f, id, g, key)
}

/// Frames for *d*, every notice the view shows gathered.
fn frames_noting(g: &mut Gui, key: &DeviceKey, d: Duration, notices: &mut Vec<String>) {
    let t = Instant::now();
    while t.elapsed() < d {
        g.frame();
        if let Some((n, _)) = &g.app.sessions[key].screen.notice
            && !notices.contains(n)
        {
            notices.push(n.clone());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// M19 (release L-2, touches): a touch while the look at the window in
/// front fails - and no look read recently - is not done: it could be the
/// companion's own screen.
#[test]
fn a_touch_while_the_window_in_front_is_not_known_is_not_done() {
    use axross_android_buddy::link::{Cmd2, TouchPhase};
    let _s = serial();
    let (f, id, mut g, key) = fast_phone("TOUCHUNK", TERMUX_FRONT);
    f.phone(id)
        .lock()
        .unwrap()
        .cmd_delay_ms
        .insert("dumpsys".into(), 4000);
    // (long enough for any look read before to age out)
    g.for_time(Duration::from_millis(4500));
    let before = touches(&f, id);
    let s = &g.app.sessions[&key].screen;
    s.send(Cmd2::Touch(TouchPhase::Down, 0.5, 0.5));
    s.send(Cmd2::Touch(TouchPhase::Up, 0.5, 0.5));
    let mut notices = Vec::new();
    frames_noting(&mut g, &key, Duration::from_secs(5), &mut notices);
    assert_eq!(
        touches(&f, id),
        before,
        "a touch with the window in front not known: {notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|n| n.contains("could not be read") || n.contains("could not be looked at")),
        "{notices:?}"
    );
}

/// M15 (2b5922a's bound): inside a running typing run, a look that stops
/// coming stands in for the next ones only as long as LOOK_KEPT (2.7 s
/// from its start) - after that a piece is not typed, and that is said.
#[test]
fn a_running_run_stops_typing_when_its_last_look_is_too_old() {
    let _s = serial();
    let (f, id, mut g, key) = fast_phone("KEPTBOUND", TERMUX_FRONT);
    // (the setup: a click into the view and a run's first piece. On a
    // starved machine the click's own look can miss its time - the click is
    // then rightly not done and typing held (a local run with the sandbox's
    // CPU throttled all the time): clicked and typed again then, three
    // times at most - what is asserted below is the run that went)
    let mut began = false;
    for _ in 0..3 {
        focus_view(&mut g, &key);
        g.for_time(Duration::from_millis(500));
        g.events = vec![egui::Event::Text("go ".into())];
        g.frame();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10)
            && !joined(&fast_arrivals(&f, id)).contains("go ")
        {
            g.frame();
        }
        if joined(&fast_arrivals(&f, id)).contains("go ") {
            began = true;
            break;
        }
    }
    assert!(
        began,
        "the run's first piece never went: {:?}",
        g.app.sessions[&key].screen.notice
    );
    // the look stops coming (4 s: past every limit); the run goes on, a
    // letter every 2 s (each after the link's own look for the one before
    // has timed out: none waits behind another)
    f.phone(id)
        .lock()
        .unwrap()
        .cmd_delay_ms
        .insert("dumpsys".into(), 4000);
    let switched = Instant::now();
    // (letters not in "go ")
    let letters: Vec<char> = ('A'..='D').collect();
    let mut notices = Vec::new();
    let mut late = Vec::new();
    for c in &letters {
        if switched.elapsed() > Duration::from_millis(3500) {
            late.push(*c);
        }
        g.events = vec![egui::Event::Text(c.to_string())];
        frames_noting(&mut g, &key, Duration::from_millis(2000), &mut notices);
    }
    frames_noting(&mut g, &key, Duration::from_secs(6), &mut notices);
    let got = joined(&fast_arrivals(&f, id));
    eprintln!("arrived {got:?}; typed late {late:?}; notices {notices:?}");
    assert!(!late.is_empty());
    assert!(
        !got.chars().any(|c| late.contains(&c)),
        "typed {got:?} with the last look older than its bound (late: {late:?})"
    );
    assert!(
        notices.iter().any(|n| n.contains("could not be read")),
        "{notices:?}"
    );
}

/// M17 (release L-5): a tap that was not done (ADB's `input` failed)
/// chose nothing - typing after it would go to the field before: held.
#[test]
fn typing_after_a_tap_that_failed_is_held() {
    use axross_android_buddy::link::Cmd2;
    let _s = serial();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.dumpsys
        .insert("window windows".into(), TERMUX_FRONT.into());
    let id = f.add_phone("TAPFAILS", p);
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(30), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    focus_view(&mut g, &key);
    g.for_time(Duration::from_millis(500));
    g.events = vec![egui::Event::Text("one ".into())];
    g.frame();
    g.until(Duration::from_secs(5), "one", |_| {
        joined(&adb_arrivals(&f, id)) == "one "
    });
    f.phone(id).lock().unwrap().input_fails = true;
    g.app.sessions[&key].screen.send(Cmd2::Tap(0.5, 0.4));
    g.until(
        Duration::from_secs(5),
        "the tap not done, typing held",
        |a| a.sessions[&key].screen.typing_held,
    );
    f.phone(id).lock().unwrap().input_fails = false;
    g.events = vec![egui::Event::Text("two".into())];
    g.frame();
    g.for_time(Duration::from_millis(1500));
    assert_eq!(
        joined(&adb_arrivals(&f, id)),
        "one ",
        "typed after a failed tap"
    );
    assert!(g.app.sessions[&key].screen.typing_held);
}

/// M11 (release L-3): a keyboard report (the HID keyboard) with a key down
/// that waited past the 1 s limit - behind a tap whose look took 1.3 s -
/// is let go instead: the key is never pressed late.
#[test]
fn a_late_hid_key_report_is_sent_as_let_go() {
    use axross_android_buddy::link::{Cmd2, HidCmd};
    let _s = serial();
    let (f, id, mut g, key) = fast_phone("HIDLATE", TERMUX_FRONT);
    let reports = |f: &FakeServer| -> Vec<Vec<u8>> {
        f.phone(id)
            .lock()
            .unwrap()
            .mirror
            .controls_at
            .iter()
            .filter(|(_, t, b)| *t == 12 && b.len() > 2)
            .map(|(_, _, b)| b[2..].to_vec())
            .collect()
    };
    g.app.sessions[&key]
        .screen
        .send(Cmd2::Hid(HidCmd::Keyboard(true)));
    g.for_time(Duration::from_millis(500));
    // (the look slow, and none recent: the tap's own look holds the link)
    f.phone(id)
        .lock()
        .unwrap()
        .cmd_delay_ms
        .insert("dumpsys".into(), 1300);
    g.for_time(Duration::from_millis(6000));
    let mut down = [0u8; 8];
    down[2] = 4; // 'a'
    let s = &g.app.sessions[&key].screen;
    s.send(Cmd2::Tap(0.5, 0.4));
    s.send(Cmd2::Hid(HidCmd::Report(down)));
    g.until(Duration::from_secs(6), "the report", |_| {
        !reports(&f).is_empty()
    });
    g.for_time(Duration::from_millis(500));
    let got = reports(&f);
    assert!(
        got.iter().all(|r| r.iter().all(|b| *b == 0)),
        "a key pressed late: {got:?}"
    );
}

/// Review 0.2.2 confirmation 2, C2-1: a companion that streams touches
/// (`input.touch`), after a pause. The user clicks into the view and types
/// at once; the companion's look at the window in front takes 1.4 s (or
/// 1.9 s) - its answer tells the chat app, as when the call began - and
/// 200 ms after the click a bank app comes to the front, its field
/// focused. What was typed waited behind the click's look: it keeps its
/// own age (1 s, R-3), and nothing is typed - not into the bank app, not
/// anywhere.
///
/// The click and the text are sent together, as the view sends them (not
/// a frame apart: on a slow runner one frame took 0.5 s, the text was then
/// made after the bank app came up and was rightly typed there within its
/// own 1 s - CI run 48549086145), and the phone is changed by a thread of
/// its own, not by the frames: the touch can be let go only by its look,
/// which ends at least *look_ms* after the text was made, so the text is
/// always older than its 1 s when it could go - at any runner's speed.
/// (The rule itself, with a mocked clock: link::credit_tests.)
fn bank_after_a_slow_companion_look(look_ms: u64, serial_no: &str) {
    use axross_android_buddy::link::{Cmd2, TouchPhase};
    use buddy_fake::FakeField;
    let mut c = FakeCompanion::new();
    c.stream_extras = true;
    let chat = FakeField::chat("org.example.chat", 1);
    c.focus = Some(chat.clone());
    c.foreground = "org.example.chat".into();
    let f = FakeServer::start();
    let id = f.add_phone(serial_no, Phone::new("Pixel_9").with_companion(c));
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(20), "a picture and touch", |a| {
        let s = &a.sessions[&key].screen;
        s.has_picture() && s.info.as_ref().is_some_and(|i| i.touch)
    });
    g.for_time(Duration::from_millis(500));
    let phone = f.phone(id);
    let set = move |apply: &dyn Fn(&mut FakeCompanion)| {
        apply(phone.lock().unwrap().companion.as_mut().unwrap())
    };
    set(&|c| {
        c.call_delay_ms.insert("window.foreground".into(), look_ms);
    });
    let bank = FakeField::chat("com.bank.app", 2);
    // the click and the text, as one burst
    let s = &g.app.sessions[&key].screen;
    s.send(Cmd2::Touch(TouchPhase::Down, 0.5, 0.5));
    s.send(Cmd2::Touch(TouchPhase::Up, 0.5, 0.5));
    s.send(Cmd2::Text("secret".into()));
    // the phone: the bank app in front 200 ms later, the look fast again
    // once *look_ms* have passed - on its own clock, whatever the frames
    // do: a look begun before that takes *look_ms*, one begun after it
    // begins *look_ms* after the text was made - either way the touch is
    // let go no sooner than *look_ms* (> 1 s) after the text
    let changes = {
        let (set, b) = (set.clone(), bank.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            set(&|c| {
                c.focus = Some(b.clone());
                c.foreground = "com.bank.app".into();
            });
            std::thread::sleep(Duration::from_millis(look_ms - 200));
            set(&|c| {
                c.call_delay_ms.remove("window.foreground");
            });
        })
    };
    let mut notices = Vec::new();
    frames_noting(
        &mut g,
        &key,
        Duration::from_millis(look_ms + 3000),
        &mut notices,
    );
    changes.join().unwrap();
    // (read, then the lock let go before anything is asserted)
    let (typed, texts) = {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let c = p.companion.as_ref().unwrap();
        (
            c.typed.clone(),
            c.input_log
                .iter()
                .filter(|(_, m, _, _)| m == "input.text")
                .count(),
        )
    };
    eprintln!("look {look_ms} ms: typed {typed:?}, notices {notices:?}");
    assert!(
        !typed.get(&bank.name).is_some_and(|t| t.contains("secret")),
        "look {look_ms} ms: typed into the bank app: {typed:?}"
    );
    assert!(
        texts == 0 && typed.values().all(|t| !t.contains("secret")),
        "look {look_ms} ms: typed {typed:?} ({texts} input.text) - it was older than 1 s"
    );
    assert!(notices.iter().any(|n| n.contains("dropped")), "{notices:?}");
}

#[test]
fn typing_after_a_click_never_lands_in_an_app_that_came_up_during_a_slow_companion_look() {
    let _s = serial();
    bank_after_a_slow_companion_look(1400, "BANKLOOK14");
    bank_after_a_slow_companion_look(1900, "BANKLOOK19");
}
