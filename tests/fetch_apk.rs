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
    self, Exported, FetchError, FetchEv, Pending, Request, Timing, export_installed, iso_utc,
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
    let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    buddy_adb::conn::set_connect_hook(buddy_fake::small_buffers);
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone(name, phone);
    let dev = Device::open(
        &Adb::new(Server::new(f.addr).unwrap()),
        &Transport {
            serial: name.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5) * WAIT_SLACK),
    )
    .unwrap();
    let dir = std::env::temp_dir().join(format!("buddy-fetch-{name}-{}", std::process::id()));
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
                && c.ends_with(" -p com.android.vending")
                || c == "am force-stop com.android.vending"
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
    fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x").is_empty()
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
fn fifteen_languages() {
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
    assert_eq!(codes.len(), 15);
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
        *s2.lock().unwrap() = fetchapk::leftovers(&j2, "x").len() == 1;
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
    let left = fetchapk::leftovers(&t.dir.join("fetch-pending.json"), "x");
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
    assert!(
        matches!(&r, Err(FetchError::Failed(m)) if m.contains("tap was refused")),
        "{}",
        say(&r)
    );
    assert!(!t.installed(APP));
}

// --------------------------------------------------------------- journal

#[test]
fn leftovers_are_offered_and_settled() {
    let t = setup("FETCHJ", store_phone("en"));
    let journal = t.dir.join("fetch-pending.json");
    // a crash after the install: the note and the app
    fetchapk::journal_add(&journal, "x", APP).unwrap();
    fetchapk::journal_add(&journal, "other-phone", "org.example.other").unwrap();
    let apks = t.apks(APP, 4, &[]);
    t.with_phone(|p| p.install_now(apks).unwrap());
    let left = fetchapk::leftovers(&journal, "x");
    assert_eq!(left.len(), 1, "only this phone's");
    assert_eq!(left[0].package, APP);
    assert_eq!(left[0].buddy, env!("CARGO_PKG_VERSION"));
    // "keep": the app stays, the note goes
    let msg = fetchapk::resolve_leftover(&t.dev, &journal, &left[0], false).unwrap();
    assert!(msg.contains("stays"), "{msg}");
    assert!(t.installed(APP));
    assert!(fetchapk::leftovers(&journal, "x").is_empty());
    assert_eq!(
        fetchapk::leftovers(&journal, "other-phone").len(),
        1,
        "another phone's note is not touched"
    );
    // "remove"
    fetchapk::journal_add(&journal, "x", APP).unwrap();
    let p = fetchapk::leftovers(&journal, "x").remove(0);
    let msg = fetchapk::resolve_leftover(&t.dev, &journal, &p, true).unwrap();
    assert!(msg.contains("removed"), "{msg}");
    assert!(!t.installed(APP));
    assert!(fetchapk::leftovers(&journal, "x").is_empty());
    // not on the phone any more: the note just goes
    fetchapk::journal_add(&journal, "x", APP).unwrap();
    let p = fetchapk::leftovers(&journal, "x").remove(0);
    let msg = fetchapk::resolve_leftover(&t.dev, &journal, &p, true).unwrap();
    assert!(msg.contains("not on the phone"), "{msg}");
    assert!(fetchapk::leftovers(&journal, "x").is_empty());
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
        assert!(fetchapk::leftovers(&j, "s").is_empty());
        fetchapk::journal_add(&j, "s", APP).unwrap();
        assert_eq!(fetchapk::leftovers(&j, "s").len(), 1);
    }
    fetchapk::journal_clear(&j, "s", APP).unwrap();
    assert!(!j.exists(), "an empty journal is no file");
    // clearing what is not there is fine
    fetchapk::journal_clear(&j, "s", APP).unwrap();
    let _: Pending = {
        fetchapk::journal_add(&j, "s", APP).unwrap();
        fetchapk::leftovers(&j, "s").remove(0)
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
    let h = user_taps_when(&t, Duration::from_millis(250), |p| p.taps.len() >= 3);
    let mut req = t.req(&[APP]);
    req.manual_fallback = true;
    req.timing.manual_wait = Duration::from_secs(3);
    let (r, evs) = t.run(&req, &Cancel::new());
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
