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
        "| mode | fps | latency median | latency p95 | tap-to-photon median | process CPU | CPU per picture | GUI CPU/frame | the program's threads, CPU per picture | RSS | peak RSS | RSS without the fake's cached pictures (they are in this process) |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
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
    let screen = BenchScreen::new(
        1080,
        2400,
        match mode {
            "screencap" => 16,
            "jpeg" => 128,
            _ => 32,
        },
    );
    let mut phone = Phone::new("Pixel_Bench");
    phone.bench = Some(screen.clone());
    let companion = FakeCompanion {
        fps: 60,
        stream_extras: true,
        ..FakeCompanion::new()
    };
    let mut fast = false;
    match mode {
        "screencap" => {}
        "jpeg" => phone = phone.with_companion(companion),
        "h264" => {
            h264_fixture();
            phone = phone.with_companion(companion);
        }
        "fast" => {
            h264_fixture();
            let jar = dir.join("axross-adb-mirror.jar");
            std::fs::write(&jar, buddy_fake::mirror::JAR).map_err(|e| e.to_string())?;
            // SAFETY: before the link's threads read the environment
            unsafe { std::env::set_var("BUDDY_MIRROR_JAR", &jar) };
            axross_android_buddy::fastmode::set_bench_pin(
                axross_android_buddy::companion_get::sha256(buddy_fake::mirror::JAR),
            );
            fast = true;
        }
        _ => return Err("unknown mode".into()),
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
        s.screen.fast = fast;
        let dev = s.device.clone().unwrap();
        s.screen.start(&app.jobs, &key, &dev);
    }
    let until = Instant::now() + Duration::from_secs(20);
    while !app.sessions[&key].screen.has_picture() {
        frame.run(&ctx, &mut app);
        if Instant::now() > until {
            let s = &app.sessions[&key].screen;
            return Err(format!("no picture ({:?}: {})", s.state, s.detail));
        }
    }
    // (long enough for the fake to have made every one of its pictures)
    let warm = Instant::now()
        + if mode == "jpeg" {
            Duration::from_secs(7)
        } else {
            WARMUP
        };
    while Instant::now() < warm {
        frame.run(&ctx, &mut app);
    }
    // (the fake phone made its pictures during the warm-up: what its
    // transient buffers left in the allocator is given back, so the
    // memory shown is the stream's own working set and retention)
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: no pointers; glibc's malloc_trim only returns free memory
    unsafe {
        libc::malloc_trim(0);
    }
    let (cpu0, app0, wall0) = (process_cpu(), app_cpu(), Instant::now());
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
    let mine = app_cpu().saturating_sub(app0).as_secs_f64();
    // tap-to-photon: a press and release on the view's middle, until the
    // picture shows the touch (the bench screen marks it)
    let mut taps: Vec<f64> = Vec::new();
    for _ in 0..5 {
        screen.untouch();
        let t = Instant::now();
        while shows_touch(&app, &key) && t.elapsed() < Duration::from_secs(3) {
            frame.run(&ctx, &mut app);
        }
        let Some(rect) = app.sessions[&key].screen.view_rect else {
            break;
        };
        let c = rect.center();
        frame.events = vec![
            egui::Event::PointerMoved(c),
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ];
        let sent = Instant::now();
        frame.run(&ctx, &mut app);
        frame.events = vec![egui::Event::PointerButton {
            pos: c,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }];
        frame.run(&ctx, &mut app);
        while !shows_touch(&app, &key) && sent.elapsed() < Duration::from_secs(5) {
            frame.run(&ctx, &mut app);
        }
        if shows_touch(&app, &key) {
            taps.push(sent.elapsed().as_secs_f64() * 1000.0);
        }
    }
    taps.sort_by(f64::total_cmp);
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
    if std::env::var_os("BENCH_SMAPS").is_some() {
        smaps();
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(format!(
        "| {mode} | {:.1} | {:.0} ms | {:.0} ms | {:.0} ms | {:.0} % | {:.1} ms | {:.2} ms | {:.1} ms | {} MiB | {} MiB | {} MiB |",
        shown as f64 / wall,
        pct(&lat, 0.5),
        pct(&lat, 0.95),
        pct(&taps, 0.5),
        cpu / wall * 100.0,
        cpu * 1000.0 / shown.max(1) as f64,
        gui_mean,
        mine * 1000.0 / shown.max(1) as f64,
        rss / 1024,
        peak / 1024,
        (rss.saturating_sub(screen.cached_bytes() as u64 / 1024)) / 1024
    ))
}

/// The bench picture's number in what the view shows.
fn read_index(img: &Arc<egui::ColorImage>) -> Option<usize> {
    let (w, h) = (img.size[0] as u32, img.size[1] as u32);
    BenchScreen::read_index(w, h, |x, y| img.pixels[(y * w + x) as usize].r())
}

/// The H.264 decoder: buddy-fake's fixture decoder in OpenH264's place
/// (Cisco's binary is not here; its own decode time is not measured).
fn h264_fixture() {
    axross_android_buddy::openh264_get::set_for_tests(Arc::new(|| {
        Ok(Box::new(buddy_fake::h264::TestDecoder::default())
            as Box<dyn buddy_media::FrameDecoder>)
    }));
}

fn shows_touch(app: &App, key: &axross_android_buddy::jobs::DeviceKey) -> bool {
    app.sessions[key]
        .screen
        .shown_image
        .as_ref()
        .is_some_and(|img| {
            let (w, h) = (img.size[0] as u32, img.size[1] as u32);
            BenchScreen::read_touched(w, h, |x, y| img.pixels[(y * w + x) as usize].r())
        })
}

/// The window: frames at 60 a second, as a display asks for them.
#[derive(Default)]
struct Frame {
    last: Option<Instant>,
    events: Vec<egui::Event>,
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
            events: std::mem::take(&mut self.events),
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

/// CPU of the program's own threads (the window's, and those named
/// `buddy-...`: the decoder, the screenshot lanes), not the fake phone's,
/// from /proc (Linux; ticks of 10 ms: over seconds, not frames).
fn app_cpu() -> Duration {
    let mut ticks = 0u64;
    if let Ok(rd) = std::fs::read_dir("/proc/self/task") {
        for t in rd.flatten() {
            let p = t.path();
            let comm = std::fs::read_to_string(p.join("comm")).unwrap_or_default();
            let main = t.file_name().to_string_lossy() == std::process::id().to_string();
            if !(main || comm.starts_with("buddy")) {
                continue;
            }
            let stat = std::fs::read_to_string(p.join("stat")).unwrap_or_default();
            // (after the closing paren of the name: state is field 3)
            if let Some(rest) = stat.rsplit_once(')').map(|x| x.1) {
                let f: Vec<&str> = rest.split_whitespace().collect();
                let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                ticks += n(11) + n(12);
            }
        }
    }
    Duration::from_millis(ticks * 10)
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

/// The biggest mappings by resident size, to stderr (`BENCH_SMAPS=1`).
fn smaps() {
    let s = std::fs::read_to_string("/proc/self/smaps").unwrap_or_default();
    let mut maps: Vec<(u64, String)> = Vec::new();
    let mut cur = String::new();
    for l in s.lines() {
        if l.contains('-') && l.split_whitespace().count() >= 5 && !l.contains(':') {
            cur = l.to_owned();
        } else if let Some(v) = l.strip_prefix("Rss:") {
            let kb = v.trim().trim_end_matches(" kB").trim().parse().unwrap_or(0);
            maps.push((kb, cur.clone()));
        }
    }
    maps.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (kb, m) in maps.iter().take(14) {
        eprintln!("{kb:>8} kB  {m}");
    }
}
