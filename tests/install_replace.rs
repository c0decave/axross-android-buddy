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
    /// The test's name and start (a slow one's timing as a CI notice).
    name: String,
    started: Instant,
    _turn: std::sync::MutexGuard<'static, ()>,
}

/// One test at a time (Windows CI, runs 47840592558 to 47860285158: twenty
/// of these at once, each with its own fake server and its hundreds of
/// connections, stalled the runner's loopback for minutes).
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One job runtime for every test of this binary (its worker threads kept
/// from test to test: on the Windows runners each new thread takes about a
/// second to start - CI run 48282743125).
fn one_runtime() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let rt = buddy_rt::Runtime::start(buddy_rt::Limits::default(), None).expect("runtime");
        axross_android_buddy::jobs::use_runtime(&rt);
        let _ = rt.detach();
    });
}

fn setup(name: &str, phone: Phone) -> T {
    let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    one_runtime();
    // (the smallest socket buffers on both ends, as on Windows: a side
    // that writes without reading deadlocks here too)
    buddy_adb::conn::set_connect_hook(buddy_fake::small_buffers);
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone(name, phone);
    let dev = Device::open(
        &Adb::new(Server::new(f.addr).unwrap()),
        &Transport {
            serial: name.into(),
            transport_id: Some(id),
        },
        // (a busy Windows runner opened none of 20 phones within 5 s - CI
        // run 47840592558: stretched as every wait here)
        &Ctl::timeout(Duration::from_secs(5) * WAIT_SLACK),
    )
    .unwrap();
    let ctx = egui::Context::default();
    let (jobs, rx) = Jobs::new(&ctx);
    let dir = buddy_fake::scratch::shared(format!("buddy-replace-{name}-{}", std::process::id()));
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
        name: name.into(),
        started: Instant::now(),
        _turn: turn,
    }
}

/// Notices written so far (GitHub shows a few a step: the first ones).
static NOTICES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Drop for T {
    fn drop(&mut self) {
        // (a slow test on CI says where its time went, as a notice read
        // from the check run without the job's log - the Windows stall,
        // review 0.2.2 final N-9; straight to the process's stdout, past
        // the test harness's capture)
        let took = self.started.elapsed();
        if std::env::var_os("GITHUB_ACTIONS").is_some()
            && took > Duration::from_secs(5)
            && NOTICES.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 6
        {
            use std::io::Write;
            let line = format!(
                "::notice title=install_replace {} took {:.1}s ({})::{}\n",
                self.name,
                took.as_secs_f64(),
                std::env::consts::OS,
                self.f.timing()
            );
            let _ = std::io::stdout().write_all(line.as_bytes());
        }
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
            if t.elapsed() >= Duration::from_secs(20) * WAIT_SLACK {
                // (where it stands: the phone's last commands and how many
                // - readable from the CI annotation alone)
                let (n, last) = {
                    let p = self.f.phone(self.id);
                    let p = p.lock().unwrap();
                    let n = p.commands.len();
                    (n, p.commands[n.saturating_sub(6)..].to_vec())
                };
                // (is the fake still serving? a fresh command over a bare
                // socket, each step timed; what the fake's connections and
                // locks are doing meanwhile)
                let probe = raw_probe(self.f.addr, self.id);
                let fake = self.f.diagnose(self.id, Duration::from_millis(500));
                panic!(
                    "no outcome after {:?}: {n} commands, the last {last:?}; {} connections open; probe: {probe}; fake: {fake}",
                    t.elapsed(),
                    self.f.connections(),
                );
            }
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

/// `echo probe` on the fake's phone over a bare socket, each step timed
/// (connect, the transport request written, its OKAY, the service's
/// OKAY, the end of the output) - where a slow command spends its time.
fn raw_probe(addr: std::net::SocketAddr, transport: u64) -> String {
    use std::io::{Read, Write};
    let t = Instant::now();
    let mut steps = Vec::new();
    let mark = |what: &str, steps: &mut Vec<String>| {
        steps.push(format!("{what} {}ms", t.elapsed().as_millis()));
    };
    let r = (|| -> std::io::Result<Vec<u8>> {
        let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(10))?;
        s.set_read_timeout(Some(Duration::from_secs(20)))?;
        mark("connect", &mut steps);
        let req = |s: &mut std::net::TcpStream, r: &str| {
            s.write_all(format!("{:04x}{r}", r.len()).as_bytes())
        };
        req(&mut s, &format!("host:transport-id:{transport}"))?;
        mark("written", &mut steps);
        let mut ok = [0u8; 4];
        s.read_exact(&mut ok)?;
        mark("transport OKAY", &mut steps);
        req(&mut s, "shell,v2,raw:echo probe")?;
        s.read_exact(&mut ok)?;
        mark("service OKAY", &mut steps);
        s.write_all(&[3, 0, 0, 0, 0])?;
        let mut out = Vec::new();
        s.read_to_end(&mut out)?;
        mark("end", &mut steps);
        Ok(out)
    })();
    format!(
        "[{}] {}",
        steps.join(", "),
        match r {
            Ok(o) => format!("{} bytes", o.len()),
            Err(e) => format!("error {e}"),
        }
    )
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
    assert_eq!(h.choices, vec![Choice::AllowOlder, Choice::UninstallFirst]);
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
    // reads its note): no question before, Android's refusal asks - and it
    // is signed, so its check before the uninstall passes
    let note = format!(
        "BUDDYFAKEAPK package={PKG} version=6 name=1.6 split= min=0 abis= signer={}\n",
        b.cert_sha256()
    );
    let odd = b.sign(&[
        buddy_fake::zipw::File {
            name: "AndroidManifest.xml",
            data: b"not binary XML",
            deflate: true,
        },
        buddy_fake::zipw::File {
            name: "META-INF/BUDDY-FAKE",
            data: note.as_bytes(),
            deflate: false,
        },
    ]);
    let p = t.file("odd.apk", &odd);
    let (held, r) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    assert!(
        h.refused
            .as_ref()
            .is_some_and(|r| r.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE"))
    );
    // (the certificates not compared here: Android's word, not DIFFERENT)
    assert_eq!(h.signer, Signer::Unknown);
    assert!(h.incompatible);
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
                ..Default::default()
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
            ..Default::default()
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

/// (review 0.2.2, its repro) the installed APK rebuilt with the SAME version code
/// while asking (a dev build): only the SHA-256 re-check can see it.
#[test]
fn review_same_version_other_bytes_while_asking() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "RVSAMEV",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    let m = FakeManifest {
        package: PKG.into(),
        version_code: 5,
        version_name: "1.5".into(),
        split: None,
        ..Default::default()
    };
    t.f.phone(t.id)
        .lock()
        .unwrap()
        .install_now(vec![apk(&m, &a, 4321)])
        .unwrap();
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    assert!(r.unwrap_err().contains("changed since the question"));
    assert!(t.uninstalls().is_empty());
}

/// (review 0.2.2, its repro) another phone's APK (Files -> Install on Android from
/// the other pane's phone): held, then answered.
#[test]
fn review_other_phones_apk_is_held_and_answered() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "RVTGT",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let mut src_phone = Phone::default();
    src_phone.files.insert(
        b"/sdcard/Download/notes.apk".to_vec(),
        Node::file(&base(PKG, 6, &b)),
    );
    let id2 = t.f.add_phone("RVSRC", src_phone);
    let other = Device::open(
        &Adb::new(Server::new(t.f.addr).unwrap()),
        &Transport {
            serial: "RVSRC".into(),
            transport_id: Some(id2),
        },
        // (a busy Windows runner opened none of 20 phones within 5 s - CI
        // run 47840592558: stretched as every wait here)
        &Ctl::timeout(Duration::from_secs(5) * WAIT_SLACK),
    )
    .unwrap();
    let (held, r) = t.install(
        ApkSource::Phone {
            paths: vec![b"/sdcard/Download/notes.apk".to_vec()],
            from: Some(other),
        },
        true,
    );
    let h = one(held);
    assert!(
        matches!(&h.src, ApkSource::Phone { from: Some(_), .. }),
        "{:?}",
        h.src
    );
    assert_eq!(h.signer, Signer::Differs);
    assert!(r.is_ok(), "{r:?}");
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(t.signer(), Some(b.cert_sha256()));
}

/// (review 0.2.2, its repro) a split set backed up before the uninstall - every file.
#[test]
fn review_backup_has_base_and_splits() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let split = apk(
        &FakeManifest {
            package: PKG.into(),
            version_code: 5,
            version_name: "1.5".into(),
            split: Some("config.de".into()),
            ..Default::default()
        },
        &a,
        500,
    );
    let t = setup(
        "RVBACKUP",
        Phone::default().with_app(&[base(PKG, 5, &a), split.clone()], &[0]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    let into = t.dir.join("backups");
    std::fs::create_dir_all(&into).unwrap();
    let (_, r) = t.answer(h, Choice::UninstallFirst, Some(&into));
    assert!(r.is_ok(), "{r:?}");
    let saved = into.join(format!("{PKG}-5"));
    let names: Vec<String> = std::fs::read_dir(&saved)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let mut names = names;
    names.sort();
    assert_eq!(names, vec!["base.apk", "meta.json", "split_config.de.apk"]);
    assert_eq!(
        std::fs::read(saved.join("split_config.de.apk")).unwrap(),
        split
    );
}

/// (review 0.2.2, its repro) an old package manager (ALREADY_EXISTS without -r).
#[test]
fn review_already_exists_is_asked() {
    let a = TestSigner::new("a");
    let mut phone = Phone::default().with_app(&[base(PKG, 5, &a)], &[0]);
    phone.pm_needs_replace = true;
    // the manifest unreadable: only Android's refusal can ask
    let m = FakeManifest {
        package: PKG.into(),
        version_code: 6,
        version_name: "1.6".into(),
        split: None,
        ..Default::default()
    };
    let mut odd = apk(&m, &a, 100);
    for _ in 0..2 {
        let at = odd
            .windows(19)
            .position(|w| w == b"AndroidManifest.xml")
            .unwrap();
        odd[at..at + 19].copy_from_slice(b"AndroidManifest.xmX");
    }
    let t = setup("RVEXISTS", phone);
    let p = t.file("odd.apk", &odd);
    let (held, r) = t.install(ApkSource::Pc(vec![p]), false);
    assert!(r.is_ok(), "{r:?}");
    let h = one(held);
    assert!(
        h.refused
            .as_ref()
            .is_some_and(|r| r.contains("ALREADY_EXISTS"))
    );
    assert_eq!(h.choices, vec![Choice::InPlace, Choice::UninstallFirst]);
    let (_, r) = t.answer(h, Choice::InPlace, None);
    assert!(r.unwrap().contains("data was kept"));
    assert!(t.uninstalls().is_empty());
    assert_eq!(t.version(), Some(6));
}

/// A test APK of `PKG` at `code` with `f` changing its manifest.
fn custom(code: u64, signer: &TestSigner, f: impl FnOnce(&mut FakeManifest)) -> Vec<u8> {
    let mut m = FakeManifest {
        package: PKG.into(),
        version_code: code,
        version_name: format!("1.{code}"),
        ..Default::default()
    };
    f(&mut m);
    apk(&m, signer, 3000)
}

/// Review M-1: what would make the install fail is found before the
/// uninstall - a changed APK (its signature), a too new minimum Android,
/// native code for another ABI - and nothing is uninstalled.
#[test]
fn the_new_apk_is_checked_before_the_uninstall() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let mut phone = Phone::default().with_app(&[base(PKG, 5, &a)], &[0]);
    phone.props.insert(
        "ro.product.cpu.abilist".into(),
        "arm64-v8a,armeabi-v7a".into(),
    );
    phone
        .props
        .insert("ro.build.version.sdk".into(), "34".into());
    let t = setup("CHECKED", phone);
    // changed after signing: a byte of its code
    let mut changed = base(PKG, 6, &b);
    let at = changed
        .windows(11)
        .position(|w| w == b"classes.dex")
        .unwrap();
    changed[at + 11 + 500] ^= 0x55;
    let cases = [
        ("changed.apk", changed, "signature does not check out"),
        (
            "newsdk.apk",
            custom(6, &b, |m| m.min_sdk = Some(99)),
            "needs Android API level 99",
        ),
        (
            "x86.apk",
            custom(6, &b, |m| m.abis = vec!["x86_64".into()]),
            "native code for x86_64 only",
        ),
        // what Android refuses only once the old app is gone (review
        // 0.2.2 release, M-1): an IDE's test build, an app that targets
        // below 23 on Android 14, no signature at all, a v1 signature
        // only for an app that targets 30+ on Android 11+
        (
            "testonly.apk",
            custom(6, &b, |m| m.test_only = true),
            "a test build (android:testOnly)",
        ),
        (
            "old-target.apk",
            custom(6, &b, |m| m.target_sdk = Some(22)),
            "targets API level 22",
        ),
        ("unsigned.apk", unsigned(6, false, None), "not signed"),
        (
            "v1only.apk",
            unsigned(6, true, Some(30)),
            "only a v1 (JAR) signature",
        ),
        // (review 0.2.2 confirmation, L-a: no targetSdk - Android takes
        // the minSdk)
        (
            "v1only-min30.apk",
            unsigned_with(6, true, false, |m| m.min_sdk = Some(30)),
            "only a v1 (JAR) signature",
        ),
        (
            "old-min.apk",
            custom(6, &b, |m| {
                m.target_sdk = None;
                m.min_sdk = Some(22)
            }),
            "targets API level 22",
        ),
        // (L-b: a signing block without a v2 or v3 signer is no signature)
        (
            "block-unsigned.apk",
            unsigned_with(6, false, true, |_| {}),
            "not signed",
        ),
        (
            "block-v1only.apk",
            unsigned_with(6, true, true, |m| m.target_sdk = Some(33)),
            "only a v1 (JAR) signature",
        ),
    ];
    for (name, bytes, says) in cases {
        let p = t.file(name, &bytes);
        // (no "replace": an APK of no known signer is asked about too)
        let (held, _) = t.install(ApkSource::Pc(vec![p]), false);
        let h = one(held);
        let (_, r) = t.answer(h, Choice::UninstallFirst, None);
        let e = r.unwrap_err();
        assert!(
            e.contains(says) && e.contains("nothing was uninstalled"),
            "{name}: {e}"
        );
        assert!(t.uninstalls().is_empty(), "{name}: uninstalled");
        assert_eq!(t.signer(), Some(a.cert_sha256()));
    }
    // a split for the phone's ABI goes ahead
    let p = t.file(
        "arm.apk",
        &custom(6, &b, |m| m.abis = vec!["armeabi-v7a".into()]),
    );
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let (_, r) = t.answer(one(held), Choice::UninstallFirst, None);
    assert!(r.is_ok(), "{r:?}");
    // the new APK was copied to the phone and its copy checked there
    // before the uninstall, then installed from that copy - a new install,
    // nothing carried across the uninstall (review 0.2.2 release) - and the
    // copy removed
    let p = t.f.phone(t.id);
    let p = p.lock().unwrap();
    let cmds = p.commands.clone();
    let summed = cmds
        .iter()
        .rposition(|c| c.contains(".buddy-replace-") && c.contains("sha256sum"))
        .unwrap_or_else(|| panic!("the copy not checked: {cmds:?}"));
    let un = cmds
        .iter()
        .rposition(|c| c.contains("pm uninstall"))
        .unwrap();
    let install = cmds
        .iter()
        .rposition(|c| c.contains("pm install") && c.contains(".buddy-replace-"))
        .unwrap_or_else(|| panic!("not installed from the copy: {cmds:?}"));
    assert!(summed < un && un < install, "{:?}", &cmds[summed..]);
    assert!(
        !cmds[..un].iter().any(|c| c.contains("install-create")),
        "a session made before the uninstall"
    );
    assert!(
        !p.files
            .keys()
            .any(|k| k.windows(15).any(|w| w == b".buddy-replace-")),
        "the copy left on the phone"
    );
}

/// An APK without a v2/v3 signing block: no signature at all, or a v1
/// (JAR) one only (`META-INF/CERT.RSA`) - what Android checks, not
/// verified here.
fn unsigned(code: u64, v1: bool, target: Option<u32>) -> Vec<u8> {
    unsigned_with(code, v1, false, |m| m.target_sdk = target)
}

/// [`unsigned`] with its manifest as *f* makes it; `block`: with an APK
/// Signing Block that holds no v2 or v3 signer (padding only).
fn unsigned_with(code: u64, v1: bool, block: bool, f: impl FnOnce(&mut FakeManifest)) -> Vec<u8> {
    use buddy_fake::zipw::{File, zip};
    let mut m = FakeManifest {
        package: PKG.into(),
        version_code: code,
        version_name: format!("1.{code}"),
        ..Default::default()
    };
    f(&mut m);
    let axml = buddy_fake::apk::manifest_axml(&m);
    let mut files = vec![
        File {
            name: "AndroidManifest.xml",
            data: &axml,
            deflate: true,
        },
        File {
            name: "classes.dex",
            data: b"dex\n035\0 code",
            deflate: false,
        },
    ];
    if v1 {
        files.push(File {
            name: "META-INF/CERT.RSA",
            data: b"a v1 signature block",
            deflate: false,
        });
    }
    let z = zip(&files);
    if !block {
        return z;
    }
    // (the signing block goes before the central directory, whose offset
    // in the end record moves behind it)
    let end = z.len() - 22;
    let cd = u32::from_le_bytes(z[end + 16..end + 20].try_into().unwrap()) as usize;
    let mut pair = 12u64.to_le_bytes().to_vec();
    pair.extend_from_slice(&0x4272_6577u32.to_le_bytes());
    pair.extend_from_slice(&[0; 8]);
    let size = (pair.len() + 8 + 16) as u64;
    let mut sb = size.to_le_bytes().to_vec();
    sb.extend_from_slice(&pair);
    sb.extend_from_slice(&size.to_le_bytes());
    sb.extend_from_slice(b"APK Sig Block 42");
    let mut out = z[..cd].to_vec();
    out.extend_from_slice(&sb);
    out.extend_from_slice(&z[cd..end]);
    let mut e = z[end..].to_vec();
    e[16..20].copy_from_slice(&((cd + sb.len()) as u32).to_le_bytes());
    out.extend_from_slice(&e);
    out
}

/// Review M-2: the backup checked against the phone's SHA-256 before the
/// uninstall; a folder of its own, never an older backup's.
#[test]
fn the_backup_is_checked_and_in_a_folder_of_its_own() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "BACKUPCHK",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let into = t.dir.join("backups");
    let stale = into.join(format!("{PKG}-5"));
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("split_old.apk"), b"PK\x03\x04 stale").unwrap();
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p.clone()]), true);
    let h = one(held);
    // a copy that is not the phone's: refused, nothing uninstalled
    let base_path = h.old.paths[0].clone();
    t.f.phone(t.id)
        .lock()
        .unwrap()
        .sha_lies
        .insert(base_path.clone());
    // (read again with the lie: the question's state is the phone's now)
    let (held, _) = t.install(ApkSource::Pc(vec![p.clone()]), true);
    let h = one(held);
    let (_, r) = t.answer(h, Choice::UninstallFirst, Some(&into));
    let e = r.unwrap_err();
    assert!(
        e.contains("SHA-256 differs") && e.contains("nothing was uninstalled"),
        "{e}"
    );
    assert!(t.uninstalls().is_empty());
    t.f.phone(t.id).lock().unwrap().sha_lies.clear();
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let (_, r) = t.answer(one(held), Choice::UninstallFirst, Some(&into));
    let r = r.unwrap();
    assert!(r.contains("backed up"), "{r}");
    // the older backup's folder untouched, this one beside it
    assert!(stale.join("split_old.apk").exists());
    // (the failed one left no folder: this one is "-2")
    assert!(!into.join(format!("{PKG}-5-3")).exists());
    let mut names: Vec<String> = std::fs::read_dir(into.join(format!("{PKG}-5-2")))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["base.apk", "meta.json"]);
}

/// Review L-3: a phone without sha256sum (nor toybox): the files are
/// still compared - read back and hashed here.
#[test]
fn a_phone_without_sha256sum_still_compares() {
    let a = TestSigner::new("a");
    let installed = base(PKG, 5, &a);
    let mut phone = Phone::default().with_app(std::slice::from_ref(&installed), &[0]);
    phone.no_sha256sum = true;
    phone.no_toybox = true;
    let t = setup("NOSHA", phone);
    let p = t.file("same.apk", &installed);
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    assert!(h.same_file, "not compared");
    assert_eq!(h.old.sha256.len(), 1);
}

/// Review L-9: "allow older version" refused by Android (a phone that is
/// not debuggable) - asked again, the uninstall left.
#[test]
fn an_older_version_android_refuses_is_asked_again() {
    let a = TestSigner::new("a");
    let mut phone = Phone::default().with_app(&[base(PKG, 9, &a)], &[0]);
    phone.downgrade_refused = true;
    let t = setup("DGREFUSED", phone);
    let p = t.file("old.apk", &base(PKG, 3, &a));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    assert_eq!(h.choices[0], Choice::AllowOlder);
    let (again, r) = t.answer(h, Choice::AllowOlder, None);
    assert!(r.unwrap().contains("Android refused"));
    let h = one(again);
    assert!(h.refused.as_ref().unwrap().contains("VERSION_DOWNGRADE"));
    assert_eq!(h.choices, vec![Choice::UninstallFirst]);
    assert!(t.uninstalls().is_empty());
    assert_eq!(t.version(), Some(9));
}

/// Review L-7: an answer goes to the phone the app was read on only.
#[test]
fn an_answer_for_another_phone_does_nothing() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "OTHERID",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let mut h = one(held);
    let id = h.identity.as_mut().expect("the phone's identity kept");
    id.boot_id = "another-boot".into();
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    assert!(r.unwrap_err().contains("not the one"));
    assert!(t.uninstalls().is_empty());
}

/// The hang diagnosis itself (CI's annotation): the bare probe gets the
/// phone's answer with each step timed, the fake tells its connections and
/// locks.
#[test]
fn the_hang_diagnosis_reads() {
    let t = setup("DIAG", Phone::default());
    let probe = raw_probe(t.f.addr, t.id);
    assert!(probe.contains("end") && probe.contains("bytes"), "{probe}");
    let fake = t.f.diagnose(t.id, Duration::from_millis(20));
    assert!(
        fake.contains("open: [") && fake.contains("samples"),
        "{fake}"
    );
    eprintln!("probe: {probe}\nfake: {fake}");
}

/// Review 0.2.2 release, M14: another user in front of the phone since
/// the question (one that has the app, while the one asked about has it
/// no more) - nothing is uninstalled: never the wrong user.
#[test]
fn another_user_in_front_since_the_question_does_nothing() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "USERNOW",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    assert_eq!(h.old.user, 0);
    assert_eq!(h.choices, vec![Choice::UninstallFirst]);
    {
        let ph = t.f.phone(t.id);
        let mut ph = ph.lock().unwrap();
        ph.current_user = 10;
        ph.apps.get_mut(PKG).unwrap().users = vec![10];
    }
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    let e = r.unwrap_err();
    assert!(e.contains("changed since the question"), "{e}");
    assert!(t.uninstalls().is_empty(), "uninstalled for another user");
}

/// Review 0.2.2 confirmation, M5: the new APK's copy on the phone whose
/// SHA-256 there is not the one checked (it changed on the way) is never
/// installed - and nothing is uninstalled for it.
#[test]
fn a_copy_on_the_phone_that_is_not_the_apk_checked_uninstalls_nothing() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "COPYLIES",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    t.f.phone(t.id)
        .lock()
        .unwrap()
        .sha_lies_containing
        .push(b"/.buddy-replace-".to_vec());
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    let e = r.unwrap_err();
    assert!(e.contains("not the APK checked"), "{e}");
    assert!(e.contains("nothing was uninstalled"), "{e}");
    assert!(t.uninstalls().is_empty());
    assert_eq!(t.version(), Some(5));
    // (its copy is not left behind)
    let p = t.f.phone(t.id);
    let p = p.lock().unwrap();
    let left: Vec<String> = p
        .files
        .keys()
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .filter(|k| k.contains(".buddy-replace-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// Review 0.2.2 confirmation, M12 (release L-6): the uninstall's answer
/// lost on the way - whether the old version is still installed is not
/// known, and the message says so (never "still installed").
#[test]
fn an_uninstall_whose_answer_is_lost_says_it_is_not_known() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "UNLOST",
        Phone::default().with_app(&[base(PKG, 5, &a)], &[0]),
    );
    let p = t.file("other.apk", &base(PKG, 6, &b));
    let (held, _) = t.install(ApkSource::Pc(vec![p]), true);
    let h = one(held);
    t.f.phone(t.id).lock().unwrap().uninstall_lost = true;
    let (_, r) = t.answer(h, Choice::UninstallFirst, None);
    let e = r.unwrap_err();
    assert!(e.contains("is not known"), "{e}");
    assert!(!e.contains("still installed,"), "{e}");
    assert!(e.contains("nothing was installed"), "{e}");
}
