//! GUI frame time (the GUI thread's CPU per frame: p50/p95/p99) on every
//! tab with a big demo phone: 10k files in a folder, 1k apps, a long
//! logcat, 5k conversations and a 5k-message thread, 2k contacts.
//!
//! ```sh
//! cargo run --release --example bench_gui
//! ```

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::messages::MessagesPane;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeLog, FakeServer, Node, Phone};
use buddy_messages::{Contact, Message, Thread};

#[cfg(unix)]
fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec, a clock id libc defines
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// (elsewhere: wall time, which includes a busy machine's waits)
#[cfg(not(unix))]
fn thread_cpu() -> Duration {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed()
}

fn raw(scroll: f32) -> egui::RawInput {
    let mut r = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        )),
        ..Default::default()
    };
    if scroll != 0.0 {
        r.events
            .push(egui::Event::PointerMoved(egui::pos2(900.0, 400.0)));
        r.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, scroll),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        });
    }
    r
}

fn report(what: &str, mut v: Vec<f64>) {
    v.sort_by(f64::total_cmp);
    let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    println!(
        "| {what} | {:.2} | {:.2} | {:.2} | {:.2} |",
        q(0.5),
        q(0.95),
        q(0.99),
        v[v.len() - 1]
    );
}

fn frames(
    ctx: &egui::Context,
    what: &str,
    n: usize,
    scroll: f32,
    mut draw: impl FnMut(&mut egui::Ui),
) {
    let mut v = Vec::new();
    for k in 0..n + 3 {
        let c = thread_cpu();
        let mut out = ctx.run_ui(raw(if k > 2 { scroll } else { 0.0 }), |ui| draw(ui));
        out.textures_delta.clear();
        if k > 2 {
            v.push(thread_cpu().saturating_sub(c).as_secs_f64() * 1000.0);
        }
    }
    report(what, v);
}

fn main() {
    let dir = std::env::temp_dir().join(format!("buddy-bench-gui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: before any other thread reads the environment
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", dir.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", dir.join("config"));
        std::env::set_var("BUDDY_CACHE_DIR", dir.join("cache"));
    }
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_Big");
    for i in 0..10_000 {
        p.files.insert(
            format!("/sdcard/Download/file-{i:05}.jpg").into_bytes(),
            Node::file(b"x"),
        );
    }
    p.log = (0..20_000)
        .map(|i| FakeLog {
            prio: [2u8, 3, 4, 5, 6][i % 5],
            tag: format!("Tag{}", i % 40),
            msg: format!("line {i} of the log, with some text to lay out"),
            pid: 1000 + (i % 200) as i32,
        })
        .collect();
    f.add_phone("BIG1", p);
    let ctx = egui::Context::default();
    axross_android_buddy::fonts::install(&ctx);
    let t0 = Instant::now();
    let mut app = App::with_settings(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        dir.clone(),
        Default::default(),
    );
    let new_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let until = |app: &mut App, what: &str, done: &dyn Fn(&App) -> bool| {
        let t = Instant::now();
        while !done(app) {
            assert!(
                t.elapsed() < Duration::from_secs(30),
                "not within 30 s: {what}"
            );
            let mut out = ctx.run_ui(raw(0.0), |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    until(&mut app, "device list", &|a| !a.sessions.is_empty());
    let list_ms = t0.elapsed().as_secs_f64() * 1000.0;
    until(&mut app, "opened", &|a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("| measure | value |\n|---|---|");
    println!("| App::new | {new_ms:.1} ms |");
    println!("| to the device listed | {list_ms:.0} ms |");
    println!("| to the phone opened | {open_ms:.0} ms |");
    println!(
        "\n| frame CPU on the GUI thread, ms | p50 | p95 | p99 | max |\n|---|---|---|---|---|"
    );
    let key = app.selected.clone().unwrap();
    macro_rules! tab {
        ($t:expr, $what:expr, $scroll:expr) => {{
            app.sessions.get_mut(&key).unwrap().tab = $t;
            frames(&ctx, $what, 60, $scroll, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
        }};
    }
    for t in [
        Tab::Screen,
        Tab::Messages,
        Tab::Companion,
        Tab::Network,
        Tab::Modem,
        Tab::Certs,
        Tab::Shell,
        Tab::Health,
        Tab::Info,
        Tab::Tools,
        Tab::Boot,
        Tab::Backup,
    ] {
        tab!(t, &format!("{t:?} (idle)"), 0.0);
    }
    // Apps: 1,000
    app.sessions.get_mut(&key).unwrap().tab = Tab::Apps;
    until(&mut app, "apps", &|a| {
        !a.sessions[a.selected.as_ref().unwrap()]
            .apps
            .list
            .is_empty()
    });
    {
        let s = app.sessions.get_mut(&key).unwrap();
        let first = s.apps.list[0].clone();
        s.apps.list = (0..1000)
            .map(|i| {
                let mut pk = first.clone();
                pk.name = format!("org.example.app{i:05}");
                pk.version_code = Some(i as u64);
                pk.system = i % 4 == 0;
                pk.disabled = i % 9 == 0;
                pk
            })
            .collect();
    }
    tab!(Tab::Apps, "Apps 1k (idle)", 0.0);
    tab!(Tab::Apps, "Apps 1k (scrolling)", -600.0);
    // Files: 10,000
    {
        let jobs = app.jobs.clone();
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Files;
        let dev = s.device.clone().unwrap();
        s.files
            .open_phone_folder(&jobs, &key, &dev, b"/sdcard/Download");
    }
    let t = Instant::now();
    until(&mut app, "folder", &|a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .files
            .remote
            .items
            .len()
            >= 10_000
    });
    println!(
        "| (10k-folder open to listed: {:.0} ms) | | | | |",
        t.elapsed().as_secs_f64() * 1000.0
    );
    tab!(Tab::Files, "Files 10k (idle)", 0.0);
    tab!(Tab::Files, "Files 10k (scrolling)", -600.0);
    // Logcat
    app.sessions.get_mut(&key).unwrap().tab = Tab::Logcat;
    let t = Instant::now();
    let mut v = Vec::new();
    while t.elapsed() < Duration::from_secs(4) {
        let c = thread_cpu();
        let mut out = ctx.run_ui(raw(0.0), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        v.push(thread_cpu().saturating_sub(c).as_secs_f64() * 1000.0);
        std::thread::sleep(Duration::from_millis(16));
    }
    report("Logcat taking in 20k lines", v);
    tab!(Tab::Logcat, "Logcat 20k (idle)", 0.0);
    tab!(Tab::Logcat, "Logcat 20k (scrolling)", 600.0);
    // Messages panes
    let mut m = MessagesPane::default();
    m.connected = true;
    m.threads = (0..5000u64)
        .map(|i| Thread {
            id: i + 1,
            date: 1_764_150_000_000 - i * 60_000,
            unread: i % 3,
            snippet: format!("Message number {i}, about the trip and the weather"),
            title: format!("Person {i}"),
            addresses: vec![format!("+1555{i:07}")],
        })
        .collect();
    frames(
        &ctx,
        "Messages: 5k conversations (scrolling)",
        40,
        -400.0,
        |ui| m.threads_view(ui),
    );
    m.selected = Some(1);
    m.messages = (0..5000u64)
        .map(|i| Message {
            kind: "sms".into(),
            id: i + 1,
            date: 1_764_000_000_000 + i * 600_000,
            folder: if i % 3 == 0 { "sent" } else { "inbox" }.into(),
            address: "+15550000001".into(),
            body: format!(
                "A message, number {i}: {}",
                "and some more words ".repeat((i % 7) as usize)
            ),
            status: String::new(),
            attachments: vec![],
            thread_id: 1,
            part_ids: vec![],
        })
        .collect();
    frames(
        &ctx,
        "Messages: 5k-message thread (scrolling)",
        40,
        400.0,
        |ui| m.threads_view(ui),
    );
    m.contacts = (0..2000u64)
        .map(|i| Contact {
            id: i + 1,
            name: format!("Person {i}"),
            starred: false,
            numbers: vec![(format!("+1555{i:07}"), String::new(), "mobile".into())],
        })
        .collect();
    m.search = "person".into();
    frames(
        &ctx,
        "Messages: search over 5k+2k (frames)",
        20,
        0.0,
        |ui| m.threads_view(ui),
    );
    let (rss, peak) = {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let g = |k: &str| {
            s.lines()
                .find_map(|l| l.strip_prefix(k))
                .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
                .unwrap_or(0)
        };
        (g("VmRSS:"), g("VmHWM:"))
    };
    println!(
        "\n| memory with the big phone open | {} MiB, peak {} MiB |",
        rss / 1024,
        peak / 1024
    );
    app.shutdown();
    f.close_streams(None);
    let _ = std::fs::remove_dir_all(&dir);
}
