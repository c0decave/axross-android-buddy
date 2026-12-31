//! Phone audio (src/audio, README "Phone audio") against the fake phone's
//! helper (buddy_fake::audio: a sine as 48 kHz stereo PCM, in real time)
//! and the tests' sound card (audio::output::Fake: takes 10 ms every
//! 10 ms at 44.1 kHz and measures what came): start, stop, the phone's
//! Android version, a dropped connection, an unplug, a missing or
//! vanishing output device, a refused capture, a silent phone - and the
//! window's frames meanwhile.
#![cfg(unix)]

mod common;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::audio::AudioState;
use axross_android_buddy::audio::output::{Fake, FakeOutput};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

/// The fake helper's jar as the helper this build uses (a debug build's
/// test pin), set once for the whole binary.
fn helper_here() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let jar = buddy_fake::audio::JAR;
        let dir = buddy_fake::scratch::shared(format!("buddy-audio-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("axross-adb-audio-test.jar");
        std::fs::write(&path, jar).unwrap();
        let digest = ring::digest::digest(&ring::digest::SHA256, jar);
        let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        // SAFETY: set once, before any thread of this binary reads them
        unsafe {
            std::env::set_var("BUDDY_AUDIO_TEST_PIN", hex);
            std::env::set_var("BUDDY_AUDIO_JAR", &path);
        }
        // the log at its most (trace), to check what it never holds
        axross_android_buddy::logfile::init(axross_android_buddy::logfile::Options {
            level: log::LevelFilter::Trace,
            stderr: false,
            paths: false,
            dir: Some(log_dir()),
        })
        .unwrap();
    });
}

fn log_dir() -> std::path::PathBuf {
    buddy_fake::scratch::shared(format!("buddy-audio-test-{}/logs", std::process::id()))
}

/// Everything logged so far.
fn logged() -> String {
    let mut out = String::new();
    for e in std::fs::read_dir(log_dir()).unwrap() {
        out.push_str(&std::fs::read_to_string(e.unwrap().path()).unwrap_or_default());
    }
    out
}

fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
    Harness::builder()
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
        )
}

/// Steps until `done`, within `limit`; the slowest frame meanwhile.
fn until_in(
    h: &mut Harness<'_, State>,
    limit: Duration,
    what: &str,
    done: impl Fn(&App) -> bool,
) -> Duration {
    let t = Instant::now();
    let mut slowest = Duration::ZERO;
    while !h.state().as_ref().is_some_and(&done) {
        assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
        let f = common::Wall::now();
        h.step();
        slowest = slowest.max(f.elapsed());
        std::thread::sleep(Duration::from_millis(15));
    }
    slowest
}

fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) -> Duration {
    until_in(h, Duration::from_secs(20), what, done)
}

fn for_time(h: &mut Harness<'_, State>, d: Duration) -> Duration {
    let t = Instant::now();
    let mut slowest = Duration::ZERO;
    while t.elapsed() < d {
        let f = common::Wall::now();
        h.step();
        slowest = slowest.max(f.elapsed());
        std::thread::sleep(Duration::from_millis(15));
    }
    slowest
}

fn app<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

struct Live {
    f: FakeServer,
    h: Harness<'static, State>,
    key: DeviceKey,
    id: u64,
    out: Arc<FakeOutput>,
}

/// A phone of API level `sdk`, opened on the Screen tab, the live view
/// started (screenshots over ADB: no companion needed), the tests' sound
/// card with two outputs.
fn live(sdk: u32) -> Live {
    helper_here();
    let f = FakeServer::start();
    let mut phone = Phone::new("Pixel_9");
    phone
        .props
        .insert("ro.build.version.sdk".into(), sdk.to_string());
    let id = f.add_phone("AUDIO1", phone);
    let mut h = harness(f.addr);
    until(&mut h, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    let fake = Fake::new(&[("speakers", "Speakers"), ("usb", "USB headset")]);
    let out = fake.0.clone();
    {
        let a = app(&mut h);
        let s = a.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.use_companion = false;
        s.screen.audio.backend = Arc::new(fake);
        let dev = s.device.clone().unwrap();
        s.screen.start(&a.jobs, &key, &dev);
    }
    until(&mut h, "the live view", |a| {
        a.sessions[&key].screen.link.is_some()
    });
    // (the Screen tab drawn with its audio row)
    for_time(&mut h, Duration::from_millis(150));
    Live { f, h, key, id, out }
}

impl Live {
    fn audio_state(&self) -> AudioState {
        self.h.state().as_ref().unwrap().sessions[&self.key]
            .screen
            .audio
            .state
    }

    fn detail(&self) -> String {
        self.h.state().as_ref().unwrap().sessions[&self.key]
            .screen
            .audio
            .detail
            .clone()
    }

    /// "Phone audio here" ticked, as the user does.
    fn tick(&mut self) {
        self.h.get_by_label("Phone audio here").click();
        self.h.step();
    }

    fn playing(&mut self) -> Duration {
        let key = self.key.clone();
        until(&mut self.h, "playing", move |a| {
            a.sessions[&key].screen.audio.state == AudioState::Playing
        })
    }

    /// Sound coming out of the sound card: `ms` of it with sound in it.
    fn sound(&mut self, ms: u64) {
        let out = self.out.clone();
        let want = out.loud.load(Ordering::SeqCst) + 44_100 * ms / 1000;
        let t = Instant::now();
        while out.loud.load(Ordering::SeqCst) < want {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "no sound: {} loud frames of {} ({:?}, {})",
                out.loud.load(Ordering::SeqCst),
                out.frames.load(Ordering::SeqCst),
                self.audio_state(),
                self.detail()
            );
            self.h.step();
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn helper_args(&self) -> std::collections::BTreeMap<String, String> {
        self.f.phone(self.id).lock().unwrap().audio.args.clone()
    }

    fn commands(&self) -> Vec<String> {
        self.f.phone(self.id).lock().unwrap().commands.clone()
    }
}

#[test]
fn the_phones_sound_plays_here_and_stops_cleanly() {
    let mut l = live(35);
    assert_eq!(l.audio_state(), AudioState::Stopped, "off by default");
    assert_eq!(l.out.opened.load(Ordering::SeqCst), 0);
    l.tick();
    let slowest = l.playing();
    assert!(
        slowest < Duration::from_millis(500),
        "a frame took {slowest:?}"
    );
    l.sound(500);
    // a 440 Hz sine of amplitude 0.5 on the left: RMS 0.354 - measured on
    // the last 10 ms that had sound all through (the very last block may
    // be an underrun's silence on a loaded machine: macOS CI, 3387bb0)
    let rms = f32::from_bits(l.out.rms_sounding.load(Ordering::SeqCst));
    assert!(
        (rms - 0.354).abs() < 0.03,
        "RMS {rms} (last block {}, {} blocks cut by underruns or ramps)",
        f32::from_bits(l.out.rms.load(Ordering::SeqCst)),
        l.out.broken_blocks.load(Ordering::SeqCst)
    );
    let args = l.helper_args();
    assert_eq!(args.get("source").map(String::as_str), Some("playback"));
    assert_eq!(args.get("keep").map(String::as_str), Some("1"));
    assert!(
        args["socket"].starts_with("axross-audio-") && args["socket"].len() == 29,
        "{args:?}"
    );
    // the jar was checked on the phone and is gone from it
    assert!(
        l.commands()
            .iter()
            .any(|c| c.starts_with("sha256sum /data/local/tmp/axross-adb-audio-"))
    );
    {
        let p = l.f.phone(l.id);
        let p = p.lock().unwrap();
        assert!(
            !p.files
                .keys()
                .any(|k| String::from_utf8_lossy(k).contains("axross-adb-audio")),
            "the jar stayed on the phone"
        );
    }
    // the window meanwhile: its frames stay short, the stats come
    let slowest = for_time(&mut l.h, Duration::from_millis(1500));
    assert!(
        slowest < Duration::from_millis(500),
        "a frame took {slowest:?}"
    );
    let key = l.key.clone();
    // (the buffer's level as the stats say it, waited for: a slow runner -
    // macOS CI - may show it empty after an underrun at one moment)
    until_in(
        &mut l.h,
        Duration::from_secs(10),
        "the buffer's level in its range",
        |a| {
            a.sessions[&key]
                .screen
                .audio
                .stats
                .as_ref()
                .is_some_and(|s| s.level_ms > 10.0 && s.level_ms < 200.0)
        },
    );
    let stats = app(&mut l.h).sessions[&key]
        .screen
        .audio
        .stats
        .clone()
        .unwrap();
    assert!(stats.level_ms > 10.0 && stats.level_ms < 200.0, "{stats:?}");
    assert_eq!(stats.device, "Speakers");
    assert_eq!(stats.device_rate, 44_100);
    assert!(
        l.h.query_by_label_contains("ms behind").is_some(),
        "the delay is shown"
    );
    // volume: at once, while playing
    app(&mut l.h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .screen
        .audio
        .volume = 0.0;
    if let Some(h) = &app(&mut l.h).sessions[&key].screen.audio.handle {
        h.set_volume(0.0);
    }
    for_time(&mut l.h, Duration::from_millis(400));
    let rms = f32::from_bits(l.out.rms.load(Ordering::SeqCst));
    assert!(rms < 1e-4, "volume 0: RMS {rms}");

    // off: the stream and the helper end, quickly, without the window waiting
    let t = common::Wall::now();
    l.tick();
    assert!(t.elapsed() < Duration::from_millis(500), "the click waited");
    let out = l.out.clone();
    let f = l.f.phone(l.id);
    until_in(&mut l.h, Duration::from_secs(5), "stopped", move |_| {
        out.live.load(Ordering::SeqCst) == 0 && !f.lock().unwrap().audio.running()
    });
    assert_eq!(l.audio_state(), AudioState::Stopped);
    assert!(app(&mut l.h).sessions[&key].screen.audio.handle.is_none());
    // the log says it started (and on what rate) - never the output
    // device's name, which may carry a person's ("Speakers" here)
    let log = logged();
    assert!(log.contains("phone audio: the helper runs"), "{log}");
    assert!(
        !log.contains("Speakers") && !log.contains("USB headset"),
        "{log}"
    );
}

#[test]
fn stopping_the_live_view_stops_the_sound() {
    let mut l = live(34);
    l.tick();
    l.playing();
    l.sound(200);
    let key = l.key.clone();
    app(&mut l.h).sessions.get_mut(&key).unwrap().screen.stop();
    let out = l.out.clone();
    until_in(&mut l.h, Duration::from_secs(5), "stopped", move |_| {
        out.live.load(Ordering::SeqCst) == 0
    });
    assert!(
        !l.h.state().as_ref().unwrap().sessions[&key]
            .screen
            .audio
            .is_on()
    );
}

#[test]
fn mute_takes_the_phones_sound_away_from_it() {
    let mut l = live(35);
    let key = l.key.clone();
    app(&mut l.h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .screen
        .audio
        .keep_playing = false;
    l.tick();
    l.playing();
    l.sound(200);
    assert_eq!(l.helper_args().get("keep").map(String::as_str), Some("0"));
    assert!(l.detail().contains("quiet"), "{}", l.detail());
}

#[test]
fn android_11_and_12_mute_the_phone_and_say_so() {
    // keep playing: refused, with what to do
    let mut l = live(31);
    l.tick();
    let key = l.key.clone();
    until(&mut l.h, "refused", move |a| {
        a.sessions[&key].screen.audio.state == AudioState::Failed
    });
    assert!(l.detail().contains("\"mute\""), "{}", l.detail());
    assert_eq!(l.f.phone(l.id).lock().unwrap().audio.starts, 0);
    assert!(
        l.h.query_by_label_contains("is quiet while its sound plays here")
            .is_some()
    );
    // mute: the remote submix
    app(&mut l.h)
        .sessions
        .get_mut(&l.key)
        .unwrap()
        .screen
        .audio
        .keep_playing = false;
    l.tick();
    l.playing();
    l.sound(200);
    let args = l.helper_args();
    assert_eq!(args.get("source").map(String::as_str), Some("submix"));
    assert_eq!(args.get("keep").map(String::as_str), Some("0"));
    // (Android 12: no foreground trick)
    assert!(!l.commands().iter().any(|c| c.contains("HeapDumpActivity")));
}

#[test]
fn android_11_brings_the_shells_screen_forward_for_the_start_only() {
    let mut l = live(30);
    let key = l.key.clone();
    app(&mut l.h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .screen
        .audio
        .keep_playing = false;
    l.tick();
    l.playing();
    let cmds = l.commands();
    let start = cmds
        .iter()
        .position(|c| c == "am start -W -n com.android.shell/.HeapDumpActivity")
        .expect("the shell's screen in front");
    let helper = cmds
        .iter()
        .position(|c| c.starts_with("CLASSPATH="))
        .unwrap();
    let stop = cmds
        .iter()
        .position(|c| c == "am force-stop com.android.shell")
        .expect("and away again once the capture runs");
    assert!(start < helper && helper < stop, "{cmds:#?}");
}

#[test]
fn android_10_is_refused_before_anything_runs_on_the_phone() {
    let mut l = live(29);
    l.tick();
    let key = l.key.clone();
    until(&mut l.h, "refused", move |a| {
        a.sessions[&key].screen.audio.state == AudioState::Failed
    });
    assert!(l.detail().contains("Android 11"), "{}", l.detail());
    assert_eq!(l.f.phone(l.id).lock().unwrap().audio.starts, 0);
    let out = l.out.clone();
    until_in(
        &mut l.h,
        Duration::from_secs(5),
        "the output closed",
        move |_| out.live.load(Ordering::SeqCst) == 0,
    );
}

#[test]
fn a_dropped_connection_is_made_again() {
    let mut l = live(35);
    l.tick();
    l.playing();
    l.sound(200);
    l.f.phone(l.id).lock().unwrap().audio.kill();
    let key = l.key.clone();
    until(&mut l.h, "reconnecting", {
        let key = key.clone();
        move |a| a.sessions[&key].screen.audio.state == AudioState::Reconnecting
    });
    l.playing();
    l.sound(200);
    let p = l.f.phone(l.id);
    let p = p.lock().unwrap();
    assert_eq!(p.audio.starts, 2);
    assert_eq!(p.audio.served, 2);
}

#[test]
fn a_phone_that_goes_quiet_counts_as_dropped() {
    let mut l = live(35);
    l.f.phone(l.id).lock().unwrap().audio.quiet_after = Some(20);
    l.tick();
    l.playing();
    let key = l.key.clone();
    until(&mut l.h, "reconnecting after 3 s of nothing", move |a| {
        a.sessions[&key].screen.audio.state == AudioState::Reconnecting
    });
    assert!(l.detail().contains("no sound for 3 s"), "{}", l.detail());
}

#[test]
fn an_unplugged_phone_ends_it() {
    let mut l = live(35);
    l.tick();
    l.playing();
    l.sound(200);
    l.f.unplug(l.id);
    let out = l.out.clone();
    let slowest = until_in(&mut l.h, Duration::from_secs(8), "stopped", move |_| {
        out.live.load(Ordering::SeqCst) == 0
    });
    assert!(
        slowest < Duration::from_millis(500),
        "a frame took {slowest:?}"
    );
    let key = l.key.clone();
    assert!(
        !l.h.state().as_ref().unwrap().sessions[&key]
            .screen
            .audio
            .is_on()
    );
}

#[test]
fn a_missing_output_device_is_said_before_the_phone_is_touched() {
    let mut l = live(35);
    let key = l.key.clone();
    app(&mut l.h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .screen
        .audio
        .device = Some("hdmi".into());
    l.tick();
    until(&mut l.h, "refused", {
        let key = key.clone();
        move |a| a.sessions[&key].screen.audio.state == AudioState::Failed
    });
    assert!(l.detail().contains("not there"), "{}", l.detail());
    assert_eq!(l.f.phone(l.id).lock().unwrap().audio.starts, 0);
    assert!(
        l.h.query_by_label_contains("not there").is_some(),
        "said in the window"
    );
    // another device, and it plays
    app(&mut l.h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .screen
        .audio
        .device = Some("usb".into());
    l.tick();
    l.playing();
    l.sound(100);
    assert_eq!(l.out.last.lock().unwrap().as_deref(), Some("usb"));
}

#[test]
fn a_vanished_output_device_stops_it_and_the_helper() {
    let mut l = live(35);
    l.tick();
    l.playing();
    l.sound(100);
    l.out.lose.store(true, Ordering::SeqCst);
    let key = l.key.clone();
    until(&mut l.h, "stopped", {
        let key = key.clone();
        move |a| a.sessions[&key].screen.audio.state == AudioState::Failed
    });
    assert!(l.detail().contains("is gone"), "{}", l.detail());
    let f = l.f.phone(l.id);
    until_in(
        &mut l.h,
        Duration::from_secs(5),
        "the helper ended",
        move |_| !f.lock().unwrap().audio.running(),
    );
    // (the sound never moved to another device by itself)
    assert_eq!(l.out.opened.load(Ordering::SeqCst), 1);
}

#[test]
fn another_output_device_while_playing() {
    let mut l = live(35);
    l.tick();
    l.playing();
    // the list, from the devices job
    let key = l.key.clone();
    until(&mut l.h, "the outputs listed", {
        let key = key.clone();
        move |a| matches!(&a.sessions[&key].screen.audio.devices, Some(Ok(d)) if d.len() == 2)
    });
    {
        let a = app(&mut l.h);
        let audio = &mut a.sessions.get_mut(&key).unwrap().screen.audio;
        audio.device = Some("usb".into());
        assert!(
            audio
                .handle
                .as_ref()
                .unwrap()
                .set_device(Some("usb".into()))
        );
    }
    let out = l.out.clone();
    until(&mut l.h, "on the other device", move |_| {
        out.last.lock().unwrap().as_deref() == Some("usb")
    });
    l.sound(200);
    assert_eq!(l.out.opened.load(Ordering::SeqCst), 2);
    assert_eq!(
        l.out.live.load(Ordering::SeqCst),
        1,
        "the old stream closed"
    );
    assert_eq!(l.audio_state(), AudioState::Playing);
}

#[test]
fn a_sound_server_that_cannot_list_is_said() {
    helper_here();
    let f = FakeServer::start();
    f.add_phone("AUDIO2", Phone::new("Pixel_9"));
    let mut h = harness(f.addr);
    until(&mut h, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    let fake = Fake::new(&[]);
    fake.0.fail_list.store(true, Ordering::SeqCst);
    {
        let a = app(&mut h);
        let s = a.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.use_companion = false;
        s.screen.audio.backend = Arc::new(fake);
        let dev = s.device.clone().unwrap();
        s.screen.start(&a.jobs, &key, &dev);
    }
    until(&mut h, "the error", {
        let key = key.clone();
        move |a| matches!(&a.sessions[&key].screen.audio.devices, Some(Err(_)))
    });
    for_time(&mut h, Duration::from_millis(100));
    assert!(
        h.query_by_label_contains("could not be listed").is_some(),
        "said in the window"
    );
    // and with no device at all, turning it on says so
    h.get_by_label("Phone audio here").click();
    until(&mut h, "refused", move |a| {
        a.sessions[&key].screen.audio.state == AudioState::Failed
    });
}

#[test]
fn a_refused_capture_is_said() {
    let mut l = live(35);
    l.f.phone(l.id).lock().unwrap().audio.capture_fails = true;
    l.tick();
    let key = l.key.clone();
    until(&mut l.h, "refused", move |a| {
        a.sessions[&key].screen.audio.state == AudioState::Failed
    });
    assert!(
        l.detail().contains("did not let its sound be captured"),
        "{}",
        l.detail()
    );
    // (not tried again and again: Android said no)
    assert_eq!(l.f.phone(l.id).lock().unwrap().audio.starts, 1);
}

#[test]
fn the_toggle_needs_the_live_view_and_is_never_remembered_on() {
    helper_here();
    let f = FakeServer::start();
    f.add_phone("AUDIO3", Phone::new("Pixel_9"));
    let mut h = harness(f.addr);
    until(&mut h, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    app(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Screen;
    for_time(&mut h, Duration::from_millis(100));
    // without the live view the box is greyed out: a click does nothing
    h.get_by_label("Phone audio here").click();
    for_time(&mut h, Duration::from_millis(200));
    assert!(!app(&mut h).sessions[&key].screen.audio.is_on());
    // the settings keep the device, the volume and the choice - not "on"
    let st = axross_android_buddy::settings::Settings::default();
    assert!(st.audio_keep_playing);
    assert_eq!(st.audio_volume, 1.0);
    assert_eq!(st.audio_device, None);
    let json = serde_json::to_string(&st).unwrap();
    assert!(!json.contains("audio_on"), "{json}");
}
