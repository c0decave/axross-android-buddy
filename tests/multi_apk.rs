//! Several apps at once, against the fake phone's package manager
//! (crate::appbatch): an uninstall of several apps - user apps, a system
//! app, an app another user has too, one whose uninstall fails, one only
//! another user has - with each app's backup checked before its
//! uninstall; Stop mid-way; the summary. An install of several - a new
//! app, one installed already (held for its question), a base and its
//! split (loose and as a folder), a broken APK, a file that is no APK -
//! as one job with a row per app.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::appbatch::{self, BatchEv, RowState, UninstallPlan};
use axross_android_buddy::install_check::Held;
use axross_android_buddy::jobs::{DeviceKey, Event, Jobs};
use axross_android_buddy::ops::{self, ApkSource};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_device::identity::{self, Identity};
use buddy_device::packages::InstallOptions;
use buddy_fake::apk::{FakeManifest, apk, base};
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeServer, Phone};
use crossbeam_channel::Receiver;

/// How many times the expected time a wait may take (a busy runner).
const WAIT_SLACK: u32 = 4;

/// One test at a time (as tests/install_replace.rs: many fake servers at
/// once stall a Windows runner's loopback).
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct T {
    f: FakeServer,
    id: u64,
    dev: Device,
    key: DeviceKey,
    jobs: Jobs,
    rx: Receiver<Event>,
    dir: PathBuf,
    _ctx: egui::Context,
    _turn: std::sync::MutexGuard<'static, ()>,
}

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
    let ctx = egui::Context::default();
    let (jobs, rx) = Jobs::new(&ctx);
    let dir = buddy_fake::scratch::shared(format!("buddy-multi-{name}-{}", std::process::id()));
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
        _turn: turn,
    }
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// What a batch sent: its rows as they ended, its summary, the held
/// installs, the notice's outcome.
#[derive(Default, Debug)]
struct Seen {
    rows: Vec<(String, RowState)>,
    summary: String,
    held: Vec<Held>,
    result: Option<Result<String, String>>,
}

impl T {
    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.join(name);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(&p, data).unwrap();
        p
    }

    fn identity(&self) -> Identity {
        identity::read(&self.dev).unwrap()
    }

    fn timeout(&self, t: Instant) {
        if t.elapsed() >= Duration::from_secs(20) * WAIT_SLACK {
            let p = self.f.phone(self.id);
            let p = p.lock().unwrap();
            let n = p.commands.len();
            panic!(
                "no end after {:?}: {n} commands, the last {:?}",
                t.elapsed(),
                &p.commands[n.saturating_sub(6)..]
            );
        }
    }

    /// The batch `id`'s events until its notice (`on_row`: each row's
    /// change as it comes).
    fn wait(&self, id: u64, mut on_row: impl FnMut(usize, &RowState)) -> Seen {
        let t = Instant::now();
        let mut s = Seen::default();
        loop {
            self.timeout(t);
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Event::AppsBatch { id: i, ev, .. }) if i == id => match ev {
                    BatchEv::Rows(names) => {
                        s.rows = names.into_iter().map(|n| (n, RowState::Waiting)).collect()
                    }
                    BatchEv::Row(k, st) => {
                        on_row(k, &st);
                        s.rows[k].1 = st;
                    }
                    BatchEv::Done(t) => s.summary = t,
                },
                Ok(Event::InstallHeld { held, .. }) => s.held.extend(held),
                Ok(Event::Done { result, .. }) => {
                    s.result = Some(result);
                    return s;
                }
                _ => {}
            }
        }
    }

    fn plan(&self, apps: &[(&str, bool)]) -> Result<UninstallPlan, String> {
        appbatch::uninstall_plan(
            &self.jobs,
            self.key.clone(),
            self.dev.clone(),
            7,
            apps.iter().map(|(n, s)| (n.to_string(), *s)).collect(),
        );
        let t = Instant::now();
        loop {
            self.timeout(t);
            if let Ok(Event::UninstallPlan { seq: 7, result, .. }) =
                self.rx.recv_timeout(Duration::from_millis(50))
            {
                return result;
            }
        }
    }

    fn uninstall(&self, user: u32, apps: &[&str], backup: Option<PathBuf>, cancel: Cancel) -> u64 {
        let id = axross_android_buddy::jobs::worker_id();
        appbatch::uninstall_many(
            &self.jobs,
            self.key.clone(),
            self.dev.clone(),
            id,
            self.identity(),
            user,
            apps.iter().map(|a| a.to_string()).collect(),
            backup,
            cancel,
        );
        id
    }

    fn uninstalls(&self) -> Vec<String> {
        self.f.phone(self.id).lock().unwrap().uninstalls.clone()
    }
}

const NOTES: &str = "org.example.notes";
const MAPS: &str = "org.example.maps";
const SYS: &str = "org.example.launcher";
const STUCK: &str = "org.example.stuck";
const WORK: &str = "org.example.work";

/// A phone with a mix: two user apps (one that user 10 has too), a system
/// app, one whose uninstall fails, one only user 10 has.
fn mixed(a: &TestSigner) -> Phone {
    let mut p = Phone::new("Pixel_9")
        .with_app(&[base(NOTES, 5, a)], &[0])
        .with_app(&[base(MAPS, 7, a)], &[0, 10])
        .with_app(&[base(SYS, 3, a)], &[0])
        .as_system(SYS)
        .with_app(&[base(STUCK, 2, a)], &[0])
        .with_app(&[base(WORK, 4, a)], &[10]);
    p.uninstall_fails.insert(STUCK.into());
    p
}

#[test]
fn the_question_reads_every_app_and_leaves_out_what_it_must() {
    let a = TestSigner::new("a");
    let t = setup("MULTIPLAN", mixed(&a));
    let plan = t
        .plan(&[
            (NOTES, false),
            (MAPS, false),
            (SYS, true),
            (STUCK, false),
            (WORK, false),
            ("org.example.gone", false),
        ])
        .unwrap();
    assert_eq!(plan.user, 0);
    let by = |n: &str| plan.apps.iter().find(|x| x.package == n).unwrap();
    assert_eq!(by(NOTES).version, "1.5 (5)");
    assert!(by(NOTES).others.is_empty() && !by(NOTES).system);
    assert_eq!(by(MAPS).others, vec![10], "user 10 keeps it");
    assert!(by(SYS).system);
    assert_eq!(
        by(WORK).problem.as_deref(),
        Some("not installed for user 0"),
        "only another user has it: nothing to uninstall for this one"
    );
    assert!(
        by("org.example.gone")
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("did not read")),
        "{:?}",
        by("org.example.gone")
    );
    // (the system app only when ticked)
    let names = |v: Vec<&appbatch::PlanApp>| -> Vec<String> {
        v.into_iter().map(|a| a.package.clone()).collect()
    };
    assert_eq!(names(plan.chosen(false)), vec![NOTES, MAPS, STUCK]);
    assert_eq!(names(plan.chosen(true)), vec![NOTES, MAPS, SYS, STUCK]);
    // (one current-user read for all of them, one dumpsys each)
    let p = t.f.phone(t.id);
    let p = p.lock().unwrap();
    assert_eq!(
        p.commands
            .iter()
            .filter(|c| c.contains("get-current-user"))
            .count(),
        1
    );
    drop(p);
    assert!(t.uninstalls().is_empty(), "a read uninstalls nothing");
    // a phone that does not say its current user: no question
    t.f.phone(t.id).lock().unwrap().no_current_user = true;
    let e = t.plan(&[(NOTES, false)]).unwrap_err();
    assert!(e.contains("did not say its current user"), "{e}");
}

#[test]
fn several_apps_are_backed_up_checked_and_uninstalled_one_failing() {
    let a = TestSigner::new("a");
    let t = setup("MULTIUN", mixed(&a));
    let into = t.dir.join("backups");
    let id = t.uninstall(0, &[NOTES, MAPS, STUCK], Some(into.clone()), Cancel::new());
    let seen = t.wait(id, |_, _| {});
    assert_eq!(
        t.uninstalls(),
        vec![format!("{NOTES} Some(0)"), format!("{MAPS} Some(0)")],
        "for user 0 only, the failing one not"
    );
    // the rows
    assert!(matches!(&seen.rows[0].1, RowState::Done(d) if d.contains("backed up")));
    assert!(matches!(&seen.rows[1].1, RowState::Done(_)));
    assert!(
        matches!(&seen.rows[2].1, RowState::Failed(e) if e.contains("DELETE_FAILED")),
        "{:?}",
        seen.rows[2]
    );
    // the summary, also the notice (an error: one failed)
    assert!(
        seen.summary
            .starts_with("2 of 3 uninstalled for user 0; 1 failed: org.example.stuck"),
        "{}",
        seen.summary
    );
    assert!(seen.summary.contains("backed up into"), "{}", seen.summary);
    assert_eq!(seen.result, Some(Err(seen.summary.clone())));
    // user 10 keeps maps; the system app and the rest untouched
    let p = t.f.phone(t.id);
    let p = p.lock().unwrap();
    assert_eq!(p.apps[MAPS].users, vec![10]);
    assert!(p.packages.iter().any(|x| x.name == SYS));
    // each backup made - and checked - before its app's uninstall
    for pkg in [NOTES, MAPS] {
        let pull = p
            .commands
            .iter()
            .position(|c| c.contains("sha256sum") && c.contains(pkg))
            .unwrap_or_else(|| panic!("{pkg}: no SHA-256 read"));
        let un = p
            .commands
            .iter()
            .position(|c| c.starts_with("pm uninstall") && c.contains(pkg))
            .unwrap();
        assert!(
            pull < un,
            "{pkg}: uninstalled before its backup was checked"
        );
    }
    drop(p);
    for (pkg, code) in [(NOTES, 5), (MAPS, 7), (STUCK, 2)] {
        let d = into.join(format!("{pkg}-{code}"));
        assert!(
            d.join("meta.json").is_file(),
            "{} has no backup",
            d.display()
        );
    }
}

#[test]
fn an_app_whose_backup_does_not_check_out_is_not_uninstalled() {
    let a = TestSigner::new("a");
    let t = setup("MULTIBAD", mixed(&a));
    // (the phone's SHA-256 of notes' APK lies: the copy can't be checked)
    {
        let p = t.f.phone(t.id);
        let mut p = p.lock().unwrap();
        let path = p.apps[NOTES].apks[0].clone().into_bytes();
        p.sha_lies.insert(path);
    }
    let id = t.uninstall(0, &[NOTES, MAPS], Some(t.dir.join("b")), Cancel::new());
    let seen = t.wait(id, |_, _| {});
    assert_eq!(t.uninstalls(), vec![format!("{MAPS} Some(0)")]);
    assert!(
        matches!(&seen.rows[0].1, RowState::Failed(e) if e.contains("the backup failed") && e.contains("not uninstalled")),
        "{:?}",
        seen.rows[0]
    );
    assert!(
        seen.summary.starts_with("1 of 2 uninstalled"),
        "{}",
        seen.summary
    );
    assert!(
        !t.dir.join("b").join(format!("{NOTES}-5")).exists(),
        "a failed backup's folder is left"
    );
}

#[test]
fn stop_ends_before_the_next_app() {
    let a = TestSigner::new("a");
    let mut phone = Phone::new("Pixel_9");
    let apps = [
        "org.example.a",
        "org.example.b",
        "org.example.c",
        "org.example.d",
    ];
    for n in apps {
        phone = phone.with_app(&[base(n, 1, &a)], &[0]);
    }
    phone.uninstall_delay_ms = 300;
    let t = setup("MULTISTOP", phone);
    let cancel = Cancel::new();
    let id = t.uninstall(0, &apps, None, cancel.clone());
    let seen = t.wait(id, |k, st| {
        // (stopped while the first one is at work)
        if k == 0 && matches!(st, RowState::Running(_)) {
            cancel.cancel();
        }
    });
    assert_eq!(
        t.uninstalls(),
        vec!["org.example.a Some(0)".to_owned()],
        "the one at work finished, none after it started"
    );
    for (n, st) in &seen.rows[1..] {
        assert_eq!(
            *st,
            RowState::Skipped("cancelled: not uninstalled".into()),
            "{n}"
        );
    }
    assert!(
        seen.summary
            .starts_with("1 of 4 uninstalled for user 0; 3 not done (cancelled)"),
        "{}",
        seen.summary
    );
}

#[test]
fn another_phone_answers_nothing() {
    let a = TestSigner::new("a");
    let t = setup("MULTIID", mixed(&a));
    let mut other = t.identity();
    other.boot_id = "another-boot".into();
    let id = axross_android_buddy::jobs::worker_id();
    appbatch::uninstall_many(
        &t.jobs,
        t.key.clone(),
        t.dev.clone(),
        id,
        other,
        0,
        vec![NOTES.into()],
        None,
        Cancel::new(),
    );
    let seen = t.wait(id, |_, _| {});
    assert!(t.uninstalls().is_empty());
    assert!(
        seen.summary.contains("nothing was uninstalled"),
        "{}",
        seen.summary
    );
}

#[test]
fn several_apks_install_as_one_job_each_app_on_its_own() {
    let (a, b) = (TestSigner::new("a"), TestSigner::new("b"));
    let t = setup(
        "MULTIIN",
        Phone::new("Pixel_9").with_app(&[base(NOTES, 5, &a)], &[0]),
    );
    let split = |pkg: &str, s: Option<&str>| {
        apk(
            &FakeManifest {
                package: pkg.into(),
                version_code: 3,
                version_name: "1.3".into(),
                split: s.map(str::to_owned),
                ..Default::default()
            },
            &a,
            2000,
        )
    };
    // a new app; one installed already (another signer: held); a base and
    // its split given loose; another split set in a folder; a broken APK;
    // a file that is no APK
    let fresh = t.file("fresh.apk", &base("org.example.fresh", 1, &a));
    let notes = t.file("notes.apk", &base(NOTES, 6, &b));
    let sbase = t.file("game.apk", &split("org.example.game", None));
    let ssplit = t.file("game-de.apk", &split("org.example.game", Some("config.de")));
    t.file("splitset/base.apk", &split("org.example.cam", None));
    t.file(
        "splitset/split_config.xxhdpi.apk",
        &split("org.example.cam", Some("config.xxhdpi")),
    );
    let broken = t.file("broken.apk", b"not an apk at all");
    let text = t.file("readme.txt", b"hello");
    let id = axross_android_buddy::jobs::worker_id();
    appbatch::install_many(
        &t.jobs,
        t.key.clone(),
        t.dev.clone(),
        id,
        ApkSource::Pc(vec![
            fresh,
            notes,
            ssplit,
            t.dir.join("splitset"),
            sbase,
            broken,
            text,
        ]),
        InstallOptions::default(),
        None,
        Cancel::new(),
    );
    let seen = t.wait(id, |_, _| {});
    let names: Vec<&str> = seen.rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "fresh.apk",
            "notes.apk",
            // (base first, whichever was given first)
            "game.apk (+1 split APK(s))",
            "splitset",
            "broken.apk",
            "readme.txt"
        ]
    );
    let st: Vec<&RowState> = seen.rows.iter().map(|r| &r.1).collect();
    assert_eq!(*st[0], RowState::Done("installed".into()));
    assert_eq!(*st[1], RowState::Asked, "installed already: its question");
    assert_eq!(*st[2], RowState::Done("installed".into()));
    assert_eq!(*st[3], RowState::Done("installed".into()));
    assert!(
        matches!(st[4], RowState::Failed(e) if e.contains("not an APK")),
        "{:?}",
        st[4]
    );
    assert_eq!(
        *st[5],
        RowState::Skipped("neither an APK nor a folder".into())
    );
    // the held one, asked about as one install's is - nothing uninstalled
    assert_eq!(seen.held.len(), 1);
    assert_eq!(seen.held[0].package(), NOTES);
    assert!(t.uninstalls().is_empty());
    let p = t.f.phone(t.id);
    let p = p.lock().unwrap();
    for pkg in ["org.example.fresh", "org.example.game", "org.example.cam"] {
        assert!(p.apps.contains_key(pkg), "{pkg} not installed");
    }
    assert_eq!(
        p.apps["org.example.game"].apks.len(),
        2,
        "base and split in one session"
    );
    assert_eq!(
        p.apps["org.example.cam"].apks.len(),
        2,
        "the folder's split set"
    );
    drop(p);
    assert!(
        seen.summary.starts_with(
            "3 of 6 installed; 1 installed already - each is asked about: org.example.notes; 1 failed: broken.apk"
        ),
        "{}",
        seen.summary
    );
    assert!(
        seen.summary.contains("1 not installed: readme.txt"),
        "{}",
        seen.summary
    );
}

#[test]
fn one_apk_installs_as_before_without_rows() {
    let a = TestSigner::new("a");
    let t = setup("MULTIONE", Phone::new("Pixel_9"));
    let one = t.file("one.apk", &base("org.example.one", 1, &a));
    let id = axross_android_buddy::jobs::worker_id();
    appbatch::install_many(
        &t.jobs,
        t.key.clone(),
        t.dev.clone(),
        id,
        ApkSource::Pc(vec![one]),
        InstallOptions::default(),
        None,
        Cancel::new(),
    );
    let seen = t.wait(id, |_, _| {});
    assert!(seen.rows.is_empty(), "rows for one app");
    assert_eq!(seen.result, Some(Ok("installed".into())));
}

#[test]
fn apks_are_grouped_by_their_manifests_and_strictly_by_name_otherwise() {
    use ops::group_apks;
    let n = |v: &[&str]| -> Vec<Vec<u8>> { v.iter().map(|x| x.as_bytes().to_vec()).collect() };
    let m = |pkg: &str, base: bool| Some((pkg.to_owned(), base));
    // read: by package, base first; a split without its base alone
    let g = group_apks(
        &n(&["de.apk", "a.apk", "b.apk", "c-split.apk"]),
        &[
            m("x.a", false),
            m("x.a", true),
            m("x.b", true),
            m("x.c", false),
        ],
    );
    assert_eq!(g.groups, vec![vec![1, 0], vec![2], vec![3]]);
    assert!(g.refused.is_empty());
    assert_eq!(g.by_name, 0);
    // two versions of one app, each with its split: refused as a whole,
    // never broken up (review 0.2.2 final, N-7); the other app goes on
    let g = group_apks(
        &n(&["v5.apk", "v5-de.apk", "v6.apk", "v6-de.apk", "other.apk"]),
        &[
            m("x.a", true),
            m("x.a", false),
            m("x.a", true),
            m("x.a", false),
            m("x.o", true),
        ],
    );
    assert_eq!(g.groups, vec![vec![4]]);
    assert_eq!(g.refused.len(), 1);
    assert_eq!(g.refused[0].0, vec![0, 1, 2, 3]);
    assert!(
        g.refused[0].1.starts_with(
            "2 versions of x.a given together (v5.apk, v5-de.apk, v6.apk, v6-de.apk): pick one"
        ),
        "{}",
        g.refused[0].1
    );
    // not read: one plain name and splits are one app
    let g = group_apks(
        &n(&["split_de.apk", "app.apk", "config.xxhdpi.apk"]),
        &[None, None, None],
    );
    assert_eq!(g.groups, vec![vec![1, 2, 0]]);
    assert_eq!(g.by_name, 3);
    // not read: names that look like a split set never merge two apps -
    // base.apk twice, from two folders, and another app (review N-4)
    let g = group_apks(
        &n(&["base.apk", "maps.apk", "base.apk"]),
        &[None, None, None],
    );
    assert_eq!(g.groups, vec![vec![0], vec![1], vec![2]]);
    let g = group_apks(
        &n(&["base.apk", "other.apk", "split_de.apk"]),
        &[None, None, None],
    );
    assert_eq!(g.groups, vec![vec![0], vec![1], vec![2]]);
    assert_eq!(g.by_name, 0);
}

/// Review 0.2.2 final, N-4: the review's own case - unreadable APKs on
/// the phone named base.apk in two folders, and maps.apk - each alone.
#[test]
fn split_like_names_never_merge_unrelated_apps() {
    let t = setup("MULTIN4", Phone::new("Pixel_9"));
    let u = ops::units(
        &t.dev,
        &ApkSource::Phone {
            paths: vec![
                b"/sdcard/Download/base.apk".to_vec(),
                b"/sdcard/Download/maps.apk".to_vec(),
                b"/sdcard/Other/base.apk".to_vec(),
            ],
            from: None,
        },
        &Cancel::new(),
    );
    assert_eq!(u.apps.len(), 3, "{:?}", u.apps);
    assert!(u.apps.iter().all(|a| a.count() == 1));
}

/// Review 0.2.2 final, N-2: a folder that holds two apps' APKs installs
/// each app on its own (as 0.2.1 did) - and the fake refuses a session
/// that mixes apps, as pm does, so this can't pass unseen again.
#[test]
fn a_folder_of_two_apps_installs_each_on_its_own() {
    let a = TestSigner::new("a");
    let t = setup("MULTIN2", Phone::new("Pixel_9"));
    t.file("two/one.apk", &base("org.example.one", 1, &a));
    t.file("two/two.apk", &base("org.example.two", 1, &a));
    let id = axross_android_buddy::jobs::worker_id();
    appbatch::install_many(
        &t.jobs,
        t.key.clone(),
        t.dev.clone(),
        id,
        ApkSource::Pc(vec![t.dir.join("two")]),
        InstallOptions::default(),
        None,
        Cancel::new(),
    );
    let seen = t.wait(id, |_, _| {});
    assert_eq!(seen.result, Some(Ok("installed".into())), "{seen:?}");
    let p = t.f.phone(t.id);
    let p = p.lock().unwrap();
    assert!(p.apps.contains_key("org.example.one"));
    assert!(p.apps.contains_key("org.example.two"));
    drop(p);
    // the fake itself: one session for two apps is refused
    let sid = {
        let p = t.f.phone(t.id);
        let mut p = p.lock().unwrap();
        p.install_now(vec![
            base("org.example.three", 1, &a),
            base("org.example.four", 1, &a),
        ])
    };
    assert!(
        sid.as_ref()
            .is_err_and(|e| e.contains("INSTALL_FAILED_INVALID_APK")),
        "{sid:?}"
    );
}

#[test]
fn a_phones_apks_are_read_in_place_to_group_them() {
    let a = TestSigner::new("a");
    let split = |pkg: &str, s: &str| {
        apk(
            &FakeManifest {
                package: pkg.into(),
                version_code: 3,
                version_name: "1.3".into(),
                split: Some(s.into()),
                ..Default::default()
            },
            &a,
            500,
        )
    };
    let mut phone = Phone::new("Pixel_9");
    // names that say nothing: the manifests do
    for (name, data) in [
        ("first.apk", base("org.example.game", 3, &a)),
        ("second.apk", split("org.example.game", "config.de")),
        ("third.apk", base("org.example.cam", 3, &a)),
        // (two that do not read, named as one app)
        ("base.apk", b"PK\x03\x04 nothing".to_vec()),
        ("split_x.apk", b"PK\x03\x04 nothing".to_vec()),
    ] {
        phone.files.insert(
            format!("/sdcard/Download/{name}").into_bytes(),
            buddy_fake::Node::file(&data),
        );
    }
    let t = setup("MULTIPHONE", phone);
    let src = |names: &[&str]| ApkSource::Phone {
        paths: names
            .iter()
            .map(|n| format!("/sdcard/Download/{n}").into_bytes())
            .collect(),
        from: None,
    };
    let u = ops::units(
        &t.dev,
        &src(&[
            "second.apk",
            "third.apk",
            "first.apk",
            "split_x.apk",
            "base.apk",
            "Splits",
        ]),
        &Cancel::new(),
    );
    let names: Vec<Vec<String>> = u.apps.iter().map(ApkSource::names).collect();
    assert_eq!(
        names,
        vec![
            vec!["first.apk".to_owned(), "second.apk".to_owned()],
            vec!["third.apk".to_owned()],
            vec!["base.apk".to_owned(), "split_x.apk".to_owned()],
            vec!["Splits".to_owned()],
        ]
    );
    assert_eq!(
        u.note.as_deref(),
        Some("2 APK(s) grouped by their file names: their manifests did not read")
    );
    // installed as grouped: the game's base and split in one session
    let id = axross_android_buddy::jobs::worker_id();
    appbatch::install_many(
        &t.jobs,
        t.key.clone(),
        t.dev.clone(),
        id,
        src(&["second.apk", "third.apk", "first.apk"]),
        InstallOptions::default(),
        None,
        Cancel::new(),
    );
    let seen = t.wait(id, |_, _| {});
    assert!(
        seen.summary.starts_with("2 of 2 installed"),
        "{}",
        seen.summary
    );
    assert_eq!(
        t.f.phone(t.id).lock().unwrap().apps["org.example.game"]
            .apks
            .len(),
        2
    );
    // more than the cap: by their names, said
    let many: Vec<String> = (0..=ops::MAX_PHONE_READS)
        .map(|i| format!("a{i}.apk"))
        .collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    let u = ops::units(&t.dev, &src(&refs), &Cancel::new());
    assert_eq!(u.apps.len(), ops::MAX_PHONE_READS + 1, "each alone");
}
