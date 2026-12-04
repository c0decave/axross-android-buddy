//! Wake, Lock and Unlock against the fake phone's lock screen: a swipe
//! lock goes at once; a PIN, a password and a pattern are asked for and
//! sent once; a wrong one is counted, and after two the program offers no
//! more and never tries by itself; a lockout is a wrong try too; a pattern
//! whose place can't be read is not drawn at all. The secret is in no log
//! line, no Debug output and no error shown - an error that echoed the
//! command is shown with it hidden. Every frame within its budgets.
#![cfg(unix)]

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::unlock::{self, LockKind, MAX_TRIES};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeKeyguard, FakeLock, FakeServer, Phone};

const FRAME_CPU: Duration = Duration::from_millis(50);
const FRAME_WALL: Duration = Duration::from_millis(400);
const WAIT: Duration = Duration::from_secs(40);

const PIN: &str = "48151623";
const WRONG: &str = "90210377";
const PASSWORD: &str = "Kx7!qPLANTED";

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

/// The log at its most (trace), into a folder of this binary's own: every
/// test checks its secrets are not in it.
fn log_file() -> &'static std::path::PathBuf {
    static FILE: OnceLock<std::path::PathBuf> = OnceLock::new();
    FILE.get_or_init(|| {
        let base = std::env::temp_dir().join(format!("buddy-unlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let logs = base.join("logs");
        axross_android_buddy::logfile::init(axross_android_buddy::logfile::Options {
            level: log::LevelFilter::Trace,
            stderr: false,
            paths: false,
            dir: Some(logs.clone()),
        })
        .unwrap();
        logs.join(axross_android_buddy::logfile::FILE_NAME)
    })
}

struct G {
    ctx: egui::Context,
    app: App,
    frames: u32,
    key: DeviceKey,
}

impl G {
    fn new(f: &FakeServer, lock: FakeKeyguard) -> (G, u64) {
        log_file();
        let mut phone = Phone::new("Pixel_9");
        phone.keyguard = Some(lock);
        let id = f.add_phone("LOCK1", phone);
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            std::env::temp_dir(),
        );
        let mut g = G {
            ctx,
            app,
            frames: 0,
            key: DeviceKey {
                serial: String::new(),
                transport_id: None,
            },
        };
        g.until("opened", |a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        });
        g.key = g.app.selected.clone().unwrap();
        let key = g.key.clone();
        g.app.sessions.get_mut(&key).unwrap().tab = Tab::Info;
        (g, id)
    }

    fn frame(&mut self) {
        let raw = egui::RawInput {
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

    fn for_frames(&mut self, n: u32) {
        for _ in 0..n {
            self.frame();
        }
    }

    fn dev(&self) -> buddy_device::Device {
        self.app.sessions[&self.key].device.clone().unwrap()
    }

    fn pane(&mut self) -> &mut axross_android_buddy::ui::unlock::UnlockPane {
        let key = self.key.clone();
        &mut self.app.sessions.get_mut(&key).unwrap().unlock
    }

    fn failed(&self) -> u8 {
        self.app
            .unlock_failed
            .get(&self.key.serial)
            .copied()
            .unwrap_or(0)
    }

    fn note(&self) -> String {
        self.app.sessions[&self.key]
            .unlock
            .note
            .clone()
            .map(|n| n.0)
            .unwrap_or_default()
    }

    /// Unlock…: the phone woken and its lock screen read.
    fn inspect(&mut self) {
        let (jobs, key, dev) = (self.app.jobs.clone(), self.key.clone(), self.dev());
        self.pane().busy_since = Some(Instant::now());
        unlock::inspect(&jobs, key, dev);
        self.until("read", |a| {
            a.sessions
                .values()
                .next()
                .unwrap()
                .unlock
                .busy_since
                .is_none()
        });
    }

    /// The dialog's Unlock with `text` (or the pattern's dots).
    fn send_text(&mut self, text: &str) {
        self.pane().dialog.as_mut().unwrap().set_text(text);
        self.submit();
    }

    fn submit(&mut self) {
        let (ctx, jobs, key, dev, failed) = (
            self.ctx.clone(),
            self.app.jobs.clone(),
            self.key.clone(),
            self.dev(),
            self.failed(),
        );
        self.pane().submit(&ctx, &jobs, &key, &dev, failed);
        self.until("answered", |a| {
            a.sessions
                .values()
                .next()
                .unwrap()
                .unlock
                .busy_since
                .is_none()
        });
        self.for_frames(2);
    }

    fn keyguard(f: &FakeServer, id: u64) -> FakeKeyguard {
        f.phone(id).lock().unwrap().keyguard.clone().unwrap()
    }

    /// The secrets are nowhere the program writes or shows.
    fn assert_hidden(&mut self, secrets: &[&str]) {
        let note = self.note();
        let shown = format!("{:?} {note:?}", self.pane());
        for s in secrets {
            assert!(!shown.contains(s), "{s:?} shown or printed: {shown}");
        }
        // (the log's writer is a thread: a moment for the last lines)
        std::thread::sleep(Duration::from_millis(300));
        let text = std::fs::read_to_string(log_file()).unwrap_or_default();
        assert!(text.contains("unlock:"), "the log did not run its path");
        for s in secrets {
            assert!(!text.contains(s), "{s:?} is in the log file");
        }
    }
}

fn commands(f: &FakeServer, id: u64) -> Vec<String> {
    f.phone(id).lock().unwrap().commands.clone()
}

#[test]
fn wake_and_lock() {
    let f = FakeServer::start();
    let (mut g, id) = G::new(&f, FakeKeyguard::new(FakeLock::Pin(PIN.into())));
    let (jobs, key, dev) = (g.app.jobs.clone(), g.key.clone(), g.dev());
    unlock::wake_up(&jobs, key.clone(), dev.clone());
    g.until("woken", |_| G::keyguard(&f, id).screen_on);
    g.until("said", |a| a.sessions[&key].unlock.note.is_some());
    g.pane().note = None;
    unlock::lock(&jobs, key.clone(), dev.clone());
    g.until("locked", |a| a.sessions[&key].unlock.note.is_some());
    let k = G::keyguard(&f, id);
    assert!(!k.screen_on && k.showing);
    // (the power key only when the screen stays on: not here)
    assert!(
        !commands(&f, id)
            .iter()
            .any(|c| c == "input keyevent KEYCODE_POWER")
    );
    // a phone whose SLEEP leaves the screen on: POWER then
    f.phone(id)
        .lock()
        .unwrap()
        .keyguard
        .as_mut()
        .unwrap()
        .sleep_ignored = true;
    g.pane().note = None;
    unlock::wake_up(&jobs, key.clone(), dev.clone());
    g.until("woken again", |_| G::keyguard(&f, id).screen_on);
    g.until("said again", |a| a.sessions[&key].unlock.note.is_some());
    g.pane().note = None;
    unlock::lock(&jobs, key.clone(), dev);
    g.until("locked again", |a| a.sessions[&key].unlock.note.is_some());
    assert!(!G::keyguard(&f, id).screen_on);
    assert!(g.note().contains("power key"), "{}", g.note());
}

#[test]
fn a_swipe_lock_goes_at_once() {
    let f = FakeServer::start();
    let (mut g, id) = G::new(&f, FakeKeyguard::new(FakeLock::Swipe));
    g.inspect();
    g.until("dismissed", |a| {
        a.sessions
            .values()
            .next()
            .unwrap()
            .unlock
            .note
            .as_ref()
            .is_some_and(|n| n.0.contains("no secret needed") && !n.0.contains("dismissing"))
    });
    assert!(!G::keyguard(&f, id).showing);
    assert!(g.pane().dialog.is_none(), "no dialog for a swipe");
}

#[test]
fn a_pin_wrong_then_right() {
    let f = FakeServer::start();
    let (mut g, id) = G::new(&f, FakeKeyguard::new(FakeLock::Pin(PIN.into())));
    g.inspect();
    assert_eq!(g.pane().dialog.as_ref().unwrap().kind, LockKind::Pin);
    g.send_text(WRONG);
    assert_eq!(g.failed(), 1);
    assert!(G::keyguard(&f, id).showing);
    let e = g.pane().dialog.as_ref().unwrap().error.clone().unwrap();
    assert!(e.contains("1 of 2"), "{e}");
    g.send_text(PIN);
    assert!(!G::keyguard(&f, id).showing, "unlocked");
    assert_eq!(g.failed(), 0, "the count starts again");
    assert!(g.pane().dialog.is_none());
    // typed once each, Enter after each
    let typed = commands(&f, id)
        .iter()
        .filter(|c| c.starts_with("input text"))
        .count();
    assert_eq!(typed, 2);
    g.assert_hidden(&[PIN, WRONG]);
}

#[test]
fn two_wrong_tries_stop_and_nothing_is_tried_by_itself() {
    let f = FakeServer::start();
    let (mut g, id) = G::new(&f, FakeKeyguard::new(FakeLock::Password(PASSWORD.into())));
    g.inspect();
    assert_eq!(g.pane().dialog.as_ref().unwrap().kind, LockKind::Password);
    g.send_text(WRONG);
    g.send_text("also-wrong");
    assert_eq!(g.failed(), MAX_TRIES);
    // a third: refused by the program, nothing typed on the phone
    g.send_text(PASSWORD);
    g.for_frames(60);
    let typed = commands(&f, id)
        .iter()
        .filter(|c| c.starts_with("input text"))
        .count();
    assert_eq!(typed, 2, "no third try, none by itself");
    assert_eq!(G::keyguard(&f, id).failed, 2);
    // a replug does not reset it: the count is the phone's (its serial)
    assert_eq!(g.app.unlock_failed.get("LOCK1").copied(), Some(MAX_TRIES));
    g.assert_hidden(&[PASSWORD, WRONG, "also-wrong"]);
}

#[test]
fn a_lockout_counts_as_a_wrong_try() {
    let f = FakeServer::start();
    let mut k = FakeKeyguard::new(FakeLock::Pin(PIN.into()));
    k.locked_out = true;
    let (mut g, id) = G::new(&f, k);
    g.inspect();
    g.send_text(PIN);
    assert!(G::keyguard(&f, id).showing);
    assert_eq!(g.failed(), 1);
}

#[test]
fn a_pattern_is_drawn_where_the_phone_says() {
    let f = FakeServer::start();
    let (mut g, id) = G::new(
        &f,
        FakeKeyguard::new(FakeLock::Pattern(vec![1, 2, 3, 6, 9])),
    );
    g.inspect();
    let d = g.pane().dialog.as_mut().unwrap();
    assert_eq!(d.kind, LockKind::Pattern);
    d.set_pattern(&[1, 2, 3, 6, 9]);
    g.submit();
    assert!(!G::keyguard(&f, id).showing, "unlocked");
    let c = commands(&f, id);
    assert!(c.iter().any(|c| c.starts_with("input motionevent DOWN")));
    assert!(c.iter().any(|c| c.starts_with("input motionevent UP")));
    assert!(c.iter().any(|c| c.starts_with("uiautomator dump")));
}

#[test]
fn a_pattern_whose_place_is_not_known_is_not_drawn() {
    let f = FakeServer::start();
    let mut k = FakeKeyguard::new(FakeLock::Pattern(vec![1, 4, 7, 8]));
    k.no_uiautomator = true;
    let (mut g, id) = G::new(&f, k);
    g.inspect();
    g.pane().dialog.as_mut().unwrap().set_pattern(&[1, 4, 7, 8]);
    g.submit();
    let e = g.pane().dialog.as_ref().unwrap().error.clone().unwrap();
    assert!(e.contains("could not be read"), "{e}");
    assert_eq!(g.failed(), 0, "not tried: not counted");
    assert!(
        !commands(&f, id)
            .iter()
            .any(|c| c.starts_with("input motionevent")),
        "a guessed pattern was drawn"
    );
}

#[test]
fn an_error_that_echoes_the_secret_is_shown_without_it() {
    let f = FakeServer::start();
    let (mut g, id) = G::new(&f, FakeKeyguard::new(FakeLock::Pin(PIN.into())));
    g.inspect();
    f.phone(id)
        .lock()
        .unwrap()
        .keyguard
        .as_mut()
        .unwrap()
        .refuse_input = true;
    g.send_text(PIN);
    let e = g.pane().dialog.as_ref().unwrap().error.clone().unwrap();
    assert!(e.contains("<hidden>"), "{e}");
    assert!(!e.contains(PIN), "{e}");
    g.assert_hidden(&[PIN]);
}

#[test]
fn an_unknown_kind_lets_the_user_choose() {
    let f = FakeServer::start();
    let mut k = FakeKeyguard::new(FakeLock::Pin(PIN.into()));
    k.hide_kind = true;
    let (mut g, _) = G::new(&f, k);
    g.inspect();
    assert_eq!(g.pane().dialog.as_ref().unwrap().kind, LockKind::Unknown);
}
