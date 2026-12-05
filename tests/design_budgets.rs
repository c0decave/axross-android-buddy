//! The design's time budgets (IMPLEMENTATION-PLAN.md, "Time budgets"): the
//! GUI never blocks, and long lists stay within a frame. 5,000
//! conversations and a 5,000-message thread in Messages (scrolled and
//! searched), and the Apps, Files and Logcat pages with 5,000 rows each, in
//! the real window: every frame's CPU time (the GUI thread's own - a busy
//! machine's scheduling is not the program's) within the budget, counted
//! in frames. Debug builds get a looser budget than the plan's 16 ms of a
//! release build.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::messages::MessagesPane;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeLog, FakeServer, Node, Phone};
use buddy_messages::{Contact, Message, Thread};

/// A frame's CPU on the GUI thread (debug build; the plan's 16 ms is for
/// a release build).
const FRAME_CPU: Duration = Duration::from_millis(60);
const N: usize = 5_000;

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

fn threads() -> Vec<Thread> {
    (0..N as u64)
        .map(|i| Thread {
            id: i + 1,
            date: 1_764_150_000_000 - i * 60_000,
            unread: i % 3,
            snippet: format!("Message number {i}, about the trip and the weather on Saturday"),
            title: format!("Person {i}"),
            addresses: if i % 50 == 0 {
                vec![format!("+1555{i:07}"), format!("+1666{i:07}")]
            } else {
                vec![format!("+1555{i:07}")]
            },
        })
        .collect()
}

fn messages() -> Vec<Message> {
    (0..N as u64)
        .map(|i| Message {
            kind: "sms".into(),
            id: i + 1,
            date: 1_764_000_000_000 + i * 600_000,
            folder: if i % 3 == 0 { "sent" } else { "inbox" }.into(),
            address: "+15550000001".into(),
            body: format!(
                "A message of the long thread, number {i}: {}",
                "and some more words ".repeat((i % 7) as usize)
            ),
            status: if i % 3 == 0 { "complete" } else { "" }.into(),
            attachments: vec![],
            thread_id: 1,
            part_ids: vec![],
        })
        .collect()
}

/// Every frame of `frames` within the budget; the worst returned.
fn frames(
    ctx: &egui::Context,
    what: &str,
    n: usize,
    scroll: f32,
    mut draw: impl FnMut(&mut egui::Ui),
) -> Duration {
    let mut worst = Duration::ZERO;
    for k in 0..n {
        let c = thread_cpu();
        let mut out = ctx.run_ui(raw(if k > 1 { scroll } else { 0.0 }), |ui| draw(ui));
        out.textures_delta.clear();
        let cpu = thread_cpu().saturating_sub(c);
        // (the first frames build the fonts: not counted)
        if k > 1 {
            worst = worst.max(cpu);
        }
    }
    assert!(worst < FRAME_CPU, "{what}: a frame used {worst:?} of CPU");
    worst
}

#[test]
fn five_thousand_conversations_and_a_five_thousand_message_thread_scroll_within_a_frame() {
    let ctx = egui::Context::default();
    axross_android_buddy::fonts::install(&ctx);
    let mut m = MessagesPane::default();
    m.connected = true;
    m.threads = threads();
    // the list: shown, scrolled down
    frames(&ctx, "the conversation list", 12, -400.0, |ui| {
        m.threads_view(ui)
    });
    // a long thread: open, scrolled up through it
    m.selected = Some(1);
    m.messages = messages();
    frames(&ctx, "a 5,000-message thread", 12, 400.0, |ui| {
        m.threads_view(ui)
    });
    // the search over what was read, with 5,000 contacts each with a
    // conversation (review 0.2.0 UI H1: none of them is in the "no
    // conversation yet" group, so the whole list is compared - on the
    // search's own thread): every keystroke a frame, and the frames while
    // its answer comes and once it is shown
    m.contacts = (0..N as u64)
        .map(|i| Contact {
            id: i + 1,
            name: format!("Person {i}"),
            starred: false,
            numbers: vec![(format!("+1555{i:07}"), String::new(), "mobile".into())],
        })
        .collect();
    for q in ["p", "pe", "person 49", "weather", "person"] {
        m.search = q.into();
        frames(&ctx, &format!("the search {q:?}"), 3, 0.0, |ui| {
            m.threads_view(ui)
        });
        let t = Instant::now();
        while !m.search_settled() {
            assert!(
                t.elapsed() < Duration::from_secs(30),
                "the search {q:?} never ended"
            );
            frames(
                &ctx,
                &format!("the search {q:?} on its way"),
                3,
                0.0,
                |ui| m.threads_view(ui),
            );
        }
        frames(&ctx, &format!("the search {q:?} shown"), 4, -400.0, |ui| {
            m.threads_view(ui)
        });
    }
    // privacy mode: the same list masked
    m.search.clear();
    m.privacy = true;
    frames(&ctx, "the list in privacy mode", 6, -400.0, |ui| {
        m.threads_view(ui)
    });
}

fn app_with(f: &FakeServer) -> (egui::Context, App) {
    let ctx = egui::Context::default();
    let app = App::with_settings(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        std::env::temp_dir(),
        Default::default(),
    );
    (ctx, app)
}

fn until(ctx: &egui::Context, app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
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
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The Apps, Files and Logcat pages with 5,000 rows each: every frame -
/// shown, scrolled - within the budget.
#[test]
fn apps_files_and_logcat_with_five_thousand_rows_stay_within_a_frame() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    for i in 0..N {
        p.files.insert(
            format!("/sdcard/Download/file-{i:05}.jpg").into_bytes(),
            Node::file(b"x"),
        );
    }
    p.log = (0..N)
        .map(|i| FakeLog {
            prio: [2u8, 3, 4, 5, 6][i % 5],
            tag: format!("Tag{}", i % 40),
            msg: format!("line {i} of the log, with some text to lay out"),
            pid: 1000 + (i % 200) as i32,
        })
        .collect();
    f.add_phone("BUDGET1", p);
    let (ctx, mut app) = app_with(&f);
    until(&ctx, &mut app, "opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    let key = app.selected.clone().unwrap();
    // Apps: 5,000 packages
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Apps;
    }
    until(&ctx, &mut app, "the apps listed", |a| {
        !a.sessions[a.selected.as_ref().unwrap()]
            .apps
            .list
            .is_empty()
    });
    {
        let s = app.sessions.get_mut(&key).unwrap();
        let first = s.apps.list[0].clone();
        s.apps.list = (0..N)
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
    frames(&ctx, "Apps with 5,000 packages", 12, -600.0, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    // Files: the phone's folder of 5,000 files
    {
        let jobs = app.jobs.clone();
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Files;
        let dev = s.device.clone().unwrap();
        s.files
            .open_phone_folder(&jobs, &key, &dev, b"/sdcard/Download");
    }
    until(&ctx, &mut app, "the folder listed", |a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .files
            .remote
            .items
            .len()
            >= N
    });
    frames(&ctx, "Files with 5,000 entries", 12, -600.0, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    // Logcat: 5,000 lines followed
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Logcat;
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(4) {
        frames(&ctx, "Logcat taking in 5,000 lines", 3, 0.0, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        std::thread::sleep(Duration::from_millis(20));
    }
    frames(&ctx, "Logcat with 5,000 lines, scrolled", 12, 600.0, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    app.shutdown();
    f.close_streams(None);
}
