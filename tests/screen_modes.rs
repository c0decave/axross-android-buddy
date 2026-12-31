//! The live view takes the fastest way available by itself - companion
//! H.264, companion JPEG, the ADB fast mode (where the user allowed it for
//! this phone), screenshots last - says which one runs with its live
//! numbers, and says why when it is the slow one, with what can be done.
//! Every case under the window's frame budget and a time budget.
//! A binary of its own: the one process-wide H.264 decoder is the fixture.
#![cfg(unix)]

mod stream_gui;

use std::time::Duration;

use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::link::{Fix, LinkState, Way};
use axross_android_buddy::ui::screen::status_line;
use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Phone};
use stream_gui::{Gui, fixture_decoder};

fn fake_helper() {
    let dir = buddy_fake::scratch::shared(format!("buddy-modes-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("axross-adb-mirror-0.3.1.jar");
    std::fs::write(&jar, buddy_fake::mirror::JAR).unwrap();
    // SAFETY: the same values in every test of this binary; read by the
    // links only
    unsafe {
        std::env::set_var("BUDDY_MIRROR_JAR", &jar);
    }
    // (the test pin works in a debug build only; this one in any)
    axross_android_buddy::fastmode::set_bench_pin(axross_android_buddy::companion_get::sha256(
        buddy_fake::mirror::JAR,
    ));
}

fn phone() -> Phone {
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    p
}

/// What the user's choices were before the view started.
#[derive(Default)]
struct Pre {
    fast_ok: bool,
    h264: Option<bool>,
    trusted: bool,
}

fn start(g: &mut Gui, pre: Pre) -> DeviceKey {
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    let s = g.app.sessions.get_mut(&key).unwrap();
    s.tab = axross_android_buddy::ui::Tab::Screen;
    s.screen.allow_unpinned = pre.trusted;
    s.screen.fast_ok = pre.fast_ok;
    if let Some(h) = pre.h264 {
        s.screen.h264 = h;
    }
    let dev = s.device.clone().unwrap();
    s.screen.start(&g.app.jobs, &key, &dev);
    key
}

fn line(g: &Gui, key: &DeviceKey) -> String {
    let s = &g.app.sessions[key].screen;
    let st = s.link.as_ref().map(|l| l.media.stats.get());
    status_line(
        s.state,
        s.mode.as_ref(),
        st.as_ref().map_or(0.0, |s| s.fps),
        st.as_ref().and_then(|s| s.latency_ms),
    )
}

fn mode_is(a: &axross_android_buddy::App, key: &DeviceKey, way: Way) -> bool {
    a.sessions[key]
        .screen
        .mode
        .as_ref()
        .is_some_and(|m| m.way == way)
}

fn helper_starts(f: &FakeServer, id: u64) -> u32 {
    f.phone(id).lock().unwrap().mirror.starts
}

/// The best way wins whatever else is allowed: the companion's H.264, and
/// the fast mode's helper is never started.
#[test]
fn the_companion_h264_is_first() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    let id = f.add_phone(
        "MODE1",
        phone().with_companion(FakeCompanion {
            fps: 30,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    let key = start(
        &mut g,
        Pre {
            fast_ok: true,
            trusted: true,
            ..Pre::default()
        },
    );
    g.until(Duration::from_secs(15), "companion H.264", |a| {
        mode_is(a, &key, Way::CompanionH264)
    });
    g.until(Duration::from_secs(10), "a measured rate", |a| {
        a.sessions[&key]
            .screen
            .link
            .as_ref()
            .is_some_and(|l| l.media.stats.get().fps > 1.0)
    });
    let t = line(&g, &key);
    assert!(t.starts_with("live \u{2013} companion H.264, "), "{t}");
    assert!(t.contains(" fps") && !t.contains("slow"), "{t}");
    assert_eq!(helper_starts(&f, id), 0);
}

/// H.264 switched off: the companion's JPEG, still "live", not slow.
#[test]
fn companion_jpeg_when_h264_is_off() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    let id = f.add_phone(
        "MODE2",
        phone().with_companion(FakeCompanion {
            fps: 30,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    let key = start(
        &mut g,
        Pre {
            fast_ok: true,
            h264: Some(false),
            trusted: true,
        },
    );
    g.until(Duration::from_secs(15), "companion JPEG", |a| {
        mode_is(a, &key, Way::CompanionJpeg) && a.sessions[&key].screen.has_picture()
    });
    let t = line(&g, &key);
    assert!(t.starts_with("live \u{2013} companion JPEG"), "{t}");
    assert!(!t.contains("slow"), "{t}");
    assert_eq!(helper_starts(&f, id), 0);
}

/// No companion, the fast mode not allowed: screenshots, said as slow, the
/// reason in the line, one click to the fast mode and one to the install -
/// and the helper is not started without the user's consent.
#[test]
fn screenshots_say_why_and_offer_the_way_out() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    let id = f.add_phone("MODE3", phone());
    let mut g = Gui::new(&f);
    let key = start(&mut g, Pre::default());
    g.until(Duration::from_secs(15), "screenshots", |a| {
        mode_is(a, &key, Way::Screenshots) && a.sessions[&key].screen.has_picture()
    });
    let t = line(&g, &key);
    assert!(t.starts_with("screenshots (slow"), "{t}");
    assert!(
        t.ends_with("because the companion app is not installed"),
        "{t}"
    );
    let m = g.app.sessions[&key].screen.mode.clone().unwrap();
    assert_eq!(m.fix, Some(Fix::InstallCompanion));
    assert!(m.can_fast);
    g.for_time(Duration::from_millis(300));
    assert_eq!(helper_starts(&f, id), 0, "no consent, no helper");
}

/// Allowed for this phone: no companion (not installed, not trusted, too
/// old) starts the fast mode by itself - "fast mode (ADB H.264)", no "slow".
#[test]
fn the_fast_mode_starts_by_itself_where_allowed() {
    fixture_decoder();
    fake_helper();
    let cases: Vec<(&str, Phone, bool, &str)> = vec![
        ("MODE4A", phone(), true, "not installed"),
        (
            "MODE4B",
            phone().with_companion(FakeCompanion::new()),
            false,
            "not a release",
        ),
        (
            "MODE4C",
            phone().with_companion(FakeCompanion {
                revision: 2,
                ..FakeCompanion::new()
            }),
            true,
            "too old",
        ),
    ];
    for (serial, p, trusted, why) in cases {
        let f = FakeServer::start();
        let id = f.add_phone(serial, p);
        let mut g = Gui::new(&f);
        let key = start(
            &mut g,
            Pre {
                fast_ok: true,
                trusted,
                ..Pre::default()
            },
        );
        let t0 = std::time::Instant::now();
        while !(mode_is(&g.app, &key, Way::FastH264) && g.app.sessions[&key].screen.has_picture()) {
            let p = &g.app.sessions[&key].screen;
            assert!(
                t0.elapsed() < Duration::from_secs(20),
                "{serial}: {:?} {:?} {:?}",
                p.state,
                p.detail,
                p.mode
            );
            g.frame();
        }
        let t = line(&g, &key);
        assert!(t.starts_with("fast mode (ADB H.264)"), "{serial}: {t}");
        assert!(!t.contains("slow"), "{serial}: {t}");
        let m = g.app.sessions[&key].screen.mode.clone().unwrap();
        assert!(m.why.contains(why), "{serial}: {}", m.why);
        assert_eq!(helper_starts(&f, id), 1, "{serial}");
    }
}

/// The phone's user said no to the companion: the fast mode is never
/// started behind that (the consent rules stay), even where it is allowed.
#[test]
fn a_no_on_the_phone_is_never_worked_around() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    let id = f.add_phone(
        "MODE5",
        phone().with_companion(FakeCompanion {
            screen: false,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    let key = start(
        &mut g,
        Pre {
            fast_ok: true,
            trusted: true,
            ..Pre::default()
        },
    );
    g.until(Duration::from_secs(15), "declined", |a| {
        a.sessions[&key].screen.state == LinkState::Declined
    });
    g.for_time(Duration::from_millis(800));
    assert_eq!(g.app.sessions[&key].screen.state, LinkState::Declined);
    assert_eq!(helper_starts(&f, id), 0);
}

/// An old companion without the live picture, no consent for the fast
/// mode: screenshots with "update the companion" as the way out.
#[test]
fn an_old_companion_is_said_with_its_fix() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    f.add_phone(
        "MODE6",
        phone().with_companion(FakeCompanion {
            revision: 2,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    let key = start(
        &mut g,
        Pre {
            trusted: true,
            ..Pre::default()
        },
    );
    g.until(Duration::from_secs(15), "screenshots", |a| {
        mode_is(a, &key, Way::Screenshots) && a.sessions[&key].screen.has_picture()
    });
    let m = g.app.sessions[&key].screen.mode.clone().unwrap();
    assert_eq!(m.fix, Some(Fix::UpdateCompanion));
    assert!(line(&g, &key).contains("because the companion is too old"));
}

/// The fast mode allowed but the helper refuses: screenshots, with both
/// reasons, no loop of retries - within a time budget.
#[test]
fn a_helper_that_refuses_ends_in_screenshots_with_the_reason() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    let mut p = phone();
    p.mirror.version = "0.2.9".into();
    let id = f.add_phone("MODE7", p);
    let mut g = Gui::new(&f);
    let key = start(
        &mut g,
        Pre {
            fast_ok: true,
            ..Pre::default()
        },
    );
    g.until(
        Duration::from_secs(40),
        "screenshots after the helper",
        |a| mode_is(a, &key, Way::Screenshots) && a.sessions[&key].screen.has_picture(),
    );
    let m = g.app.sessions[&key].screen.mode.clone().unwrap();
    assert!(m.why.contains("the fast mode"), "{}", m.why);
    assert!(
        m.why.contains("the companion app is not installed"),
        "{}",
        m.why
    );
    assert!(!m.can_fast, "it failed: not offered again as if new");
    assert!(helper_starts(&f, id) <= 3);
}

/// The consent is per phone, kept in the settings by the phone's hash only,
/// loaded again, and withdrawn.
#[test]
fn the_consent_is_per_phone_and_revocable() {
    fixture_decoder();
    let f = FakeServer::start();
    f.add_phone("MODE8", phone());
    let mut g = Gui::new(&f);
    let other = g.app.settings.consent_key("SOME-OTHER-PHONE").unwrap();
    g.app.settings.fast_consent = vec![other.clone()];
    let key = start(&mut g, Pre::default());
    let hash = g.app.settings.consent_key(&key.serial).unwrap();
    // (this phone was not allowed: only the other one)
    assert!(!g.app.sessions[&key].screen.fast_ok);
    g.app.sessions.get_mut(&key).unwrap().screen.fast_ok = true;
    g.until(Duration::from_secs(5), "saved to the settings", |a| {
        a.settings.fast_consent.contains(&hash)
    });
    assert!(g.app.settings.fast_consent.contains(&other), "kept");
    assert!(!format!("{:?}", g.app.settings.fast_consent).contains("MODE8"));
    g.app.sessions.get_mut(&key).unwrap().screen.fast_ok = false;
    g.until(Duration::from_secs(5), "withdrawn", |a| {
        !a.settings.fast_consent.contains(&hash)
    });
    assert_eq!(g.app.settings.fast_consent, vec![other]);
}

/// A new window reads the consent: this phone's session starts allowed.
#[test]
fn the_consent_is_read_back_for_the_phone() {
    fixture_decoder();
    let f = FakeServer::start();
    f.add_phone("MODE9", phone());
    let mut g = Gui::new(&f);
    let h = g.app.settings.consent_key("MODE9").unwrap();
    g.app.settings.fast_consent = vec![h];
    g.until(Duration::from_secs(10), "opened", |a| {
        !a.sessions.is_empty()
    });
    let key = g.app.selected.clone().unwrap();
    assert!(g.app.sessions[&key].screen.fast_ok);
}

/// The status text: the way, the numbers; "(slow)" only on screenshots.
#[test]
fn the_status_text_says_the_right_thing() {
    use axross_android_buddy::link::ModeInfo;
    let m = |way, why: &str| ModeInfo {
        way,
        why: why.into(),
        fix: None,
        can_fast: false,
    };
    let s = |st, mo: Option<&ModeInfo>, fps, lat| status_line(st, mo, fps, lat);
    assert_eq!(
        s(
            LinkState::Streaming,
            Some(&m(Way::CompanionH264, "")),
            58.2,
            None
        ),
        "live \u{2013} companion H.264, 58 fps"
    );
    assert_eq!(
        s(
            LinkState::Streaming,
            Some(&m(Way::CompanionJpeg, "")),
            29.6,
            Some(41.0)
        ),
        "live \u{2013} companion JPEG, 30 fps, 41 ms"
    );
    assert_eq!(
        s(
            LinkState::Streaming,
            Some(&m(Way::FastH264, "the companion app is not installed")),
            60.0,
            None
        ),
        "fast mode (ADB H.264), 60 fps"
    );
    assert_eq!(
        s(
            LinkState::Mirroring,
            Some(&m(Way::Screenshots, "the companion is too old")),
            3.0,
            None
        ),
        "screenshots (slow, 3 fps) \u{2013} because the companion is too old"
    );
    assert_eq!(
        s(
            LinkState::Mirroring,
            Some(&m(Way::Screenshots, "")),
            0.0,
            None
        ),
        "screenshots (slow)"
    );
    for st in [
        LinkState::Starting,
        LinkState::Reconnecting,
        LinkState::Declined,
    ] {
        assert!(!s(st, None, 0.0, None).contains("slow"));
    }
    assert!(
        !s(
            LinkState::Streaming,
            Some(&m(Way::CompanionH264, "")),
            f32::NAN,
            Some(f32::NAN)
        )
        .contains("NaN")
    );
}

fn screen<'a>(
    g: &'a mut Gui,
    key: &DeviceKey,
) -> &'a mut axross_android_buddy::ui::screen::ScreenPane {
    &mut g.app.sessions.get_mut(key).unwrap().screen
}

fn restart(g: &mut Gui, key: &DeviceKey) {
    screen(g, key).stop();
    g.for_time(Duration::from_millis(300));
    let s = g.app.sessions.get_mut(key).unwrap();
    let dev = s.device.clone().unwrap();
    s.screen.start(&g.app.jobs, key, &dev);
}

/// What the phone's clipboard button answers.
fn clipboard_says(g: &mut Gui, key: &DeviceKey) -> String {
    screen(g, key).notice = None;
    let into = std::env::temp_dir();
    let link = g.app.sessions[key].screen.link.as_ref().unwrap();
    assert!(link.send(axross_android_buddy::link::Cmd2::ClipboardGet(into)));
    g.until(Duration::from_secs(12), "the clipboard's answer", |a| {
        a.sessions[key].screen.notice.is_some()
    });
    screen(g, key).notice.clone().unwrap().0
}

/// The user's report of 2026-12-31: the fast mode, then the view started
/// again - it said "Use fast mode" and "Fast mode: a helper ..." at once,
/// and the clipboard only said "needs the companion". After a stop nothing
/// says the fast mode runs, and each refusal names the button that helps.
#[test]
fn the_fast_mode_ends_with_its_view_and_the_clipboard_says_what_helps() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    let id = f.add_phone("MODE9", phone().with_companion(FakeCompanion::new()));
    let mut g = Gui::new(&f);
    let key = start(
        &mut g,
        Pre {
            trusted: true,
            ..Pre::default()
        },
    );
    g.until(Duration::from_secs(15), "the companion", |a| {
        a.sessions[&key]
            .screen
            .info
            .as_ref()
            .is_some_and(|i| i.companion)
    });
    // the fast mode by hand
    screen(&mut g, &key).stop();
    screen(&mut g, &key).fast = true;
    let dev = g.app.sessions[&key].device.clone().unwrap();
    let s = g.app.sessions.get_mut(&key).unwrap();
    s.screen.start(&g.app.jobs, &key, &dev);
    g.until(Duration::from_secs(15), "the fast mode", |a| {
        mode_is(a, &key, Way::FastH264)
    });
    let t = clipboard_says(&mut g, &key);
    assert!(t.contains("Leave the fast mode"), "{t}");
    // stopped, and started without the companion: screenshots, no fast mode
    screen(&mut g, &key).use_companion = false;
    restart(&mut g, &key);
    g.until(Duration::from_secs(15), "screenshots", |a| {
        mode_is(a, &key, Way::Screenshots)
    });
    assert!(!screen(&mut g, &key).info.as_ref().is_some_and(|i| i.fast));
    let t = clipboard_says(&mut g, &key);
    assert!(t.contains("Use the companion"), "{t}");
    assert_eq!(helper_starts(&f, id), 1);
    // and with it again: the companion's session, no word of the fast mode
    screen(&mut g, &key).use_companion = true;
    restart(&mut g, &key);
    g.until(Duration::from_secs(15), "the companion again", |a| {
        a.sessions[&key]
            .screen
            .info
            .as_ref()
            .is_some_and(|i| i.companion && !i.fast)
    });
}

/// "Mirror with ADB screenshots", clicked after a no on the phone: real
/// screenshots even where the fast mode is remembered, for this one view -
/// the companion setting, saved and every phone's, stays on.
#[test]
fn screenshots_chosen_once_do_not_turn_the_companion_off() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    let id = f.add_phone(
        "MODE10",
        phone().with_companion(FakeCompanion {
            screen: false,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    g.size = egui::vec2(1200.0, 2000.0);
    let key = start(
        &mut g,
        Pre {
            trusted: true,
            fast_ok: true,
            ..Pre::default()
        },
    );
    g.until(Duration::from_secs(15), "declined", |a| {
        a.sessions[&key].screen.state == LinkState::Declined
    });
    g.click("Mirror with ADB screenshots");
    g.until(Duration::from_secs(15), "screenshots", |a| {
        mode_is(a, &key, Way::Screenshots)
    });
    assert!(screen(&mut g, &key).use_companion);
    assert_eq!(helper_starts(&f, id), 0, "screenshots, not the fast mode");
    // the way back is in the window, and leads to the companion again
    g.frame();
    assert!(g.shows("not on the phone"), "{:?}", g.texts);
    g.click("Use the companion");
    g.until(Duration::from_secs(15), "the companion asked again", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Declined && s.info.as_ref().is_some_and(|i| i.companion)
    });
    assert!(!screen(&mut g, &key).adb_once);
}

/// The fast mode that started by itself, left with its button: it does not
/// come back by itself, and nothing says it still runs.
#[test]
fn left_the_fast_mode_does_not_start_again_by_itself() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    let id = f.add_phone("MODE11", phone());
    let mut g = Gui::new(&f);
    g.size = egui::vec2(1200.0, 2000.0);
    let key = start(
        &mut g,
        Pre {
            fast_ok: true,
            ..Pre::default()
        },
    );
    g.until(Duration::from_secs(20), "the fast mode", |a| {
        mode_is(a, &key, Way::FastH264)
    });
    g.click("Leave the fast mode");
    g.until(Duration::from_secs(15), "screenshots", |a| {
        mode_is(a, &key, Way::Screenshots)
    });
    g.for_time(Duration::from_millis(400));
    assert_eq!(helper_starts(&f, id), 1);
    assert!(!screen(&mut g, &key).fast_ok);
    assert!(!g.shows("Leave the fast mode"));
    assert!(!g.shows("Fast mode: a helper"));
}

/// A companion too old for the live picture stays connected beside the
/// fast mode that takes its place: the clipboard goes through it.
#[test]
fn the_clipboard_works_beside_a_fast_mode_with_a_companion() {
    fixture_decoder();
    fake_helper();
    let f = FakeServer::start();
    f.add_phone(
        "MODE12",
        phone().with_companion(FakeCompanion {
            revision: 2,
            clipboard_optin: true,
            ..FakeCompanion::new()
        }),
    );
    let mut g = Gui::new(&f);
    let key = start(
        &mut g,
        Pre {
            fast_ok: true,
            trusted: true,
            ..Pre::default()
        },
    );
    g.until(Duration::from_secs(20), "the fast mode", |a| {
        mode_is(a, &key, Way::FastH264)
    });
    screen(&mut g, &key).notice = None;
    let link = g.app.sessions[&key].screen.link.as_ref().unwrap();
    assert!(link.send(axross_android_buddy::link::Cmd2::ClipboardSet(
        "hallo".into()
    )));
    g.until(Duration::from_secs(12), "the clipboard's answer", |a| {
        a.sessions[&key].screen.notice.is_some()
    });
    let (t, err) = screen(&mut g, &key).notice.clone().unwrap();
    assert!(!err && t.contains("set on the phone"), "{t}");
}
