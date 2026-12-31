//! Companion updates from this computer (src/companion_update.rs,
//! src/ui/companion_update.rs) against a local server standing in for
//! GitHub, a companion release signed with a key made per run (Ed25519),
//! APKs signed (v2) with certificates made per run, and fake phones:
//!
//! - a verified release is offered, downloaded, kept and installed;
//! - refused: a bad signature, a wrong or missing version line, an APK
//!   whose SHA-256 is not the signed one, an APK signed with another
//!   certificate, a downgrade (and the same version), an installed
//!   companion signed with another certificate (a reinstall is said), no
//!   key pinned;
//! - a network that fails (refused, 403, a server that never answers);
//! - the cache: checked again, a changed file refused;
//! - the helpers' jars of the installed release trusted by the signed sums;
//! - the window: Check now and Update, the automatic mode with and without
//!   a live session (it waits), off by default - and frames that never wait
//!   for the network or the phone.
#![cfg(all(unix, feature = "net"))]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::companion_get::{Allowed, Web, sha256};
use axross_android_buddy::companion_update::{
    self as cu, Decision, Source, VERSION_LINE, jar_name,
};
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::companion_update::Testing;
use axross_android_buddy::update::Version;
use buddy_adb::{Adb, Cancel, Server};
use buddy_fake::{FakeCompanion, FakeServer, Node, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ring::signature::{Ed25519KeyPair, KeyPair};

// the fakes' APK signer
use buddy_fake::apk::FakeManifest;
use buddy_fake::zipw::{self, File, TestSigner};

// --------------------------------------------------------------------------
// The fake GitHub
// --------------------------------------------------------------------------

type Routes = Arc<Mutex<BTreeMap<String, (u16, Vec<u8>)>>>;

/// A tiny HTTP/1.1 server answering from *routes*; "/hang" is never
/// answered.
fn server(routes: Routes) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            let routes = routes.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut first = String::new();
                if r.read_line(&mut first).is_err() {
                    return;
                }
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                }
                let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
                if path.starts_with("/hang") {
                    std::thread::sleep(Duration::from_secs(30));
                    return;
                }
                let (status, body) = routes
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or((404, Vec::new()));
                let head = format!(
                    "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = c.write_all(head.as_bytes());
                let _ = c.write_all(&body);
            });
        }
    });
    port
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A versionCode for *version* (`X.Y.Z` -> X*10000 + Y*100 + Z; 1 for
/// anything else), as the companion numbers its builds.
fn code(version: &str) -> u64 {
    Version::parse(version)
        .map(|Version(a, b, c)| u64::from(a) * 10_000 + u64::from(b) * 100 + u64::from(c))
        .unwrap_or(1)
}

/// A companion APK of *version* signed by *s* (APK Signature Scheme v2): a
/// test APK the fake package manager installs as Android does - base.apk
/// replaced at a new path, its versionName and versionCode taken, a lower
/// versionCode refused (no `-d`).
fn signed_apk(s: &TestSigner, version: &str) -> Vec<u8> {
    buddy_fake::apk::apk(
        &FakeManifest {
            package: buddy_fake::companion::PACKAGE.into(),
            version_code: code(version),
            version_name: version.into(),
            ..Default::default()
        },
        s,
        300_000,
    )
}

/// One fake companion release and the world it is published in.
struct World {
    routes: Routes,
    port: u16,
    key: Ed25519KeyPair,
    signer: TestSigner,
    root: PathBuf,
}

/// How a release is published (what a test changes).
struct Publish<'a> {
    version: &'a str,
    /// The SHA256SUMS' version line (None: none).
    line: Option<&'a str>,
    /// The APK served (None: signed by the world's signer).
    apk: Option<Vec<u8>>,
    /// The APK the sums name (None: the one served).
    listed: Option<Vec<u8>>,
    /// Signed by another key.
    other_key: bool,
}

impl<'a> Publish<'a> {
    fn good(version: &'a str) -> Publish<'a> {
        Publish {
            version,
            line: Some(version),
            apk: None,
            listed: None,
            other_key: false,
        }
    }
}

fn new_key() -> Ed25519KeyPair {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

impl World {
    fn new(name: &str) -> World {
        let routes: Routes = Default::default();
        let port = server(routes.clone());
        let root = buddy_fake::scratch::shared(format!(
            "buddy-cupd-{name}-{}-{}",
            std::process::id(),
            port
        ));
        let _ = std::fs::remove_dir_all(&root);
        World {
            routes,
            port,
            key: new_key(),
            signer: TestSigner::new("Companion Test"),
            root,
        }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn source(&self) -> Source {
        Source {
            releases_url: format!("{}/api/releases", self.base()),
            download_prefix: format!("{}/dl/", self.base()),
            allowed: Allowed {
                scheme: "http",
                hosts: vec![format!("127.0.0.1:{}", self.port)],
            },
            keys: vec![self.key.public_key().as_ref().try_into().unwrap()],
            cert: sha256(&self.signer.cert),
        }
    }

    fn testing(&self) -> Testing {
        Testing {
            fetch: Arc::new(Web::new(false, Duration::from_secs(5))),
            source: self.source(),
            root: self.root.clone(),
        }
    }

    /// Publishes a release as *p* says; returns the APK served.
    fn publish(&self, p: Publish<'_>) -> Vec<u8> {
        let v = p.version;
        let apk = p.apk.unwrap_or_else(|| signed_apk(&self.signer, v));
        let listed = p.listed.unwrap_or_else(|| apk.clone());
        let jar = format!("PK\x03\x04 the audio helper {v}").into_bytes();
        let apk_name = format!("axross-android-companion-{v}.apk");
        let jar_n = jar_name("audio", v);
        let mut sums = String::new();
        if let Some(l) = p.line {
            sums.push_str(&format!("{VERSION_LINE}{l}\n"));
        }
        sums.push_str(&format!("{}  {apk_name}\n", hex(&sha256(&listed))));
        sums.push_str(&format!("{}  {jar_n}\n", hex(&sha256(&jar))));
        let sig = if p.other_key {
            new_key().sign(sums.as_bytes()).as_ref().to_vec()
        } else {
            self.key.sign(sums.as_bytes()).as_ref().to_vec()
        };
        let tag = format!("v{v}");
        let asset = |name: &str, size: usize| {
            serde_json::json!({
                "name": name,
                "size": size,
                "browser_download_url": format!("{}/dl/{tag}/{name}", self.base()),
            })
        };
        let release = serde_json::json!([{
            "tag_name": tag, "draft": false, "prerelease": false,
            "assets": [
                asset(&apk_name, apk.len()),
                asset(&jar_n, jar.len()),
                asset("SHA256SUMS", sums.len()),
                asset("SHA256SUMS.sig", sig.len()),
            ]
        }]);
        let mut r = self.routes.lock().unwrap();
        r.clear();
        r.insert(
            "/api/releases".into(),
            (200, release.to_string().into_bytes()),
        );
        r.insert(format!("/dl/{tag}/{apk_name}"), (200, apk.clone()));
        r.insert(format!("/dl/{tag}/{jar_n}"), (200, jar));
        r.insert(format!("/dl/{tag}/SHA256SUMS"), (200, sums.into_bytes()));
        r.insert(format!("/dl/{tag}/SHA256SUMS.sig"), (200, sig));
        apk
    }

    fn check(&self) -> Result<Option<cu::Offer>, String> {
        cu::check(&Web::new(false, Duration::from_secs(5)), &self.source())
    }

    fn download(&self, offer: &cu::Offer) -> Result<cu::Verified, String> {
        cu::download(
            &Web::new(false, Duration::from_secs(5)),
            &self.source(),
            offer,
            Some(&self.root),
            &AtomicBool::new(false),
        )
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// --------------------------------------------------------------------------
// The release
// --------------------------------------------------------------------------

#[test]
fn a_signed_release_is_offered_downloaded_kept_and_its_jars_trusted() {
    let w = World::new("ok");
    // (a version of its own: the verified releases are one list for the
    // process, and the other tests publish 0.3.1 at the same time)
    let apk = w.publish(Publish::good("0.5.7"));
    let offer = w.check().unwrap().expect("an offer");
    assert_eq!(offer.version, Version(0, 5, 7));
    assert_eq!(offer.apk_sha256, sha256(&apk));
    assert_eq!(offer.jars.len(), 1);
    let v = w.download(&offer).unwrap();
    assert_eq!(v.apk, apk);
    assert_eq!(v.jars.len(), 1);
    // kept, and read again only with its signature checked
    let kept = cu::read_cache(&w.root, &w.source().keys);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].sums.version, Version(0, 5, 7));
    let again = cu::newest_cached(&w.root, &w.source().keys, &w.source().cert).unwrap();
    assert_eq!(again.apk, apk);
    // another key reads nothing
    assert!(cu::read_cache(&w.root, &[[3u8; 32]]).is_empty());
    // a phone with this APK is a known release now
    assert_eq!(
        buddy_companion::setup::release_of(&hex(&sha256(&apk))),
        Some("0.5.7")
    );
    // the helper jar of the installed release is trusted by the signed sums
    let (name, jar) = &v.jars[0];
    assert!(cu::jar_listed("0.5.7", name, jar));
    assert!(!cu::jar_listed("0.5.7", name, b"PK\x03\x04 another jar"));
    assert!(!cu::jar_listed("0.3.0", name, jar));
    // and the helpers' own check takes it, beside their pins
    assert!(cu::jar_trusted("audio", jar));
    assert!(!cu::jar_trusted("mirror", jar));
    assert!(axross_android_buddy::audio::helper::verify(jar).is_ok());
    assert!(axross_android_buddy::fastmode::verify(jar).is_err());
    assert!(axross_android_buddy::audio::helper::verify(b"PK\x03\x04 another jar").is_err());
}

#[test]
fn a_bad_signature_is_refused() {
    let w = World::new("sig");
    w.publish(Publish {
        other_key: true,
        ..Publish::good("0.3.1")
    });
    let e = w.check().unwrap_err();
    assert!(
        e.contains("not signed with the companion release key"),
        "{e}"
    );
    // no key pinned at all: nothing is asked
    let mut s = w.source();
    s.keys.clear();
    let e = cu::check(&Web::new(false, Duration::from_secs(5)), &s).unwrap_err();
    assert!(e.contains("no companion release key"), "{e}");
}

#[test]
fn a_wrong_or_missing_version_line_is_refused() {
    let w = World::new("line");
    w.publish(Publish {
        line: Some("0.3.0"),
        ..Publish::good("0.3.1")
    });
    let e = w.check().unwrap_err();
    assert!(e.contains("0.3.0") && e.contains("not trusted"), "{e}");
    w.publish(Publish {
        line: None,
        ..Publish::good("0.3.1")
    });
    let e = w.check().unwrap_err();
    assert!(e.contains("no version line"), "{e}");
}

#[test]
fn an_apk_that_is_not_the_signed_one_is_refused() {
    let w = World::new("hash");
    let other = signed_apk(&w.signer, "0.3.1-other");
    w.publish(Publish {
        listed: Some(other),
        ..Publish::good("0.3.1")
    });
    let offer = w.check().unwrap().unwrap();
    let e = w.download(&offer).unwrap_err();
    assert!(e.contains("SHA-256"), "{e}");
    assert!(cu::read_cache(&w.root, &w.source().keys).is_empty());
}

#[test]
fn an_apk_signed_with_another_certificate_is_refused() {
    let w = World::new("cert");
    let stranger = TestSigner::new("Someone Else");
    w.publish(Publish {
        apk: Some(signed_apk(&stranger, "0.3.1")),
        ..Publish::good("0.3.1")
    });
    let offer = w.check().unwrap().unwrap();
    let e = w.download(&offer).unwrap_err();
    assert!(e.contains("another certificate"), "{e}");
    // and an APK with no v2 signature at all
    w.publish(Publish {
        apk: Some(zipw::zip(&[File {
            name: "AndroidManifest.xml",
            data: b"<manifest/>",
            deflate: false,
        }])),
        ..Publish::good("0.3.1")
    });
    let offer = w.check().unwrap().unwrap();
    let e = w.download(&offer).unwrap_err();
    assert!(e.contains("signature"), "{e}");
}

#[test]
fn a_network_that_fails_is_said() {
    let w = World::new("net");
    // nothing listens there
    let dead = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = dead.local_addr().unwrap().port();
    drop(dead);
    let mut s = w.source();
    s.releases_url = format!("http://127.0.0.1:{port}/api/releases");
    s.allowed.hosts.push(format!("127.0.0.1:{port}"));
    assert!(cu::check(&Web::new(false, Duration::from_secs(5)), &s).is_err());
    // rate limited
    w.routes
        .lock()
        .unwrap()
        .insert("/api/releases".into(), (403, b"{}".to_vec()));
    let e = w.check().unwrap_err();
    assert!(e.contains("refused"), "{e}");
    // a server that never answers: given up after the time-out
    let mut s = w.source();
    s.releases_url = format!("{}/hang", w.base());
    let t = Instant::now();
    assert!(cu::check(&Web::new(false, Duration::from_millis(500)), &s).is_err());
    assert!(t.elapsed() < Duration::from_secs(10));
    // a redirect to another host is not followed
    w.routes
        .lock()
        .unwrap()
        .insert("/api/releases".into(), (200, b"[]".to_vec()));
    assert!(w.check().unwrap().is_none());
}

#[test]
fn a_changed_cache_is_refused() {
    let w = World::new("cache");
    let apk = w.publish(Publish::good("0.3.1"));
    let offer = w.check().unwrap().unwrap();
    w.download(&offer).unwrap();
    let dir = w.root.join("0.3.1");
    // the APK changed: not used
    let mut bad = apk.clone();
    let n = bad.len() / 2;
    bad[n] ^= 1;
    std::fs::write(dir.join("axross-android-companion-0.3.1.apk"), &bad).unwrap();
    assert!(cu::newest_cached(&w.root, &w.source().keys, &w.source().cert).is_none());
    // the sums changed: the release is not read at all
    let sums = std::fs::read(dir.join("SHA256SUMS")).unwrap();
    let mut changed = sums.clone();
    changed.extend_from_slice(b"# more\n");
    std::fs::write(dir.join("SHA256SUMS"), &changed).unwrap();
    assert!(cu::read_cache(&w.root, &w.source().keys).is_empty());
    // a folder named for another version than its sums
    std::fs::write(dir.join("SHA256SUMS"), &sums).unwrap();
    std::fs::rename(&dir, w.root.join("0.3.2")).unwrap();
    assert!(cu::read_cache(&w.root, &w.source().keys).is_empty());
}

// --------------------------------------------------------------------------
// The phone
// --------------------------------------------------------------------------

/// A fake phone with the companion: its APK `apk`, its versionName.
fn phone_with(apk: &[u8], version: &str) -> Phone {
    let mut p = Phone::new("Pixel_9").with_companion(FakeCompanion::new());
    p.files
        .insert(buddy_fake::companion::APK_PATH.to_vec(), Node::file(apk));
    for pkg in &mut p.packages {
        if pkg.name == buddy_fake::companion::PACKAGE {
            pkg.version_name = version.into();
            pkg.version_code = code(version);
        }
    }
    p
}

fn device(f: &FakeServer, serial: &str, id: u64) -> buddy_device::Device {
    buddy_device::Device::open(
        &Adb::new(Server::new(f.addr).unwrap()),
        &buddy_adb::Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap()
}

#[test]
fn the_update_goes_on_only_over_an_older_companion_with_the_pinned_certificate() {
    let w = World::new("phone");
    let new = w.publish(Publish::good("0.3.1"));
    let offer = w.check().unwrap().unwrap();
    let v = w.download(&offer).unwrap();
    let cert = w.source().cert;
    let f = FakeServer::start();
    let old_apk = signed_apk(&w.signer, "0.2.0");
    let stranger = TestSigner::new("Someone Else");
    let ok = f.add_phone("UPD1", phone_with(&old_apk, "0.2.0"));
    let same = f.add_phone(
        "UPD2",
        phone_with(&signed_apk(&w.signer, "0.3.1b"), "0.3.1"),
    );
    let newer = f.add_phone("UPD3", phone_with(&signed_apk(&w.signer, "0.4.0"), "0.4.0"));
    let other = f.add_phone("UPD4", phone_with(&signed_apk(&stranger, "0.2.0"), "0.2.0"));
    let unknown = f.add_phone(
        "UPD5",
        phone_with(&signed_apk(&w.signer, "x"), "a dev build"),
    );
    let none = f.add_phone("UPD6", Phone::new("Pixel_9"));
    let cancel = Cancel::new();

    // the phone read: the version as it says, the certificate when asked
    let d = device(&f, "UPD1", ok);
    let p = cu::read_phone(&d, true, &cancel).unwrap().unwrap();
    assert_eq!(p.version, Some(Version(0, 2, 0)));
    assert!(!p.known);
    assert_eq!(p.cert, Some(Ok(cert)));
    assert_eq!(p.sha256, sha256(&old_apk));
    assert!(matches!(
        cu::decide(Some(&p), v.version, &cert),
        Decision::Update { .. }
    ));
    let t = cu::install(&d, &v, &cert, &cancel).unwrap();
    assert!(t.contains("0.2.0") && t.contains("0.3.1"), "{t}");
    assert!(f.phone(ok).lock().unwrap().installed.contains(&new));

    // the same version, a newer one: never a downgrade
    for (id, serial) in [(same, "UPD2"), (newer, "UPD3")] {
        let e = cu::install(&device(&f, serial, id), &v, &cert, &cancel).unwrap_err();
        assert!(e.contains("up to date"), "{serial}: {e}");
        assert!(f.phone(id).lock().unwrap().installed.is_empty());
    }
    // signed with another certificate: a reinstall, said, never done
    let e = cu::install(&device(&f, "UPD4", other), &v, &cert, &cancel).unwrap_err();
    assert!(
        e.contains("another certificate") && e.contains("Uninstall"),
        "{e}"
    );
    assert!(f.phone(other).lock().unwrap().installed.is_empty());
    // a version that cannot be told
    let e = cu::install(&device(&f, "UPD5", unknown), &v, &cert, &cancel).unwrap_err();
    assert!(e.contains("not known"), "{e}");
    assert!(f.phone(unknown).lock().unwrap().installed.is_empty());
    // no companion: the install card's job, not an update
    let d = device(&f, "UPD6", none);
    assert_eq!(cu::read_phone(&d, false, &cancel).unwrap(), None);
    assert!(cu::install(&d, &v, &cert, &cancel).is_err());
    assert!(f.phone(none).lock().unwrap().installed.is_empty());
    // the verified bytes changed in memory: refused before the phone
    let mut bad = v.clone();
    let n = bad.apk.len() / 2;
    bad.apk[n] ^= 1;
    let before = f.phone(ok).lock().unwrap().installed.len();
    assert!(cu::install(&device(&f, "UPD1", ok), &bad, &cert, &cancel).is_err());
    assert_eq!(f.phone(ok).lock().unwrap().installed.len(), before);
    f.close_streams(None);
}

// --------------------------------------------------------------------------
// The window
// --------------------------------------------------------------------------

type State = Option<App>;

fn harness(
    addr: std::net::SocketAddr,
    testing: Testing,
    settings: axross_android_buddy::settings::Settings,
) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 900.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        std::env::temp_dir(),
                        settings.clone(),
                    );
                    a.settings_file = testing.root.join("settings.json");
                    a.companion_update.testing = Some(testing.clone());
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

/// Steps until `done`; every frame within `frame` (the window never waits
/// for the network or the phone).
fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(&done) {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what}"
        );
        let f = Instant::now();
        h.step();
        assert!(
            f.elapsed() < Duration::from_millis(1500),
            "a frame took {:?} ({what})",
            f.elapsed()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

fn open_tab(h: &mut Harness<'_, State>) {
    until(h, "the phone opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let app = h.state_mut().as_mut().unwrap();
    let key = app.selected.clone().unwrap();
    app.sessions.get_mut(&key).unwrap().tab = Tab::Companion;
}

fn installed(f: &FakeServer, id: u64, apk: &[u8]) -> bool {
    f.phone(id)
        .lock()
        .unwrap()
        .installed
        .iter()
        .any(|a| a == apk)
}

#[test]
fn check_now_and_update_in_the_window() {
    let w = World::new("gui");
    let new = w.publish(Publish::good("0.3.1"));
    let f = FakeServer::start();
    let id = f.add_phone("GUI1", phone_with(&signed_apk(&w.signer, "0.2.0"), "0.2.0"));
    let mut h = harness(f.addr, w.testing(), Default::default());
    open_tab(&mut h);
    steps(&mut h, 3);
    // nothing asked without the click (no yes to update checks)
    assert!(
        h.state()
            .as_ref()
            .unwrap()
            .companion_update
            .last_check
            .is_none()
    );
    h.get_by_label("Check now").click();
    until(&mut h, "the update offered", |a| {
        let key = a.selected.clone().unwrap();
        matches!(
            a.companion_update.decision(&key),
            Some(Decision::Update { .. })
        )
    });
    steps(&mut h, 3);
    assert!(
        h.query_by_label("Update available: 0.2.0 → 0.3.1")
            .is_some()
    );
    assert!(
        h.query_by_label_contains("The newest companion release is 0.3.1")
            .is_some()
    );
    h.get_by_label("Update").click();
    until(&mut h, "updated", |a| {
        a.companion_update
            .phones
            .values()
            .any(|p| p.result.as_ref().is_some_and(|r| r.is_ok()))
    });
    assert!(installed(&f, id, &new));
    steps(&mut h, 3);
    assert!(
        h.query_by_label_contains("the companion is updated from 0.2.0 to 0.3.1")
            .is_some()
    );
    // the automatic mode is off unless turned on
    assert!(!h.state().as_ref().unwrap().settings.companion_auto_update);
    drop(h);
    f.close_streams(None);
}

#[test]
fn the_window_never_waits_for_a_github_that_does_not_answer() {
    let w = World::new("hang");
    let mut testing = w.testing();
    testing.source.releases_url = format!("{}/hang", w.base());
    testing.fetch = Arc::new(Web::new(false, Duration::from_secs(20)));
    let f = FakeServer::start();
    f.add_phone(
        "HANG1",
        phone_with(&signed_apk(&w.signer, "0.2.0"), "0.2.0"),
    );
    let mut h = harness(f.addr, testing, Default::default());
    open_tab(&mut h);
    steps(&mut h, 2);
    h.get_by_label("Check now").click();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) {
        let f = Instant::now();
        h.step();
        assert!(
            f.elapsed() < Duration::from_millis(500),
            "a frame waited {:?}",
            f.elapsed()
        );
    }
    assert!(h.state().as_ref().unwrap().companion_update.checking);
    drop(h);
    f.close_streams(None);
}

/// A release kept and verified on this computer (as the daily check in the
/// automatic mode leaves it).
fn kept(w: &World) -> Vec<u8> {
    let apk = w.publish(Publish::good("0.3.1"));
    let offer = w.check().unwrap().unwrap();
    w.download(&offer).unwrap();
    // (GitHub away: the automatic update uses the kept release only)
    w.routes.lock().unwrap().clear();
    apk
}

fn auto_settings() -> axross_android_buddy::settings::Settings {
    axross_android_buddy::settings::Settings {
        companion_auto_update: true,
        ..Default::default()
    }
}

#[test]
fn the_automatic_mode_updates_an_idle_phone_and_says_so() {
    let w = World::new("auto");
    let new = kept(&w);
    let f = FakeServer::start();
    let id = f.add_phone(
        "AUTO1",
        phone_with(&signed_apk(&w.signer, "0.2.0"), "0.2.0"),
    );
    let mut h = harness(f.addr, w.testing(), auto_settings());
    until(&mut h, "updated without a click", |a| {
        a.sessions.values().any(|s| {
            s.notice
                .as_ref()
                .is_some_and(|(t, _)| t.contains("automatic update"))
        })
    });
    assert!(installed(&f, id, &new));
    let app = h.state().as_ref().unwrap();
    assert!(
        app.companion_update
            .notice
            .as_ref()
            .is_some_and(|(t, e)| !e && t.contains("0.3.1"))
    );
    // once: not again on the same connection
    let n = f.phone(id).lock().unwrap().installed.len();
    steps(&mut h, 30);
    assert_eq!(f.phone(id).lock().unwrap().installed.len(), n);
    drop(h);
    f.close_streams(None);
}

#[test]
fn the_automatic_mode_waits_for_a_live_session_to_end() {
    let w = World::new("live");
    let new = kept(&w);
    let f = FakeServer::start();
    let id = f.add_phone(
        "LIVE1",
        phone_with(&signed_apk(&w.signer, "0.2.0"), "0.2.0"),
    );
    // (the automatic mode is turned on once the live view runs: the phone
    // is read and, idle, updated within a few frames of opening - before a
    // test could start the view)
    let mut settings = auto_settings();
    settings.companion_auto_update = false;
    // (the companion's session refused by the fake: the link stays open
    // as the live view, which is all this test needs)
    settings.use_companion = false;
    let mut h = harness(f.addr, w.testing(), settings);
    until(&mut h, "the phone opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        let dev = s.device.clone().unwrap();
        s.screen.start(&app.jobs, &key, &dev);
        app.settings.companion_auto_update = true;
    }
    until(&mut h, "the update known", |a| {
        let key = a.selected.clone().unwrap();
        matches!(
            a.companion_update.decision(&key),
            Some(Decision::Update { .. })
        )
    });
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !installed(&f, id, &new),
        "the companion was updated during a live session"
    );
    // the live view ends: the update goes on
    {
        let app = h.state_mut().as_mut().unwrap();
        app.sessions.values_mut().for_each(|s| s.screen.stop());
    }
    until(&mut h, "updated once idle", |a| {
        a.companion_update
            .phones
            .values()
            .any(|p| p.result.as_ref().is_some_and(|r| r.is_ok()))
    });
    assert!(installed(&f, id, &new));
    drop(h);
    f.close_streams(None);
}

/// While a phone's encrypted connection runs, the automatic update waits: it
/// would cut it, with everything on it.
#[test]
fn the_automatic_mode_leaves_a_phone_with_the_encrypted_connection_alone() {
    let w = World::new("sealed");
    let new = kept(&w);
    let f = FakeServer::start();
    let id = f.add_phone(
        "SEALED1",
        phone_with(&signed_apk(&w.signer, "0.2.0"), "0.2.0"),
    );
    buddy_adb::gate::set_relay("SEALED1", Some(buddy_adb::gate::Relay::Sealed));
    let mut h = harness(f.addr, w.testing(), auto_settings());
    until(&mut h, "the update known", |a| {
        a.sessions.keys().next().is_some_and(|k| {
            matches!(
                a.companion_update.decision(k),
                Some(Decision::Update { .. })
            )
        })
    });
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!installed(&f, id, &new), "updated over its own relay");
    buddy_adb::gate::set_relay("SEALED1", None);
    until(&mut h, "updated once it is gone", |a| {
        a.companion_update
            .phones
            .values()
            .any(|p| p.result.as_ref().is_some_and(|r| r.is_ok()))
    });
    assert!(installed(&f, id, &new));
    drop(h);
    f.close_streams(None);
}

#[test]
fn without_the_automatic_mode_nothing_is_installed_by_itself() {
    let w = World::new("off");
    let new = kept(&w);
    let f = FakeServer::start();
    let id = f.add_phone("OFF1", phone_with(&signed_apk(&w.signer, "0.2.0"), "0.2.0"));
    let mut h = harness(f.addr, w.testing(), Default::default());
    open_tab(&mut h);
    until(&mut h, "the update known", |a| {
        let key = a.selected.clone().unwrap();
        matches!(
            a.companion_update.decision(&key),
            Some(Decision::Update { .. })
        )
    });
    steps(&mut h, 30);
    assert!(!installed(&f, id, &new));
    steps(&mut h, 2);
    assert!(
        h.query_by_label("Update available: 0.2.0 → 0.3.1")
            .is_some()
    );
    drop(h);
    f.close_streams(None);
}

#[test]
fn an_installed_companion_with_another_certificate_says_reinstall() {
    let w = World::new("reinst");
    kept(&w);
    let f = FakeServer::start();
    let stranger = TestSigner::new("Someone Else");
    let id = f.add_phone("RE1", phone_with(&signed_apk(&stranger, "0.2.0"), "0.2.0"));
    let mut h = harness(f.addr, w.testing(), auto_settings());
    open_tab(&mut h);
    until(&mut h, "the phone read", |a| {
        let key = a.selected.clone().unwrap();
        matches!(
            a.companion_update.decision(&key),
            Some(Decision::Reinstall(_))
        )
    });
    steps(&mut h, 20);
    assert!(f.phone(id).lock().unwrap().installed.is_empty());
    assert!(
        h.query_by_label_contains("Uninstall it on the phone")
            .is_some()
    );
    drop(h);
    f.close_streams(None);
}

/// The user's report against 0.2.1 ("the companion update says 0.4.0, but
/// it installs 0.3.1"): with a Messages session open - it has no "stop" -
/// the Update button stayed disabled, and the one install button beside it
/// put the carried, older release on. Now the click installs exactly the
/// offered, verified release, the window says the version the phone has
/// afterwards (read back), and nothing offers the older carried release
/// beside the update or over it.
#[test]
fn the_update_during_a_messages_session_installs_the_offered_release() {
    use buddy_companion::setup::NEEDED_RELEASE as CARRIED;
    let Some(Version(a, b, c)) = Version::parse(CARRIED) else {
        panic!("NEEDED_RELEASE {CARRIED}")
    };
    // (the next companion release: one this build does not pin)
    let newer = Version(a, b, c + 1).to_string();
    let w = World::new("msgs");
    let new = w.publish(Publish::good(&newer));
    let f = FakeServer::start();
    let id = f.add_phone("MSG1", phone_with(&signed_apk(&w.signer, CARRIED), CARRIED));
    let mut h = harness(f.addr, w.testing(), Default::default());
    until(&mut h, "the phone opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        // Messages connected once: its session runs on
        s.messages.start(&app.jobs, &key, &dev);
        s.tab = Tab::Companion;
    }
    steps(&mut h, 3);
    h.get_by_label("Check now").click();
    until(&mut h, "the update offered", |a| {
        let key = a.selected.clone().unwrap();
        matches!(
            a.companion_update.decision(&key),
            Some(Decision::Update { .. })
        )
    });
    steps(&mut h, 3);
    assert!(
        h.state()
            .as_ref()
            .unwrap()
            .sessions
            .values()
            .all(|s| s.messages.handle.is_some()),
        "the Messages session is not running"
    );
    assert!(
        h.query_by_label(&format!("Update available: {CARRIED} → {newer}"))
            .is_some()
    );
    // no install of the older carried release beside the update
    for carried in [
        format!("Reinstall {CARRIED} from this download"),
        format!("Reinstall {CARRIED}: download from GitHub"),
    ] {
        assert!(h.query_by_label(&carried).is_none(), "{carried} offered");
    }
    h.get_by_label("Update").click();
    until(&mut h, "updated", |a| {
        a.companion_update
            .phones
            .values()
            .any(|p| p.result.is_some())
    });
    {
        let app = h.state().as_ref().unwrap();
        let r = app
            .companion_update
            .phones
            .values()
            .find_map(|p| p.result.clone());
        assert_eq!(
            r,
            Some(Ok(format!(
                "the companion is updated from {CARRIED} to {newer}"
            )))
        );
    }
    // exactly the offered, verified release went on - nothing else
    {
        let ph = f.phone(id);
        let p = ph.lock().unwrap();
        assert!(
            p.installed == vec![new.clone()],
            "installed: {} APKs",
            p.installed.len()
        );
        let pkg = p
            .packages
            .iter()
            .find(|x| x.name == buddy_fake::companion::PACKAGE)
            .unwrap();
        assert_eq!(pkg.version_name, newer);
    }
    // the window: the version the phone has, read back
    until(&mut h, "the phone read again", |a| {
        let key = a.selected.clone().unwrap();
        let s = &a.sessions[&key];
        a.companion_update.decision(&key)
            == Some(Decision::UpToDate(Version::parse(&newer).unwrap()))
            && s.companion.probe.as_ref().is_some_and(|p| {
                matches!(&p.install, axross_android_buddy::companion_status::Install::Release { release, .. } if *release == newer)
            })
    });
    steps(&mut h, 3);
    assert!(
        h.query_by_label_contains(&format!("up to date ({newer})"))
            .is_some()
    );
    // nothing offers the older carried release over the newer one
    for carried in [
        format!("Reinstall {CARRIED} from this download"),
        format!("Reinstall {CARRIED}: download from GitHub"),
    ] {
        assert!(h.query_by_label(&carried).is_none(), "{carried} offered");
    }
    assert!(
        h.query_by_label_contains(&format!("is newer than the {CARRIED} this program carries"))
            .is_some()
    );
    steps(&mut h, 30);
    assert_eq!(f.phone(id).lock().unwrap().installed.len(), 1);
    drop(h);
    f.close_streams(None);
}

/// The next companion release (one this build does not pin) -
/// signed by the release key, its APK by the pinned certificate, published
/// on GitHub - goes on by "Companion updates" and is then a trusted
/// companion everywhere, with no new pin in this program: the live view
/// finds it a release (not an unknown build to accept, not older than
/// needed), and the ADB helpers may run from its APK.
#[test]
fn the_next_release_is_installed_and_trusted_without_a_new_pin() {
    use buddy_companion::setup::{self, NEEDED_RELEASE as CARRIED, PINNED, Trust};
    let Some(Version(a, b, c)) = Version::parse(CARRIED) else {
        panic!("NEEDED_RELEASE {CARRIED}")
    };
    // (a version of its own: the verified releases are one list for the
    // process, and the update during a messages session publishes the one
    // after the carried release at the same time - a version is one APK,
    // so two tests must never publish the same one: review 0.2.2 release,
    // R-1)
    let next = Version(a, b, c + 2).to_string();
    assert!(
        !PINNED.iter().any(|(v, _)| *v == next),
        "{next} is pinned already: this test is for the next, unpinned release"
    );
    let w = World::new("next");
    let new = w.publish(Publish::good(&next));
    let offer = w.check().unwrap().expect("the next release offered");
    assert_eq!(offer.version.to_string(), next);
    let v = w.download(&offer).unwrap();
    let f = FakeServer::start();
    let id = f.add_phone(
        "NEXT1",
        phone_with(&signed_apk(&w.signer, CARRIED), CARRIED),
    );
    let d = device(&f, "NEXT1", id);
    let cancel = Cancel::new();
    let t = cu::install(&d, &v, &w.source().cert, &cancel).unwrap();
    assert!(t.contains(&next), "{t}");
    assert!(f.phone(id).lock().unwrap().installed == vec![new.clone()]);
    // the live view's trust: a release (by its signed sums), as needed
    let inst = setup::find(&d, Trust::default()).expect("a trusted companion");
    assert_eq!(inst.sha256, hex(&sha256(&new)));
    assert_eq!(inst.release.map(str::to_owned), Some(next.clone()));
    assert_eq!(axross_android_buddy::link::older(&inst), None);
    // the helpers from its APK: a known release
    assert_eq!(
        axross_android_buddy::helper_source::release_of(&inst.sha256),
        Some(next.clone())
    );
    // (an APK of the same version that is not the signed one stays unknown)
    let stranger = signed_apk(&w.signer, &format!("{next}-other"));
    assert_eq!(setup::release_of(&hex(&sha256(&stranger))), None);
    f.close_streams(None);
}

/// A newer release whose signed sums the check verified is known at once,
/// before anything of it is downloaded: a companion installed another way
/// (an APK fetched from GitHub by hand) is a released build - once its
/// certificate is checked too. Until then it is known by its sums only
/// (review 0.2.2 confirmation, C-3: both keys); the download's check of
/// the APK makes it a fully known release.
#[test]
fn a_checked_release_is_known_before_its_download() {
    use buddy_companion::setup::{self, NEEDED_RELEASE as CARRIED};
    let Some(Version(a, b, c)) = Version::parse(CARRIED) else {
        panic!("NEEDED_RELEASE {CARRIED}")
    };
    // (a version of its own: R-1)
    let v = Version(a, b, c + 3).to_string();
    let w = World::new("known");
    let apk = w.publish(Publish::good(&v));
    let digest = hex(&sha256(&apk));
    assert_eq!(setup::release_of(&digest), None, "known before the check");
    assert_eq!(
        setup::release_by_sums(&digest),
        None,
        "known before the check"
    );
    let offer = w.check().unwrap().expect("offered");
    assert_eq!(offer.version.to_string(), v);
    // (nothing downloaded: only the check - its sums, not its certificate)
    assert_eq!(
        setup::release_by_sums(&digest),
        Some(v.as_str()),
        "the checked release's APK is not known"
    );
    assert_eq!(
        setup::release_of(&digest),
        None,
        "trusted by its sums alone, its certificate unchecked"
    );
    // the download checks the APK's certificate: both keys
    w.download(&offer).expect("the download");
    assert_eq!(setup::release_of(&digest), Some(v.as_str()));
    assert_eq!(setup::release_by_sums(&digest), None);
}

/// Review 0.2.2 confirmation, L-f: a release on this program's deny-list
/// (withdrawn) is never offered, though its signed sums check out.
#[test]
fn a_withdrawn_release_is_not_offered() {
    use buddy_companion::setup::NEEDED_RELEASE as CARRIED;
    let Some(Version(a, b, c)) = Version::parse(CARRIED) else {
        panic!("NEEDED_RELEASE {CARRIED}")
    };
    let v = Version(a, b, c + 4).to_string();
    let w = World::new("withdrawn");
    let apk = w.publish(Publish::good(&v));
    // SAFETY: this digest is this test's alone (no other reads it)
    unsafe { std::env::set_var("BUDDY_HELPER_APK_TEST_DENY", hex(&sha256(&apk))) };
    let got = w.check();
    unsafe { std::env::remove_var("BUDDY_HELPER_APK_TEST_DENY") };
    let why = got.expect_err("a withdrawn release was offered");
    assert!(why.contains("withdrawn"), "{why}");
}

/// Review 0.2.2 confirmation, M18 (release L-9): Update clicked while an
/// install of the companion from the Companion tab still runs on that
/// phone - nothing is started beside it (two would race), and that is
/// said; once it has ended, Update goes.
#[test]
fn update_beside_a_running_install_from_the_tab_waits() {
    let w = World::new("busy");
    let new = w.publish(Publish::good("0.3.1"));
    let f = FakeServer::start();
    let id = f.add_phone(
        "BUSY1",
        phone_with(&signed_apk(&w.signer, "0.2.0"), "0.2.0"),
    );
    let mut h = harness(f.addr, w.testing(), Default::default());
    open_tab(&mut h);
    steps(&mut h, 3);
    h.get_by_label("Check now").click();
    until(&mut h, "the update offered", |a| {
        let key = a.selected.clone().unwrap();
        matches!(
            a.companion_update.decision(&key),
            Some(Decision::Update { .. })
        )
    });
    steps(&mut h, 3);
    // (an install from the tab at work on this phone)
    let key = {
        let a = h.state_mut().as_mut().unwrap();
        let key = a.selected.clone().unwrap();
        a.companion_busy.insert(key.clone());
        key
    };
    steps(&mut h, 2);
    h.get_by_label("Update").click();
    steps(&mut h, 3);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) {
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    let a = h.state().as_ref().unwrap();
    assert!(!installed(&f, id, &new), "updated beside the tab's install");
    assert!(
        a.companion_update
            .phones
            .values()
            .all(|p| p.result.is_none()),
        "an update was started"
    );
    let notice = a.sessions[&key].notice.clone();
    assert!(
        notice
            .as_ref()
            .is_some_and(|(n, _)| n.contains("being installed from this tab")),
        "{notice:?}"
    );
    // the tab's install ended: Update goes
    h.state_mut().as_mut().unwrap().companion_busy.remove(&key);
    steps(&mut h, 2);
    h.get_by_label("Update").click();
    until(&mut h, "updated", |a| {
        a.companion_update
            .phones
            .values()
            .any(|p| p.result.as_ref().is_some_and(|r| r.is_ok()))
    });
    assert!(installed(&f, id, &new));
    drop(h);
    f.close_streams(None);
}
