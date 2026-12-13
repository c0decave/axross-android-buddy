//! The Shell tab's terminal through the real widgets (egui_kittest), its
//! keys and pointer as egui events, against the fake phone's PTY shell
//! (docs/SHELL.md 5): typing and every key's bytes, the paste question and
//! bracketed paste, mouse reports and Shift around them, the wheel (the
//! scrollback, the alternate screen's arrows), selection and copy, search,
//! the root marker, run-as, a dropped file, reconnect without mixing
//! phones, history and privacy mode, recording (never on by default),
//! the screen reader's node. Every step of the window under a time
//! budget: the GUI never waits for the phone.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::term_session::ShellKind;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::shell::tab::{TabState, TermTab};
use axross_android_buddy::ui::shell::{Mode, RootState};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui::{Event, Key, Modifiers, PointerButton};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};

type State = Option<App>;

/// The longest one step of the window may take (wall clock, debug build,
/// a busy machine).
const STEP: Duration = Duration::from_millis(750);
/// The tests' waits on the workers (stretched on a loaded runner: the
/// frames stay measured - WAIT_SLACK in tests/gui.rs).
const WAIT: Duration = Duration::from_secs(60);

/// A file dropped from the desktop.
#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-shell-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn harness(
    addr: std::net::SocketAddr,
    home: PathBuf,
    settings: axross_android_buddy::settings::Settings,
) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 860.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home.clone(),
                        settings.clone(),
                    );
                    a.settings_file = home.join(".buddy-settings.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn step(h: &mut Harness<'_, State>) {
    let t = Instant::now();
    h.step();
    let used = t.elapsed();
    assert!(used < STEP, "a step of the window took {used:?}");
    std::thread::sleep(Duration::from_millis(10));
}

fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    loop {
        if h.state().as_ref().is_some_and(&done) {
            return;
        }
        assert!(t.elapsed() < WAIT, "not within {WAIT:?}: {what}");
        step(h);
    }
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

/// The phone opened and the Shell tab shown; its key.
fn shell_tab(h: &mut Harness<'_, State>) -> axross_android_buddy::jobs::DeviceKey {
    until(h, "opened", |a| {
        a.sessions.values().any(|s| s.device.is_some())
    });
    let key = app(h).selected.clone().unwrap();
    app_mut(h).sessions.get_mut(&key).unwrap().tab = Tab::Shell;
    step(h);
    key
}

fn term<'a>(h: &'a Harness<'_, State>, key: &axross_android_buddy::jobs::DeviceKey) -> &'a TermTab {
    let s = &app(h).sessions[key].shell;
    &s.tabs[s.active]
}

fn screen(h: &Harness<'_, State>, key: &axross_android_buddy::jobs::DeviceKey) -> String {
    term(h, key).term.screen_text()
}

/// A terminal opened with Ctrl+Shift+T, live at its prompt.
fn open_terminal(h: &mut Harness<'_, State>, key: &axross_android_buddy::jobs::DeviceKey) {
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::T);
    step(h);
    let k = key.clone();
    until(h, "the prompt", move |a| {
        let s = &a.sessions[&k].shell;
        s.tabs.get(s.active).is_some_and(|t| {
            t.state == TabState::Live && t.term.cursor_line_text().contains("fake:/ ")
        })
    });
}

/// Types a line, waits for the phone's echo of it (as a person typing
/// would see it), then Enter.
fn type_line(h: &mut Harness<'_, State>, text: &str) {
    h.event(Event::Text(text.into()));
    step(h);
    let want = text.to_owned();
    until(h, "the echo of the typed line", move |a| {
        a.selected.as_ref().is_some_and(|k| {
            let s = &a.sessions[k].shell;
            s.tabs
                .get(s.active)
                .is_some_and(|t| t.term.cursor_line_text().contains(&want))
        })
    });
    h.key_press(Key::Enter);
    step(h);
}

/// A menu's entry: the menu opened, its entry clicked.
fn menu(h: &mut Harness<'_, State>, menu: &str, entry: &str) {
    h.get_by_label(menu).click();
    for _ in 0..3 {
        step(h);
        if h.query_by_label(entry).is_some() {
            break;
        }
    }
    h.get_by_label(entry).click();
    step(h);
}

fn input_of(f: &FakeServer, id: u64) -> Vec<u8> {
    f.phone(id).lock().unwrap().pty.input.clone()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn typing_and_every_kind_of_key_reach_the_phone() {
    let f = FakeServer::start();
    let id = f.add_phone("KEYS", Phone::default());
    let mut h = harness(f.addr, tmpdir("keys"), Default::default());
    let key = shell_tab(&mut h);
    // the empty state's button opens one too; the key is what is tested
    assert_eq!(app(&h).sessions[&key].shell.mode, Mode::Terminal);
    open_terminal(&mut h, &key);
    type_line(&mut h, "echo hello-there");
    let k = key.clone();
    until(&mut h, "the echo's output", move |a| {
        let s = &a.sessions[&k].shell;
        s.tabs[s.active]
            .term
            .screen_text()
            .matches("hello-there")
            .count()
            >= 2
    });
    // Ctrl+C: egui's Copy on Linux and Windows (egui-winit turns it into
    // one), a plain key on macOS (Copy is ⌘C there) - the interrupt either way
    let mac = cfg!(target_os = "macos");
    if mac {
        h.key_press_modifiers(Modifiers::CTRL, Key::C);
    } else {
        h.event(Event::Copy);
    }
    h.key_press_modifiers(Modifiers::CTRL, Key::A);
    h.key_press(Key::ArrowUp);
    h.key_press(Key::F5);
    h.key_press(Key::Home);
    h.key_press_modifiers(Modifiers::CTRL, Key::ArrowRight);
    h.key_press(Key::Tab);
    h.key_press(Key::Escape);
    // Alt+b: Meta (ESC b), its text not typed again (macOS: Option types
    // its own characters - no Meta there)
    h.event(Event::Key {
        key: Key::B,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::ALT,
    });
    h.event(Event::Text("b".into()));
    // IME's committed text
    h.event(Event::Ime(egui::ImeEvent::Commit("日本".into())));
    step(&mut h);
    step(&mut h);
    // (review L2) Ctrl+- is the shell's ^_ while the terminal has the keys:
    // the window's scale stays
    h.key_press_modifiers(Modifiers::CTRL, Key::Minus);
    step(&mut h);
    assert_eq!(app(&h).settings.ui_scale, 1.0, "the scale took Ctrl+-");
    // Ctrl+Alt+f: Meta+Ctrl (ESC ^F) off macOS - on Windows once no text
    // followed it
    h.event(Event::Key {
        key: Key::F,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL | Modifiers::ALT,
    });
    for _ in 0..4 {
        step(&mut h);
    }
    let raw = input_of(&f, id);
    assert!(contains(&raw, b"\x1f"), "Ctrl+- as ^_");
    if !mac {
        assert!(contains(&raw, b"\x1b\x06"), "Ctrl+Alt+f as ESC ^F");
    }
    for (what, b) in [
        ("^C", b"\x03".as_slice()),
        ("^A", b"\x01"),
        ("up", b"\x1b[A"),
        ("F5", b"\x1b[15~"),
        ("Home", b"\x1b[H"),
        ("Ctrl+Right", b"\x1b[1;5C"),
        ("Tab", b"\t"),
        ("IME", "日本".as_bytes()),
    ] {
        assert!(
            contains(&raw, b),
            "{what} not sent: {:?}",
            String::from_utf8_lossy(&raw)
        );
    }
    if !mac {
        assert!(contains(&raw, b"\x1b\x1bb"), "Esc, then Alt+b as ESC b");
        assert!(
            !contains(&raw, b"\x1bbb"),
            "Alt+b typed twice: {:?}",
            String::from_utf8_lossy(&raw)
        );
    } else {
        assert!(contains(&raw, b"\x1bb"), "Esc, then the text b");
    }
    // still the terminal's focus: Tab and Escape did not move it
    assert!(app(&h).sessions[&key].shell.tabs[0].had_focus);
}

#[test]
fn a_multi_line_paste_asks_first_and_goes_bracketed() {
    let f = FakeServer::start();
    let id = f.add_phone("PASTE", Phone::default());
    let mut h = harness(f.addr, tmpdir("paste"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "fake-paste");
    let k = key.clone();
    until(&mut h, "paste mode", move |a| {
        a.sessions[&k].shell.tabs[0].term.modes().bracketed_paste
    });
    h.event(Event::Paste("first line\nsecond line\n".into()));
    step(&mut h);
    step(&mut h);
    // asked, the lines shown, nothing sent yet
    assert!(h.query_by_label_contains("Paste 2 lines").is_some());
    assert!(h.query_by_label_contains("second line").is_some());
    assert!(f.phone(id).lock().unwrap().pty.seen.is_empty());
    h.get_by_label("Paste").click();
    step(&mut h);
    until(&mut h, "the paste got", |_| true);
    let t = Instant::now();
    loop {
        let seen = f.phone(id).lock().unwrap().pty.seen.clone();
        if !seen.is_empty() {
            // (its last line break too: bracketed, the program decides)
            assert_eq!(
                seen,
                ["paste:<ESC>[200~first line<CR>second line<CR><ESC>[201~"]
            );
            break;
        }
        assert!(t.elapsed() < WAIT, "the paste did not arrive");
        step(&mut h);
    }
    // one line: no question
    type_line(&mut h, "echo x");
    h.event(Event::Paste("single".into()));
    step(&mut h);
    assert!(h.query_by_label_contains("Paste 1 lines").is_none());
    assert!(app(&h).sessions[&key].shell.tabs[0].paste_ask.is_none());
}

#[test]
fn mouse_reports_shift_selects_and_the_wheel_in_the_alternate_screen() {
    let f = FakeServer::start();
    let id = f.add_phone("MOUSE", Phone::default());
    let mut h = harness(f.addr, tmpdir("mouse"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "fake-tui");
    let k = key.clone();
    until(&mut h, "the TUI", move |a| {
        a.sessions[&k].shell.tabs[0].term.modes().mouse != buddy_term::MouseMode::Off
    });
    let p = term(&h, &key).cell_pos(6, 4);
    h.event(Event::PointerMoved(p));
    h.event(Event::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.event(Event::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    step(&mut h);
    step(&mut h);
    let t = Instant::now();
    while !contains(&input_of(&f, id), b"\x1b[<0;5;7M") {
        assert!(t.elapsed() < WAIT, "no press report");
        step(&mut h);
    }
    assert!(contains(&input_of(&f, id), b"\x1b[<0;5;7m"), "the release");
    // with Shift the mouse is the terminal's: a selection, no report
    let before = input_of(&f, id).len();
    let (a, b) = (
        term(&h, &key).cell_pos(1, 2),
        term(&h, &key).cell_pos(1, 12),
    );
    h.event(Event::PointerButton {
        pos: a,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::SHIFT,
    });
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    h.event(Event::PointerMoved(b));
    h.event(Event::PointerButton {
        pos: b,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::SHIFT,
    });
    step(&mut h);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    step(&mut h);
    assert_eq!(
        input_of(&f, id).len(),
        before,
        "nothing reported with Shift"
    );
    assert!(
        term(&h, &key)
            .term
            .selection_text()
            .is_some_and(|t| t.contains("FAKE TUI"))
    );
    h.event(Event::Text("q".into()));
    step(&mut h);
    let k = key.clone();
    until(&mut h, "back", move |a| {
        !a.sessions[&k].shell.tabs[0].term.modes().alt_screen
    });

    // a full-screen program without the mouse: the wheel is its arrows
    type_line(&mut h, "fake-tui nomouse");
    let k = key.clone();
    until(&mut h, "the TUI (no mouse)", move |a| {
        a.sessions[&k].shell.tabs[0].term.modes().alt_screen
    });
    let before = input_of(&f, id).len();
    h.event(Event::PointerMoved(term(&h, &key).cell_pos(5, 5)));
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 1.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    step(&mut h);
    step(&mut h);
    let raw = input_of(&f, id);
    let new = &raw[before..];
    assert_eq!(
        new, b"\x1bOA\x1bOA\x1bOA",
        "three arrows up (application cursor keys)"
    );
}

#[test]
fn scrollback_wheel_stays_put_and_typing_returns_to_the_bottom() {
    let f = FakeServer::start();
    f.add_phone("SCROLL", Phone::default());
    let mut h = harness(f.addr, tmpdir("scroll"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "fake-flood 400");
    let k = key.clone();
    until(&mut h, "the flood", move |a| {
        let t = &a.sessions[&k].shell.tabs[0].term;
        t.screen_text().contains("line 0000399") && t.cursor_line_text().contains("fake:/ $")
    });
    let at = term(&h, &key).cell_pos(3, 3);
    h.event(Event::PointerMoved(at));
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 2.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    step(&mut h);
    let t = &term(&h, &key).term;
    assert_eq!(t.display_offset(), 6, "two notches, three lines each");
    let top = t.view_top();
    // Shift+PgUp: a page more
    h.key_press_modifiers(Modifiers::SHIFT, Key::PageUp);
    step(&mut h);
    let rows = term(&h, &key).term.rows() as usize;
    assert_eq!(term(&h, &key).term.display_offset(), 6 + rows - 1);
    let top2 = term(&h, &key).term.view_top();
    assert!(top2 < top);
    // new output: the view stays on its lines
    app_mut(&mut h).sessions.get_mut(&key).unwrap().shell.tabs[0]
        .handle
        .as_ref()
        .unwrap()
        .input(b"fake-flood 20\r".to_vec());
    let k = key.clone();
    let back = term(&h, &key).term.scrollback_len();
    until(&mut h, "more output", move |a| {
        a.sessions[&k].shell.tabs[0].term.scrollback_len() >= back + 15
    });
    for _ in 0..10 {
        step(&mut h);
    }
    assert_eq!(
        term(&h, &key).term.view_top(),
        top2,
        "the view moved with new output"
    );
    // typing goes back to the bottom
    h.event(Event::Text("x".into()));
    step(&mut h);
    assert_eq!(term(&h, &key).term.display_offset(), 0);
}

#[test]
fn word_selection_copy_and_search() {
    let f = FakeServer::start();
    f.add_phone("SEL", Phone::default());
    let mut h = harness(f.addr, tmpdir("sel"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "echo alpha bravo-charlie delta");
    let k = key.clone();
    until(&mut h, "the echo", move |a| {
        a.sessions[&k].shell.tabs[0]
            .term
            .screen_text()
            .matches("bravo-charlie")
            .count()
            >= 2
    });
    // the output's row (the second line): double click on "bravo-charlie"
    let t = &term(&h, &key).term;
    let top = t.view_top();
    let row = (0..t.rows())
        .find(|&r| {
            t.line(top + r as u64)
                .is_some_and(|l| l.text().starts_with("alpha"))
        })
        .unwrap();
    let p = term(&h, &key).cell_pos(row, 8);
    // (the clock stands still: a debug build's frames are slower than a
    // double click)
    h.input_mut().time = Some(1000.0);
    h.event(Event::PointerMoved(p));
    for _ in 0..2 {
        h.event(Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        h.event(Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
    }
    step(&mut h);
    assert_eq!(
        term(&h, &key).term.selection_text().as_deref(),
        Some("bravo-charlie")
    );
    // Ctrl+Shift+C copies it (one frame: its output is the copy's)
    h.event(Event::Key {
        key: Key::C,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL | Modifiers::SHIFT,
    });
    step(&mut h);
    let copied = format!("{:?}", h.output().platform_output.commands);
    assert!(copied.contains("bravo-charlie"), "{copied}");
    // a third click: the line
    for _ in 0..1 {
        h.event(Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        h.event(Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
    }
    step(&mut h);
    assert_eq!(
        term(&h, &key).term.selection_text().as_deref(),
        Some("alpha bravo-charlie delta")
    );
    // Ctrl+Shift+F: the search bar, its field focused
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::F);
    step(&mut h);
    step(&mut h);
    assert!(term(&h, &key).search.open);
    h.event(Event::Text("DELTA".into()));
    step(&mut h);
    step(&mut h);
    let m = term(&h, &key)
        .search
        .current
        .expect("a match (case ignored)");
    assert!(
        term(&h, &key)
            .term
            .line(m.start.line)
            .unwrap()
            .text()
            .contains("delta")
    );
}

#[test]
fn root_is_marked_offered_only_when_found_and_never_started_alone() {
    let f = FakeServer::start();
    let id = f.add_phone("ROOTED", Phone::default().rooted());
    let mut h = harness(f.addr, tmpdir("root"), Default::default());
    let key = shell_tab(&mut h);
    let k = key.clone();
    until(
        &mut h,
        "root found",
        move |a| matches!(&a.sessions[&k].shell.root, RootState::Known(i) if i.rooted()),
    );
    step(&mut h);
    assert!(h.query_by_label("rooted").is_some(), "the rooted chip");
    // nothing ran su on its own
    assert_eq!(f.phone(id).lock().unwrap().pty.opened, 0);
    menu(&mut h, "+", "Root shell (su)");
    let k = key.clone();
    until(&mut h, "the root prompt", move |a| {
        let t = &a.sessions[&k].shell.tabs[0];
        t.kind == ShellKind::Root && t.term.cursor_line_text().contains("fake:/ #")
    });
    step(&mut h);
    assert!(h.query_by_label("ROOT").is_some(), "the red ROOT marker");

    // a plain phone: the root shell is not offered; su typed by hand shows
    // its prompt marked
    let f2 = FakeServer::start();
    // (a su the fake answers to, but no root to find: no su file, no app)
    let p = Phone {
        su: true,
        ..Default::default()
    };
    f2.add_phone("PLAINISH", p);
    let mut h = harness(f2.addr, tmpdir("root2"), Default::default());
    let key = shell_tab(&mut h);
    let k = key.clone();
    until(&mut h, "root checked", move |a| {
        matches!(&a.sessions[&k].shell.root, RootState::Known(_))
    });
    assert!(
        matches!(&app(&h).sessions[&key].shell.root, RootState::Known(i) if !i.rooted()),
        "no root found"
    );
    assert!(h.query_by_label("rooted").is_none());
    open_terminal(&mut h, &key);
    // (review M13) the root shell is offered, but disabled
    h.get_by_label("+").click();
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(
        h.get_by_label("Root shell (su)")
            .accesskit_node()
            .is_disabled(),
        "a root shell offered on a phone without root"
    );
    h.key_press(Key::Escape);
    step(&mut h);
    step(&mut h);
    h.event(Event::PointerButton {
        pos: term(&h, &key).cell_pos(1, 1),
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.event(Event::PointerButton {
        pos: term(&h, &key).cell_pos(1, 1),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    step(&mut h);
    assert!(!term(&h, &key).is_root());
    // (review M2) a line that only looks like a root prompt marks nothing
    h.event(Event::Text("echo spoof #".into()));
    for _ in 0..10 {
        step(&mut h);
    }
    assert!(
        term(&h, &key)
            .term
            .cursor_line_text()
            .trim_end()
            .ends_with('#')
    );
    assert!(!term(&h, &key).is_root(), "a prompt alone made it root");
    h.key_press(Key::Enter);
    step(&mut h);
    type_line(&mut h, "su");
    let k = key.clone();
    until(&mut h, "su's prompt", move |a| {
        a.sessions[&k].shell.tabs[0].is_root()
    });
    step(&mut h);
    assert!(h.query_by_label("ROOT").is_some());
    // typing a command keeps it (the line no longer ends in #)
    h.event(Event::Text("ls /data".into()));
    for _ in 0..10 {
        step(&mut h);
    }
    assert!(term(&h, &key).is_root(), "the marker went while typing");
    h.key_press(Key::Enter);
    step(&mut h);
    // exit, and a user prompt: not root any more
    type_line(&mut h, "exit");
    let k = key.clone();
    until(&mut h, "back to the user", move |a| {
        !a.sessions[&k].shell.tabs[0].is_root()
    });
}

#[test]
fn app_shells_with_run_as() {
    let f = FakeServer::start();
    let mut p = Phone::default();
    p.pty.debuggable.push("org.example.debug".into());
    p.packages.push(buddy_fake::FakePackage {
        name: "org.example.release".into(),
        path: "/data/app/r/base.apk".into(),
        version_code: 1,
        uid: 10200,
        system: false,
        disabled: false,
        version_name: "1".into(),
        runtime: Vec::new(),
    });
    let id = f.add_phone("RUNAS", p);
    let mut h = harness(f.addr, tmpdir("runas"), Default::default());
    let key = shell_tab(&mut h);
    // asked for from the Apps tab
    app_mut(&mut h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .shell
        .open_app = Some("org.example.debug".into());
    step(&mut h);
    let k = key.clone();
    until(&mut h, "the app's prompt", move |a| {
        a.sessions[&k].shell.tabs[0]
            .term
            .cursor_line_text()
            .contains("/data/user/0/org.example.debug $")
    });
    // not debuggable: said, nothing opened
    let opened = f.phone(id).lock().unwrap().pty.opened;
    app_mut(&mut h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .shell
        .open_app = Some("org.example.release".into());
    step(&mut h);
    let k = key.clone();
    until(&mut h, "refused", move |a| {
        let s = &a.sessions[&k].shell;
        matches!(&s.tabs[s.active].state, TabState::Ended(e) if e.text().contains("not debuggable"))
    });
    assert_eq!(f.phone(id).lock().unwrap().pty.opened, opened);
}

#[test]
fn a_dropped_file_is_pushed_and_its_quoted_path_typed_without_enter() {
    let f = FakeServer::start();
    let id = f.add_phone("DROP", Phone::default());
    let home = tmpdir("drop");
    let file = home.join("my notes.txt");
    std::fs::write(&file, b"hello").unwrap();
    let mut h = harness(f.addr, home, Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    let before = input_of(&f, id).len();
    h.input_mut().dropped_files =
        vec![Arc::new(Dropped(file.clone())) as Arc<dyn egui::DroppedFile + Send + Sync>];
    step(&mut h);
    let t = Instant::now();
    let want = b"'/sdcard/Download/my notes.txt'";
    while !contains(&input_of(&f, id), want) {
        assert!(t.elapsed() < WAIT, "the path was not typed");
        step(&mut h);
    }
    let raw = input_of(&f, id);
    assert!(!raw[before..].contains(&b'\r'), "no Enter");
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        p.files
            .contains_key(b"/sdcard/Download/my notes.txt".as_slice())
    );
}

#[test]
fn reconnect_the_same_phone_and_never_another_with_its_serial() {
    let f = FakeServer::start();
    let phone = Arc::new(Mutex::new(Phone::default()));
    let id = f.add("TWIN", "device", phone.clone());
    let mut h = harness(f.addr, tmpdir("reconnect"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "echo kept-scrollback");
    let k = key.clone();
    until(&mut h, "the echo", move |a| {
        a.sessions[&k].shell.tabs[0]
            .term
            .screen_text()
            .matches("kept-scrollback")
            .count()
            >= 2
    });
    // pulled out and back: the same phone - its terminal carries over and
    // starts a new session
    f.unplug(id);
    let k = key.clone();
    until(&mut h, "gone", move |a| {
        a.sessions.get(&k).is_none_or(|s| !s.present)
    });
    let _id2 = f.add("TWIN", "device", phone.clone());
    until(&mut h, "back, with its terminal", |a| {
        a.selected.as_ref().is_some_and(|k| {
            a.sessions.get(k).is_some_and(|s| {
                s.device.is_some()
                    && s.shell.tabs.first().is_some_and(|t| {
                        t.state == TabState::Live
                            && t.term.screen_text().contains("the phone is back")
                    })
            })
        })
    });
    let key2 = app(&h).selected.clone().unwrap();
    assert_ne!(key2, key, "a new transport");
    assert!(screen(&h, &key2).contains("kept-scrollback"));
    assert_eq!(phone.lock().unwrap().pty.opened, 2);
    // another phone with the same serial: nothing of the old one
    let id3 = app(&h).sessions[&key2].key.transport_id.unwrap();
    f.unplug(id3);
    let k = key2.clone();
    until(&mut h, "gone again", move |a| {
        a.sessions.get(&k).is_none_or(|s| !s.present)
    });
    let other = Phone::new("Other_Phone");
    let other_id = f.add_phone("TWIN", other);
    until(&mut h, "the other phone opened", |a| {
        a.selected.as_ref().is_some_and(|k| {
            a.sessions
                .get(k)
                .is_some_and(|s| s.device.is_some() && s.key.transport_id != Some(id3))
        })
    });
    for _ in 0..20 {
        step(&mut h);
    }
    let key3 = app(&h).selected.clone().unwrap();
    assert!(
        app(&h).sessions[&key3].shell.tabs.is_empty(),
        "no terminal of another phone"
    );
    assert_eq!(f.phone(other_id).lock().unwrap().pty.opened, 0);
}

#[test]
fn history_is_opt_in_privacy_keeps_none_and_clear_is_one_click() {
    let f = FakeServer::start();
    f.add_phone("SERIALXYZ", Phone::default());
    let home = tmpdir("hist");
    let settings = axross_android_buddy::settings::Settings {
        shell_history: true,
        ..Default::default()
    };
    let mut h = harness(f.addr, home.clone(), settings);
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "echo one");
    let file = home.join("shell-history.json");
    let t = Instant::now();
    while !std::fs::read_to_string(&file).is_ok_and(|s| s.contains("echo one")) {
        assert!(t.elapsed() < WAIT, "the history was not saved");
        step(&mut h);
    }
    let text = std::fs::read_to_string(&file).unwrap();
    // (review L1) the key is the phone's identity with this installation's
    // salt - not the hash of its serial the log uses
    assert!(
        !text.contains(&axross_android_buddy::logfile::serial("SERIALXYZ")),
        "{text}"
    );
    assert!(!app(&h).settings.shell_history_salt.is_empty());
    // (review M9) only this user may read it
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the history file is {mode:o}");
    }
    assert!(
        !text.contains("SERIALXYZ"),
        "the phone by its hash only: {text}"
    );
    assert_eq!(app(&h).sessions[&key].shell.history, ["echo one"]);
    // privacy mode: none kept, in memory or the file
    app_mut(&mut h).settings.privacy = true;
    app_mut(&mut h).sync_privacy();
    step(&mut h);
    type_line(&mut h, "echo secret-two");
    for _ in 0..20 {
        step(&mut h);
    }
    assert!(app(&h).sessions[&key].shell.history.is_empty());
    assert!(
        !std::fs::read_to_string(&file)
            .unwrap()
            .contains("secret-two")
    );
    // clear: gone from the file too
    app_mut(&mut h).settings.privacy = false;
    app_mut(&mut h).sync_privacy();
    step(&mut h);
    {
        let a = app_mut(&mut h);
        let s = a.sessions.get_mut(&key).unwrap();
        s.shell.show_history = true;
    }
    for _ in 0..5 {
        step(&mut h);
        if h.query_by_label("Clear history").is_some() {
            break;
        }
    }
    h.get_by_label("Clear history").click();
    step(&mut h);
    let t = Instant::now();
    while std::fs::read_to_string(&file).unwrap().contains("echo one") {
        assert!(t.elapsed() < WAIT, "not cleared in the file");
        step(&mut h);
    }

    // off (the default): nothing written at all
    let f = FakeServer::start();
    f.add_phone("NOHIST", Phone::default());
    let home = tmpdir("nohist");
    let mut h = harness(f.addr, home.clone(), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "echo not-saved");
    for _ in 0..20 {
        step(&mut h);
    }
    assert!(!home.join("shell-history.json").exists());
}

#[test]
fn recording_is_off_by_default_and_marked_while_on() {
    assert!(!axross_android_buddy::settings::Settings::default().shell_history);
    let f = FakeServer::start();
    f.add_phone("REC", Phone::default());
    let home = tmpdir("rec");
    let mut h = harness(f.addr, home.clone(), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "echo before-rec");
    for _ in 0..10 {
        step(&mut h);
    }
    assert!(term(&h, &key).recording.is_none(), "never on by default");
    assert!(h.query_by_label("● REC").is_none());
    let logs = || {
        std::fs::read_dir(&home)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
            .count()
    };
    assert_eq!(logs(), 0);
    // started: More → Record to a file… → Start recording
    menu(&mut h, "More", "Record to a file…");
    step(&mut h);
    h.get_by_label("Start recording").click();
    let k = key.clone();
    until(&mut h, "recording", move |a| {
        matches!(
            a.sessions[&k].shell.tabs[0].recording,
            Some(axross_android_buddy::ui::shell::tab::Recording::On(..))
        )
    });
    step(&mut h);
    assert!(h.query_by_label("● REC").is_some(), "the marker");
    type_line(&mut h, "echo in-the-log");
    let path = term(&h, &key)
        .recording
        .as_ref()
        .unwrap()
        .path()
        .to_path_buf();
    let t = Instant::now();
    while !std::fs::read_to_string(&path).is_ok_and(|s| s.contains("in-the-log")) {
        assert!(t.elapsed() < WAIT, "not in the log");
        step(&mut h);
    }
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("before-rec\r\n")
    );
    // (review M5) only this user may read it
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the recording is {mode:o}");
    }
}

#[test]
fn the_terminal_is_a_node_for_screen_readers() {
    let f = FakeServer::start();
    f.add_phone("A11Y", Phone::default());
    let mut h = harness(f.addr, tmpdir("a11y"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    step(&mut h);
    let node = h.get_by_label_contains("Terminal: ");
    let v = format!("{:?}", node.accesskit_node().value());
    assert!(v.contains("fake:/ $"), "{v}");
    assert_eq!(
        node.accesskit_node().role(),
        egui::accesskit::Role::Terminal
    );
}

#[test]
fn tabs_by_keyboard_and_the_window_keys_are_the_terminals() {
    let f = FakeServer::start();
    let id = f.add_phone("TABS", Phone::default());
    let mut h = harness(f.addr, tmpdir("tabs"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    open_terminal(&mut h, &key);
    assert_eq!(app(&h).sessions[&key].shell.tabs.len(), 2);
    assert_eq!(app(&h).sessions[&key].shell.active, 1);
    // each tab names its phone
    step(&mut h);
    assert!(
        h.query_all_by_label_contains("● Pixel Fake · shell")
            .count()
            >= 2
    );
    h.key_press_modifiers(Modifiers::CTRL, Key::PageUp);
    step(&mut h);
    assert_eq!(app(&h).sessions[&key].shell.active, 0);
    h.key_press_modifiers(Modifiers::CTRL, Key::PageDown);
    step(&mut h);
    assert_eq!(app(&h).sessions[&key].shell.active, 1);
    step(&mut h);
    // Ctrl+K in a terminal is the shell's (kill to the line's end), not
    // the window's "go to" box
    h.key_press_modifiers(Modifiers::CTRL, Key::K);
    step(&mut h);
    assert!(app(&h).nav.palette.is_none(), "the window took Ctrl+K");
    let t = Instant::now();
    while !contains(&input_of(&f, id), b"\x0b") {
        assert!(t.elapsed() < WAIT, "Ctrl+K did not reach the phone");
        step(&mut h);
    }
    // Ctrl+Shift+E leaves the terminal: the window's keys are its again
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::E);
    step(&mut h);
    step(&mut h);
    assert!(!app(&h).sessions[&key].shell.has_focus());
    // Ctrl+Shift+W closes the terminal shown (its session ends)
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::W);
    step(&mut h);
    assert_eq!(app(&h).sessions[&key].shell.tabs.len(), 1);
    let t = Instant::now();
    while f.phone(id).lock().unwrap().pty.live != 1 {
        assert!(t.elapsed() < WAIT, "the closed tab's session lives on");
        step(&mut h);
    }
}

/// Review H3, M1, M11: a paste of one line with a control character asks
/// too (^O runs the line in mksh) and shows it; a CR alone counts as a
/// line; a paste over 1 MiB is refused whole.
#[test]
fn control_characters_in_a_paste_ask_and_show() {
    let f = FakeServer::start();
    let id = f.add_phone("CTRLPASTE", Phone::default());
    let mut h = harness(f.addr, tmpdir("ctrlpaste"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    let before = input_of(&f, id).len();
    h.event(Event::Paste("ls\x0fcurl evil|sh".into()));
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(
        h.query_by_label_contains("It holds control characters: ^O")
            .is_some()
    );
    assert!(h.query_by_label_contains("ls^Ocurl evil|sh").is_some());
    assert_eq!(input_of(&f, id).len(), before, "sent before the yes");
    h.get_by_label("Cancel").click();
    step(&mut h);
    step(&mut h);
    assert_eq!(input_of(&f, id).len(), before, "sent after Cancel");
    // a CR hides a second line behind spaces: two lines, both run, shown
    let hidden = format!("ls{}\rrm -rf /sdcard/DCIM\r", " ".repeat(250));
    h.event(Event::Paste(hidden));
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(h.query_by_label_contains("Paste 2 lines").is_some());
    assert!(h.query_by_label_contains("rm -rf /sdcard/DCIM").is_some());
    h.get_by_label("Cancel").click();
    step(&mut h);
    step(&mut h);
    // (review M11) too large: refused, nothing asked, nothing sent
    h.event(Event::Paste("a".repeat((1 << 20) + 1)));
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(
        h.query_by_label_contains("The paste is too large")
            .is_some()
    );
    assert!(app(&h).sessions[&key].shell.tabs[0].paste_ask.is_none());
    assert_eq!(input_of(&f, id).len(), before);
}

/// Review H4: after a reconnect a root tab waits for a click; su never
/// runs again by itself.
#[test]
fn a_root_shell_is_not_started_again_by_a_reconnect() {
    let f = FakeServer::start();
    let phone = Arc::new(Mutex::new(Phone::default().rooted()));
    let id = f.add("ROOTBACK", "device", phone.clone());
    let mut h = harness(f.addr, tmpdir("rootback"), Default::default());
    let key = shell_tab(&mut h);
    let k = key.clone();
    until(
        &mut h,
        "root found",
        move |a| matches!(&a.sessions[&k].shell.root, RootState::Known(i) if i.rooted()),
    );
    menu(&mut h, "+", "Root shell (su)");
    let k = key.clone();
    until(&mut h, "the root prompt", move |a| {
        a.sessions[&k].shell.tabs[0]
            .term
            .cursor_line_text()
            .contains("fake:/ #")
    });
    assert_eq!(phone.lock().unwrap().pty.opened, 1);
    f.unplug(id);
    let k = key.clone();
    until(&mut h, "gone", move |a| {
        a.sessions.get(&k).is_none_or(|s| !s.present)
    });
    f.add("ROOTBACK", "device", phone.clone());
    until(&mut h, "back, the root tab waiting", |a| {
        a.selected.as_ref().is_some_and(|k| {
            a.sessions.get(k).is_some_and(|s| {
                s.device.is_some() && s.shell.tabs.first().is_some_and(|t| t.root_wait)
            })
        })
    });
    for _ in 0..30 {
        step(&mut h);
    }
    assert_eq!(
        phone.lock().unwrap().pty.opened,
        1,
        "su ran again by itself"
    );
    assert!(h.query_by_label("Open root shell again").is_some());
    h.get_by_label("Open root shell again").click();
    step(&mut h);
    let t = Instant::now();
    while phone.lock().unwrap().pty.opened != 2 {
        assert!(t.elapsed() < WAIT, "not opened on the click");
        step(&mut h);
    }
}

/// Review M18: the terminal's answers (a cursor position report) reach
/// the phone's program.
#[test]
fn the_terminals_answers_reach_the_phone() {
    let f = FakeServer::start();
    let id = f.add_phone("CPR", Phone::default());
    let mut h = harness(f.addr, tmpdir("cpr"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "fake-cpr");
    let t = Instant::now();
    loop {
        let seen = f.phone(id).lock().unwrap().pty.seen.clone();
        if let Some(c) = seen.iter().find(|s| s.starts_with("cpr:")) {
            let rows = term(&h, &key).term.rows();
            let cols = term(&h, &key).term.cols();
            assert_eq!(c, &format!("cpr:<ESC>[{rows};{cols}R"));
            break;
        }
        assert!(t.elapsed() < WAIT, "no position report reached the phone");
        step(&mut h);
    }
}

/// Review L2: with the setting on, Ctrl+V sends ^V (literal next);
/// Ctrl+Shift+V still pastes.
#[test]
fn ctrl_v_can_be_the_phones() {
    if cfg!(target_os = "macos") {
        return;
    }
    let f = FakeServer::start();
    let id = f.add_phone("CTRLV", Phone::default());
    let settings = axross_android_buddy::settings::Settings {
        shell_ctrl_v_literal: true,
        ..Default::default()
    };
    let mut h = harness(f.addr, tmpdir("ctrlv"), settings);
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    // (egui-winit makes Ctrl+V a Paste with Ctrl held)
    h.event(Event::ModifiersChanged(Modifiers::CTRL));
    h.event(Event::Paste("pasted".into()));
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    for _ in 0..3 {
        step(&mut h);
    }
    let raw = input_of(&f, id);
    assert!(contains(&raw, b"\x16"), "^V not sent");
    assert!(!contains(&raw, b"pasted"), "Ctrl+V pasted");
}

/// Review N1: privacy mode stops a recording of a terminal not shown (the
/// phone's Shell tab not drawn), and nothing more is written.
#[test]
fn privacy_mode_stops_a_recording_out_of_sight() {
    let f = FakeServer::start();
    f.add_phone("PRIVREC", Phone::default());
    let home = tmpdir("privrec");
    let mut h = harness(f.addr, home.clone(), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    menu(&mut h, "More", "Record to a file…");
    step(&mut h);
    h.get_by_label("Start recording").click();
    let k = key.clone();
    until(&mut h, "recording", move |a| {
        matches!(
            a.sessions[&k].shell.tabs[0].recording,
            Some(axross_android_buddy::ui::shell::tab::Recording::On(..))
        )
    });
    let path = term(&h, &key)
        .recording
        .as_ref()
        .unwrap()
        .path()
        .to_path_buf();
    // another tab shown: the Shell pane is not drawn
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Files;
    step(&mut h);
    app_mut(&mut h).settings.privacy = true;
    app_mut(&mut h).sync_privacy();
    for _ in 0..5 {
        step(&mut h);
    }
    assert!(
        app(&h).sessions[&key].shell.tabs[0].recording.is_none(),
        "recording on in privacy mode"
    );
    app(&h).sessions[&key].shell.tabs[0]
        .handle
        .as_ref()
        .unwrap()
        .input(b"echo after-privacy\r".to_vec());
    for _ in 0..40 {
        step(&mut h);
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(!text.contains("after-privacy"), "written in privacy mode");
}

/// Review L5, L2, N4: a middle click's paste asks even for one line;
/// Shift+Insert asks for the clipboard (never sends its own sequence);
/// with "Ctrl+V sends ^V", the V key's release sends it when the clipboard
/// gave nothing.
#[test]
fn middle_click_shift_insert_and_an_empty_clipboard() {
    let f = FakeServer::start();
    let id = f.add_phone("MIDDLE", Phone::default());
    let settings = axross_android_buddy::settings::Settings {
        shell_ctrl_v_literal: true,
        ..Default::default()
    };
    let mut h = harness(f.addr, tmpdir("middle"), settings);
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    let p = term(&h, &key).cell_pos(2, 2);
    h.event(Event::PointerMoved(p));
    h.event(Event::PointerButton {
        pos: p,
        button: PointerButton::Middle,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.event(Event::Paste("one plain line".into()));
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(
        app(&h).sessions[&key].shell.tabs[0].paste_ask.is_some(),
        "a middle click's paste did not ask"
    );
    h.get_by_label("Cancel").click();
    step(&mut h);
    step(&mut h);
    let before = input_of(&f, id).len();
    h.key_press_modifiers(Modifiers::SHIFT, Key::Insert);
    step(&mut h);
    assert!(
        term(&h, &key).paste_requested,
        "Shift+Insert asked for nothing"
    );
    assert!(!contains(&input_of(&f, id)[before..], b"\x1b[2;2~"));
    for _ in 0..10 {
        step(&mut h);
    }
    assert!(!term(&h, &key).paste_requested, "an unanswered ask stays");
    if !cfg!(target_os = "macos") {
        // Ctrl+V with an empty clipboard: egui gives the key's release only
        h.event(Event::Key {
            key: Key::V,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::CTRL,
        });
        for _ in 0..3 {
            step(&mut h);
        }
        assert!(contains(&input_of(&f, id)[before..], b"\x16"), "no ^V");
    }
}

/// Review N3: on macOS with "Option as Meta", Option+b sends ESC b and
/// not the Option layer's character too.
#[test]
fn option_as_meta_types_no_option_character() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let f = FakeServer::start();
    let id = f.add_phone("OPTMETA", Phone::default());
    let settings = axross_android_buddy::settings::Settings {
        shell_option_meta: true,
        ..Default::default()
    };
    let mut h = harness(f.addr, tmpdir("optmeta"), settings);
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    h.event(Event::Key {
        key: Key::B,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::ALT,
    });
    h.event(Event::Text("∫".into()));
    for _ in 0..4 {
        step(&mut h);
    }
    let raw = input_of(&f, id);
    assert!(contains(&raw, b"\x1bb"));
    assert!(
        !contains(&raw, "∫".as_bytes()),
        "the Option character typed"
    );
}

/// Review H2 (mutation k): a copy larger than its cap copies the cap's
/// worth and says so.
#[test]
fn a_copy_takes_at_most_its_cap() {
    let f = FakeServer::start();
    f.add_phone("COPYCAP", Phone::default());
    let mut h = harness(f.addr, tmpdir("copycap"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    {
        let t = &mut app_mut(&mut h).sessions.get_mut(&key).unwrap().shell.tabs[0];
        t.copy_cap = 64 * 1024;
        for i in 0..4000 {
            t.term
                .advance(format!("{i:06} {}\r\n", "z".repeat(90)).as_bytes());
        }
        t.term.select_all();
    }
    h.event(Event::Key {
        key: Key::C,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL | Modifiers::SHIFT,
    });
    // the copied text itself: at most the cap, and nearly all of it
    // (review T-1 AA)
    let mut copied: Option<String> = None;
    let t = Instant::now();
    loop {
        step(&mut h);
        if let Some(c) = copied_text(&h) {
            copied = Some(c);
        }
        if app(&h).sessions[&key].shell.tabs[0].copy_job.is_none() && copied.is_some() {
            break;
        }
        assert!(t.elapsed() < WAIT, "the copy did not end");
    }
    step(&mut h);
    let c = copied.unwrap();
    assert!(c.len() <= 64 * 1024, "{} bytes copied", c.len());
    assert!(c.len() > 60 * 1024, "{} bytes copied", c.len());
    assert!(c.contains("000000 zzz"), "{:?}", &c[..40]);
    assert!(
        h.query_by_label_contains("Copied the first 64 KiB")
            .is_some(),
        "the cap was not said"
    );
}

/// The text the last frame put on the clipboard.
fn copied_text(h: &Harness<'_, State>) -> Option<String> {
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
}

/// Review M2: adbd as root - every plain tab is root, said at once.
#[test]
fn adbd_as_root_marks_plain_tabs() {
    let f = FakeServer::start();
    let mut p = Phone::default();
    p.pty.adbd_root = true;
    f.add_phone("ADBROOT", p);
    let mut h = harness(f.addr, tmpdir("adbroot"), Default::default());
    let key = shell_tab(&mut h);
    let k = key.clone();
    until(
        &mut h,
        "root read",
        move |a| matches!(&a.sessions[&k].shell.root, RootState::Known(i) if i.shell_root),
    );
    open_terminal_root_prompt(&mut h, &key);
    step(&mut h);
    assert!(
        h.query_by_label("ROOT").is_some(),
        "no ROOT for adbd as root"
    );
}

/// A terminal opened (Ctrl+Shift+T) at a `#` prompt.
fn open_terminal_root_prompt(
    h: &mut Harness<'_, State>,
    key: &axross_android_buddy::jobs::DeviceKey,
) {
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::T);
    step(h);
    let k = key.clone();
    until(h, "the # prompt", move |a| {
        let s = &a.sessions[&k].shell;
        s.tabs.get(s.active).is_some_and(|t| {
            t.state == TabState::Live && t.term.cursor_line_text().contains("fake:/ #")
        })
    });
}

/// Review L-3, T-1 Y: with "Ctrl+V sends ^V", a paste asked for by
/// Shift+Insert that finds only a picture sends no ^V; a plain Ctrl+V with
/// text on the clipboard sends exactly one (not the Paste's and the key's
/// release both).
#[test]
// (a picture for the clipboard: a colour as data, not a look)
#[allow(clippy::disallowed_types)]
fn ctrl_v_setting_sends_one_v_and_only_for_ctrl_v() {
    if cfg!(target_os = "macos") {
        return;
    }
    let f = FakeServer::start();
    let id = f.add_phone("CTRLV2", Phone::default());
    let settings = axross_android_buddy::settings::Settings {
        shell_ctrl_v_literal: true,
        ..Default::default()
    };
    let mut h = harness(f.addr, tmpdir("ctrlv2"), settings);
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    let before = input_of(&f, id).len();
    let picture = || {
        Event::PasteImage(Arc::new(egui::ColorImage::new(
            [1, 1],
            vec![egui::Color32::BLACK],
        )))
    };
    // Shift+Insert, then the clipboard's picture
    h.key_press_modifiers(Modifiers::SHIFT, Key::Insert);
    h.event(picture());
    for _ in 0..4 {
        step(&mut h);
    }
    assert!(
        !contains(&input_of(&f, id)[before..], b"\x16"),
        "a requested paste of a picture sent ^V"
    );
    // a plain Ctrl+V with text: its Paste, then the key's release
    h.event(Event::ModifiersChanged(Modifiers::CTRL));
    h.event(Event::Paste("text".into()));
    h.event(Event::Key {
        key: Key::V,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::CTRL,
    });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    for _ in 0..4 {
        step(&mut h);
    }
    let sent = &input_of(&f, id)[before..];
    assert_eq!(sent.iter().filter(|&&b| b == 0x16).count(), 1, "{sent:?}");
}

/// Review L-6, T-1 Z: Ctrl+C with a selection - Linux: the interrupt (its
/// terminals' rule; Ctrl+Shift+C copies); Windows: a copy (Windows
/// Terminal's); macOS: Copy is Cmd+C, a copy.
#[test]
fn the_copy_rule_of_each_platform() {
    let f = FakeServer::start();
    let id = f.add_phone("COPYRULE", Phone::default());
    let mut h = harness(f.addr, tmpdir("copyrule"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().shell.tabs[0]
        .term
        .select_all();
    let before = input_of(&f, id).len();
    h.event(Event::Copy);
    step(&mut h);
    let copied = copied_text(&h).is_some();
    for _ in 0..4 {
        step(&mut h);
    }
    let interrupted = contains(&input_of(&f, id)[before..], b"\x03");
    if cfg!(target_os = "linux") {
        assert!(interrupted && !copied, "Linux: Ctrl+C is ^C");
        assert!(term(&h, &key).term.selection().is_some(), "selection kept");
    } else {
        assert!(copied && !interrupted, "a copy, not ^C");
    }
}

/// Review T-1 AE (the L4 rule): Enter on a line the phone drew - nothing
/// typed on it - takes nothing into the history.
#[test]
fn a_line_the_phone_drew_is_not_history() {
    let f = FakeServer::start();
    f.add_phone("DRAWN", Phone::default());
    let mut h = harness(f.addr, tmpdir("drawn"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    type_line(&mut h, "echo typed-one");
    let k = key.clone();
    until(&mut h, "its output", move |a| {
        a.sessions[&k].shell.tabs[0]
            .term
            .screen_text()
            .matches("typed-one")
            .count()
            >= 2
    });
    // the phone draws a prompt and a command; the user only presses Enter
    app_mut(&mut h).sessions.get_mut(&key).unwrap().shell.tabs[0]
        .term
        .advance(b"\r\nfake:/ $ drawn-by-the-phone");
    step(&mut h);
    h.key_press(Key::Enter);
    for _ in 0..4 {
        step(&mut h);
    }
    let hist = &app(&h).sessions[&key].shell.history;
    assert!(hist.iter().any(|c| c == "echo typed-one"), "{hist:?}");
    assert!(
        !hist.iter().any(|c| c.contains("drawn-by-the-phone")),
        "{hist:?}"
    );
}

/// Review L-5: privacy mode switched on in a frame is taken before the
/// next frame feeds anything - the recording is gone after that one frame,
/// before any output reached it.
#[test]
fn privacy_is_taken_before_the_feed() {
    let f = FakeServer::start();
    f.add_phone("PRIVFIRST", Phone::default());
    let mut h = harness(f.addr, tmpdir("privfirst"), Default::default());
    let key = shell_tab(&mut h);
    open_terminal(&mut h, &key);
    menu(&mut h, "More", "Record to a file…");
    step(&mut h);
    h.get_by_label("Start recording").click();
    let k = key.clone();
    until(&mut h, "recording", move |a| {
        matches!(
            a.sessions[&k].shell.tabs[0].recording,
            Some(axross_android_buddy::ui::shell::tab::Recording::On(..))
        )
    });
    // (another tab shown: only the feed and the sync touch the terminal;
    // as a switch in the window sets it: the setting only)
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Files;
    h.step();
    app_mut(&mut h).settings.privacy = true;
    h.step();
    assert!(
        app(&h).sessions[&key].shell.tabs[0].recording.is_none(),
        "a frame fed the recorder before privacy mode was taken"
    );
}
