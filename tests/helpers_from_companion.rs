//! The ADB helpers run from the installed companion's APK
//! (crate::helper_source; axross-android-companion's docs/HELPERS-IN-APK.md)
//! against fake phones whose companion APK is signed (v2) with a
//! certificate made per run and carries - or not - the helpers:
//!
//! - from the APK: a checked companion 0.5.0 runs each helper (mirror,
//!   audio, screen off) with `CLASSPATH=<its base.apk>`, nothing pushed,
//!   no jar asked for;
//! - the jar pushed instead: no companion, an older one (no helpers
//!   inside), one signed with another certificate (its digest pinned), one
//!   whose digest is no known release;
//! - the time between the check and the start: the APK replaced (another
//!   signer's, same path) or gone (an update moved it) right before the
//!   start - the start command's own check refuses it, nothing runs from
//!   it, the jar is pushed;
//! - the window says which way: "helper: from companion 0.5.0" or
//!   "helper: pushed" (the screen-off switch, in the real App);
//! - review fixes: a companion whose helper is older than the jar this
//!   build pins (a release trusted by its signed SHA256SUMS) gets the jar
//!   (M1); a helper from the APK that refuses its arguments gets the jar
//!   (L4); two `base.apk` lines, a path not of PackageManager's shape, an
//!   APK whose bytes read back are not the digest's - refused; the
//!   screen-off helper's APK replaced before its start - the jar, said.
#![cfg(unix)]

mod common;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::helper_source::{self, HelperWay};
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::screen::screen_off::Shown;
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::chaos::serial;
use buddy_fake::companion::{APK_PATH, SwapAt, helpers_dex, sha256_hex};
use buddy_fake::zipw::{File, TestSigner};
use buddy_fake::{BenchScreen, FakeCompanion, FakeServer, Node, Phone};

const FRAME_WALL: Duration = Duration::from_millis(250);

/// The companion APKs of this run.
struct Apks {
    /// 0.5.0, the helpers inside, signed with the pinned certificate.
    good: Vec<u8>,
    /// 0.3.9: pinned, the pinned certificate, no helpers inside.
    old: Vec<u8>,
    /// Pinned as 0.5.2, the helpers inside - signed with another certificate.
    strange: Vec<u8>,
    /// The pinned certificate, the helpers inside - its digest no release.
    unknown: Vec<u8>,
    /// Another signer's APK with the helpers inside (what replaces the good
    /// one between the check and the start).
    swapped: Vec<u8>,
    /// Pinned as 0.5.4, the pinned certificate - its helpers a newer
    /// companion's (0.9.0: they refuse what this build asks).
    future: Vec<u8>,
    /// 0.5.0 by its signed SHA256SUMS only (setup::add_verified), the
    /// pinned certificate.
    sums: Vec<u8>,
    /// Pinned as 0.5.5, used by one test only: what the phone's hash says
    /// while other bytes are read back (its certificate never checked
    /// before in this run - a digest's check is remembered).
    readback: Vec<u8>,
    /// Pinned as 0.5.6, the pinned certificate - and on the deny-list
    /// (BUDDY_HELPER_APK_TEST_DENY).
    denied: Vec<u8>,
    /// 0.5.7, the pinned certificate, not pinned: known by its signed
    /// sums only (setup::add_verified_sums) in one test.
    sums_ok: Vec<u8>,
    /// 0.5.8, another certificate, not pinned: its digest in signed sums
    /// (setup::add_verified_sums) in one test - C-3.
    sums_foreign: Vec<u8>,
    /// 0.5.9 and 0.5.00, the pinned certificate, not pinned: known by
    /// their signed sums only, read back from a slow phone (C2-4).
    slow_a: Vec<u8>,
    slow_b: Vec<u8>,
}

fn apk(s: &TestSigner, version: &str, helpers: bool) -> Vec<u8> {
    apk_with(s, version, helpers.then_some(version))
}

/// An APK of *version* whose dex carries the helpers of *helpers* (None:
/// no helpers).
fn apk_with(s: &TestSigner, version: &str, helpers: Option<&str>) -> Vec<u8> {
    let manifest = format!("<manifest versionName=\"{version}\"/>");
    let dex = if let Some(h) = helpers {
        helpers_dex(h)
    } else {
        b"dex\n035\0 the companion without helpers".to_vec()
    };
    s.sign(&[
        File {
            name: "AndroidManifest.xml",
            data: manifest.as_bytes(),
            deflate: false,
        },
        File {
            name: "classes.dex",
            data: &dex,
            deflate: false,
        },
    ])
}

/// The APKs, their pins (debug builds' test pins), and the helpers' jars
/// beside the "program" with theirs - once for the whole binary.
fn apks() -> &'static Apks {
    static APKS: OnceLock<Apks> = OnceLock::new();
    APKS.get_or_init(|| {
        let signer = TestSigner::new("Companion Test");
        let stranger = TestSigner::new("Someone Else");
        let a = Apks {
            // (the good one: the release this build pins its helpers' jars
            // at - a companion older than that is never run from)
            good: apk(&signer, "0.5.0", true),
            old: apk(&signer, "0.3.9", false),
            strange: apk(&stranger, "0.5.2", true),
            unknown: apk(&signer, "0.5.3", true),
            swapped: apk(&stranger, "0.5.0", true),
            future: apk_with(&signer, "0.5.4", Some("0.9.0")),
            sums: apk_with(&signer, "0.5.0-sums", Some("0.5.0")),
            readback: apk_with(&signer, "0.5.5", Some("0.5.5")),
            denied: apk_with(&signer, "0.5.6", Some("0.5.6")),
            sums_ok: apk_with(&signer, "0.5.7", Some("0.5.7")),
            sums_foreign: apk_with(&stranger, "0.5.8", Some("0.5.8")),
            slow_a: apk_with(&signer, "0.5.9", Some("0.5.9")),
            slow_b: apk_with(&signer, "0.5.00", Some("0.5.00")),
        };
        let cert = ring::digest::digest(&ring::digest::SHA256, &signer.cert);
        let cert: String = cert.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let dir = buddy_fake::scratch::shared(format!("buddy-helpers-apk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jar = |name: &str, bytes: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let mirror = jar("axross-adb-mirror-test.jar", buddy_fake::mirror::JAR);
        let audio = jar("axross-adb-audio-test.jar", buddy_fake::audio::JAR);
        let display = jar(
            "axross-adb-display-test.jar",
            buddy_fake::tools::DISPLAY_JAR,
        );
        // SAFETY: set once, before any thread of this binary reads them
        unsafe {
            std::env::set_var(
                "BUDDY_HELPER_APK_TEST_PIN",
                format!(
                    "0.5.0:{},0.3.9:{},0.5.2:{},0.5.4:{},0.5.5:{},0.5.6:{}",
                    sha256_hex(&a.good),
                    sha256_hex(&a.old),
                    sha256_hex(&a.strange),
                    sha256_hex(&a.future),
                    sha256_hex(&a.readback),
                    sha256_hex(&a.denied)
                ),
            );
            std::env::set_var("BUDDY_HELPER_APK_TEST_DENY", sha256_hex(&a.denied));
            std::env::set_var("BUDDY_COMPANION_CERT_TEST_PIN", cert);
            std::env::set_var("BUDDY_MIRROR_TEST_PIN", sha256_hex(buddy_fake::mirror::JAR));
            std::env::set_var("BUDDY_MIRROR_JAR", &mirror);
            std::env::set_var("BUDDY_AUDIO_TEST_PIN", sha256_hex(buddy_fake::audio::JAR));
            std::env::set_var("BUDDY_AUDIO_JAR", &audio);
            std::env::set_var(
                "BUDDY_DISPLAY_TEST_PIN",
                sha256_hex(buddy_fake::tools::DISPLAY_JAR),
            );
            std::env::set_var("BUDDY_DISPLAY_JAR", &display);
        }
        a
    })
}

/// A phone with the companion whose APK is *apk* (None: no companion).
fn phone(apk: Option<&[u8]>) -> Phone {
    let mut p = Phone::new("Pixel_9");
    p.bench = Some(BenchScreen::new(270, 600, 8));
    if let Some(apk) = apk {
        p = p.with_companion(FakeCompanion::new());
        p.files.insert(APK_PATH.to_vec(), Node::file(apk));
    }
    p
}

fn device(f: &FakeServer, serial: &str, id: u64) -> Device {
    Device::open(
        &Adb::new(Server::new(f.addr).unwrap()),
        &Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap()
}

/// Where each helper start ran from on the phone (its CLASSPATH).
fn runs(f: &FakeServer, id: u64) -> Vec<(String, String)> {
    f.phone(id).lock().unwrap().helper_runs.clone()
}

fn jars_left(f: &FakeServer, id: u64) -> Vec<String> {
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .keys()
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .filter(|k| k.starts_with("/data/local/tmp/axross-adb-"))
        .collect()
}

const APK: &str = "/data/app/~~c==/io.github.c0decave.axross.companion-d==/base.apk";

/// The fast mode's helper started once on a phone like *p*: how it got
/// there, the jars asked for, where it ran from.
fn mirror_on(serial: &str, p: Phone) -> (HelperWay, usize, Vec<(String, String)>) {
    apks();
    let f = FakeServer::start();
    let id = f.add_phone(serial, p);
    let dev = device(&f, serial, id);
    let asked = Arc::new(AtomicUsize::new(0));
    let a2 = asked.clone();
    let jar = move || {
        a2.fetch_add(1, Ordering::SeqCst);
        Some(buddy_fake::mirror::JAR.to_vec())
    };
    let fs = axross_android_buddy::fastmode::start(&dev, &jar, Default::default(), &Cancel::new())
        .unwrap_or_else(|e| panic!("the fast mode did not start: {}", e.msg));
    let way = fs.way.clone();
    drop(fs);
    let ran = runs(&f, id);
    // (the start command's own check said the APK changed: noted for the
    // tests of the time between the check and the start)
    let refused = f
        .phone(id)
        .lock()
        .unwrap()
        .commands
        .iter()
        .any(|c| c == "echo ERROR companion-apk");
    REFUSED.with(|r| r.set(refused));
    // (nothing left in /data/local/tmp, either way)
    let t = Instant::now();
    while !jars_left(&f, id).is_empty() && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        jars_left(&f, id).is_empty(),
        "a jar stayed: {:?}",
        jars_left(&f, id)
    );
    (way, asked.load(Ordering::SeqCst), ran)
}

thread_local! {
    /// The last [`mirror_on`]'s start command refused the APK (its digest
    /// changed since the check).
    static REFUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn refused() -> bool {
    REFUSED.with(|r| r.get())
}

fn mirror_main() -> String {
    buddy_fake::mirror::MAIN.to_owned()
}

#[test]
fn a_checked_companion_runs_the_fast_modes_helper_from_its_apk() {
    let _s = serial();
    let a = apks();
    let (way, asked, ran) = mirror_on("HAPK1", phone(Some(&a.good)));
    assert!(!refused());
    assert_eq!(way, HelperWay::Companion("0.5.0".into()));
    assert_eq!(way.label(), "helper: from companion 0.5.0");
    assert_eq!(asked, 0, "no jar is asked for when the APK is used");
    assert_eq!(ran, vec![(mirror_main(), APK.to_owned())]);
}

#[test]
fn without_the_companion_the_jar_is_pushed() {
    let _s = serial();
    let (way, asked, ran) = mirror_on("HAPK2", phone(None));
    assert_eq!(way, HelperWay::Pushed);
    assert_eq!(way.label(), "helper: pushed");
    assert_eq!(asked, 1);
    assert_eq!(ran.len(), 1);
    assert!(
        ran[0].1.starts_with("/data/local/tmp/axross-adb-mirror-"),
        "{ran:?}"
    );
}

#[test]
fn an_older_companion_without_the_helpers_gets_the_jar() {
    let _s = serial();
    let a = apks();
    let (way, asked, ran) = mirror_on("HAPK3", phone(Some(&a.old)));
    assert_eq!(way, HelperWay::Pushed);
    assert_eq!(asked, 1);
    assert!(ran.iter().all(|(_, cp)| cp != APK), "{ran:?}");
}

#[test]
fn another_signer_or_an_unknown_digest_gets_the_jar() {
    let _s = serial();
    let a = apks();
    // (its digest pinned, its certificate not the companion's)
    let (way, _, ran) = mirror_on("HAPK4", phone(Some(&a.strange)));
    assert_eq!(way, HelperWay::Pushed);
    assert!(ran.iter().all(|(_, cp)| cp != APK), "{ran:?}");
    // (the right certificate, but no known release)
    let (way, _, ran) = mirror_on("HAPK5", phone(Some(&a.unknown)));
    assert_eq!(way, HelperWay::Pushed);
    assert!(ran.iter().all(|(_, cp)| cp != APK), "{ran:?}");
}

#[test]
fn an_apk_replaced_between_the_check_and_the_start_is_never_run() {
    let _s = serial();
    let a = apks();
    // another signer's APK at the same path (Android 8-10 reuse paths),
    // just before the start command's own check
    let mut p = phone(Some(&a.good));
    p.swap_at_hash = Some(SwapAt {
        path: APK_PATH.to_vec(),
        after: 1,
        data: Some(a.swapped.clone()),
        seen: 0,
    });
    let (way, asked, ran) = mirror_on("HAPK6", p);
    assert!(refused(), "the start command's own check refused it");
    assert_eq!(way, HelperWay::Pushed);
    assert_eq!(asked, 1);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].1.starts_with("/data/local/tmp/"), "{ran:?}");
    // the APK gone (an update moved the package) just before the start
    let mut p = phone(Some(&a.good));
    p.swap_at_hash = Some(SwapAt {
        path: APK_PATH.to_vec(),
        after: 1,
        data: None,
        seen: 0,
    });
    let (way, _, ran) = mirror_on("HAPK7", p);
    assert!(refused(), "the start command's own check refused it");
    assert_eq!(way, HelperWay::Pushed);
    assert!(ran.iter().all(|(_, cp)| cp != APK), "{ran:?}");
}

#[test]
fn the_check_itself_refuses_what_is_not_the_companion() {
    let _s = serial();
    let a = apks();
    let f = FakeServer::start();
    let cancel = Cancel::new();
    let check = |serial: &str, p: Phone| {
        let id = f.add_phone(serial, p);
        helper_source::from_companion(
            &device(&f, serial, id),
            &axross_android_buddy::fastmode::HELPER,
            &cancel,
        )
    };
    let ok = check("HCHK1", phone(Some(&a.good))).unwrap();
    assert!(ok.from_apk());
    assert_eq!(ok.version, "0.5.0");
    assert_eq!(ok.classpath, APK);
    let why = |r: Result<helper_source::Placed, String>| r.unwrap_err();
    assert!(why(check("HCHK2", phone(None))).contains("not installed"));
    assert!(why(check("HCHK3", phone(Some(&a.old)))).contains("no helpers inside"));
    assert!(why(check("HCHK4", phone(Some(&a.strange)))).contains("another certificate"));
    assert!(why(check("HCHK5", phone(Some(&a.unknown)))).contains("not a known release"));
    // (a phone with no hash tool: the start could not check it again)
    let mut p = phone(Some(&a.good));
    p.no_sha256sum = true;
    p.no_toybox = true;
    assert!(why(check("HCHK6", p)).contains("sha256sum"));
    // (review T1 a) two base.apk lines: neither is taken
    let mut p = phone(Some(&a.good));
    let other = "/data/app/~~e==/io.github.c0decave.axross.companion-f==/base.apk";
    p.files
        .insert(other.as_bytes().to_vec(), Node::file(&a.good));
    p.apps.insert(
        buddy_fake::companion::PACKAGE.into(),
        buddy_fake::apk::FakeApp {
            apks: vec![APK.into(), other.into()],
            ..Default::default()
        },
    );
    assert!(why(check("HCHK7", p)).contains("more than one"));
    // (review T1 b) a path not of PackageManager's shape: never put into
    // the start command, though its APK would check out
    let odd = "/data/app/~~c==/io.github.c0decave.axross.companion d==/base.apk";
    let mut p = phone(Some(&a.good));
    p.files.insert(odd.as_bytes().to_vec(), Node::file(&a.good));
    for pkg in &mut p.packages {
        if pkg.name == buddy_fake::companion::PACKAGE {
            pkg.path = odd.into();
        }
    }
    assert!(why(check("HCHK8", p)).contains("not a plain one"));
    // (review T1 c) the bytes read back are not the digest the phone gave
    // (the APK changed after its hash: another build of the right signer)
    let mut p = phone(Some(&a.unknown));
    p.sha_as.insert(APK_PATH.to_vec(), a.readback.clone());
    assert!(why(check("HCHK9", p)).contains("changed while it was read"));
}

/// Review M1: a companion whose helper is older than the jar this build
/// pins for it is not run from - also when its release is trusted by its
/// signed SHA256SUMS - and the pinned jar is pushed.
#[test]
fn a_helper_older_than_the_pinned_jar_is_not_run_from_the_apk() {
    let _s = serial();
    let a = apks();
    buddy_companion::setup::add_verified(
        "0.5.0",
        ring::digest::digest(&ring::digest::SHA256, &a.sums)
            .as_ref()
            .try_into()
            .unwrap(),
        Vec::new(),
    );
    let f = FakeServer::start();
    let id = f.add_phone("HMIN1", phone(Some(&a.sums)));
    let dev = device(&f, "HMIN1", id);
    let cancel = Cancel::new();
    // (this build's own pins: the 0.5.0 helper is new enough)
    let ok = helper_source::from_companion(&dev, &axross_android_buddy::fastmode::HELPER, &cancel)
        .unwrap();
    assert_eq!(ok.version, "0.5.0");
    // the mirror's jar pinned at 0.5.2 (a fix): the 0.5.0 companion's
    // helper is not run
    let newer = helper_source::Helper {
        kind: "mirror",
        release: "0.5.2",
        verify: axross_android_buddy::fastmode::verify,
    };
    assert_eq!(
        helper_source::min_version(&newer).map(|v| v.to_string()),
        Some("0.5.2".into())
    );
    let why = helper_source::from_companion(&dev, &newer, &cancel).unwrap_err();
    assert!(why.contains("older mirror helper"), "{why}");
    let jar = || Some(buddy_fake::mirror::JAR.to_vec());
    let placed = helper_source::place(&dev, &newer, &jar, &cancel).unwrap();
    assert_eq!(placed.way, HelperWay::Pushed);
    assert!(
        placed
            .classpath
            .starts_with("/data/local/tmp/axross-adb-mirror-")
    );
    placed.remove(&dev, Duration::from_secs(3));
}

/// Review 0.2.2 confirmation, C-3: a release known by its signed
/// SHA256SUMS only (registered at the update check, before any download)
/// is trusted on a phone only once that APK's certificate is checked there:
/// both keys, always. An APK of another certificate whose digest is in
/// signed sums is no release, and the companion's setup refuses it.
#[test]
fn a_release_known_by_its_sums_alone_needs_its_certificate() {
    use buddy_companion::setup::{self, SetupError, Trust};
    let _s = serial();
    let a = apks();
    let digest = |apk: &[u8]| -> [u8; 32] {
        ring::digest::digest(&ring::digest::SHA256, apk)
            .as_ref()
            .try_into()
            .unwrap()
    };
    setup::add_verified_sums("0.5.7", digest(&a.sums_ok), Vec::new());
    setup::add_verified_sums("0.5.8", digest(&a.sums_foreign), Vec::new());
    // (known by the sums - not as a release yet)
    for (apk, v) in [(&a.sums_ok, "0.5.7"), (&a.sums_foreign, "0.5.8")] {
        assert_eq!(setup::release_of(&sha256_hex(apk)), None, "{v}");
        assert_eq!(setup::release_by_sums(&sha256_hex(apk)), Some(v));
    }
    helper_source::install_cert_check();
    let f = FakeServer::start();
    let find = |serial: &str, apk: &[u8]| {
        let id = f.add_phone(serial, phone(Some(apk)));
        setup::find(&device(&f, serial, id), Trust::default())
    };
    // the pinned certificate: a release
    let ok = find("HSUM1", &a.sums_ok).expect("the checked APK");
    assert_eq!(ok.release, Some("0.5.7"));
    // another certificate: refused, though its digest is in signed sums
    match find("HSUM2", &a.sums_foreign) {
        Err(SetupError::NotTrusted { sha256 }) => {
            assert_eq!(sha256, sha256_hex(&a.sums_foreign))
        }
        other => panic!("a foreign certificate was taken: {other:?}"),
    }
    assert_eq!(setup::release_of(&sha256_hex(&a.sums_foreign)), None);
    // (nor is its helper run)
    let id = f.add_phone("HSUM3", phone(Some(&a.sums_foreign)));
    let why = helper_source::from_companion(
        &device(&f, "HSUM3", id),
        &axross_android_buddy::fastmode::HELPER,
        &Cancel::new(),
    )
    .unwrap_err();
    assert!(why.contains("another certificate"), "{why}");
}

/// Review L4: a helper from the APK that refuses what this build asks (a
/// newer companion's) - the jar instead, not a failure.
#[test]
fn a_helper_from_the_apk_that_refuses_gets_the_jar() {
    let _s = serial();
    let a = apks();
    let (way, asked, ran) = mirror_on("HFUT1", phone(Some(&a.future)));
    assert_eq!(way, HelperWay::Pushed);
    assert_eq!(asked, 1);
    assert_eq!(ran.len(), 2, "{ran:?}");
    assert_eq!(ran[0].1, APK, "first from the APK");
    assert!(
        ran[1].1.starts_with("/data/local/tmp/axross-adb-mirror-"),
        "{ran:?}"
    );
    let (way, ran) = audio_on("HFUT2", phone(Some(&a.future)));
    assert_eq!(way, HelperWay::Pushed);
    assert_eq!(ran[0].1, APK, "{ran:?}");
    assert!(
        ran[1].1.starts_with("/data/local/tmp/axross-adb-audio-"),
        "{ran:?}"
    );
}

/// Review N5 D/F: a helper from the APK whose HELLO says another protocol
/// (a newer companion's) - the jar instead (fast mode, audio).
#[test]
fn a_helper_from_the_apk_with_another_protocol_gets_the_jar() {
    let _s = serial();
    let a = apks();
    let mut p = phone(Some(&a.good));
    p.apk_helper_protocol = 2;
    let (way, asked, ran) = mirror_on("HPRO1", p);
    assert_eq!(way, HelperWay::Pushed);
    assert_eq!(asked, 1);
    assert_eq!(ran.len(), 2, "{ran:?}");
    assert_eq!(ran[0].1, APK, "first from the APK");
    assert!(
        ran[1].1.starts_with("/data/local/tmp/axross-adb-mirror-"),
        "{ran:?}"
    );
    let mut p = phone(Some(&a.good));
    p.apk_helper_protocol = 2;
    let (way, ran) = audio_on("HPRO2", p);
    assert_eq!(way, HelperWay::Pushed);
    assert_eq!(ran[0].1, APK, "{ran:?}");
    assert!(
        ran[1].1.starts_with("/data/local/tmp/axross-adb-audio-"),
        "{ran:?}"
    );
}

/// Review N5 B: a release on the deny-list - pinned, the pinned
/// certificate, the helpers inside - is never run from: the jar.
#[test]
fn a_denied_apk_gets_the_jar() {
    let _s = serial();
    let a = apks();
    let (way, asked, ran) = mirror_on("HDEN1", phone(Some(&a.denied)));
    assert_eq!(way, HelperWay::Pushed);
    assert_eq!(asked, 1);
    assert!(ran.iter().all(|(_, cp)| cp != APK), "{ran:?}");
    let f = FakeServer::start();
    let id = f.add_phone("HDEN2", phone(Some(&a.denied)));
    let why = helper_source::from_companion(
        &device(&f, "HDEN2", id),
        &axross_android_buddy::fastmode::HELPER,
        &Cancel::new(),
    )
    .unwrap_err();
    assert!(why.contains("not run"), "{why}");
}

// --------------------------------------------------------------------------
// The phone audio's helper
// --------------------------------------------------------------------------

fn audio_on(serial: &str, p: Phone) -> (HelperWay, Vec<(String, String)>) {
    apks();
    let f = FakeServer::start();
    let id = f.add_phone(serial, p);
    let dev = device(&f, serial, id);
    use axross_android_buddy::audio::helper;
    let jar = || Some(buddy_fake::audio::JAR.to_vec());
    let jitter = Arc::new(Mutex::new(buddy_media::audio::Jitter::new(48_000, 100)));
    let params = helper::StartParams {
        sdk: 35,
        source: helper::Source::Playback,
        keep_playing: true,
    };
    let s = helper::start(&dev, &jar, params, jitter, &Cancel::new())
        .unwrap_or_else(|e| panic!("the audio did not start: {}", e.text));
    let way = s.way.clone();
    drop(s);
    (way, runs(&f, id))
}

#[test]
fn the_audio_helper_runs_from_the_apk_or_is_pushed() {
    let _s = serial();
    let a = apks();
    let (way, ran) = audio_on("HAUD1", phone(Some(&a.good)));
    assert_eq!(way, HelperWay::Companion("0.5.0".into()));
    assert_eq!(
        ran,
        vec![(buddy_fake::audio::MAIN.to_owned(), APK.to_owned())]
    );
    let (way, ran) = audio_on("HAUD2", phone(Some(&a.old)));
    assert_eq!(way, HelperWay::Pushed);
    assert!(
        ran[0].1.starts_with("/data/local/tmp/axross-adb-audio-"),
        "{ran:?}"
    );
    let mut p = phone(Some(&a.good));
    p.swap_at_hash = Some(SwapAt {
        path: APK_PATH.to_vec(),
        after: 1,
        data: Some(a.swapped.clone()),
        seen: 0,
    });
    let (way, ran) = audio_on("HAUD3", p);
    assert_eq!(way, HelperWay::Pushed);
    assert!(ran.iter().all(|(_, cp)| cp != APK), "{ran:?}");
}

// --------------------------------------------------------------------------
// The screen-off helper, in the real App: the window says the way
// --------------------------------------------------------------------------

struct Gui {
    ctx: egui::Context,
    app: App,
}

impl Gui {
    fn new(f: &FakeServer) -> Gui {
        apks();
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            std::env::temp_dir(),
        );
        let mut g = Gui { ctx, app };
        for _ in 0..3 {
            g.frame();
        }
        g
    }

    fn frame(&mut self) {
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
        let took = t.elapsed();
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

/// The screen turned off from a live view on a phone whose companion APK
/// is *apk* (replaced by *swap* right before the start command's own
/// check, when given): the switch's way and its note.
fn screen_off_with(
    serial: &str,
    apk: &[u8],
    swap: Option<&[u8]>,
    protocol: u16,
) -> (HelperWay, String, Vec<(String, String)>, String) {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9").with_companion(FakeCompanion::new());
    p.files.insert(APK_PATH.to_vec(), Node::file(apk));
    p.apk_helper_protocol = protocol;
    let id = f.add_phone(serial, p);
    let mut g = Gui::new(&f);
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
        let dev = s.device.clone().unwrap();
        s.screen.start(&jobs, &key, &dev);
    }
    g.until(Duration::from_secs(10), "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    if let Some(swap) = swap {
        // (counted from now: the check's hash, then the start command's)
        f.phone(id).lock().unwrap().swap_at_hash = Some(SwapAt {
            path: APK_PATH.to_vec(),
            after: 1,
            data: Some(swap.to_vec()),
            seen: 0,
        });
    }
    g.app.sessions.get_mut(&key).unwrap().screen.screen_off.want = true;
    g.until(Duration::from_secs(15), "the screen off", |a| {
        matches!(a.sessions[&key].screen.screen_off.shown, Shown::Off { .. })
    });
    let so = &g.app.sessions[&key].screen.screen_off;
    let Shown::Off { helper, .. } = so.shown.clone() else {
        unreachable!()
    };
    let note = so.note.clone().map(|(t, _)| t).unwrap_or_default();
    g.app.sessions.get_mut(&key).unwrap().screen.screen_off.want = false;
    g.until(Duration::from_secs(10), "the screen on again", |a| {
        a.sessions[&key].screen.screen_off.shown == Shown::On
    });
    let args = f.phone(id).lock().unwrap().tools.display_args.clone();
    (helper, note, runs(&f, id), args)
}

#[test]
fn the_screen_off_switch_says_where_its_helper_came_from() {
    let _s = serial();
    let a = apks();
    let (helper, note, ran, args) = screen_off_with("HDSP1", &a.good, None, 1);
    assert_eq!(helper, HelperWay::Companion("0.5.0".into()));
    // (the APK's digest passed on: the helper checks it again before its
    // guard starts from the APK - review L3)
    assert!(
        args.contains(&format!("apk_sha256={}", sha256_hex(&a.good))),
        "{args}"
    );
    assert!(note.contains("helper: from companion 0.5.0"), "{note}");
    assert!(
        ran.contains(&(buddy_fake::tools::DISPLAY_MAIN.to_owned(), APK.to_owned())),
        "{ran:?}"
    );
    let (helper, note, ran, args) = screen_off_with("HDSP2", &a.old, None, 1);
    assert!(!args.contains("apk_sha256="), "{args}");
    assert_eq!(helper, HelperWay::Pushed);
    assert!(note.contains("helper: pushed"), "{note}");
    assert!(
        ran.iter()
            .any(|(m, cp)| m == buddy_fake::tools::DISPLAY_MAIN
                && cp.starts_with("/data/local/tmp/axross-adb-display-")),
        "{ran:?}"
    );
    // (review T1 d) the APK replaced between the check and the start: the
    // start command refuses it, the jar is pushed, the note says so
    let (helper, note, ran, _) = screen_off_with("HDSP3", &a.good, Some(&a.swapped), 1);
    assert_eq!(helper, HelperWay::Pushed);
    assert!(note.contains("helper: pushed"), "{note}");
    assert!(ran.iter().all(|(_, cp)| cp != APK), "{ran:?}");
    assert!(
        ran.iter()
            .any(|(_, cp)| cp.starts_with("/data/local/tmp/axross-adb-display-")),
        "{ran:?}"
    );
    // (review N5 E) the APK's helper says READY with another protocol (a
    // newer companion's): the jar, said
    let (helper, note, ran, _) = screen_off_with("HDSP4", &a.good, None, 2);
    assert_eq!(helper, HelperWay::Pushed);
    assert!(note.contains("helper: pushed"), "{note}");
    assert_eq!(ran.first().map(|r| r.1.as_str()), Some(APK), "{ran:?}");
    assert!(
        ran.iter()
            .any(|(_, cp)| cp.starts_with("/data/local/tmp/axross-adb-display-")),
        "{ran:?}"
    );
}

/// Review 0.2.2 confirmation 2, C2-4: the read-back of a certificate for
/// setup::find stops with the caller's cancel, has a deadline of its own,
/// and is made once per digest at a time - a second caller waits for the
/// first one's read and takes its result.
#[test]
fn the_certificate_read_back_is_cancelled_bounded_and_made_once() {
    use buddy_companion::setup::{self, SetupError, Trust};
    let _s = serial();
    let a = apks();
    let digest = |apk: &[u8]| -> [u8; 32] {
        ring::digest::digest(&ring::digest::SHA256, apk)
            .as_ref()
            .try_into()
            .unwrap()
    };
    setup::add_verified_sums("0.5.9", digest(&a.slow_a), Vec::new());
    setup::add_verified_sums("0.5.00", digest(&a.slow_b), Vec::new());
    helper_source::install_cert_check();
    let f = FakeServer::start();
    // a phone whose APK read stops for 8 s (its last bytes not said done)
    let mut p = phone(Some(&a.slow_a));
    p.stall_recv_at = Some((0, 8000));
    let id = f.add_phone("CERTSLOW1", p);
    let dev = device(&f, "CERTSLOW1", id);
    // the caller's cancel ends it
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        c2.cancel();
    });
    let t = Instant::now();
    let r = setup::find_with(&dev, Trust::default(), &cancel);
    stopper.join().unwrap();
    assert!(
        t.elapsed() < Duration::from_secs(4),
        "not stopped: {:?}",
        t.elapsed()
    );
    assert!(matches!(r, Err(SetupError::NotTrusted { .. })), "{r:?}");
    // ... and its own deadline (made short here)
    f.phone(id).lock().unwrap().stall_recv_at = Some((0, 8000));
    let t = Instant::now();
    let r = helper_source::check_apk_cert_within(
        &dev,
        APK_PATH,
        &digest(&a.slow_a),
        &Cancel::new(),
        Duration::from_millis(500),
    );
    assert!(r.is_err());
    assert!(
        t.elapsed() < Duration::from_secs(4),
        "past its deadline: {:?}",
        t.elapsed()
    );
    // two callers at once: one read, both trusted
    let mut p = phone(Some(&a.slow_b));
    p.stall_recv_at = Some((0, 1500));
    let id = f.add_phone("CERTSLOW2", p);
    let dev = device(&f, "CERTSLOW2", id);
    let both: Vec<_> = (0..2)
        .map(|_| {
            let dev = dev.clone();
            std::thread::spawn(move || setup::find_with(&dev, Trust::default(), &Cancel::new()))
        })
        .collect();
    for h in both {
        let r = h.join().unwrap();
        assert_eq!(r.map(|i| i.release), Ok(Some("0.5.00")));
    }
    assert_eq!(
        f.phone(id).lock().unwrap().sync_peak,
        1,
        "the APK was read twice at once"
    );
}
