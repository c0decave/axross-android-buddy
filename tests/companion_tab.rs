//! The Companion tab against the fake phone and its fake companion: not
//! installed, older than needed, an unknown build (accepted with one
//! click), connected (the test of the connection: hello's revision and
//! switches), a permission missing (granted over ADB on a click), a switch
//! off (opened on the phone, never switched from here), the Settings pages
//! opened per Android version, the uninstall asked first, the diagnostics
//! without anything personal - and the Device info tab's one line with the
//! way to the tab. Every frame within its CPU and wall budget: the reads
//! run on workers.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::companion_status::{Install, Perm};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_companion::setup::NEEDED_RELEASE;
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

const PKG: &str = "io.github.c0decave.axross.companion";
/// A frame's budgets (the freeze rule): CPU on this thread, and the wall.
const FRAME_CPU: Duration = Duration::from_millis(60);
const FRAME_WALL: Duration = Duration::from_millis(400);
/// A wait on the workers fails only after this (a loaded machine).
const WAIT: Duration = Duration::from_secs(40);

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

fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 1000.0])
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

/// One frame, timed (the first frames build the fonts: not counted).
fn step(h: &mut Harness<'_, State>, n: &mut u32) {
    let (t, cpu) = (Instant::now(), thread_cpu());
    h.step();
    let (wall, cpu) = (t.elapsed(), thread_cpu().saturating_sub(cpu));
    *n += 1;
    if *n > 3 {
        assert!(cpu < FRAME_CPU, "a frame used {cpu:?} of CPU");
        assert!(wall < FRAME_WALL, "a frame took {wall:?}");
    }
    std::thread::sleep(Duration::from_millis(15));
}

struct T {
    h: Harness<'static, State>,
    n: u32,
    key: DeviceKey,
}

impl T {
    fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let t = Instant::now();
        while !self.h.state().as_ref().is_some_and(&done) {
            assert!(t.elapsed() < WAIT, "not within {WAIT:?}: {what}");
            step(&mut self.h, &mut self.n);
        }
    }

    fn frames(&mut self, k: u32) {
        for _ in 0..k {
            step(&mut self.h, &mut self.n);
        }
    }

    fn app(&mut self) -> &mut App {
        self.h.state_mut().as_mut().unwrap()
    }

    fn pane(&mut self) -> &mut axross_android_buddy::ui::companion_tab::CompanionPane {
        let key = self.key.clone();
        &mut self.app().sessions.get_mut(&key).unwrap().companion
    }

    fn probe(&mut self) -> axross_android_buddy::companion_status::Probe {
        self.pane().probe.clone().unwrap()
    }

    fn click(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.frames(2);
    }

    fn has(&self, text: &str) -> bool {
        self.h.query_all_by_label_contains(text).next().is_some()
    }
}

/// A phone opened on the Companion tab (`unpinned`: the tests' fake APK
/// is taken as a build the user accepted).
fn open(f: &FakeServer, phone: Phone, unpinned: bool) -> (T, u64) {
    let id = f.add_phone("COMP1", phone);
    let h = harness(f.addr);
    let mut t = T {
        h,
        n: 0,
        key: DeviceKey {
            serial: String::new(),
            transport_id: None,
        },
    };
    t.until("opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    t.key = t.app().selected.clone().unwrap();
    let key = t.key.clone();
    {
        let s = t.app().sessions.get_mut(&key).unwrap();
        s.screen.allow_unpinned = unpinned;
        s.messages.allow_unpinned = unpinned;
        s.tab = Tab::Companion;
    }
    t.until("read", |a| a.sessions[&key].companion.probe.is_some());
    t.frames(3);
    (t, id)
}

fn commands(f: &FakeServer, id: u64) -> Vec<String> {
    f.phone(id).lock().unwrap().commands.clone()
}

fn version(phone: Phone, v: &str) -> Phone {
    let mut phone = phone;
    for p in &mut phone.packages {
        if p.name == PKG {
            p.version_name = v.into();
        }
    }
    phone
}

#[test]
fn not_installed_offers_the_install() {
    let f = FakeServer::start();
    let (mut t, _) = open(&f, Phone::new("Pixel_9"), true);
    assert_eq!(t.probe().install, Install::Missing);
    assert!(t.has("not installed"), "the reason said");
    // (the install: the APK beside the program, or the pinned download)
    assert!(
        t.has(&format!("Install {NEEDED_RELEASE}")),
        "an install offered"
    );
    assert!(t.h.query_by_label("Uninstall…").is_none());
    // the Device info's line, and its way to the tab
    let key = t.key.clone();
    t.app().sessions.get_mut(&key).unwrap().tab = Tab::Info;
    t.frames(3);
    assert!(t.has("Companion: not installed"));
    t.click("Companion tab →");
    assert_eq!(t.app().sessions[&key].tab, Tab::Companion);
}

#[test]
fn older_than_needed_says_so_and_offers_the_update() {
    let f = FakeServer::start();
    let phone = version(
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
        "0.2.0",
    );
    let (mut t, _) = open(&f, phone, true);
    let p = t.probe();
    assert!(
        matches!(p.install, Install::Unknown { accepted: true, .. }),
        "{:?}",
        p.install
    );
    assert!(p.older().is_some_and(|o| o.contains("0.2.0")));
    assert!(t.has("older than the"), "the older notice");
    assert!(t.has(&format!("Update {NEEDED_RELEASE}")));
}

#[test]
fn an_unknown_build_is_not_used_until_accepted() {
    let f = FakeServer::start();
    let phone = version(
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
        NEEDED_RELEASE,
    );
    let (mut t, _) = open(&f, phone, false);
    assert!(matches!(
        t.probe().install,
        Install::Unknown {
            accepted: false,
            ..
        }
    ));
    assert!(t.has("not a release this program knows"));
    assert!(t.has("SHA-256"));
    // the test of the connection names the reason (U1), never "no companion"
    t.click("Test the connection");
    t.until("tested", |a| {
        a.sessions
            .values()
            .next()
            .unwrap()
            .companion
            .hello
            .is_some()
    });
    let h = t
        .pane()
        .hello
        .as_ref()
        .unwrap()
        .as_ref()
        .err()
        .cloned()
        .unwrap();
    assert!(h.contains("not a release this buddy knows"), "{h}");
    // one click accepts it, for this phone and this run
    t.click("Accept this build for this phone until the program ends");
    let key = t.key.clone();
    assert!(t.app().sessions[&key].screen.accept.is_some());
    t.until("read again", |a| {
        matches!(
            a.sessions[&key]
                .companion
                .probe
                .as_ref()
                .map(|p| &p.install),
            Some(Install::Unknown { accepted: true, .. })
        )
    });
}

#[test]
fn connected_shows_revision_switches_and_sessions() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        control: false,
        can_show_optin: true,
        says_sessions: true,
        ..FakeCompanion::new()
    };
    let phone = version(Phone::new("Pixel_9").with_companion(c), NEEDED_RELEASE);
    let (mut t, id) = open(&f, phone, true);
    assert!(t.probe().older().is_none());
    assert!(t.has("not tested yet"));
    t.click("Test the connection");
    let key = t.key.clone();
    t.until("tested", |a| a.sessions[&key].companion.hello.is_some());
    t.frames(3);
    let hello = t.pane().hello.clone().unwrap().unwrap();
    assert_eq!(hello.revision, 4);
    assert!(t.has("connected (the last test)"));
    assert!(t.has("revision 4"));
    assert!(t.has("as session"), "the test's session named");
    // the switches: remote control off, with its one tap on the phone
    assert!(t.has("Remote control"));
    let opens =
        t.h.query_all_by_label("Open the switch on the phone")
            .count();
    // (setup::SWITCHES: 8 with revision 5's chat copy)
    assert_eq!(
        opens,
        buddy_companion::setup::SWITCHES.len(),
        "one per switch"
    );
    // (the Remote control row's button: the second switch)
    t.h.query_all_by_label("Open the switch on the phone")
        .nth(1)
        .unwrap()
        .click();
    t.until("opened on the phone", |_| {
        commands(&f, id)
            .iter()
            .any(|c| c.contains("--es show_optin control"))
    });
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .control,
        "a switch changed from the computer"
    );
    // the diagnostics: versions and states, nothing personal
    let d = t
        .pane()
        .diagnostics(&axross_android_buddy::ui::companion_tab::View {
            bundled: None,
            busy: false,
            result: None,
            twin: false,
            trust: Default::default(),
            link: None,
            messages: None,
            update_to: None,
            pinned: None,
            authenticated: false,
            plain: false,
            adb_open: true,
            key: None,
        });
    assert!(d.contains("protocol revision: 4"), "{d}");
    assert!(d.contains("control=off"), "{d}");
    assert!(!d.contains("COMP1"), "the serial: {d}");
    assert!(!d.contains("Pixel"), "the model: {d}");
}

#[test]
fn a_missing_permission_is_granted_on_a_click() {
    let f = FakeServer::start();
    let mut phone = version(
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
        NEEDED_RELEASE,
    );
    for p in &mut phone.packages {
        if p.name == PKG {
            p.runtime = vec![
                ("android.permission.READ_SMS".into(), false),
                ("android.permission.SEND_SMS".into(), true),
                ("android.permission.RECEIVE_SMS".into(), true),
                ("android.permission.READ_CONTACTS".into(), true),
                ("android.permission.READ_PHONE_STATE".into(), true),
                ("android.permission.POST_NOTIFICATIONS".into(), true),
            ];
        }
    }
    let (mut t, id) = open(&f, phone, true);
    let p = t.probe();
    assert_eq!(p.permissions[0], ("READ_SMS".to_owned(), Perm::Denied));
    assert_eq!(p.permissions[1].1, Perm::Granted);
    // (Android 15: the restricted settings' hint)
    assert!(t.has("Allow restricted settings"));
    assert!(t.has("not granted"));
    // nothing is granted by itself
    t.frames(10);
    assert!(!commands(&f, id).iter().any(|c| c.starts_with("pm grant")));
    t.click("Grant over ADB");
    t.until("granted", |a| {
        a.sessions
            .values()
            .next()
            .unwrap()
            .companion
            .probe
            .as_ref()
            .is_some_and(|p| p.permissions[0].1 == Perm::Granted)
    });
    assert!(
        commands(&f, id)
            .iter()
            .any(|c| c == &format!("pm grant {PKG} android.permission.READ_SMS"))
    );
    assert!(t.h.query_by_label("Grant over ADB").is_none());
}

#[test]
fn services_open_their_settings_pages() {
    let f = FakeServer::start();
    let mut phone = version(
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
        NEEDED_RELEASE,
    );
    phone.dumpsys.insert(
        "accessibility".into(),
        format!("ACCESSIBILITY MANAGER (dumpsys accessibility)\nUser state[\n    Enabled services:{{{{com.other/.A}}, {{{PKG}/{PKG}.AccessService}}}}\n]\n"),
    );
    phone
        .secure_settings
        .insert("sms_default_application".into(), "com.example.sms".into());
    phone.dumpsys.insert(
        "deviceidle whitelist".into(),
        format!("system,com.android.shell,2000\nuser,{PKG},10200\n"),
    );
    let (mut t, id) = open(&f, phone, true);
    let p = t.probe();
    assert_eq!(p.accessibility, Some(true));
    assert_eq!(p.listener, Some(false));
    assert_eq!(p.battery_exempt, Some(true));
    assert_eq!(p.sms_default.as_deref(), Some("com.example.sms"));
    assert!(t.has("com.example.sms"));
    let pages = [
        "android.settings.ACCESSIBILITY_SETTINGS",
        "android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS",
        "android.settings.IGNORE_BATTERY_OPTIMIZATION_SETTINGS",
        "android.settings.MANAGE_DEFAULT_APPS_SETTINGS",
    ];
    for (k, page) in pages.iter().enumerate() {
        t.pane().note = None;
        t.frames(2);
        // (as a screen reader presses it: the Services panel may be below
        // the window's fold - the design's 32 pt rows)
        t.h.query_all_by_label("Open the settings page on the phone")
            .nth(k)
            .unwrap()
            .click_accesskit();
        t.until(page, |_| {
            commands(&f, id)
                .iter()
                .any(|c| c == &format!("am start -a {page}"))
        });
        // (its outcome said before the next click: the rows stay put)
        t.until("said", |a| {
            a.sessions.values().next().unwrap().companion.note.is_some()
        });
        t.frames(2);
    }
    // nothing set from here: only pages opened
    assert!(
        !commands(&f, id)
            .iter()
            .any(|c| c.starts_with("settings put"))
    );
}

#[test]
fn the_uninstall_is_asked_first() {
    let f = FakeServer::start();
    let phone = version(
        Phone::new("Pixel_9").with_companion(FakeCompanion::new()),
        NEEDED_RELEASE,
    );
    let (mut t, id) = open(&f, phone, true);
    t.click("Uninstall…");
    t.until("asked", |a| a.ask.is_some());
    assert!(!commands(&f, id).iter().any(|c| c.contains("pm uninstall")));
    t.until("checked", |a| {
        a.ask.as_ref().is_some_and(|q| q.identity.is_some())
    });
    t.app().ask_yes();
    t.until("uninstalled and read again", |a| {
        a.sessions
            .values()
            .next()
            .unwrap()
            .companion
            .probe
            .as_ref()
            .is_some_and(|p| p.install == Install::Missing)
    });
    assert!(
        commands(&f, id)
            .iter()
            .any(|c| c == &format!("pm uninstall --user 0 {PKG}"))
    );
}
