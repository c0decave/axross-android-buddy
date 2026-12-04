//! Quit (Ctrl+Q / ⌘Q, as the File menu's): the window closes at once
//! without a change running, and with one the "quit-busy" question comes
//! first and nothing closes. The file manager's ".." row: shown where the
//! folder has a parent (never at / or a drive's root), Home lands on it,
//! Enter goes up; it is never selected, so no copy, move or delete takes
//! it, and Ctrl+A, the filter and the sort leave it alone; the setting
//! turns it off and is kept between runs. Every frame within its budget.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::files::Side;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui::{Key, Modifiers};

const FRAME_CPU: Duration = Duration::from_millis(50);
const FRAME_WALL: Duration = Duration::from_millis(400);
const WAIT: Duration = Duration::from_secs(40);

fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write into, a clock id libc defines
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(r, 0);
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

struct G {
    ctx: egui::Context,
    app: App,
    frames: u32,
    events: Vec<egui::Event>,
    /// The last frame asked the window to close.
    closed: bool,
}

impl G {
    fn new(f: &FakeServer, home: PathBuf, settings_file: Option<PathBuf>) -> G {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Adb::new(Server::new(f.addr).unwrap()), home);
        if let Some(p) = settings_file {
            app.settings_file = p;
        }
        G {
            ctx,
            app,
            frames: 0,
            events: Vec::new(),
            closed: false,
        }
    }

    fn frame(&mut self) {
        let raw = egui::RawInput {
            events: std::mem::take(&mut self.events),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let (t, cpu) = (Instant::now(), thread_cpu());
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        let (wall, cpu) = (t.elapsed(), thread_cpu().saturating_sub(cpu));
        self.closed = out.viewport_output.values().any(|v| {
            v.commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::Close))
        });
        self.frames += 1;
        if self.frames > 3 {
            assert!(cpu < FRAME_CPU, "frame {} used {cpu:?}", self.frames);
            assert!(wall < FRAME_WALL, "frame {} took {wall:?}", self.frames);
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            assert!(t.elapsed() < WAIT, "not within {WAIT:?}: {what}");
            self.frame();
        }
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        self.frame();
        self.frame();
    }

    fn opened(&mut self) -> axross_android_buddy::jobs::DeviceKey {
        self.until("opened", |a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        });
        self.app.selected.clone().unwrap()
    }
}

#[test]
fn ctrl_q_quits_at_once_without_a_change_running() {
    let f = FakeServer::start();
    let mut g = G::new(&f, std::env::temp_dir(), None);
    g.frame();
    assert!(!g.closed);
    g.events.push(egui::Event::Key {
        key: Key::Q,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    });
    // (the Close goes out with the frame that took the key)
    g.frame();
    assert!(g.closed, "Ctrl+Q closed nothing");
    assert!(!g.app.quit_ask);
}

#[test]
fn ctrl_q_asks_first_while_a_change_runs() {
    let f = FakeServer::start();
    let mut g = G::new(&f, std::env::temp_dir(), None);
    g.frame();
    let guard = g.app.jobs.critical_guard();
    g.events.push(egui::Event::Key {
        key: Key::Q,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    });
    g.frame();
    assert!(g.app.quit_ask, "the question");
    assert!(!g.closed, "closed with a change running");
    for _ in 0..5 {
        g.frame();
        assert!(!g.closed);
    }
    // the same as the File menu's Quit
    g.app.quit_ask = false;
    g.app.request_quit(&g.ctx.clone());
    assert!(g.app.quit_ask);
    drop(guard);
    g.app.quit_ask = false;
    g.app.request_quit(&g.ctx.clone());
    assert!(!g.app.quit_ask, "nothing runs now: no question");
}

/// The Files tab of a phone, the phone's pane at `dir` and focused.
fn files_at(g: &mut G, dir: &[u8]) -> axross_android_buddy::jobs::DeviceKey {
    let key = g.opened();
    g.app.sessions.get_mut(&key).unwrap().tab = Tab::Files;
    g.until("listed", |a| {
        !a.sessions[&key].files.remote.items.is_empty()
    });
    let (jobs, dev) = (
        g.app.jobs.clone(),
        g.app.sessions[&key].device.clone().unwrap(),
    );
    let s = g.app.sessions.get_mut(&key).unwrap();
    s.files.open_phone_folder(&jobs, &key, &dev, dir);
    s.files.focus = Side::Phone;
    let want = dir.to_vec();
    g.until("there", |a| {
        let r = &a.sessions[&key].files.remote;
        r.dir == want && r.loading_since.is_none()
    });
    g.frame();
    key
}

#[test]
fn the_up_row_goes_up_and_is_never_an_entry() {
    let f = FakeServer::start();
    let id = f.add_phone("UPROW1", Phone::new("Pixel_9"));
    let mut g = G::new(&f, std::env::temp_dir(), None);
    let key = files_at(&mut g, b"/sdcard/DCIM");
    let r = &g.app.sessions[&key].files.remote;
    assert!(r.up, "the .. row shown under /sdcard/DCIM");
    let n = r.items.len();
    // Ctrl+A: every entry, not ".."
    g.key(Key::A, Modifiers::COMMAND);
    let r = &g.app.sessions[&key].files.remote;
    assert_eq!(r.selected.len(), n);
    // Home: on "..", nothing selected
    g.key(Key::Home, Modifiers::NONE);
    let r = &g.app.sessions[&key].files.remote;
    assert!(r.up_cursor, "Home lands on ..");
    assert!(r.selected.is_empty() && r.cursor.is_none());
    // Delete and F5 with the cursor on "..": nothing is asked or copied
    g.key(Key::Delete, Modifiers::NONE);
    g.key(Key::F5, Modifiers::NONE);
    g.key(Key::F6, Modifiers::NONE);
    for _ in 0..10 {
        g.frame();
    }
    assert!(g.app.ask.is_none(), "a delete of .. asked");
    assert!(
        g.app.sessions[&key].files.transfers.is_empty(),
        "a copy of .."
    );
    // Down from "..": the first entry; Up: back on ".."
    g.key(Key::ArrowDown, Modifiers::NONE);
    let r = &g.app.sessions[&key].files.remote;
    assert!(!r.up_cursor && r.cursor.is_some() && r.selected.len() == 1);
    g.key(Key::ArrowUp, Modifiers::NONE);
    assert!(g.app.sessions[&key].files.remote.up_cursor);
    // Shift+Home from an entry: the range never takes ".."
    g.key(Key::ArrowDown, Modifiers::NONE);
    g.key(Key::Home, Modifiers::SHIFT);
    let r = &g.app.sessions[&key].files.remote;
    assert!(r.up_cursor && r.selected.len() <= 1);
    // a filter that hides everything: ".." stays, alone
    g.app.sessions.get_mut(&key).unwrap().files.remote.filter = "nothing-like-this".into();
    g.frame();
    {
        let r = &mut g.app.sessions.get_mut(&key).unwrap().files.remote;
        assert!(r.up);
        assert!(r.view().is_empty());
        r.filter.clear();
    }
    // Enter on "..": up one folder
    g.key(Key::Home, Modifiers::NONE);
    g.key(Key::Enter, Modifiers::NONE);
    g.until("up", |a| {
        let r = &a.sessions[&key].files.remote;
        r.dir == b"/sdcard" && r.loading_since.is_none()
    });
    assert_eq!(g.app.sessions[&key].files.remote_path, b"/sdcard");
    // (nothing was done on the phone but listings)
    let cmds = f.phone(id).lock().unwrap().commands.clone();
    assert!(
        !cmds
            .iter()
            .any(|c| c.starts_with("rm ") || c.starts_with("mv ")),
        "{cmds:?}"
    );
}

#[test]
fn no_up_row_at_a_root() {
    let f = FakeServer::start();
    f.add_phone("UPROW2", Phone::new("Pixel_9"));
    let mut g = G::new(&f, PathBuf::from("/"), None);
    let key = files_at(&mut g, b"/");
    g.until("the PC side listed", |a| {
        a.sessions[&key].files.local.loading_since.is_none()
    });
    g.frame();
    let s = &g.app.sessions[&key];
    assert!(!s.files.remote.up, "a .. row at the phone's /");
    assert_eq!(s.files.local_path, PathBuf::from("/"));
    assert!(!s.files.local.up, "a .. row at this computer's /");
    // Home: the first entry, as before
    g.key(Key::Home, Modifiers::NONE);
    let r = &g.app.sessions[&key].files.remote;
    assert!(!r.up_cursor);
    assert!(r.cursor.is_some());
}

#[test]
fn the_setting_turns_it_off_and_is_kept() {
    let base = std::env::temp_dir().join(format!("buddy-uprow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let file = base.join("settings.json");
    // a file from before 0.2.0 has no such field: on
    std::fs::write(&file, br#"{"show_hidden": true}"#).unwrap();
    let st = axross_android_buddy::settings::load_from(&file);
    assert!(st.show_up_row, "on by default");
    assert!(st.show_hidden);
    assert!(
        axross_android_buddy::settings::Settings::default().show_up_row,
        "on by default"
    );

    let f = FakeServer::start();
    f.add_phone("UPROW3", Phone::new("Pixel_9"));
    let mut g = G::new(&f, std::env::temp_dir(), Some(file.clone()));
    let key = files_at(&mut g, b"/sdcard/DCIM");
    assert!(g.app.sessions[&key].files.remote.up);
    g.app.settings.show_up_row = false;
    g.frame();
    g.frame();
    assert!(
        !g.app.sessions[&key].files.remote.up,
        "the setting off: no row"
    );
    // kept: written a second after the change
    let t = Instant::now();
    loop {
        g.frame();
        let st = axross_android_buddy::settings::load_from(&file);
        if !st.show_up_row {
            break;
        }
        assert!(t.elapsed() < WAIT, "the setting was not saved");
    }
    let _ = std::fs::remove_dir_all(&base);
}
