//! Actions on several phones at once (0.2.0): an install, files pushed to
//! one folder, a screenshot, a restart - one job per phone, each with its
//! own progress and result, never one phone's failure another's. Every
//! function here runs on a worker (noted `gui-worker`).
//!
//! - The phones are the ones checked in the device list, each by its key
//!   (serial and transport: twins are two, and act only under the twin
//!   rules - nothing that loses data on a phone whose serial another one
//!   has; a restart is no such thing, and is checked by its transport).
//! - What loses data or interrupts (a restart, a push that overwrites) is
//!   asked once, the question naming every phone with its identity; each
//!   job checks its phone's identity again before it acts.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Ctl, RebootTarget};
use buddy_device::Device;
use buddy_device::files::{Conflict, Progress};
use buddy_device::identity::{self, Identity};
use buddy_device::{info, packages};

use crate::fileops::{Dest, FileJob, Srcs};
use crate::jobs::{DeviceKey, Event, Jobs};

/// What runs on each phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MultiAct {
    /// APKs of this computer (one app's base and splits, or apps one by
    /// one), installed as the Apps tab does ("replace" on).
    Install(Vec<PathBuf>),
    /// Files and folders of this computer into the folder `dest` of each.
    Push {
        srcs: Vec<PathBuf>,
        dest: Vec<u8>,
        conflict: Conflict,
    },
    /// A screenshot of each, saved as PNG into this computer's folder.
    Screenshot(PathBuf),
    /// Each restarted (asked once).
    Reboot(RebootTarget),
}

impl MultiAct {
    /// Whether it is asked first, once for all the phones.
    pub fn gated(&self) -> bool {
        match self {
            MultiAct::Reboot(_) => true,
            MultiAct::Push { conflict, .. } => *conflict == Conflict::Overwrite,
            MultiAct::Install(_) | MultiAct::Screenshot(_) => false,
        }
    }

    /// Whether it may lose data (refused on a phone whose serial another
    /// one has: the twin rules, SPEC 2.2).
    pub fn loses_data(&self) -> bool {
        matches!(
            self,
            MultiAct::Push {
                conflict: Conflict::Overwrite,
                ..
            }
        )
    }

    /// One line: "Install 2 APK(s)", "Push 3 item(s) → /sdcard/Download".
    pub fn label(&self) -> String {
        match self {
            MultiAct::Install(v) => format!("Install {} APK(s)", v.len()),
            MultiAct::Push { srcs, dest, .. } => format!(
                "Push {} item(s) → {}",
                srcs.len(),
                buddy_adb::text::show_bytes(dest, 80)
            ),
            MultiAct::Screenshot(_) => "Screenshot".into(),
            MultiAct::Reboot(t) => t.label().to_owned(),
        }
    }
}

/// What a phone's job tells the window.
#[derive(Clone, Debug)]
pub enum MultiEv {
    Progress(Progress),
    Done(Result<String, String>),
}

fn send(jobs: &Jobs, run: u64, key: &DeviceKey, ev: MultiEv, cancel: Option<&Cancel>) {
    jobs.send(
        Event::Multi {
            run,
            key: key.clone(),
            ev,
        },
        cancel,
    );
}

/// Runs `act` on one phone as a job of its own (`identity`: the phone as
/// asked about - checked again first; None for what is not asked).
#[allow(clippy::too_many_arguments)]
pub fn start(
    jobs: &Jobs,
    run: u64,
    key: DeviceKey,
    dev: Device,
    identity: Option<Identity>,
    act: MultiAct,
    cancel: Cancel,
) {
    jobs.spawn("multi", move |jobs| {
        let r = one(jobs, run, &key, &dev, identity.as_ref(), &act, &cancel);
        match &r {
            Ok(_) => log::debug!(
                "several phones: {} done",
                crate::logfile::serial(&key.serial)
            ),
            Err(e) => {
                log::warn!(
                    "several phones: {} failed",
                    crate::logfile::serial(&key.serial)
                );
                log::trace!("several phones: {e}");
            }
        }
        send(jobs, run, &key, MultiEv::Done(r), None);
    });
}

// gui-worker: one phone's part of a multi-phone action (start's)
fn one(
    jobs: &Jobs,
    run: u64,
    key: &DeviceKey,
    dev: &Device,
    identity: Option<&Identity>,
    act: &MultiAct,
    cancel: &Cancel,
) -> Result<String, String> {
    // (asked first: still the phone that was asked about)
    if act.gated() {
        let Some(i) = identity else {
            return Err("not asked first: nothing was done".into());
        };
        // (a restart loses no data: a twin is checked by its transport;
        // anything else by the full check - a second phone with the serial
        // stops it)
        let r = if matches!(act, MultiAct::Reboot(_)) {
            identity::verify_by_transport(dev, i)
        } else {
            identity::verify(dev, i)
        };
        r.map_err(|e| e.to_string())?;
    }
    if cancel.is_cancelled() {
        return Err("cancelled".into());
    }
    match act {
        MultiAct::Install(apks) => {
            let opts = packages::InstallOptions {
                replace: true,
                downgrade: false,
                grant: false,
            };
            crate::ops::install_checked(
                jobs,
                key,
                dev,
                &crate::ops::ApkSource::Pc(apks.clone()),
                opts,
            )
        }
        MultiAct::Push {
            srcs,
            dest,
            conflict,
        } => {
            let job = FileJob {
                srcs: Srcs::Pc(srcs.clone()),
                dest: Dest::Phone(dest.clone()),
                moving: false,
                conflict: *conflict,
            };
            let mut last = Instant::now() - Duration::from_secs(1);
            let mut report = buddy_device::files::Report::default();
            let r = crate::fileops::run_into(
                Some(dev),
                &job,
                identity,
                cancel,
                &mut |p| {
                    if last.elapsed() >= Duration::from_millis(100) || p.files_done == p.files_total
                    {
                        last = Instant::now();
                        send(jobs, run, key, MultiEv::Progress(p.clone()), Some(cancel));
                    }
                },
                &mut report,
            );
            match r {
                Ok(()) if report.failed() == 0 => Ok(format!(
                    "{} file(s), {}{}",
                    report.files,
                    buddy_device::info::human_bytes(report.bytes),
                    if report.skipped > 0 {
                        format!(", {} skipped (exist)", report.skipped)
                    } else {
                        String::new()
                    }
                )),
                Ok(()) => Err(format!(
                    "{} of the files failed{}",
                    report.failed(),
                    report
                        .errors
                        .first()
                        .map(|e| format!(" (first: {}: {})", e.path, e.why))
                        .unwrap_or_default()
                )),
                Err(e) => Err(match crate::fileops::partial_note(&job, &report) {
                    Some(n) => format!("{e} - {n}"),
                    None => e.to_string(),
                }),
            }
        }
        MultiAct::Screenshot(dir) => {
            let png = info::screenshot(dev).map_err(|e| e.to_string())?;
            save_png(dir, &crate::ops::file_stem("screen", key), &png)
        }
        MultiAct::Reboot(target) => dev
            .adb
            .reboot(&dev.t, *target, &Ctl::timeout(Duration::from_secs(10)))
            .map(|_| "the phone restarts".to_owned())
            .map_err(|e| e.to_string()),
    }
}

// gui-worker: a picture saved under a new name (never over another), 0600
fn save_png(dir: &std::path::Path, stem: &str, png: &[u8]) -> Result<String, String> {
    use std::io::Write;
    for n in 0..1000 {
        let name = if n == 0 {
            format!("{stem}.png")
        } else {
            format!("{stem}-{n}.png")
        };
        let p = dir.join(name);
        match crate::ops::private_create_new(&p) {
            Ok(mut f) => {
                return f
                    .write_all(png)
                    .map(|_| format!("saved to {}", p.display()))
                    .map_err(|e| e.to_string());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no free name".into())
}
