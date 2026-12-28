//! The Tools tab against the fake phone: every quick switch read, set (and
//! read back) and restored from the journal - also by a later run of the
//! program; a switch the phone refuses is said as refused; the bug report's
//! progress, its ZIP (0600, the phone's copy deleted), its cancel and its
//! failures. Every frame within the freeze rule's budget (SPEC section 9),
//! and a kittest run that clicks the real buttons.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::bugreport::BugEvent;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::switches::{self, Change, Journal};
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};

/// The longest a frame may take on the wall clock (a busy machine), and of
/// the GUI thread's CPU.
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
    fn new(f: &FakeServer, dir: &Path) -> Gui {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            dir.to_path_buf(),
        );
        app.settings_file = dir.join("settings.json");
        let mut g = Gui {
            ctx,
            app,
            frames: 0,
        };
        for _ in 0..3 {
            g.frame_uncounted();
        }
        g
    }

    fn frame_uncounted(&mut self) -> (Duration, Duration) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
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

    fn frame(&mut self) {
        let (wall, cpu) = self.frame_uncounted();
        self.frames += 1;
        assert!(wall < FRAME_WALL, "frame {} took {wall:?}", self.frames);
        assert!(cpu < FRAME_CPU, "frame {} used {cpu:?} of CPU", self.frames);
        std::thread::sleep(Duration::from_millis(15));
    }

    fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
            self.frame();
        }
    }

    fn key(&self) -> DeviceKey {
        self.app.selected.clone().unwrap()
    }

    /// The phone opened, the Tools tab shown, every switch read.
    fn tools(&mut self) -> DeviceKey {
        self.until(Duration::from_secs(10), "opened", |a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        });
        let key = self.key();
        // (a network transport asks before the Tools tab opens - review
        // net-2 R4; the user's word, once for this session)
        self.app.wifi.plain_ack.insert(key.serial.clone());
        buddy_adb::gate::set(&key.serial, true);
        self.app.sessions.get_mut(&key).unwrap().tab = Tab::Tools;
        self.until(Duration::from_secs(10), "the switches read", |a| {
            a.sessions[&key].tools.snapshot.is_some()
        });
        key
    }

    fn change(&mut self, key: &DeviceKey, id: &'static str, value: &str) -> Result<(), String> {
        let jobs = self.app.jobs.clone();
        let journal = switches::journal_path(&self.app.settings_file);
        {
            let s = self.app.sessions.get_mut(key).unwrap();
            let dev = s.device.clone().unwrap();
            s.tools.notice = None;
            s.tools.change(
                &jobs,
                key,
                &dev,
                &journal,
                Change {
                    id,
                    value: value.into(),
                },
            );
        }
        self.until(Duration::from_secs(15), "the change", |a| {
            let t = &a.sessions[key].tools;
            !t.busy.contains(id) && t.notice.is_some()
        });
        // (and read again)
        self.until(Duration::from_secs(10), "read again", |a| {
            a.sessions[key].tools.snapshot.is_some()
        });
        let (t, err) = self.app.sessions[key].tools.notice.clone().unwrap();
        if err { Err(t) } else { Ok(()) }
    }

    fn shown(&mut self, key: &DeviceKey, id: &str) -> String {
        // (the read after a change: as long as it takes - on a slow link
        // that is seconds, not a number of frames)
        for _ in 0..5 {
            self.frame();
        }
        self.until(Duration::from_secs(120), "the read after a change", |a| {
            !a.sessions[key].tools.is_reading()
        });
        let s = self.app.sessions[key].tools.snapshot.clone().unwrap();
        s.values[id].clone().unwrap().raw
    }

    fn restore(&mut self, key: &DeviceKey) -> (String, bool) {
        let jobs = self.app.jobs.clone();
        let journal = switches::journal_path(&self.app.settings_file);
        {
            let s = self.app.sessions.get_mut(key).unwrap();
            let dev = s.device.clone().unwrap();
            s.tools.notice = None;
            s.tools.restore(&jobs, key, &dev, &journal);
        }
        self.until(Duration::from_secs(20), "the restore", |a| {
            let t = &a.sessions[key].tools;
            !t.restoring && t.notice.is_some()
        });
        self.app.sessions[key].tools.notice.clone().unwrap()
    }
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "buddy-tools-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn phone_with_values() -> Phone {
    let mut p = Phone::new("Pixel_9");
    let t = &mut p.tools;
    t.set("system", "font_scale", "1.0");
    t.set("system", "screen_off_timeout", "30000");
    t.set("global", "wifi_on", "1");
    t.set("global", "bluetooth_on", "0");
    t.set("global", "mobile_data", "1");
    t.set("global", "airplane_mode_on", "0");
    t.set("global", "development_settings_enabled", "1");
    p
}

/// Every switch: read, set (read back), and the journal's restore puts
/// each back as it was - "null" ones deleted again, not written as values.
#[test]
fn every_switch_reads_sets_and_restores() {
    let f = FakeServer::start();
    let id = f.add_phone("TOOLS1", phone_with_values());
    let dir = temp("all");
    let mut g = Gui::new(&f, &dir);
    let key = g.tools();
    let snap = g.app.sessions[&key].tools.snapshot.clone().unwrap();
    assert_eq!(snap.sdk, 35);
    assert_eq!(snap.density_physical, Some(420));
    for sw in switches::SWITCHES {
        assert!(
            snap.values[sw.id].is_ok(),
            "{}: {:?}",
            sw.id,
            snap.values[sw.id]
        );
    }
    assert_eq!(snap.values["dark"].as_ref().unwrap().on, Some(false));
    assert_eq!(
        snap.values["animations"].as_ref().unwrap().raw,
        "null,null,null"
    );
    assert_eq!(snap.values["density"].as_ref().unwrap().raw, "reset");
    assert!(snap.journal.is_empty());

    // set each
    let plan: &[(&str, &str)] = &[
        ("dark", "yes"),
        ("animations", "0,0,0"),
        ("density", "356"),
        ("font", "1.3"),
        ("timeout", "600000"),
        ("stay_awake", "7"),
        ("show_taps", "1"),
        ("pointer", "1"),
        ("layout_bounds", "true"),
        ("overdraw", "show"),
        ("wifi", "0"),
        ("bluetooth", "1"),
        ("data", "0"),
        ("airplane", "1"),
    ];
    for (sw, v) in plan {
        g.change(&key, sw, v)
            .unwrap_or_else(|e| panic!("{sw}: {e}"));
        assert!(switches::took(sw, v, &g.shown(&key, sw)), "{sw}");
    }
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        assert_eq!(p.tools.night, "yes");
        assert_eq!(p.tools.get("global", "window_animation_scale"), "0");
        assert_eq!(p.tools.get("global", "animator_duration_scale"), "0");
        assert_eq!(p.tools.density_override, Some(356));
        assert_eq!(p.tools.get("system", "font_scale"), "1.3");
        assert_eq!(p.stay_on, "7");
        assert_eq!(
            p.props.get("debug.layout").map(String::as_str),
            Some("true")
        );
        assert_eq!(p.tools.get("global", "airplane_mode_on"), "1");
        // (Android 11+: cmd wifi / cmd bluetooth_manager / cmd connectivity)
        assert!(
            p.commands
                .iter()
                .any(|c| c == "cmd wifi set-wifi-enabled disabled")
        );
        assert!(
            p.commands
                .iter()
                .any(|c| c == "cmd bluetooth_manager enable")
        );
        assert!(
            p.commands
                .iter()
                .any(|c| c == "cmd connectivity airplane-mode enable")
        );
        assert!(
            p.commands
                .iter()
                .any(|c| c == "service call activity 1599295570")
        );
    }
    // the journal: the originals, once each (a second change keeps the first)
    g.change(&key, "font", "0.85").unwrap();
    let journal = Journal::load(&switches::journal_path(&g.app.settings_file)).unwrap();
    assert_eq!(journal.phones.len(), 1);
    let originals = journal.phones.values().next().unwrap();
    assert_eq!(originals.len(), plan.len());
    assert_eq!(originals["font"], "1.0");
    assert_eq!(originals["animations"], "null,null,null");
    assert_eq!(originals["density"], "reset");
    assert_eq!(originals["dark"], "no");
    assert_eq!(originals["layout_bounds"], "");
    // (not the serial: its android_id)
    let phone_id = journal.phones.keys().next().unwrap();
    assert!(phone_id.starts_with("android_id:"), "{phone_id}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(switches::journal_path(&g.app.settings_file)).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }

    // restore
    let (t, err) = g.restore(&key);
    assert!(!err, "{t}");
    assert!(t.contains(&format!("Restored {}", plan.len())), "{t}");
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        assert_eq!(p.tools.night, "no");
        assert_eq!(p.tools.density_override, None);
        assert_eq!(p.tools.get("system", "font_scale"), "1.0");
        assert_eq!(p.tools.get("system", "screen_off_timeout"), "30000");
        // (never set before: deleted again, not "1")
        assert_eq!(p.tools.get("global", "window_animation_scale"), "null");
        assert_eq!(p.tools.get("system", "show_touches"), "null");
        assert_eq!(p.stay_on, "0");
        assert_eq!(p.props.get("debug.layout").map(String::as_str), Some(""));
        assert_eq!(p.tools.get("global", "wifi_on"), "1");
        assert_eq!(p.tools.get("global", "bluetooth_on"), "0");
        assert_eq!(p.tools.get("global", "mobile_data"), "1");
        assert_eq!(p.tools.get("global", "airplane_mode_on"), "0");
    }
    let journal = Journal::load(&switches::journal_path(&g.app.settings_file)).unwrap();
    assert!(journal.phones.is_empty(), "{journal:?}");
    let (t, _) = g.restore(&key);
    assert!(t.contains("Nothing to restore"), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A switch the phone does not let the shell change: said as refused, the
/// value shown is the phone's.
#[test]
fn a_refused_switch_is_said_never_shown_as_done() {
    let f = FakeServer::start();
    let mut p = phone_with_values();
    p.tools.refuse.insert("bluetooth".into());
    p.tools.refuse.insert("night".into());
    let id = f.add_phone("TOOLS2", p);
    let dir = temp("refused");
    let mut g = Gui::new(&f, &dir);
    let key = g.tools();
    let e = g.change(&key, "bluetooth", "1").unwrap_err();
    assert!(e.contains("not allowed from ADB on this phone"), "{e}");
    assert_eq!(g.shown(&key, "bluetooth"), "0");
    let e = g.change(&key, "dark", "yes").unwrap_err();
    assert!(e.contains("refused"), "{e}");
    assert_eq!(f.phone(id).lock().unwrap().tools.night, "no");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the shell may not do on this Android is locked with the reason:
/// airplane mode before Android 11, the dark theme before 10; Wi-Fi and
/// airplane mode over wireless debugging.
#[test]
fn locks_per_android_version_and_connection() {
    let f = FakeServer::start();
    let mut p = phone_with_values();
    p.props.insert("ro.build.version.sdk".into(), "28".into());
    let id3 = f.add_phone("TOOLS3", p);
    let dir = temp("locks");
    let mut g = Gui::new(&f, &dir);
    let key = g.tools();
    let snap = g.app.sessions[&key].tools.snapshot.clone().unwrap();
    let why = |id: &str| snap.values[id].as_ref().unwrap().locked.clone();
    assert!(why("airplane").unwrap().contains("Android 10 and older"));
    assert!(why("dark").unwrap().contains("Android 10"));
    assert!(why("wifi").is_none());
    let e = g.change(&key, "airplane", "1").unwrap_err();
    assert!(e.contains("Android 10 and older"), "{e}");
    // (Android 10 and older: svc wifi)
    g.change(&key, "wifi", "0").unwrap();
    assert!(
        f.phone(id3)
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|c| c == "svc wifi disable")
    );

    let f2 = FakeServer::start();
    f2.add_phone("192.168.1.5:5555", phone_with_values());
    let mut g2 = Gui::new(&f2, &dir);
    let key2 = g2.tools();
    let snap = g2.app.sessions[&key2].tools.snapshot.clone().unwrap();
    assert!(
        snap.values["wifi"]
            .as_ref()
            .unwrap()
            .locked
            .as_ref()
            .unwrap()
            .contains("wireless")
    );
    assert!(snap.values["data"].as_ref().unwrap().locked.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The journal outlives the program: a later run restores what an earlier
/// one changed (a crash, a quit before restoring).
#[test]
fn a_later_run_restores_from_the_journal() {
    let f = FakeServer::start();
    let id = f.add_phone("TOOLS4", phone_with_values());
    let dir = temp("later");
    {
        let mut g = Gui::new(&f, &dir);
        let key = g.tools();
        g.change(&key, "show_taps", "1").unwrap();
        g.change(&key, "timeout", "1800000").unwrap();
    }
    assert_eq!(
        f.phone(id)
            .lock()
            .unwrap()
            .tools
            .get("system", "show_touches"),
        "1"
    );
    let mut g = Gui::new(&f, &dir);
    let key = g.tools();
    let snap = g.app.sessions[&key].tools.snapshot.clone().unwrap();
    assert_eq!(snap.journal.len(), 2, "{:?}", snap.journal);
    let (t, err) = g.restore(&key);
    assert!(!err, "{t}");
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert_eq!(p.tools.get("system", "show_touches"), "null");
    assert_eq!(p.tools.get("system", "screen_off_timeout"), "30000");
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A journal that can't be read is never overwritten: changes are refused
/// until it is fixed.
#[test]
fn a_broken_journal_is_never_overwritten() {
    let f = FakeServer::start();
    f.add_phone("TOOLS5", phone_with_values());
    let dir = temp("broken");
    std::fs::write(dir.join("switch-journal.json"), b"{not json").unwrap();
    let mut g = Gui::new(&f, &dir);
    let key = g.tools();
    let snap = g.app.sessions[&key].tools.snapshot.clone().unwrap();
    assert!(snap.journal_error.is_some());
    let e = g.change(&key, "show_taps", "1").unwrap_err();
    assert!(e.contains("journal"), "{e}");
    assert_eq!(
        std::fs::read(dir.join("switch-journal.json")).unwrap(),
        b"{not json"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- bug report

fn bug_until_end(g: &mut Gui, key: &DeviceKey, limit: Duration) -> BugEvent {
    let mut saw_gathering = false;
    let mut saw_pulling = false;
    let t = Instant::now();
    loop {
        g.frame();
        let tools = &g.app.sessions[key].tools;
        if let Some(b) = &tools.bug {
            saw_gathering |= b.gathering.is_some();
            saw_pulling |= b.pulling.is_some();
        }
        if tools.bug.is_none() && tools.bug_result.is_some() {
            let r = tools.bug_result.clone().unwrap();
            if matches!(r, BugEvent::Done { .. }) {
                assert!(saw_gathering, "no progress shown");
                let _ = saw_pulling;
            }
            return r;
        }
        assert!(t.elapsed() < limit, "the bug report did not end");
    }
}

fn start_bug(g: &mut Gui, key: &DeviceKey, dir: &Path) {
    g.until(Duration::from_secs(10), "the estimate", |a| {
        a.sessions[key].tools.estimate.is_some()
    });
    let jobs = g.app.jobs.clone();
    let s = g.app.sessions.get_mut(key).unwrap();
    let dev = s.device.clone().unwrap();
    s.tools.folder = dir.display().to_string();
    s.tools.start_bugreport(&jobs, key, &dev);
}

/// The ZIP comes with progress, is saved 0600 under a name without the
/// serial, and the phone's copy is deleted.
#[test]
fn a_bug_report_with_progress_into_a_private_zip() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.tools.bugreport.steps = 10;
    p.tools.bugreport.step_ms = 60;
    p.tools.bugreport.zip_size = 300_000;
    p.tools.bugreport.earlier = vec![("bugreport-old.zip".into(), 20 << 20)];
    let id = f.add_phone("BUGSERIAL1", p);
    let dir = temp("bug");
    let mut g = Gui::new(&f, &dir);
    // (the reports' own folder: the settings are saved beside them)
    let rep = dir.join("reports");
    std::fs::create_dir_all(&rep).unwrap();
    let key = g.tools();
    start_bug(&mut g, &key, &rep);
    let est = g.app.sessions[&key]
        .tools
        .estimate
        .clone()
        .unwrap()
        .unwrap();
    assert_eq!(est.0, (20u64 << 20) * 8 / 10);
    assert!(est.2.contains("earlier"));
    let r = bug_until_end(&mut g, &key, Duration::from_secs(20));
    let BugEvent::Done { path, size, note } = r else {
        panic!("{r:?}")
    };
    assert_eq!(size, 300_000);
    assert!(note.is_none(), "{note:?}");
    assert_eq!(path.parent().unwrap(), rep);
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("bugreport-phone-") && name.ends_with(".zip"),
        "{name}"
    );
    assert!(!name.contains("BUGSERIAL1"));
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"PK\x03\x04"));
    assert_eq!(bytes, buddy_fake::tools::fake_zip(300_000));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // no part file left; the phone's copy gone
    let left: Vec<_> = std::fs::read_dir(&rep)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".part"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let p = f.phone(id);
    assert!(
        !p.lock()
            .unwrap()
            .files
            .keys()
            .any(|k| k.ends_with(b".zip") && k.starts_with(b"/data/user_de")),
        "the phone's copy is still there"
    );
    // a second one: a new name, never over the first
    start_bug(&mut g, &key, &rep);
    let BugEvent::Done { path: second, .. } = bug_until_end(&mut g, &key, Duration::from_secs(20))
    else {
        panic!()
    };
    assert_ne!(second, path);
    assert!(path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cancel ends it at once: no file here, the phone's run told (its stream
/// closed), the note honest about Android finishing it.
#[test]
fn a_bug_report_cancelled_leaves_nothing() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.tools.bugreport.steps = 100;
    p.tools.bugreport.step_ms = 100;
    let id = f.add_phone("BUG2", p);
    let dir = temp("bugcancel");
    let mut g = Gui::new(&f, &dir);
    // (the reports' own folder: the settings are saved beside them)
    let rep = dir.join("reports");
    std::fs::create_dir_all(&rep).unwrap();
    let key = g.tools();
    start_bug(&mut g, &key, &rep);
    g.until(Duration::from_secs(10), "gathering", |a| {
        a.sessions[&key]
            .tools
            .bug
            .as_ref()
            .is_some_and(|b| b.gathering.is_some())
    });
    let t = Instant::now();
    g.app
        .sessions
        .get_mut(&key)
        .unwrap()
        .tools
        .cancel_bugreport();
    let r = bug_until_end(&mut g, &key, Duration::from_secs(5));
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "the cancel took {:?}",
        t.elapsed()
    );
    let BugEvent::Cancelled(note) = r else {
        panic!("{r:?}")
    };
    assert!(note.contains("nothing was saved"), "{note}");
    assert!(note.contains("background"), "{note}");
    assert_eq!(
        std::fs::read_dir(&rep).unwrap().count(),
        0,
        "a file was left"
    );
    g.until(Duration::from_secs(5), "the phone saw the end", |_| {
        f.phone(id).lock().unwrap().tools.bugreport.cancelled == 1
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// The phone's FAIL, a phone without bugreportz, a folder that is not one:
/// each said, nothing left behind.
#[test]
fn bug_report_failures_are_said() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.tools.bugreport.fail = Some("dumpstate failed: no space".into());
    let id = f.add_phone("BUG3", p);
    let dir = temp("bugfail");
    let mut g = Gui::new(&f, &dir);
    // (the reports' own folder: the settings are saved beside them)
    let rep = dir.join("reports");
    std::fs::create_dir_all(&rep).unwrap();
    let key = g.tools();
    start_bug(&mut g, &key, &rep);
    let r = bug_until_end(&mut g, &key, Duration::from_secs(10));
    assert!(
        matches!(&r, BugEvent::Failed(e) if e.contains("no space")),
        "{r:?}"
    );
    assert_eq!(std::fs::read_dir(&rep).unwrap().count(), 0);

    // no bugreportz
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        p.tools.bugreport.fail = None;
        p.tools.bugreport.missing = true;
    }
    start_bug(&mut g, &key, &rep);
    let r = bug_until_end(&mut g, &key, Duration::from_secs(10));
    assert!(
        matches!(&r, BugEvent::Failed(e) if e.contains("bugreportz")),
        "{r:?}"
    );
    assert_eq!(std::fs::read_dir(&rep).unwrap().count(), 0);

    // a folder that does not exist
    f.phone(id).lock().unwrap().tools.bugreport.missing = false;
    start_bug(&mut g, &key, &rep.join("nope"));
    let r = bug_until_end(&mut g, &key, Duration::from_secs(10));
    assert!(
        matches!(&r, BugEvent::Failed(e) if e.contains("nope")),
        "{r:?}"
    );
    assert_eq!(
        f.phone(id).lock().unwrap().tools.bugreport.started,
        1,
        "gathered for nothing"
    );

    // Android 6: said before anything runs
    f.phone(id)
        .lock()
        .unwrap()
        .props
        .insert("ro.build.version.sdk".into(), "23".into());
    g.app.sessions.get_mut(&key).unwrap().tools.estimate = None;
    g.until(Duration::from_secs(10), "the estimate says why", |a| {
        a.sessions[&key]
            .tools
            .estimate
            .as_ref()
            .is_some_and(|e| e.as_ref().is_err_and(|e| e.contains("Android 7")))
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// The phone unplugged mid-report: cancelled, nothing saved, the window
/// says so - never a hang.
#[test]
fn a_bug_report_ends_when_the_phone_goes() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.tools.bugreport.steps = 100;
    p.tools.bugreport.step_ms = 100;
    let id = f.add_phone("BUG4", p);
    let dir = temp("bugunplug");
    let mut g = Gui::new(&f, &dir);
    // (the reports' own folder: the settings are saved beside them)
    let rep = dir.join("reports");
    std::fs::create_dir_all(&rep).unwrap();
    let key = g.tools();
    start_bug(&mut g, &key, &rep);
    g.until(Duration::from_secs(10), "gathering", |a| {
        a.sessions[&key]
            .tools
            .bug
            .as_ref()
            .is_some_and(|b| b.gathering.is_some())
    });
    f.unplug(id);
    g.until(Duration::from_secs(10), "ended", |a| {
        a.sessions.get(&key).is_none_or(|s| s.tools.bug.is_none())
    });
    for _ in 0..40 {
        g.frame();
    }
    let parts: Vec<_> = std::fs::read_dir(&rep).unwrap().collect();
    assert!(parts.is_empty(), "{parts:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- kittest

mod kittest_ui {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    type State = Option<App>;

    fn harness(addr: std::net::SocketAddr, dir: PathBuf) -> Harness<'static, State> {
        Harness::builder()
            .with_size([1300.0, 1000.0])
            .allow_missing_glyphs()
            .build_ui_state(
                move |ui, app: &mut State| {
                    let app = app.get_or_insert_with(|| {
                        let mut a = App::with_settings(
                            ui.ctx(),
                            Adb::new(Server::new(addr).unwrap()),
                            dir.clone(),
                            Default::default(),
                        );
                        a.settings_file = dir.join("settings.json");
                        a
                    });
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                None,
            )
    }

    /// Steps until `done`, each within the frame budget.
    fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
        let t = Instant::now();
        while !h.state().as_ref().is_some_and(&done) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "not within 20 s: {what}"
            );
            let f = Instant::now();
            h.step();
            assert!(f.elapsed() < FRAME_WALL, "a frame took {:?}", f.elapsed());
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn steps(h: &mut Harness<'_, State>, n: usize) {
        for _ in 0..n {
            let f = Instant::now();
            h.step();
            assert!(f.elapsed() < FRAME_WALL, "a frame took {:?}", f.elapsed());
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// The real buttons: the Tools tab, "Turn on" for "Show taps", the
    /// restore button, a bug report - the GUI never waits for the phone.
    #[test]
    fn the_tools_tab_by_its_buttons() {
        let f = FakeServer::start();
        let mut p = phone_with_values();
        // (every answer a little slow: the frames must not feel it)
        p.shell_delay_ms = 40;
        p.tools.bugreport.step_ms = 30;
        let id = f.add_phone("KIT1", p);
        let dir = temp("kit");
        let mut h = harness(f.addr, dir.clone());
        until(&mut h, "opened", |a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        });
        h.get_by_label("Quick tools").click();
        // (0.2.0: the page's buttons pressed as a screen reader presses them -
        // the design's 32 pt rows may reach below the test window's fold)
        until(&mut h, "read", |a| {
            a.sessions.values().next().unwrap().tools.snapshot.is_some()
        });
        steps(&mut h, 3);
        assert!(h.query_by_label("Quick switches").is_some());
        assert!(h.query_by_label_contains("Personal data").is_some());
        assert!(
            h.query_by_label_contains("never uploads it anywhere")
                .is_some()
        );
        // "Show taps" is off: its row's button says "Turn on". The rows'
        // toggles in order: dark, animations, stay awake, show taps...
        let order: Vec<&str> = switches::SWITCHES
            .iter()
            .filter(|s| s.kind == switches::Kind::Toggle)
            .map(|s| s.id)
            .collect();
        let snap = h
            .state()
            .as_ref()
            .unwrap()
            .sessions
            .values()
            .next()
            .unwrap()
            .tools
            .snapshot
            .clone()
            .unwrap();
        let mut n = 0;
        for sid in &order {
            if *sid == "show_taps" {
                break;
            }
            // (a locked one's button is there too, greyed)
            let c = snap.values[sid].as_ref().unwrap();
            if c.on == Some(false) {
                n += 1;
            }
        }
        h.query_all_by_label("Turn on")
            .nth(n)
            .unwrap()
            .click_accesskit();
        until(&mut h, "show taps on", |_| {
            f.phone(id)
                .lock()
                .unwrap()
                .tools
                .get("system", "show_touches")
                == "1"
        });
        until(&mut h, "read back", |a| {
            let t = &a.sessions.values().next().unwrap().tools;
            t.busy.is_empty()
                && t.snapshot
                    .as_ref()
                    .is_some_and(|s| s.journal.iter().any(|j| j == "show_taps"))
        });
        steps(&mut h, 3);
        h.get_by_label_contains("Restore what buddy changed (1)")
            .click_accesskit();
        until(&mut h, "restored", |_| {
            f.phone(id)
                .lock()
                .unwrap()
                .tools
                .get("system", "show_touches")
                == "null"
        });
        // the bug report, by its button
        until(&mut h, "the estimate", |a| {
            a.sessions.values().next().unwrap().tools.estimate.is_some()
        });
        {
            let a = h.state_mut().as_mut().unwrap();
            a.sessions.values_mut().next().unwrap().tools.folder = dir.display().to_string();
        }
        steps(&mut h, 2);
        h.get_by_label("🐞 Make a bug report").click_accesskit();
        until(&mut h, "saved", |a| {
            matches!(
                a.sessions.values().next().unwrap().tools.bug_result,
                Some(BugEvent::Done { .. })
            )
        });
        steps(&mut h, 2);
        assert!(h.query_by_label_contains("readable by you only").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ------------------------------------------------- over the phone's own network

/// The Tools tab over a Bluetooth-like link (a network transport, one shared
/// wire, 40 ms, 300 kB/s; review net-1): every switch read within a bound
/// (they are read several at a time, the latency paid together), a change
/// read back, a bug report of a megabyte through the same wire - the
/// frames stay within their budgets all the while.
#[test]
fn the_switches_and_a_bug_report_work_over_a_bluetooth_link() {
    let f = FakeServer::start()
        .with_link(Duration::from_millis(40), 300_000)
        .with_shared_link();
    let mut p = Phone::new("Pixel_9");
    p.tools.bugreport.steps = 6;
    p.tools.bugreport.step_ms = 60;
    p.tools.bugreport.zip_size = 1_000_000;
    f.add_phone("192.168.44.1:5555", p);
    let dir = temp("btbug");
    let mut g = Gui::new(&f, &dir);
    let rep = dir.join("reports");
    std::fs::create_dir_all(&rep).unwrap();
    let t = Instant::now();
    let key = g.tools();
    // twenty-odd round trips in series would be many seconds at this link
    assert!(
        t.elapsed() < Duration::from_secs(9),
        "the switches took {:?}",
        t.elapsed()
    );
    // a change and its read back
    g.change(&key, "stay_awake", "7").unwrap();
    assert!(switches::took(
        "stay_awake",
        "7",
        &g.shown(&key, "stay_awake")
    ));
    // the bug report: gathered, pulled through the shared wire, whole
    start_bug(&mut g, &key, &rep);
    let r = bug_until_end(&mut g, &key, Duration::from_secs(60));
    let BugEvent::Done { path, size, note } = r else {
        panic!("{r:?}")
    };
    assert_eq!(size, 1_000_000);
    assert!(note.is_none(), "{note:?}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        buddy_fake::tools::fake_zip(1_000_000)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
