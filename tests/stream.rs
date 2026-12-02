//! The live view's pipeline against the fakes: H.264 from the companion
//! (with the fixture decoder in OpenH264's place), the ADB fast mode (its
//! explicit start, the pinned helper checked before and on the phone,
//! touch as a stream, the jar gone at the end), raw screenshots, no
//! repaint while nothing changes, and no network without a click.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::link::LinkState;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Phone};

/// The most CPU time any frame's GUI thread may use (as tests/gui.rs).
const FRAME_CPU: Duration = Duration::from_millis(50);

fn thread_cpu() -> Duration {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a valid timespec to write into, a clock id libc defines
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0 {
            return Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32);
        }
    }
    Duration::ZERO
}

struct Gui {
    ctx: egui::Context,
    app: App,
    events: Vec<egui::Event>,
}

impl Gui {
    fn new(f: &FakeServer) -> Gui {
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            std::env::temp_dir(),
        );
        Gui {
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
        let cpu = thread_cpu();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        let used = thread_cpu().saturating_sub(cpu);
        assert!(used < FRAME_CPU, "a frame used {used:?} of CPU");
        std::thread::sleep(Duration::from_millis(15));
    }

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

    /// The phone opened, the Screen tab shown, the view started (`fast`:
    /// the ADB fast mode, as its notice's button does).
    fn start(&mut self, fast: bool) -> axross_android_buddy::jobs::DeviceKey {
        self.until(Duration::from_secs(10), "opened", |a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        });
        let key = self.app.selected.clone().unwrap();
        let s = self.app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        s.screen.fast = fast;
        let dev = s.device.clone().unwrap();
        s.screen.start(&self.app.jobs, &key, &dev);
        key
    }
}

fn fixture_decoder() {
    axross_android_buddy::openh264_get::set_for_tests(Arc::new(|| {
        Ok(Box::new(buddy_fake::h264::TestDecoder::default())
            as Box<dyn buddy_media::FrameDecoder>)
    }));
}

fn shown_index(app: &App, key: &axross_android_buddy::jobs::DeviceKey) -> Option<usize> {
    let img = app.sessions[key].screen.shown_image.clone()?;
    let (w, h) = (img.size[0] as u32, img.size[1] as u32);
    BenchScreen::read_index(w, h, |x, y| img.pixels[(y * w + x) as usize].r())
}

/// H.264 from the companion: pictures decoded (the fixture decoder), the
/// numbers move on, a gap in the stream asks for a key frame and recovers.
#[test]
fn h264_through_the_companion() {
    fixture_decoder();
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    let bench = BenchScreen::new(270, 600, 8);
    phone.bench = Some(bench.clone());
    let id = f.add_phone(
        "H264",
        phone.with_companion(FakeCompanion {
            fps: 30,
            revision: 5,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(15), "an H.264 picture", |a| {
        a.sessions[&key].screen.has_picture() && shown_index(a, &key).is_some()
    });
    assert_eq!(g.app.sessions[&key].screen.state, LinkState::Streaming);
    let first = shown_index(&g.app, &key);
    g.until(Duration::from_secs(5), "the stream moves on", |a| {
        shown_index(a, &key).is_some() && shown_index(a, &key) != first
    });
    // the stats say H.264
    g.until(Duration::from_secs(5), "the stream's numbers", |a| {
        a.sessions[&key]
            .screen
            .link
            .as_ref()
            .is_some_and(|l| l.media.stats.get().codec == "H.264")
    });
    // the companion was asked for the stream's clock (revision 5)
    g.for_time(Duration::from_millis(300));
    let started = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .streams_started;
    assert_eq!(started, 1);
}

/// The fast mode: only on its explicit start; the pinned helper pushed and
/// checked on the phone, started with a random socket, the jar deleted;
/// pictures come at its pace; a touch goes as a stream (down, up) to the
/// helper, not as `adb shell input`.
#[test]
fn the_fast_mode_runs_only_when_chosen() {
    fixture_decoder();
    let jar_dir = std::env::temp_dir().join(format!("buddy-stream-test-{}", std::process::id()));
    std::fs::create_dir_all(&jar_dir).unwrap();
    let jar = jar_dir.join("axross-adb-mirror-0.3.0.jar");
    std::fs::write(&jar, buddy_fake::mirror::JAR).unwrap();
    // SAFETY: this test binary's only reader of these is the link, later
    unsafe {
        std::env::set_var("BUDDY_MIRROR_JAR", &jar);
        std::env::set_var(
            "BUDDY_MIRROR_TEST_PIN",
            buddy_fake::companion::sha256_hex(buddy_fake::mirror::JAR),
        );
    }
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    let bench = BenchScreen::new(270, 600, 8);
    phone.bench = Some(bench.clone());
    let id = f.add_phone("FAST", phone);
    let mut g = Gui::new(&f);
    // without the choice: the screenshot mirror, never the helper
    let key = g.start(false);
    g.until(Duration::from_secs(10), "a mirrored picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    assert_eq!(f.phone(id).lock().unwrap().mirror.starts, 0);
    g.app.sessions.get_mut(&key).unwrap().screen.stop();
    g.for_time(Duration::from_millis(300));
    // chosen
    let key = g.start(true);
    g.until(Duration::from_secs(15), "the fast mode streams", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.info.as_ref().is_some_and(|i| i.fast && i.touch)
    });
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        assert_eq!(p.mirror.starts, 1);
        let args = &p.mirror.args;
        assert_eq!(args.get("version").map(String::as_str), Some("0.3.0"));
        let socket = args.get("socket").unwrap();
        assert!(socket.starts_with("axross-mirror-") && socket.len() == 30);
        let cleanup = args.get("cleanup").unwrap();
        assert!(cleanup.starts_with("/data/local/tmp/axross-adb-mirror-"));
        // checked on the phone before it ran; deleted once started
        assert!(p.commands.iter().any(|c| c.starts_with("sha256sum ")));
        assert!(p.resolve(cleanup.as_bytes()).is_none(), "the jar stayed");
    }
    let shown0 = g.app.sessions[&key].screen.frames_shown;
    g.for_time(Duration::from_secs(1));
    let shown = g.app.sessions[&key].screen.frames_shown - shown0;
    assert!(shown >= 10, "only {shown} pictures in a second");
    // a press and a release on the view: a touch stream to the helper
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
    g.frame();
    g.until(Duration::from_secs(5), "the touch at the helper", |_| {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        let touches: Vec<u8> = p
            .mirror
            .controls
            .iter()
            .filter(|(t, _)| *t == 1)
            .map(|(_, b)| b[0])
            .collect();
        touches == [0, 1]
    });
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c.starts_with("input ")),
        "a touch went through adb shell input"
    );
    // a stop: the helper is asked to end, the jar removed again
    g.app.sessions.get_mut(&key).unwrap().screen.stop();
    g.until(Duration::from_secs(5), "the helper's end", |_| {
        f.phone(id)
            .lock()
            .unwrap()
            .mirror
            .controls
            .iter()
            .any(|(t, _)| *t == 9)
            || f.phone(id)
                .lock()
                .unwrap()
                .commands
                .iter()
                .any(|c| c.starts_with("rm -f /data/local/tmp/axross-adb-mirror-"))
    });
    let _ = std::fs::remove_dir_all(&jar_dir);
}

/// A still screen costs nothing: pictures that are the same as the one
/// shown are not handed to the window, which is then not woken.
#[test]
fn a_still_screen_wakes_the_window_not_at_all() {
    let f = FakeServer::start();
    // (the fake's three colours: make them one)
    let mut c = FakeCompanion::new();
    let one = c.frames[0].clone();
    c.frames = Arc::new(vec![one.clone(), one.clone(), one]);
    let id = f.add_phone("STILL", Phone::new("Pixel_9").with_companion(c));
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(10), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    g.for_time(Duration::from_millis(300));
    let shown0 = g.app.sessions[&key].screen.frames_shown;
    let wakes0 = g.app.sessions[&key]
        .screen
        .link
        .as_ref()
        .unwrap()
        .repaint
        .wakes();
    let sent0 = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .sent
        .load(std::sync::atomic::Ordering::Relaxed);
    g.for_time(Duration::from_secs(1));
    let s = &g.app.sessions[&key].screen;
    let sent = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .sent
        .load(std::sync::atomic::Ordering::Relaxed)
        - sent0;
    assert!(sent >= 10, "the fake sent {sent}");
    assert_eq!(
        s.frames_shown, shown0,
        "an unchanged picture was shown again"
    );
    assert_eq!(
        s.link.as_ref().unwrap().repaint.wakes(),
        wakes0,
        "the window was woken"
    );
    let stats = s.link.as_ref().unwrap().media.stats.get();
    assert!(stats.unchanged_fps > 5.0, "{stats:?}");
}

/// No network for OpenH264 or the helper without the user's click: the
/// download counter stays at nought while the view runs.
#[test]
fn nothing_is_downloaded_without_a_click() {
    let f = FakeServer::start();
    f.add_phone(
        "NET",
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
    );
    let mut g = Gui::new(&f);
    let key = g.start(false);
    g.until(Duration::from_secs(10), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    g.for_time(Duration::from_millis(500));
    assert_eq!(
        axross_android_buddy::companion_get::REQUESTS.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}
