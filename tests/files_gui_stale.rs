//! Review 012 (robustness M1, L6; UI L1) in the real window against the
//! fake phone: a selection never names a file of another folder (the path
//! bar changes before the listing comes, and a listing can fail); a right
//! click's menu acts on its entry by name; Tab switches the panes and the
//! file keys stay alive after it.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Node, Phone};
use egui::{Modifiers, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type State = Option<App>;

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

fn phone_has(f: &FakeServer, id: u64, path: &[u8]) -> Option<Vec<u8>> {
    match f.phone(id).lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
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

/// R012-M1: the phone pane's path changes at once when a folder is asked
/// for, its rows (and selection) only when the listing comes. In between -
/// and for good when the listing fails - an action takes the old rows'
/// names under the new path: a file the user never selected.
#[test]
fn a_selection_never_names_a_file_of_another_folder() {
    let f = FakeServer::start();
    let mut p = phone("Pixel_9");
    // the victim: the same name one folder up
    p.files.insert(
        b"/sdcard/Download/note.txt".to_vec(),
        Node::file(b"the other note"),
    );
    let id = f.add_phone("STALE1", p);
    let dir = home("stale");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    // into inbox, note.txt selected there
    let at = row(&h, "inbox", true);
    double_click(&mut h, at);
    until(&mut h, "inbox listed", |h| {
        session(h).files.remote_path == b"/sdcard/Download/inbox"
            && session(h).files.remote.loading_since.is_none()
    });
    click_row(&mut h, "note.txt", true);
    // a slow phone: Backspace (up), then Ctrl+X before the listing came
    f.phone(id).lock().unwrap().sync_delay_us = 1_500_000;
    h.key_press(egui::Key::Backspace);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::X);
    steps(&mut h, 2);
    let clip = session(&h).files.clip.clone();
    f.phone(id).lock().unwrap().sync_delay_us = 0;
    // (nothing cut - the selection went with the folder change - or the
    // file selected; never one of another folder)
    let got = match clip.map(|c| c.srcs) {
        Some(axross_android_buddy::fileops::Srcs::Phone(v)) => v,
        None => Vec::new(),
        other => panic!("{other:?}"),
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        got.is_empty() || got == vec![b"/sdcard/Download/inbox/note.txt".to_vec()],
        "cut {:?} - not the selected file",
        got.iter()
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect::<Vec<_>>()
    );
}

/// R012-M1, the lasting form: the listing of the new folder fails (no
/// permission, a time-out on a huge folder); the old rows stay, selected,
/// under the new path.
#[test]
fn a_failed_listing_leaves_no_rows_of_another_folder() {
    let f = FakeServer::start();
    let _id = f.add_phone("STALE2", phone("Pixel_9"));
    let dir = home("stale2");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    click_row(&mut h, "app.apk", true);
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.files
            .open_phone_folder(&jobs, &key, &dev, b"/sdcard/missing");
    }
    until(&mut h, "the listing failed", |h| {
        session(h).files.remote.error.is_some()
    });
    let s = session(&h);
    let names: Vec<String> = s
        .files
        .remote
        .items
        .iter()
        .map(|e| String::from_utf8_lossy(&e.name).into_owned())
        .collect();
    eprintln!(
        "path {:?}, error {:?}, rows {:?}, selected {:?}",
        String::from_utf8_lossy(&s.files.remote_path),
        s.files.remote.error,
        names,
        s.files.remote.selected
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        s.files.remote.items.is_empty() && s.files.remote.selected.is_empty(),
        "rows of /sdcard/Download shown (and selected) under /sdcard/missing"
    );
}

/// R012-M1, to the end: the stale cut pasted moves a file the user never
/// selected - inside the phone a move asks nothing.
#[test]
fn a_stale_cut_never_moves_another_file() {
    let f = FakeServer::start();
    let mut p = phone("Pixel_9");
    p.files.insert(
        b"/sdcard/Download/note.txt".to_vec(),
        Node::file(b"the other note"),
    );
    let id = f.add_phone("STALE3", p);
    let dir = home("stale3");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    let at = row(&h, "inbox", true);
    double_click(&mut h, at);
    until(&mut h, "inbox listed", |h| {
        session(h).files.remote_path == b"/sdcard/Download/inbox"
            && session(h).files.remote.loading_since.is_none()
    });
    click_row(&mut h, "note.txt", true);
    f.phone(id).lock().unwrap().sync_delay_us = 1_500_000;
    h.key_press(egui::Key::Backspace);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::X);
    steps(&mut h, 2);
    f.phone(id).lock().unwrap().sync_delay_us = 0;
    until(&mut h, "Download listed", |h| {
        session(h).files.remote.loading_since.is_none()
    });
    // pasted one folder up
    h.key_press(egui::Key::Backspace);
    until(&mut h, "/sdcard listed", |h| {
        session(h).files.remote_path == b"/sdcard"
            && session(h).files.remote.loading_since.is_none()
    });
    h.event(egui::Event::Paste(String::new()));
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let moved = phone_has(&f, id, b"/sdcard/note.txt");
    let _ = std::fs::remove_dir_all(&dir);
    assert_ne!(
        moved.as_deref(),
        Some(&b"the other note"[..]),
        "/sdcard/Download/note.txt (never selected) was moved to /sdcard"
    );
}

/// L6: a right click's menu acts on the entry it was opened on, by name -
/// a listing that came meanwhile and moved the rows changes nothing.
#[test]
fn a_menu_acts_on_its_entry_after_the_rows_moved() {
    let f = FakeServer::start();
    let id = f.add_phone("MENU1", phone("Pixel_9"));
    let dir = home("menu");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    let at = row(&h, "inbox", true);
    click_at(&mut h, at, egui::PointerButton::Secondary);
    steps(&mut h, 3);
    // a file that sorts before it appears, and the listing comes again
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .insert(b"/sdcard/Download/aaa".to_vec(), Node::dir());
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let key = a.selected.clone().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone();
        s.files.refresh_both(&jobs, &key, dev.as_ref());
    }
    until(&mut h, "listed again", |h| {
        session(h)
            .files
            .remote
            .items
            .iter()
            .any(|e| e.name == b"aaa")
    });
    h.get_by_label(&axross_android_buddy::ui::files::shortcut(
        "Properties Alt+Enter",
    ))
    .click();
    steps(&mut h, 3);
    let props = session(&h).files.props.as_ref().map(|p| p.name.clone());
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        props.as_deref(),
        Some("inbox"),
        "the menu acted on another row"
    );
}

/// UI L1 (the review's u3): Tab switches the panes - and the file keys
/// still work after it (egui's focus walk left them dead).
#[test]
fn tab_switches_the_panes_and_the_keys_stay_alive() {
    let f = FakeServer::start();
    let id = f.add_phone("TAB1", phone("Pixel_9"));
    let dir = home("tab");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    click_row(&mut h, "pc.txt", false);
    assert_eq!(
        session(&h).files.focus,
        axross_android_buddy::ui::files::Side::Pc
    );
    h.key_press(egui::Key::Tab);
    steps(&mut h, 2);
    assert_eq!(
        session(&h).files.focus,
        axross_android_buddy::ui::files::Side::Phone
    );
    h.key_press(egui::Key::Tab);
    steps(&mut h, 2);
    assert_eq!(
        session(&h).files.focus,
        axross_android_buddy::ui::files::Side::Pc
    );
    assert!(h.ctx.memory(|m| m.focused()).is_none(), "egui kept a focus");
    h.key_press(egui::Key::F5);
    until(&mut h, "F5 copied after Tab", |_| {
        phone_has(&f, id, b"/sdcard/Download/pc.txt").is_some()
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// UI L1: the icon buttons have names a screen reader says.
#[test]
fn icon_buttons_have_names() {
    let f = FakeServer::start();
    f.add_phone("NAME1", phone("Pixel_9"));
    let dir = home("names");
    let mut h = harness(f.addr, dir.clone());
    ready(&mut h);
    for name in ["Back", "Forward", "Up", "Refresh"] {
        assert!(
            h.query_all_by_label(name).count() >= 2,
            "no button named {name:?} in both panes"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// UI I6: a job's row says its speed and the time left (SPEC 4.2).
#[test]
fn a_job_says_its_speed_and_the_time_left() {
    use axross_android_buddy::ui::files::speed_and_left;
    use buddy_device::files::Progress;
    let p = Progress {
        bytes_done: 10 * 1024 * 1024,
        bytes_total: 40 * 1024 * 1024,
        ..Default::default()
    };
    assert_eq!(speed_and_left(&p, Duration::from_secs(1)), None);
    assert_eq!(
        speed_and_left(&p, Duration::from_secs(10)).as_deref(),
        Some("1.0 MiB/s · 0:30 left")
    );
}

/// Security I1: a question elides a long path's middle, never its end -
/// the name acted on is always shown.
#[test]
fn a_long_path_keeps_its_name_in_a_question() {
    use axross_android_buddy::ui::files::shown_path;
    let long = format!("/sdcard/{}/the-file.txt", "x".repeat(200));
    let s = shown_path(long.as_bytes(), 100);
    assert!(s.ends_with("the-file.txt"), "{s}");
    assert!(s.chars().count() <= 100, "{s}");
    assert!(s.contains('…'), "{s}");
    assert_eq!(shown_path(b"/sdcard/a.txt", 100), "/sdcard/a.txt");
}
