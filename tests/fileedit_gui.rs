//! The file editor (0.3.0) in the real window, driven as a user would
//! (egui_kittest: pointer, keys, accessibility names) against the fake
//! phone: "New file…", "Edit…" and the three views (text, hex, ASCII) with
//! a save from each, insert and overwrite, undo, find and go to; the
//! question when the file changed on the phone (a copy, an overwrite); a
//! folder only root writes in (and root mode, asked); a large file read
//! a page at a time, read-only, within the frame budget.
#![cfg(unix)]

mod common;
use common::thread_cpu;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::editor::{Editor, View};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Node, Phone};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type State = Option<App>;

fn k(s: &str) -> String {
    axross_android_buddy::ui::files::shortcut(s)
}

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
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what} ({})",
            state(h)
        );
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    steps(h, 2);
}

/// What the editor and "New file…" hold now (a failure's words).
fn state(h: &Harness<'_, State>) -> String {
    let s = session(h);
    let nf = s.files.new_file.as_ref().map(|n| {
        format!(
            "new file: busy {} error {:?} name {:?}",
            n.busy, n.error, n.name
        )
    });
    let e = s.files.shown_editor.and_then(|id| s.files.editors.iter().find(|e| e.id == id)).map(|e| {
        format!(
            "editor: {:?} dirty {} saving {} note {:?} denied {:?} conflict {} view {:?} cursor {} focus {:?}",
            // (the first bytes: a large file's whole would flood the output)
            String::from_utf8_lossy(&e.buf.bytes()[..e.buf.len().min(200)]),
            e.dirty(),
            e.saving(),
            e.note,
            e.denied,
            e.conflict.is_some(),
            e.view,
            e.cursor,
            h.ctx.memory(|m| m.focused()),
        )
    });
    format!("{nf:?} {e:?} note {:?}", s.files.note)
}

fn has(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn has_text(h: &Harness<'_, State>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

fn tmpdir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("buddy-edgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn phone() -> Phone {
    let mut p = Phone::new("Pixel_9");
    p.files.insert(
        b"/sdcard/Download/note.txt".to_vec(),
        Node::file(b"hello\n"),
    );
    p.files.insert(
        b"/system/etc/hosts".to_vec(),
        Node::file(b"127.0.0.1 localhost\n"),
    );
    for d in [
        &b"/system"[..],
        b"/system/etc",
        b"/data",
        b"/data/local",
        b"/data/local/tmp",
    ] {
        p.files.entry(d.to_vec()).or_insert_with(Node::dir);
    }
    p.root_dirs = vec![b"/system/etc".to_vec()];
    p
}

/// A point in the hex column of the hex view (its third byte of a row).
fn hex_column(h: &Harness<'_, State>, label: &str) -> egui::Pos2 {
    h.get_by_label(label).rect().left_top() + egui::vec2(130.0, 8.0)
}

fn session<'a>(h: &'a Harness<'_, State>) -> &'a axross_android_buddy::ui::Session {
    let a = app(h);
    &a.sessions[a.selected.as_ref().unwrap()]
}

fn editor<'a>(h: &'a Harness<'_, State>) -> &'a Editor {
    let s = session(h);
    let id = s.files.shown_editor.expect("no editor shown");
    s.files.editors.iter().find(|e| e.id == id).unwrap()
}

fn phone_file(f: &FakeServer, id: u64, path: &[u8]) -> Option<Vec<u8>> {
    match f.phone(id).lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

/// The phone open, its folder `dir` listed in the right pane.
fn ready(h: &mut Harness<'_, State>, dir: &[u8], row: &str) {
    until(h, "the phone opened", |h| {
        app(h)
            .selected
            .as_ref()
            .and_then(|k| app(h).sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    {
        let a = app_mut(h);
        let jobs = a.jobs.clone();
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.files.open_phone_folder(&jobs, &key, &dev, dir);
    }
    until(h, "the phone's folder listed", |h| has(h, row));
}

fn click_at(h: &mut Harness<'_, State>, at: egui::Pos2, button: egui::PointerButton) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    steps(h, 3);
}

/// "Edit…" from the right click on the phone's row `name`.
fn edit(h: &mut Harness<'_, State>, name: &str) {
    let (_, pane) = session(h).files.pane_rects();
    let at = h
        .query_all_by_label(name)
        .map(|n| n.rect())
        .find(|r| pane.contains(r.center()))
        .unwrap()
        .center();
    click_at(h, at, egui::PointerButton::Secondary);
    h.get_by_label(&k("Edit… F4")).click();
    until(h, "the editor read the file", |h| {
        session(h).files.shown_editor.is_some() && editor(h).ready()
    });
}

fn typed(h: &mut Harness<'_, State>, t: &str) {
    h.event(egui::Event::Text(t.into()));
    steps(h, 2);
}

fn save(h: &mut Harness<'_, State>) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    steps(h, 2);
}

#[test]
fn a_new_file_is_made_and_opened_and_a_taken_name_is_refused() {
    let f = FakeServer::start();
    let id = f.add_phone("NEW1", phone());
    let mut h = harness(f.addr, tmpdir("new"));
    ready(&mut h, b"/sdcard/Download", "note.txt");
    h.get_by_label("New file…").click();
    steps(&mut h, 3);
    assert!(has(&h, "New file on the phone"));
    h.get_by_label("Name:").type_text("todo.txt");
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    steps(&mut h, 2);
    h.event(egui::Event::Text("buy milk\n".into()));
    steps(&mut h, 2);
    h.get_by_label("Make and edit").click();
    until(&mut h, "made on the phone", |_| {
        phone_file(&f, id, b"/sdcard/Download/todo.txt").is_some()
    });
    assert_eq!(
        phone_file(&f, id, b"/sdcard/Download/todo.txt").as_deref(),
        Some(&b"buy milk\n"[..])
    );
    until(&mut h, "opened in the editor", |h| {
        session(h).files.shown_editor.is_some() && editor(h).ready()
    });
    assert_eq!(editor(&h).name, "todo.txt");
    assert_eq!(editor(&h).buf.bytes(), b"buy milk\n");
    // back to the files: the new file is listed
    h.get_by_label("Panes").click();
    until(&mut h, "listed", |h| has(h, "todo.txt"));
    // a taken name: refused, said, nothing overwritten
    h.key_press_modifiers(Modifiers::SHIFT, Key::F4);
    steps(&mut h, 3);
    h.get_by_label("Name:").type_text("note.txt");
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    steps(&mut h, 2);
    h.event(egui::Event::Text("overwrite?".into()));
    h.get_by_label("Make").click();
    until(&mut h, "refused", |h| has_text(h, "exists already"));
    assert_eq!(
        phone_file(&f, id, b"/sdcard/Download/note.txt").as_deref(),
        Some(&b"hello\n"[..])
    );
    h.get_by_label("Cancel").click();
    steps(&mut h, 2);
    assert!(session(&h).files.new_file.is_none());
}

#[test]
fn a_file_edited_in_each_view_and_saved() {
    let f = FakeServer::start();
    let id = f.add_phone("EDIT1", phone());
    let mut h = harness(f.addr, tmpdir("views"));
    ready(&mut h, b"/sdcard/Download", "note.txt");
    edit(&mut h, "note.txt");
    let note = b"/sdcard/Download/note.txt";
    // text: it opens in the text view; typed at its end
    assert_eq!(editor(&h).view, View::Text);
    assert!(has(&h, "Text of note.txt (UTF-8)"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    steps(&mut h, 2);
    typed(&mut h, "world");
    assert!(editor(&h).dirty());
    assert!(has_text(&h, "note.txt ●"), "the tab shows no change mark");
    save(&mut h);
    until(&mut h, "saved from the text view", |_| {
        phone_file(&f, id, note).as_deref() == Some(b"hello\nworld")
    });
    until(&mut h, "said saved", |h| {
        !editor(h).dirty() && !editor(h).saving()
    });
    assert!(has_text(&h, "Saved."));
    // hex: the first byte overwritten with 0x41
    h.get_by_label("Hex").click();
    steps(&mut h, 3);
    assert!(has(&h, "Hex view of note.txt"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    steps(&mut h, 2);
    typed(&mut h, "4");
    typed(&mut h, "1");
    assert_eq!(editor(&h).buf.bytes(), b"Aello\nworld", "{}", state(&h));
    // (not a hex digit: said, nothing changed)
    typed(&mut h, "z");
    assert_eq!(editor(&h).buf.bytes(), b"Aello\nworld");
    save(&mut h);
    until(&mut h, "saved from the hex view", |_| {
        phone_file(&f, id, note).as_deref() == Some(b"Aello\nworld")
    });
    // ASCII: a letter over the first byte
    h.get_by_label("ASCII").click();
    steps(&mut h, 3);
    assert!(has(&h, "ASCII view of note.txt"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    typed(&mut h, "J");
    save(&mut h);
    until(&mut h, "saved from the ASCII view", |_| {
        phone_file(&f, id, note).as_deref() == Some(b"Jello\nworld")
    });
    // insert mode in hex: "21" put in at the end
    h.get_by_label("Hex").click();
    h.get_by_label("Insert").click();
    steps(&mut h, 2);
    let hv = hex_column(&h, "Hex view of note.txt");
    click_at(&mut h, hv, egui::PointerButton::Primary);
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    typed(&mut h, "2");
    typed(&mut h, "1");
    assert_eq!(editor(&h).buf.bytes(), b"Jello\nworld!");
    // undo and redo
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    steps(&mut h, 2);
    assert_eq!(editor(&h).buf.bytes(), b"Jello\nworld");
    assert!(!editor(&h).dirty(), "back at the saved bytes");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    steps(&mut h, 2);
    assert_eq!(editor(&h).buf.bytes(), b"Jello\nworld!");
    // in insert mode, Backspace removes the byte before the cursor
    h.key_press(Key::Backspace);
    steps(&mut h, 2);
    assert_eq!(editor(&h).buf.bytes(), b"Jello\nworld");
    // find text, then bytes
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(&mut h, 2);
    h.get_by_label("Find:").type_text("WOR");
    h.get_by_label("Any case").click();
    h.get_by_label("◀ Previous").click();
    until(&mut h, "found", |h| editor(h).selection() == Some(6..9));
    assert!(has_text(&h, "Found at offset 0x6"));
    h.get_by_label("Hex bytes").click();
    h.get_by_label("Find:").click();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Find:").type_text("0A 77");
    h.get_by_label("◀ Previous").click();
    until(&mut h, "found the bytes", |h| {
        editor(h).selection() == Some(5..7)
    });
    // copy the selection as hex: said
    h.get_by_label("Copy as hex").click();
    steps(&mut h, 2);
    assert!(has_text(&h, "Copied 2 bytes as hex"));
    // go to an offset (decimal)
    h.key_press_modifiers(Modifiers::COMMAND, Key::G);
    steps(&mut h, 2);
    h.get_by_label("Go to offset:").type_text("#3");
    h.get_by_label("Go").click();
    steps(&mut h, 2);
    assert_eq!(editor(&h).cursor, 3);
    // a paste of hex in the hex column, over the bytes (overwrite)
    h.get_by_label("Overwrite").click();
    let hv = hex_column(&h, "Hex view of note.txt");
    click_at(&mut h, hv, egui::PointerButton::Primary);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    h.event(egui::Event::Paste("4A 61".into()));
    steps(&mut h, 2);
    assert_eq!(editor(&h).buf.bytes(), b"Jallo\nworld");
    // text in the ASCII column
    h.key_press(Key::Tab);
    h.event(egui::Event::Paste("He".into()));
    steps(&mut h, 2);
    assert_eq!(editor(&h).buf.bytes(), b"JaHeo\nworld");
    save(&mut h);
    until(&mut h, "saved", |_| {
        phone_file(&f, id, note).as_deref() == Some(b"JaHeo\nworld")
    });
    // closing a changed file asks
    typed(&mut h, "X");
    h.get_by_label("Close").click();
    steps(&mut h, 3);
    assert!(has(&h, "note.txt has unsaved changes"));
    h.get_by_label("Drop them and close").click();
    steps(&mut h, 3);
    assert!(session(&h).files.editors.is_empty());
    assert_eq!(
        phone_file(&f, id, note).as_deref(),
        Some(&b"JaHeo\nworld"[..])
    );
}

#[test]
fn invalid_utf8_crlf_and_a_bom_are_kept_by_the_text_view() {
    let f = FakeServer::start();
    let mut p = phone();
    let raw = b"\xEF\xBB\xBFline \xff one\r\nline two\r\n";
    p.files
        .insert(b"/sdcard/Download/odd.txt".to_vec(), Node::file(raw));
    let id = f.add_phone("UTF1", p);
    let mut h = harness(f.addr, tmpdir("utf"));
    ready(&mut h, b"/sdcard/Download", "odd.txt");
    edit(&mut h, "odd.txt");
    assert_eq!(editor(&h).view, View::Text);
    assert!(has_text(&h, "CRLF · BOM · 1 byte(s) that are no UTF-8"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    typed(&mut h, "three");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    save(&mut h);
    let want = b"\xEF\xBB\xBFline \xff one\r\nline two\r\nthree\r\n";
    until(&mut h, "saved byte-exact", |_| {
        phone_file(&f, id, b"/sdcard/Download/odd.txt").as_deref() == Some(&want[..])
    });
}

#[test]
fn the_question_when_the_file_changed_on_the_phone() {
    let f = FakeServer::start();
    let id = f.add_phone("CONF1", phone());
    let mut h = harness(f.addr, tmpdir("conf"));
    ready(&mut h, b"/sdcard/Download", "note.txt");
    edit(&mut h, "note.txt");
    let note = b"/sdcard/Download/note.txt";
    let theirs = b"theirs\n";
    let change = |f: &FakeServer| {
        if let Some(Node::File { data, mtime, .. }) =
            f.phone(id).lock().unwrap().files.get_mut(&note[..])
        {
            *data = theirs.to_vec();
            *mtime += 5;
        }
    };
    change(&f);
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    typed(&mut h, "mine");
    save(&mut h);
    until(&mut h, "asked", |h| has(h, "The file changed on the phone"));
    let theirs_hash = buddy_device::edit::sha256_hex(theirs);
    assert!(has_text(&h, &theirs_hash), "the phone's hash is not shown");
    let mine_hash = buddy_device::edit::sha256_hex(b"hello\nmine");
    assert!(has_text(&h, &mine_hash), "the hash of mine is not shown");
    // a copy beside it; the phone's version stays
    h.get_by_label("Save mine as a copy").click();
    until(&mut h, "the copy", |_| {
        phone_file(&f, id, b"/sdcard/Download/note (edited).txt").is_some()
    });
    assert_eq!(
        phone_file(&f, id, b"/sdcard/Download/note (edited).txt").as_deref(),
        Some(&b"hello\nmine"[..])
    );
    assert_eq!(phone_file(&f, id, note).as_deref(), Some(&theirs[..]));
    until(&mut h, "the editor on the copy", |h| {
        editor(h).name == "note (edited).txt" && !editor(h).dirty()
    });
    // the other file again: changed meanwhile, overwritten when the user says so
    h.get_by_label("Close").click();
    steps(&mut h, 3);
    assert!(session(&h).files.editors.is_empty());
    until(&mut h, "listed", |h| has(h, "note.txt"));
    edit(&mut h, "note.txt");
    change(&f);
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        if let Some(Node::File { data, .. }) = p.files.get_mut(&note[..]) {
            *data = b"THEIRS\n".to_vec();
        }
    }
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    typed(&mut h, "!");
    save(&mut h);
    until(&mut h, "asked", |h| has(h, "The file changed on the phone"));
    h.get_by_label("Overwrite the phone's version").click();
    until(&mut h, "overwritten", |_| {
        phone_file(&f, id, note).as_deref() == Some(b"theirs\n!")
    });
    // and "Reload" takes the phone's version
    change(&f);
    typed(&mut h, "?");
    save(&mut h);
    until(&mut h, "asked", |h| has(h, "The file changed on the phone"));
    h.get_by_label("Reload the phone's version").click();
    until(&mut h, "reloaded", |h| {
        editor(h).ready() && editor(h).buf.bytes() == theirs && !editor(h).dirty()
    });
}

#[test]
fn root_places_are_refused_and_root_mode_is_asked_for() {
    let f = FakeServer::start();
    let id = f.add_phone("ROOT1", phone());
    let mut h = harness(f.addr, tmpdir("root"));
    ready(&mut h, b"/system/etc", "hosts");
    edit(&mut h, "hosts");
    let hosts = b"/system/etc/hosts";
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    typed(&mut h, "0.0.0.0 ads");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    save(&mut h);
    until(&mut h, "refused", |h| editor(h).denied.is_some());
    assert!(
        has_text(&h, "Not saved: not allowed")
            || has_text(&h, "Not saved: ADB's shell user may not write")
    );
    assert!(
        has_text(&h, "no su"),
        "a phone without su: root mode said impossible"
    );
    assert!(!has(&h, "Save as root (su)…"));
    assert_eq!(
        phone_file(&f, id, hosts).as_deref(),
        Some(&b"127.0.0.1 localhost\n"[..])
    );
    // a rooted phone: offered, asked, then written as root
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        p.su = true;
        p.root_shell = true;
    }
    save(&mut h);
    until(&mut h, "refused again", |h| {
        editor(h).denied.as_ref().is_some_and(|d| d.1)
    });
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("su ")),
        "su ran before the user chose root mode"
    );
    h.get_by_label("Save as root (su)…").click();
    steps(&mut h, 3);
    assert!(has(&h, "Save as root?"));
    h.get_by_label("Save as root").click();
    until(&mut h, "written as root", |_| {
        phone_file(&f, id, hosts).as_deref() == Some(b"127.0.0.1 localhost\n0.0.0.0 ads\n")
    });
    assert!(editor(&h).root);
    assert!(has_text(&h, "root mode (su) for this file"));
}

/// The CPU time of each of `n` frames, the worst.
fn worst_frame(h: &mut Harness<'_, State>, n: usize) -> Duration {
    let mut worst = Duration::ZERO;
    for _ in 0..n {
        let t = thread_cpu();
        h.step();
        worst = worst.max(thread_cpu() - t);
        std::thread::sleep(Duration::from_millis(5));
    }
    worst
}

#[test]
fn a_large_file_is_read_only_paged_and_within_the_frame_budget() {
    let f = FakeServer::start();
    let mut p = phone();
    let size = (buddy_device::edit::EDIT_LIMIT + 3 * buddy_device::edit::PAGE) as usize;
    let big: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
    p.files
        .insert(b"/sdcard/Download/big.bin".to_vec(), Node::file(&big));
    let id = f.add_phone("BIG1", p);
    let mut h = harness(f.addr, tmpdir("big"));
    ready(&mut h, b"/sdcard/Download", "big.bin");
    edit(&mut h, "big.bin");
    assert!(editor(&h).large() && editor(&h).read_only());
    assert!(has_text(&h, "read-only: larger than 16 MiB"));
    assert_eq!(editor(&h).view, View::Hex);
    let value = |h: &Harness<'_, State>| {
        h.get_by_label("Hex view of big.bin")
            .accesskit_node()
            .value()
            .unwrap_or_default()
            .to_owned()
    };
    until(&mut h, "the first page", |h| value(h).contains("byte 0x00"));
    // typing changes nothing; Save stays off
    let hv = h.get_by_label("Hex view of big.bin").rect().center();
    click_at(&mut h, hv, egui::PointerButton::Primary);
    typed(&mut h, "41");
    assert!(!editor(&h).dirty());
    assert!(h.get_by_label("Save").accesskit_node().is_disabled());
    // the end: another part, its page read on demand
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    until(&mut h, "the last page", |h| {
        value(h).contains(&format!("Offset 0x{:08X}", size - 1)) && value(h).contains("byte 0x")
    });
    assert!(has_text(&h, "Part 0x"));
    // frames stay within the budget while it scrolls and pages
    let mut worst = Duration::ZERO;
    for _ in 0..20 {
        h.key_press(Key::PageUp);
        worst = worst.max(worst_frame(&mut h, 2));
    }
    assert!(
        worst < Duration::from_millis(50),
        "a frame of the large file's view took {worst:?} of CPU"
    );
    // the text view does not take it
    h.get_by_label("UTF-8 text").click();
    steps(&mut h, 2);
    assert_eq!(editor(&h).view, View::Hex);
    // no reads of the whole file
    let reads = f.phone(id).lock().unwrap().dd_reads;
    assert!((2..12).contains(&reads), "{reads} page reads");
}

#[test]
fn a_text_of_the_text_views_limit_types_within_the_frame_budget() {
    let f = FakeServer::start();
    let mut p = phone();
    let line = "0123456789 abcdefghijklmnopqrstuvwxyz ÄÖÜ äöü ß €\n";
    let mut text = String::new();
    while text.len() + line.len() < axross_android_buddy::ui::editor::TEXT_LIMIT {
        text.push_str(line);
    }
    p.files.insert(
        b"/sdcard/Download/long.txt".to_vec(),
        Node::file(text.as_bytes()),
    );
    let id = f.add_phone("LONG1", p);
    let mut h = harness(f.addr, tmpdir("long"));
    ready(&mut h, b"/sdcard/Download", "long.txt");
    edit(&mut h, "long.txt");
    assert_eq!(editor(&h).view, View::Text);
    steps(&mut h, 5);
    // (the budget is the typical key's: one slow frame of a shared CI
    // machine is allowed, up to twice the budget)
    let mut keys = Vec::new();
    for c in ["a", "b", "c", "d", "e"] {
        h.event(egui::Event::Text(c.into()));
        keys.push(worst_frame(&mut h, 2));
    }
    keys.sort();
    let (median, worst) = (keys[2], keys[4]);
    eprintln!("the text view's frames at its limit: {keys:?}");
    assert!(
        median < Duration::from_millis(50) && worst < Duration::from_millis(100),
        "typing in a text of {} took {keys:?} of CPU a frame",
        text.len()
    );
    save(&mut h);
    until(&mut h, "saved", |_| {
        phone_file(&f, id, b"/sdcard/Download/long.txt").is_some_and(|d| d.len() == text.len() + 5)
    });
}

/// "Edit…" from the right click on the phone's row `name`, not waiting
/// for the read.
fn edit_start(h: &mut Harness<'_, State>, name: &str) {
    let (_, pane) = session(h).files.pane_rects();
    let at = h
        .query_all_by_label(name)
        .map(|n| n.rect())
        .find(|r| pane.contains(r.center()))
        .unwrap()
        .center();
    click_at(h, at, egui::PointerButton::Secondary);
    h.get_by_label(&k("Edit… F4")).click();
    steps(h, 2);
}

/// A phone that stalls in the middle of a read and of a save (the freeze
/// rule): the window shows where it is, its frames stay short while the
/// phone says nothing, and Cancel ends either - the file on the phone as it
/// was, the edit kept.
#[test]
fn a_stalled_phone_shows_progress_keeps_frames_short_and_cancels() {
    let f = FakeServer::start();
    let mut p = phone();
    let size = 4usize << 20;
    let big: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    p.files
        .insert(b"/sdcard/Download/slow.bin".to_vec(), Node::file(&big));
    let two = vec![b'o'; 2 << 20];
    p.files
        .insert(b"/sdcard/Download/two.bin".to_vec(), Node::file(&two));
    p.stall_recv_at = Some((1 << 20, 4000));
    let id = f.add_phone("SLOW1", p);
    let mut h = harness(f.addr, tmpdir("slow"));
    ready(&mut h, b"/sdcard/Download", "slow.bin");
    // the read: stalled after a quarter, said so
    edit_start(&mut h, "slow.bin");
    until(&mut h, "the read's progress at a quarter", |h| {
        // (the figure can stay up to one unsaid step behind the stall:
        // Every::ready drops an update within 100 ms and total/32 of the
        // last - over the relay the chunks are spread out and it shows)
        has_text(h, "Reading slow.bin from the phone")
            && ["22 %", "23 %", "24 %", "25 %"].iter().any(|p| has(h, p))
    });
    let worst = worst_frame(&mut h, 30);
    assert!(
        worst < Duration::from_millis(50),
        "a frame while the read stalled took {worst:?} of CPU"
    );
    let t = Instant::now();
    h.get_by_label("Cancel").click();
    steps(&mut h, 3);
    assert!(
        session(&h).files.editors.is_empty(),
        "the cancelled read's editor is still there: {}",
        state(&h)
    );
    assert!(t.elapsed() < Duration::from_secs(2));
    assert_eq!(phone_file(&f, id, b"/sdcard/Download/slow.bin"), Some(big));
    // the save: a byte changed, the phone stalls after 256 KiB
    edit(&mut h, "two.bin");
    assert_eq!(editor(&h).view, View::Hex);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    steps(&mut h, 2);
    typed(&mut h, "4");
    typed(&mut h, "1");
    assert!(editor(&h).dirty(), "{}", state(&h));
    f.phone(id).lock().unwrap().stall_send_at = Some((256 << 10, 4000));
    save(&mut h);
    until(&mut h, "the save's progress", |h| {
        editor(h).saving() && has_text(h, "Saving to the phone")
    });
    let worst = worst_frame(&mut h, 30);
    assert!(
        worst < Duration::from_millis(50),
        "a frame while the save stalled took {worst:?} of CPU"
    );
    h.get_by_label("Cancel").click();
    until(&mut h, "the save cancelled", |h| !editor(h).saving());
    assert!(editor(&h).dirty(), "the edit was lost: {}", state(&h));
    assert!(has_text(&h, "cancelled"), "{}", state(&h));
    assert_eq!(phone_file(&f, id, b"/sdcard/Download/two.bin"), Some(two));
    // (the cut copy removed once the phone answers again; none renamed)
    until(&mut h, "no temporary file left", |_| {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        !p.files
            .keys()
            .any(|k| buddy_device::edit::is_temp(buddy_device::files::base_name(k)))
    });
    assert_eq!(
        phone_file(&f, id, b"/sdcard/Download/two.bin"),
        Some(vec![b'o'; 2 << 20])
    );
}

// ---- the reviews of the editor: their repros, kept (each failed before
// its fix) and more -------------------------------------------------------

fn rv1_unsaved(h: &Harness<'_, State>) -> usize {
    app(h).sessions.values().map(|s| s.files.unsaved().0).sum()
}

fn wait(h: &mut Harness<'_, State>, d: Duration) {
    let t = Instant::now();
    while t.elapsed() < d {
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn hexfile(name: &[u8], data: &[u8]) -> Phone {
    let mut p = phone();
    let mut path = b"/sdcard/Download/".to_vec();
    path.extend_from_slice(name);
    p.files.insert(path, Node::file(data));
    p
}

#[test]
fn rv1_reload_after_a_half_typed_byte_in_insert_mode() {
    // (review 1 H2, review 2 H1 = R1: a panic of the GUI thread)
    let f = FakeServer::start();
    let mut ph = phone();
    ph.files.insert(
        b"/sdcard/Download/bin.dat".to_vec(),
        Node::file(b"\x00\x01\x02\x03"),
    );
    let _id = f.add_phone("RV1A", ph);
    let mut h = harness(f.addr, tmpdir("rv1a"));
    ready(&mut h, b"/sdcard/Download", "bin.dat");
    edit(&mut h, "bin.dat");
    assert_eq!(editor(&h).view, View::Hex);
    h.get_by_label("Insert").click();
    steps(&mut h, 2);
    let hv = hex_column(&h, "Hex view of bin.dat");
    click_at(&mut h, hv, egui::PointerButton::Primary);
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    steps(&mut h, 2);
    typed(&mut h, "4");
    assert_eq!(editor(&h).buf.bytes(), b"\x00\x01\x02\x03\x40");
    h.get_by_label("Reload").click();
    steps(&mut h, 3);
    h.get_by_label("Drop them and reload").click();
    until(&mut h, "reloaded", |h| {
        editor(h).ready() && !editor(h).dirty()
    });
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| typed(&mut h, "1")));
    assert!(
        r.is_ok(),
        "REPRO: the GUI panicked on the next hex digit after a reload"
    );
    assert_eq!(editor(&h).buf.bytes(), b"\x00\x01\x02\x03\x10");
}

#[test]
fn rv1_backspace_after_a_half_typed_byte_in_insert_mode() {
    // (review 1 M2, review 2 M4 = R3)
    let f = FakeServer::start();
    let _id = f.add_phone("RV1B", phone());
    let mut h = harness(f.addr, tmpdir("rv1b"));
    ready(&mut h, b"/sdcard/Download", "note.txt");
    edit(&mut h, "note.txt");
    h.get_by_label("Hex").click();
    steps(&mut h, 3);
    h.get_by_label("Insert").click();
    steps(&mut h, 2);
    let hv = hex_column(&h, "Hex view of note.txt");
    click_at(&mut h, hv, egui::PointerButton::Primary);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    steps(&mut h, 2);
    typed(&mut h, "4");
    h.key_press(Key::Backspace);
    steps(&mut h, 2);
    assert_eq!(editor(&h).buf.bytes(), b"hello\n");
    typed(&mut h, "4");
    typed(&mut h, "1");
    assert_eq!(
        editor(&h).buf.bytes(),
        b"Ahello\n",
        "REPRO: an extra byte stays in"
    );
}

#[test]
fn rv1_unsaved_edit_of_a_phone_not_selected_is_dropped_on_unplug() {
    // (review 1 H1, review 2 H2 = R5)
    let f = FakeServer::start();
    let a = f.add_phone("RV1C", phone());
    let mut h = harness(f.addr, tmpdir("rv1c"));
    ready(&mut h, b"/sdcard/Download", "note.txt");
    edit(&mut h, "note.txt");
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    steps(&mut h, 2);
    typed(&mut h, "unsaved");
    assert_eq!(rv1_unsaved(&h), 1);
    let key_a = app(&h).selected.clone().unwrap();
    let _b = f.add_phone("RV1D", phone());
    until(&mut h, "phone B listed", |h| {
        app(h).sessions.keys().any(|k| k.serial == "RV1D")
    });
    let kb = app(&h)
        .sessions
        .keys()
        .find(|k| k.serial == "RV1D")
        .cloned()
        .unwrap();
    app_mut(&mut h).selected = Some(kb);
    steps(&mut h, 5);
    f.unplug(a);
    wait(&mut h, Duration::from_secs(5));
    assert_eq!(
        rv1_unsaved(&h),
        1,
        "REPRO: the unsaved edit went with A's session"
    );
    assert!(app(&h).sessions.contains_key(&key_a));
    assert!(app(&h).busy(), "quitting no longer asks");
    // (All phones says so)
    app_mut(&mut h).selected = None;
    steps(&mut h, 3);
    assert!(has_text(&h, "file(s) in its editor are kept"));
}

#[test]
fn rv1_close_during_a_save_that_then_fails_drops_the_edit() {
    // (review 1 M1, review 2 M1 = R6)
    let f = FakeServer::start();
    let mut p = phone();
    p.files.insert(
        b"/sdcard/Download/two.bin".to_vec(),
        Node::file(&vec![b'o'; 2 << 20]),
    );
    let id = f.add_phone("RV1E", p);
    let mut h = harness(f.addr, tmpdir("rv1e"));
    ready(&mut h, b"/sdcard/Download", "two.bin");
    edit(&mut h, "two.bin");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    steps(&mut h, 2);
    typed(&mut h, "4");
    typed(&mut h, "1");
    f.phone(id).lock().unwrap().stall_send_at = Some((256 << 10, 1500));
    save(&mut h);
    until(&mut h, "saving", |h| editor(h).saving());
    h.get_by_label("Close").click();
    steps(&mut h, 3);
    h.query_all_by_label("Close").last().unwrap().click(); // the question's "Close"
    steps(&mut h, 3);
    f.phone(id).lock().unwrap().files.insert(
        b"/sdcard/Download/two.bin".to_vec(),
        Node::file(b"changed by an app"),
    );
    wait(&mut h, Duration::from_secs(6));
    let now = phone_file(&f, id, b"/sdcard/Download/two.bin").unwrap();
    assert!(
        now.first() == Some(&0x41) || !session(&h).files.editors.is_empty(),
        "REPRO: the edit is lost and nothing said"
    );
    // (shown again, the question about the change open, the bytes kept)
    assert_eq!(editor(&h).buf.bytes()[0], 0x41);
    assert!(editor(&h).conflict.is_some());
    assert!(session(&h).files.note.is_some());
}

#[test]
fn a_file_opened_again_while_its_closed_editor_saves_shows_that_editor() {
    // (a second editor's open swept the running save's temporary file
    // away as "left by an interrupted save": the save failed, and the file
    // was open twice)
    let f = FakeServer::start();
    let mut p = phone();
    p.files.insert(
        b"/sdcard/Download/two.bin".to_vec(),
        Node::file(&vec![b'o'; 2 << 20]),
    );
    let id = f.add_phone("REOP", p);
    let mut h = harness(f.addr, tmpdir("reop"));
    ready(&mut h, b"/sdcard/Download", "two.bin");
    edit(&mut h, "two.bin");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    steps(&mut h, 2);
    typed(&mut h, "4");
    typed(&mut h, "1");
    f.phone(id).lock().unwrap().stall_send_at = Some((256 << 10, 1500));
    save(&mut h);
    until(&mut h, "saving", |h| editor(h).saving());
    h.get_by_label("Close").click();
    steps(&mut h, 3);
    h.query_all_by_label("Close").last().unwrap().click();
    steps(&mut h, 3);
    assert!(session(&h).files.shown_editor.is_none(), "hidden");
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.files
            .open_editor(&jobs, &key, &dev, b"/sdcard/Download/two.bin".to_vec());
    }
    steps(&mut h, 3);
    assert_eq!(session(&h).files.editors.len(), 1, "one editor a file");
    assert!(editor(&h).saving() || !editor(&h).dirty());
    until(&mut h, "the save ended", |h| {
        session(h).files.editors.iter().all(|e| !e.saving())
    });
    assert_eq!(
        phone_file(&f, id, b"/sdcard/Download/two.bin").unwrap()[0],
        0x41,
        "the save went through"
    );
    // (shown again by the user: it stays open, saved)
    assert_eq!(session(&h).files.editors.len(), 1);
    assert!(!editor(&h).dirty());
}

#[test]
fn rv2_close_during_a_save_whose_last_look_fails() {
    // (review 2 M1 = R6: the file's time moved - Err(Changed))
    let f = FakeServer::start();
    let mut p = phone();
    p.files.insert(
        b"/sdcard/Download/two.bin".to_vec(),
        Node::file(&vec![b'o'; 2 << 20]),
    );
    let id = f.add_phone("R6", p);
    let mut h = harness(f.addr, tmpdir("r6"));
    ready(&mut h, b"/sdcard/Download", "two.bin");
    edit(&mut h, "two.bin");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    steps(&mut h, 2);
    typed(&mut h, "4");
    typed(&mut h, "1");
    f.phone(id).lock().unwrap().stall_send_at = Some((256 << 10, 1500));
    save(&mut h);
    until(&mut h, "saving", |h| editor(h).saving());
    h.get_by_label("Close").click();
    steps(&mut h, 3);
    h.query_all_by_label("Close").last().unwrap().click();
    steps(&mut h, 3);
    if let Some(Node::File { mtime, .. }) = f
        .phone(id)
        .lock()
        .unwrap()
        .files
        .get_mut(&b"/sdcard/Download/two.bin"[..])
    {
        *mtime += 7;
    }
    wait(&mut h, Duration::from_secs(4));
    assert!(session(&h).files.note.is_some() || !session(&h).files.editors.is_empty());
    assert!(!session(&h).files.editors.is_empty());
}

#[test]
fn rv2_shift_f3_searches_backward() {
    // (review 2 M2 = R2)
    let f = FakeServer::start();
    let _id = f.add_phone("R2", hexfile(b"b.bin", b"\x00xx\x00\x00xx\x00\x00xx\x00"));
    let mut h = harness(f.addr, tmpdir("r2"));
    ready(&mut h, b"/sdcard/Download", "b.bin");
    edit(&mut h, "b.bin");
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(&mut h, 2);
    h.get_by_label("Find:").type_text("xx");
    steps(&mut h, 2);
    h.get_by_label("Next ▶").click();
    until(&mut h, "first", |h| editor(h).selection() == Some(1..3));
    h.key_press(Key::F3);
    until(&mut h, "second, by F3", |h| {
        editor(h).selection() == Some(5..7)
    });
    h.key_press_modifiers(Modifiers::SHIFT, Key::F3);
    until(&mut h, "the one before", |h| {
        editor(h).selection() == Some(1..3)
    });
}

#[test]
fn rv2_previous_in_the_text_view_moves_on() {
    // (review 2 M3 = R4)
    let f = FakeServer::start();
    let _id = f.add_phone("R4", hexfile(b"d.txt", b"ab xx cd xx ef xx gh\n"));
    let mut h = harness(f.addr, tmpdir("r4"));
    ready(&mut h, b"/sdcard/Download", "d.txt");
    edit(&mut h, "d.txt");
    assert_eq!(editor(&h).view, View::Text);
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    steps(&mut h, 2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    steps(&mut h, 2);
    h.get_by_label("Find:").type_text("xx");
    for at in [15, 9, 3] {
        h.get_by_label("◀ Previous").click();
        let want = format!("Found at offset 0x{at:X} ({at}).");
        until(&mut h, &want.clone(), |h| {
            editor(h).note.as_ref().is_some_and(|(n, _)| *n == want)
        });
    }
}

#[test]
fn rv2_a_latin1_text_shows_as_text_only_within_the_frame_budget() {
    // (review 2 M7 = R7: 60-130 ms a frame at 512 KiB)
    let line = b"Gr\xfc\xdfe aus K\xf6ln, \xe4\xf6\xfc \xc4\xd6\xdc - 0123456789\n";
    let fill = |limit: usize| {
        let mut text = Vec::new();
        while text.len() + line.len() < limit {
            text.extend_from_slice(line);
        }
        text
    };
    let f = FakeServer::start();
    let mut p = phone();
    p.files.insert(
        b"/sdcard/Download/latin.txt".to_vec(),
        Node::file(&fill(axross_android_buddy::ui::editor::TEXT_LIMIT)),
    );
    p.files.insert(
        b"/sdcard/Download/small.txt".to_vec(),
        Node::file(&fill(axross_android_buddy::ui::editor::MARKED_TEXT_LIMIT)),
    );
    let _id = f.add_phone("R7", p);
    let mut h = harness(f.addr, tmpdir("r7"));
    ready(&mut h, b"/sdcard/Download", "latin.txt");
    edit(&mut h, "latin.txt");
    h.get_by_label("UTF-8 text").click();
    steps(&mut h, 5);
    assert_ne!(
        editor(&h).view,
        View::Text,
        "a 512 KiB Latin-1 text: hex or ASCII"
    );
    assert!(
        editor(&h)
            .note
            .as_ref()
            .is_some_and(|(n, _)| n.contains("many bytes that are no UTF-8"))
    );
    // (the largest one the text view takes: within the budget)
    session_files(&mut h).shown_editor = None;
    steps(&mut h, 3);
    edit(&mut h, "small.txt");
    if editor(&h).view != View::Text {
        h.get_by_label("UTF-8 text").click();
    }
    steps(&mut h, 5);
    assert_eq!(editor(&h).view, View::Text);
    let idle = worst_frame(&mut h, 10);
    let mut worst = Duration::ZERO;
    for c in ["a", "b", "c", "d", "e"] {
        h.event(egui::Event::Text(c.into()));
        worst = worst.max(worst_frame(&mut h, 2));
    }
    eprintln!("a Latin-1 text of 64 KiB: idle {idle:?}, typing {worst:?}");
    assert!(
        idle < Duration::from_millis(50) && worst < Duration::from_millis(50),
        "idle {idle:?}, typing {worst:?}"
    );
}

fn session_files<'a>(
    h: &'a mut Harness<'_, State>,
) -> &'a mut axross_android_buddy::ui::files::FilesPane {
    let a = app_mut(h);
    let k = a.selected.clone().unwrap();
    &mut a.sessions.get_mut(&k).unwrap().files
}

#[test]
fn rv2_ctrl_g_from_the_hex_view_types_the_offset_into_its_field() {
    // (review 2 H3 = R8: the offset went into the file)
    let f = FakeServer::start();
    let _id = f.add_phone("R8", hexfile(b"e.bin", b"\x00\x11\x22\x33\x44\x55\x66\x77"));
    let mut h = harness(f.addr, tmpdir("r8"));
    ready(&mut h, b"/sdcard/Download", "e.bin");
    edit(&mut h, "e.bin");
    let hv = hex_column(&h, "Hex view of e.bin");
    click_at(&mut h, hv, egui::PointerButton::Primary);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Home);
    steps(&mut h, 2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::G);
    steps(&mut h, 3);
    typed(&mut h, "4");
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert!(!editor(&h).dirty(), "{:02X?}", editor(&h).buf.bytes());
    assert_eq!(editor(&h).cursor, 4);
    // the button too
    h.get_by_label("Go to offset…").click();
    steps(&mut h, 3);
    typed(&mut h, "6");
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert!(!editor(&h).dirty());
    assert_eq!(editor(&h).cursor, 6);
}

#[test]
fn an_unsaved_edit_comes_back_with_the_same_phone_never_with_another() {
    // (review 1 H1, review 2 H2: carry_editors had no test; a phone not
    // known to be the same never gets them, and they are never dropped)
    let f = FakeServer::start();
    let a = f.add_phone("CARRY1", phone());
    let ph_a = f.phone(a);
    let mut h = harness(f.addr, tmpdir("carry"));
    ready(&mut h, b"/sdcard/Download", "note.txt");
    edit(&mut h, "note.txt");
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    steps(&mut h, 2);
    typed(&mut h, "kept");
    let b = f.add_phone("CARRY2", phone());
    until(&mut h, "B listed", |h| {
        app(h).sessions.keys().any(|k| k.serial == "CARRY2")
    });
    let kb = app(&h)
        .sessions
        .keys()
        .find(|k| k.serial == "CARRY2")
        .cloned()
        .unwrap();
    app_mut(&mut h).selected = Some(kb.clone());
    steps(&mut h, 5);
    // A goes and comes back (the same phone, a new transport), while B is
    // shown: its editor waits; A shown - it comes along
    f.unplug(a);
    wait(&mut h, Duration::from_secs(2));
    let a2 = f.add("CARRY1", "device", ph_a.clone());
    until(&mut h, "A back", |h| {
        app(h)
            .sessions
            .iter()
            .any(|(k, s)| k.serial == "CARRY1" && s.present)
    });
    let ka2 = app(&h)
        .sessions
        .iter()
        .find(|(k, s)| k.serial == "CARRY1" && s.present)
        .map(|(k, _)| k.clone())
        .unwrap();
    app_mut(&mut h).selected = Some(ka2.clone());
    until(&mut h, "the editor came along", |h| {
        app(h).sessions[&ka2].files.editors.len() == 1
    });
    let s = &app(&h).sessions[&ka2];
    assert!(s.files.editors[0].dirty());
    assert!(s.files.editors[0].buf.bytes().ends_with(b"kept"));
    assert_eq!(
        app(&h)
            .sessions
            .keys()
            .filter(|k| k.serial == "CARRY1")
            .count(),
        1,
        "the old session went once its editor did"
    );
    // now A is selected and another phone comes with its serial: the
    // editor stays with the phone it belongs to
    let _ = b;
    f.unplug(a2);
    wait(&mut h, Duration::from_secs(1));
    let _other = f.add_phone("CARRY1", phone());
    until(&mut h, "the other phone opened", |h| {
        app(h)
            .selected
            .as_ref()
            .is_some_and(|k| *k != ka2 && app(h).sessions[k].device.is_some())
    });
    wait(&mut h, Duration::from_secs(1));
    let sel = app(&h).selected.clone().unwrap();
    assert!(app(&h).sessions[&sel].files.editors.is_empty());
    assert!(
        app(&h)
            .sessions
            .get(&ka2)
            .is_some_and(|s| s.files.editors.len() == 1 && s.files.editors[0].dirty()),
        "the edit is kept with its phone"
    );
    assert!(app(&h).busy());
}

#[test]
fn the_quit_question_names_every_reason_and_goes_back_to_the_editor() {
    // (review 2 M8)
    let f = FakeServer::start();
    let _id = f.add_phone("QUIT1", phone());
    let mut h = harness(f.addr, tmpdir("quit"));
    ready(&mut h, b"/sdcard/Download", "note.txt");
    edit(&mut h, "note.txt");
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    steps(&mut h, 2);
    typed(&mut h, "x");
    let guard = app(&h).jobs.critical_guard();
    // (elsewhere: the panes shown)
    session_files(&mut h).shown_editor = None;
    app_mut(&mut h).quit_ask = true;
    steps(&mut h, 3);
    assert!(has_text(
        &h,
        "in the editor have changes that are not saved"
    ));
    assert!(has_text(&h, "The system CA change is running"));
    // (a save of another test in this process may run: then it is named
    // first - the counter is the process's)
    assert!(
        has(&h, "Quit anyway") || has(&h, "Quit, stop the save"),
        "{:?}",
        h.query_all_by_role(egui::accesskit::Role::Button)
            .map(|n| format!("{:?}", n.accesskit_node().label()))
            .collect::<Vec<_>>()
    );
    drop(guard);
    h.get_by_label("Back to the editor").click_accesskit();
    steps(&mut h, 3);
    assert!(!app(&h).quit_ask);
    assert!(
        session(&h).files.shown_editor.is_some(),
        "the editor is shown"
    );
}

#[test]
fn esc_leaves_the_hex_view_and_cancels_a_question() {
    // (review 2 L1, L2)
    let f = FakeServer::start();
    let _id = f.add_phone("ESC1", hexfile(b"e.bin", b"\x00\x11\x22\x33"));
    let mut h = harness(f.addr, tmpdir("esc"));
    ready(&mut h, b"/sdcard/Download", "e.bin");
    edit(&mut h, "e.bin");
    let hv = hex_column(&h, "Hex view of e.bin");
    click_at(&mut h, hv, egui::PointerButton::Primary);
    let id = h.ctx.memory(|m| m.focused());
    assert!(id.is_some());
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
    steps(&mut h, 2);
    assert!(editor(&h).selection().is_some());
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(editor(&h).selection().is_none());
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        id,
        "the first Esc: the selection only"
    );
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert_ne!(
        h.ctx.memory(|m| m.focused()),
        id,
        "the second Esc: out of the view"
    );
    // a question: Esc is its Cancel
    typed(&mut h, "");
    click_at(&mut h, hv, egui::PointerButton::Primary);
    typed(&mut h, "7");
    h.get_by_label("Close").click();
    steps(&mut h, 3);
    assert!(has(&h, "Drop them and close"));
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!has(&h, "Drop them and close"));
    assert!(session(&h).files.shown_editor.is_some() && editor(&h).dirty());
}

#[test]
fn a_file_opened_through_a_link_to_one_open_shows_that_one() {
    // (review 2 L8)
    let f = FakeServer::start();
    let mut p = phone();
    p.files
        .insert(b"/data/local/tmp/real.txt".to_vec(), Node::file(b"real\n"));
    p.files.insert(
        b"/data/local/tmp/link.txt".to_vec(),
        Node::Symlink {
            target: b"/data/local/tmp/real.txt".to_vec(),
        },
    );
    p.links.push((
        b"/data/local/tmp/link.txt".to_vec(),
        b"/data/local/tmp/real.txt".to_vec(),
    ));
    let _id = f.add_phone("LNK1", p);
    let mut h = harness(f.addr, tmpdir("lnk"));
    ready(&mut h, b"/data/local/tmp", "real.txt");
    edit(&mut h, "real.txt");
    let first = editor(&h).id;
    session_files(&mut h).shown_editor = None;
    steps(&mut h, 3);
    edit(&mut h, "link.txt");
    until(&mut h, "one editor", |h| {
        session(h).files.editors.len() == 1
    });
    assert_eq!(editor(&h).id, first);
}

#[test]
fn new_file_enter_makes_and_edits_esc_keeps_the_text_spaces_refused() {
    // (review 2 L4)
    let f = FakeServer::start();
    let id = f.add_phone("NF2", phone());
    let mut h = harness(f.addr, tmpdir("nf2"));
    ready(&mut h, b"/sdcard/Download", "note.txt");
    h.get_by_label("New file…").click();
    steps(&mut h, 3);
    h.get_by_label("Name:").type_text(" lead.txt");
    steps(&mut h, 2);
    h.get_by_label("Make").click();
    steps(&mut h, 3);
    assert!(has_text(&h, "starts or ends with a space"));
    assert!(phone_file(&f, id, b"/sdcard/Download/ lead.txt").is_none());
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(
        session(&h).files.new_file.is_some(),
        "Esc drops nothing typed"
    );
    let n = &mut session_files(&mut h).new_file.as_mut().unwrap().name;
    *n = "made.txt".into();
    steps(&mut h, 2);
    h.get_by_label("Name:").focus();
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    until(&mut h, "made and in the editor", |h| {
        session(h).files.shown_editor.is_some() && editor(h).ready()
    });
    assert!(phone_file(&f, id, b"/sdcard/Download/made.txt").is_some());
    // the never-list: said at once
    session_files(&mut h).shown_editor = None;
    session_files(&mut h).ask_new_file();
    session_files(&mut h).new_file.as_mut().unwrap().dir = b"/mnt/vendor/persist".to_vec();
    steps(&mut h, 2);
    h.get_by_label("Name:").type_text("x.bin");
    steps(&mut h, 2);
    h.get_by_label("Make").click();
    steps(&mut h, 3);
    assert!(has_text(
        &h,
        "buddy never edits files in /mnt/vendor/persist"
    ));
}

#[test]
fn a_drag_selects_from_where_the_button_went_down() {
    // (review 2 L3)
    let f = FakeServer::start();
    let _id = f.add_phone("DRG1", hexfile(b"d.bin", &(0u8..64).collect::<Vec<_>>()));
    let mut h = harness(f.addr, tmpdir("drg"));
    ready(&mut h, b"/sdcard/Download", "d.bin");
    edit(&mut h, "d.bin");
    h.get_by_label("ASCII").click();
    steps(&mut h, 3);
    let view = h.get_by_label("ASCII view of d.bin").rect();
    let cw = 7.0_f32.min(view.width() / 40.0);
    let _ = cw;
    // the byte under the press: the click's own
    let at = view.left_top() + egui::vec2(150.0, 8.0);
    click_at(&mut h, at, egui::PointerButton::Primary);
    let pressed = editor(&h).cursor;
    h.event(egui::Event::PointerMoved(at));
    h.event(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    steps(&mut h, 1);
    for dx in [4.0, 9.0, 14.0, 30.0] {
        h.event(egui::Event::PointerMoved(at + egui::vec2(dx, 0.0)));
        steps(&mut h, 1);
    }
    h.event(egui::Event::PointerButton {
        pos: at + egui::vec2(30.0, 0.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    steps(&mut h, 2);
    let sel = editor(&h).selection().expect("a selection");
    assert_eq!(sel.start, pressed, "{sel:?}");
}
