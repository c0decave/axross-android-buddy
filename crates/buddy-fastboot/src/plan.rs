//! A plan of fastboot changes (a factory image, a GSI), asked once for the
//! whole list and then run step by step:
//!
//! - before each step the phone is waited for (it restarts between some),
//!   read again and compared: the same product and serial number, the
//!   mode the step needs (bootloader or fastbootd), still unlocked where
//!   that was asked;
//! - each step is journaled as any change ([`crate::run::journal`]), and
//!   the plan's own journal notes each step done - so a stop, an unplug or
//!   a quit leaves a record of where it got to, and a resume skips only
//!   what is recorded done;
//! - Stop ends the plan *between* steps (never in the middle of a write);
//!   the hard cancel is the running change's own Stop.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::factory::Step;
use crate::{Change, Error, Fastboot, Result};

/// What the phone must still be before each step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expect {
    pub serial: String,
    pub product: String,
    /// The `serialno` variable as first read.
    pub serialno: String,
    /// Every step needs an unlocked bootloader.
    pub unlocked: bool,
}

impl Expect {
    pub fn of(serial: &str, vars: &BTreeMap<String, String>, unlocked: bool) -> Expect {
        Expect {
            serial: serial.to_owned(),
            product: vars.get("product").cloned().unwrap_or_default(),
            serialno: vars.get("serialno").cloned().unwrap_or_default(),
            unlocked,
        }
    }

    /// Ok when `vars` (read now) is still this phone, in the right mode.
    pub fn check(&self, vars: &BTreeMap<String, String>, userspace: bool) -> Result<()> {
        let get = |k: &str| vars.get(k).map(|v| v.trim().to_owned()).unwrap_or_default();
        if get("product") != self.product {
            return Err(Error::Changed(format!(
                "the product is now {}, was {}",
                get("product"),
                self.product
            )));
        }
        if !self.serialno.is_empty() && get("serialno") != self.serialno {
            return Err(Error::Changed("the serial number changed".into()));
        }
        let in_userspace = get("is-userspace") == "yes";
        if in_userspace != userspace {
            return Err(Error::Changed(format!(
                "the phone is in {}, this step needs {}",
                if in_userspace {
                    "fastbootd"
                } else {
                    "the bootloader"
                },
                if userspace {
                    "fastbootd"
                } else {
                    "the bootloader"
                }
            )));
        }
        // (fastbootd says "unlocked" too on Android 10+; an older one may
        // not: only a "no" stops it)
        if self.unlocked && get("unlocked") == "no" {
            return Err(Error::Changed("the bootloader is locked now".into()));
        }
        Ok(())
    }
}

/// How a plan ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    /// The steps done (all of them: it finished).
    pub done: Vec<usize>,
    /// Stopped between steps by the user.
    pub stopped: bool,
}

/// What the runner tells while it goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    Waiting(usize),
    Running(usize),
    Done(usize, PathBuf),
}

/// The plan's journal: one line per step done, after a head naming the
/// phone and the steps.
pub mod journal {
    use super::*;

    pub fn create(dir: &Path, serial: &str, steps: &[Step]) -> Result<PathBuf> {
        let (path, token) = crate::run::journal::create(
            dir,
            serial,
            &["-s".to_owned(), serial.to_owned(), "plan".to_owned()],
        )?;
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .map_err(|e| Error::Io(e.to_string()))?;
        for (i, s) in steps.iter().enumerate() {
            writeln!(f, "BUDDY-PLAN-STEP {i} {}", crate::clean(&s.what, 300))
                .map_err(|e| Error::Io(e.to_string()))?;
        }
        let _ = token;
        Ok(path)
    }

    pub fn mark(path: &Path, i: usize, change_journal: &Path) -> Result<()> {
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(path)
            .map_err(|e| Error::Io(e.to_string()))?;
        writeln!(f, "BUDDY-PLAN-DONE {i} {}", change_journal.display())
            .map_err(|e| Error::Io(e.to_string()))
    }

    /// The steps a plan journal records done.
    pub fn done(path: &Path) -> Vec<usize> {
        crate::run::journal::read(path)
            .lines()
            .filter_map(|l| l.strip_prefix("BUDDY-PLAN-DONE "))
            .filter_map(|r| r.split(' ').next()?.parse().ok())
            .collect()
    }

    /// The plan ended: its end mark (as a change's).
    pub fn finish(path: &Path, status: i32) {
        let text = crate::run::journal::read(path);
        let token = text
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("BUDDY-JOURNAL "))
            .and_then(|r| r.split(' ').next())
            .unwrap_or("")
            .to_owned();
        if let Ok(mut f) = fs::OpenOptions::new().append(true).open(path) {
            let _ = writeln!(f, "BUDDY-EXIT {token} {status}");
        }
    }
}

/// The runner's limits.
#[derive(Clone, Debug)]
pub struct Limits {
    /// How long the phone may be away (a restart).
    pub wait: Duration,
    /// A pause after a restart before the phone is looked for.
    pub settle: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            wait: Duration::from_secs(180),
            settle: Duration::from_secs(3),
        }
    }
}

fn pause(d: Duration, stop: &AtomicBool) -> Result<()> {
    let until = Instant::now() + d;
    while Instant::now() < until {
        if stop.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Waits until the phone is listed and answers; its variables.
fn wait_for(
    fb: &Fastboot,
    serial: &str,
    limits: &Limits,
    cancel: &AtomicBool,
) -> Result<BTreeMap<String, String>> {
    let until = Instant::now() + limits.wait;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        if let Ok(list) = fb.devices() {
            let n = list.iter().filter(|d| d.serial == serial).count();
            if n > 1 {
                return Err(Error::Changed("two phones have this serial".into()));
            }
            if n == 1
                && let Ok(v) = fb.getvar_all(serial)
            {
                return Ok(v);
            }
        }
        if Instant::now() >= until {
            return Err(Error::Changed(format!(
                "the phone did not come back in fastboot mode within {} s",
                limits.wait.as_secs()
            )));
        }
        pause(Duration::from_millis(500), cancel)?;
    }
}

/// Runs `steps` from the first one not in `done`. `stop` ends it between
/// steps; `cancel` stops the running change too.
#[allow(clippy::too_many_arguments)]
pub fn run(
    fb: &Fastboot,
    expect: &Expect,
    steps: &[Step],
    already: &[usize],
    plan_journal: &Path,
    journal_dir: &Path,
    limits: &Limits,
    stop: &AtomicBool,
    cancel: &AtomicBool,
    note: &mut dyn FnMut(Note),
) -> Result<End> {
    let mut done: Vec<usize> = already.to_vec();
    for (i, step) in steps.iter().enumerate() {
        if done.contains(&i) {
            continue;
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(End {
                done,
                stopped: true,
            });
        }
        note(Note::Waiting(i));
        let vars = wait_for(fb, &expect.serial, limits, cancel)?;
        expect.check(&vars, step.userspace)?;
        note(Note::Running(i));
        let (_, j) = fb.change(&expect.serial, &step.change, journal_dir, cancel)?;
        journal::mark(plan_journal, i, &j)?;
        done.push(i);
        note(Note::Done(i, j));
        if matches!(step.change, Change::Reboot(_)) && i + 1 < steps.len() {
            pause(limits.settle, cancel)?;
        }
    }
    Ok(End {
        done,
        stopped: false,
    })
}
