//! The program's own costs, against buddy-fake's adb server: start-up to
//! the first phone opened, idle frames and CPU per tab (the window paints
//! only when egui asks - a request from a worker or a timer - as eframe
//! does), a 5000-entry folder's listing, and pull/push throughput.
//!
//! ```sh
//! cargo run --release --example bench_app
//! ```

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Cancel, Ctl, Server};
use buddy_fake::{FakeServer, Node, Phone};

const IDLE: Duration = Duration::from_secs(5);
const BIG: usize = 64 << 20;
const SMALL: usize = 2000;

fn main() {
    let dir = std::env::temp_dir().join(format!("buddy-bench-app-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: before any thread of this process reads the environment
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", dir.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", dir.join("config"));
        std::env::set_var("BUDDY_CACHE_DIR", dir.join("cache"));
    }
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_Bench");
    phone.files.insert(b"/sdcard/many".to_vec(), Node::dir());
    for i in 0..5000 {
        phone.files.insert(
            format!("/sdcard/many/IMG_{i:05}.jpg").into_bytes(),
            Node::file(b"x"),
        );
    }
    let big: Vec<u8> = (0..BIG).map(|i| (i * 7 + i / 4096) as u8).collect();
    phone
        .files
        .insert(b"/sdcard/big.bin".to_vec(), Node::file(&big));
    phone.files.insert(b"/sdcard/up".to_vec(), Node::dir());
    phone.files.insert(b"/sdcard/small".to_vec(), Node::dir());
    for i in 0..SMALL {
        phone.files.insert(
            format!("/sdcard/small/f{i:04}.dat").into_bytes(),
            Node::file(&vec![i as u8; 4096]),
        );
    }
    // BENCH_PHONE_COSTS=1: a real phone's own time for a command - `sh`
    // forked per shell service (20 ms), the Java tools (`settings`, `pm`,
    // `am`, `cmd`, `dumpsys`) starting a runtime (150 ms): modelled, not
    // measured, but it is what a sequence of commands costs on a phone
    if std::env::var_os("BENCH_PHONE_COSTS").is_some() {
        phone.shell_delay_ms = 20;
        for c in ["settings", "pm", "am", "cmd", "dumpsys"] {
            phone.cmd_delay_ms.insert(c.to_owned(), 150);
        }
    }
    let phone = phone.with_companion(buddy_fake::FakeCompanion {
        fps: 30,
        ..buddy_fake::FakeCompanion::new()
    });
    f.add_phone("BENCH1", phone);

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
    let t0 = Instant::now();
    let mut app = App::new(&ctx, Adb::new(Server::new(f.addr).unwrap()), dir.clone());
    let new_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut d = Driver {
        ctx: ctx.clone(),
        wake,
        frames: 0,
    };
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
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("| measure | value |");
    println!("|---|---|");
    println!("| App::new | {new_ms:.1} ms |");
    println!(
        "| start to the phone opened | {open_ms:.0} ms (frames: {}) |",
        d.frames
    );
    let key = app.selected.clone().unwrap();
    for tab in [
        Tab::Files,
        Tab::Screen,
        Tab::Apps,
        Tab::Logcat,
        Tab::Info,
        Tab::Network,
    ] {
        app.sessions.get_mut(&key).unwrap().tab = tab;
        // (settle: the tab's first loads)
        let settle = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < settle {
            d.frame(&mut app);
            d.wait(settle.saturating_duration_since(Instant::now()));
        }
        let (f0, c0, w0, t0s) = (d.frames, process_cpu(), Instant::now(), wakeups());
        while w0.elapsed() < IDLE {
            d.frame(&mut app);
            d.wait(IDLE.saturating_sub(w0.elapsed()));
        }
        let secs = w0.elapsed().as_secs_f64();
        let t1s = wakeups();
        let mut per: Vec<(String, u64)> = t1s
            .iter()
            .map(|(tid, (n, c))| (n.clone(), c - t0s.get(tid).map_or(0, |x| x.1)))
            .collect();
        per.sort_by_key(|x| std::cmp::Reverse(x.1));
        let total: u64 = per.iter().map(|x| x.1).sum();
        println!(
            "| idle on {tab:?}: frames a second, CPU, thread wake-ups a second | {:.1} /s, {:.1} %, {:.1} /s (top: {}) |",
            (d.frames - f0) as f64 / secs,
            (process_cpu() - c0).as_secs_f64() / secs * 100.0,
            total as f64 / secs,
            per.iter()
                .take(3)
                .map(|(n, c)| format!("{n} {:.1}", *c as f64 / secs))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let dev = app.sessions[&key].device.clone().unwrap();
    let mut times = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let n = buddy_device::files::list(
            &dev,
            b"/sdcard/many",
            &Ctl::timeout(Duration::from_secs(30)),
        )
        .unwrap()
        .len();
        assert_eq!(n, 5000);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "| listing 5000 entries (median of 5) | {:.1} ms |",
        times[2]
    );
    let into = dir.join("pulled");
    std::fs::create_dir_all(&into).unwrap();
    let cancel = Cancel::new();
    let t = Instant::now();
    buddy_device::transfer::pull(
        &dev,
        b"/sdcard/big.bin",
        &into,
        buddy_device::transfer::Conflict::Overwrite,
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    let pull = BIG as f64 / (1 << 20) as f64 / t.elapsed().as_secs_f64();
    let local: PathBuf = into.join("big.bin");
    let t = Instant::now();
    buddy_device::transfer::push(
        &dev,
        &local,
        b"/sdcard/up",
        buddy_device::transfer::Conflict::Overwrite,
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    let push = BIG as f64 / (1 << 20) as f64 / t.elapsed().as_secs_f64();
    let t = Instant::now();
    buddy_device::transfer::pull(
        &dev,
        b"/sdcard/small",
        &into,
        buddy_device::transfer::Conflict::Overwrite,
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    let small_pull = SMALL as f64 / t.elapsed().as_secs_f64();
    let t = Instant::now();
    buddy_device::transfer::push(
        &dev,
        &into.join("small"),
        b"/sdcard/up",
        buddy_device::transfer::Conflict::Overwrite,
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    let small_push = SMALL as f64 / t.elapsed().as_secs_f64();
    // 500 separate sources (a selection of files, not a folder)
    let sel: Vec<Vec<u8>> = (0..500)
        .map(|i| format!("/sdcard/small/f{i:04}.dat").into_bytes())
        .collect();
    let into2 = dir.join("pulled2");
    std::fs::create_dir_all(&into2).unwrap();
    let t = Instant::now();
    buddy_device::transfer::pull_many(
        &dev,
        &sel,
        &into2,
        &buddy_device::transfer::Opts::new(buddy_device::transfer::Conflict::Overwrite),
        &cancel,
        &mut |_| {},
        &mut Default::default(),
        &mut Vec::new(),
    )
    .unwrap();
    let sel_pull = 500.0 / t.elapsed().as_secs_f64();
    println!("| pull 500 selected files of 4 KiB | {sel_pull:.0} files/s |");
    println!("| pull {SMALL} files of 4 KiB | {small_pull:.0} files/s |");
    println!("| push {SMALL} files of 4 KiB | {small_push:.0} files/s |");
    println!("| pull 64 MiB | {pull:.0} MiB/s |");
    println!("| push 64 MiB | {push:.0} MiB/s |");
    // the live view running while another tab is shown: what it costs the
    // window then
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&app.jobs, &key, &dev);
    }
    let t = Instant::now();
    while !app.sessions[&key].screen.has_picture() {
        d.frame(&mut app);
        d.wait(Duration::from_millis(100));
        assert!(t.elapsed() < Duration::from_secs(20), "no picture");
    }
    for (tab, what) in [(Tab::Screen, "shown"), (Tab::Files, "on another tab")] {
        app.sessions.get_mut(&key).unwrap().tab = tab;
        let settle = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < settle {
            d.frame(&mut app);
            d.wait(settle.saturating_duration_since(Instant::now()));
        }
        let (f0, c0, w0) = (d.frames, process_cpu(), Instant::now());
        while w0.elapsed() < IDLE {
            d.frame(&mut app);
            d.wait(IDLE.saturating_sub(w0.elapsed()));
        }
        let secs = w0.elapsed().as_secs_f64();
        println!(
            "| the live view at 30 pictures/s, {what}: frames a second, CPU | {:.1} /s, {:.1} % |",
            (d.frames - f0) as f64 / secs,
            (process_cpu() - c0).as_secs_f64() / secs * 100.0
        );
    }
    let (rss, peak) = memory();
    println!(
        "| memory (with the fake phone's 64 MiB file) | {} MiB, peak {} MiB |",
        rss / 1024,
        peak / 1024
    );
    let _ = std::fs::remove_dir_all(&dir);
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

#[cfg(unix)]
fn process_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write into, a clock id libc defines
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) } == 0 {
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    } else {
        Duration::ZERO
    }
}

#[cfg(not(unix))]
fn process_cpu() -> Duration {
    Duration::ZERO
}

/// Every thread's (name, voluntary context switches: each one a wake-up
/// after a wait), by thread id (Linux; empty elsewhere).
fn wakeups() -> std::collections::HashMap<String, (String, u64)> {
    let mut out = std::collections::HashMap::new();
    let Ok(rd) = std::fs::read_dir("/proc/self/task") else {
        return out;
    };
    for e in rd.flatten() {
        let tid = e.file_name().to_string_lossy().into_owned();
        let st = std::fs::read_to_string(e.path().join("status")).unwrap_or_default();
        let name = st
            .lines()
            .find_map(|l| l.strip_prefix("Name:"))
            .unwrap_or("?")
            .trim()
            .to_owned();
        let n = st
            .lines()
            .find_map(|l| l.strip_prefix("voluntary_ctxt_switches:"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        out.insert(tid, (name, n));
    }
    out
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
