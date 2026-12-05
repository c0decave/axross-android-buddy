//! The Backup tab in the real window (egui_kittest: clicks by the names a
//! screen reader hears) against the fake phone and companion: a dry run,
//! a backup, an export and the call log - every frame within its time
//! budget while the work runs on its jobs (the GUI never waits: SPEC
//! section 9), and the privacy mode hiding numbers and names.
// (0.2.0: buttons are pressed as a screen reader presses them -
// click_accesskit - a page of the design's 32 pt rows may reach below the
// test window's fold; what is asserted is unchanged)
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCall, FakeCompanion, FakeServer, Node, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

/// The most CPU time one frame's thread may use (a debug build, a busy
/// machine: generous - a blocking call takes seconds here, the fake phone
/// being slowed down).
const FRAME_CPU: Duration = Duration::from_millis(120);
/// ... and the wall clock, more generous still (other builds share the
/// machine; buddy-adb's guard panics at once on a blocking call anyway).
const FRAME_WALL: Duration = Duration::from_secs(2);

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

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("buddy-bgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The program's state (the backup's settings) in a folder of the tests'
/// own, for every test of this binary (set once, before any worker reads
/// it).
fn state_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let d = tmpdir("state");
        // SAFETY: set once, before any worker of this binary reads it
        unsafe { std::env::set_var("BUDDY_STATE_DIR", &d) };
        d
    })
    .clone()
}

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 900.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home.clone(),
                        Default::default(),
                    );
                    a.settings_file = home.join(".buddy-settings.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

/// One frame, measured.
fn step(h: &mut Harness<'_, State>, worst: &mut Duration) {
    let (t, c) = (Instant::now(), thread_cpu());
    h.step();
    let (wall, cpu) = (t.elapsed(), thread_cpu().saturating_sub(c));
    *worst = (*worst).max(cpu);
    assert!(cpu < FRAME_CPU, "a frame used {cpu:?} of CPU");
    assert!(wall < FRAME_WALL, "a frame took {wall:?}");
    std::thread::sleep(Duration::from_millis(10));
}

fn until(
    h: &mut Harness<'_, State>,
    worst: &mut Duration,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(
            t.elapsed() < Duration::from_secs(40),
            "not within 40 s: {what}"
        );
        step(h, worst);
    }
    step(h, worst);
    step(h, worst);
}

fn has(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn has_text(h: &Harness<'_, State>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

fn phone() -> Phone {
    let mut c = FakeCompanion::new();
    c.part_data.insert(1, ("image/png".into(), b"png".to_vec()));
    let mut p = Phone::new("Pixel_8").with_companion(c);
    for k in 0..40u32 {
        let path = format!("/sdcard/DCIM/Camera/IMG_{k:04}.jpg");
        p.files.insert(
            path.into_bytes(),
            Node::File {
                data: vec![k as u8; 30_000],
                mode: 0o660,
                mtime: 1_700_000_000 + k,
            },
        );
    }
    p.files.insert(b"/sdcard/DCIM/Camera".to_vec(), Node::dir());
    // (a slow phone: the backup takes many frames)
    p.sync_delay_us = 2_000;
    p.call_log = vec![
        FakeCall {
            id: 1,
            number: Some("+15557654321".into()),
            name: Some("Grace Hopper".into()),
            kind: 1,
            date: 1_700_000_000_000,
            duration: 61,
            account: Some("1".into()),
            video: false,
        },
        FakeCall {
            id: 2,
            number: Some("+15551112222".into()),
            name: None,
            kind: 3,
            date: 1_700_000_500_000,
            duration: 0,
            account: Some("1".into()),
            video: false,
        },
    ];
    p
}

#[test]
fn the_backup_tab_backs_up_exports_and_shows_the_call_log_without_a_slow_frame() {
    let _state = state_dir();
    let f = FakeServer::start();
    let tid = f.add_phone("BG1", phone());
    let home = tmpdir("home");
    let mut h = harness(f.addr, home.clone());
    let mut worst = Duration::ZERO;
    until(&mut h, &mut worst, "the phone opened", |h| {
        app(h).sessions.values().any(|s| s.device.is_some())
    });
    let key: DeviceKey = app(&h).selected.clone().unwrap();
    {
        let s = app_mut(&mut h).sessions.get_mut(&key).unwrap();
        s.messages.allow_unpinned = true;
    }
    h.get_by_label("Backup").click_accesskit();
    until(&mut h, &mut worst, "the backup settings read", |h| {
        app(h).sessions[&key].backup.state.is_some()
    });
    assert!(has(&h, "Camera"), "the known folders are listed");
    // (then looked for on the phone, on a job)
    until(&mut h, &mut worst, "the folders looked for", |h| {
        has_text(h, "not on this phone")
    });
    // the folder, the dry run
    h.get_by_label("Use the Files tab's folder")
        .click_accesskit();
    step(&mut h, &mut worst);
    h.get_by_label("What would be copied").click_accesskit();
    until(&mut h, &mut worst, "the plan", |h| {
        app(h).sessions[&key].backup.plan.is_some()
    });
    assert!(has_text(&h, "40 new, 0 changed"));
    assert!(
        !home.join("Phone backups").exists(),
        "a dry run writes nothing"
    );
    // the backup: many frames, each within its budget
    h.get_by_label("Back up now").click_accesskit();
    step(&mut h, &mut worst);
    step(&mut h, &mut worst);
    assert!(has(&h, "Cancel"), "the run can be cancelled");
    until(&mut h, &mut worst, "the backup", |h| {
        app(h).sessions[&key].backup.outcome.is_some()
    });
    let o = app(&h).sessions[&key]
        .backup
        .outcome
        .clone()
        .unwrap()
        .unwrap();
    assert_eq!((o.copied, o.failed()), (40, 0), "{o:?}");
    assert!(has_text(&h, "40 copied"));
    let id = app(&h).sessions[&key].backup.phone.clone().unwrap();
    assert!(
        home.join("Phone backups")
            .join(id.folder())
            .join("Camera/Camera/IMG_0039.jpg")
            .exists()
    );
    // the settings were kept for the phone
    until(&mut h, &mut worst, "the state file", |_| {
        axross_android_buddy::backup::load_state(&id)
            .config
            .target
            .is_some()
    });

    // the export
    h.get_by_label("Messages & contacts").click_accesskit();
    step(&mut h, &mut worst);
    assert!(has_text(&h, "personal data"));
    h.get_by_label("Export").click_accesskit();
    until(&mut h, &mut worst, "the export", |h| {
        app(h).sessions[&key].backup.exported.is_some()
    });
    let w = app(&h).sessions[&key]
        .backup
        .exported
        .clone()
        .unwrap()
        .unwrap();
    assert_eq!(w.sms, 3);
    assert!(w.dir.join("sms-backup.xml").exists());
    assert!(has_text(&h, "Not in the export"));

    // the call log, and the privacy mode
    h.get_by_label("Call log").click_accesskit();
    step(&mut h, &mut worst);
    h.get_by_label("Read the call log").click_accesskit();
    until(&mut h, &mut worst, "the call log", |h| {
        app(h).sessions[&key].backup.calls.is_some()
    });
    assert!(has(&h, "+15557654321"));
    assert!(has(&h, "Grace Hopper"));
    assert!(has(&h, "missed"));
    app_mut(&mut h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .messages
        .privacy = true;
    step(&mut h, &mut worst);
    step(&mut h, &mut worst);
    assert!(!has(&h, "+15557654321"), "privacy mode hides the number");
    assert!(!has(&h, "Grace Hopper"), "... and the name");
    assert!(has(&h, "•••21"));
    // the filter
    app_mut(&mut h)
        .sessions
        .get_mut(&key)
        .unwrap()
        .messages
        .privacy = false;
    // (the filter comes first; the list's rows say "missed" too)
    h.query_all_by_label("missed")
        .next()
        .unwrap()
        .click_accesskit();
    step(&mut h, &mut worst);
    step(&mut h, &mut worst);
    assert!(!has(&h, "Grace Hopper"));
    assert!(has(&h, "+15551112222"));
    let _ = f.phone(tid);
    eprintln!("worst frame CPU: {worst:?}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_phone_that_stops_answering_never_holds_a_frame_and_cancel_ends_the_wait() {
    let _state = state_dir();
    let f = FakeServer::start();
    let tid = f.add_phone("BG2", phone());
    let home = tmpdir("mute-home");
    let mut h = harness(f.addr, home.clone());
    let mut worst = Duration::ZERO;
    until(&mut h, &mut worst, "the phone opened", |h| {
        app(h).sessions.values().any(|s| s.device.is_some())
    });
    let key: DeviceKey = app(&h).selected.clone().unwrap();
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Backup;
    until(&mut h, &mut worst, "the backup settings read", |h| {
        app(h).sessions[&key].backup.state.is_some()
    });
    h.get_by_label("Use the Files tab's folder")
        .click_accesskit();
    step(&mut h, &mut worst);
    // the phone stops answering its file reads
    f.phone(tid).lock().unwrap().sync_delay_us = 30_000_000;
    h.get_by_label("What would be copied").click_accesskit();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) {
        step(&mut h, &mut worst);
    }
    assert!(has(&h, "Cancel"), "still waiting for the phone");
    h.get_by_label("Cancel").click_accesskit();
    until(&mut h, &mut worst, "the cancel", |h| !has(h, "Cancel"));
    f.phone(tid).lock().unwrap().sync_delay_us = 0;
    let _ = std::fs::remove_dir_all(&home);
}

/// "Run when this phone connects": off by default (opening the phone runs
/// nothing); on, the phone's backup runs as soon as it is opened - the
/// Backup tab need not be shown.
#[test]
fn run_on_connect_only_when_turned_on() {
    let _state = state_dir();
    let home = tmpdir("auto-home");
    let target = home.join("Backups");
    for (serial, auto) in [("BG3", false), ("BG4", true)] {
        let f = FakeServer::start();
        let p = phone();
        let id = axross_android_buddy::backup::PhoneId::new("FAKESERIAL", &p.android_id, "Pixel_8");
        let st = axross_android_buddy::backup::PhoneState {
            config: axross_android_buddy::backup::Config {
                target: Some(target.clone()),
                auto,
                ..Default::default()
            },
            interrupted: false,
            last: None,
        };
        axross_android_buddy::backup::save_state(&id, &st).unwrap();
        f.add_phone(serial, p);
        let mut h = harness(f.addr, home.clone());
        let mut worst = Duration::ZERO;
        until(&mut h, &mut worst, "the phone opened", |h| {
            app(h).sessions.values().any(|s| s.device.is_some())
        });
        let key: DeviceKey = app(&h).selected.clone().unwrap();
        if auto {
            until(&mut h, &mut worst, "the backup on connect", |h| {
                app(h).sessions[&key].backup.outcome.is_some()
            });
            let o = app(&h).sessions[&key]
                .backup
                .outcome
                .clone()
                .unwrap()
                .unwrap();
            assert_eq!(o.copied, 40, "{o:?}");
            assert_eq!(
                app(&h).sessions[&key].tab,
                Tab::Files,
                "no tab was switched"
            );
        } else {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(2) {
                step(&mut h, &mut worst);
            }
            assert!(app(&h).sessions[&key].backup.outcome.is_none());
            assert!(!target.join(id.folder()).exists(), "nothing ran");
        }
    }
    let _ = std::fs::remove_dir_all(&home);
}
