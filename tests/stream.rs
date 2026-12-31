//! The live view's pipeline against the fakes: H.264 from the companion
//! (with the fixture decoder in OpenH264's place), the ADB fast mode (its
//! explicit start, the pinned helper checked before and on the phone,
//! touch as a stream, the jar gone at the end), raw screenshots, no
//! repaint while nothing changes, and no network without a click.

mod stream_gui;

use std::sync::Arc;
use std::time::Duration;

use axross_android_buddy::link::LinkState;
use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Phone};
use stream_gui::{Gui, fixture_decoder, shown_index};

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
            stream_extras: true,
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
    // the companion was asked for the stream's clock (screen.clock)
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
    let jar_dir = buddy_fake::scratch::shared(format!("buddy-stream-test-{}", std::process::id()));
    std::fs::create_dir_all(&jar_dir).unwrap();
    let jar = jar_dir.join(axross_android_buddy::fastmode::jar_name(
        axross_android_buddy::fastmode::MIRROR_RELEASE,
    ));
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
    // (three of the helper's stderr lines before its READY: adbd's exec:
    // mixes them in - passed over)
    phone.mirror.stderr_first = 3;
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
        assert_eq!(
            args.get("version").map(String::as_str),
            Some(axross_android_buddy::fastmode::MIRROR_RELEASE)
        );
        let socket = args.get("socket").unwrap();
        assert!(socket.starts_with("axross-mirror-") && socket.len() == 30);
        let cleanup = args.get("cleanup").unwrap();
        assert!(cleanup.starts_with("/data/local/tmp/axross-adb-mirror-"));
        // checked on the phone before it ran; deleted once started
        assert!(p.commands.iter().any(|c| c.starts_with("sha256sum ")));
        assert!(p.resolve(cleanup.as_bytes()).is_none(), "the jar stayed");
    }
    // (measured once its pictures flow: the bench screen's H.264 is made on
    // its first use, which takes a while on a busy machine)
    let before = g.app.sessions[&key].screen.frames_shown;
    g.until(Duration::from_secs(15), "the fast mode's pictures", |a| {
        a.sessions[&key].screen.frames_shown >= before + 2
    });
    // (that it streams steadily, in a debug build on a shared runner -
    // macOS's slowest saw 8 a second; the speed itself is the release
    // build's benchmark, examples/bench_stream.rs)
    let shown0 = g.app.sessions[&key].screen.frames_shown;
    g.for_time(Duration::from_secs(2));
    let shown = g.app.sessions[&key].screen.frames_shown - shown0;
    assert!(shown >= 12, "only {shown} pictures in two seconds");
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
    // (two seconds: a slow runner - macOS CI - got 8 pictures from the
    // fake in one; the point is that none of them wakes the window)
    g.for_time(Duration::from_secs(2));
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
    // a recording of the still screen holds it: no new picture comes
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("still-rec-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    use axross_android_buddy::link::Cmd2;
    g.app.sessions[&key]
        .screen
        .send(Cmd2::StartRecording(dir.clone(), "still".into()));
    g.until(Duration::from_secs(5), "recording", |a| {
        a.sessions[&key].screen.recording.is_some()
    });
    g.for_time(Duration::from_millis(500));
    g.app.sessions[&key].screen.send(Cmd2::StopRecording);
    g.until(Duration::from_secs(5), "the recording saved", |a| {
        a.sessions[&key]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, _)| t.contains("pictures saved"))
    });
    let avi = std::fs::read(dir.join("still.avi")).unwrap();
    assert!(avi.starts_with(b"RIFF"), "{} bytes", avi.len());
    let _ = std::fs::remove_dir_all(&dir);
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
