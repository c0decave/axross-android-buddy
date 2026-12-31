//! Several apps at once: an install of several APKs (single APKs, a base
//! and its splits, folders of split sets) and an uninstall of several
//! apps. Each is one job on a worker; its rows and their progress show in
//! the Apps tab, Cancel stops it before the next app, and a summary says
//! what was done, what failed and what was skipped.
//!
//! An install of several still goes through the check of an installed app
//! (crate::install_check): the held ones are asked about one after
//! another, as one install's are. An uninstall of several is asked about
//! once, every app named (ui::apps::uninstall_many_question); the worker
//! checks the phone's identity first, backs each app's APKs up (verified
//! against the phone's SHA-256) before its uninstall when asked, and an
//! app whose backup fails is not uninstalled.

use std::path::{Path, PathBuf};

use buddy_adb::{AdbError, Cancel};
use buddy_device::Device;
use buddy_device::identity::{self, Identity};
use buddy_device::packages;

use crate::jobs::{DeviceKey, Event, Jobs, Pane};
use crate::ops::{self, ApkSource, Check};

/// Where one app of a batch stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowState {
    Waiting,
    /// At work: what it does now.
    Running(&'static str),
    /// Done: what was done.
    Done(String),
    /// Held: its app is installed already - its own question asks.
    Asked,
    Failed(String),
    /// Failed because the connection to the phone was lost (typed: the
    /// words about reconnecting are for this).
    LinkLost(String),
    /// Not done (cancelled, or left out): why.
    Skipped(String),
}

impl RowState {
    /// Still to come or at work.
    pub fn open(&self) -> bool {
        matches!(self, RowState::Waiting | RowState::Running(_))
    }
}

/// A batch's events (Event::AppsBatch).
#[derive(Clone, Debug)]
pub enum BatchEv {
    /// Its rows: one per app.
    Rows(Vec<String>),
    Row(usize, RowState),
    /// The end, and its summary (the phone's notice says it too).
    Done(String),
}

/// One app of an uninstall of several, as read for its question.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanApp {
    pub package: String,
    /// "1.5 (5)", or "unknown".
    pub version: String,
    pub system: bool,
    /// The other users or profiles that have it: they keep it.
    pub others: Vec<u32>,
    /// Why it is left out: its details did not read, or it is not
    /// installed for the current user.
    pub problem: Option<String>,
}

/// What an uninstall of several apps is asked about.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UninstallPlan {
    /// The phone's current user: every uninstall is for it only.
    pub user: u32,
    pub apps: Vec<PlanApp>,
}

impl UninstallPlan {
    /// The apps that can be uninstalled: none left out, the system apps
    /// only when `system`.
    pub fn chosen(&self, system: bool) -> Vec<&PlanApp> {
        self.apps
            .iter()
            .filter(|a| a.problem.is_none() && (system || !a.system))
            .collect()
    }
}

/// The selected apps read for the question (`apps`: each package and
/// whether the app list says it is a system app): the phone's current
/// user once, then each app's details. A phone that does not say its
/// current user gets no question (review 2, N-L11).
pub fn uninstall_plan(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    seq: u64,
    apps: Vec<(String, bool)>,
) {
    jobs.spawn("uninstall-plan", move |jobs| {
        let result = read_plan(&dev, &apps);
        jobs.send(Event::UninstallPlan { key, seq, result }, None);
    });
}

// gui-worker: uninstall_plan's
fn read_plan(dev: &Device, apps: &[(String, bool)]) -> Result<UninstallPlan, String> {
    let user = packages::current_user(dev).map_err(|_| {
        "The phone did not say its current user: nothing is uninstalled.".to_owned()
    })?;
    let mut plan = UninstallPlan {
        user,
        apps: Vec::new(),
    };
    // (who has each app: from `pm list users` and `pm list packages
    // --user`, never from dumpsys's text - a version name can imitate it;
    // review 0.2.2 L-2, final N-6)
    let users = match packages::users(dev) {
        Ok(u) => u,
        Err(e) if e.is_connection() => return Err(e.to_string()),
        Err(_) => Vec::new(),
    };
    for (package, system) in apps {
        let mut a = PlanApp {
            package: package.clone(),
            version: "unknown".into(),
            system: *system,
            ..Default::default()
        };
        match packages::details_as(dev, package, Some(user)) {
            Ok(d) => {
                a.version = match (d.version_name.is_empty(), d.version_code) {
                    (false, Some(c)) => format!("{} ({c})", d.version_name),
                    (false, None) => d.version_name.clone(),
                    (true, Some(c)) => format!("({c})"),
                    (true, None) => "unknown".into(),
                };
                // (this user first: an app it does not have is left out)
                let mut has: Vec<u32> = Vec::new();
                for u in std::iter::once(user).chain(users.iter().copied().filter(|u| *u != user)) {
                    match packages::installed_for(dev, package, u) {
                        Ok(true) => has.push(u),
                        Ok(false) => {}
                        Err(e) if e.is_connection() => return Err(e.to_string()),
                        Err(_) => {}
                    }
                    if u == user && !has.contains(&user) {
                        break;
                    }
                }
                if !has.contains(&user) {
                    a.problem = Some(format!("not installed for user {user}"));
                }
                a.others = has.into_iter().filter(|u| *u != user).collect();
            }
            Err(e) if e.is_connection() || e == AdbError::Cancelled => return Err(e.to_string()),
            Err(e) => a.problem = Some(format!("its details did not read ({e})")),
        }
        plan.apps.push(a);
    }
    Ok(plan)
}

fn row(jobs: &Jobs, key: &DeviceKey, id: u64, i: usize, st: RowState) {
    jobs.send(
        Event::AppsBatch {
            key: key.clone(),
            id,
            ev: BatchEv::Row(i, st),
        },
        None,
    );
}

fn rows(jobs: &Jobs, key: &DeviceKey, id: u64, names: Vec<String>) {
    jobs.send(
        Event::AppsBatch {
            key: key.clone(),
            id,
            ev: BatchEv::Rows(names),
        },
        None,
    );
}

/// The batch's end: its summary to its rows and to the phone's notice (the
/// app list read again).
fn finish(jobs: &Jobs, key: DeviceKey, id: u64, what: String, result: Result<String, String>) {
    let text = match &result {
        Ok(t) | Err(t) => t.clone(),
    };
    jobs.send(
        Event::AppsBatch {
            key: key.clone(),
            id,
            ev: BatchEv::Done(text),
        },
        None,
    );
    ops::done(jobs, key, Pane::Apps, what, result);
}

/// The phone is gone (no server, the connection broken): nothing more is
/// tried on it.
fn gone(e: &AdbError) -> bool {
    matches!(e, AdbError::NoServer(_) | AdbError::Io(_))
}

/// An uninstall of several apps for `user` (asked first, the phone's
/// `identity` read then): each app's APKs backed up into `backup` first
/// when given (an app whose backup fails is not uninstalled), one app
/// after another; `cancel` stops it before the next app.
#[allow(clippy::too_many_arguments)]
pub fn uninstall_many(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    id: u64,
    identity: Identity,
    user: u32,
    apps: Vec<String>,
    backup: Option<PathBuf>,
    cancel: Cancel,
) {
    jobs.spawn("uninstall-many", move |jobs| {
        rows(jobs, &key, id, apps.clone());
        let (what, result) = run_uninstalls(
            jobs,
            &key,
            &dev,
            id,
            &identity,
            user,
            &apps,
            backup.as_deref(),
            &cancel,
            &|_| {},
        );
        finish(jobs, key, id, what, result);
    });
}

#[allow(clippy::too_many_arguments)]
// gui-worker: uninstall_many's
fn run_uninstalls(
    jobs: &Jobs,
    key: &DeviceKey,
    dev: &Device,
    id: u64,
    identity: &Identity,
    user: u32,
    apps: &[String],
    backup: Option<&Path>,
    cancel: &Cancel,
    // (the tests: a Stop right after an app's backup ended)
    after_backup: &dyn Fn(usize),
) -> (String, Result<String, String>) {
    let what = match apps {
        [one] => format!("Uninstall {one}"),
        v => format!("Uninstall {} apps", v.len()),
    };
    if let Err(e) = identity::verify(dev, identity) {
        for i in 0..apps.len() {
            row(jobs, key, id, i, RowState::Skipped("not done".into()));
        }
        return (what, Err(format!("{e}: nothing was uninstalled")));
    }
    let mut done: Vec<&str> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut skipped: Vec<&str> = Vec::new();
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut stop: Option<String> = None;
    for (i, pkg) in apps.iter().enumerate() {
        if let Some(why) = &stop {
            row(jobs, key, id, i, RowState::Skipped(why.clone()));
            skipped.push(pkg);
            continue;
        }
        if cancel.is_cancelled() {
            stop = Some("cancelled: not uninstalled".into());
            row(
                jobs,
                key,
                id,
                i,
                RowState::Skipped("cancelled: not uninstalled".into()),
            );
            skipped.push(pkg);
            continue;
        }
        if let Some(into) = backup {
            row(jobs, key, id, i, RowState::Running("backing up"));
            match packages::backup(dev, pkg, into, cancel, &mut |_| {}) {
                Ok(dir) => {
                    folders.push(dir);
                    after_backup(i);
                }
                Err(AdbError::Cancelled) => {
                    stop = Some("cancelled: not uninstalled".into());
                    row(
                        jobs,
                        key,
                        id,
                        i,
                        RowState::Skipped("cancelled: not uninstalled".into()),
                    );
                    skipped.push(pkg);
                    continue;
                }
                Err(e) => {
                    let why = format!("the backup failed ({e}): not uninstalled");
                    if gone(&e) {
                        stop = Some("not uninstalled: the phone is gone".into());
                    }
                    row(jobs, key, id, i, RowState::Failed(why.clone()));
                    failed.push(format!("{pkg} ({why})"));
                    continue;
                }
            }
        }
        // (Stop while the backup ran, its end just after: not uninstalled -
        // its backup is kept; review 0.2.2 final, N-5)
        if cancel.is_cancelled() {
            stop = Some("cancelled: not uninstalled".into());
            row(
                jobs,
                key,
                id,
                i,
                RowState::Skipped("cancelled: not uninstalled (its backup is kept)".into()),
            );
            skipped.push(pkg);
            continue;
        }
        row(jobs, key, id, i, RowState::Running("uninstalling"));
        match packages::uninstall(dev, pkg, user) {
            Ok(()) => {
                let t = if backup.is_some() {
                    format!("uninstalled for user {user}, its APKs backed up")
                } else {
                    format!("uninstalled for user {user}")
                };
                row(jobs, key, id, i, RowState::Done(t));
                done.push(pkg);
            }
            Err(e) => {
                if gone(&e) {
                    stop = Some("not uninstalled: the phone is gone".into());
                }
                row(jobs, key, id, i, RowState::Failed(e.to_string()));
                failed.push(format!("{pkg} ({e})"));
            }
        }
    }
    let mut t = format!(
        "{} of {} uninstalled for user {user}",
        done.len(),
        apps.len()
    );
    if !failed.is_empty() {
        t.push_str(&format!("; {} failed: {}", failed.len(), failed.join(", ")));
    }
    if !skipped.is_empty() {
        t.push_str(&format!(
            "; {} not done{}: {}",
            skipped.len(),
            if cancel.is_cancelled() {
                " (cancelled)"
            } else {
                ""
            },
            skipped.join(", ")
        ));
    }
    if let Some(parent) = folders.first().and_then(|d| d.parent()) {
        t.push_str(&format!(
            "; the APKs of {} backed up into {}",
            folders.len(),
            parent.display()
        ));
    }
    t.push('.');
    (
        what,
        if failed.is_empty() && skipped.is_empty() {
            Ok(t)
        } else {
            Err(t)
        },
    )
}

/// An install of several things (APKs, a base and its splits, folders of
/// one app's APKs) as one job: each app on its own, checked against the
/// installed app first (a held one asked about after), one after another;
/// `cancel` stops it before the next app. `identity`: the phone asked
/// about (an install that may downgrade), checked first.
#[allow(clippy::too_many_arguments)]
pub fn install_many(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    id: u64,
    src: ApkSource,
    opts: packages::InstallOptions,
    identity: Option<Identity>,
    cancel: Cancel,
) {
    jobs.spawn("install-many", move |jobs| {
        let (what, result) =
            run_installs(jobs, &key, &dev, id, &src, opts, identity.as_ref(), &cancel);
        finish(jobs, key, id, what, result);
    });
}

#[allow(clippy::too_many_arguments)]
// gui-worker: install_many's
fn run_installs(
    jobs: &Jobs,
    key: &DeviceKey,
    dev: &Device,
    id: u64,
    src: &ApkSource,
    opts: packages::InstallOptions,
    identity: Option<&Identity>,
    cancel: &Cancel,
) -> (String, Result<String, String>) {
    if let Some(i) = identity
        && let Err(e) = identity::verify(dev, i)
    {
        return ("Install".into(), Err(format!("{e}: nothing was installed")));
    }
    let units = ops::units(dev, src, cancel);
    // one app: as one install always was (its words, no rows)
    if let ([one], []) = (units.apps.as_slice(), units.left.as_slice()) {
        let what = match one.names().as_slice() {
            [n] => format!("Install {n}"),
            v => format!("Install {} APKs", v.len()),
        };
        // (its APKs grouped already: not read again)
        let mut check = Check::on(opts);
        let r = ops::install_one(dev, one, opts, &mut check);
        return (what, ops::held_words(jobs, key, dev, check, r));
    }
    let mut names: Vec<String> = units.apps.iter().map(ApkSource::label).collect();
    names.extend(units.left.iter().map(|(n, _)| n.clone()));
    let all = names.len();
    rows(jobs, key, id, names.clone());
    let what = format!("Install {all} apps");
    let mut skipped: Vec<String> = Vec::new();
    for (k, (n, why)) in units.left.iter().enumerate() {
        row(
            jobs,
            key,
            id,
            units.apps.len() + k,
            RowState::Skipped(why.clone()),
        );
        skipped.push(format!("{n} ({why})"));
    }
    let mut check = Check::on(opts);
    let mut installed: Vec<&str> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut stop: Option<String> = None;
    for (i, unit) in units.apps.iter().enumerate() {
        let name = names[i].as_str();
        if stop.is_none() && cancel.is_cancelled() {
            stop = Some("cancelled: not installed".into());
        }
        if let Some(why) = &stop {
            row(jobs, key, id, i, RowState::Skipped(why.clone()));
            skipped.push(format!("{name} ({why})"));
            continue;
        }
        row(jobs, key, id, i, RowState::Running("installing"));
        let held = check.held.len();
        match ops::install_one(dev, unit, opts, &mut check) {
            Ok(()) if check.held.len() > held => row(jobs, key, id, i, RowState::Asked),
            Ok(()) => {
                row(jobs, key, id, i, RowState::Done("installed".into()));
                installed.push(name);
            }
            Err(e) => {
                if e == AdbError::Cancelled {
                    stop = Some("cancelled: not installed".into());
                } else if gone(&e) {
                    stop = Some("not installed: the phone is gone".into());
                }
                row(jobs, key, id, i, RowState::Failed(e.to_string()));
                failed.push(format!("{name} ({e})"));
            }
        }
    }
    let asked = ops::send_held(jobs, key, dev, &mut check);
    let mut t = format!("{} of {all} installed", installed.len());
    if let Some(n) = &units.note {
        t.push_str(&format!(" ({n})"));
    }
    if !asked.is_empty() {
        t.push_str(&format!(
            "; {} installed already - each is asked about: {}",
            asked.len(),
            asked.join(", ")
        ));
    }
    if !failed.is_empty() {
        t.push_str(&format!("; {} failed: {}", failed.len(), failed.join(", ")));
    }
    if !skipped.is_empty() {
        t.push_str(&format!(
            "; {} not installed: {}",
            skipped.len(),
            skipped.join(", ")
        ));
    }
    t.push('.');
    (
        what,
        if failed.is_empty() && skipped.is_empty() {
            Ok(t)
        } else {
            Err(t)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use buddy_adb::{Adb, Ctl, Server, Transport};
    use buddy_fake::apk::base;
    use buddy_fake::zipw::TestSigner;
    use buddy_fake::{FakeServer, Phone};
    use std::time::Duration;

    /// Review 0.2.2 final, N-5: Stop pressed while an app's backup ran,
    /// the backup ending just after - the app is not uninstalled, its
    /// backup kept, and nothing after it starts.
    #[test]
    fn stop_right_after_a_backup_leaves_the_app_installed() {
        let a = TestSigner::new("a");
        let f = FakeServer::start();
        let id = f.add_phone(
            "N5",
            Phone::new("Pixel_9")
                .with_app(&[base("org.example.one", 1, &a)], &[0])
                .with_app(&[base("org.example.two", 1, &a)], &[0]),
        );
        let dev = Device::open(
            &Adb::new(Server::new(f.addr).unwrap()),
            &Transport {
                serial: "N5".into(),
                transport_id: Some(id),
            },
            &Ctl::timeout(Duration::from_secs(20)),
        )
        .unwrap();
        let ctx = egui::Context::default();
        let (jobs, _rx) = Jobs::new(&ctx);
        let key = DeviceKey {
            serial: "N5".into(),
            transport_id: Some(id),
        };
        let dir = buddy_fake::scratch::shared(format!("buddy-n5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let identity = identity::read(&dev).unwrap();
        let cancel = Cancel::new();
        let apps = vec!["org.example.one".to_owned(), "org.example.two".to_owned()];
        let (_, r) = run_uninstalls(
            &jobs,
            &key,
            &dev,
            1,
            &identity,
            0,
            &apps,
            Some(&dir),
            &cancel,
            &|_| cancel.cancel(),
        );
        let t = r.unwrap_err();
        assert!(f.phone(id).lock().unwrap().uninstalls.is_empty(), "{t}");
        assert!(
            t.starts_with("0 of 2 uninstalled for user 0; 2 not done (cancelled)"),
            "{t}"
        );
        assert!(
            dir.join("org.example.one-1").join("meta.json").is_file(),
            "the backup kept"
        );
        assert!(
            !dir.join("org.example.two-1").exists(),
            "the next app started"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
