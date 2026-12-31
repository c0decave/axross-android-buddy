//! H.264 that does not decode on this computer, and a fast-mode helper
//! that refuses: the view goes back to JPEG through the companion (a new
//! stream, said), the fast mode ends with the reason - each within a time
//! budget, the window never waiting (every frame under its CPU budget).
//! A binary of its own: the failing decoder is the process's one H.264
//! decoder.

mod stream_gui;

use std::sync::Arc;
use std::time::Duration;

use axross_android_buddy::link::LinkState;
use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Phone};
use stream_gui::Gui;

/// A decoder that fails every frame (OpenH264 refusing this stream).
struct Broken;

impl buddy_media::FrameDecoder for Broken {
    fn codec(&self) -> buddy_media::Codec {
        buddy_media::Codec::H264
    }

    fn decode(
        &mut self,
        _data: &[u8],
        _key: bool,
        _want: bool,
    ) -> Result<Option<buddy_media::Pic>, String> {
        Err("broken on purpose".into())
    }
}

fn broken_decoder() {
    axross_android_buddy::openh264_get::set_for_tests(Arc::new(|| {
        Ok(Box::new(Broken) as Box<dyn buddy_media::FrameDecoder>)
    }));
}

/// The fake helper's jar beside the program and its pin (the tests' own):
/// written once and left there. The tests of this binary run side by side
/// and share it - one that removed it when done took it from another
/// ("helper ... is not there").
fn fake_helper() {
    static JAR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    JAR.get_or_init(|| {
        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("fallback-jar");
        std::fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("axross-adb-mirror-0.3.1.jar");
        std::fs::write(&jar, buddy_fake::mirror::JAR).unwrap();
        // SAFETY: set once; read by the links only, which start after this
        unsafe {
            std::env::set_var("BUDDY_MIRROR_JAR", &jar);
            std::env::set_var(
                "BUDDY_MIRROR_TEST_PIN",
                buddy_fake::companion::sha256_hex(buddy_fake::mirror::JAR),
            );
        }
        jar
    });
}

/// The companion streams H.264, none of it decodes: after three key
/// frames in a row the view starts a JPEG stream (the phone asks for its
/// screen once more) and shows its pictures; the reason was said.
#[test]
fn h264_that_does_not_decode_falls_back_to_jpeg() {
    broken_decoder();
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    phone.bench = Some(BenchScreen::new(270, 600, 8));
    let id = f.add_phone(
        "BROKEN",
        phone.with_companion(FakeCompanion {
            fps: 30,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    let key = g.start(false);
    let mut said = false;
    g.until(
        Duration::from_secs(20),
        "JPEG pictures after H.264 failed",
        |a| {
            let s = &a.sessions[&key].screen;
            said |= s.detail.contains("H.264 could not be decoded here");
            s.has_picture()
                && s.link
                    .as_ref()
                    .is_some_and(|l| l.media.stats.get().codec == "JPEG")
        },
    );
    assert!(said, "the fallback was not said");
    assert_eq!(g.app.sessions[&key].screen.state, LinkState::Streaming);
    let codecs = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .codecs
        .clone();
    assert_eq!(codecs, ["h264", "jpeg"]);
    // and it stays JPEG (no H.264 again for this view)
    g.for_time(Duration::from_millis(500));
    let n = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .codecs
        .len();
    assert_eq!(n, 2);
}

/// The fast mode is H.264 only: one that does not decode ends it with the
/// reason, and the helper is removed again.
#[test]
fn the_fast_mode_ends_when_h264_does_not_decode() {
    broken_decoder();
    fake_helper();
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    phone.bench = Some(BenchScreen::new(270, 600, 8));
    let id = f.add_phone("FASTBROKEN", phone);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    g.until(Duration::from_secs(20), "the fast mode ended", |a| {
        a.sessions[&key].screen.state == LinkState::Failed
    });
    let detail = g.app.sessions[&key].screen.detail.clone();
    assert!(
        detail.contains("H.264 could not be decoded here"),
        "{detail}"
    );
    assert_eq!(f.phone(id).lock().unwrap().mirror.starts, 1);
}

/// A helper that refuses (another version) is said with its reason, after
/// its stderr lines - at once, not after a time-out.
#[test]
fn a_refusing_helper_is_said_at_once() {
    broken_decoder();
    fake_helper();
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    phone.mirror.version = "0.2.9".into();
    phone.mirror.stderr_first = 2;
    let id = f.add_phone("OLDHELPER", phone);
    let mut g = Gui::new(&f);
    let key = g.start(true);
    let t = std::time::Instant::now();
    g.until(Duration::from_secs(10), "the helper's refusal", |a| {
        a.sessions[&key].screen.state == LinkState::Failed
    });
    assert!(t.elapsed() < Duration::from_secs(8), "{:?}", t.elapsed());
    let detail = g.app.sessions[&key].screen.detail.clone();
    assert!(detail.contains("version 0.2.9"), "{detail}");
    // (no jar left behind)
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        p.commands
            .iter()
            .any(|c| c.starts_with("rm -f /data/local/tmp/axross-adb-mirror-")),
        "the jar was not removed"
    );
    drop(p);
}
