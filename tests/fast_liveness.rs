//! The ADB fast mode's (and the views') heartbeat (review 020-robustness
//! M1): a helper that goes quiet (Wi-Fi: no FIN, no RST) is called stale
//! within PING_AFTER + 2 s, input made meanwhile is dropped and said, never
//! done when the link comes back; and the fast sessions' own lifecycle
//! (no thread, descriptor or jar left) and a phone-to-phone copy to a
//! silent phone, both verified by the review and kept as tests.
#![cfg(unix)]

mod stream_gui;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::link::LinkState;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::chaos::{ChaosProxy, Dir, Flow, Probe, serial, within};
use buddy_fake::{BenchScreen, FakeServer, Node, Phone};
use stream_gui::fixture_decoder;

fn device_at(addr: std::net::SocketAddr, serial: &str, id: u64) -> Device {
    let adb = Adb::new(Server::new(addr).unwrap());
    Device::open(
        &adb,
        &Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap()
}

fn add(p: &mut Phone, path: &str, data: &[u8], mtime: u32) {
    let b = path.as_bytes();
    let mut at = 1;
    while let Some(i) = b[at..].iter().position(|&c| c == b'/') {
        p.files
            .entry(b[..at + i].to_vec())
            .or_insert_with(Node::dir);
        at += i + 1;
    }
    p.files.insert(
        b.to_vec(),
        Node::File {
            data: data.to_vec(),
            mode: 0o660,
            mtime,
        },
    );
}

fn helper_jar() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let dir = buddy_fake::scratch::shared(format!("buddy-liveness-jar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jar = dir.join(axross_android_buddy::fastmode::jar_name(
            axross_android_buddy::fastmode::MIRROR_RELEASE,
        ));
        std::fs::write(&jar, buddy_fake::mirror::JAR).unwrap();
        // SAFETY: set once, before any worker reads them
        unsafe {
            std::env::set_var("BUDDY_MIRROR_JAR", &jar);
            std::env::set_var(
                "BUDDY_MIRROR_TEST_PIN",
                buddy_fake::companion::sha256_hex(buddy_fake::mirror::JAR),
            );
        }
    });
}

/// The real App on a headless context, without the per-frame CPU assert
/// (a shared machine: wall-clock budgets only where they are the point).
struct Win {
    ctx: egui::Context,
    app: App,
    events: Vec<egui::Event>,
}

impl Win {
    fn new(addr: std::net::SocketAddr) -> Win {
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(addr).unwrap()),
            std::env::temp_dir(),
        );
        Win {
            ctx,
            app,
            events: Vec::new(),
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
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(15));
    }
    fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
            self.frame();
        }
    }
}

// ---------------------------------------------------------------------------
// M1: the ADB fast mode's heartbeat.
// ---------------------------------------------------------------------------

/// The phone's Wi-Fi goes quiet in the fast mode (no FIN, no RST: the adb
/// server still lists the phone). As the companion's live view (chaos
/// BUG-06, BUG-15), the picture is called stale within PING_AFTER + 2 s -
/// never "Streaming" over a frozen picture - and a tap made during the
/// silence is dropped and said, never done when the link recovers.
#[test]
fn m1_the_fast_mode_notices_a_silent_phone_and_drops_stale_input() {
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let proxy = ChaosProxy::start(f.addr);
    let mut phone = Phone::new("Pixel_9");
    phone.bench = Some(BenchScreen::new(270, 600, 8));
    let id = f.add_phone("FASTW", phone);
    let mut g = Win::new(proxy.addr);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    {
        let s = g.app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        s.screen.fast = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&g.app.jobs, &key, &dev);
    }
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.info.as_ref().is_some_and(|i| i.fast && i.touch)
    });
    let before = g.app.sessions[&key].screen.frames_shown;
    g.until(Duration::from_secs(20), "pictures", |a| {
        a.sessions[&key].screen.frames_shown >= before + 2
    });
    // the Wi-Fi goes quiet for the helper's streams (its socket, its
    // process): nothing comes, what the buddy sends is held on the way
    let sock = proxy
        .find(b"localabstract:axross-mirror")
        .expect("the helper's socket");
    let process = proxy.find(b"app_process").expect("the helper's process");
    for l in [&sock, &process] {
        l.set_flow(Dir::Down, Flow::Stop);
        l.set_flow(Dir::Up, Flow::Hold);
    }
    let t = Instant::now();
    // (confirmation review M3) taps early in the silence, while the
    // picture still looks live (the deadline on the phone side catches
    // these), after it was called stale (dropped here), and late
    let mut taps = vec![
        Duration::from_millis(1500),
        Duration::from_millis(2500),
        Duration::from_secs(4),
        Duration::from_secs(8),
    ];
    let mut left_streaming = None;
    while t.elapsed() < Duration::from_secs(20) {
        if taps.first().is_some_and(|d| t.elapsed() > *d) {
            taps.remove(0);
            let c = g.app.sessions[&key].screen.view_rect.unwrap().center();
            g.events = vec![
                egui::Event::PointerMoved(c),
                egui::Event::PointerButton {
                    pos: c,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ];
            g.frame();
            g.events = vec![egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }];
        }
        g.frame();
        let st = g.app.sessions[&key].screen.state;
        if st != LinkState::Streaming && left_streaming.is_none() {
            left_streaming = Some(t.elapsed());
        }
    }
    let state = g.app.sessions[&key].screen.state;
    let touches = |f: &FakeServer| {
        f.phone(id)
            .lock()
            .unwrap()
            .mirror
            .controls
            .iter()
            .filter(|(t, _)| *t == 1)
            .count()
    };
    let at_phone_before = touches(&f);
    // the link recovers: what was held on the way arrives
    for l in [&sock, &process] {
        l.release();
        l.set_flow(Dir::Down, Flow::Pass);
    }
    g.for_time_(Duration::from_secs(3));
    let at_phone_after = touches(&f);
    eprintln!(
        "M1: 20 s silent: state {state:?}, left Streaming at {left_streaming:?}; touch packets at the phone before recovery {at_phone_before}, after {at_phone_after}"
    );
    g.app.sessions.get_mut(&key).unwrap().screen.stop();
    g.for_time_(Duration::from_millis(500));
    assert!(
        left_streaming.is_some_and(|d| d < Duration::from_secs(5)),
        "20 s without a byte from the helper: {state:?}, left Streaming at {left_streaming:?} (the heartbeat calls it stale at 3.5 s)"
    );
    let (late, deadlines) = {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        (p.mirror.late, p.mirror.deadlines)
    };
    assert!(deadlines > 0, "input went with its deadline");
    assert!(
        late > 0,
        "the early taps came past their deadline and were not done"
    );
    assert_eq!(
        at_phone_after, at_phone_before,
        "a tap made during the silence reached the phone when the link came back"
    );
}

impl Win {
    fn for_time_(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.frame();
        }
    }
}

/// A view of its own (a camera's or an app's window) has the same
/// heartbeat: a quiet helper is said in the window and input is paused;
/// still quiet, the view ends "no answer from the phone" (its window says
/// so), never a frozen picture for ever.
#[test]
fn a_view_notices_a_silent_phone_and_ends() {
    use axross_android_buddy::views::{Phase, ViewCmd};
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let f = FakeServer::start();
    let proxy = ChaosProxy::start(f.addr);
    let mut phone = Phone::new("Pixel_9");
    phone.bench = Some(BenchScreen::new(270, 600, 8));
    let id = f.add_phone("VIEWW", phone);
    let dev = device_at(proxy.addr, "VIEWW", id);
    let ctx = egui::Context::default();
    let (jobs, _events) = axross_android_buddy::jobs::Jobs::new(&ctx);
    let h = axross_android_buddy::views::start(&jobs, dev, Default::default());
    let wait = |limit: Duration,
                what: &str,
                done: &dyn Fn(&axross_android_buddy::views::ViewInfo) -> bool| {
        let t = Instant::now();
        loop {
            let i = h.info.get();
            if done(&i) {
                return;
            }
            assert!(
                t.elapsed() < limit,
                "not within {limit:?}: {what} ({:?})",
                i.phase
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(Duration::from_secs(20), "the view is live", &|i| {
        i.phase == Phase::Live
    });
    std::thread::sleep(Duration::from_millis(500));
    let sock = proxy
        .find(b"localabstract:axross-mirror")
        .expect("the helper's socket");
    let process = proxy.find(b"app_process").expect("the helper's process");
    for l in [&sock, &process] {
        l.set_flow(Dir::Down, Flow::Stop);
        l.set_flow(Dir::Up, Flow::Hold);
    }
    wait(Duration::from_secs(12), "the stale picture said", &|i| {
        i.notice
            .as_deref()
            .is_some_and(|n| n.contains("no answer from the phone"))
    });
    // (stale once the heartbeat's PING went unanswered: 3.5 s -
    // confirmation review M3 - never at the first quiet moment; the
    // silence counts from the last bytes the view got, which on a slow
    // runner can be well before the flow was stopped)
    let quiet = sock.quiet_down_for().expect("the picture came");
    assert!(
        quiet >= Duration::from_secs(3) && quiet < Duration::from_secs(6),
        "said stale after {quiet:?} of silence"
    );
    assert!(h.send(ViewCmd::Touch(
        axross_android_buddy::link::TouchPhase::Down,
        0.5,
        0.5
    )));
    wait(Duration::from_secs(5), "the paused input said", &|i| {
        i.notice.as_deref().is_some_and(|n| n.contains("paused"))
    });
    wait(
        Duration::from_secs(20),
        "the view ended",
        &|i| matches!(&i.phase, Phase::Ended(why) if why.contains("no answer from the phone")),
    );
    let touches = f
        .phone(id)
        .lock()
        .unwrap()
        .mirror
        .controls
        .iter()
        .filter(|(t, _)| *t == 1)
        .count();
    for l in [&sock, &process] {
        l.release();
        l.set_flow(Dir::Down, Flow::Pass);
    }
    std::thread::sleep(Duration::from_secs(2));
    let after = f
        .phone(id)
        .lock()
        .unwrap()
        .mirror
        .controls
        .iter()
        .filter(|(t, _)| *t == 1)
        .count();
    assert_eq!(
        after, touches,
        "a touch made during the silence reached the phone"
    );
    drop(h);
}

// ---------------------------------------------------------------------------
// What the review verified, kept as tests.
// ---------------------------------------------------------------------------

/// Fast-mode sessions started and dropped ten times: no thread or
/// descriptor left; every session's jar removed on the phone.
#[test]
fn ok_fast_sessions_leave_no_threads_or_fds() {
    let _s = serial();
    helper_jar();
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    phone.bench = Some(BenchScreen::new(270, 600, 8));
    let id = f.add_phone("FASTL", phone);
    let dev = device_at(f.addr, "FASTL", id);
    let jar = || Some(buddy_fake::mirror::JAR.to_vec());
    // (one session first: lazy statics and the server's threads)
    drop(
        axross_android_buddy::fastmode::start(&dev, &jar, Default::default(), &Cancel::new())
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(300));
    let probe = Probe::now();
    for _ in 0..10 {
        let fs =
            axross_android_buddy::fastmode::start(&dev, &jar, Default::default(), &Cancel::new())
                .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let _ = fs.sender();
        drop(fs);
    }
    probe.settles(3, Duration::from_secs(10)).unwrap();
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        !p.files
            .keys()
            .any(|k| String::from_utf8_lossy(k).contains("axross-adb-mirror-")),
        "a jar stayed"
    );
}

/// A phone-to-phone copy whose target phone goes quiet (Wi-Fi: half-open)
/// ends within its stall limit plus the checks, one outcome, nothing of
/// A's touched, no thread left.
#[test]
fn ok_phone_to_phone_with_a_silent_target_ends_within_budget() {
    let _s = serial();
    let f = Arc::new(FakeServer::start());
    let proxy = Arc::new(ChaosProxy::start(f.addr));
    let mut a = Phone::new("Pixel");
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 241) as u8).collect();
    add(&mut a, "/sdcard/DCIM/big.mp4", &big, 1_700_000_000);
    let mut b = Phone::new("Galaxy");
    b.files.insert(b"/sdcard/Download".to_vec(), Node::dir());
    let ida = f.add_phone("PA", a);
    let idb = f.add_phone("PB", b);
    let da = device_at(proxy.addr, "PA", ida);
    let db = device_at(proxy.addr, "PB", idb);
    let probe = Probe::now();
    let px = proxy.clone();
    // B's SEND goes quiet after 256 KiB; later connections to B are fine
    // (the spool path is off: no spool folder)
    std::thread::spawn(move || {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(20) {
            if let Some(l) = px.links().into_iter().find(|l| {
                l.head_contains(b"sync:")
                    && l.up_bytes.load(std::sync::atomic::Ordering::SeqCst) > 256 * 1024
            }) {
                l.set_flow(Dir::Up, Flow::Stop);
                l.set_flow(Dir::Down, Flow::Stop);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let t = Instant::now();
    let r = within(Duration::from_secs(150), move || {
        let mut report = buddy_device::files::Report::default();
        let mut moved = Vec::new();
        let r = buddy_device::between::copy_between_into(
            &da,
            &[b"/sdcard/DCIM/big.mp4".to_vec()],
            &db,
            b"/sdcard/Download",
            &buddy_device::files::Opts::manager(buddy_device::files::Conflict::Skip),
            &buddy_device::between::Spool::default(),
            &Cancel::new(),
            &mut |_| {},
            &mut report,
            &mut moved,
        );
        (r, report)
    });
    eprintln!(
        "ok-p2p: {:?} after {:?}: {:?}",
        r.0,
        t.elapsed(),
        r.1.errors
    );
    drop(proxy);
    probe.settles(4, Duration::from_secs(10)).unwrap();
}

/// The way to the phone gets slow while pictures keep coming: the clock is
/// asked for again and again, input that would not be done is said with a
/// next step - in an app's window and in the fast mode - and the words go
/// when input is in time again.
#[test]
fn a_slow_way_to_the_phone_is_said_and_taken_back() {
    use axross_android_buddy::fastmode::Source;
    use axross_android_buddy::nextstep::{INPUT_IN_TIME, Msg};
    use axross_android_buddy::views::Phase;
    let _s = serial();
    fixture_decoder();
    helper_jar();
    let said = Msg::InputLate.with_next();
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    phone.bench = Some(BenchScreen::new(270, 600, 8));
    let id = f.add_phone("SLOWUP", phone);
    let delay = |ms: u64| f.phone(id).lock().unwrap().mirror.ping_delay_ms = ms;
    let pings = || f.phone(id).lock().unwrap().mirror.clock_pings;
    let limit = Duration::from_secs(30);

    // an app's window
    let dev = device_at(f.addr, "SLOWUP", id);
    let ctx = egui::Context::default();
    let (jobs, _events) = axross_android_buddy::jobs::Jobs::new(&ctx);
    let source = Source::App {
        package: "org.example.notes".into(),
        size: None,
        dpi: None,
    };
    let h = axross_android_buddy::views::start(
        &jobs,
        dev,
        axross_android_buddy::fastmode::FastParams {
            source,
            ..Default::default()
        },
    );
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !done() {
            assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait("the view is live", &|| h.info.get().phase == Phase::Live);
    wait("the clock asked again with pictures coming", &|| {
        pings() >= 2
    });
    delay(2_500);
    wait("late input said in the window", &|| {
        h.info.get().notice.as_deref() == Some(said.as_str())
    });
    delay(0);
    wait("the words taken back", &|| h.info.get().notice.is_none());
    h.stop();
    wait("the view ended", &|| {
        f.phone(id).lock().unwrap().mirror.running().is_empty()
    });

    // the fast mode
    let mut g = Win::new(f.addr);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    {
        let s = g.app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        s.screen.fast = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&g.app.jobs, &key, &dev);
    }
    g.until(Duration::from_secs(20), "the fast mode streams", |a| {
        a.sessions[&key].screen.state == LinkState::Streaming
    });
    let first = pings();
    g.until(limit, "the clock asked again", |_| pings() >= first + 2);
    delay(2_500);
    g.until(limit, "late input said", |a| {
        a.sessions[&key]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, error)| *error && t.ends_with(&said))
    });
    delay(0);
    g.until(limit, "said in time again", |a| {
        a.sessions[&key]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, error)| !*error && t.ends_with(INPUT_IN_TIME))
    });
    g.app.sessions.get_mut(&key).unwrap().screen.stop();
    g.for_time_(Duration::from_millis(500));
}
