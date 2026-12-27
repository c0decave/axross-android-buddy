//! The whole program (its supervisors and the window's state, frame by
//! frame) over flaky connections: the cable pulled during the live view
//! and during an SMS send, a server restart, a hung server, a silent
//! companion (half-open: a phone in Doze, a frozen app, Wi-Fi gone), and a
//! link that flaps every few hundred ms. Every frame within the freeze
//! budget; every test within a time budget; threads checked after.
#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::link::LinkState;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::chaos::{ChaosProxy, Cut, Faults, Probe, serial, threads_named, within};
use buddy_fake::{FakeCompanion, FakeServer, Phone};

/// How much longer than its limit a wait on the workers may take before it
/// fails (v0.1.2's release build: `until(5 s, "said")` missed on a loaded
/// ubuntu runner, the program at fault nowhere). The limits stay the
/// expected times; only the failure is put off.
const WAIT_SLACK: u32 = 4;

const FRAME_WALL: Duration = Duration::from_millis(250);
const FRAME_CPU: Duration = Duration::from_millis(50);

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

struct Gui {
    ctx: egui::Context,
    app: App,
    frames: u32,
}

impl Gui {
    fn new(addr: std::net::SocketAddr) -> Gui {
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(addr).unwrap()),
            std::env::temp_dir(),
        );
        let mut g = Gui {
            ctx,
            app,
            frames: 0,
        };
        for _ in 0..3 {
            g.raw_frame();
        }
        g
    }

    fn raw_frame(&mut self) -> (Duration, Duration) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let t = Instant::now();
        let cpu = thread_cpu();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        (t.elapsed(), thread_cpu().saturating_sub(cpu))
    }

    /// One frame within the freeze budget.
    fn frame(&mut self) {
        let (wall, cpu) = self.raw_frame();
        self.frames += 1;
        assert!(
            wall < FRAME_WALL,
            "FREEZE: frame {} took {wall:?}",
            self.frames
        );
        assert!(cpu < FRAME_CPU, "frame {} used {cpu:?} of CPU", self.frames);
        std::thread::sleep(Duration::from_millis(15));
    }

    fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            // (a wait on the workers - their threads, not this one: a
            // loaded machine, as a release build's CI runner, slows them
            // without a fault here; the limit is stretched by WAIT_SLACK,
            // while every frame's CPU time stays asserted - the freeze rule)
            assert!(
                t.elapsed() < limit * WAIT_SLACK,
                "not within {:?}: {what}",
                limit * WAIT_SLACK
            );
            self.frame();
        }
    }

    /// Frames for `d`; true as soon as `done` holds.
    fn watch(&mut self, d: Duration, mut done: impl FnMut(&App) -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < d {
            if done(&self.app) {
                return true;
            }
            self.frame();
        }
        done(&self.app)
    }

    fn for_time(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.frame();
        }
    }

    fn opened(&mut self) -> DeviceKey {
        self.until(Duration::from_secs(10), "opened", |a| {
            a.selected
                .as_ref()
                .and_then(|k| a.sessions.get(k))
                .is_some_and(|s| s.device.is_some())
        });
        self.app.selected.clone().unwrap()
    }

    fn start_live(&mut self, key: &DeviceKey) {
        let s = self.app.sessions.get_mut(key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&self.app.jobs, key, &dev);
    }

    fn start_messages(&mut self, key: &DeviceKey) {
        let s = self.app.sessions.get_mut(key).unwrap();
        s.tab = Tab::Messages;
        s.messages.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.messages.start(&self.app.jobs, key, &dev);
    }
}

fn state_dir() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let d = std::env::var_os("TMPDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("buddy-chaos-app-{}", std::process::id()));
        // SAFETY: once, before any worker of this binary reads them
        unsafe {
            std::env::set_var("BUDDY_STATE_DIR", d.join("state"));
            std::env::set_var("BUDDY_CONFIG_DIR", d.join("config"));
        }
    });
}

/// The worker threads of a phone's tabs (names are cut to 15 bytes).
fn phone_threads() -> usize {
    [
        "buddy-link",
        "buddy-messages",
        "buddy-decode",
        "buddy-companion",
    ]
    .iter()
    .map(|p| threads_named(p))
    .sum()
}

fn chaos(budget: Duration, f: impl FnOnce() + Send + 'static) {
    let _g = serial();
    state_dir();
    let before = Probe::now();
    within(budget, f);
    // (the window's own threads end with it; a few are egui's)
    before.settles(2, Duration::from_secs(8)).unwrap();
}

fn transmitted(phone: &std::sync::Mutex<Phone>) -> usize {
    phone
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .transmitted
        .len()
}

/// The cable is pulled while the live view streams: the frames stay within
/// budget, the phone shows as gone, its workers end (no thread left);
/// plugged in again it is a new phone entry that streams again.
#[test]
fn an_unplug_during_the_live_view_ends_its_workers() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone(
            "LIVE1",
            Phone::new("Pixel").with_companion(FakeCompanion::new()),
        );
        let mut g = Gui::new(f.addr);
        let key = g.opened();
        g.start_live(&key);
        g.until(Duration::from_secs(10), "a picture", |a| {
            a.sessions[&key].screen.has_picture()
                && a.sessions[&key].screen.state == LinkState::Streaming
        });
        let phone = f.phone(id);
        f.unplug(id);
        g.until(Duration::from_secs(5), "shown as gone", |a| {
            a.sessions.get(&key).is_none_or(|s| !s.present)
        });
        assert!(
            g.watch(Duration::from_secs(5), |_| phone_threads() == 0),
            "workers left after the unplug: {:?}",
            buddy_fake::chaos::thread_names()
        );
        // back: a new transport id, a new entry
        let id2 = f.add("LIVE1", "device", phone);
        g.until(Duration::from_secs(5), "listed again", |a| {
            a.devices.iter().any(|e| e.transport_id == Some(id2))
        });
        let key2 = DeviceKey {
            serial: "LIVE1".into(),
            transport_id: Some(id2),
        };
        g.app.selected = Some(key2.clone());
        let key2 = g.opened();
        g.start_live(&key2);
        g.until(Duration::from_secs(10), "streaming again", |a| {
            a.sessions[&key2].screen.state == LinkState::Streaming
                && a.sessions[&key2].screen.has_picture()
        });
        drop(g);
        f.close_streams(None);
    });
}

/// BUG-10: after a replug the window stays on the gone entry ("disconnected")
/// while the same phone is listed again under its new transport id; the
/// user has to find and click it, and every pane starts from scratch.
#[test]
fn after_a_replug_the_same_phone_is_selected_again() {
    chaos(Duration::from_secs(40), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone("REPLUG1", Phone::new("Pixel"));
        let mut g = Gui::new(f.addr);
        let key = g.opened();
        // the view as the user left it
        g.app.sessions.get_mut(&key).unwrap().tab = Tab::Logcat;
        let phone = f.phone(id);
        f.unplug(id);
        g.until(Duration::from_secs(5), "gone", |a| {
            a.sessions.get(&key).is_none_or(|s| !s.present)
        });
        let id2 = f.add("REPLUG1", "device", phone);
        let followed = g.watch(Duration::from_secs(5), |a| {
            a.selected
                .as_ref()
                .is_some_and(|k| k.transport_id == Some(id2))
        });
        // the same phone (its identity checked once opened): its view kept
        let key2 = g.opened();
        let tab = g.app.sessions[&key2].tab;
        let old_left = !g.app.sessions.contains_key(&key);
        drop(g);
        f.close_streams(None);
        assert!(followed, "the selection stayed on the gone entry");
        assert_eq!(tab, Tab::Logcat, "the view state was not carried");
        assert!(old_left, "the gone entry is still kept");
    });
}

/// BUG-06 in the window: the companion goes silent (half-open) while the
/// view streams. The state stays "Streaming" over a frozen picture and the
/// supervisor never reconnects.
#[test]
fn a_silent_companion_is_shown_and_reconnected() {
    chaos(Duration::from_secs(60), || {
        let f = FakeServer::start();
        f.add_phone(
            "SIL1",
            Phone::new("Pixel").with_companion(FakeCompanion::new()),
        );
        let px = ChaosProxy::start(f.addr);
        let mut g = Gui::new(px.addr);
        let key = g.opened();
        g.start_live(&key);
        g.until(Duration::from_secs(10), "streaming", |a| {
            a.sessions[&key].screen.state == LinkState::Streaming
                && a.sessions[&key].screen.frames_shown > 5
        });
        for l in px.links() {
            if l.head_contains(b"localabstract:axross-companion") {
                l.cut(Cut::HalfOpen);
            }
        }
        let frozen_at = g.app.sessions[&key].screen.frames_shown;
        let noticed = g.watch(Duration::from_secs(30), |a| {
            a.sessions[&key].screen.state != LinkState::Streaming
        });
        let shown = g.app.sessions[&key].screen.frames_shown;
        // said as "Reconnecting", the last picture kept under it
        let state = g.app.sessions[&key].screen.state;
        let kept = g.app.sessions[&key].screen.has_picture();
        // ... and the supervisor connects again: streaming anew
        let t0 = Instant::now();
        let mut trace: Vec<String> = Vec::new();
        let mut last = String::new();
        let back = noticed
            && g.watch(Duration::from_secs(25), |a| {
                let sc = &a.sessions[&key].screen;
                let line = format!("{:?}: {}", sc.state, sc.detail);
                if last != line {
                    trace.push(format!("{:.1?} {line}", t0.elapsed()));
                    last = line;
                }
                sc.state == LinkState::Streaming && sc.frames_shown > shown + 3
            });
        drop(g);
        drop(px);
        f.close_streams(None);
        assert!(
            noticed,
            "still 'Streaming' 30 s after the companion went silent (frames {frozen_at} -> {shown})"
        );
        assert_eq!(state, LinkState::Reconnecting);
        assert!(kept, "the last picture is gone");
        assert!(
            back,
            "not streaming again after the reconnect: {trace:#?}"
        );
    });
}

/// BUG-06 in the Messages tab: "connected" while the companion is silent.
#[test]
fn a_silent_companion_is_not_shown_connected() {
    chaos(Duration::from_secs(60), || {
        let f = FakeServer::start();
        f.add_phone(
            "SIL2",
            Phone::default().with_companion(FakeCompanion::new()),
        );
        let px = ChaosProxy::start(f.addr);
        let mut g = Gui::new(px.addr);
        let key = g.opened();
        g.start_messages(&key);
        g.until(Duration::from_secs(10), "connected", |a| {
            a.sessions[&key].messages.connected
        });
        for l in px.links() {
            if l.head_contains(b"localabstract:axross-companion") {
                l.cut(Cut::HalfOpen);
            }
        }
        let noticed = g.watch(Duration::from_secs(30), |a| {
            !a.sessions[&key].messages.connected
        });
        drop(g);
        drop(px);
        f.close_streams(None);
        assert!(
            noticed,
            "still 'connected' 30 s after the companion went silent"
        );
    });
}

/// The cable is pulled while an SMS send waits for its answer: "?" (never
/// "not sent"); plugged in again, the new entry's Messages tab asks the
/// phone and shows it sent - transmitted once.
#[test]
fn an_unplug_during_an_sms_send_is_uncertain_then_sent_once() {
    chaos(Duration::from_secs(60), || {
        use axross_android_buddy::ui::messages::parse_recipients;
        use buddy_messages::Summary;
        let f = Arc::new(FakeServer::start());
        let c = FakeCompanion {
            send_delay_ms: 1500,
            ..FakeCompanion::new()
        };
        let id = f.add_phone("SMSU1", Phone::default().with_companion(c));
        let mut g = Gui::new(f.addr);
        let key = g.opened();
        g.start_messages(&key);
        g.until(Duration::from_secs(10), "connected", |a| {
            a.sessions[&key].messages.connected
        });
        {
            let m = &mut g.app.sessions.get_mut(&key).unwrap().messages;
            m.to = "+15555215554".into();
            m.text = "Unplugged".into();
            m.ask_send(parse_recipients(&m.to.clone()), m.text.clone(), None);
            m.confirm_yes();
        }
        // the request reached the phone (it is sending): then the cable goes
        g.until(Duration::from_secs(5), "the request on the phone", |_| {
            !f.phone(id)
                .lock()
                .unwrap()
                .companion
                .as_ref()
                .unwrap()
                .checking
                .is_empty()
        });
        g.for_time(Duration::from_millis(300));
        let phone = f.phone(id);
        f.unplug(id);
        g.until(Duration::from_secs(5), "gone", |a| {
            a.sessions.get(&key).is_none_or(|s| !s.present)
        });
        // the companion finishes the send it took (the request had arrived)
        assert!(buddy_fake::chaos::eventually(
            Duration::from_secs(4),
            || transmitted(&phone) == 1
        ));
        let id2 = f.add("SMSU1", "device", phone.clone());
        let key2 = DeviceKey {
            serial: "SMSU1".into(),
            transport_id: Some(id2),
        };
        g.until(Duration::from_secs(5), "listed again", |a| {
            a.sessions.contains_key(&key2)
        });
        g.app.selected = Some(key2.clone());
        let key2 = g.opened();
        g.start_messages(&key2);
        g.until(Duration::from_secs(15), "found sent", |a| {
            let m = &a.sessions[&key2].messages;
            m.outbox.len() == 1 && m.outbox[0].summary() == Summary::Sent
        });
        // never "not sent" on the way, never a second transmission
        assert_eq!(transmitted(&phone), 1);
        drop(g);
        f.close_streams(None);
    });
}

/// A server restart: "the ADB server…" is said, the list comes back within
/// a few seconds under new transport ids, the old entry is gone (never
/// reused for the phone that has its old id now).
#[test]
fn a_server_restart_is_said_and_recovered_from() {
    chaos(Duration::from_secs(40), || {
        let f = FakeServer::start();
        let a = f.add_phone("RS_A", Phone::new("A"));
        let b = f.add_phone("RS_B", Phone::new("B"));
        f.remove(a);
        f.add_phone("RS_A", Phone::new("A"));
        let mut g = Gui::new(f.addr);
        g.until(Duration::from_secs(5), "two phones", |a| {
            a.devices.len() == 2
        });
        let before: Vec<DeviceKey> = g.app.sessions.keys().cloned().collect();
        let ids = f.restart();
        assert_eq!(ids, vec![1, 2]);
        g.until(Duration::from_secs(8), "listed again, renumbered", |app| {
            app.devices.len() == 2 && app.devices.iter().all(|e| e.transport_id <= Some(2))
        });
        // RS_B was 2 and is 1 now: no old entry stays listed (an old key
        // with a stale id is never used for the phone that has the id now)
        for k in &before {
            assert!(
                g.app.sessions.get(k).is_none_or(|s| !s.present),
                "an old entry is still listed: {k:?}"
            );
        }
        let _ = b;
        assert!(g.app.server_down.is_none());
        drop(g);
        f.close_streams(None);
    });
}

/// BUG-02 in the window: the server hangs (its socket stays, nothing
/// answers). The device list stays as it was - the phone shown ready -
/// and nothing says that the server does not answer.
#[test]
fn a_hung_server_is_said() {
    chaos(Duration::from_secs(60), || {
        let f = FakeServer::start();
        f.add_phone("HANG1", Phone::new("Pixel"));
        let px = ChaosProxy::start(f.addr);
        let mut g = Gui::new(px.addr);
        let _key = g.opened();
        px.set(Faults {
            blackhole: true,
            ..Faults::default()
        });
        px.cut_all(Cut::HalfOpen);
        // (the watchdog: 3 probes missed of 5 s each, the first after 5 s
        // - nothing else heard from the server meanwhile)
        let said = g.watch(Duration::from_secs(30), |a| a.server_down.is_some());
        drop(g);
        drop(px);
        f.close_streams(None);
        assert!(
            said,
            "30 s of a hung server and the window shows the phone ready"
        );
    });
}

/// A link that flaps: every companion connection is reset 300 ms after it
/// opens. The window stays within its frame budget; the number of
/// reconnects (`am start` of the companion with a new token, each one) in
/// the first 10 s stays bounded by the backoff - a loaded machine only
/// makes them fewer; that it reconnects at all is waited for by count (a
/// loaded machine takes longer, never fails it); no worker thread is left
/// after.
#[test]
fn a_flapping_companion_link_is_retried_with_backoff() {
    chaos(Duration::from_secs(150), || {
        let f = FakeServer::start();
        let id = f.add_phone(
            "FLAP1",
            Phone::default().with_companion(FakeCompanion::new()),
        );
        let px = ChaosProxy::start(f.addr);
        let mut g = Gui::new(px.addr);
        let key = g.opened();
        g.start_live(&key);
        g.until(Duration::from_secs(10), "streaming", |a| {
            a.sessions[&key].screen.state == LinkState::Streaming
        });
        let starts = |f: &FakeServer| {
            f.phone(id)
                .lock()
                .unwrap()
                .commands
                .iter()
                .filter(|c| c.contains("start-foreground-service"))
                .count()
        };
        let s0 = starts(&f);
        let mut seen = std::collections::HashSet::new();
        // every new companion connection cut 300 ms after it opened
        let mut flap = |g: &mut Gui| {
            for l in px.links() {
                if l.head_contains(b"localabstract:axross-companion") && seen.insert(l.id) {
                    let l = l.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(300));
                        l.cut(Cut::Rst);
                    });
                }
            }
            g.frame();
            assert!(
                phone_threads() < 12,
                "threads pile up: {:?}",
                buddy_fake::chaos::thread_names()
            );
        };
        // the rate: the reconnects counted while the first 10 s last
        let window = Duration::from_secs(10);
        let t0 = Instant::now();
        let mut in_window = 0;
        loop {
            let n = starts(&f) - s0;
            if t0.elapsed() >= window {
                break;
            }
            in_window = n;
            flap(&mut g);
        }
        // 0.5 + 1 + 2 + 4 + 5 s of backoff: at most about 6 in 10 s
        assert!(in_window <= 7, "{in_window} reconnects in 10 s");
        // that it retries: two reconnects at least, waited for by count
        // (the flapping goes on; the limit is only against a hang)
        let t1 = Instant::now();
        while starts(&f) - s0 < 2 {
            assert!(
                t1.elapsed() < Duration::from_secs(90),
                "no reconnect at all ({} after {:?})",
                starts(&f) - s0,
                t0.elapsed()
            );
            flap(&mut g);
        }
        g.app.sessions.get_mut(&key).unwrap().screen.stop();
        assert!(g.watch(Duration::from_secs(20), |_| phone_threads() == 0));
        drop(g);
        drop(px);
        f.close_streams(None);
    });
}

/// BUG-09: the Messages worker's backoff starts again at 500 ms after every
/// connect that succeeded - a link that dies right after each handshake
/// reconnects about twice a second for ever (each time `pm path`,
/// `sha256sum` of the APK, `am start-foreground-service` with a new token,
/// a handshake).
#[test]
fn a_flapping_link_does_not_make_the_messages_worker_storm() {
    chaos(Duration::from_secs(60), || {
        let f = FakeServer::start();
        let id = f.add_phone(
            "FLAP2",
            Phone::default().with_companion(FakeCompanion::new()),
        );
        let px = ChaosProxy::start(f.addr);
        let mut g = Gui::new(px.addr);
        let key = g.opened();
        g.start_messages(&key);
        g.until(Duration::from_secs(10), "connected", |a| {
            a.sessions[&key].messages.connected
        });
        let starts = |f: &FakeServer| {
            f.phone(id)
                .lock()
                .unwrap()
                .commands
                .iter()
                .filter(|c| c.contains("start-foreground-service"))
                .count()
        };
        let s0 = starts(&f);
        let t0 = Instant::now();
        let mut seen = std::collections::HashSet::new();
        while t0.elapsed() < Duration::from_secs(12) {
            for l in px.links() {
                if l.head_contains(b"localabstract:axross-companion") && seen.insert(l.id) {
                    let l = l.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(300));
                        l.cut(Cut::Rst);
                    });
                }
            }
            g.frame();
        }
        let n = starts(&f) - s0;
        drop(g);
        drop(px);
        f.close_streams(None);
        // exponential backoff from 0.5 s to 15 s: about 5 in 12 s
        assert!(n <= 7, "{n} reconnects (am start with a new token) in 12 s");
    });
}

/// BUG-13: the outbox is keyed by the adb serial (with the android_id).
/// Over Wi-Fi the serial is the phone's address: after a roam (a new DHCP
/// lease, another access point, NAT) `adb connect` gives a new serial and
/// the phone gets an empty outbox - its "?" sends (the text kept "until the
/// phone says") vanish from view, are never asked about again, and the user
/// may write the message anew. The same holds for USB vs Wi-Fi.
#[test]
fn a_wifi_roam_keeps_the_phones_open_sends() {
    chaos(Duration::from_secs(60), || {
        use axross_android_buddy::ui::messages::parse_recipients;
        let f = Arc::new(FakeServer::start());
        let c = FakeCompanion {
            send_delay_ms: 2000,
            ..FakeCompanion::new()
        };
        let id = f.add_phone("192.168.1.5:5555", Phone::default().with_companion(c));
        let mut g = Gui::new(f.addr);
        let key = g.opened();
        g.start_messages(&key);
        g.until(Duration::from_secs(10), "connected", |a| {
            a.sessions[&key].messages.connected
        });
        {
            let m = &mut g.app.sessions.get_mut(&key).unwrap().messages;
            m.to = "+15555215554".into();
            m.text = "Roaming".into();
            m.ask_send(parse_recipients(&m.to.clone()), m.text.clone(), None);
            m.confirm_yes();
        }
        g.until(Duration::from_secs(5), "on disk", |a| {
            !a.sessions[&key].messages.outbox.is_empty()
        });
        g.for_time(Duration::from_millis(400));
        // the Wi-Fi roams: the old address is gone, the phone comes back
        // under its new one
        let phone = f.phone(id);
        f.unplug(id);
        g.until(Duration::from_secs(5), "gone", |a| {
            a.sessions.get(&key).is_none_or(|s| !s.present)
        });
        let id2 = f.add("192.168.1.7:5555", "device", phone);
        let key2 = DeviceKey {
            serial: "192.168.1.7:5555".into(),
            transport_id: Some(id2),
        };
        g.until(Duration::from_secs(5), "listed", |a| {
            a.sessions.contains_key(&key2)
        });
        g.app.selected = Some(key2.clone());
        let key2 = g.opened();
        g.start_messages(&key2);
        g.until(Duration::from_secs(10), "connected again", |a| {
            a.sessions[&key2].messages.connected
        });
        let shown = g.watch(Duration::from_secs(5), |a| {
            !a.sessions[&key2].messages.outbox.is_empty()
        });
        drop(g);
        f.close_streams(None);
        assert!(
            shown,
            "the send made before the roam is not shown for the same phone"
        );
    });
}

/// The phone goes offline, unauthorized, recovery and back (as after a
/// re-enumeration or a revoked key): what ran stops at each change, the
/// state is shown, nothing runs on a phone that can't be used, and it is
/// opened again once it is ready - every frame within budget.
#[test]
fn state_changes_stop_the_work_and_reopen_when_ready() {
    chaos(Duration::from_secs(60), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone(
            "ST1",
            Phone::new("Pixel").with_companion(FakeCompanion::new()),
        );
        let mut g = Gui::new(f.addr);
        let key = g.opened();
        g.start_live(&key);
        g.until(Duration::from_secs(10), "streaming", |a| {
            a.sessions[&key].screen.state == LinkState::Streaming
        });
        for st in ["offline", "unauthorized", "recovery", "offline", "device"] {
            f.set_state(id, st);
            if st != "device" && st != "recovery" {
                g.until(Duration::from_secs(5), st, |a| {
                    a.sessions[&key].device.is_none() && a.sessions[&key].ready().is_none()
                });
                assert!(
                    g.watch(Duration::from_secs(5), |_| phone_threads() == 0),
                    "{st}: workers left: {:?}",
                    buddy_fake::chaos::thread_names()
                );
            }
            g.for_time(Duration::from_millis(200));
        }
        g.until(Duration::from_secs(10), "opened again", |a| {
            a.sessions[&key].device.is_some() && a.sessions[&key].open_error.is_none()
        });
        drop(g);
        f.close_streams(None);
    });
}

/// Chaos BUG-04: a CA overlay whose answer was lost is read again when its
/// phone is opened next - here its result file says it is done, and that is
/// what the user is told (not "not changed", not a stale "unknown").
#[test]
fn an_unknown_overlay_is_read_again_when_its_phone_is_back() {
    chaos(Duration::from_secs(30), || {
        let f = FakeServer::start();
        let work = "/data/local/tmp/buddy-ca-00aa11bb22cc";
        let mut p = Phone::new("Pixel");
        for d in ["/data", "/data/local", "/data/local/tmp", work] {
            p.files
                .insert(d.as_bytes().to_vec(), buddy_fake::Node::dir());
        }
        p.files.insert(
            format!("{work}.result").into_bytes(),
            buddy_fake::Node::file(
                b"BUDDY-CA-START\nBUDDY-CA-ACTIVE /system/etc/security/cacerts 4\nBUDDY-CA-NEW 02639f60.0\nBUDDY-CA-DONE\nBUDDY-CA-END\n",
            ),
        );
        let id = f.add_phone("OVL1", p.clone());
        // the phone's identity as the overlay saw it
        let adb = Adb::new(Server::new(f.addr).unwrap());
        let dev = buddy_device::Device::open(
            &adb,
            &buddy_adb::Transport {
                serial: "OVL1".into(),
                transport_id: Some(id),
            },
            &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
        )
        .unwrap();
        let identity = buddy_device::identity::read(&dev).unwrap();
        drop(dev);
        f.remove(id);
        let mut g = Gui::new(f.addr);
        g.app.overlay_pending.push((
            identity,
            buddy_cert::android::Pending {
                work: work.into(),
                ca_file: "02639f60.0".into(),
            },
        ));
        let id = f.add_phone("OVL1", p);
        let key = g.opened();
        g.until(Duration::from_secs(10), "the overlay read again", |a| {
            a.sessions[&key]
                .notice
                .as_ref()
                .is_some_and(|(t, _)| t.starts_with("System CA (read again)"))
        });
        let (text, err) = g.app.sessions[&key].notice.clone().unwrap();
        assert!(
            !err && text.contains("active until the next restart"),
            "{text}"
        );
        assert!(g.app.overlay_pending.is_empty());
        assert!(
            !f.phone(id)
                .lock()
                .unwrap()
                .files
                .contains_key(format!("{work}.result").as_bytes()),
            "the result file is read away"
        );
        drop(g);
        f.close_streams(None);
    });
}

/// Chaos BUG-15 in the window: taps given while the link stalls are never
/// done later. The one on its way reaches the phone too late and is
/// refused there; the ones queued behind it are dropped here - and the
/// user is told, not left to tap again.
#[test]
fn taps_during_a_stall_are_dropped_and_said() {
    chaos(Duration::from_secs(60), || {
        use axross_android_buddy::link::Cmd2;
        let f = FakeServer::start();
        let id = f.add_phone(
            "STALL1",
            Phone::new("Pixel").with_companion(FakeCompanion::new()),
        );
        let px = ChaosProxy::start(f.addr);
        let mut g = Gui::new(px.addr);
        let key = g.opened();
        g.start_live(&key);
        g.until(Duration::from_secs(10), "streaming", |a| {
            a.sessions[&key].screen.state == LinkState::Streaming
                && a.sessions[&key].screen.frames_shown > 2
        });
        // the control session's link stalls upwards (the first companion
        // link is the control one)
        let control = px
            .links()
            .into_iter()
            .find(|l| l.head_contains(b"localabstract:axross-companion"))
            .unwrap();
        control.set_flow(buddy_fake::chaos::Dir::Up, buddy_fake::chaos::Flow::Hold);
        for i in 0..3 {
            g.app.sessions[&key]
                .screen
                .send(Cmd2::Tap(0.2 + i as f32 * 0.1, 0.5));
            g.for_time(Duration::from_millis(100));
        }
        g.for_time(Duration::from_millis(2500));
        control.release();
        let said = g.watch(Duration::from_secs(10), |a| {
            a.sessions[&key]
                .screen
                .notice
                .as_ref()
                .is_some_and(|(t, e)| {
                    *e && (t.contains("never done late") || t.contains("does not answer"))
                })
        });
        g.for_time(Duration::from_millis(800));
        let done = f
            .phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .inputs
            .iter()
            .filter(|(m, _)| m == "input.tap")
            .count();
        drop(g);
        drop(px);
        f.close_streams(None);
        assert!(said, "the user was not told the taps were dropped");
        assert_eq!(done, 0, "a tap given during the stall was done later");
    });
}

/// Chaos BUG-13, the move: an outbox kept under the older key (the adb
/// serial and android_id) is taken over by the phone's own key when its
/// Messages tab opens - its "?" send is shown, asked about, found sent.
#[test]
fn an_outbox_under_the_old_key_is_taken_over() {
    chaos(Duration::from_secs(40), || {
        use buddy_messages::{Entry, Outbox, Phase, State, Summary};
        let f = FakeServer::start();
        let p = Phone::default().with_companion(FakeCompanion::new());
        let android_id = p.android_id.clone();
        let store = p.companion.as_ref().unwrap().store.clone();
        let id = f.add_phone("OLDKEY1", p);
        // a "?" send of this phone, in the outbox under the old key
        let root = axross_android_buddy::messages::outbox_root();
        let old = Outbox::open(&root, &format!("phone:OLDKEY1:android_id:{android_id}")).unwrap();
        let mut e = Entry::new(vec!["+15555215554".into()], "old key".into(), -1, store, 1);
        e.phase = Phase::Handed;
        e.set_all(State::Unknown);
        old.put(&e).unwrap();
        let mut g = Gui::new(f.addr);
        let key = g.opened();
        g.start_messages(&key);
        g.until(Duration::from_secs(10), "the old send shown", |a| {
            a.sessions[&key]
                .messages
                .outbox
                .iter()
                .any(|x| x.client_ref == e.client_ref)
        });
        assert!(
            old.get(&e.client_ref).unwrap().is_none(),
            "left in the old outbox"
        );
        let shown = g.app.sessions[&key]
            .messages
            .outbox
            .iter()
            .find(|x| x.client_ref == e.client_ref)
            .unwrap()
            .summary();
        assert_ne!(shown, Summary::NotSent);
        let _ = id;
        drop(g);
        f.close_streams(None);
    });
}

/// Chaos BUG-10, the other side: another phone with the same serial is
/// selected too, but gets nothing of the old view and is said to be
/// another phone.
#[test]
fn another_phone_under_the_same_serial_is_said_and_starts_fresh() {
    chaos(Duration::from_secs(40), || {
        let f = Arc::new(FakeServer::start());
        let id = f.add_phone("REPLUG2", Phone::new("Pixel"));
        let mut g = Gui::new(f.addr);
        let key = g.opened();
        g.app.sessions.get_mut(&key).unwrap().tab = Tab::Logcat;
        f.unplug(id);
        g.until(Duration::from_secs(5), "gone", |a| {
            a.sessions.get(&key).is_none_or(|s| !s.present)
        });
        let mut other = Phone::new("Pixel");
        other
            .props
            .insert("ro.build.fingerprint".into(), "other/build:15".into());
        let id2 = f.add("REPLUG2", "device", Arc::new(std::sync::Mutex::new(other)));
        g.until(Duration::from_secs(5), "followed", |a| {
            a.selected
                .as_ref()
                .is_some_and(|k| k.transport_id == Some(id2))
        });
        let key2 = g.opened();
        g.for_time(Duration::from_millis(100));
        let s = &g.app.sessions[&key2];
        let (tab, notice) = (s.tab, s.notice.clone());
        drop(g);
        f.close_streams(None);
        assert_eq!(key2.transport_id, Some(id2));
        assert_ne!(tab, Tab::Logcat, "another phone got the old view");
        assert!(
            notice.is_some_and(|(t, e)| e && t.contains("Another phone")),
            "not said"
        );
    });
}

/// The connection log says why, with the time, for each kind of loss: a
/// phone offline, transport ids changed, a phone gone from the list while
/// the server stayed (the cable or the port first), the server restarted
/// (its list ended, the transports numbered anew) and another adb's server
/// (another version).
#[test]
fn the_connection_log_says_why_a_phone_went() {
    chaos(Duration::from_secs(120), || {
        let f = FakeServer::start();
        let a = f.add_phone("LOGA", Phone::new("Pixel"));
        let b = f.add_phone("LOGB", Phone::new("Pixel_9"));
        let mut g = Gui::new(f.addr);
        g.until(Duration::from_secs(10), "both listed", |a| {
            a.devices.len() == 2
        });
        fn has(a: &App, serial: Option<&str>, part: &str) -> bool {
            a.conn_log
                .notes()
                .any(|n| n.serial.as_deref() == serial && n.text.contains(part))
        }
        f.set_state(b, "offline");
        g.until(Duration::from_secs(10), "offline said", |a| {
            has(a, Some("LOGB"), "state ready → offline")
        });
        f.set_state(b, "device");
        g.until(Duration::from_secs(10), "ready again", |a| {
            has(a, Some("LOGB"), "state offline → ready")
        });
        // the ids swapped (one list): each phone's transport changed
        f.swap_ids(a, b);
        g.until(Duration::from_secs(10), "transport ids said", |a| {
            has(a, Some("LOGA"), "transport id changed (1 → 2)")
                && has(a, Some("LOGB"), "transport id changed (2 → 1)")
        });
        // gone from the list, the server the same: the cable or port first
        let c = f.add_phone("LOGC", Phone::new("Pixel"));
        assert_eq!(c, 3);
        f.remove(2);
        g.until(Duration::from_secs(10), "removed said", |a| {
            has(a, Some("LOGA"), "try another USB cable or port first")
        });
        assert!(
            !g.app
                .conn_log
                .notes()
                .any(|n| n.text.contains(axross_android_buddy::connlog::RESTARTED)),
            "a restart claimed for a phone that left"
        );
        // a restart: the list ends, LOGC's transport 3 becomes 2
        f.restart();
        g.until(Duration::from_secs(20), "the restart said", |a| {
            has(a, None, "numbered anew")
        });
        assert!(has(&g.app, None, "The ADB server went away"));
        assert!(has(&g.app, None, "answers again"));
        // another adb's server: another version
        f.set_version(0x27);
        f.restart();
        g.until(Duration::from_secs(20), "the version said", |a| {
            has(a, None, "its version changed (41 → 39)")
        });
        // what the phone row's tooltip shows: its notes and the server's,
        // with their times
        let about = g.app.conn_log.about("LOGB", 3);
        assert_eq!(about.len(), 3);
        assert!(axross_android_buddy::connlog::line(about[0]).contains(" UTC  "));
        drop(g);
        f.close_streams(None);
    });
}

/// A phone without the companion: the live view mirrors with screenshots
/// and the Messages tab keeps trying to set the companion up - for 60 s
/// the phone is never lost: no device-list reconnect, nothing in the
/// connection log after it was listed, the session open all along.
#[test]
fn a_missing_companion_never_touches_the_adb_link() {
    chaos(Duration::from_secs(120), || {
        let f = FakeServer::start();
        f.add_phone("NOCOMP1", Phone::new("Pixel"));
        let mut g = Gui::new(f.addr);
        let key = g.opened();
        g.start_live(&key);
        g.start_messages(&key);
        g.until(Duration::from_secs(10), "mirroring", |a| {
            a.sessions[&key].screen.state == LinkState::Mirroring
        });
        let tracks = |f: &FakeServer| {
            f.requests()
                .iter()
                .filter(|r| r.starts_with("host:track-devices"))
                .count()
        };
        let (t0, notes0) = (tracks(&f), g.app.conn_log.len());
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            g.frame();
            let s = &g.app.sessions[&key];
            assert!(
                s.present && s.device.is_some() && g.app.server_down.is_none(),
                "the phone was lost after {:?}: {:?}",
                start.elapsed(),
                g.app
                    .conn_log
                    .notes()
                    .map(axross_android_buddy::connlog::line)
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(tracks(&f), t0, "the device list was asked for again");
        assert_eq!(
            g.app.conn_log.len(),
            notes0,
            "{:?}",
            g.app
                .conn_log
                .notes()
                .map(axross_android_buddy::connlog::line)
                .collect::<Vec<_>>()
        );
        // (and it did try the companion meanwhile, more than once)
        assert!(
            f.requests()
                .iter()
                .filter(|r| r.contains("pm path"))
                .count()
                >= 2
                || g.app.sessions[&key].messages.detail.contains("companion"),
            "the messages worker never tried"
        );
        g.app.sessions.get_mut(&key).unwrap().screen.stop();
        g.app.sessions.get_mut(&key).unwrap().messages.stop();
        drop(g);
        f.close_streams(None);
    });
}

/// A server busy with the screenshot mirror answers its watchdog's probes
/// late - later than their deadline - while everything else flows: the
/// phone is never dropped (any answer of the server is its liveness). The
/// old watchdog (2 s, 2 misses, probes only) dropped it after about 10 s.
#[test]
fn a_busy_server_slow_to_answer_its_probes_keeps_the_phone() {
    chaos(Duration::from_secs(120), || {
        let f = FakeServer::start();
        f.add_phone("BUSY1", Phone::new("Pixel"));
        let px = ChaosProxy::start(f.addr);
        let mut g = Gui::new(px.addr);
        let key = g.opened();
        g.start_live(&key);
        g.until(Duration::from_secs(10), "mirroring", |a| {
            let s = &a.sessions[&key].screen;
            s.state == LinkState::Mirroring && s.has_picture()
        });
        let probes = |f: &FakeServer| {
            f.requests()
                .iter()
                .filter(|r| r.as_str() == "host:version")
                .count()
        };
        let p0 = probes(&f);
        px.update(|x| {
            x.slow = Some((
                b"host:version".to_vec(),
                buddy_adb::host::PROBE_DEADLINE + Duration::from_secs(2),
            ))
        });
        // past what three missed probes take
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(35) {
            g.frame();
            assert!(
                g.app.server_down.is_none() && g.app.sessions[&key].present,
                "the phone was dropped after {:?}: {:?}",
                start.elapsed(),
                g.app
                    .conn_log
                    .notes()
                    .map(axross_android_buddy::connlog::line)
                    .collect::<Vec<_>>()
            );
        }
        assert!(
            probes(&f) - p0 >= 3,
            "the probes were not asked: {}",
            probes(&f) - p0
        );
        g.app.sessions.get_mut(&key).unwrap().screen.stop();
        drop(g);
        drop(px);
        f.close_streams(None);
    });
}
