//! The live view's benchmark: frames a second, the time from the phone to
//! the display, CPU and memory, per way of mirroring - driven by
//! buddy-fake's adb server and its bench screen (numbered pictures of a
//! 1080x2400 phone; the number is read back from what the view shows).
//!
//! ```sh
//! cargo run --release --example bench_stream                 # every mode, 8 s each
//! cargo run --release --example bench_stream -- --secs 4 screencap jpeg
//! ```
//!
//! Each mode runs in a process of its own (memory is per mode). The window
//! is the real program's (`App`) on a headless egui context at 60 frames a
//! second, as the GUI tests drive it; there is no GPU, so the upload to the
//! graphics card is not in the numbers (the texture's handover is).
//!
//! Modes: `screencap` (no companion: the ADB screenshot loop), `jpeg` (the
//! companion's JPEG stream), `h264` (the companion's H.264 stream with the
//! fixture decoder), `fast` (the ADB fast mode's helper, faked).
//!
//! What is measured, over the run after a warm-up:
//! - fps: new pictures shown a second;
//! - latency: from the fake's send of a picture to the frame that shows it
//!   (median and 95th percentile);
//! - CPU: the whole process (the fake phone too) per wall second, and the
//!   GUI thread's CPU per frame;
//! - memory: resident and peak (Linux).

use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Phone};

const MODES: [&str; 4] = ["screencap", "jpeg", "h264", "fast"];
const WARMUP: Duration = Duration::from_secs(2);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut secs = 8u64;
    let mut modes: Vec<String> = Vec::new();
    let mut child = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--secs" => secs = it.next().and_then(|s| s.parse().ok()).expect("--secs N"),
            "--child" => child = true,
            m if MODES.contains(&m) => modes.push(m.to_owned()),
            other => panic!("unknown argument {other}"),
        }
    }
    if child {
        let r = run(&modes[0], Duration::from_secs(secs));
        println!(
            "RESULT {}",
            r.unwrap_or_else(|e| format!("{} n/a ({e})", modes[0]))
        );
        return;
    }
    if modes.is_empty() {
        modes = MODES.iter().map(|m| (*m).to_owned()).collect();
    }
    println!(
        "| mode | fps | latency median | latency p95 | process CPU | GUI CPU/frame | RSS | peak RSS |"
    );
    println!("|---|---|---|---|---|---|---|---|");
    for m in &modes {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--child", "--secs", &secs.to_string(), m])
            .output()
            .expect("the mode's process");
        let text = String::from_utf8_lossy(&out.stdout);
        match text.lines().find_map(|l| l.strip_prefix("RESULT ")) {
            Some(r) => println!("{r}"),
            None => println!(
                "| {m} | failed: {} |",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" / ")
            ),
        }
    }
}

fn run(mode: &str, secs: Duration) -> Result<String, String> {
    let dir = std::env::temp_dir().join(format!("buddy-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // SAFETY: before any thread of this process reads the environment
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", dir.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", dir.join("config"));
        std::env::set_var("BUDDY_CACHE_DIR", dir.join("cache"));
    }
    let f = FakeServer::start();
    let screen = BenchScreen::new(1080, 2400, if mode == "screencap" { 16 } else { 128 });
    let mut phone = Phone::new("Pixel_Bench");
    phone.bench = Some(screen.clone());
    match mode {
        "screencap" => {}
        "jpeg" => {
            phone = phone.with_companion(FakeCompanion {
                fps: 60,
                ..FakeCompanion::new()
            })
        }
        _ => return Err("not in this build".into()),
    }
    f.add_phone("BENCH1", phone);
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Adb::new(Server::new(f.addr).unwrap()), dir.clone());
    let mut frame = Frame::default();
    let until = Instant::now() + Duration::from_secs(15);
    while app
        .sessions
        .values()
        .next()
        .is_none_or(|s| s.device.is_none())
    {
        frame.run(&ctx, &mut app);
        if Instant::now() > until {
            return Err("the phone did not open".into());
        }
    }
    let key = app.selected.clone().ok_or("no phone selected")?;
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&app.jobs, &key, &dev);
    }
    let until = Instant::now() + Duration::from_secs(20);
    while !app.sessions[&key].screen.has_picture() {
        frame.run(&ctx, &mut app);
        if Instant::now() > until {
            return Err(format!(
                "no picture ({:?})",
                app.sessions[&key].screen.state
            ));
        }
    }
    let warm = Instant::now() + WARMUP;
    while Instant::now() < warm {
        frame.run(&ctx, &mut app);
    }
    let (cpu0, wall0) = (process_cpu(), Instant::now());
    let mut shown_seq = app.sessions[&key].screen.shown_seq;
    let mut shown = 0u64;
    let mut lat: Vec<f64> = Vec::new();
    let mut gui_cpu = Vec::new();
    while wall0.elapsed() < secs {
        let t = thread_cpu();
        frame.run(&ctx, &mut app);
        gui_cpu.push(thread_cpu().saturating_sub(t));
        let s = &app.sessions[&key].screen;
        if s.shown_seq != shown_seq {
            shown_seq = s.shown_seq;
            shown += 1;
            if let Some(img) = &s.shown_image
                && let Some(i) = read_index(img)
                && let Some(at) = screen.sent_at(i)
            {
                lat.push(at.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    let wall = wall0.elapsed().as_secs_f64();
    let cpu = (process_cpu() - cpu0).as_secs_f64();
    lat.sort_by(f64::total_cmp);
    gui_cpu.sort();
    let pct = |v: &[f64], p: f64| {
        if v.is_empty() {
            f64::NAN
        } else {
            v[((v.len() - 1) as f64 * p).round() as usize]
        }
    };
    let gui_mean =
        gui_cpu.iter().sum::<Duration>().as_secs_f64() * 1000.0 / gui_cpu.len().max(1) as f64;
    let (rss, peak) = memory();
    let _ = std::fs::remove_dir_all(&dir);
    Ok(format!(
        "| {mode} | {:.1} | {:.0} ms | {:.0} ms | {:.0} % | {:.2} ms | {} MiB | {} MiB |",
        shown as f64 / wall,
        pct(&lat, 0.5),
        pct(&lat, 0.95),
        cpu / wall * 100.0,
        gui_mean,
        rss / 1024,
        peak / 1024
    ))
}

/// The bench picture's number in what the view shows.
fn read_index(img: &Arc<egui::ColorImage>) -> Option<usize> {
    let (w, h) = (img.size[0] as u32, img.size[1] as u32);
    BenchScreen::read_index(w, h, |x, y| img.pixels[(y * w + x) as usize].r())
}

/// The window: frames at 60 a second, as a display asks for them.
#[derive(Default)]
struct Frame {
    last: Option<Instant>,
}

impl Frame {
    fn run(&mut self, ctx: &egui::Context, app: &mut App) {
        if let Some(l) = self.last {
            let next = l + Duration::from_micros(16_667);
            if let Some(d) = next.checked_duration_since(Instant::now()) {
                std::thread::sleep(d);
            }
        }
        self.last = Some(Instant::now());
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            max_texture_side: Some(8192),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
}

#[cfg(unix)]
fn thread_cpu() -> Duration {
    clock(libc::CLOCK_THREAD_CPUTIME_ID)
}

#[cfg(unix)]
fn process_cpu() -> Duration {
    clock(libc::CLOCK_PROCESS_CPUTIME_ID)
}

#[cfg(not(unix))]
fn thread_cpu() -> Duration {
    Duration::ZERO
}

#[cfg(not(unix))]
fn process_cpu() -> Duration {
    Duration::ZERO
}

#[cfg(unix)]
fn clock(id: libc::clockid_t) -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write into, a clock id libc defines
    if unsafe { libc::clock_gettime(id, &mut ts) } == 0 {
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    } else {
        Duration::ZERO
    }
}

/// (VmRSS, VmHWM) in KiB.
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
