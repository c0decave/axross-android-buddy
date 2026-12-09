//! A key frame waited for is asked for again (the review of companion
//! 0.4.1, F2): a request the phone loses no longer freezes the live view
//! until the phone's safety key frame (10 s from companion 0.4.1 on).
#![cfg(unix)]

mod stream_gui;

use std::time::{Duration, Instant};

use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Phone};
use stream_gui::{Gui, fixture_decoder};

/// The H.264 stream breaks (a delta the decoder refuses: a gap), and the
/// phone loses the first key-frame request: the buddy asks again about a
/// second later, the key frame comes, the pictures go on.
#[test]
fn a_lost_key_frame_request_is_asked_again() {
    fixture_decoder();
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.broken_delta_at = Some(30);
    c.ignore_keyframes = 1;
    let mut p = Phone::new("Pixel_9").with_companion(c);
    p.bench = Some(BenchScreen::new(270, 600, 8));
    let id = f.add_phone("KEYAGAIN", p);
    let mut g = Gui::new(&f);
    let key = g.start(false);
    let requests = |f: &FakeServer| {
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .keyframe_requests
            .clone()
    };
    g.until(
        Duration::from_secs(20),
        "the first key-frame request (the gap)",
        |_| !requests(&f).is_empty(),
    );
    let shown = g.app.sessions[&key].screen.frames_shown;
    let t = Instant::now();
    g.until(Duration::from_secs(6), "the request asked again", |_| {
        requests(&f).len() >= 2
    });
    let r = requests(&f);
    let again = r[1].duration_since(r[0]);
    eprintln!("asked again after {again:?}");
    assert!(
        again >= Duration::from_millis(800) && again < Duration::from_millis(3000),
        "{again:?}"
    );
    // the key frame of the second request: the pictures go on
    g.until(Duration::from_secs(5), "pictures again", |a| {
        a.sessions[&key].screen.frames_shown > shown + 3
    });
    assert!(t.elapsed() < Duration::from_secs(8));
    // (and once it came, nothing more is asked)
    let n = requests(&f).len();
    g.for_time(Duration::from_millis(2500));
    assert_eq!(
        requests(&f).len(),
        n,
        "asked again though the key frame came"
    );
}
