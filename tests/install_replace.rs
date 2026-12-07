//! 0.2.2: an install whose app is on the phone already, against the fake
//! phone's package manager (which compares signer and version as Android
//! does). Every case: the same file, a newer and an older version, another
//! signer, Android's refusal when the APK could not be read first, a
//! system app, another user, the uninstall that went through and the
//! install that then failed, the installed app changed while asking, a
//! phone-side APK, a base with its split, several apps at once - and
//! nothing is ever uninstalled without the answer.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axross_android_buddy::install_check::{Choice, Held, Signer, Version};
use axross_android_buddy::jobs::{DeviceKey, Event, Jobs, Pane};
use axross_android_buddy::ops::{self, ApkSource, Change};
use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::packages::InstallOptions;
use buddy_fake::apk::{FakeManifest, apk, base};
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeServer, Node, Phone};
use crossbeam_channel::Receiver;

const PKG: &str = "org.example.notes";

/// How many times the expected time a wait may take (a busy runner).
const WAIT_SLACK: u32 = 4;

struct T {
    f: FakeServer,
    id: u64,
    dev: Device,
    key: DeviceKey,
    jobs: Jobs,
    rx: Receiver<Event>,
    dir: PathBuf,
    _ctx: egui::Context,
}

fn setup(name: &str, phone: Phone) -> T {
    let f = FakeServer::start();
    let id = f.add_phone(name, phone);
    let dev = Device::open(
        &Adb::new(Server::new(f.addr).unwrap()),
        &Transport {
            serial: name.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    let ctx = egui::Context::default();
    let (jobs, rx) = Jobs::new(&ctx);
    let dir = std::env::temp_dir().join(format!("buddy-replace-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    T {
        f,
        id,
        dev,
        key: DeviceKey {
            serial: name.into(),
            transport_id: Some(id),
        },
        jobs,
        rx,
        dir,
        _ctx: ctx,
    }
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl T {
    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }

    /// The held installs and the job's outcome.
    fn wait(&self) -> (Vec<Held>, Result<String, String>) {
        let t = Instant::now();
        let mut held = Vec::new();
        loop {
            assert!(
                t.elapsed() < Duration::from_secs(20) * WAIT_SLACK,
                "no outcome"
            );
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Event::InstallHeld { held: h, .. }) => held.extend(h),
                Ok(Event::Done { result, .. }) => return (held, result),
                _ => {}
            }
        }
    }

    fn install(&self, src: ApkSource, replace: bool) -> (Vec<Held>, Result<String, String>) {
        let opts = InstallOptions {
            replace,
            downgrade: false,
            grant: false,
        };
        ops::install_apks(&self.jobs, self.key.clone(), self.dev.clone(), src, opts);
        self.wait()
    }

    fn answer(
        &self,
        held: Held,
        choice: Choice,
        backup: Option<&Path>,
    ) -> (Vec<Held>, Result<String, String>) {
        let identity = buddy_device::identity::read(&self.dev).unwrap();
        ops::change(
            &self.jobs,
            self.key.clone(),
            self.dev.clone(),
            Pane::Apps,
            Change::ReplaceInstall {
                held: Box::new(held),
                choice,
                backup: backup.map(Path::to_path_buf),
                identity,
            },
        );
        self.wait()
    }

    fn version(&self) -> Option<u64> {
        self.f
            .phone(self.id)
            .lock()
            .unwrap()
            .packages
            .iter()
            .find(|p| p.name == PKG)
            .map(|p| p.version_code)
    }

    fn signer(&self) -> Option<String> {
        self.f
            .phone(self.id)
            .lock()
            .unwrap()
            .apps
            .get(PKG)
            .map(|a| a.signer.clone())
    }

    fn uninstalls(&self) -> Vec<String> {
        self.f.phone(self.id).lock().unwrap().uninstalls.clone()
    }
}

fn one(v: Vec<Held>) -> Held {
    assert_eq!(v.len(), 1, "{v:?}");
    v.into_iter().next().unwrap()
}

#[test]
fn the_same_file_is_said_and_reinstalled_on_the_answer() {
    let a = TestSigner::new("a");
    let installed = base(PKG, 5, &a);
    let t = setup(
        "SAME",
        Phone::default().with_app(std::slice::from_ref(&installed), &[0]),
    );
    let p = t.file("notes.apk", &installed);
    let (held, r) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    assert!(h.same_file);
    assert_eq!(h.choices, vec![Choice::Reinstall]);
    assert!(r.as_ref().unwrap().contains("not installed yet"), "{r:?}");
    let before = t.f.phone(t.id).lock().unwrap().app_installs;
    let (again, r) = t.answer(h, Choice::Reinstall, None);
    assert!(again.is_empty());
    assert!(r.as_ref().unwrap().contains("reinstalled"), "{r:?}");
    assert_eq!(t.f.phone(t.id).lock().unwrap().app_installs, before + 1);
    assert!(t.uninstalls().is_empty());
}

#[test]
fn a_newer_version_goes_in_place_with_replace_and_is_asked_without() {
    let a = TestSigner::new("a");
    let t = setup(
        "NEWER",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("notes-6.apk", &base(PKG, 6, &a));
    // "replace" off: asked, in place first
    let (held, _) = t.install(ApkSource::Pc(vec![p.clone()]), false);
    let h = one(held);
    assert_eq!(h.version, Version::Newer);
    assert_eq!(h.signer, Signer::Same);
    assert_eq!(h.choices, vec![Choice::InPlace, Choice::UninstallFirst]);
    assert_eq!(h.old.version_code, Some(5));
    assert_eq!(h.new.version_code, Some(6));
    assert_eq!(h.new.version_name.as_deref(), Some("1.6"));
    assert_eq!(t.version(), Some(5), "installed before the answer");
    let (_, r) = t.answer(h, Choice::InPlace, None);
    assert!(r.as_ref().unwrap().contains("data was kept"), "{r:?}");
    assert_eq!(t.version(), Some(6));
    assert!(t.uninstalls().is_empty());
    // "replace" on: an update in place needs no question
    let p7 = t.file("notes-7.apk", &base(PKG, 7, &a));
    let (held, r) = t.install(ApkSource::Pc(vec![p7]), true);
    assert!(held.is_empty());
    assert_eq!(r.as_deref(), Ok("installed"));
    assert_eq!(t.version(), Some(7));
}

#[test]
fn an_older_version_is_uninstalled_first_with_its_backup() {
    let a = TestSigner::new("a");
    let installed = base(PKG, 9, &a);
    let t = setup(
        "OLDER",
        Phone::default().with_app(std::slice::from_ref(&installed), &[0]),
    );
    let p = t.file("notes-3.apk", &base(PKG, 3, &a));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    assert_eq!(h.version, Version::Older);
    assert_eq!(h.choices, vec![Choice::UninstallFirst, Choice::AllowOlder]);
    let into = t.dir.join("backups");
    std::fs::create_dir_all(&into).unwrap();
    let (_, r) = t.answer(h, Choice::UninstallFirst, Some(&into));
    let r = r.unwrap();
    assert!(
        r.contains("uninstalled for user 0") && r.contains("backed up"),
        "{r}"
    );
    assert_eq!(t.uninstalls(), vec![format!("{PKG} Some(0)")]);
    assert_eq!(t.version(), Some(3));
    let saved = into.join(format!("{PKG}-9"));
    assert!(
        std::fs::read(saved.join("base.apk")).unwrap() == installed,
        "the backup is not the old APK"
    );
    assert!(saved.join("meta.json").exists());
}

#[test]
fn another_signer_offers_only_the_uninstall() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "SIGNER",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("notes-other.apk", &base(PKG, 6, &b));
    let (held, r) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    assert_eq!(h.signer, Signer::Differs);
    assert_eq!(h.choices, vec![Choice::UninstallFirst]);
    assert!(h.refused.is_none(), "asked before Android was");
    assert_eq!(
        h.old
            .certs
            .as_ref()
            .and_then(|c| c.current)
            .map(|c| buddy_fastboot::zip::hex(&c)),
        Some(a.cert_sha256())
    );
    assert!(r.unwrap().contains("not installed yet"));
    // nothing was sent to the package manager
    assert_eq!(t.signer(), Some(a.cert_sha256()));
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(t.signer(), Some(b.cert_sha256()));
    assert_eq!(t.uninstalls(), vec![format!("{PKG} Some(0)")]);
    // "in place" is not done for another signer, whatever was asked
    let p2 = t.file("notes-a.apk", &base(PKG, 7, &a));
    let (held, _) = t.install(ApkSource::Pc(vec![p2]), true);
    let h = one(held);
    let (_, r) = t.answer(h, Choice::InPlace, None);
    assert!(r.unwrap_err().contains("can't be done"));
    assert_eq!(t.signer(), Some(b.cert_sha256()));
}

#[test]
fn androids_refusal_is_asked_about() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "REFUSED",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    // an APK whose manifest this does not read (the fake's package manager
    // still does): no question before, Android's refusal asks
    let m = FakeManifest {
        package: PKG.into(),
        version_code: 6,
        version_name: "1.6".into(),
        split: None,
    };
    let mut odd = apk(&m, &b, 100);
    let at = odd
        .windows(19)
        .position(|w| w == b"AndroidManifest.xml")
        .unwrap();
    odd[at..at + 19].copy_from_slice(b"AndroidManifest.xmX");
    let at2 = odd
        .windows(19)
        .rposition(|w| w == b"AndroidManifest.xml")
        .unwrap();
    odd[at2..at2 + 19].copy_from_slice(b"AndroidManifest.xmX");
    let p = t.file("odd.apk", &odd);
    let (held, r) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    assert!(
        h.refused
            .as_ref()
            .is_some_and(|r| r.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE"))
    );
    assert_eq!(h.signer, Signer::Differs);
    assert_eq!(h.choices, vec![Choice::UninstallFirst]);
    assert_eq!(h.package(), PKG);
    assert!(r.is_ok(), "{r:?}");
    assert!(t.uninstalls().is_empty());
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(t.signer(), Some(b.cert_sha256()));
}

#[test]
fn a_system_app_is_never_uninstalled() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "SYSTEM",
        Phone::default()
            .with_app(&[base(PKG, 5, &a)], &[0])
            .as_system(PKG),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, r) = t.install(ApkSource::Pc(vec![p]), true);
    assert!(held.is_empty());
    assert!(r.unwrap_err().contains("part of the phone's system"));
    // the same signer, newer: only in place
    let p = t.file("newer.apk", &base(PKG, 6, &a));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), false);
    let h = one(held);
    assert!(h.old.system);
    assert_eq!(h.choices, vec![Choice::InPlace]);
    // an uninstall asked for anyway is refused on the worker
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    assert!(r.unwrap_err().contains("can't be done"));
    assert!(t.uninstalls().is_empty());
    assert_eq!(t.version(), Some(5));
}

#[test]
fn another_users_copy_is_never_uninstalled() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "USERS",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0, 10]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, r) = t.install(ApkSource::Pc(vec![p]), true);
    assert!(held.is_empty());
    let e = r.unwrap_err();
    assert!(e.contains("user 10") && e.contains("work profile"), "{e}");
    let p = t.file("newer.apk", &base(PKG, 6, &a));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), false);
    let h = one(held);
    assert_eq!(h.old.users, vec![0, 10]);
    assert_eq!(h.choices, vec![Choice::InPlace]);
    assert!(t.uninstalls().is_empty());
}

#[test]
fn an_uninstall_whose_install_then_fails_says_so_and_names_the_backup() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "FAILS",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    t.f.phone(t.id).lock().unwrap().install_fails =
        Some("INSTALL_FAILED_INSUFFICIENT_STORAGE".into());
    let into = t.dir.join("backups");
    std::fs::create_dir_all(&into).unwrap();
    let (_, r) = t.answer(h, Choice::UninstallFirst, Some(&into));
    let e = r.unwrap_err();
    assert!(e.contains("WAS uninstalled"), "{e}");
    assert!(e.contains("INSUFFICIENT_STORAGE"), "{e}");
    assert!(
        e.contains(&into.join(format!("{PKG}-5")).display().to_string()),
        "{e}"
    );
    assert!(into.join(format!("{PKG}-5")).join("base.apk").exists());
    assert_eq!(t.version(), None);
}

#[test]
fn a_change_while_asking_does_nothing() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "CHANGED",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p.clone()]), true);
    let h = one(held);
    // the installed app updated on the phone meanwhile
    t.f.phone(t.id)
        .lock()
        .unwrap()
        .install_now(vec![base(PKG, 8, &a)])
        .unwrap();
    let (_, r) = t.answer(h.clone(), Choice::UninstallFirst, None);
    assert!(r.unwrap_err().contains("changed since the question"));
    assert!(t.uninstalls().is_empty());
    // the APK changed meanwhile
    let (held, _) = t.install(ApkSource::Pc(vec![p.clone()]), true);
    let h = one(held);
    std::fs::write(&p, base(PKG, 6, &TestSigner::new("c"))).unwrap();
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    assert!(r.unwrap_err().contains("the APK changed"));
    assert!(t.uninstalls().is_empty());
    assert_eq!(t.version(), Some(8));
}

#[test]
fn a_phone_side_apk_and_a_split_are_read_in_place() {
    let a = TestSigner::new("a");
    let split = |code: u64| {
        apk(
            &FakeManifest {
                package: PKG.into(),
                version_code: code,
                version_name: format!("1.{code}"),
                split: Some("config.de".into()),
            },
            &a,
            500,
        )
    };
    let mut phone = Phone::default().with_app(&[base(PKG, 5, &a), split(5)], &[0]);
    // a newer base on the phone's storage, large enough for several reads
    let big = apk(
        &FakeManifest {
            package: PKG.into(),
            version_code: 6,
            version_name: "1.6".into(),
            split: None,
        },
        &a,
        300_000,
    );
    phone
        .files
        .insert(b"/sdcard/Download/notes.apk".to_vec(), Node::file(&big));
    let t = setup("INPLACE", phone);
    let (held, _) = t.install(
        ApkSource::Phone {
            paths: vec![b"/sdcard/Download/notes.apk".to_vec()],
            from: None,
        },
        false,
    );
    let h = one(held);
    assert_eq!(h.new.version_code, Some(6));
    assert_eq!(h.old.paths.len(), 2, "base and split");
    assert!(
        t.f.phone(t.id).lock().unwrap().dd_reads >= 2,
        "not read in place"
    );
    // a base and its split from this computer, newer: in place
    let pb = t.file("base.apk", &base(PKG, 7, &a));
    let ps = t.file("split_config.de.apk", &split(7));
    let (held, _) = t.install(ApkSource::Pc(vec![pb, ps]), false);
    let h = one(held);
    assert_eq!(h.new.sha256.len(), 2);
    let (_, r) = t.answer(h, Choice::InPlace, None);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(t.version(), Some(7));
    assert_eq!(t.f.phone(t.id).lock().unwrap().apps[PKG].apks.len(), 2);
}

#[test]
fn several_apps_are_each_asked_about_and_the_rest_installed() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "BATCH",
        Phone::default()
            .with_app(&[base(PKG, 5, &a)], &[0])
            .with_app(&[base("org.example.maps", 5, &a)], &[0]),
    );
    let p1 = t.file("notes.apk", &base(PKG, 6, &b));
    let p2 = t.file("maps.apk", &base("org.example.maps", 4, &a));
    let p3 = t.file("chat.apk", &base("org.example.chat", 1, &b));
    let (held, r) = t.install(ApkSource::Pc(vec![p1, p2, p3]), true);
    let names: Vec<&str> = held.iter().map(|h| h.package()).collect();
    assert_eq!(names, vec![PKG, "org.example.maps"]);
    let r = r.unwrap();
    assert!(
        r.starts_with("1 installed") && r.contains("each is asked about"),
        "{r}"
    );
    assert!(t.uninstalls().is_empty());
    assert!(
        t.f.phone(t.id)
            .lock()
            .unwrap()
            .packages
            .iter()
            .any(|p| p.name == "org.example.chat")
    );
}
