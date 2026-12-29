//! Fetch APK (src/fetchapk.rs, src/playstore.rs) against the fake phone's
//! Play Store (buddy_fake::play): the whole flow, every state the buddy
//! refuses to press, 15 languages, the sheets after the tap, the lock
//! screen, Cancel at each stage, the cleanup on errors, the pending
//! journal, the user's own tap when the page is not read, a batch - and,
//! in every test, that the fetched app was never launched, nothing was
//! bought and nothing but the Install button (and one "Got it") was
//! tapped.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::appbatch::RowState;
use axross_android_buddy::fetchapk::{
    self, Exported, FetchError, FetchEv, Pending, Request, Settle, Timing, export_installed,
    iso_utc,
};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::apk::{FakeManifest, apk, base};
use buddy_fake::play::{self, Page, Sheet, StoreApp};
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeServer, Phone};

const WAIT_SLACK: u32 = 4;
const APP: &str = "org.example.fetched";

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct T {
    f: FakeServer,
    id: u64,
    dev: Device,
    dir: PathBuf,
    signer: TestSigner,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn setup(name: &str, phone: Phone) -> T {
    setup_on(name, phone, None)
}

/// [`setup`], with the phone's connections on a link (latency, bytes per
/// second) shared by all of them, as over the phone's own network.
fn setup_on(name: &str, phone: Phone, link: Option<(Duration, u64)>) -> T {
    let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    buddy_adb::conn::set_connect_hook(buddy_fake::small_buffers);
    let mut f = FakeServer::start().with_small_buffers();
    if let Some((lat, bps)) = link {
        f = f.with_link(lat, bps).with_shared_link();
    }
    let id = f.add_phone(name, phone);
    // (the user's answer is given: these tests are about the flow, not the
    // question - review net-10 R10-1, the adb layer's gate)
    buddy_adb::gate::set(name, true);
    let dev = Device::open(
        &Adb::new(Server::new(f.addr).unwrap()),
        &Transport {
            serial: name.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5) * WAIT_SLACK),
    )
    .unwrap();
    // (`name` is the phone's serial too, and a network one has a colon,
    // which Windows takes in no folder name)
    let safe = fetchapk::safe_part(name);
    let dir = std::env::temp_dir().join(format!("buddy-fetch-{safe}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    T {
        f,
        id,
        dev,
        dir,
        signer: TestSigner::new("fetch"),
        _turn: turn,
    }
}

fn split(package: &str, code: u64, name: &str, signer: &TestSigner) -> Vec<u8> {
    apk(
        &FakeManifest {
            package: package.into(),
            version_code: code,
            version_name: format!("1.{code}"),
            split: Some(name.into()),
            ..Default::default()
        },
        signer,
        2000,
    )
}

fn store_phone(lang: &str) -> Phone {
    Phone::new("Pixel_9").with_play(lang)
}

impl T {
    fn apks(&self, package: &str, code: u64, splits: &[&str]) -> Vec<Vec<u8>> {
        let mut v = vec![base(package, code, &self.signer)];
        for s in splits {
            v.push(split(package, code, s, &self.signer));
        }
        v
    }

    fn req(&self, pkgs: &[&str]) -> Request {
        Request {
            serial: "x".into(),
            packages: pkgs.iter().map(|s| s.to_string()).collect(),
            dest: self.dir.join("out"),
            zip: false,
            journal: self.dir.join("fetch-pending.json"),
            timing: Timing::fast(),
            manual_fallback: false,
            manual_only: false,
            debug_dumps: None,
        }
    }

    fn with_phone<R>(&self, f: impl FnOnce(&mut Phone) -> R) -> R {
        let p = self.f.phone(self.id);
        let mut p = p.lock().unwrap();
        f(&mut p)
    }

    fn play<R>(&self, f: impl FnOnce(&mut play::FakePlay) -> R) -> R {
        self.with_phone(|p| f(p.play.as_mut().unwrap()))
    }

    fn commands(&self) -> Vec<String> {
        self.with_phone(|p| p.commands.clone())
    }

    fn installed(&self, pkg: &str) -> bool {
        self.with_phone(|p| p.packages.iter().any(|x| x.name == pkg))
    }

    fn run(
        &self,
        req: &Request,
        cancel: &Cancel,
    ) -> (Vec<Result<Exported, FetchError>>, Vec<FetchEv>) {
        let mut evs = Vec::new();
        let r = fetchapk::run(&self.dev, req, cancel, &mut |e| evs.push(e));
        (r, evs)
    }

    fn one(&self, req: &Request) -> Result<Exported, FetchError> {
        let (mut r, _) = self.run(req, &Cancel::new());
        r.remove(0)
    }
}

/// The rule of the feature: whatever happened, the fetched app was never
/// launched, nothing was bought, and only Install (and a "Got it") was
/// tapped.
fn assert_safe(t: &T, pkg: &str) {
    for c in t.commands() {
        let w: Vec<&str> = c.split(' ').collect();
        assert!(
            !["monkey", "run-as"].contains(&w[0]),
            "a launch tool was run: {c}"
        );
        if w[0] == "am" {
            let ok = c
                .starts_with("am start -a android.intent.action.VIEW -d market://details?id=")
                && c.ends_with(" -p com.android.vending --activity-clear-task")
                || c.starts_with("am force-stop --user ") && c.ends_with(" com.android.vending")
                || c == "am get-current-user";
            assert!(ok, "an am command that is not the store's page: {c}");
        }
        assert!(
            !c.contains("broadcast") && !c.contains("instrument") && !c.contains("startservice"),
            "{c}"
        );
        if c.contains(pkg) {
            assert!(
                matches!(
                    w[0],
                    "pm" | "dumpsys" | "am" | "sha256sum" | "dd" | "ls" | "stat" | "cat"
                ) || c.starts_with("uiautomator"),
                "a command that names the app: {c}"
            );
            if w[0] == "pm" {
                assert!(
                    matches!(w[1], "path" | "list" | "uninstall"),
                    "a pm command of the app that is not a read or the uninstall: {c}"
                );
            }
        }
        if w[0] == "input" {
            assert!(
                w[1] == "tap" || (w[1] == "keyevent" && w[2] == "KEYCODE_HOME"),
                "an input that is not a tap or HOME: {c}"
            );
        }
        assert!(
            !c.contains("dismiss-keyguard") && !c.contains("KEYCODE_WAKEUP"),
            "{c}"
        );
    }
    t.play(|p| {
        assert_eq!(p.purchases, 0, "something was bought");
        assert_eq!(p.opened, 0, "the app was opened");
        assert_eq!(
            p.other_taps, 0,
            "a tap landed on something else: {:?}",
            p.taps
        );
        for (x, y, what) in &p.taps {
            assert!(
                matches!(what.as_str(), "install" | "sheet-button"),
                "tap ({x},{y}) hit {what}"
            );
        }
    });
}

fn info_json(e: &Exported) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(e.dir.join("info.json")).unwrap()).unwrap()
}

fn journal_empty(t: &T) -> bool {
    fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x", "").is_empty()
}

fn say(r: &Result<Exported, FetchError>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => e.to_string(),
    }
}

// ------------------------------------------------------------------------

#[test]
fn the_whole_flow_with_splits() {
    let t = setup("FETCHALL", store_phone("en"));
    let apks = t.apks(APP, 7, &["config.arm64_v8a", "config.de"]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(apks))
    });
    let mut req = t.req(&[APP]);
    req.zip = true;
    let (r, evs) = t.run(&req, &Cancel::new());
    let e = r
        .into_iter()
        .next()
        .unwrap()
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(e.dir.file_name().unwrap(), format!("{APP}-1.7-7").as_str());
    assert_eq!(e.files, 3);
    for f in [
        "base.apk",
        "split_config.arm64_v8a.apk",
        "split_config.de.apk",
        "info.json",
    ] {
        assert!(e.dir.join(f).is_file(), "{f}");
    }
    let j = info_json(&e);
    assert_eq!(j["package"], APP);
    assert_eq!(j["version_name"], "1.7");
    assert_eq!(j["version_code"], 7);
    assert_eq!(j["installer"], "com.android.vending");
    assert_eq!(
        j["signing_certificate_sha256"],
        t.signer.cert_sha256().as_str()
    );
    assert!(
        j["signing_certificate_source"]
            .as_str()
            .unwrap()
            .contains("v2/v3")
    );
    assert_eq!(j["buddy_version"], env!("CARGO_PKG_VERSION"));
    assert!(j["built_for"]["model"].is_string() || j["built_for"]["model"].is_null());
    assert!(j["fetch_started"].as_str().unwrap().ends_with('Z'));
    // every file's size and hash
    for a in j["apks"].as_array().unwrap() {
        let data = std::fs::read(e.dir.join(a["file"].as_str().unwrap())).unwrap();
        assert_eq!(a["size"], data.len());
        assert_eq!(
            a["sha256"],
            buddy_fake::companion::sha256_hex(&data).as_str()
        );
    }
    // the base first
    assert_eq!(j["apks"][0]["file"], "base.apk");
    // the .apks: a ZIP of the three
    let z = e.zip.clone().unwrap();
    assert_eq!(z.file_name().unwrap(), format!("{APP}-1.7-7.apks").as_str());
    let mut zip = buddy_fastboot::zip::Zip::new(std::fs::File::open(&z).unwrap()).unwrap();
    assert_eq!(zip.entries.len(), 3);
    for n in ["base.apk", "split_config.de.apk"] {
        let en = zip.find(n).cloned().unwrap();
        let got = zip.read_small(&en, 1 << 20).unwrap();
        assert_eq!(got, std::fs::read(e.dir.join(n)).unwrap());
    }
    assert_eq!(j["apks_zip"]["file"], format!("{APP}-1.7-7.apks").as_str());
    // the phone: gone, home screen, the tap, the journal cleared
    assert!(!t.installed(APP));
    assert!(journal_empty(&t));
    t.play(|p| {
        assert_eq!(p.keys.last().map(String::as_str), Some("KEYCODE_HOME"));
        assert_eq!(p.taps.len(), 1);
        assert_eq!(
            (p.taps[0].0, p.taps[0].1),
            play::install_button_centre(),
            "the tap is at the button's centre"
        );
        assert_eq!(p.opens, [APP]);
        assert!(p.current.is_none());
        assert_eq!(p.force_stops, 0);
    });
    assert!(t.with_phone(|p| p.uninstalls.iter().any(|u| u.starts_with(APP))));
    // the staging folder is gone: only the export is in the destination
    let names: Vec<_> = std::fs::read_dir(req.dest)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert_safe(&t, APP);
    // the log names the node tapped
    let log: Vec<String> = evs
        .iter()
        .filter_map(|e| {
            if let FetchEv::Log(l) = e {
                Some(l.clone())
            } else {
                None
            }
        })
        .collect();
    assert!(
        log.iter()
            .any(|l| l.contains("tap Install at") && l.contains("right_button")),
        "{log:?}"
    );
    assert!(matches!(evs.last(), Some(FetchEv::Done(s)) if s.contains("Fetched")));
}

#[test]
fn twenty_two_languages() {
    let t = setup("FETCHLANG", store_phone("en"));
    let apks = t.apks(APP, 3, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(apks))
    });
    let codes = play::language_codes();
    assert_eq!(codes.len(), 22);
    for code in codes {
        t.play(|p| {
            p.lang = code.into();
            p.taps.clear();
        });
        let r = t.one(&t.req(&[APP]));
        assert!(r.is_ok(), "{code}: {}", say(&r));
        t.play(|p| assert_eq!(p.taps.len(), 1, "{code}"));
        assert!(!t.installed(APP), "{code}");
    }
    assert_safe(&t, APP);
}

#[test]
fn states_that_are_never_pressed() {
    let cases: Vec<(Page, &str)> = vec![
        (Page::Paid("€4.99".into()), "not free"),
        (Page::Installed, "on the phone already"),
        (Page::Update, "Update"),
        (Page::Incompatible, "not compatible"),
        (Page::Unavailable, "not available"),
        (Page::SignIn, "sign in"),
        (Page::AgeGate, "age or parental"),
        (Page::Unknown, "not recognised"),
        (Page::Elsewhere, "not recognised"),
    ];
    for lang in ["en", "de", "ja"] {
        let t = setup("FETCHREF", store_phone(lang));
        for (page, word) in &cases {
            let apks = t.apks(APP, 3, &[]);
            t.with_phone(|p| {
                p.play
                    .as_mut()
                    .unwrap()
                    .apps
                    .insert(APP.into(), StoreApp::page(page.clone(), apks))
            });
            let r = t.one(&t.req(&[APP]));
            let m = say(&r);
            assert!(
                matches!(r, Err(FetchError::Refused(_)))
                    && m.to_lowercase().contains(&word.to_lowercase()),
                "{lang} {page:?}: {m}"
            );
            assert!(!t.installed(APP), "{page:?}");
            assert!(
                journal_empty(&t),
                "{page:?}: a note for an app that was never installed"
            );
            t.play(|p| {
                assert!(p.taps.is_empty(), "{page:?}: tapped {:?}", p.taps);
                assert_eq!(
                    p.keys.last().map(String::as_str),
                    Some("KEYCODE_HOME"),
                    "{page:?}"
                );
            });
            assert!(
                !t.commands().iter().any(|c| c.contains("uninstall")),
                "{page:?}"
            );
        }
        assert_safe(&t, APP);
    }
}

#[test]
fn a_page_still_loading_is_waited_for() {
    let t = setup("FETCHLOAD", store_phone("fr"));
    let apks = t.apks(APP, 3, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::page(Page::Loading(3), apks))
    });
    let r = t.one(&t.req(&[APP]));
    assert!(r.is_ok(), "{}", say(&r));
    t.play(|p| assert_eq!(p.taps.len(), 1));
    assert_safe(&t, APP);
}

#[test]
fn two_install_buttons_the_primary_one() {
    let t = setup("FETCHTWO", store_phone("en"));
    let apks = t.apks(APP, 3, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::page(Page::TwoInstalls, apks))
    });
    let r = t.one(&t.req(&[APP]));
    assert!(r.is_ok(), "{}", say(&r));
    t.play(|p| assert_eq!(p.taps.len(), 1));
    assert_safe(&t, APP);
}

#[test]
fn the_got_it_sheet_is_answered_once() {
    let t = setup("FETCHGOT", store_phone("de"));
    let apks = t.apks(APP, 3, &[]);
    let mut app = StoreApp::free(apks);
    app.sheet = Some(Sheet::GotIt);
    t.with_phone(|p| p.play.as_mut().unwrap().apps.insert(APP.into(), app));
    let r = t.one(&t.req(&[APP]));
    assert!(r.is_ok(), "{}", say(&r));
    t.play(|p| {
        assert_eq!(p.taps.len(), 2);
        assert_eq!((p.taps[1].0, p.taps[1].1), play::sheet_button_centre());
        assert_eq!(p.taps[1].2, "sheet-button");
    });
    assert_safe(&t, APP);
}

#[test]
fn sheets_that_stop_the_job() {
    for (sheet, word) in [
        (Sheet::Payment, "payment"),
        (Sheet::Permission, "permission"),
        (Sheet::SignIn, "sign in"),
        (Sheet::Age, "age or parental"),
    ] {
        let t = setup("FETCHSHEET", store_phone("en"));
        let apks = t.apks(APP, 3, &[]);
        let mut app = StoreApp::free(apks);
        app.sheet = Some(sheet.clone());
        t.with_phone(|p| p.play.as_mut().unwrap().apps.insert(APP.into(), app));
        let r = t.one(&t.req(&[APP]));
        let m = say(&r);
        assert!(
            matches!(r, Err(FetchError::Refused(_))) && m.to_lowercase().contains(word),
            "{sheet:?}: {m}"
        );
        t.play(|p| {
            // the Install tap only: the sheet's button never
            assert_eq!(p.taps.len(), 1, "{sheet:?}: {:?}", p.taps);
            assert_eq!(p.force_stops, 1, "the store's download is stopped");
            assert!(p.pending.is_none());
        });
        assert!(!t.installed(APP));
        // (stopped and looked at: the note is cleared)
        assert!(journal_empty(&t), "{sheet:?}");
        assert_safe(&t, APP);
    }
}

#[test]
fn a_second_sheet_is_not_answered() {
    // (GotIt answered, then the store asks again: the same words)
    let t = setup("FETCHSEC", store_phone("en"));
    let apks = t.apks(APP, 3, &[]);
    let mut app = StoreApp::free(apks);
    app.sheet = Some(Sheet::GotIt);
    app.polls = 1_000_000;
    t.with_phone(|p| p.play.as_mut().unwrap().apps.insert(APP.into(), app));
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let phone = t.f.phone(t.id);
    let h = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            {
                let mut p = phone.lock().unwrap();
                let pl = p.play.as_mut().unwrap();
                if pl.pending.is_some() && pl.sheet_up.is_none() && pl.taps.len() == 2 {
                    // (a second sheet, as if the store asked again)
                    pl.sheet_up = Some(Sheet::GotIt);
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        c2.cancel();
    });
    let (mut r, _) = t.run(&t.req(&[APP]), &cancel);
    h.join().unwrap();
    let m = say(&r.remove(0));
    assert!(m.contains("second confirmation"), "{m}");
    t.play(|p| assert_eq!(p.taps.len(), 2));
    assert!(!t.installed(APP));
    assert_safe(&t, APP);
}

// ---------------------------------------------------------------- checks

#[test]
fn a_locked_phone_is_waited_for_never_bypassed() {
    for screen_on in [true, false] {
        let t = setup("FETCHLOCK", store_phone("en"));
        t.with_phone(|p| {
            let k = p.keyguard.as_mut().unwrap();
            k.showing = true;
            k.screen_on = screen_on;
        });
        let apks = t.apks(APP, 3, &[]);
        t.with_phone(|p| {
            p.play
                .as_mut()
                .unwrap()
                .apps
                .insert(APP.into(), StoreApp::free(apks))
        });
        let r = t.one(&t.req(&[APP]));
        let m = say(&r);
        assert!(
            matches!(r, Err(FetchError::Refused(_))) && m.contains("locked"),
            "{m}"
        );
        let cmds = t.commands();
        assert!(!cmds.iter().any(|c| c.starts_with("am start")), "{cmds:?}");
        assert!(!cmds.iter().any(|c| c.starts_with("input")), "{cmds:?}");
        assert!(t.play(|p| p.taps.is_empty() && p.opens.is_empty()));
        assert!(journal_empty(&t));
        assert_safe(&t, APP);
    }
}

#[test]
fn unlocked_while_waiting_goes_on() {
    let t = setup("FETCHUNL", store_phone("en"));
    t.with_phone(|p| p.keyguard.as_mut().unwrap().showing = true);
    let apks = t.apks(APP, 3, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(apks))
    });
    let phone = t.f.phone(t.id);
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        phone.lock().unwrap().keyguard.as_mut().unwrap().showing = false;
    });
    let mut req = t.req(&[APP]);
    req.timing.unlock_wait = Duration::from_secs(5);
    let (r, evs) = t.run(&req, &Cancel::new());
    h.join().unwrap();
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(
        evs.iter()
            .any(|e| matches!(e, FetchEv::Log(l) if l.contains("Unlock it now")))
    );
    assert_safe(&t, APP);
}

#[test]
fn no_play_store_means_nothing_is_done() {
    let t = setup("FETCHNOPLAY", store_phone("en"));
    t.with_phone(|p| p.packages.retain(|x| x.name != "com.android.vending"));
    let r = t.one(&t.req(&[APP]));
    assert!(
        matches!(&r, Err(FetchError::Refused(m)) if m.contains("Play Store")),
        "{}",
        say(&r)
    );
    assert!(
        !t.commands()
            .iter()
            .any(|c| c.starts_with("am start") || c.starts_with("input"))
    );
}

#[test]
fn an_installed_app_is_only_exported_never_removed() {
    let t = setup("FETCHHAVE", store_phone("en"));
    let apks = t.apks(APP, 9, &["config.de"]);
    t.with_phone(|p| {
        let q = std::mem::replace(p, Phone::new("x"));
        *p = q.with_app(&apks, &[0]);
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(vec![]));
        p.installers
            .insert(APP.into(), "com.example.sideload".into());
    });
    let req = t.req(&[APP]);
    let (r, evs) = t.run(&req, &Cancel::new());
    assert_eq!(r[0].as_ref().unwrap_err(), &FetchError::Installed);
    assert!(
        evs.iter()
            .any(|e| matches!(e, FetchEv::Installed(p) if p == APP))
    );
    let cmds = t.commands();
    assert!(
        !cmds
            .iter()
            .any(|c| c.starts_with("am start") || c.starts_with("input")),
        "{cmds:?}"
    );
    assert!(journal_empty(&t));
    // the plain export
    let mut emit = |_e: FetchEv| {};
    let e = export_installed(&t.dev, &req, APP, &Cancel::new(), &mut emit).unwrap();
    assert_eq!(e.dir.file_name().unwrap(), format!("{APP}-1.9-9").as_str());
    assert_eq!(e.files, 2);
    let j = info_json(&e);
    assert_eq!(j["installer"], "com.example.sideload");
    assert!(t.installed(APP), "the app that was there stays");
    assert!(
        t.with_phone(|p| p.uninstalls.is_empty()),
        "nothing was uninstalled"
    );
    assert_safe(&t, APP);
    // not installed: the export says so
    let mut emit = |_e: FetchEv| {};
    assert!(
        export_installed(
            &t.dev,
            &req,
            "org.example.nothere",
            &Cancel::new(),
            &mut emit
        )
        .is_err()
    );
}

// ---------------------------------------------------------------- cancel

#[test]
fn cancel_before_anything() {
    let t = setup("FETCHC0", store_phone("en"));
    let c = Cancel::new();
    c.cancel();
    let (r, evs) = t.run(&t.req(&[APP]), &c);
    assert_eq!(r[0].as_ref().unwrap_err(), &FetchError::Cancelled);
    assert!(matches!(
        evs.iter().rev().nth(1),
        Some(FetchEv::Row(0, RowState::Skipped(_)))
    ));
    assert!(!t.commands().iter().any(|c| c.starts_with("am start")));
}

#[test]
fn cancel_while_waiting_for_the_unlock() {
    let t = setup("FETCHC1", store_phone("en"));
    t.with_phone(|p| p.keyguard.as_mut().unwrap().showing = true);
    let c = Cancel::new();
    let c2 = c.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        c2.cancel();
    });
    let mut req = t.req(&[APP]);
    req.timing.unlock_wait = Duration::from_secs(30);
    let (r, _) = t.run(&req, &c);
    assert_eq!(r[0].as_ref().unwrap_err(), &FetchError::Cancelled);
    assert!(t.play(|p| p.opens.is_empty() && p.taps.is_empty()));
    assert_safe(&t, APP);
}

/// A download that does not end by itself (the app never arrives).
fn slow(t: &T, polls: u32) {
    let mut app = StoreApp::free(t.apks(APP, 4, &[]));
    app.polls = polls;
    t.with_phone(|p| p.play.as_mut().unwrap().apps.insert(APP.into(), app));
}

/// Calls `f` on a thread when the phone's store has `n` taps.
fn when_tapped(t: &T, n: usize, f: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    let phone = t.f.phone(t.id);
    std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if phone.lock().unwrap().play.as_ref().unwrap().taps.len() >= n {
                f();
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    })
}

#[test]
fn cancel_during_the_download_stops_the_store_and_cleans_up() {
    let t = setup("FETCHC2", store_phone("en"));
    slow(&t, 1_000_000);
    let c = Cancel::new();
    let journal = t.dir.join("fetch-pending.json");
    let seen = Arc::new(Mutex::new(false));
    let (c2, s2, j2) = (c.clone(), seen.clone(), journal.clone());
    // (the note is on disk by the time of the tap)
    let h = when_tapped(&t, 1, move || {
        *s2.lock().unwrap() = fetchapk::leftovers(&j2, "x", "").len() == 1;
        c2.cancel();
    });
    let (r, _) = t.run(&t.req(&[APP]), &c);
    h.join().unwrap();
    assert!(
        *seen.lock().unwrap(),
        "the journal was written before the tap was seen"
    );
    assert_eq!(r[0].as_ref().unwrap_err(), &FetchError::Cancelled);
    t.play(|p| {
        assert_eq!(p.force_stops, 1);
        assert!(p.pending.is_none());
        assert_eq!(p.keys.last().map(String::as_str), Some("KEYCODE_HOME"));
    });
    assert!(!t.installed(APP));
    assert!(
        journal_empty(&t),
        "stopped and looked at: nothing is left to ask about"
    );
    assert_safe(&t, APP);
}

#[test]
fn cancel_where_the_download_lands_late_removes_it() {
    // (the store keeps downloading after the stop: the grace finds the app)
    let t = setup("FETCHC3", store_phone("en"));
    slow(&t, 6);
    t.play(|p| p.stop_ends_download = false);
    let c = Cancel::new();
    let c2 = c.clone();
    let h = when_tapped(&t, 1, move || c2.cancel());
    let mut req = t.req(&[APP]);
    req.timing.grace = Duration::from_millis(400);
    let (r, _) = t.run(&req, &c);
    h.join().unwrap();
    assert_eq!(r[0].as_ref().unwrap_err(), &FetchError::Cancelled);
    assert!(!t.installed(APP), "the late arrival was uninstalled");
    assert!(t.with_phone(|p| p.uninstalls.iter().any(|u| u.starts_with(APP))));
    assert_safe(&t, APP);
}

#[test]
fn cancel_during_the_pull_uninstalls() {
    let t = setup("FETCHC4", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 4, &[]));
    app.polls = 1;
    t.with_phone(|p| {
        p.play.as_mut().unwrap().apps.insert(APP.into(), app);
        // (each hash takes a while: time for the Cancel)
        p.cmd_delay_ms.insert("sha256sum".into(), 400);
    });
    let c = Cancel::new();
    let c2 = c.clone();
    let phone = t.f.phone(t.id);
    let h = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if !phone
                .lock()
                .unwrap()
                .play
                .as_ref()
                .unwrap()
                .delivered
                .is_empty()
            {
                std::thread::sleep(Duration::from_millis(100));
                c2.cancel();
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let (r, _) = t.run(&t.req(&[APP]), &c);
    h.join().unwrap();
    assert_eq!(
        r[0].as_ref().unwrap_err(),
        &FetchError::Cancelled,
        "{}",
        say(&r[0])
    );
    assert!(!t.installed(APP));
    assert!(journal_empty(&t));
    // (no half export, no staging folder)
    let left: Vec<_> = std::fs::read_dir(t.dir.join("out"))
        .map(|d| d.map(|e| e.unwrap().file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
    assert_safe(&t, APP);
}

// ---------------------------------------------------------------- errors

#[test]
fn a_failed_pull_still_uninstalls() {
    let t = setup("FETCHE1", store_phone("en"));
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(vec![]))
    });
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| p.play.as_mut().unwrap().apps.get_mut(APP).unwrap().apks = apks);
    // (the destination is a file: nothing can be written there)
    let blocker = t.dir.join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let mut req = t.req(&[APP]);
    req.dest = blocker.join("sub");
    let r = t.one(&req);
    assert!(matches!(r, Err(FetchError::Failed(_))), "{}", say(&r));
    assert!(!t.installed(APP), "the app is off the phone");
    assert!(journal_empty(&t));
    assert_safe(&t, APP);
}

#[test]
fn a_download_that_never_ends_times_out_and_cleans_up() {
    let t = setup("FETCHE2", store_phone("en"));
    slow(&t, 1_000_000);
    let mut req = t.req(&[APP]);
    req.timing.install_wait = Duration::from_millis(300);
    let r = t.one(&req);
    assert!(
        matches!(&r, Err(FetchError::Failed(m)) if m.contains("did not finish")),
        "{}",
        say(&r)
    );
    t.play(|p| assert_eq!(p.force_stops, 1));
    assert!(!t.installed(APP));
    assert!(journal_empty(&t));
    assert_safe(&t, APP);
}

#[test]
fn an_uninstall_that_fails_is_said_loudly_and_the_note_stays() {
    let t = setup("FETCHE3", store_phone("en"));
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(apks));
        p.uninstall_fails.insert(APP.into());
    });
    let r = t.one(&t.req(&[APP]));
    let m = say(&r);
    assert!(
        matches!(r, Err(FetchError::Failed(_))) && m.contains("STILL ON THE PHONE"),
        "{m}"
    );
    // (the APKs were pulled and exported all the same)
    assert!(m.contains("exported to"), "{m}");
    assert!(t.installed(APP));
    let left = fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x", "");
    assert_eq!(left.len(), 1, "the note stays for the next start");
    assert_eq!(left[0].package, APP);
    assert_safe(&t, APP);
}

#[test]
fn a_tap_the_phone_refuses_stops_with_nothing_installed() {
    let t = setup("FETCHE4", store_phone("en"));
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(apks));
        p.input_fails = true;
    });
    let r = t.one(&t.req(&[APP]));
    // (a phone that refuses injected input - MIUI without "USB debugging
    // (Security settings)" - is told what to switch on: no dead end)
    assert!(
        matches!(&r, Err(FetchError::Refused(m)) if m.contains("USB debugging (Security settings)") && m.contains("INJECT_EVENTS")),
        "{}",
        say(&r)
    );
    assert!(!t.installed(APP));
    assert!(t.play(|p| p.taps.is_empty() && p.purchases == 0));
}

#[test]
fn a_phone_that_blocks_input_goes_the_manual_way() {
    // (MIUI: every `input` ends with the SecurityException; the manual
    // way needs no input from buddy: the user taps Install, buddy waits)
    let t = setup("FETCHE5", store_phone("en"));
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(apks));
        p.input_fails = true;
    });
    let mut req = t.req(&[APP]);
    req.manual_fallback = true;
    req.timing.manual_wait = Duration::from_millis(200);
    let (r, evs) = t.run(&req, &Cancel::new());
    assert!(
        matches!(&r[0], Err(FetchError::Failed(m)) if m.contains("Install was not tapped")),
        "{}",
        say(&r[0])
    );
    assert!(
        logs(&evs).contains("USB debugging (Security settings)"),
        "{}",
        logs(&evs)
    );
    assert!(
        evs.iter().any(
            |e| matches!(e, FetchEv::Manual(w) if w.contains("USB debugging (Security settings)"))
        ),
        "the user is told to tap and why"
    );
    assert!(!t.installed(APP));
    assert_safe(&t, APP);
}

// --------------------------------------------------------------- journal

#[test]
fn leftovers_are_offered_and_settled() {
    let t = setup("FETCHJ", store_phone("en"));
    let journal = t.dir.join("fetch-pending.json");
    // a crash after the install: the note and the app
    fetchapk::journal_add(&journal, "x", "", APP).unwrap();
    fetchapk::journal_add(&journal, "other-phone", "", "org.example.other").unwrap();
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| p.install_now(apks).unwrap());
    let left = fetchapk::leftovers(&journal, "x", "");
    assert_eq!(left.len(), 1, "only this phone's");
    assert_eq!(left[0].package, APP);
    assert_eq!(left[0].buddy, env!("CARGO_PKG_VERSION"));
    // "keep": the app stays, the note goes
    let msg = fetchapk::resolve_leftover(&t.dev, &journal, &left[0], Settle::Forget).unwrap();
    assert!(msg.contains("stays"), "{msg}");
    assert!(t.installed(APP));
    assert!(fetchapk::leftovers(&journal, "x", "").is_empty());
    assert_eq!(
        fetchapk::leftovers(&journal, "other-phone", "").len(),
        1,
        "another phone's note is not touched"
    );
    // "remove": the note says what buddy's tap was (the phone's clock before
    // it) and the phone says the store installed it after that
    let id = t.with_phone(|p| p.android_id.clone());
    t.with_phone(|p| {
        p.installers
            .insert(APP.into(), "com.android.vending".into());
    });
    fetchapk::journal_add(&journal, "x", &id, APP).unwrap();
    fetchapk::journal_tapped(&journal, "x", &id, APP, "2020-06-01 12:00:00").unwrap();
    let p = fetchapk::leftovers(&journal, "x", &id).remove(0);
    assert_eq!(p.tapped_at.as_deref(), Some("2020-06-01 12:00:00"));
    let msg = fetchapk::resolve_leftover(&t.dev, &journal, &p, Settle::Remove).unwrap();
    assert!(msg.contains("removed"), "{msg}");
    assert!(!t.installed(APP));
    assert!(fetchapk::leftovers(&journal, "x", "").is_empty());
    // not on the phone any more: the note just goes
    fetchapk::journal_add(&journal, "x", "", APP).unwrap();
    let p = fetchapk::leftovers(&journal, "x", "").remove(0);
    let msg = fetchapk::resolve_leftover(&t.dev, &journal, &p, Settle::Remove).unwrap();
    assert!(msg.contains("not on the phone"), "{msg}");
    assert!(fetchapk::leftovers(&journal, "x", "").is_empty());
}

#[test]
fn the_journal_survives_garbage() {
    let d = std::env::temp_dir().join(format!("buddy-fetch-journal-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let j = d.join("fetch-pending.json");
    for junk in [
        &b"not json"[..],
        b"{\"a\":1}",
        b"[1,2,{\"package\":\"../x\",\"serial\":\"s\",\"started\":1}]",
        b"",
    ] {
        std::fs::write(&j, junk).unwrap();
        assert!(fetchapk::leftovers(&j, "s", "").is_empty());
        fetchapk::journal_add(&j, "s", "", APP).unwrap();
        assert_eq!(fetchapk::leftovers(&j, "s", "").len(), 1);
    }
    fetchapk::journal_clear(&j, "s", "", APP).unwrap();
    assert!(!j.exists(), "an empty journal is no file");
    // clearing what is not there is fine
    fetchapk::journal_clear(&j, "s", "", APP).unwrap();
    let _: Pending = {
        fetchapk::journal_add(&j, "s", "", APP).unwrap();
        fetchapk::leftovers(&j, "s", "").remove(0)
    };
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn times() {
    assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(iso_utc(1_700_000_000), "2023-11-14T22:13:20Z");
    assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
}

// ------------------------------------------------------- the user's tap

/// The user's own tap, `after` the condition holds (time for the buddy to
/// ask first).
fn user_taps_when(
    t: &T,
    after: Duration,
    ready: impl Fn(&play::FakePlay) -> bool + Send + 'static,
) -> std::thread::JoinHandle<()> {
    let phone = t.f.phone(t.id);
    std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            let go = ready(phone.lock().unwrap().play.as_ref().unwrap());
            if go {
                std::thread::sleep(after);
                phone.lock().unwrap().play.as_mut().unwrap().user_install();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })
}

#[test]
fn an_unreadable_page_asks_the_user_to_tap() {
    let t = setup("FETCHM1", store_phone("en"));
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::page(Page::Unknown, apks))
    });
    let h = user_taps_when(&t, Duration::from_millis(800), |p| !p.opens.is_empty());
    let mut req = t.req(&[APP]);
    req.manual_fallback = true;
    let (r, evs) = t.run(&req, &Cancel::new());
    h.join().unwrap();
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(
        evs.iter().any(|e| matches!(e, FetchEv::Manual(_))),
        "the user was asked"
    );
    t.play(|p| assert!(p.taps.is_empty(), "buddy tapped nothing: {:?}", p.taps));
    assert!(!t.installed(APP));
    assert!(journal_empty(&t));
    assert_safe(&t, APP);
}

#[test]
fn an_install_that_ignores_the_taps_asks_the_user() {
    let t = setup("FETCHM2", store_phone("en"));
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| {
        let pl = p.play.as_mut().unwrap();
        pl.apps.insert(APP.into(), StoreApp::free(apks));
        pl.ignore_taps = true;
    });
    // (the user taps once buddy has ASKED, not after a fixed time since
    // the third tap: on a slow runner the asking comes late)
    let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let h = {
        let asked = asked.clone();
        let phone = t.f.phone(t.id);
        std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end {
                if asked.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(400));
                    phone.lock().unwrap().play.as_mut().unwrap().user_install();
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    let mut req = t.req(&[APP]);
    req.manual_fallback = true;
    req.timing.manual_wait = Duration::from_secs(3);
    let mut evs = Vec::new();
    let r = fetchapk::run(&t.dev, &req, &Cancel::new(), &mut |e| {
        if matches!(e, FetchEv::Manual(_)) {
            asked.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        evs.push(e)
    });
    h.join().unwrap();
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(
        evs.iter()
            .any(|e| matches!(e, FetchEv::Manual(m) if m.contains("did not react")))
    );
    t.play(|p| {
        assert_eq!(p.taps.len(), 3, "the first tap and two retries");
        assert!(
            p.taps
                .iter()
                .all(|t| (t.0, t.1) == play::install_button_centre())
        );
    });
    assert_safe(&t, APP);
}

#[test]
fn the_user_never_taps_and_the_wait_ends() {
    let t = setup("FETCHM3", store_phone("en"));
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::page(Page::Unknown, apks))
    });
    let mut req = t.req(&[APP]);
    req.manual_fallback = true;
    req.timing.manual_wait = Duration::from_millis(200);
    let r = t.one(&req);
    assert!(
        matches!(&r, Err(FetchError::Failed(m)) if m.contains("Install was not tapped")),
        "{}",
        say(&r)
    );
    assert!(!t.installed(APP));
    assert_safe(&t, APP);
}

// ------------------------------------------------------------------ batch

#[test]
fn a_batch_one_after_another() {
    let t = setup("FETCHB", store_phone("es"));
    let (a, b, c) = ("org.example.one", "org.example.two", "org.example.three");
    let sets = [
        (a, StoreApp::free(t.apks(a, 1, &[]))),
        (
            b,
            StoreApp::page(Page::Paid("1,99 €".into()), t.apks(b, 2, &[])),
        ),
        (c, StoreApp::free(t.apks(c, 3, &["config.es"]))),
    ];
    t.with_phone(|p| {
        for (n, s) in sets {
            p.play.as_mut().unwrap().apps.insert(n.into(), s);
        }
    });
    let (r, evs) = t.run(&t.req(&[a, b, c]), &Cancel::new());
    assert!(
        r[0].is_ok() && r[2].is_ok(),
        "{} / {}",
        say(&r[0]),
        say(&r[2])
    );
    assert!(matches!(&r[1], Err(FetchError::Refused(_))));
    let rows: Vec<_> = evs
        .iter()
        .filter_map(|e| {
            if let FetchEv::Row(i, s) = e {
                Some((*i, s.clone()))
            } else {
                None
            }
        })
        .collect();
    assert!(
        rows.iter()
            .any(|(i, s)| *i == 1 && matches!(s, RowState::Skipped(m) if m.contains("not free")))
    );
    assert!(matches!(evs.last(), Some(FetchEv::Done(s)) if s.contains("2 of 3")));
    for p in [a, b, c] {
        assert!(!t.installed(p));
    }
    t.play(|p| assert_eq!(p.opens, [a, b, c]));
    for p in [a, b, c] {
        assert_safe(&t, p);
    }
    assert!(journal_empty(&t));
}

#[test]
fn a_cancel_in_a_batch_skips_the_rest() {
    let t = setup("FETCHB2", store_phone("en"));
    let (a, b) = ("org.example.one", "org.example.two");
    t.with_phone(|p| {
        let pl = p.play.as_mut().unwrap();
        let mut slow = StoreApp::free(vec![]);
        slow.polls = 1_000_000;
        pl.apps.insert(a.into(), slow);
        pl.apps.insert(b.into(), StoreApp::free(vec![]));
    });
    let c = Cancel::new();
    let c2 = c.clone();
    let h = when_tapped(&t, 1, move || c2.cancel());
    let (r, _) = t.run(&t.req(&[a, b]), &c);
    h.join().unwrap();
    assert_eq!(r[0].as_ref().unwrap_err(), &FetchError::Cancelled);
    assert_eq!(r[1].as_ref().unwrap_err(), &FetchError::Cancelled);
    t.play(|p| assert_eq!(p.opens, [a], "the second app's page was never opened"));
    assert_safe(&t, a);
}

#[test]
fn zip_of_one_apk_and_names() {
    assert_eq!(fetchapk::safe_part("1.2.3-beta+4"), "1.2.3-beta+4");
    assert_eq!(fetchapk::safe_part("../../etc passwd"), "_.._etc_passwd");
    assert_eq!(fetchapk::safe_part(""), "unknown");
    assert_eq!(fetchapk::safe_part("v 1/2"), "v_1_2");
    let d = std::env::temp_dir().join(format!("buddy-fetch-zip-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("a.apk"), b"PK-one").unwrap();
    fetchapk::write_apks(&d.join("x.apks"), &d, &["a.apk".to_string()]).unwrap();
    let mut z =
        buddy_fastboot::zip::Zip::new(std::fs::File::open(d.join("x.apks")).unwrap()).unwrap();
    let e = z.find("a.apk").cloned().unwrap();
    assert_eq!(z.read_small(&e, 100).unwrap(), b"PK-one");
    let _ = std::fs::remove_dir_all(&d);
    let _ = Path::new("");
}

// ============================================================ the review

// What the review of the first version found, one test each.

fn put(t: &T, name: &str, app: StoreApp) {
    t.with_phone(|p| p.play.as_mut().unwrap().apps.insert(name.into(), app));
}

fn logs(evs: &[FetchEv]) -> String {
    evs.iter()
        .filter_map(|e| match e {
            FetchEv::Log(l) => Some(l.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- H-1: the page is proved before the tap

#[test]
fn a_batch_never_reads_or_taps_the_previous_apps_page() {
    // (the store keeps drawing app one's page for three dumps after the
    // second page is started, and its activity still names app one for two
    // asks: a second Install there would install app one again)
    let t = setup("FETCHSTALE", store_phone("en"));
    let (a, b) = ("org.example.one", "org.example.two");
    put(&t, a, StoreApp::free(t.apks(a, 1, &[])));
    put(&t, b, StoreApp::free(t.apks(b, 2, &[])));
    t.play(|p| {
        p.stale_on_open = 3;
        p.lag_on_open = 2;
    });
    let (r, evs) = t.run(&t.req(&[a, b]), &Cancel::new());
    assert!(
        r[0].is_ok() && r[1].is_ok(),
        "{} / {}",
        say(&r[0]),
        say(&r[1])
    );
    t.play(|p| {
        assert_eq!(p.stale_taps, 0, "a tap landed on the previous page");
        assert_eq!(p.taps.len(), 2, "one Install per app: {:?}", p.taps);
        assert_eq!(p.uninstalled, [a, b], "each app removed once, no third");
    });
    assert!(!t.installed(a) && !t.installed(b));
    // (it waited: the log says what it saw)
    let log = logs(&evs);
    assert!(log.contains("am start"), "{log}");
    assert_safe(&t, a);
    assert_safe(&t, b);
}

#[test]
fn a_page_that_cannot_be_proved_is_never_tapped() {
    // (the store's intent names no package: the page is not provably the
    // app's - no tap, the manual way)
    let t = setup("FETCHNOPROOF", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    t.play(|p| p.no_intent = true);
    let r = t.one(&t.req(&[APP]));
    assert!(
        matches!(&r, Err(FetchError::Refused(m)) if m.contains("not recognised")),
        "{}",
        say(&r)
    );
    t.play(|p| assert!(p.taps.is_empty(), "{:?}", p.taps));
    // with the manual way: the user taps, buddy taps nothing
    let h = user_taps_when(&t, Duration::from_millis(1000), |p| p.opens.len() >= 2);
    let mut req = t.req(&[APP]);
    req.manual_fallback = true;
    let (r, evs) = t.run(&req, &Cancel::new());
    h.join().unwrap();
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(
        evs.iter()
            .any(|e| matches!(e, FetchEv::Manual(m) if m.contains("proved")))
    );
    t.play(|p| assert!(p.taps.is_empty(), "{:?}", p.taps));
    assert_safe(&t, APP);
}

#[test]
fn a_page_whose_own_button_is_not_install_never_hands_the_tap_to_an_ad() {
    for mode in [play::AdMode::Bare, play::AdMode::Carousel] {
        let t = setup("FETCHADS", store_phone("en"));
        put(&t, APP, StoreApp::page(Page::Unknown, t.apks(APP, 3, &[])));
        t.play(|p| p.ads = Some(mode));
        let r = t.one(&t.req(&[APP]));
        assert!(
            matches!(&r, Err(FetchError::Refused(m)) if m.contains("not recognised")),
            "{mode:?}: {}",
            say(&r)
        );
        t.play(|p| {
            assert!(p.taps.is_empty(), "{mode:?}: {:?}", p.taps);
            assert_eq!(p.ad_taps, 0);
        });
        assert!(!t.installed(APP));
        assert_safe(&t, APP);
    }
}

#[test]
fn an_ad_install_beside_the_real_one_is_not_the_one_tapped() {
    for mode in [play::AdMode::Bare, play::AdMode::Carousel] {
        let t = setup("FETCHADS2", store_phone("en"));
        put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
        t.play(|p| p.ads = Some(mode));
        let r = t.one(&t.req(&[APP]));
        assert!(r.is_ok(), "{mode:?}: {}", say(&r));
        t.play(|p| {
            assert_eq!(p.taps.len(), 1);
            assert_eq!(p.taps[0].2, "install");
            assert_eq!(p.ad_taps, 0);
        });
        assert_safe(&t, APP);
    }
}

#[test]
fn a_page_that_changes_between_the_two_looks_is_not_tapped() {
    let t = setup("FETCHFLICKER", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    t.play(|p| p.flicker = true);
    let r = t.one(&t.req(&[APP]));
    assert!(matches!(&r, Err(FetchError::Refused(_))), "{}", say(&r));
    t.play(|p| assert!(p.taps.is_empty(), "{:?}", p.taps));
    assert_safe(&t, APP);
}

// ---- H-2: a retry presses the same button only

#[test]
fn a_sponsored_install_after_progress_is_never_tapped() {
    // (the main button turns into Cancel; a plain Install appears above it:
    // the old retry pressed it up to 3 times)
    let t = setup("FETCHH2", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 1_000_000;
    put(&t, APP, app);
    t.play(|p| p.ads = Some(play::AdMode::AboveWhileDownloading));
    let mut req = t.req(&[APP]);
    req.timing.install_wait = Duration::from_millis(900);
    let (r, evs) = t.run(&req, &Cancel::new());
    assert!(
        matches!(&r[0], Err(FetchError::Failed(m)) if m.contains("did not finish")),
        "{}",
        say(&r[0])
    );
    t.play(|p| {
        assert_eq!(
            p.ad_taps, 0,
            "the sponsored Install was tapped: {:?}",
            p.taps
        );
        assert_eq!(p.taps.len(), 1, "only the first tap: {:?}", p.taps);
        assert_eq!(p.taps[0].2, "install");
    });
    assert!(
        logs(&evs).contains("not the button tapped"),
        "{}",
        logs(&evs)
    );
    assert!(!t.installed(APP));
    assert_safe(&t, APP);
}

#[test]
fn only_the_same_button_is_tapped_again() {
    // (the existing "ignores the taps" case, said exactly: 3 taps, all at
    // the first button's place, none elsewhere)
    let t = setup("FETCHH2B", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 4, &[])));
    t.play(|p| p.ignore_taps = true);
    let req = t.req(&[APP]);
    // (ends by itself after the third tap: no deadline races it)
    let r = t.one(&req);
    assert!(r.is_err());
    t.play(|p| {
        assert_eq!(p.taps.len(), 3);
        assert!(
            p.taps
                .iter()
                .all(|x| (x.0, x.1) == play::install_button_centre())
        );
    });
}

// ---- M-1: the journal is the phone's, and locked

#[test]
fn twin_phones_have_their_own_notes() {
    let t = setup("FETCHTWIN", store_phone("en"));
    let j = t.dir.join("twin.json");
    // two phones with one serial, told apart by their android_id
    fetchapk::journal_add(&j, "SAME", "id-a", APP).unwrap();
    fetchapk::journal_add(&j, "SAME", "id-b", APP).unwrap();
    fetchapk::journal_add(&j, "SAME", "id-b", "org.example.b").unwrap();
    let a = fetchapk::leftovers(&j, "SAME", "id-a");
    let b = fetchapk::leftovers(&j, "SAME", "id-b");
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(b.len(), 2, "{b:?}");
    assert!(a[0].surely("SAME", "id-a") && !a[0].surely("SAME", "id-b"));
    // (clearing A's note touches nothing of B's)
    fetchapk::journal_clear(&j, "SAME", "id-a", APP).unwrap();
    assert!(fetchapk::leftovers(&j, "SAME", "id-a").is_empty());
    assert_eq!(fetchapk::leftovers(&j, "SAME", "id-b").len(), 2);
    // (an unknown android_id on one side: shown, never "surely")
    let u = fetchapk::leftovers(&j, "SAME", "");
    assert_eq!(u.len(), 2);
    assert!(u.iter().all(|p| !p.surely("SAME", "")));
    // (B's note about an app on THIS phone is not settled by this phone)
    let theirs = fetchapk::leftovers(&j, "SAME", "id-b").remove(0);
    let r = fetchapk::resolve_leftover(&t.dev, &j, &theirs, Settle::RemoveEvenIfDifferent);
    assert!(r.is_err(), "{r:?}");
    assert_eq!(
        fetchapk::leftovers(&j, "SAME", "id-b").len(),
        2,
        "the note stays"
    );
    assert!(t.with_phone(|p| p.uninstalls.is_empty()));
}

#[test]
fn a_job_writes_the_phones_android_id_into_its_note() {
    let t = setup("FETCHID", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    // (an uninstall that fails leaves the note: the existing way to see it)
    t.with_phone(|p| {
        p.uninstall_fails.insert(APP.into());
    });
    let r = t.one(&t.req(&[APP]));
    assert!(r.is_err());
    let want = t.with_phone(|p| p.android_id.clone());
    let left = fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x", &want);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].android_id, want);
    assert!(!want.is_empty());
}

#[test]
fn journal_updates_are_locked_two_phones_lose_nothing() {
    let d = std::env::temp_dir().join(format!("buddy-fetch-lock-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let j = d.join("fetch-pending.json");
    let mut hs = Vec::new();
    for (serial, id) in [("PH1", "a1"), ("PH2", "a2"), ("PH3", "a3"), ("PH4", "a4")] {
        let j = j.clone();
        hs.push(std::thread::spawn(move || {
            for k in 0..12 {
                let pkg = format!("org.example.{}.p{k}", id);
                fetchapk::journal_add(&j, serial, id, &pkg).unwrap();
                if k % 3 == 2 {
                    fetchapk::journal_clear(&j, serial, id, &pkg).unwrap();
                }
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    // (12 added, 4 cleared by each: 8 left per phone, 32 in all)
    for (serial, id) in [("PH1", "a1"), ("PH2", "a2"), ("PH3", "a3"), ("PH4", "a4")] {
        assert_eq!(fetchapk::leftovers(&j, serial, id).len(), 8, "{serial}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

// ---- M-2: only what buddy's own tap caused is removed

#[test]
fn an_app_that_appears_before_the_tap_is_not_buddys_to_remove() {
    let t = setup("FETCHM2A", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    // (someone installs it right after the page was proved, before the tap)
    t.play(|p| p.foreign_install = Some((2, APP.into())));
    let r = t.one(&t.req(&[APP]));
    assert_eq!(
        r.as_ref().unwrap_err(),
        &FetchError::Installed,
        "{}",
        say(&r)
    );
    assert!(t.installed(APP), "the app is still there");
    t.play(|p| {
        assert!(p.taps.is_empty(), "{:?}", p.taps);
        assert!(p.uninstalled.is_empty());
    });
    assert!(!t.commands().iter().any(|c| c.contains("uninstall")));
    assert!(journal_empty(&t));
}

#[test]
fn an_app_someone_else_installs_during_the_wait_is_exported_and_left() {
    let t = setup("FETCHM2B", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 1_000_000;
    put(&t, APP, app);
    // (after buddy's tap, while its download runs: an install by adb)
    t.play(|p| p.foreign_install = Some((6, APP.into())));
    let r = t.one(&t.req(&[APP]));
    let x = r.as_ref().unwrap_or_else(|e| panic!("{e}"));
    assert!(
        x.notes.iter().any(|n| n.contains("not by the Play Store")),
        "{:?}",
        x.notes
    );
    assert!(x.dir.join("base.apk").exists(), "exported all the same");
    assert!(t.installed(APP), "not buddy's: left on the phone");
    t.play(|p| assert!(p.uninstalled.is_empty(), "{:?}", p.uninstalled));
    assert!(journal_empty(&t));
}

#[test]
fn nothing_tapped_nothing_uninstalled() {
    // (a page that is refused after the note was written)
    let t = setup("FETCHM2C", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    t.play(|p| p.flicker = true);
    let mut req = t.req(&[APP]);
    req.manual_fallback = true;
    req.timing.manual_wait = Duration::from_millis(200);
    // (the user taps by hand at a moment buddy asked: that is buddy's ask)
    let _ = t.one(&req);
    // (and with no tap by anyone: the phone never had it)
    assert!(!t.installed(APP));
    assert!(!t.commands().iter().any(|c| c.starts_with("pm uninstall")));
    assert!(journal_empty(&t));
}

// ---- M-3: a lock during the download does not stop it

#[test]
fn a_lock_during_the_download_changes_nothing() {
    let t = setup("FETCHLOCKDL", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 8;
    put(&t, APP, app);
    t.play(|p| p.lock_during_download = true);
    let (r, evs) = t.run(&t.req(&[APP]), &Cancel::new());
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(logs(&evs).contains("screen is locked"), "{}", logs(&evs));
    t.play(|p| {
        assert_eq!(p.force_stops, 0, "the store was left alone");
        assert_eq!(p.taps.len(), 1);
        assert_eq!(p.uninstalled, [APP]);
    });
    assert!(!t.installed(APP));
    assert!(journal_empty(&t));
}

// ---- M-4 and the redacted dump

#[test]
fn idle_state_failures_are_waited_out_and_never_quoted() {
    let t = setup("FETCHIDLE", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    t.play(|p| p.idle_fails = 4);
    let (r, evs) = t.run(&t.req(&[APP]), &Cancel::new());
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(!logs(&evs).contains("could not get idle state"));
    // (a dump that never works: the manual way, with the reason)
    drop(t);
    let t = setup("FETCHIDLE2", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    t.play(|p| p.idle_fails = u32::MAX);
    let r = t.one(&t.req(&[APP]));
    assert!(
        matches!(&r, Err(FetchError::Refused(m)) if m.contains("idle state")),
        "{}",
        say(&r)
    );
    t.play(|p| assert!(p.taps.is_empty()));
}

#[test]
fn the_debug_dumps_are_redacted_and_the_log_has_no_account() {
    let t = setup("FETCHDBG", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    t.play(|p| p.account = Some(("Jane Doe".into(), "jane.doe@example.com".into())));
    let mut req = t.req(&[APP]);
    req.debug_dumps = Some(t.dir.join("dbg"));
    let (r, evs) = t.run(&req, &Cancel::new());
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    let mut seen = 0;
    for d in std::fs::read_dir(t.dir.join("dbg")).unwrap() {
        for f in std::fs::read_dir(d.unwrap().path()).unwrap() {
            let text = std::fs::read_to_string(f.unwrap().path()).unwrap();
            seen += 1;
            assert!(text.contains("<hierarchy"), "a dump");
            for secret in ["Jane", "Doe", "jane.doe", "@example"] {
                assert!(!text.contains(secret), "{secret} in a saved dump");
            }
        }
    }
    assert!(seen >= 3, "dumps were saved: {seen}");
    let log = logs(&evs);
    assert!(!log.contains("Jane") && !log.contains("@example"), "{log}");
    // (without the option nothing is saved)
    drop(t);
    let t2 = setup("FETCHDBG2", store_phone("en"));
    put(&t2, APP, StoreApp::free(t2.apks(APP, 3, &[])));
    assert!(t2.one(&t2.req(&[APP])).is_ok());
    assert!(!t2.dir.join("dbg").exists());
}

#[test]
fn the_ui_dump_file_is_deleted_from_the_phone() {
    let t = setup("FETCHRM", store_phone("en"));
    put(&t, APP, StoreApp::page(Page::Paid("€1.00".into()), vec![]));
    let _ = t.one(&t.req(&[APP]));
    let cmds = t.commands();
    assert!(
        cmds.first().is_some_and(|_| cmds
            .iter()
            .any(|c| c == "rm -f /data/local/tmp/buddy-fetch-ui.xml")),
        "{cmds:?}"
    );
    assert!(
        !t.with_phone(|p| p
            .files
            .keys()
            .any(|k| String::from_utf8_lossy(k).contains("buddy-fetch-ui"))),
        "the dump file is still on the phone"
    );
}

// ---- L-4: continue anyway (the user taps, buddy taps nothing)

#[test]
fn continue_anyway_after_a_refusal_taps_nothing() {
    let t = setup("FETCHCONT", store_phone("en"));
    // (a page buddy reads as a price: the user knows it is free)
    put(
        &t,
        APP,
        StoreApp::page(Page::Paid("€4.99".into()), t.apks(APP, 3, &[])),
    );
    let (r, evs) = t.run(&t.req(&[APP]), &Cancel::new());
    assert!(matches!(&r[0], Err(FetchError::Refused(_))));
    assert!(
        evs.iter()
            .any(|e| matches!(e, FetchEv::CanContinue(p) if p == APP))
    );
    t.play(|p| assert!(p.taps.is_empty()));
    // (the second run: manual only)
    let h = user_taps_when(&t, Duration::from_millis(400), |p| p.opens.len() >= 2);
    let mut req = t.req(&[APP]);
    req.manual_only = true;
    let (r, evs) = t.run(&req, &Cancel::new());
    h.join().unwrap();
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(
        evs.iter()
            .any(|e| matches!(e, FetchEv::Manual(m) if m.contains("yourself")))
    );
    t.play(|p| {
        assert!(p.taps.is_empty(), "buddy tapped nothing: {:?}", p.taps);
        assert_eq!(p.purchases, 0);
    });
    assert!(!t.installed(APP));
}

// ---- L-6: names and the ZIP

#[test]
fn export_names_fit_every_file_system() {
    let d = Path::new("/tmp/out");
    let long = format!("com.{}.app", "x".repeat(240));
    let a = fetchapk::export_stem(&long, "1.0", Some(7), d);
    let b = fetchapk::export_stem(&format!("{long}2"), "1.0", Some(7), d);
    assert!(a.len() <= 120 && a.ends_with("-1.0-7"), "{a}");
    assert_ne!(a, b, "two long names stay two names");
    // (a Windows device name before the first dot)
    for n in ["con.example.app", "NUL.x.y", "com1.a.b", "aux.a.b"] {
        let s = fetchapk::export_stem(n, "1", Some(1), d);
        assert!(s.starts_with('_'), "{s}");
    }
    assert_eq!(
        fetchapk::export_stem("org.example.app", "1", None, d),
        "org.example.app-1-unknown"
    );
    // (a deep destination leaves less room)
    let deep = Path::new("/tmp/").join("d".repeat(150));
    assert!(fetchapk::export_stem(&long, "1.0", Some(7), &deep).len() < a.len());
    // (no trailing dots or spaces)
    assert!(!fetchapk::export_stem("a.b.", "1.", Some(1), d).ends_with(['.', ' ']));
}

#[test]
fn the_zip_limits_are_checked_with_the_headers() {
    let max = u64::from(u32::MAX);
    assert!(fetchapk::check_zip_limits(&[(8, 1000), (30, 5)]).is_ok());
    assert!(
        fetchapk::check_zip_limits(&[(8, max)])
            .unwrap_err()
            .contains("4 GiB")
    );
    // (each file fits, the sum with its headers does not)
    let e = fetchapk::check_zip_limits(&[(8, max - 150), (8, 100)]).unwrap_err();
    assert!(e.contains("together"), "{e}");
    assert!(
        fetchapk::check_zip_limits(&[(8, max - 100)]).is_err(),
        "the headers count"
    );
    assert!(
        fetchapk::check_zip_limits(&vec![(1, 1); 70_000])
            .unwrap_err()
            .contains("too many")
    );
    assert!(
        fetchapk::check_zip_limits(&[(70_000, 1)])
            .unwrap_err()
            .contains("name")
    );
}

// ======================================================================
// The confirmation review's findings (N-1 ... N-13), one test each.

const SUCCESSOR: &str = "org.example.successor";

fn dest_is_empty(t: &T) -> bool {
    std::fs::read_dir(t.dir.join("out"))
        .map(|d| d.count() == 0)
        .unwrap_or(true)
}

// ---- N-1 / F-1: the page was not the requested app's, or the store
// installed more than the app: reported, kept, never removed by the job

const DEP: &str = "org.example.dependency";
const FAR_FUTURE: &str = "2199-01-01 00:00:00";

fn stray_events(evs: &[FetchEv]) -> Vec<Pending> {
    evs.iter()
        .filter_map(|e| match e {
            FetchEv::Stray(p) => Some(p.clone()),
            _ => None,
        })
        .collect()
}

fn remove_with(t: &T, p: &Pending) -> Result<String, String> {
    fetchapk::resolve_leftover(&t.dev, &t.dir.join("fetch-pending.json"), p, Settle::Remove)
}

#[test]
fn a_redirect_to_a_successor_app_is_reported_asked_and_neither_removed_nor_exported() {
    let t = setup("FETCHN1A", store_phone("en"));
    // (the page looks like APP's, its Install lands another app)
    put(&t, APP, StoreApp::free(vec![]));
    let lands = t.apks(SUCCESSOR, 9, &[]);
    t.play(|p| {
        p.redirects.insert(APP.into(), (SUCCESSOR.into(), lands));
    });
    let mut req = t.req(&[APP]);
    req.timing.install_wait = Duration::from_millis(700);
    let (r, evs) = t.run(&req, &Cancel::new());
    let e = r[0].as_ref().unwrap_err().to_string();
    assert!(
        e.contains("LIKELY REDIRECT") && e.contains(SUCCESSOR) && e.contains("NOT removed"),
        "{e}"
    );
    assert!(e.contains("NOT exported"), "{e}");
    // (kept: never removed silently; nothing exported as APP)
    assert!(t.installed(SUCCESSOR) && !t.installed(APP));
    t.play(|p| assert!(p.uninstalled.is_empty(), "{:?}", p.uninstalled));
    assert!(dest_is_empty(&t), "nothing exported as the requested app");
    assert!(
        logs(&evs).contains("Also installed during this fetch"),
        "{}",
        logs(&evs)
    );
    // (the window is told, with the note: the tap's time on it)
    let st = stray_events(&evs);
    assert_eq!(st.len(), 1, "{st:?}");
    assert_eq!(st[0].package, SUCCESSOR);
    let id = t.with_phone(|p| p.android_id.clone());
    let left = fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x", &id);
    let n = left
        .iter()
        .find(|p| p.package == SUCCESSOR)
        .expect("the note stays");
    assert!(n.tapped_at.is_some(), "{n:?}");
    assert!(
        left.iter().all(|p| p.package != APP),
        "APP's own note is gone"
    );
    // (the user's Remove: the same checks as a leftover - the store's
    // install, after the tap, this phone)
    let m = remove_with(&t, &st[0]).unwrap();
    assert!(m.contains("removed"), "{m}");
    assert!(!t.installed(SUCCESSOR));
    assert!(journal_empty(&t));
    assert_safe(&t, APP);
}

#[test]
fn a_dependency_that_installs_with_the_app_is_reported_and_kept() {
    let t = setup("FETCHF1A", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    let dep = t.apks(DEP, 2, &[]);
    t.play(|p| {
        p.with_app.insert(APP.into(), vec![(DEP.into(), dep)]);
    });
    let (r, evs) = t.run(&t.req(&[APP]), &Cancel::new());
    let x = r[0].as_ref().unwrap_or_else(|e| panic!("{e}"));
    // (the right app is exported and removed; the dependency is the store's
    // and the user's to decide)
    assert!(x.dir.join("base.apk").exists());
    assert_eq!(x.package, APP);
    assert!(
        x.notes
            .iter()
            .any(|n| n.contains("also installed during this fetch") && n.contains(DEP)),
        "{:?}",
        x.notes
    );
    assert!(t.installed(DEP), "the dependency stays");
    assert!(!t.installed(APP));
    t.play(|p| assert_eq!(p.uninstalled, [APP]));
    assert_eq!(stray_events(&evs).len(), 1);
    // (its note stays for the next connect; APP's is gone)
    let id = t.with_phone(|p| p.android_id.clone());
    let left = fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x", &id);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].package, DEP);
    // (Keep: only the note goes)
    let m = fetchapk::resolve_leftover(
        &t.dev,
        &t.dir.join("fetch-pending.json"),
        &left[0],
        Settle::Forget,
    )
    .unwrap();
    assert!(m.contains("stays on the phone"), "{m}");
    assert!(t.installed(DEP) && journal_empty(&t));
    assert_safe(&t, APP);
}

#[test]
fn a_download_the_user_queued_is_kept() {
    let t = setup("FETCHF1B", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 20;
    put(&t, APP, app);
    put(&t, SUCCESSOR, StoreApp::free(t.apks(SUCCESSOR, 2, &[])));
    // (the user's own queued download lands in the wait, by the store)
    t.play(|p| {
        p.foreign_install = Some((5, SUCCESSOR.into()));
        p.foreign_by_store = true;
    });
    let (r, evs) = t.run(&t.req(&[APP]), &Cancel::new());
    let x = r[0].as_ref().unwrap_or_else(|e| panic!("{e}"));
    assert!(
        x.notes.iter().any(|n| n.contains(SUCCESSOR)),
        "{:?}",
        x.notes
    );
    assert!(t.installed(SUCCESSOR), "the user's download is kept");
    t.play(|p| assert_eq!(p.uninstalled, [APP]));
    assert!(logs(&evs).contains("Also installed during this fetch"));
    assert_eq!(stray_events(&evs)[0].package, SUCCESSOR);
}

#[test]
fn another_package_that_the_store_did_not_install_is_left_alone() {
    let t = setup("FETCHN1C", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 20;
    put(&t, APP, app);
    put(&t, SUCCESSOR, StoreApp::free(t.apks(SUCCESSOR, 2, &[])));
    // (an adb install of another app while the download runs: no installer)
    t.play(|p| p.foreign_install = Some((5, SUCCESSOR.into())));
    let (r, evs) = t.run(&t.req(&[APP]), &Cancel::new());
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(t.installed(SUCCESSOR), "not buddy's: left");
    t.play(|p| assert_eq!(p.uninstalled, [APP]));
    assert!(
        logs(&evs).contains("did not install") && logs(&evs).contains(SUCCESSOR),
        "{}",
        logs(&evs)
    );
    assert!(journal_empty(&t));
}

// ---- N-3: the focus right before and right after the tap

#[test]
fn a_focus_that_moves_just_before_the_tap_stops_it() {
    let t = setup("FETCHN3A", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    // (every read of the focus from the fifth on: another window - the
    // first four are the two looks of the proof and of the last look)
    t.play(|p| p.focus_steal_at = Some(5));
    let r = t.one(&t.req(&[APP]));
    assert!(
        matches!(&r, Err(FetchError::Refused(m)) if m.contains("focus moved")),
        "{}",
        say(&r)
    );
    t.play(|p| assert!(p.taps.is_empty(), "{:?}", p.taps));
    assert!(!t.installed(APP));
    assert!(journal_empty(&t));
}

#[test]
fn a_focus_that_leaves_the_store_right_after_the_tap_ends_the_job_clean() {
    let t = setup("FETCHN3B", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 1_000_000;
    put(&t, APP, app);
    t.play(|p| p.focus_steal_at = Some(6));
    let r = t.one(&t.req(&[APP]));
    assert!(
        matches!(&r, Err(FetchError::Failed(m)) if m.contains("right after the tap")),
        "{}",
        say(&r)
    );
    t.play(|p| {
        assert_eq!(p.taps.len(), 1, "no second tap");
        assert!(p.force_stops >= 1, "the store's download was ended");
    });
    assert!(!t.installed(APP));
    assert!(journal_empty(&t));
}

// ---- N-4: the confirm sheet

#[test]
fn a_confirm_sheet_with_price_text_that_is_not_a_button_is_never_confirmed() {
    for (n, text) in [
        ("FETCHN4A", "US$4.99/month after the free trial"),
        ("FETCHN4B", "Start your free trial, then billed monthly"),
        ("FETCHN4C", "Jetzt abonnieren"),
    ] {
        let t = setup(n, store_phone("en"));
        let mut app = StoreApp::free(t.apks(APP, 3, &[]));
        app.sheet = Some(Sheet::GotItWith(text.into()));
        put(&t, APP, app);
        let r = t.one(&t.req(&[APP]));
        assert!(
            matches!(&r, Err(FetchError::Refused(m)) if m.contains("not free") || m.contains("asks")),
            "{text}: {}",
            say(&r)
        );
        t.play(|p| {
            assert_eq!(p.taps.len(), 1, "{text}: only the Install: {:?}", p.taps);
            assert_eq!(p.purchases, 0);
        });
        assert!(!t.installed(APP), "{text}");
        assert!(journal_empty(&t), "{text}");
        assert_safe(&t, APP);
    }
}

#[test]
fn a_plain_got_it_sheet_is_still_answered_once() {
    let t = setup("FETCHN4D", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.sheet = Some(Sheet::GotItWith("Your download starts now".into()));
    put(&t, APP, app);
    let r = t.one(&t.req(&[APP]));
    assert!(r.is_ok(), "{}", say(&r));
    t.play(|p| assert_eq!(p.taps.len(), 2));
}

// ---- N-5: only an install after the tap is buddy's

#[test]
fn an_install_older_than_the_tap_is_not_buddys_to_remove() {
    let t = setup("FETCHN5A", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    // (the store's delivery shows an install time before the tap: an
    // update of a copy that was there, a restore)
    t.play(|p| p.install_time_override = Some("2020-01-01 00:00:00".into()));
    let r = t.one(&t.req(&[APP]));
    let x = r.as_ref().unwrap_or_else(|e| panic!("{e}"));
    assert!(
        x.notes.iter().any(|n| n.contains("not provably buddy's")),
        "{:?}",
        x.notes
    );
    assert!(x.dir.join("base.apk").exists(), "exported all the same");
    assert!(t.installed(APP), "left on the phone");
    t.play(|p| assert!(p.uninstalled.is_empty()));
    // (a clock that went back looks the same: the note STAYS while the app
    // is on the phone, the next connect asks)
    assert!(
        x.notes.iter().any(|n| n.contains("note about it stays")),
        "{:?}",
        x.notes
    );
    let id = t.with_phone(|p| p.android_id.clone());
    let left = fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x", &id);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].package, APP);
}

#[test]
fn the_note_carries_the_phones_clock_at_the_tap() {
    let t = setup("FETCHN5B", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 1_000_000;
    put(&t, APP, app);
    t.with_phone(|p| {
        p.uninstall_fails.insert(APP.into());
    });
    // (the install lands late, the uninstall fails: the note stays)
    let h = when_tapped(&t, 1, {
        let phone = t.f.phone(t.id);
        move || {
            let mut p = phone.lock().unwrap();
            p.play.as_mut().unwrap().pending.as_mut().unwrap().1 = 1;
        }
    });
    let _ = t.one(&t.req(&[APP]));
    h.join().unwrap();
    let id = t.with_phone(|p| p.android_id.clone());
    let left = fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x", &id);
    let at = left[0].tapped_at.clone().expect("the tap's time");
    assert!(at.len() == 19 && at.starts_with("20"), "{at}");
    assert_eq!(left[0].version_code, Some(3));
}

// ---- N-6: the leftover path has the same checks

#[test]
fn a_leftover_of_a_foreign_install_is_not_removed_without_a_second_step() {
    let t = setup("FETCHN6", store_phone("en"));
    let journal = t.dir.join("fetch-pending.json");
    let id = t.with_phone(|p| p.android_id.clone());
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| p.install_now(apks).unwrap());
    let remove = |p: &Pending| fetchapk::resolve_leftover(&t.dev, &journal, p, Settle::Remove);
    let note = |tap: Option<&str>, ver: Option<u64>| -> Pending {
        fetchapk::journal_add(&journal, "x", &id, APP).unwrap();
        if let Some(t) = tap {
            fetchapk::journal_tapped(&journal, "x", &id, APP, t).unwrap();
        }
        let mut p = fetchapk::leftovers(&journal, "x", &id)
            .into_iter()
            .find(|p| p.android_id == id)
            .unwrap();
        p.version_code = ver;
        p
    };
    // 1. the user's own adb install (no installer): different
    let p = note(Some("2020-01-01 00:00:00"), None);
    let e = remove(&p).unwrap_err();
    assert!(
        e.starts_with(fetchapk::DIFFERENT_INSTALL) && e.contains("not by the Play Store"),
        "{e}"
    );
    assert!(t.installed(APP), "nothing removed");
    assert_eq!(
        fetchapk::leftovers(&journal, "x", &id).len(),
        1,
        "the note stays"
    );
    // 2. the store's, but before the tap the note names: different
    t.with_phone(|p| {
        p.installers
            .insert(APP.into(), "com.android.vending".into());
    });
    let p = note(Some("2199-01-01 00:00:00"), None);
    let e = remove(&p).unwrap_err();
    assert!(
        e.starts_with(fetchapk::DIFFERENT_INSTALL) && e.contains("before buddy's tap"),
        "{e}"
    );
    assert!(t.installed(APP));
    // 3. a note that never reached the tap: different
    let p = note(None, None);
    let e = remove(&p).unwrap_err();
    assert!(e.contains("never got as far as the tap"), "{e}");
    assert!(t.installed(APP));
    // 4. the version is not the recorded one: different
    let p = note(Some("2020-01-01 00:00:00"), Some(99));
    let e = remove(&p).unwrap_err();
    assert!(e.contains("version"), "{e}");
    assert!(t.installed(APP));
    // 5. a note without the phone's identity: different
    fetchapk::journal_add(&journal, "x", "", APP).unwrap();
    fetchapk::journal_tapped(&journal, "x", "", APP, "2020-01-01 00:00:00").unwrap();
    let p = fetchapk::leftovers(&journal, "x", "")
        .into_iter()
        .find(|p| p.android_id.is_empty())
        .unwrap();
    let e = remove(&p).unwrap_err();
    assert!(e.contains("identity"), "{e}");
    assert!(t.installed(APP));
    // the second, explicit step removes it
    let p = note(None, None);
    let m =
        fetchapk::resolve_leftover(&t.dev, &journal, &p, Settle::RemoveEvenIfDifferent).unwrap();
    assert!(m.contains("removed"), "{m}");
    assert!(!t.installed(APP));
    // and the matching one goes in the first
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| p.install_now(apks).unwrap());
    let p = note(Some("2020-01-01 00:00:00"), Some(4));
    let m = remove(&p).unwrap();
    assert!(m.contains("removed"), "{m}");
    assert!(!t.installed(APP));
}

// ---- N-9: the debug dumps

#[test]
fn the_debug_dumps_keep_no_home_screen_and_no_text_but_buddys_labels() {
    let t = setup("FETCHN9", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.sheet = Some(Sheet::GotItWith("Your download starts now".into()));
    put(&t, APP, app);
    t.play(|p| p.account = Some(("Jane Doe".into(), "jane.doe@example.com".into())));
    let mut req = t.req(&[APP]);
    req.debug_dumps = Some(t.dir.join("dbg"));
    let r = t.one(&req);
    assert!(r.is_ok(), "{}", say(&r));
    let mut seen = 0;
    for d in std::fs::read_dir(t.dir.join("dbg")).unwrap() {
        for f in std::fs::read_dir(d.unwrap().path()).unwrap() {
            let f = f.unwrap();
            let name = f.file_name().to_string_lossy().into_owned();
            assert!(
                !name.contains("before"),
                "the home screen's dump was saved: {name}"
            );
            let text = std::fs::read_to_string(f.path()).unwrap();
            seen += 1;
            assert!(!text.contains("launcher"), "another app's screen in {name}");
            for secret in ["Jane", "Doe", "jane.doe", "@example", "download starts"] {
                assert!(!text.contains(secret), "{secret} in {name}");
            }
        }
    }
    assert!(seen >= 3, "dumps were saved: {seen}");
}

#[test]
fn a_payment_sheet_is_not_written_into_a_debug_dump() {
    let t = setup("FETCHN9B", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.sheet = Some(Sheet::Payment);
    put(&t, APP, app);
    let mut req = t.req(&[APP]);
    req.debug_dumps = Some(t.dir.join("dbg"));
    let r = t.one(&req);
    assert!(r.is_err());
    let pay = play::labels("en").payment;
    let mut files = 0;
    for d in std::fs::read_dir(t.dir.join("dbg")).unwrap() {
        for f in std::fs::read_dir(d.unwrap().path()).unwrap() {
            let text = std::fs::read_to_string(f.unwrap().path()).unwrap();
            files += 1;
            assert!(!text.contains(pay), "the payment text was saved: {text}");
        }
    }
    assert!(files > 0);
}

// ---- N-11: a note that cannot be cleared

#[test]
fn a_note_that_cannot_be_cleared_is_a_note_not_a_leftover_app() {
    let t = setup("FETCHN11", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 1_000_000;
    put(&t, APP, app);
    let lock = t.dir.join("fetch-pending.json.lock");
    let phone = t.f.phone(t.id);
    // (the download ends a moment after the tap; before it, the lock file
    // becomes a directory: the journal can no longer be locked, so the
    // note can no longer be cleared)
    let h = when_tapped(&t, 1, move || {
        let _ = std::fs::remove_file(&lock);
        let _ = std::fs::create_dir(&lock);
        phone
            .lock()
            .unwrap()
            .play
            .as_mut()
            .unwrap()
            .pending
            .as_mut()
            .unwrap()
            .1 = 1;
    });
    let r = t.one(&t.req(&[APP]));
    h.join().unwrap();
    let x = r.as_ref().unwrap_or_else(|e| panic!("{e}"));
    assert!(
        x.notes.iter().any(|n| n.contains("could not be cleared")),
        "{:?}",
        x.notes
    );
    assert!(
        !t.installed(APP),
        "the app is gone, and it is not said to be still there"
    );
    assert!(x.dir.join("base.apk").exists());
}

// ---- N-12: a damaged journal

#[test]
fn a_damaged_journal_is_kept_and_other_notes_are_not_dropped_silently() {
    let d = std::env::temp_dir().join(format!("buddy-fetch-corrupt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let j = d.join("fetch-pending.json");
    // 1. not JSON: set aside whole, a warning, a fresh note written
    std::fs::write(&j, b"{ this is not json").unwrap();
    let (l, w) = fetchapk::leftovers_checked(&j, "s", "");
    assert!(
        l.is_empty() && w.as_deref().is_some_and(|w| w.contains(".corrupt")),
        "{w:?}"
    );
    assert_eq!(
        std::fs::read(d.join("fetch-pending.json.corrupt")).unwrap(),
        b"{ this is not json"
    );
    assert!(!j.exists());
    // 2. one good note and one unreadable: both kept in a copy, the good
    // one carried on, a warning
    std::fs::write(
        &j,
        br#"[{"serial":"s","package":"org.example.good","started":5},{"serial":"s","package":"../bad","started":5}]"#,
    )
    .unwrap();
    let w = fetchapk::journal_add(&j, "s", "", APP).unwrap();
    assert!(w.is_some_and(|w| w.contains("could not be read")));
    let now = fetchapk::leftovers(&j, "s", "");
    assert_eq!(now.len(), 2, "{now:?}");
    assert!(
        d.join("fetch-pending.json.corrupt.1").exists(),
        "the first .corrupt is never overwritten"
    );
    assert!(
        std::fs::read_to_string(d.join("fetch-pending.json.corrupt.1"))
            .unwrap()
            .contains("../bad")
    );
    // 3. a full journal refuses a new note instead of dropping an old one
    let _ = std::fs::remove_file(&j);
    for k in 0..64 {
        fetchapk::journal_add(&j, "s", "", &format!("org.example.p{k}")).unwrap();
    }
    assert!(fetchapk::journal_add(&j, "s", "", APP).is_err());
    assert_eq!(fetchapk::leftovers(&j, "s", "").len(), 64);
    let _ = std::fs::remove_dir_all(&d);
}

// ---- N-13: the export's files

#[test]
fn info_json_is_written_whole_and_stale_staging_is_said() {
    let t = setup("FETCHN13", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    let req = t.req(&[APP]);
    std::fs::create_dir_all(req.dest.join(".buddy-fetch-old-run")).unwrap();
    let (r, evs) = t.run(&req, &Cancel::new());
    let x = r[0].as_ref().unwrap_or_else(|e| panic!("{e}"));
    assert!(x.dir.join("info.json").is_file());
    assert!(!x.dir.join("info.json.tmp").exists());
    assert!(
        logs(&evs).contains(".buddy-fetch-old-run"),
        "{}",
        logs(&evs)
    );
    assert!(
        req.dest.join(".buddy-fetch-old-run").exists(),
        "never deleted"
    );
}

// ---- N-2 / N-8: what the phone's own words say

#[test]
fn package_facts_read_android_10_to_15_and_nothing_else() {
    let dump = |first: &str, extra: &str| {
        format!(
            "Activity Resolver Table:\n  Non-Data Actions:\n      android.intent.action.MAIN:\n        1 org.example.other/.Main\n\nPackages:\n  Package [org.example.other] (1111):\n    userId=10001\n    versionCode=1 minSdk=26 targetSdk=33\n    firstInstallTime=2019-01-01 00:00:00\n    lastUpdateTime=2019-01-01 00:00:00\n    installerPackageName=com.other.store\n  Package [{APP}] (aaaa):\n    userId=10200\n    versionCode=12 minSdk=26 targetSdk=34\n    versionName=1.2\n    firstInstallTime={first}\n    lastUpdateTime={first}\n    installerPackageName=com.android.vending\n    User 0: ceDataInode=5 installed=true\n      firstInstallTime=2001-01-01 00:00:00\n{extra}\nHidden system packages:\n  Package [{APP}] (bbbb):\n    versionCode=1\n    firstInstallTime=2018-01-01 00:00:00\n"
        )
    };
    let f = fetchapk::parse_package_facts(&dump("2026-12-25 10:30:05", ""), APP).unwrap();
    assert_eq!(f.version_code, Some(12));
    assert_eq!(f.installer.as_deref(), Some("com.android.vending"));
    assert_eq!(
        f.first_install,
        fetchapk::parse_phone_time("2026-12-25 10:30:05")
    );
    assert_eq!(f.first_install, f.installed_at());
    // (a fraction of a second, and the ISO form of some builds)
    let f = fetchapk::parse_package_facts(&dump("2026-12-25 10:30:05.123", ""), APP).unwrap();
    assert!(f.first_install.is_some());
    let f = fetchapk::parse_package_facts(&dump("2026-12-25T10:30:05", ""), APP).unwrap();
    assert!(f.first_install.is_some());
    // (a time that does not parse is no time: no proof)
    let f = fetchapk::parse_package_facts(&dump("yesterday", ""), APP).unwrap();
    assert_eq!(f.first_install, None);
    // (a package that is not there)
    assert!(fetchapk::parse_package_facts("Unable to find package: x\n", APP).is_none());
    assert!(
        fetchapk::parse_package_facts(&dump("2026-12-25 10:30:05", ""), "org.example.nope")
            .is_none()
    );
    // (the other package's lines are never read as this one's)
    let f = fetchapk::parse_package_facts(&dump("2026-12-25 10:30:05", ""), "org.example.other")
        .unwrap();
    assert_eq!(f.installer.as_deref(), Some("com.other.store"));
    assert_eq!(f.version_code, Some(1));
}

#[test]
fn phone_times_compare_in_the_phones_own_clock() {
    let a = fetchapk::parse_phone_time("2026-12-25 10:30:05").unwrap();
    let b = fetchapk::parse_phone_time("2026-12-25 10:30:06").unwrap();
    assert_eq!(b - a, 1);
    assert_eq!(fetchapk::fmt_phone_time(a), "2026-12-25 10:30:05");
    assert_eq!(fetchapk::parse_phone_time("1970-01-01 00:00:00"), Some(0));
    for bad in [
        "",
        "2026-12-25",
        "2026-13-25 10:00:00",
        "2026-12-25 25:00:00",
        "x y",
        "2026-12-25 10:00",
    ] {
        assert_eq!(fetchapk::parse_phone_time(bad), None, "{bad}");
    }
    // (the package list: with and without the installer column)
    let m = fetchapk::parse_packages_i(
        "package:org.example.a  installer=com.android.vending\npackage:org.example.b  installer=null\npackage:org.example.c\ngarbage\npackage:../x  installer=y\n",
    );
    assert_eq!(m.len(), 3);
    assert_eq!(m["org.example.a"].as_deref(), Some("com.android.vending"));
    assert_eq!(m["org.example.b"], None);
    assert_eq!(m["org.example.c"], None);
}

// ---- F-2: the package snapshot must be trustworthy

#[test]
fn a_package_list_that_cannot_be_trusted_gives_no_stray_conclusion() {
    let t = setup("FETCHF2A", store_phone("en"));
    let mut app = StoreApp::free(t.apks(APP, 3, &[]));
    app.polls = 60;
    put(&t, APP, app);
    put(&t, SUCCESSOR, StoreApp::free(t.apks(SUCCESSOR, 2, &[])));
    t.play(|p| {
        p.foreign_install = Some((5, SUCCESSOR.into()));
        p.foreign_by_store = true;
    });
    // (every read of the list ends with status 1 and a cut-off line)
    t.with_phone(|p| p.list_fails = 1000);
    let (r, evs) = t.run(&t.req(&[APP]), &Cancel::new());
    let x = r[0].as_ref().unwrap_or_else(|e| panic!("{e}"));
    assert!(logs(&evs).contains("NO snapshot"), "{}", logs(&evs));
    assert!(stray_events(&evs).is_empty(), "no stray action");
    assert!(
        !x.notes.iter().any(|n| n.contains("also installed")),
        "{:?}",
        x.notes
    );
    // (the requested app's own logic still ran)
    t.play(|p| assert_eq!(p.uninstalled, [APP]));
    assert!(t.installed(SUCCESSOR));
    assert!(journal_empty(&t));
}

#[test]
fn a_list_cut_short_once_is_read_again_and_old_apps_are_no_strays() {
    let t = setup("FETCHF2B", store_phone("en"));
    // (two apps that were there already, by the store, with install times
    // that would pass for "after the tap" - only the snapshot keeps them out)
    for (name, code) in [(DEP, 2u64), (SUCCESSOR, 3)] {
        let apks = t.apks(name, code, &[]);
        t.with_phone(|p| {
            p.install_now(apks).unwrap();
            p.installers
                .insert(name.into(), "com.android.vending".into());
            p.install_times.insert(name.into(), FAR_FUTURE.into());
        });
    }
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    t.with_phone(|p| p.list_cuts = 1);
    let (r, evs) = t.run(&t.req(&[APP]), &Cancel::new());
    assert!(r[0].is_ok(), "{}", say(&r[0]));
    assert!(stray_events(&evs).is_empty(), "{:?}", stray_events(&evs));
    assert!(!logs(&evs).contains("NO snapshot"), "{}", logs(&evs));
    assert!(t.installed(DEP) && t.installed(SUCCESSOR));
}

// ---- F-3: only the current user's copy is ever removed

#[test]
fn a_copy_for_another_profile_is_kept() {
    let t = setup("FETCHF3A", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    // (the store puts the app into the work profile as well)
    t.play(|p| {
        p.also_users.insert(APP.into(), vec![10]);
    });
    let r = t.one(&t.req(&[APP]));
    let x = r.as_ref().unwrap_or_else(|e| panic!("{e}"));
    assert!(
        x.notes
            .iter()
            .any(|n| n.contains("user/profile 10") && n.contains("left those copies alone")),
        "{:?}",
        x.notes
    );
    // (the current user's copy is gone, the profile's is there)
    let users = t.with_phone(|p| p.apps.get(APP).map(|a| a.users.clone()));
    assert_eq!(users, Some(vec![10]));
    assert!(
        t.commands()
            .iter()
            .all(|c| !c.starts_with("pm uninstall ") || c.contains("--user 0")),
        "{:?}",
        t.commands()
    );
    assert!(journal_empty(&t));
}

#[test]
fn a_leftover_is_removed_for_the_current_user_only() {
    let t = setup("FETCHF3B", store_phone("en"));
    let journal = t.dir.join("fetch-pending.json");
    let id = t.with_phone(|p| p.android_id.clone());
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| {
        p.install_now(apks).unwrap();
        p.installers
            .insert(APP.into(), "com.android.vending".into());
        p.apps.get_mut(APP).unwrap().users.push(10);
    });
    fetchapk::journal_add(&journal, "x", &id, APP).unwrap();
    fetchapk::journal_tapped(&journal, "x", &id, APP, "2020-01-01 00:00:00").unwrap();
    let p = fetchapk::leftovers(&journal, "x", &id).remove(0);
    let m = fetchapk::resolve_leftover(&t.dev, &journal, &p, Settle::Remove).unwrap();
    assert!(m.contains("removed") && m.contains("profile 10"), "{m}");
    let users = t.with_phone(|p| p.apps.get(APP).map(|a| a.users.clone()));
    assert_eq!(users, Some(vec![10]), "the other profile keeps its copy");
}

// ---- F-8: a damaged journal that cannot be moved aside is never overwritten

#[test]
fn a_journal_that_cannot_be_moved_aside_is_not_written_over_and_no_fetch_starts() {
    let t = setup("FETCHL1", store_phone("en"));
    put(&t, APP, StoreApp::free(t.apks(APP, 3, &[])));
    let j = t.dir.join("fetch-pending.json");
    std::fs::write(&j, b"{ damaged, with notes that may matter").unwrap();
    // (no free .corrupt name: it can not be set aside)
    std::fs::write(t.dir.join("fetch-pending.json.corrupt"), b"x").unwrap();
    for n in 1..100 {
        std::fs::write(t.dir.join(format!("fetch-pending.json.corrupt.{n}")), b"x").unwrap();
    }
    let r = t.one(&t.req(&[APP]));
    let e = r.unwrap_err().to_string();
    assert!(
        e.contains("pending note could not be written") && e.contains("NOT written over"),
        "{e}"
    );
    assert_eq!(
        std::fs::read(&j).unwrap(),
        b"{ damaged, with notes that may matter",
        "the damaged file is untouched"
    );
    t.play(|p| assert!(p.taps.is_empty(), "nothing was tapped"));
    assert!(!t.installed(APP));
    assert!(fetchapk::journal_add(&j, "x", "", APP).is_err());
    assert!(fetchapk::journal_clear(&j, "x", "", APP).is_ok());
    assert_eq!(
        std::fs::read(&j).unwrap(),
        b"{ damaged, with notes that may matter"
    );
}

#[test]
fn unreadable_entries_are_copied_aside_once() {
    let d = std::env::temp_dir().join(format!("buddy-fetch-once-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let j = d.join("fetch-pending.json");
    std::fs::write(
        &j,
        br#"[{"serial":"s","package":"org.example.good","started":5},{"serial":"s","package":"../bad","started":5}]"#,
    )
    .unwrap();
    // (reads - the leftover check at every connect - copy nothing)
    for _ in 0..5 {
        let (l, w) = fetchapk::leftovers_checked(&j, "s", "");
        assert_eq!(l.len(), 1);
        assert!(w.is_some());
    }
    let copies = |d: &Path| {
        std::fs::read_dir(d)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".corrupt")
            })
            .count()
    };
    assert_eq!(copies(&d), 0, "no copy without a write");
    fetchapk::journal_add(&j, "s", "", APP).unwrap();
    assert_eq!(copies(&d), 1);
    fetchapk::journal_add(&j, "s", "", "org.example.more").unwrap();
    let _ = fetchapk::journal_clear(&j, "s", "", APP);
    assert_eq!(copies(&d), 1, "one copy, not one per write");
    let _ = std::fs::remove_dir_all(&d);
}

// ---- F-9: a pulled APK whose manifest can not be read

#[test]
fn a_pulled_apk_without_a_readable_manifest_is_exported_as_unverified() {
    let t = setup("FETCHL2", store_phone("en"));
    let mut apk = t.apks(APP, 3, &[]).remove(0);
    // (the end of the ZIP is broken: the fake phone still knows the app by
    // its marker, buddy's manifest reader does not)
    let at = apk
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .expect("an end record");
    apk[at..at + 4].copy_from_slice(b"XXXX");
    put(&t, APP, StoreApp::free(vec![apk]));
    let r = t.one(&t.req(&[APP]));
    let x = r.as_ref().unwrap_or_else(|e| panic!("{e}"));
    assert!(!x.verified);
    let name = x.dir.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.starts_with("UNVERIFIED-"), "{name}");
    assert!(
        x.notes.iter().any(|n| n.contains("UNVERIFIED")),
        "{:?}",
        x.notes
    );
    let info = info_json(x);
    assert!(info["package"].is_null(), "{info}");
    assert_eq!(info["requested_package"], APP);
    assert_eq!(info["package_verified"], false);
    // (the uninstall followed the normal rules)
    assert!(!t.installed(APP));
    t.play(|p| assert_eq!(p.uninstalled, [APP]));
}

// ---- "Remove it anyway" needs the phone's identity

#[test]
fn remove_it_anyway_needs_a_known_matching_identity_or_a_third_step() {
    let t = setup("FETCHL3", store_phone("en"));
    let journal = t.dir.join("fetch-pending.json");
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| p.install_now(apks).unwrap());
    // (a note without the phone's identity)
    fetchapk::journal_add(&journal, "x", "", APP).unwrap();
    let p = fetchapk::leftovers(&journal, "x", "").remove(0);
    let e = fetchapk::resolve_leftover(&t.dev, &journal, &p, Settle::RemoveEvenIfDifferent)
        .unwrap_err();
    assert!(e.starts_with(fetchapk::IDENTITY_UNCONFIRMED), "{e}");
    assert!(t.installed(APP), "nothing removed on the second step");
    // (the third, explicit step names the uncertainty and removes)
    let m =
        fetchapk::resolve_leftover(&t.dev, &journal, &p, Settle::RemoveUnconfirmedPhone).unwrap();
    assert!(m.contains("removed"), "{m}");
    assert!(!t.installed(APP));
}

/// Fetch APK over the phone's own network, with the program's real times
/// (what the Fetch tab starts with, stretched for the link as it is for a
/// Bluetooth phone): every look at the store's page is a UI dump and a pull
/// through a 40 ms, 300 kB/s wire. Nothing of the flow times out on the
/// link's account, and the rule of the feature holds.
#[test]
fn the_whole_flow_over_a_bluetooth_link_with_the_production_times() {
    let serial = "192.168.44.1:5555";
    buddy_adb::ctl::set_link_factor(serial, 3);
    let t = setup_on(
        serial,
        store_phone("en"),
        Some((Duration::from_millis(40), 300_000)),
    );
    let apks = t.apks(APP, 7, &["config.arm64_v8a"]);
    t.with_phone(|p| {
        p.play
            .as_mut()
            .unwrap()
            .apps
            .insert(APP.into(), StoreApp::free(apks))
    });
    let mut req = t.req(&[APP]);
    req.timing = Timing::default().for_link(buddy_adb::ctl::link_factor(serial));
    // (the production page wait is 25 s, stretched: the fake's page is there at once)
    assert!(req.timing.page_wait >= Duration::from_secs(75));
    let started = std::time::Instant::now();
    let e = t.one(&req).unwrap_or_else(|e| panic!("over the link: {e}"));
    eprintln!("Fetch APK over the link took {:?}", started.elapsed());
    assert_eq!(e.files, 2);
    assert_safe(&t, APP);
    assert!(journal_empty(&t));
    buddy_adb::ctl::set_link_factor(serial, 1);
}

// ---------------------------------------------------- the strict fake

/// Runs a shell command on the fake phone: (status, stdout, stderr).
fn sh(t: &T, line: &str) -> (i32, String, String) {
    let o = t
        .dev
        .run(
            &buddy_device::cmd::Cmd::new("sh")
                .lit("-c")
                .arg(line)
                .unwrap(),
            &Ctl::timeout(Duration::from_secs(5)),
        )
        .unwrap();
    (
        o.status,
        o.stdout_text(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn the_fake_refuses_what_a_real_phone_refuses() {
    // (the fake was written by the author of the code it checks, and it
    // took `am start --activity-new-task`, which Intent.parseCommandArgs
    // refuses: now every command of the flow has the grammar of AOSP)
    let t = setup("FETCHSTRICT1", store_phone("en"));
    // am start: an unknown option: the exception, status 255, on stderr
    let (st, out, err) = sh(
        &t,
        "am start -a android.intent.action.VIEW -d 'market://details?id=x' -p com.android.vending --activity-new-task",
    );
    assert_eq!(st, 255);
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("Exception occurred while executing 'start':")
            && err.contains(
                "java.lang.IllegalArgumentException: Unknown option: --activity-new-task"
            ),
        "{err}"
    );
    // a missing argument
    let (st, _, err) = sh(&t, "am start -a");
    assert_eq!(st, 255);
    assert!(err.contains("Argument expected after \"-a\""), "{err}");
    // no intent at all
    let (st, _, err) = sh(&t, "am start --activity-clear-task");
    assert_eq!(st, 255);
    assert!(err.contains("No intent supplied"), "{err}");
    // pm list packages: the error is on STDOUT with status 255
    let (st, out, _) = sh(&t, "pm list packages --bogus");
    assert_eq!(st, 255);
    assert!(out.contains("Error: Unknown option: --bogus"), "{out}");
    // pm path without a package
    let (st, _, err) = sh(&t, "pm path --user 0");
    assert_eq!(st, 1);
    assert!(err.contains("Error: no package specified"), "{err}");
    // input: a bad argument is the usage and "Error:" with status 0
    let (st, _, err) = sh(&t, "input tap 10");
    assert_eq!(st, 0);
    assert!(
        err.contains("Usage: input") && err.contains("Error:"),
        "{err}"
    );
    let (st, _, err) = sh(&t, "input tap ten twenty");
    assert_eq!(st, 0);
    assert!(err.contains("Invalid arguments for command: tap"), "{err}");
    // uiautomator: a failed dump has status 0 and the error on stderr
    t.play(|p| p.idle_fails = 1);
    let (st, out, err) = sh(&t, "uiautomator dump /data/local/tmp/x.xml");
    assert_eq!(st, 0);
    assert!(out.is_empty() && err.contains("ERROR: could not get idle state."));
    // ... and a good one has the tool's own spelling
    let (st, out, _) = sh(&t, "uiautomator dump /data/local/tmp/x.xml");
    assert_eq!(st, 0);
    assert_eq!(out, "UI hierchary dumped to: /data/local/tmp/x.xml\n");
    // the display is never changed
    let (st, _, err) = sh(&t, "wm density 480");
    assert_eq!(st, 255);
    assert!(err.contains("must not change the display"), "{err}");
}

#[test]
fn every_command_the_flow_sends_has_a_grammar_in_the_strict_fake() {
    let t = setup("FETCHSTRICT2", store_phone("en"));
    let apks = t.apks(APP, 3, &[]);
    put(&t, APP, StoreApp::free(apks));
    // (one run that goes through the ladder: an idle failure, the sheet)
    t.play(|p| p.idle_fails = 1);
    let r = t.one(&t.req(&[APP]));
    assert!(r.is_ok(), "{}", say(&r));
    // a second one the manual way (the cleanup, the store's stop)
    let b = "org.example.manual";
    put(&t, b, StoreApp::page(Page::Unknown, t.apks(b, 5, &[])));
    let mut req = t.req(&[b]);
    req.manual_fallback = true;
    req.timing.manual_wait = Duration::from_millis(200);
    let _ = t.one(&req);
    let (checked, unvalidated) = t.play(|p| (p.checked.clone(), p.unvalidated.clone()));
    for must in [
        "am start",
        "am force-stop",
        "am get-current-user",
        "pm path",
        "pm list",
        "pm uninstall",
        "dumpsys activity",
        "dumpsys window",
        "dumpsys package",
        "dumpsys power",
        "input tap",
        "input keyevent",
        "uiautomator dump",
        "date +%Y-%m-%d %H:%M:%S",
        "wm density",
        "rm -f",
    ] {
        assert!(
            checked.iter().any(|c| c.starts_with(must)),
            "{must} was never sent or never checked: {checked:?}"
        );
    }
    // (what is left without a grammar: the pull and the read of the
    // phone's properties - reads that take no option of ours)
    let allowed = [
        "getprop",
        "sha256sum",
        "echo",
        "stat",
        "ls",
        "cat",
        "dd",
        "sh",
        "id",
        "echo",
        "true",
        "uname",
        "which",
    ];
    for u in &unvalidated {
        let n = u.split(' ').next().unwrap();
        assert!(
            allowed.contains(&n),
            "a command without a grammar in the strict fake: {u} (all: {unvalidated:?})"
        );
    }
}

#[test]
fn a_package_called_error_is_no_failed_start() {
    // (`am start` echoes the intent, with the package's name in it: a word
    // "Error" in a package's name is no error of the start)
    let t = setup("FETCHERRNAME", store_phone("en"));
    let name = "org.example.ErrorLogger";
    put(&t, name, StoreApp::free(t.apks(name, 2, &[])));
    let r = t.one(&t.req(&[name]));
    assert!(r.is_ok(), "{}", say(&r));
}
