//! The phone's screen off while the live view runs (crate::display), against
//! the fake phone's screen-off helper (buddy-fake's tools): off by the
//! toggle or by the setting; back on when the toggle is turned off, the
//! view stops, the phone is unplugged, the program quits; the phone's own
//! power button; a helper that refuses or is the wrong version. The jar
//! pushed is checked and gone afterwards. Frames within the freeze rule's
//! budget throughout, and a kittest run that ticks the real toolbar toggle.
#![cfg(unix)]

mod common;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::screen::screen_off::Shown;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};

const FRAME_WALL: Duration = Duration::from_millis(250);

/// The tests' helper: the fake's jar beside the "program", its digest the
/// pin (a debug build's test pin).
fn helper() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = buddy_fake::scratch::shared(format!("buddy-display-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jar = dir.join(axross_android_buddy::display::jar_name(
            axross_android_buddy::display::DISPLAY_RELEASE,
        ));
        std::fs::write(&jar, buddy_fake::tools::DISPLAY_JAR).unwrap();
        let pin = axross_android_buddy::display::hex(&axross_android_buddy::companion_get::sha256(
            buddy_fake::tools::DISPLAY_JAR,
        ));
        // SAFETY: set once, before any thread of this binary reads them
        unsafe {
            std::env::set_var("BUDDY_DISPLAY_TEST_PIN", pin);
            std::env::set_var("BUDDY_DISPLAY_JAR", &jar);
        }
    });
}

struct Gui {
    ctx: egui::Context,
    app: App,
}

impl Gui {
    fn new(f: &FakeServer) -> Gui {
        helper();
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            std::env::temp_dir(),
        );
        let mut g = Gui { ctx, app };
        for _ in 0..3 {
            g.frame_any();
        }
        g
    }

    fn frame_any(&mut self) -> Duration {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let t = common::Wall::now();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        t.elapsed()
    }

    fn frame(&mut self) {
        let took = self.frame_any();
        assert!(took < FRAME_WALL, "a frame took {took:?}");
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

fn phone() -> Phone {
    Phone::new("Pixel_9").with_companion(FakeCompanion::new())
}

/// A phone opened, its live view showing a picture.
fn live(f: &FakeServer, serial: &str, p: Phone, auto: bool) -> (Gui, DeviceKey, u64) {
    let id = f.add_phone(serial, p);
    let mut g = Gui::new(f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    {
        let jobs = g.app.jobs.clone();
        let s = g.app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        s.screen.screen_off.auto = auto;
        let dev = s.device.clone().unwrap();
        s.screen.start(&jobs, &key, &dev);
    }
    g.until(Duration::from_secs(10), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    (g, key, id)
}

fn off(f: &FakeServer, id: u64) -> bool {
    f.phone(id).lock().unwrap().tools.display_off
}

fn jars_left(f: &FakeServer, id: u64) -> usize {
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .keys()
        .filter(|k| k.starts_with(b"/data/local/tmp/axross-adb-display-"))
        .count()
}

fn want(g: &mut Gui, key: &DeviceKey, on: bool) {
    g.app.sessions.get_mut(key).unwrap().screen.screen_off.want = on;
}

#[test]
fn the_toggle_turns_it_off_and_on_again() {
    let f = FakeServer::start();
    let (mut g, key, id) = live(&f, "OFF1", phone(), false);
    assert!(!off(&f, id), "off without being asked (the default is off)");
    for _ in 0..20 {
        g.frame();
    }
    assert!(!off(&f, id));
    want(&mut g, &key, true);
    g.until(Duration::from_secs(10), "the display off", |_| off(&f, id));
    g.until(Duration::from_secs(5), "shown off", |a| {
        matches!(a.sessions[&key].screen.screen_off.shown, Shown::Off { .. })
    });
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        assert_eq!(p.tools.display_starts, 1);
        // (checked on the phone before it ran)
        assert!(
            p.commands
                .iter()
                .any(|c| c.starts_with("sha256sum /data/local/tmp/axross-adb-display-"))
        );
    }
    // the helper deleted its jar
    assert_eq!(jars_left(&f, id), 0);
    // the view goes on
    let shown = g.app.sessions[&key].screen.frames_shown;
    g.until(Duration::from_secs(5), "pictures go on", |a| {
        a.sessions[&key].screen.frames_shown > shown
    });
    want(&mut g, &key, false);
    g.until(Duration::from_secs(5), "the display on", |_| !off(&f, id));
    g.until(Duration::from_secs(5), "the helper ended", |_| {
        f.phone(id).lock().unwrap().tools.display_running == 0
    });
    // and again: a new helper
    want(&mut g, &key, true);
    g.until(Duration::from_secs(10), "off again", |_| off(&f, id));
    assert_eq!(f.phone(id).lock().unwrap().tools.display_starts, 2);
    want(&mut g, &key, false);
    g.until(Duration::from_secs(5), "on again", |_| !off(&f, id));
}

#[test]
fn the_setting_turns_it_off_when_the_view_starts_and_stopping_the_view_restores() {
    let f = FakeServer::start();
    let (mut g, key, id) = live(&f, "OFF2", phone(), true);
    g.until(Duration::from_secs(10), "off by itself", |_| off(&f, id));
    // (the setting is kept)
    g.until(Duration::from_secs(3), "saved in the settings", |a| {
        a.settings.screen_off
    });
    g.app.sessions.get_mut(&key).unwrap().screen.stop();
    g.until(Duration::from_secs(5), "on with the view's end", |_| {
        !off(&f, id)
    });
    assert!(!g.app.sessions[&key].screen.screen_off.want);
    assert_eq!(f.phone(id).lock().unwrap().tools.display_running, 0);
}

/// The cable goes: the phone's side turns the display on (the helper at
/// the end of its stdin); the window never waits.
#[test]
fn unplugging_restores_the_display_on_the_phone() {
    let f = FakeServer::start();
    let (mut g, key, id) = live(&f, "OFF3", phone(), false);
    want(&mut g, &key, true);
    g.until(Duration::from_secs(10), "off", |_| off(&f, id));
    // (the phone kept: its slot goes with the cable)
    let ph = f.phone(id);
    f.unplug(id);
    g.until(Duration::from_secs(5), "restored on the phone", |_| {
        !ph.lock().unwrap().tools.display_off
    });
    assert_eq!(ph.lock().unwrap().tools.display_restores, 1);
    for _ in 0..20 {
        g.frame();
    }
    assert!(
        g.app
            .sessions
            .get(&key)
            .is_none_or(|s| !s.screen.screen_off.running())
    );
}

/// Quitting (the window gone, the runtime shut): restored.
#[test]
fn quitting_restores_the_display() {
    let f = FakeServer::start();
    let (mut g, key, id) = live(&f, "OFF4", phone(), false);
    want(&mut g, &key, true);
    g.until(Duration::from_secs(10), "off", |_| off(&f, id));
    let t = Instant::now();
    g.app.shutdown();
    drop(g);
    while off(&f, id) {
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "still off after the quit"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The phone's power button while off: Android lights it, the helper says
/// so, the toggle goes off - and the setting does not turn it off again
/// for this view.
#[test]
fn the_phones_power_button_wins() {
    let f = FakeServer::start();
    let (mut g, key, id) = live(&f, "OFF5", phone(), true);
    g.until(Duration::from_secs(10), "off", |_| off(&f, id));
    f.phone(id).lock().unwrap().tools.display_wake = true;
    g.until(Duration::from_secs(5), "the toggle off", |a| {
        !a.sessions[&key].screen.screen_off.want
    });
    let note = g.app.sessions[&key].screen.screen_off.note.clone().unwrap();
    assert!(note.0.contains("power button") && !note.1, "{note:?}");
    for _ in 0..40 {
        g.frame();
    }
    assert!(!off(&f, id));
    assert_eq!(f.phone(id).lock().unwrap().tools.display_starts, 1);
}

/// A phone that does not let the display go off, a helper of another
/// version: said, the toggle back off, the display never off.
#[test]
fn a_refusing_or_wrong_helper_is_said() {
    let f = FakeServer::start();
    let mut p = phone();
    p.tools.display_fails = Some("SecurityException".into());
    let (mut g, key, id) = live(&f, "OFF6", p, false);
    want(&mut g, &key, true);
    g.until(Duration::from_secs(10), "the failure", |a| {
        a.sessions[&key].screen.screen_off.failed.is_some()
    });
    let s = &g.app.sessions[&key].screen.screen_off;
    assert!(!s.want);
    assert!(
        s.failed.as_ref().unwrap().contains("SecurityException"),
        "{:?}",
        s.failed
    );
    assert!(!off(&f, id));
    g.until(Duration::from_secs(5), "the helper ended", |_| {
        f.phone(id).lock().unwrap().tools.display_running == 0
    });
    assert_eq!(jars_left(&f, id), 0);

    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        p.tools.display_fails = None;
        p.tools.display_version = "0.9.9".into();
    }
    want(&mut g, &key, true);
    g.until(Duration::from_secs(10), "the version said", |a| {
        a.sessions[&key]
            .screen
            .screen_off
            .failed
            .as_ref()
            .is_some_and(|f| f.contains("version 0.9.9"))
    });
    assert!(!off(&f, id));
    assert_eq!(jars_left(&f, id), 0);
}

/// Before the picture (the capture's consent may be needed on the phone's
/// own screen) and without a view, nothing goes off.
#[test]
fn never_off_without_a_running_view() {
    let f = FakeServer::start();
    let id = f.add_phone("OFF7", phone());
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = g.app.selected.clone().unwrap();
    want(&mut g, &key, true);
    for _ in 0..30 {
        g.frame();
    }
    assert!(!off(&f, id));
    assert_eq!(f.phone(id).lock().unwrap().tools.display_starts, 0);
    assert!(
        !g.app.sessions[&key].screen.screen_off.want,
        "kept without a view"
    );
}

mod kittest_ui {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    type State = Option<App>;

    fn step(h: &mut Harness<'_, State>) {
        let t = common::Wall::now();
        h.step();
        assert!(t.elapsed() < FRAME_WALL, "a frame took {:?}", t.elapsed());
        std::thread::sleep(Duration::from_millis(15));
    }

    fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
        let t = Instant::now();
        while !h.state().as_ref().is_some_and(&done) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "not within 20 s: {what}"
            );
            step(h);
        }
    }

    /// The toolbar's toggle, ticked and unticked by a click; the frames
    /// never wait for the phone (every answer of the fake slowed).
    #[test]
    fn the_toolbar_toggle() {
        helper();
        let f = FakeServer::start();
        let mut p = phone();
        p.shell_delay_ms = 40;
        let id = f.add_phone("OFFKIT", p);
        let addr = f.addr;
        let mut h = Harness::builder()
            .with_size([1300.0, 900.0])
            .allow_missing_glyphs()
            .build_ui_state(
                move |ui, app: &mut State| {
                    let app = app.get_or_insert_with(|| {
                        App::with_settings(
                            ui.ctx(),
                            Adb::new(Server::new(addr).unwrap()),
                            std::env::temp_dir(),
                            Default::default(),
                        )
                    });
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                None,
            );
        until(&mut h, "opened", |a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        });
        h.get_by_label("Screen").click();
        {
            let a = h.state_mut().as_mut().unwrap();
            let jobs = a.jobs.clone();
            let key = a.selected.clone().unwrap();
            let s = a.sessions.get_mut(&key).unwrap();
            s.screen.allow_unpinned = true;
            let dev = s.device.clone().unwrap();
            s.screen.start(&jobs, &key, &dev);
        }
        until(&mut h, "a picture", |a| {
            a.sessions.values().next().unwrap().screen.has_picture()
        });
        step(&mut h);
        assert!(
            h.query_by_label_contains("Turn the phone's screen off when the view starts")
                .is_some()
        );
        h.get_by_label("📴 Phone screen off").click();
        until(&mut h, "off", |_| off(&f, id));
        step(&mut h);
        h.get_by_label("📴 Phone screen off").click();
        until(&mut h, "on", |_| !off(&f, id));
    }
}
