//! The reworked Files tab (0.1.2) in the real window, driven as a user
//! would (egui_kittest: pointer, keys, accessibility names) against the
//! fake phone: the right click's entries (and "Install on Android", with a
//! choice of phone when there are two), the keyboard (Ctrl+C / Ctrl+V,
//! F2, Del, F5, Ctrl+A), drag and drop between the panes and onto
//! folders (Ctrl: copy, Shift: move - asked across the cable), files from
//! the desktop where they are let go, Properties with a folder's size,
//! and the Apps tab's "Install APK…" browser on both sources.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Node, Phone};
use egui::{Modifiers, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type State = Option<App>;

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

/// A menu entry's name with its key as this platform says it.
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
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    steps(h, 2);
}

fn has(h: &Harness<'_, State>, label: &str) -> bool {
    let all: Vec<_> = h.query_all_by_label(label).collect();
    if all.len() > 1 && std::env::var_os("FGUI_DEBUG").is_some() {
        for n in &all {
            eprintln!("{label}: {:?} {:?}", n.accesskit_node().role(), n.rect());
        }
    }
    !all.is_empty()
}

fn tmpdir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("buddy-fgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A phone with an APK, a text file and a folder in its Download.
fn phone(model: &str) -> Phone {
    let mut p = Phone::new(model);
    p.files.insert(
        b"/sdcard/Download/app.apk".to_vec(),
        Node::file(b"PK\x03\x04phone apk"),
    );
    p.files
        .insert(b"/sdcard/Download/inbox".to_vec(), Node::dir());
    p.files.insert(
        b"/sdcard/Download/inbox/note.txt".to_vec(),
        Node::file(b"a note"),
    );
    p
}

fn home(name: &str) -> PathBuf {
    let h = tmpdir(name);
    std::fs::write(h.join("pc.txt"), b"from the pc").unwrap();
    std::fs::write(h.join("local.apk"), b"PK\x03\x04pc apk").unwrap();
    std::fs::create_dir_all(h.join("stuff")).unwrap();
    h
}

/// Opened, both panes listed, the phone's Download shown.
fn ready(h: &mut Harness<'_, State>) {
    until(h, "the phone opened", |h| {
        app(h)
            .selected
            .as_ref()
            .and_then(|k| app(h).sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    until(h, "the PC listed", |h| has(h, "pc.txt"));
    {
        let a = app_mut(h);
        let jobs = a.jobs.clone();
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.files
            .open_phone_folder(&jobs, &key, &dev, b"/sdcard/Download");
    }
    until(h, "the phone's Download listed", |h| has(h, "app.apk"));
}

fn installed(f: &FakeServer, id: u64) -> Vec<Vec<u8>> {
    f.phone(id).lock().unwrap().installed.clone()
}

fn phone_has(f: &FakeServer, id: u64, path: &[u8]) -> Option<Vec<u8>> {
    match f.phone(id).lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

fn drag(h: &mut Harness<'_, State>, from: Pos2, to: Pos2, m: Modifiers) {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: m,
    };
    h.event(egui::Event::PointerMoved(from));
    h.step();
    h.event(button(from, true));
    h.step();
    for k in 1..=10 {
        let p = from + (to - from) * (k as f32 / 10.0);
        h.event(egui::Event::PointerMoved(p));
        h.step();
    }
    h.event(egui::Event::ModifiersChanged(m));
    h.step();
    h.event(button(to, false));
    h.step();
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.event(egui::Event::PointerGone);
    steps(h, 2);
}

fn session<'a>(h: &'a Harness<'_, State>) -> &'a axross_android_buddy::ui::Session {
    let a = app(h);
    &a.sessions[a.selected.as_ref().unwrap()]
}

/// The center of the row `label` in a pane (a name can be in both).
fn row(h: &Harness<'_, State>, label: &str, phone: bool) -> Pos2 {
    let (pc, ph) = session(h).files.pane_rects();
    let pane = if phone { ph } else { pc };
    h.query_all_by_label(label)
        .map(|n| n.rect())
        .find(|r| pane.contains(r.center()))
        .unwrap_or_else(|| {
            panic!(
                "no row {label:?} in the {} pane",
                if phone { "phone" } else { "PC" }
            )
        })
        .center()
}

fn click_at(h: &mut Harness<'_, State>, at: Pos2, button: egui::PointerButton) {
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

/// A double click: both clicks in one frame (kittest runs a frame per
/// queued event, a quarter of a second apart - too slow for a double).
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

fn click_row(h: &mut Harness<'_, State>, label: &str, phone: bool) {
    let at = row(h, label, phone);
    click_at(h, at, egui::PointerButton::Primary);
}

fn menu_on(h: &mut Harness<'_, State>, label: &str, phone: bool) {
    let at = row(h, label, phone);
    click_at(h, at, egui::PointerButton::Secondary);
}

/// A point in a pane's free space (below its rows).
fn free_space(h: &Harness<'_, State>, phone: bool) -> Pos2 {
    let (pc, ph) = session(h).files.pane_rects();
    let r = if phone { ph } else { pc };
    egui::pos2(r.center().x, r.bottom() - 12.0)
}

#[test]
fn the_right_click_menu_and_install_on_android() {
    let f = FakeServer::start();
    let id = f.add_phone("CTX1", phone("Pixel_9"));
    let dir = home("ctx");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    menu_on(&mut h, "app.apk", true);
    steps(&mut h, 3);
    // (a button's name has its key after it, as a screen reader says it)
    for entry in [
        k("Preview Enter"),
        k("Copy Ctrl+C"),
        k("Cut Ctrl+X"),
        k("Paste Ctrl+V"),
        k("Copy to this computer F5"),
        k("Move to this computer… F6"),
        k("Rename F2"),
        k("Delete… Del"),
        k("New folder F7"),
        k("Properties Alt+Enter"),
        k("Copy path Ctrl+Shift+C"),
        k("Install on Android Ctrl+I"),
    ] {
        assert!(has(&h, &entry), "the menu has no \"{entry}\"");
    }
    // (one phone: no choice of phone)
    h.get_by_label(&k("Install on Android Ctrl+I")).click();
    until(&mut h, "installed from the phone's path", |_| {
        !installed(&f, id).is_empty()
    });
    assert_eq!(installed(&f, id), vec![b"PK\x03\x04phone apk".to_vec()]);
    assert!(
        f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("pm install") && c.ends_with("/sdcard/Download/app.apk")),
        "not installed from its path on the phone"
    );
    // a folder's menu: Open, "Paste into folder", and its APKs (a base
    // and its splits) installed as one app
    {
        let ph = f.phone(id);
        let mut p = ph.lock().unwrap();
        p.files.insert(
            b"/sdcard/Download/inbox/split_de.apk".to_vec(),
            Node::file(b"PK\x03\x04de"),
        );
        p.files.insert(
            b"/sdcard/Download/inbox/base.apk".to_vec(),
            Node::file(b"PK\x03\x04base"),
        );
        p.installed.clear();
    }
    menu_on(&mut h, "inbox", true);
    steps(&mut h, 3);
    assert!(has(&h, "Open Enter"));
    assert!(has(&h, &k("Paste into folder Ctrl+V")));
    assert!(!has(&h, &k("Install on Android Ctrl+I")));
    h.get_by_label(&k("Install the APKs in it on Android Ctrl+I"))
        .click();
    until(&mut h, "the folder's APKs installed in one session", |_| {
        installed(&f, id).len() == 2
    });
    // (the base first, as pm takes them)
    assert_eq!(installed(&f, id)[0], b"PK\x03\x04base");
    assert!(
        f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("pm install-commit")),
        "not one session"
    );
    // "allow older version" on: the install is asked first (gate B)
    {
        let a = app_mut(&mut h);
        let k = a.selected.clone().unwrap();
        a.sessions.get_mut(&k).unwrap().apps.set_downgrade(true);
    }
    menu_on(&mut h, "app.apk", true);
    steps(&mut h, 3);
    h.get_by_label(&k("Install on Android Ctrl+I")).click();
    until(&mut h, "the downgrade asked", |h| app(h).ask.is_some());
    assert!(matches!(
        app(&h).ask.as_ref().unwrap().action,
        axross_android_buddy::ui::AskAction::InstallDowngrade(_)
    ));
    app_mut(&mut h).ask = None;
    steps(&mut h, 2);
    // the free space's menu
    let p = free_space(&h, true);
    h.event(egui::Event::PointerMoved(p));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    steps(&mut h, 3);
    for entry in [
        k("Paste Ctrl+V"),
        k("New folder F7"),
        k("Select all Ctrl+A"),
        k("Refresh Ctrl+R"),
    ] {
        assert!(has(&h, &entry), "the free space's menu has no \"{entry}\"");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_phones_install_on_the_one_chosen() {
    let f = FakeServer::start();
    let a = f.add_phone("TWO1", phone("Pixel_9"));
    let b = f.add_phone("TWO2", phone("Galaxy_S30"));
    let dir = home("two");
    let mut h = harness(f.addr, dir.clone());
    // (two phones: one chosen on the left)
    until(&mut h, "both listed", |h| app(h).devices.len() == 2);
    {
        let a = app_mut(&mut h);
        let k = a
            .sessions
            .keys()
            .find(|k| k.serial == "TWO1")
            .cloned()
            .unwrap();
        a.selected = Some(k);
    }
    until(&mut h, "the first phone opened", |h| {
        session(h).device.is_some()
    });
    // the second opened too (an install's target must be open)
    {
        let a = app_mut(&mut h);
        let k = a
            .sessions
            .keys()
            .find(|k| k.serial == "TWO2")
            .cloned()
            .unwrap();
        a.selected = Some(k);
    }
    until(&mut h, "the second phone opened", |h| {
        session(h).device.is_some()
    });
    {
        let a = app_mut(&mut h);
        let k = a
            .sessions
            .keys()
            .find(|k| k.serial == "TWO1")
            .cloned()
            .unwrap();
        a.selected = Some(k);
    }
    until(&mut h, "the PC listed", |h| has(h, "local.apk"));
    menu_on(&mut h, "local.apk", false);
    steps(&mut h, 3);
    // a submenu: the phones by name
    h.get_by_label("Install on Android").hover();
    steps(&mut h, 4);
    h.get_by_label("Install on Android").click();
    steps(&mut h, 4);
    // (each phone by its model and a short hash of its serial, 0.2.0)
    assert!(
        h.query_all_by_label_contains("Pixel 9 · #")
            .next()
            .is_some(),
        "no choice of phone"
    );
    h.get_by_label_contains("Galaxy S30 · #").click();
    until(&mut h, "installed on the second phone", |_| {
        !installed(&f, b).is_empty()
    });
    assert_eq!(installed(&f, b), vec![b"PK\x03\x04pc apk".to_vec()]);
    assert!(
        installed(&f, a).is_empty(),
        "installed on the other phone too"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keys_copy_paste_rename_delete_select_all() {
    let f = FakeServer::start();
    let id = f.add_phone("KEY1", phone("Pixel_9"));
    let dir = home("keys");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    // Ctrl+C on the phone's file, Ctrl+V on this computer's side
    click_row(&mut h, "app.apk", true);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::C);
    steps(&mut h, 2);
    assert!(session(&h).files.clip.is_some(), "nothing copied");
    click_row(&mut h, "pc.txt", false);
    // (as the window sends it: a Paste event)
    h.event(egui::Event::Paste("/sdcard/Download/app.apk".into()));
    until(&mut h, "pasted on this computer", |_| {
        dir.join("app.apk").exists()
    });
    assert_eq!(
        std::fs::read(dir.join("app.apk")).unwrap(),
        b"PK\x03\x04phone apk"
    );
    // F5: the PC's file to the phone
    until(&mut h, "listed again", |h| {
        has(h, "app.apk") && has(h, "pc.txt")
    });
    click_row(&mut h, "pc.txt", false);
    h.key_press(egui::Key::F5);
    until(&mut h, "F5 copied to the phone", |_| {
        phone_has(&f, id, b"/sdcard/Download/pc.txt").is_some()
    });
    // F2: renamed
    click_row(&mut h, "pc.txt", false);
    h.key_press(egui::Key::F2);
    steps(&mut h, 3);
    assert!(has(&h, "New name:"), "F2 opened no rename");
    h.get_by_label("New name:").focus();
    steps(&mut h, 2);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    steps(&mut h, 1);
    h.get_by_label("New name:").type_text("pc.txt renamed");
    steps(&mut h, 2);
    h.key_press(egui::Key::Enter);
    until(&mut h, "renamed", |_| dir.join("pc.txt renamed").exists());
    assert!(!dir.join("pc.txt").exists());
    // Del: asked, then gone
    until(&mut h, "listed again", |h| has(h, "pc.txt renamed"));
    click_row(&mut h, "pc.txt renamed", false);
    h.key_press(egui::Key::Delete);
    steps(&mut h, 3);
    assert!(has(&h, "Delete on this computer"), "Del asked nothing");
    assert!(
        dir.join("pc.txt renamed").exists(),
        "deleted before the yes"
    );
    h.get_by_label("Delete").click();
    until(&mut h, "deleted", |_| !dir.join("pc.txt renamed").exists());
    // Ctrl+A: all of the phone's side
    click_row(&mut h, "inbox", true);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    steps(&mut h, 2);
    let s = session(&h);
    assert_eq!(s.files.remote.selected.len(), s.files.remote.items.len());
    // Del on the phone: the gated question (the phone named)
    h.key_press(egui::Key::Delete);
    steps(&mut h, 3);
    assert!(
        app(&h).ask.is_some(),
        "no question before a delete on the phone"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn drag_and_drop_between_the_panes_and_onto_folders() {
    let f = FakeServer::start();
    let id = f.add_phone("DND1", phone("Pixel_9"));
    let dir = home("dnd");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    // the phone's file onto this computer's free space: copied
    let from = row(&h, "app.apk", true);
    let to = free_space(&h, false);
    drag(&mut h, from, to, Modifiers::NONE);
    until(&mut h, "dropped on this computer", |_| {
        dir.join("app.apk").exists()
    });
    assert!(
        phone_has(&f, id, b"/sdcard/Download/app.apk").is_some(),
        "a drop across moved"
    );
    // this computer's file onto the phone's folder row: into that folder
    until(&mut h, "listed", |h| has(h, "pc.txt") && has(h, "inbox"));
    let from = row(&h, "pc.txt", false);
    let to = row(&h, "inbox", true);
    drag(&mut h, from, to, Modifiers::NONE);
    until(&mut h, "dropped into the phone's folder", |_| {
        phone_has(&f, id, b"/sdcard/Download/inbox/pc.txt").is_some()
    });
    // inside the phone's pane onto a folder: moved
    until(&mut h, "listed", |h| has(h, "app.apk"));
    let from = row(&h, "app.apk", true);
    let to = row(&h, "inbox", true);
    drag(&mut h, from, to, Modifiers::NONE);
    until(&mut h, "moved into the folder", |_| {
        phone_has(&f, id, b"/sdcard/Download/inbox/app.apk").is_some()
            && phone_has(&f, id, b"/sdcard/Download/app.apk").is_none()
    });
    // inside this computer's pane with Ctrl: copied into the folder
    until(&mut h, "listed", |h| has(h, "local.apk") && has(h, "stuff"));
    let from = row(&h, "local.apk", false);
    let to = row(&h, "stuff", false);
    drag(&mut h, from, to, Modifiers::COMMAND);
    until(&mut h, "copied into the folder", |_| {
        dir.join("stuff/local.apk").exists()
    });
    assert!(dir.join("local.apk").exists(), "Ctrl moved");
    // across with Shift: a move - asked first, nothing done before
    until(&mut h, "listed", |h| has(h, "local.apk"));
    let from = row(&h, "local.apk", false);
    let to = free_space(&h, true);
    drag(&mut h, from, to, Modifiers::SHIFT);
    until(&mut h, "the move asked", |h| app(h).ask.is_some());
    assert!(matches!(
        app(&h).ask.as_ref().unwrap().action,
        axross_android_buddy::ui::AskAction::Move(_)
    ));
    assert!(phone_has(&f, id, b"/sdcard/Download/local.apk").is_none());
    until(&mut h, "the phone read for the question", |h| {
        app(h).ask.as_ref().is_some_and(|a| a.identity.is_some())
    });
    app_mut(&mut h).ask_yes();
    until(&mut h, "moved to the phone", |_| {
        phone_has(&f, id, b"/sdcard/Download/local.apk").is_some()
            && !dir.join("local.apk").exists()
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn files_from_the_desktop_go_where_the_user_says() {
    // (as winit delivers a drag from the desktop: no pointer position -
    // the pointer left the window, hovered_files, then dropped_files; the
    // pane asks where they go: 012-ui M2)
    let f = FakeServer::start();
    let id = f.add_phone("OS1", phone("Pixel_9"));
    let dir = home("os");
    let outside = tmpdir("os-outside");
    std::fs::write(outside.join("from desktop.txt"), b"desk").unwrap();
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    let drop = |h: &mut Harness<'_, State>| {
        h.event(egui::Event::PointerGone);
        h.step();
        h.input_mut().hovered_files = vec![egui::HoveredFile {
            path: Some(outside.join("from desktop.txt")),
            mime: String::new(),
        }];
        steps(h, 2);
        assert!(
            has(
                h,
                "Let go: you are asked where the files go (the phone or this computer)"
            ),
            "no hint while held over the window"
        );
        h.input_mut().hovered_files.clear();
        h.input_mut().dropped_files = vec![Arc::new(Dropped(outside.join("from desktop.txt")))];
        h.step();
        h.input_mut().dropped_files.clear();
        steps(h, 2);
    };
    // asked: this computer
    drop(&mut h);
    assert!(session(&h).files.drop_choice.is_some(), "not asked");
    assert!(
        phone_has(&f, id, b"/sdcard/Download/from desktop.txt").is_none(),
        "copied before the answer"
    );
    let pc = h
        .query_all_by_label_contains("this computer:")
        .next()
        .expect("the PC button")
        .rect()
        .center();
    click_at(&mut h, pc, egui::PointerButton::Primary);
    until(&mut h, "into this computer's folder", |_| {
        dir.join("from desktop.txt").exists()
    });
    assert!(phone_has(&f, id, b"/sdcard/Download/from desktop.txt").is_none());
    // asked again: the phone's folder
    drop(&mut h);
    let ph = h
        .query_all_by_label_contains("the phone:")
        .next()
        .expect("the phone button")
        .rect()
        .center();
    click_at(&mut h, ph, egui::PointerButton::Primary);
    until(&mut h, "into the phone's folder", |_| {
        phone_has(&f, id, b"/sdcard/Download/from desktop.txt").is_some()
    });
    // and Cancel copies nothing
    drop(&mut h);
    h.get_by_label("Cancel").click();
    steps(&mut h, 3);
    assert!(session(&h).files.drop_choice.is_none());
    assert!(
        outside.join("from desktop.txt").exists(),
        "the desktop's file moved"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn properties_count_a_folder_on_a_worker() {
    let f = FakeServer::start();
    f.add_phone("PROP1", phone("Pixel_9"));
    let dir = home("props");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    menu_on(&mut h, "inbox", true);
    steps(&mut h, 3);
    h.get_by_label(&axross_android_buddy::ui::files::shortcut(
        "Properties Alt+Enter",
    ))
    .click();
    until(&mut h, "the folder's size", |h| {
        session(h)
            .files
            .props
            .as_ref()
            .is_some_and(|p| matches!(p.total, Some(Ok(s)) if s.files == 1 && s.bytes == 6))
    });
    assert!(has(&h, "Permissions"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn columns_sort_hidden_files_and_the_filter() {
    let f = FakeServer::start();
    let mut p = phone("Pixel_9");
    p.files
        .insert(b"/sdcard/Download/.secret".to_vec(), Node::file(b"s"));
    p.files.insert(
        b"/sdcard/Download/big.bin".to_vec(),
        Node::file(&[0u8; 5000]),
    );
    f.add_phone("COL1", p);
    let dir = home("cols");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    assert!(!has(&h, ".secret"), "a hidden file shown");
    h.get_by_label("Hidden files").click();
    steps(&mut h, 3);
    assert!(has(&h, ".secret"), "Hidden files shows nothing more");
    // by size, largest last; then turned round
    let y = |h: &Harness<'_, State>, l: &str| h.get_by_label(l).rect().center().y;
    let sizes: Vec<_> = h.get_all_by_label("Size").collect();
    let header = sizes.last().unwrap().rect().center();
    drop(sizes);
    h.event(egui::Event::PointerMoved(header));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: header,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    steps(&mut h, 3);
    assert!(y(&h, "app.apk") < y(&h, "big.bin"), "not by size");
    // the filter
    let s = app_mut(&mut h);
    let k = s.selected.clone().unwrap();
    s.sessions.get_mut(&k).unwrap().files.remote.filter = "big".into();
    steps(&mut h, 3);
    assert!(has(&h, "big.bin"));
    assert!(!has(&h, "app.apk"), "the filter kept app.apk");
    assert!(has(&h, "1 of 5 items"), "the status line");
    // a double click: a folder opened, a file previewed
    let s = app_mut(&mut h);
    let k = s.selected.clone().unwrap();
    s.sessions.get_mut(&k).unwrap().files.remote.filter.clear();
    steps(&mut h, 3);
    let at = row(&h, "inbox", true);
    double_click(&mut h, at);
    until(&mut h, "the folder opened", |h| {
        session(h).files.remote_path == b"/sdcard/Download/inbox" && has(h, "note.txt")
    });
    let at = row(&h, "note.txt", true);
    double_click(&mut h, at);
    until(&mut h, "the file previewed", |h| {
        session(h)
            .files
            .preview
            .as_ref()
            .is_some_and(|p| p.lines.first().is_some_and(|l| l == "a note"))
    });
    // Backspace: up again; Alt+Left: back
    h.key_press(egui::Key::Backspace);
    until(&mut h, "up", |h| {
        session(h).files.remote_path == b"/sdcard/Download"
    });
    h.key_press_modifiers(Modifiers::ALT, egui::Key::ArrowLeft);
    until(&mut h, "back", |h| {
        session(h).files.remote_path == b"/sdcard/Download/inbox"
    });
    let _ = std::fs::remove_dir_all(&dir);
}

fn to_apps(h: &mut Harness<'_, State>) {
    let a = app_mut(h);
    let k = a.selected.clone().unwrap();
    a.sessions.get_mut(&k).unwrap().tab = Tab::Apps;
    steps(h, 3);
}

#[test]
fn the_apps_browser_installs_from_this_computer_and_the_phone() {
    let f = FakeServer::start();
    let id = f.add_phone("PICK1", phone("Pixel_9"));
    let dir = home("pick");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    to_apps(&mut h);
    h.get_by_label("Install APK…").click();
    until(&mut h, "this computer's folder", |h| has(h, "local.apk"));
    assert!(has(&h, "This computer"));
    assert!(has(&h, "Phone"));
    h.get_by_label("local.apk").click();
    steps(&mut h, 2);
    h.get_by_label("Install the APK").click();
    until(&mut h, "installed from this computer", |_| {
        installed(&f, id) == vec![b"PK\x03\x04pc apk".to_vec()]
    });
    // the phone: its Download, an APK there
    h.get_by_label("Install APK…").click();
    steps(&mut h, 3);
    h.get_by_label("Phone").click();
    steps(&mut h, 3);
    {
        let a = app_mut(&mut h);
        let k = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&k).unwrap();
        let p = s.apps.picker.as_ref().unwrap();
        assert_eq!(
            p.phone_path, b"/sdcard/Download",
            "the phone's start folder"
        );
    }
    until(&mut h, "the phone's folder", |h| has(h, "app.apk"));
    // a double click on an APK installs it
    let at = h.get_by_label("app.apk").rect().center();
    double_click(&mut h, at);
    until(&mut h, "installed from the phone", |_| {
        installed(&f, id).len() == 2
    });
    assert_eq!(installed(&f, id)[1], b"PK\x03\x04phone apk");
    // the folders are remembered (and kept in the settings)
    let a = app(&h);
    let s = &a.sessions[a.selected.as_ref().unwrap()];
    assert_eq!(
        s.apps.last_phone_dir.as_deref(),
        Some(&b"/sdcard/Download"[..])
    );
    assert_eq!(s.apps.last_pc_dir.as_deref(), Some(dir.as_path()));
    steps(&mut h, 3);
    assert_eq!(
        app(&h).settings.apk_phone_folder.as_deref(),
        Some("/sdcard/Download")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A mouse button clicked (pressed and let go) at `pos`.
fn mouse(h: &mut Harness<'_, State>, pos: Pos2, button: egui::PointerButton) {
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    steps(h, 3);
}

fn remote_at(h: &mut Harness<'_, State>, path: &[u8]) {
    let want = path.to_vec();
    until(
        h,
        &format!("{} listed", String::from_utf8_lossy(path)),
        |h| {
            let f = &session(h).files;
            f.remote_path == want && f.remote.dir == want && f.remote.loading_since.is_none()
        },
    );
}

/// The mouse's Back (the middle button, the side "back" one: Extra1) and
/// Forward (Extra2) walk a pane's folders as a browser's buttons do: in
/// the pane under the pointer; nothing with no history; a middle click on
/// a folder's row never opens or selects it; a new folder forgets the way
/// forward.
#[test]
fn the_mouse_buttons_go_back_and_forward_in_the_pane_under_them() {
    use egui::PointerButton::{Extra1, Extra2, Middle};
    let f = FakeServer::start();
    let mut p = phone("Pixel_9");
    p.files.insert(b"/sdcard/Music".to_vec(), Node::dir());
    f.add_phone("MBACK", p);
    let dir = home("mback");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    // this computer's pane has no history: a middle click on its folder
    // "stuff" changes nothing - not opened, not selected
    let stuff = row(&h, "stuff", false);
    for b in [Middle, Extra1, Extra2] {
        mouse(&mut h, stuff, b);
    }
    assert_eq!(session(&h).files.local_path, dir, "moved without a history");
    assert!(
        session(&h).files.local.selected.is_empty(),
        "a middle click selected"
    );
    // the phone's: /sdcard, then its Download (ready) - a middle click on
    // the folder "inbox" goes back, never into inbox
    let inbox = row(&h, "inbox", true);
    mouse(&mut h, inbox, Middle);
    remote_at(&mut h, b"/sdcard");
    // forward with the side button
    let (_, pane) = session(&h).files.pane_rects();
    mouse(&mut h, pane.center(), Extra2);
    remote_at(&mut h, b"/sdcard/Download");
    // into inbox, back with the side "back" button
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.files
            .open_phone_folder(&jobs, &key, &dev, b"/sdcard/Download/inbox");
    }
    remote_at(&mut h, b"/sdcard/Download/inbox");
    mouse(&mut h, pane.center(), Extra1);
    remote_at(&mut h, b"/sdcard/Download");
    // a new folder now: the way forward (inbox) is forgotten
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.files
            .open_phone_folder(&jobs, &key, &dev, b"/sdcard/Music");
    }
    remote_at(&mut h, b"/sdcard/Music");
    mouse(&mut h, pane.center(), Extra2);
    steps(&mut h, 5);
    assert_eq!(
        session(&h).files.remote_path,
        b"/sdcard/Music".to_vec(),
        "forward after a new folder"
    );
    // ... and back goes where it came from
    mouse(&mut h, pane.center(), Middle);
    remote_at(&mut h, b"/sdcard/Download");
    // the PC pane was not touched by any of it
    assert_eq!(session(&h).files.local_path, dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The "Install APK…" browser takes the mouse's Back and Forward too.
#[test]
fn the_apk_browser_goes_back_and_forward_with_the_mouse() {
    use egui::PointerButton::{Extra2, Middle};
    let f = FakeServer::start();
    f.add_phone("MBACKAPK", phone("Pixel_9"));
    let dir = home("mbackapk");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    {
        let a = app_mut(&mut h);
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Apps;
        s.apps.open_picker(&dir);
    }
    let picker_at = |h: &Harness<'_, State>| {
        session(h).apps.picker.as_ref().map(|p| {
            (
                p.pc_path.clone(),
                p.pc.dir.clone(),
                p.pc.loading_since.is_none(),
            )
        })
    };
    until(&mut h, "the browser listed", |h| has(h, "stuff"));
    // no history yet: nothing
    let win = h.get_by_label("stuff").rect().center();
    mouse(&mut h, win, Middle);
    assert_eq!(picker_at(&h).unwrap().0, dir);
    // into "stuff" (selected, Enter), then back with the middle button
    h.get_by_label("stuff").click();
    steps(&mut h, 2);
    h.key_press(egui::Key::Enter);
    let stuff = dir.join("stuff");
    until(&mut h, "stuff listed", |h| {
        picker_at(h).is_some_and(|(p, d, done)| {
            p == stuff && d == stuff.to_string_lossy().as_bytes() && done
        })
    });
    mouse(&mut h, win, Middle);
    until(&mut h, "back in the home folder", |h| {
        picker_at(h).is_some_and(|(p, _, done)| p == dir && done)
    });
    mouse(&mut h, win, Extra2);
    until(&mut h, "forward in stuff", |h| {
        picker_at(h).is_some_and(|(p, _, _)| p == stuff)
    });
    let _ = std::fs::remove_dir_all(&dir);
}
