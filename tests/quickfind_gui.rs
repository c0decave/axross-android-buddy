//! The file manager's quick search (0.2.1) in the real window, driven as
//! a user would (egui_kittest: keys, typed text, pointer, accessibility
//! names) against the fake phone and a folder of this computer:
//!
//! - the type-ahead: one letter, the same again (cycling), a prefix of
//!   two within the pause and a new one after it, no match (said, nothing
//!   moves), `Ä`/`ä`, the ".." row never taken, in both panes; the
//!   shortcuts keep their meaning (Ctrl+A, F7 and its text field, Enter,
//!   Backspace), and the jump is said to screen readers (a live region);
//! - Ctrl+F the filter, Esc empties it and gives the list the keys back;
//!   wildcards;
//! - "Search subfolders" on the phone (one `find`; `ls -R` on a phone
//!   without it) and on this computer (a walk that never follows a link):
//!   the depth and the result limits, hidden files as the setting says,
//!   Cancel, names that are shell syntax (quotes, `$()`, a newline, a
//!   leading `-`) found as names and never run, a result opened in its
//!   folder with it selected, and copy, delete and install on results
//!   through the usual questions;
//! - the APK browser: the same type-ahead and filter, "Find APKs in
//!   subfolders", Tab completion in its path, quick places and recent
//!   folders;
//! - time budgets: a key in a list of 100,000 entries, and every frame
//!   while a search runs.
#![cfg(unix)]

mod common;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::files::Side;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Node, Phone};
use egui::{Key, Modifiers, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type State = Option<App>;

/// How many times the expected time a wait may take (a busy runner, as
/// tests/install_replace_gui.rs's).
const WAIT_SLACK: u32 = 4;

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1400.0, 900.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home.clone(),
                        Default::default(),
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

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

fn session<'a>(h: &'a Harness<'_, State>) -> &'a axross_android_buddy::ui::Session {
    let a = app(h);
    &a.sessions[a.selected.as_ref().unwrap()]
}

fn session_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut axross_android_buddy::ui::Session {
    let a = app_mut(h);
    let k = a.selected.clone().unwrap();
    a.sessions.get_mut(&k).unwrap()
}

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn until(
    h: &mut Harness<'_, State>,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(
            t.elapsed() < Duration::from_secs(30) * WAIT_SLACK,
            "not within {:?}: {what}",
            Duration::from_secs(30) * WAIT_SLACK
        );
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    steps(h, 2);
}

fn has(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

/// Text typed (each character a frame, a quarter of a second apart in
/// egui's time - well within the type-ahead's pause).
fn typ(h: &mut Harness<'_, State>, text: &str) {
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.step();
    }
    steps(h, 1);
}

/// More than the type-ahead's pause (1 s) of egui's time.
fn pause(h: &mut Harness<'_, State>) {
    steps(h, 6);
}

fn tmpdir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("buddy-qf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn file(p: &mut Phone, path: &str, data: &[u8]) {
    p.files.insert(path.as_bytes().to_vec(), Node::file(data));
}

fn dir(p: &mut Phone, path: &str) {
    p.files.insert(path.as_bytes().to_vec(), Node::dir());
}

/// A phone whose Download has names for the type-ahead, and a tree to
/// search below /sdcard.
fn phone(model: &str) -> Phone {
    let mut p = Phone::new(model);
    for d in ["/sdcard/Download/Apricot", "/sdcard/Download/inbox"] {
        dir(&mut p, d);
    }
    for f in [
        "app.apk",
        "apple.txt",
        "avocado.txt",
        "banana.txt",
        "cherry.txt",
        "Ärger.txt",
    ] {
        let data: &[u8] = if f == "app.apk" {
            b"PK\x03\x04phone apk"
        } else {
            b"x"
        };
        file(&mut p, &format!("/sdcard/Download/{f}"), data);
    }
    for d in [
        "/sdcard/DCIM",
        "/sdcard/DCIM/2024",
        "/sdcard/DCIM/2024/a",
        "/sdcard/DCIM/2024/b",
        "/sdcard/.thumbnails",
        "/sdcard/odd",
        "/sdcard/apps",
        "/sdcard/apps/old",
    ] {
        dir(&mut p, d);
    }
    file(&mut p, "/sdcard/DCIM/2024/a/IMG_1.jpg", b"one");
    file(&mut p, "/sdcard/DCIM/2024/b/img_2.JPG", b"two");
    file(&mut p, "/sdcard/.thumbnails/IMG_3.jpg", b"thumb");
    // names that are shell syntax: found as names, never run
    file(&mut p, "/sdcard/odd/it's $(reboot).jpg", b"q");
    file(&mut p, "/sdcard/odd/-rf.jpg", b"dash");
    file(&mut p, "/sdcard/odd/new\nline.jpg", b"nl");
    file(&mut p, "/sdcard/odd/`id`;x.jpg", b"tick");
    file(&mut p, "/sdcard/apps/old/game.apk", b"PK\x03\x04game");
    file(&mut p, "/sdcard/apps/bundle.xapk", b"PK\x03\x04bundle");
    // deeper than the search looks (16 levels below /sdcard)
    let mut deep = String::from("/sdcard/deep");
    for i in 0..18 {
        dir(&mut p, &deep);
        deep.push_str(&format!("/d{i}"));
    }
    dir(&mut p, &deep);
    file(&mut p, &format!("{deep}/IMG_deep.jpg"), b"deep");
    p
}

fn home(name: &str) -> PathBuf {
    let h = tmpdir(name);
    for f in ["alpha.txt", "beta.txt", "zeta.txt", "local.apk"] {
        std::fs::write(h.join(f), b"pc").unwrap();
    }
    std::fs::create_dir_all(h.join("Beta2")).unwrap();
    std::fs::create_dir_all(h.join("Downloads")).unwrap();
    h
}

/// Opened, both panes listed, the phone's Download shown and focused.
fn ready(h: &mut Harness<'_, State>) {
    until(h, "the phone opened", |h| {
        app(h)
            .selected
            .as_ref()
            .and_then(|k| app(h).sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    until(h, "the PC listed", |h| has(h, "alpha.txt"));
    go_phone(h, b"/sdcard/Download");
    until(h, "the phone's Download listed", |h| has(h, "apple.txt"));
    session_mut(h).files.focus = Side::Phone;
    steps(h, 2);
}

fn go_phone(h: &mut Harness<'_, State>, path: &[u8]) {
    let a = app_mut(h);
    let jobs = a.jobs.clone();
    let key = a.selected.clone().unwrap();
    let s = a.sessions.get_mut(&key).unwrap();
    let dev = s.device.clone().unwrap();
    s.files.open_phone_folder(&jobs, &key, &dev, path);
    let want = path.to_vec();
    until(h, "the phone's folder listed", |h| {
        let r = &session(h).files.remote;
        r.dir == want && r.loading_since.is_none()
    });
}

/// The name of the phone pane's keyboard row.
fn phone_cursor(h: &Harness<'_, State>) -> Option<String> {
    let r = &session(h).files.remote;
    r.cursor
        .map(|c| String::from_utf8_lossy(&r.items[c].name).into_owned())
}

fn pc_cursor(h: &Harness<'_, State>) -> Option<String> {
    let l = &session(h).files.local;
    l.cursor.map(|c| l.items[c].name.clone())
}

fn double_click(h: &mut Harness<'_, State>, at: Pos2) {
    h.event(egui::Event::PointerMoved(at));
    h.step();
    for _ in 0..2 {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
    }
    h.step();
    steps(h, 2);
}

fn click_at(h: &mut Harness<'_, State>, at: Pos2) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    steps(h, 3);
}

/// The row `label` in a pane (a name can be in both).
fn row(h: &Harness<'_, State>, label: &str, phone: bool) -> Pos2 {
    let (pc, ph) = session(h).files.pane_rects();
    let pane = if phone { ph } else { pc };
    h.query_all_by_label(label)
        .map(|n| n.rect())
        .find(|r| pane.contains(r.center()))
        .unwrap_or_else(|| panic!("no row {label:?}"))
        .center()
}

// ---------------------------------------------------------------- type-ahead

#[test]
fn the_type_ahead_jumps_cycles_and_extends_in_both_panes() {
    let f = FakeServer::start();
    f.add_phone("QF1", phone("Pixel_9"));
    let dir = home("ta");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    assert!(session(&h).files.remote.up, "the .. row is shown here");
    // one letter: the first entry with it (folders first), never ".."
    typ(&mut h, "a");
    assert_eq!(phone_cursor(&h).as_deref(), Some("Apricot"));
    let r = &session(&h).files.remote;
    assert!(!r.up_cursor);
    assert_eq!(r.selected.len(), 1);
    // said to screen readers: a polite live region with the name
    let note = h.get_by_label("\"a\": Apricot");
    assert_eq!(
        note.accesskit_node().live(),
        egui::accesskit::Live::Polite,
        "the jump is not announced"
    );
    // the same letter again and again: the next ones, round
    typ(&mut h, "a");
    assert_eq!(phone_cursor(&h).as_deref(), Some("app.apk"));
    typ(&mut h, "aa");
    assert_eq!(phone_cursor(&h).as_deref(), Some("avocado.txt"));
    typ(&mut h, "a");
    assert_eq!(phone_cursor(&h).as_deref(), Some("Apricot"), "round");
    // after the pause, two letters within it: a prefix
    // (a first letter again after the pause: the next with it, from
    // Apricot - app.apk; "ap" holds there)
    pause(&mut h);
    typ(&mut h, "ap");
    assert_eq!(phone_cursor(&h).as_deref(), Some("app.apk"));
    typ(&mut h, "pl");
    assert_eq!(phone_cursor(&h).as_deref(), Some("apple.txt"));
    // no match: said, nothing moves (and no beep: nothing else happens)
    pause(&mut h);
    typ(&mut h, "q");
    assert!(has(&h, "No name starts with \"q\""));
    assert_eq!(phone_cursor(&h).as_deref(), Some("apple.txt"));
    // Unicode: Ä is ä; "a" is not the a of an ä
    pause(&mut h);
    typ(&mut h, "Ä");
    assert_eq!(phone_cursor(&h).as_deref(), Some("Ärger.txt"));
    pause(&mut h);
    typ(&mut h, "C");
    assert_eq!(phone_cursor(&h).as_deref(), Some("cherry.txt"));
    // the note goes after the pause
    pause(&mut h);
    assert!(!has(&h, "\"C\": cherry.txt"));
    // the other pane (Tab): this computer's, the same rules
    h.key_press(Key::Tab);
    steps(&mut h, 2);
    assert_eq!(session(&h).files.focus, Side::Pc);
    typ(&mut h, "b");
    assert_eq!(pc_cursor(&h).as_deref(), Some("Beta2"));
    typ(&mut h, "b");
    assert_eq!(pc_cursor(&h).as_deref(), Some("beta.txt"));
    assert_eq!(
        phone_cursor(&h).as_deref(),
        Some("cherry.txt"),
        "the other pane moved"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_shortcuts_keep_their_meaning() {
    let f = FakeServer::start();
    f.add_phone("QF2", phone("Pixel_9"));
    let dir = home("keys");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    // Ctrl+A (its "a" with Ctrl is no letter typed): all selected
    h.input_mut()
        .events
        .push(egui::Event::ModifiersChanged(Modifiers::COMMAND));
    h.input_mut().events.push(egui::Event::Key {
        key: Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    });
    h.input_mut().events.push(egui::Event::Text("a".into()));
    h.step();
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    steps(&mut h, 2);
    let now = h.ctx.input(|i| i.time);
    let r = &session(&h).files.remote;
    assert_eq!(r.selected.len(), r.items.len(), "Ctrl+A");
    assert!(r.typed(now).is_none(), "Ctrl+A typed");
    // Alt+letter: no jump either
    h.input_mut()
        .events
        .push(egui::Event::ModifiersChanged(Modifiers::ALT));
    h.input_mut().events.push(egui::Event::Text("c".into()));
    h.step();
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    steps(&mut h, 1);
    assert_ne!(
        phone_cursor(&h).as_deref(),
        Some("cherry.txt"),
        "Alt+c jumped"
    );
    // F7: the new folder's field takes the letters, not the list
    typ(&mut h, "b");
    assert_eq!(phone_cursor(&h).as_deref(), Some("banana.txt"));
    h.key_press(Key::F7);
    steps(&mut h, 3);
    assert!(has(&h, "New folder on the phone:"));
    pause(&mut h);
    typ(&mut h, "cz");
    assert_eq!(
        phone_cursor(&h).as_deref(),
        Some("banana.txt"),
        "typed into the list"
    );
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!has(&h, "New folder on the phone:"));
    // Enter opens the folder jumped to; Backspace goes up
    pause(&mut h);
    typ(&mut h, "in");
    assert_eq!(phone_cursor(&h).as_deref(), Some("inbox"));
    h.key_press(Key::Enter);
    until(&mut h, "opened", |h| {
        session(h).files.remote_path == b"/sdcard/Download/inbox"
    });
    h.key_press(Key::Backspace);
    until(&mut h, "up", |h| {
        session(h).files.remote_path == b"/sdcard/Download"
            && session(h).files.remote.loading_since.is_none()
    });
    // arrows still move the cursor one row
    pause(&mut h);
    typ(&mut h, "apple");
    assert_eq!(phone_cursor(&h).as_deref(), Some("apple.txt"));
    h.key_press(Key::ArrowDown);
    steps(&mut h, 2);
    assert_eq!(phone_cursor(&h).as_deref(), Some("avocado.txt"));
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------- Ctrl+F, Esc

#[test]
fn ctrl_f_focuses_the_filter_and_esc_empties_it() {
    let f = FakeServer::start();
    f.add_phone("QF3", phone("Pixel_9"));
    let dir = home("ctrlf");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(&mut h, 3);
    assert!(h.ctx.text_edit_focused(), "Ctrl+F focused no field");
    typ(&mut h, "*.TXT");
    assert_eq!(session(&h).files.remote.filter, "*.TXT");
    // wildcards, without case
    assert!(has(&h, "apple.txt") && !has(&h, "app.apk"));
    assert!(has(&h, "6 of 9 items"), "the status line");
    // the list does not take the letters while the field has them
    assert_eq!(phone_cursor(&h), None);
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(
        session(&h).files.remote.filter.is_empty(),
        "Esc emptied nothing"
    );
    assert!(!h.ctx.text_edit_focused(), "the field kept the keys");
    assert!(has(&h, "app.apk"));
    // the list has the keys again
    typ(&mut h, "c");
    assert_eq!(phone_cursor(&h).as_deref(), Some("cherry.txt"));
    // the left pane's filter (Tab, then Ctrl+F)
    h.key_press(Key::Tab);
    steps(&mut h, 2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(&mut h, 3);
    typ(&mut h, "eta");
    assert_eq!(session(&h).files.local.filter, "eta");
    assert!(session(&h).files.remote.filter.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------- search on the phone

/// Searches the phone's pane for `pattern` (Ctrl+F, typed, Enter) and
/// waits for the results.
fn search_phone(h: &mut Harness<'_, State>, pattern: &str) {
    session_mut(h).files.focus = Side::Phone;
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(h, 2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    steps(h, 1);
    typ(h, pattern);
    h.key_press(Key::Enter);
    // (the key's frames first: the last search's results are no answer)
    steps(h, 2);
    until(h, "the search's results", |h| {
        let s = session(h);
        !s.files.finder_phone.is_running() && s.files.finder_phone.done.is_some()
    });
}

fn found_names(h: &Harness<'_, State>) -> Vec<String> {
    let r = &session(h).files.remote;
    let mut v: Vec<String> = r
        .items
        .iter()
        .map(|e| String::from_utf8_lossy(&e.name).into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn a_search_on_the_phone_finds_names_safely_within_its_limits() {
    let f = FakeServer::start();
    let id = f.add_phone("QF4", phone("Pixel_9"));
    let dir = home("sphone");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    go_phone(&mut h, b"/sdcard");
    search_phone(&mut h, "*.jpg");
    assert!(session(&h).files.remote.is_found());
    assert_eq!(
        found_names(&h),
        [
            "DCIM/2024/a/IMG_1.jpg",
            "DCIM/2024/b/img_2.JPG",
            "DCIM/Camera/IMG_0001.jpg",
            "odd/-rf.jpg",
            "odd/`id`;x.jpg",
            "odd/it's $(reboot).jpg",
            "odd/new\nline.jpg",
        ],
        "not the hidden folder's, not deeper than 16"
    );
    assert!(has(&h, "7 results"));
    // the rows: their name, their folder (a column, and for screen readers)
    assert!(has(&h, "IMG_1.jpg, in DCIM/2024/a"));
    assert!(has(&h, "Folder"));
    // one find, its pattern quoted; nothing of the names ran
    {
        let ph = f.phone(id);
        let p = ph.lock().unwrap();
        assert!(p.reboots.is_empty(), "a name ran");
        let finds: Vec<&String> = p
            .commands
            .iter()
            .filter(|c| c.starts_with("find -H /sdcard -mindepth"))
            .collect();
        assert_eq!(finds.len(), 1, "{:?}", p.commands);
        assert!(
            finds[0].contains("-iname *.*j*p*g* -print0"),
            "{}",
            finds[0]
        );
        assert!(
            !p.commands
                .iter()
                .any(|c| c.starts_with("id") || c == "x.jpg")
        );
    }
    // hidden files as the setting says (a new search)
    session_mut(&mut h).files.show_hidden = true;
    steps(&mut h, 2);
    search_phone(&mut h, "img_*");
    assert_eq!(
        found_names(&h),
        [
            ".thumbnails/IMG_3.jpg",
            "DCIM/2024/a/IMG_1.jpg",
            "DCIM/2024/b/img_2.JPG",
            "DCIM/Camera/IMG_0001.jpg",
        ]
    );
    session_mut(&mut h).files.show_hidden = false;
    // a plain text means "contains"; a pattern that is shell syntax is text
    search_phone(&mut h, "$(reboot)");
    assert_eq!(found_names(&h), ["odd/it's $(reboot).jpg"]);
    search_phone(&mut h, "-rf");
    assert_eq!(found_names(&h), ["odd/-rf.jpg"]);
    search_phone(&mut h, "it's");
    assert_eq!(found_names(&h), ["odd/it's $(reboot).jpg"]);
    assert!(f.phone(id).lock().unwrap().reboots.is_empty());
    // Esc: the folder again
    session_mut(&mut h).files.remote.filter.clear();
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!session(&h).files.remote.is_found());
    assert!(has(&h, "DCIM"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_result_opens_in_its_folder_and_takes_the_usual_actions() {
    let f = FakeServer::start();
    let id = f.add_phone("QF5", phone("Pixel_9"));
    let dir = home("sact");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    go_phone(&mut h, b"/sdcard");
    search_phone(&mut h, "*.jpg");
    // F5 on a result: copied to this computer's folder
    let at = row(&h, "IMG_1.jpg, in DCIM/2024/a", true);
    click_at(&mut h, at);
    h.key_press(Key::F5);
    until(&mut h, "copied to the PC", |_| {
        dir.join("IMG_1.jpg").exists()
    });
    assert_eq!(std::fs::read(dir.join("IMG_1.jpg")).unwrap(), b"one");
    // the results again after the job, the selection kept by name
    until(&mut h, "searched again", |h| {
        !session(h).files.finder_phone.is_running()
    });
    assert!(session(&h).files.remote.is_found());
    // Del on a result: the phone's gated question first, then gone
    let at = row(&h, "-rf.jpg, in odd", true);
    click_at(&mut h, at);
    h.key_press(Key::Delete);
    steps(&mut h, 3);
    assert!(app(&h).ask.is_some(), "no question before a delete");
    assert!(
        f.phone(id)
            .lock()
            .unwrap()
            .files
            .contains_key(&b"/sdcard/odd/-rf.jpg"[..])
    );
    // (yes only once the phone's identity is read again: before that the
    // answer does nothing - a slow runner reads it after more frames)
    until(&mut h, "the phone checked for the question", |h| {
        app(h).ask.as_ref().is_some_and(|q| q.identity.is_some())
    });
    app_mut(&mut h).ask_yes();
    until(&mut h, "deleted on the phone", |_| {
        !f.phone(id)
            .lock()
            .unwrap()
            .files
            .contains_key(&b"/sdcard/odd/-rf.jpg"[..])
    });
    until(&mut h, "the results again", |h| {
        !session(h).files.finder_phone.is_running()
            && !found_names(h).contains(&"odd/-rf.jpg".to_owned())
    });
    assert!(
        f.phone(id)
            .lock()
            .unwrap()
            .files
            .contains_key(&b"/sdcard/odd/new\nline.jpg"[..])
    );
    // a double click: the result's folder, the result selected
    let at = row(&h, "img_2.JPG, in DCIM/2024/b", true);
    double_click(&mut h, at);
    until(&mut h, "its folder", |h| {
        let r = &session(h).files.remote;
        r.dir == b"/sdcard/DCIM/2024/b" && r.loading_since.is_none() && r.cursor.is_some()
    });
    assert!(!session(&h).files.remote.is_found());
    assert_eq!(phone_cursor(&h).as_deref(), Some("img_2.JPG"));
    assert_eq!(session(&h).files.remote.selected.len(), 1);
    // Enter on a result does the same; Ctrl+I installs an APK result
    go_phone(&mut h, b"/sdcard");
    search_phone(&mut h, "*.apk");
    assert_eq!(found_names(&h), ["Download/app.apk", "apps/old/game.apk"]);
    let at = row(&h, "game.apk, in apps/old", true);
    click_at(&mut h, at);
    h.key_press_modifiers(Modifiers::COMMAND, Key::I);
    until(&mut h, "installed", |_| {
        f.phone(id)
            .lock()
            .unwrap()
            .installed
            .iter()
            .any(|a| a == b"PK\x03\x04game")
    });
    h.key_press(Key::Enter);
    until(&mut h, "Enter: its folder", |h| {
        let r = &session(h).files.remote;
        r.dir == b"/sdcard/apps/old" && r.loading_since.is_none() && r.cursor.is_some()
    });
    assert_eq!(phone_cursor(&h).as_deref(), Some("game.apk"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_search_stops_at_its_limit_and_on_cancel() {
    let f = FakeServer::start();
    let mut p = phone("Pixel_9");
    dir(&mut p, "/sdcard/many");
    for i in 0..1500 {
        file(&mut p, &format!("/sdcard/many/f{i:04}.dat"), b"m");
    }
    let id = f.add_phone("QF6", p);
    let home = home("slimit");
    let mut h = harness(f.addr, home.clone());
    ready(&mut h);
    go_phone(&mut h, b"/sdcard");
    search_phone(&mut h, "*.dat");
    assert_eq!(session(&h).files.remote.items.len(), 1000);
    assert!(has(&h, "1000 results (limit reached)"));
    // Cancel: the phone slow to answer, the search stopped, nothing lands
    f.phone(id).lock().unwrap().shell_delay_ms = 2500;
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    session_mut(&mut h).files.remote.filter = "f00*".into();
    steps(&mut h, 1);
    session_mut(&mut h).files.focus = Side::Phone;
    let right = session(&h).files.pane_rects().1.left();
    h.get_all_by_label("Search subfolders")
        .find(|n| n.rect().center().x > right)
        .unwrap()
        .click();
    steps(&mut h, 3);
    assert!(session(&h).files.finder_phone.is_running());
    assert!(has(&h, "Searching… 0 found"));
    h.get_all_by_label("Cancel")
        .find(|n| n.rect().center().x > right)
        .unwrap()
        .click();
    steps(&mut h, 3);
    assert!(!session(&h).files.finder_phone.is_running());
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(4) {
        h.step();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !session(&h).files.remote.is_found(),
        "a cancelled search landed"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_phone_without_find_is_searched_with_ls() {
    let f = FakeServer::start();
    let mut p = phone("Nexus_5");
    p.no_find = true;
    let id = f.add_phone("QF7", p);
    let dir = home("sls");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    go_phone(&mut h, b"/sdcard");
    search_phone(&mut h, "*.jpg");
    // (a name with a newline can't be told apart in ls's lines: left out)
    assert_eq!(
        found_names(&h),
        [
            "DCIM/2024/a/IMG_1.jpg",
            "DCIM/2024/b/img_2.JPG",
            "DCIM/Camera/IMG_0001.jpg",
            "odd/-rf.jpg",
            "odd/`id`;x.jpg",
            "odd/it's $(reboot).jpg",
        ]
    );
    let d = session(&h).files.finder_phone.done.clone().unwrap();
    assert!(d.note.unwrap().contains("ls -R"));
    let ph = f.phone(id);
    let p = ph.lock().unwrap();
    assert!(p.commands.iter().any(|c| c.starts_with("ls -R /sdcard")));
    assert!(p.reboots.is_empty());
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------- search on this computer

#[test]
fn a_search_on_this_computer_walks_without_loops() {
    let f = FakeServer::start();
    let id = f.add_phone("QF8", phone("Pixel_9"));
    let dir = home("spc");
    std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
    std::fs::write(dir.join("a/b/c/Photo.JPG"), b"photo").unwrap();
    std::fs::create_dir_all(dir.join(".hidden")).unwrap();
    std::fs::write(dir.join(".hidden/x.jpg"), b"h").unwrap();
    std::fs::write(dir.join("a/it's $(x).jpg"), b"q").unwrap();
    // a loop: a link to the folder above, and one to the root
    std::os::unix::fs::symlink("..", dir.join("a/b/up")).unwrap();
    std::os::unix::fs::symlink(&dir, dir.join("a/root")).unwrap();
    let mut deep = dir.join("deep");
    for i in 0..18 {
        deep = deep.join(format!("d{i}"));
    }
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("deep.jpg"), b"d").unwrap();
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    session_mut(&mut h).files.focus = Side::Pc;
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(&mut h, 2);
    typ(&mut h, "*.jpg");
    h.key_press(Key::Enter);
    until(&mut h, "the PC's results", |h| {
        let s = session(h);
        !s.files.finder_pc.is_running() && s.files.finder_pc.done.is_some()
    });
    let l = &session(&h).files.local;
    assert!(l.is_found());
    let mut names: Vec<String> = l.items.iter().map(|e| e.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["a/b/c/Photo.JPG", "a/it's $(x).jpg"]);
    // F5: a result to the phone's folder
    let at = row(&h, "Photo.JPG, in a/b/c", false);
    click_at(&mut h, at);
    h.key_press(Key::F5);
    until(&mut h, "copied to the phone", |_| {
        f.phone(id)
            .lock()
            .unwrap()
            .files
            .contains_key(&b"/sdcard/Download/Photo.JPG"[..])
    });
    // Enter: its folder, it selected
    until(&mut h, "searched again", |h| {
        !session(h).files.finder_pc.is_running()
    });
    let at = row(&h, "Photo.JPG, in a/b/c", false);
    click_at(&mut h, at);
    h.key_press(Key::Enter);
    until(&mut h, "its folder", |h| {
        let s = &session(h).files;
        s.local_path == dir.join("a/b/c")
            && s.local.loading_since.is_none()
            && s.local.cursor.is_some()
    });
    assert_eq!(pc_cursor(&h).as_deref(), Some("Photo.JPG"));
    let _ = std::fs::remove_dir_all(&dir);
}

// --------------------------------------------------------------- the APK browser

#[test]
fn the_apk_browser_has_the_same_quick_search() {
    let f = FakeServer::start();
    let id = f.add_phone("QF9", phone("Pixel_9"));
    let dir = home("apk");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    session_mut(&mut h).tab = Tab::Apps;
    steps(&mut h, 3);
    h.get_by_label("Install APK…").click();
    steps(&mut h, 3);
    h.get_by_label("Phone").click();
    until(&mut h, "the phone's Download", |h| has(h, "app.apk"));
    // quick places
    assert!(has(&h, "Download") && has(&h, "Storage"));
    h.get_by_label("Storage").click();
    until(&mut h, "the storage", |h| has(h, "DCIM"));
    // the type-ahead
    typ(&mut h, "o");
    {
        let p = session(&h).apps.picker.as_ref().unwrap();
        let c = p.phone.cursor.unwrap();
        assert_eq!(p.phone.items[c].name, b"odd");
    }
    // Tab completes a folder in the path field
    let te = h.get_by_label("Folder:");
    te.focus();
    steps(&mut h, 2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    steps(&mut h, 1);
    typ(&mut h, "/sdcard/ap");
    h.key_press(Key::Tab);
    until(&mut h, "completed and listed", |h| {
        session(h)
            .apps
            .picker
            .as_ref()
            .is_some_and(|p| p.phone_path == b"/sdcard/apps" && p.phone.loading_since.is_none())
    });
    assert!(h.ctx.text_edit_focused(), "Tab left the field");
    // Find APKs in subfolders, from /sdcard
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    h.get_by_label("Storage").click();
    until(&mut h, "the storage", |h| has(h, "DCIM"));
    h.get_by_label("Find APKs in subfolders").click();
    until(&mut h, "the APKs found", |h| {
        session(h)
            .apps
            .picker
            .as_ref()
            .is_some_and(|p| p.phone.is_found() && !p.finder_phone.is_running())
    });
    {
        let p = session(&h).apps.picker.as_ref().unwrap();
        let mut n: Vec<String> = p
            .phone
            .items
            .iter()
            .map(|e| String::from_utf8_lossy(&e.name).into_owned())
            .collect();
        n.sort();
        assert_eq!(
            n,
            ["Download/app.apk", "apps/bundle.xapk", "apps/old/game.apk"]
        );
    }
    assert!(has(&h, "3 results"));
    // the filter narrows them; Ctrl+F reaches it
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(&mut h, 2);
    typ(&mut h, "game");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    // (Esc emptied the field: the three again; typed "g": game.apk)
    typ(&mut h, "g");
    {
        let p = session(&h).apps.picker.as_ref().unwrap();
        let c = p.phone.cursor.unwrap();
        assert_eq!(p.phone.items[c].name, b"apps/old/game.apk");
    }
    // Enter installs the result
    h.key_press(Key::Enter);
    until(&mut h, "installed", |_| {
        f.phone(id)
            .lock()
            .unwrap()
            .installed
            .iter()
            .any(|a| a == b"PK\x03\x04game")
    });
    // its folder is a recent one now (and kept in the settings)
    assert_eq!(
        session(&h).apps.recent_phone.first().map(|v| v.as_slice()),
        Some(&b"/sdcard/apps/old"[..])
    );
    steps(&mut h, 3);
    assert_eq!(
        app(&h)
            .settings
            .apk_recent_phone
            .first()
            .map(String::as_str),
        Some("/sdcard/apps/old")
    );
    // this computer's quick places, and its recent folders
    h.get_by_label("Install APK…").click();
    steps(&mut h, 3);
    h.get_by_label("This computer").click();
    steps(&mut h, 3);
    assert!(has(&h, "Downloads") && has(&h, "Home"));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- budgets

/// A key in a pane of 100,000 entries: the frame stays far inside its
/// budget (the folded names are made once per listing, on its worker).
#[test]
fn the_type_ahead_in_100k_entries_keeps_the_frame_budget() {
    let f = FakeServer::start();
    f.add_phone("QF10", phone("Pixel_9"));
    let dir = home("budget");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    let items: Vec<axross_android_buddy::ops::LocalEntry> = (0..100_000)
        .map(|i| axross_android_buddy::ops::LocalEntry {
            name: format!("file_{i:06}_Été.txt"),
            path: dir.join(format!("file_{i:06}_Été.txt")),
            is_dir: false,
            size: 1,
            modified: None,
            mode: None,
            link: false,
        })
        .collect();
    // (made ready as the worker does, off the measured frames)
    let p = axross_android_buddy::ui::filelist::Prepared::new(items);
    {
        let s = session_mut(&mut h);
        s.files.local.set_prepared(p);
        s.files.focus = Side::Pc;
    }
    steps(&mut h, 3);
    let mut worst = Duration::ZERO;
    for c in ["f", "f", "i", "l", "e", "_", "0", "9", "z"] {
        h.event(egui::Event::Text(c.into()));
        let t = common::Wall::now();
        h.step();
        worst = worst.max(t.elapsed());
    }
    assert!(pc_cursor(&h).is_some());
    // (a debug build on a shared CI machine: a frame of a release build
    // is a fraction of this)
    assert!(
        worst < Duration::from_millis(400),
        "a key's frame took {worst:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// While a search of a big phone folder runs, every frame stays short:
/// the search is the worker's.
#[test]
fn the_gui_never_waits_for_a_search() {
    let f = FakeServer::start();
    let mut p = phone("Pixel_9");
    dir(&mut p, "/sdcard/big");
    for i in 0..20_000 {
        file(&mut p, &format!("/sdcard/big/n{i:05}.bin"), b"");
    }
    p.shell_delay_ms = 1500;
    f.add_phone("QF11", p);
    let home = home("nofreeze");
    let mut h = harness(f.addr, home.clone());
    ready(&mut h);
    go_phone(&mut h, b"/sdcard");
    session_mut(&mut h).files.remote.filter = "*.bin".into();
    let a = app_mut(&mut h);
    let jobs = a.jobs.clone();
    let key = a.selected.clone().unwrap();
    let s = a.sessions.get_mut(&key).unwrap();
    let dev = s.device.clone().unwrap();
    s.files.start_search(&jobs, &key, &dev, Side::Phone);
    let mut worst = Duration::ZERO;
    let t0 = Instant::now();
    while session(&h).files.finder_phone.is_running() {
        assert!(
            t0.elapsed() < Duration::from_secs(60),
            "the search never ended"
        );
        let t = common::Wall::now();
        h.step();
        worst = worst.max(t.elapsed());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(worst < Duration::from_millis(400), "a frame took {worst:?}");
    assert_eq!(session(&h).files.remote.items.len(), 1000);
    let _ = std::fs::remove_dir_all(&home);
}

// ------------------------------------------------------- another phone

/// The left pane showing another phone: the same type-ahead, Ctrl+F and
/// search there (its own `find`, its own results, a copy from a result
/// to this pane's phone).
#[test]
fn another_phone_in_the_left_pane_has_the_same_quick_search() {
    use axross_android_buddy::jobs::DeviceKey;
    let f = FakeServer::start();
    let ida = f.add_phone("QFA", phone("Pixel_9"));
    let idb = f.add_phone("QFB", phone("Galaxy"));
    let home = home("peer");
    let mut h = harness(f.addr, home.clone());
    until(&mut h, "two phones", |h| app(h).devices.len() == 2);
    let ka = DeviceKey {
        serial: "QFA".into(),
        transport_id: Some(ida),
    };
    let kb = DeviceKey {
        serial: "QFB".into(),
        transport_id: Some(idb),
    };
    app_mut(&mut h).selected = Some(ka.clone());
    until(&mut h, "A opened", |h| {
        app(h).sessions.get(&ka).is_some_and(|s| s.device.is_some())
    });
    app_mut(&mut h).sessions.get_mut(&ka).unwrap().tab = Tab::Files;
    steps(&mut h, 2);
    let tb = app(&h).tags().into_iter().find(|t| t.key == kb).unwrap();
    app_mut(&mut h)
        .sessions
        .get_mut(&ka)
        .unwrap()
        .files
        .show_left(Some(&tb));
    until(&mut h, "B ready", |h| {
        app(h).sessions.get(&kb).is_some_and(|s| s.device.is_some())
    });
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let s = a.sessions.get_mut(&ka).unwrap();
        s.files.open_other_folder(&jobs, &ka, b"/sdcard/Download");
    }
    let peer_ok = |h: &Harness<'_, State>| {
        app(h).sessions[&ka].files.peer.as_ref().is_some_and(|p| {
            p.listing.dir == b"/sdcard/Download" && p.listing.loading_since.is_none()
        })
    };
    until(&mut h, "B's Download", peer_ok);
    app_mut(&mut h).sessions.get_mut(&ka).unwrap().files.focus = Side::Other;
    steps(&mut h, 2);
    let cursor = |h: &Harness<'_, State>| {
        let p = app(h).sessions[&ka].files.peer.as_ref().unwrap();
        p.listing
            .cursor
            .map(|c| String::from_utf8_lossy(&p.listing.items[c].name).into_owned())
    };
    typ(&mut h, "b");
    assert_eq!(cursor(&h).as_deref(), Some("banana.txt"));
    assert!(
        !app(&h).sessions[&ka]
            .files
            .peer
            .as_ref()
            .unwrap()
            .listing
            .up_cursor
    );
    // a search there: B's find, B's results
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let s = a.sessions.get_mut(&ka).unwrap();
        s.files.open_other_folder(&jobs, &ka, b"/sdcard");
    }
    until(&mut h, "B's storage", |h| {
        app(h).sessions[&ka]
            .files
            .peer
            .as_ref()
            .is_some_and(|p| p.listing.dir == b"/sdcard" && p.listing.loading_since.is_none())
    });
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(&mut h, 2);
    typ(&mut h, "img_1");
    h.key_press(Key::Enter);
    until(&mut h, "B's results", |h| {
        app(h).sessions[&ka]
            .files
            .peer
            .as_ref()
            .is_some_and(|p| p.listing.is_found() && !p.finder.is_running())
    });
    let p = app(&h).sessions[&ka].files.peer.as_ref().unwrap();
    let names: Vec<&[u8]> = p.listing.items.iter().map(|e| e.name.as_slice()).collect();
    assert_eq!(names, [&b"DCIM/2024/a/IMG_1.jpg"[..]]);
    assert!(
        f.phone(idb)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("find -H /sdcard -mindepth")),
        "not B's find"
    );
    assert!(
        !f.phone(ida)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("find -H /sdcard -mindepth")),
        "A searched"
    );
    // F5: the result to A's folder (phone to phone)
    {
        let s = app_mut(&mut h).sessions.get_mut(&ka).unwrap();
        s.files.select(false, 0);
    }
    steps(&mut h, 2);
    let mut to = app(&h).sessions[&ka].files.remote_path.clone();
    to.extend_from_slice(b"/IMG_1.jpg");
    h.key_press(Key::F5);
    until(&mut h, "copied to A", |_| {
        f.phone(ida).lock().unwrap().files.contains_key(&to)
    });
    let _ = std::fs::remove_dir_all(&home);
}

// ------------------------------------------------ review 0.2.1 regressions

/// H1: /sdcard is a link on every phone and find does not enter a link it
/// is given without -H (the fake now behaves so): the search of /sdcard
/// itself finds its files - with find -H, and with ls -R and a "/".
#[test]
fn the_search_of_the_linked_sdcard_finds_its_files() {
    for no_find in [false, true] {
        let f = FakeServer::start();
        let mut p = phone("Pixel_9");
        p.no_find = no_find;
        assert!(
            p.links.iter().any(|(from, _)| from == b"/sdcard"),
            "the fake's /sdcard is no link"
        );
        let id = f.add_phone("RH1", p);
        let dir = home("rh1");
        let mut h = harness(f.addr, dir.clone());
        ready(&mut h);
        go_phone(&mut h, b"/sdcard");
        search_phone(&mut h, "img_1");
        assert_eq!(
            found_names(&h),
            ["DCIM/2024/a/IMG_1.jpg"],
            "no_find {no_find}"
        );
        let ph = f.phone(id);
        let p = ph.lock().unwrap();
        if no_find {
            assert!(p.commands.iter().any(|c| c.starts_with("ls -R /sdcard/")));
        } else {
            assert!(
                p.commands
                    .iter()
                    .any(|c| c.starts_with("find -H /sdcard -mindepth"))
            );
        }
        drop(p);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// M1: a result dragged a few pixels and let go (over itself: the
/// results' free space) is no "move here" - nothing moves, a note says
/// why; onto a folder's row still works.
#[test]
fn a_short_drag_of_a_result_moves_nothing() {
    let f = FakeServer::start();
    let id = f.add_phone("RM1", phone("Pixel_9"));
    let dir = home("rm1");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    go_phone(&mut h, b"/sdcard");
    search_phone(&mut h, "*.jpg");
    let at = row(&h, "IMG_1.jpg, in DCIM/2024/a", true);
    click_at(&mut h, at);
    h.event(egui::Event::PointerMoved(at));
    h.event(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    steps(&mut h, 1);
    for dy in [4.0, 8.0, 12.0, 16.0, 20.0] {
        h.event(egui::Event::PointerMoved(at + egui::vec2(0.0, dy)));
        steps(&mut h, 1);
    }
    h.event(egui::Event::PointerButton {
        pos: at + egui::vec2(0.0, 20.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    steps(&mut h, 3);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        steps(&mut h, 2);
    }
    let ph = f.phone(id);
    let p = ph.lock().unwrap();
    assert!(
        p.files.contains_key(&b"/sdcard/DCIM/2024/a/IMG_1.jpg"[..]),
        "moved"
    );
    assert!(
        !p.files.contains_key(&b"/sdcard/IMG_1.jpg"[..]),
        "moved to the root"
    );
    drop(p);
    assert!(app(&h).ask.is_none());
    assert!(
        session(&h)
            .files
            .note
            .as_deref()
            .is_some_and(|n| n.contains("no folder")),
        "no word why"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// M2: a search started right after going to another folder, whose
/// listing is slow, never lands its results on the old folder's listing:
/// they wait for the new one.
#[test]
fn results_never_land_on_another_folders_listing() {
    let f = FakeServer::start();
    let mut ph = phone("Pixel_9");
    dir(&mut ph, "/sdcard/Download/sub");
    file(&mut ph, "/sdcard/Download/sub/needle.jpg", b"A's");
    dir(&mut ph, "/sdcard/big");
    dir(&mut ph, "/sdcard/big/sub");
    file(&mut ph, "/sdcard/big/sub/needle.jpg", b"B's");
    for i in 0..30_000 {
        file(&mut ph, &format!("/sdcard/big/f{i:05}.dat"), b"x");
    }
    f.add_phone("RM2", ph);
    let d = home("rm2");
    let mut h = harness(f.addr, d.clone());
    ready(&mut h);
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.files.open_phone_folder(&jobs, &key, &dev, b"/sdcard/big");
        s.files.remote.filter = "needle".into();
        s.files.start_search(&jobs, &key, &dev, Side::Phone);
    }
    let t = Instant::now();
    loop {
        assert!(t.elapsed() < Duration::from_secs(60), "no results");
        h.step();
        let r = &session(&h).files.remote;
        if r.is_found() {
            assert_eq!(r.dir, b"/sdcard/big", "results on the old folder's listing");
            let joined: Vec<Vec<u8>> = r
                .items
                .iter()
                .map(|e| buddy_device::files::join(&r.dir, &e.name))
                .collect();
            assert_eq!(joined, [b"/sdcard/big/sub/needle.jpg".to_vec()]);
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// L1: on a phone without find, a folder named "..:\nx" makes ls -R
/// print a header of its own - never a result outside the folder
/// searched.
#[test]
fn ls_r_never_yields_a_path_outside_the_folder() {
    let f = FakeServer::start();
    let mut ph = phone("Pixel_9");
    ph.no_find = true;
    dir(&mut ph, "/sdcard/Download/..:\nx");
    file(&mut ph, "/sdcard/Download/..:\nx/victim.jpg", b"bait");
    file(&mut ph, "/sdcard/victim.jpg", b"outside");
    f.add_phone("RL1", ph);
    let d = home("rl1");
    let mut h = harness(f.addr, d.clone());
    ready(&mut h);
    session_mut(&mut h).files.show_hidden = true;
    steps(&mut h, 2);
    go_phone(&mut h, b"/sdcard/Download");
    search_phone(&mut h, "victim*");
    let names = found_names(&h);
    assert!(
        names
            .iter()
            .all(|n| n.split('/').all(|p| p != ".." && p != ".")),
        "a result outside the folder: {names:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// L3: one path too long for the sync service is left out (and said),
/// never the whole search.
#[test]
fn a_path_too_long_is_left_out_not_the_search() {
    let f = FakeServer::start();
    let mut ph = phone("Pixel_9");
    let mut deep = String::from("/sdcard/long");
    dir(&mut ph, &deep);
    for i in 0..6 {
        deep.push_str(&format!("/{}{i}", "d".repeat(200)));
        dir(&mut ph, &deep);
    }
    file(&mut ph, &format!("{deep}/IMG_long.jpg"), b"far");
    f.add_phone("RL3", ph);
    let d = home("rl3");
    let mut h = harness(f.addr, d.clone());
    ready(&mut h);
    go_phone(&mut h, b"/sdcard");
    search_phone(&mut h, "img_*");
    let done = session(&h).files.finder_phone.done.clone().unwrap();
    assert!(done.error.is_none(), "the search failed: {:?}", done.error);
    assert!(found_names(&h).contains(&"DCIM/2024/a/IMG_1.jpg".to_owned()));
    assert!(!found_names(&h).iter().any(|n| n.ends_with("IMG_long.jpg")));
    assert!(done.note.unwrap_or_default().contains("could not be read"));
    let _ = std::fs::remove_dir_all(&d);
}

/// L5: the APK browser's recent folders: "Clear recent folders" forgets
/// them (the settings too); privacy mode keeps and shows none. I1: Tab
/// with nothing to complete leaves the path field.
#[test]
fn recent_folders_clear_and_stay_out_of_privacy_mode() {
    let f = FakeServer::start();
    let id = f.add_phone("RL5", phone("Pixel_9"));
    let dir = home("rl5");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    session_mut(&mut h).tab = Tab::Apps;
    steps(&mut h, 3);
    h.get_by_label("Install APK…").click();
    steps(&mut h, 3);
    h.get_by_label("Phone").click();
    until(&mut h, "the phone's Download", |h| has(h, "app.apk"));
    // I1: Tab in the path field with nothing to complete: out of it
    h.get_by_label("Folder:").focus();
    steps(&mut h, 2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    typ(&mut h, "/sdcard/Download/zzz");
    h.key_press(Key::Tab);
    steps(&mut h, 3);
    assert!(
        !h.ctx.text_edit_focused(),
        "Tab kept the keyboard in the field"
    );
    // an install: its folder is a recent one
    let at = h.get_by_label("app.apk").rect().center();
    double_click(&mut h, at);
    until(&mut h, "installed", |_| {
        !f.phone(id).lock().unwrap().installed.is_empty()
    });
    steps(&mut h, 3);
    assert_eq!(app(&h).settings.apk_recent_phone, ["/sdcard/Download"]);
    // Clear recent folders
    h.get_by_label("Install APK…").click();
    steps(&mut h, 3);
    h.get_by_label("Phone").click();
    steps(&mut h, 3);
    h.get_by_label("Recent").click();
    steps(&mut h, 2);
    h.get_by_label("Clear recent folders").click();
    steps(&mut h, 3);
    assert!(session(&h).apps.recent_phone.is_empty());
    assert!(
        app(&h).settings.apk_recent_phone.is_empty(),
        "the settings kept them"
    );
    assert!(!has(&h, "Recent"));
    // privacy mode: an install leaves no recent folder
    app_mut(&mut h).settings.privacy = true;
    app_mut(&mut h).sync_privacy();
    steps(&mut h, 2);
    let at = h.get_by_label("app.apk").rect().center();
    double_click(&mut h, at);
    until(&mut h, "installed again", |_| {
        f.phone(id).lock().unwrap().installed.len() == 2
    });
    steps(&mut h, 3);
    assert!(
        session(&h).apps.recent_phone.is_empty(),
        "kept in privacy mode"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
