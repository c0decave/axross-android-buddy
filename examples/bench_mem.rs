//! Steady-state memory of the window over a long run of typical use: the
//! phone open, the tabs shown in turn (Files, Screen, Apps, Logcat, Info,
//! Network) every 1.5 s, a logcat that never stops (the ring fills and
//! drops), the live view running on and off. RSS is sampled every 30 s;
//! a leak or a cache that only grows shows as a line that keeps rising
//! after the first minutes.
//!
//! ```sh
//! BENCH_MINUTES=10 cargo run --release --example bench_mem
//! ```

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Node, Phone};

fn main() {
    let minutes: u64 = std::env::var("BENCH_MINUTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let dir = std::env::temp_dir().join(format!("buddy-bench-mem-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: before any thread of this process reads the environment
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", dir.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", dir.join("config"));
        std::env::set_var("BUDDY_CACHE_DIR", dir.join("cache"));
    }
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_Mem");
    phone.files.insert(b"/sdcard/many".to_vec(), Node::dir());
    for i in 0..5000 {
        phone.files.insert(
            format!("/sdcard/many/IMG_{i:05}.jpg").into_bytes(),
            Node::file(b"x"),
        );
    }
    for i in 0..300 {
        phone.packages.push(buddy_fake::FakePackage {
            name: format!("org.example.app{i:03}"),
            path: format!("/data/app/~~x{i}==/org.example.app{i:03}-y==/base.apk"),
            version_code: 100 + i as u64,
            uid: 10200 + i,
            system: i % 5 == 0,
            disabled: i % 17 == 0,
            version_name: format!("1.{i}"),
            runtime: Vec::new(),
        });
    }
    phone.log_flood = true;
    let phone = phone.with_companion(buddy_fake::FakeCompanion {
        fps: 30,
        ..buddy_fake::FakeCompanion::new()
    });
    let pid = f.add_phone("MEM1", phone);

    let ctx = egui::Context::default();
    let wake = Arc::new((Mutex::new(Wake::default()), Condvar::new()));
    {
        let w = wake.clone();
        ctx.set_request_repaint_callback(move |info| {
            let mut g = w.0.lock().unwrap();
            let at = Instant::now() + info.delay;
            g.next = Some(g.next.map_or(at, |n| n.min(at)));
            w.1.notify_all();
        });
    }
    let mut app = App::new(&ctx, Adb::new(Server::new(f.addr).unwrap()), dir.clone());
    let mut d = Driver {
        ctx: ctx.clone(),
        wake,
        frames: 0,
    };
    let t0 = Instant::now();
    while app
        .sessions
        .values()
        .next()
        .is_none_or(|s| s.device.is_none())
    {
        d.frame(&mut app);
        d.wait(Duration::from_secs(1));
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "the phone did not open"
        );
    }
    let key = app.selected.clone().unwrap();
    println!(
        "| minute | RSS MiB | peak MiB | threads | fake phone: commands kept |\n|---|---|---|---|---|"
    );
    let tabs = [
        Tab::Files,
        Tab::Screen,
        Tab::Apps,
        Tab::Logcat,
        Tab::Info,
        Tab::Network,
    ];
    let start = Instant::now();
    let mut next_sample = Instant::now();
    let mut k = 0usize;
    while start.elapsed() < Duration::from_secs(minutes * 60) {
        if Instant::now() >= next_sample {
            let (rss, peak) = memory();
            println!(
                "| {:.1} | {} | {} | {} | {} |",
                start.elapsed().as_secs_f64() / 60.0,
                rss / 1024,
                peak / 1024,
                threads(),
                f.phone(pid).lock().unwrap().commands.len()
            );
            next_sample += Duration::from_secs(30);
        }
        let tab = tabs[k % tabs.len()];
        {
            let s = app.sessions.get_mut(&key).unwrap();
            s.tab = tab;
            let dev = s.device.clone();
            if let (Tab::Logcat, 3, Some(dev)) = (tab, k, &dev) {
                s.logcat.start(&app.jobs, &key, dev);
            }
            if let (Tab::Screen, 1, Some(dev)) = (tab, k, &dev) {
                s.screen.allow_unpinned = true;
                s.screen.start(&app.jobs, &key, dev);
            }
        }
        let until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < until {
            d.frame(&mut app);
            d.wait(until.saturating_duration_since(Instant::now()));
        }
        k += 1;
    }
    let (rss, peak) = memory();
    println!(
        "| end | {} | {} | {} | |",
        rss / 1024,
        peak / 1024,
        threads()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").map_or(0, |d| d.count())
}

/// (VmRSS, VmHWM) in KiB (Linux; 0 elsewhere).
fn memory() -> (u64, u64) {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let get = |k: &str| {
        s.lines()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|v| v.split_whitespace().next()?.parse().ok())
            .unwrap_or(0)
    };
    (get("VmRSS:"), get("VmHWM:"))
}

#[derive(Default)]
struct Wake {
    next: Option<Instant>,
}

struct Driver {
    ctx: egui::Context,
    wake: Arc<(Mutex<Wake>, Condvar)>,
    frames: u64,
}

impl Driver {
    fn frame(&mut self, app: &mut App) {
        self.wake.0.lock().unwrap().next = None;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            max_texture_side: Some(8192),
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        self.frames += 1;
        if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
            let mut g = self.wake.0.lock().unwrap();
            if v.repaint_delay < Duration::from_secs(3600) {
                let at = Instant::now() + v.repaint_delay;
                g.next = Some(g.next.map_or(at, |n| n.min(at)));
            }
        }
    }

    /// Until egui asks for the next frame (at most `limit`, at least a
    /// 60th of a second after the last).
    fn wait(&self, limit: Duration) {
        let start = Instant::now();
        std::thread::sleep(Duration::from_micros(16_667));
        let mut g = self.wake.0.lock().unwrap();
        loop {
            let now = Instant::now();
            if g.next.is_some_and(|n| n <= now) || now.duration_since(start) >= limit {
                return;
            }
            let until = g.next.unwrap_or(start + limit).min(start + limit);
            g = self
                .wake
                .1
                .wait_timeout(g, until.saturating_duration_since(now))
                .unwrap()
                .0;
        }
    }
}
