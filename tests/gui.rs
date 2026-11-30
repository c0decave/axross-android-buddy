//! The window against the fake ADB server, frame by frame (no GPU: egui's
//! context run directly). The freeze rule (SPEC section 9) as numbers:
//! every frame within FRAME_CPU / FRAME_WALL while the server never answers, trickles,
//! floods the log, or devices come and go - and the debug guard in
//! buddy-adb panics if a frame reaches a blocking call at all.

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Mode, Phone};

/// The longest any frame may take on the wall clock. Generous: this
/// machine may be busy with other builds - a blocking call is caught by
/// buddy-adb's guard at once, and a wait on the phone takes far longer.
const FRAME_WALL: Duration = Duration::from_millis(250);
/// The most CPU time any frame's GUI thread may use.
const FRAME_CPU: Duration = Duration::from_millis(50);
/// 95 of 100 frames use less CPU than this.
const FRAME_CPU_P95: Duration = Duration::from_millis(16);

/// CPU time of this thread (wall time where there is no such clock).
fn thread_cpu() -> Duration {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a valid timespec to write into, a clock id libc defines
        let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        if r == 0 {
            return Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32);
        }
    }
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

struct Gui {
    ctx: egui::Context,
    app: App,
    worst: Duration,
    frames: u32,
    times: Vec<Duration>,
}

impl Drop for Gui {
    fn drop(&mut self) {
        if std::thread::panicking() || self.times.len() < 20 {
            return;
        }
        let mut t = self.times.clone();
        t.sort();
        let p95 = t[t.len() * 95 / 100];
        assert!(
            p95 < FRAME_CPU_P95,
            "95th percentile frame CPU {p95:?} (worst {:?})",
            self.worst
        );
    }
}

impl Gui {
    fn new(f: &FakeServer) -> Gui {
        let ctx = egui::Context::default();
        let home = std::env::temp_dir();
        let app = App::new(&ctx, Adb::new(Server::new(f.addr).unwrap()), home);
        let mut g = Gui {
            ctx,
            app,
            worst: Duration::ZERO,
            frames: 0,
            times: Vec::new(),
        };
        // (the first frames build the font atlas: not counted)
        for _ in 0..3 {
            g.frame_uncounted();
        }
        g
    }

    /// One frame: (wall time, CPU time of this thread).
    fn frame_uncounted(&mut self) -> (Duration, Duration) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let t = Instant::now();
        let cpu = thread_cpu();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        let took = (t.elapsed(), thread_cpu().saturating_sub(cpu));
        // (no renderer here: the font atlas and screenshots are let go)
        out.textures_delta.clear();
        took
    }

    fn frame(&mut self) {
        let (wall, cpu) = self.frame_uncounted();
        self.frames += 1;
        self.worst = self.worst.max(cpu);
        self.times.push(cpu);
        assert!(wall < FRAME_WALL, "frame {} took {wall:?}", self.frames);
        assert!(cpu < FRAME_CPU, "frame {} used {cpu:?} of CPU", self.frames);
        // (about 60 frames a second, as a window would ask)
        std::thread::sleep(Duration::from_millis(15));
    }

    /// Frames until `done` (or panics after `limit`).
    fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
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

#[test]
fn a_phone_appears_opens_and_lists() {
    let f = FakeServer::start();
    f.add_phone("R58M12345", Phone::new("Pixel_9"));
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "the phone opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    g.until(Duration::from_secs(10), "the phone's folder listed", |a| {
        let s = a.sessions.values().next().unwrap();
        s.files.remote.items.iter().any(|e| e.name == b"Download")
    });
    // the other panes load when shown
    for tab in [Tab::Apps, Tab::Info, Tab::Shell, Tab::Logcat] {
        let key = g.app.selected.clone().unwrap();
        g.app.sessions.get_mut(&key).unwrap().tab = tab;
        g.for_time(Duration::from_millis(300));
    }
    g.until(Duration::from_secs(10), "apps listed and info read", |a| {
        let s = a.sessions.values().next().unwrap();
        s.apps.list.len() == 2 && s.info.info.is_some()
    });
}

#[test]
fn a_mute_server_never_slows_a_frame() {
    let f = FakeServer::start();
    f.set_mode(Mode::Mute);
    let mut g = Gui::new(&f);
    g.for_time(Duration::from_secs(4));
    assert!(g.app.devices.is_empty());
    eprintln!("mute: {} frames, worst {:?}", g.frames, g.worst);
}

#[test]
fn a_trickling_phone_never_slows_a_frame() {
    let f = FakeServer::start();
    f.add_phone("S1", Phone::default());
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "listed", |a| !a.devices.is_empty());
    // from now on every answer comes a byte per 200 ms
    f.set_mode(Mode::Trickle(200));
    let key = g.app.selected.clone().unwrap();
    for tab in [Tab::Files, Tab::Apps, Tab::Info, Tab::Logcat] {
        g.app.sessions.get_mut(&key).unwrap().tab = tab;
        g.for_time(Duration::from_millis(700));
    }
    eprintln!("trickle: {} frames, worst {:?}", g.frames, g.worst);
}

#[test]
fn a_log_flood_is_taken_in_with_a_budget() {
    let f = FakeServer::start();
    let p = Phone {
        log_flood: true,
        ..Phone::default()
    };
    f.add_phone("S1", p);
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    g.app.sessions.get_mut(&key).unwrap().tab = Tab::Logcat;
    g.frame();
    {
        let s = g.app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.logcat.start(&g.app.jobs, &key, &dev);
    }
    g.for_time(Duration::from_secs(3));
    let n = g.app.sessions[&key].logcat.entries.len();
    assert!(n > 1000, "only {n} lines taken in");
    assert!(n <= axross_android_buddy::ui::logcat_ring());
    eprintln!("flood: {} frames, worst {:?}, {n} lines", g.frames, g.worst);
}

#[test]
fn flapping_devices_and_twins() {
    let f = FakeServer::start();
    let a = f.add_phone("TWIN", Phone::new("A"));
    let b = f.add_phone("TWIN", Phone::new("B"));
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "two twins listed", |app| {
        app.devices.len() == 2
    });
    assert_eq!(g.app.sessions.len(), 2, "twins are two sessions");
    // two phones: nothing chosen by itself
    assert!(g.app.selected.is_none());
    // 64 phones coming and going every 50 ms
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s2 = stop.clone();
    let f = std::sync::Arc::new(f);
    let f2 = f.clone();
    let flapper = std::thread::spawn(move || {
        let mut ids = Vec::new();
        while !s2.load(std::sync::atomic::Ordering::SeqCst) {
            for i in 0..64 {
                ids.push(f2.add_phone(&format!("FLAP{i:03}"), Phone::default()));
            }
            std::thread::sleep(Duration::from_millis(50));
            for id in ids.drain(..) {
                f2.remove(id);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    g.for_time(Duration::from_secs(3));
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = flapper.join();
    g.until(Duration::from_secs(10), "back to the twins", |app| {
        app.devices.len() == 2
    });
    // a replug of one twin: a new key, the old session gone
    f.replug(a);
    g.until(Duration::from_secs(10), "the replug seen", |app| {
        app.devices.len() == 2 && app.devices.iter().all(|e| e.transport_id != Some(a))
    });
    assert!(g.app.devices.iter().any(|e| e.transport_id == Some(b)));
    eprintln!("flap: {} frames, worst {:?}", g.frames, g.worst);
}
