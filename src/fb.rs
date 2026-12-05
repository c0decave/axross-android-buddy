//! Fastboot work for the window (on workers): the program found once, the
//! phones in bootloader mode followed every three seconds, their variables
//! read, images checked, and changes run only after the identity check -
//! read again right before, the device list last (axross review A1/A2).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use buddy_adb::Cancel;
use buddy_fastboot::{
    Change, Fastboot, FbDevice, Identity, ImageCheck, Stamp, check_image, image::same_file,
};

use crate::jobs::{Event, Jobs};

/// A phone in fastboot mode as the window keys it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FbKey {
    pub serial: String,
    pub usb: String,
}

impl FbKey {
    pub fn of(d: &FbDevice) -> FbKey {
        FbKey {
            serial: d.serial.clone(),
            usb: d.usb.clone(),
        }
    }
}

/// One earlier change, from its journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalInfo {
    pub path: PathBuf,
    /// The status its end mark says; None: it never said.
    pub outcome: Option<i32>,
    /// `<serial>: <what>` (the token left out).
    pub title: String,
}

/// The newest journals, read (on a worker).
// gui-worker: called from jobs.spawn only (ui/mod.rs start-up list)
pub fn journals(dir: &Path) -> Vec<JournalInfo> {
    buddy_fastboot::run::journal::recent(dir, 20)
        .into_iter()
        .map(|(path, outcome)| {
            let first = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| t.lines().next().map(str::to_owned))
                .unwrap_or_default();
            // BUDDY-JOURNAL <token> <serial> -s <serial> <args...>
            let mut w = first.split(' ').skip(2);
            let serial = w.next().unwrap_or("?").to_owned();
            let rest: Vec<&str> = w.skip(2).collect();
            JournalInfo {
                path,
                outcome,
                title: buddy_fastboot::clean(&format!("{serial}: {}", rest.join(" ")), 200),
            }
        })
        .collect()
}

#[derive(Debug)]
pub enum FbEvent {
    Found(Option<Fastboot>),
    Journals(Vec<JournalInfo>),
    Devices(Vec<FbDevice>),
    Vars {
        key: FbKey,
        result: Result<std::collections::BTreeMap<String, String>, String>,
    },
    /// An image checked: for this file, partition and slot (as asked, not
    /// as the fields read when the answer comes: review 2, N-L7).
    Checked {
        key: FbKey,
        image: PathBuf,
        partition: String,
        slot: Option<buddy_fastboot::Slot>,
        result: Result<ImageCheck, String>,
    },
    Done {
        key: FbKey,
        what: String,
        result: Result<String, String>,
        journal: Option<PathBuf>,
    },
}

fn send(jobs: &Jobs, ev: FbEvent) {
    jobs.send(Event::Fastboot(ev), None);
}

/// Where the journals go: `BUDDY_STATE_DIR`, else the user's state folder.
pub fn journal_dir() -> PathBuf {
    std::env::var_os("BUDDY_STATE_DIR")
        .map(PathBuf::from)
        .or_else(dirs::state_dir)
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(crate::settings::fallback_dir)
        .join("axross-android-buddy")
        .join("changes")
}

/// Finds fastboot, then follows its device list until `cancel`.
pub fn start(jobs: &Jobs, cancel: Cancel, setting: Option<PathBuf>) {
    jobs.spawn("fastboot-hub", move |jobs| {
        // (how earlier changes ended: said at the start; those that ended
        // over 30 days ago are removed first)
        buddy_fastboot::run::journal::prune(&journal_dir());
        // (the AT terminal's journals too: kept 30 days as these - review
        // 0.2.0 privacy L3)
        buddy_fastboot::run::journal::prune(&crate::modem::journal_dir());
        send(jobs, FbEvent::Journals(journals(&journal_dir())));
        let fb = Fastboot::find(setting.as_deref());
        send(jobs, FbEvent::Found(fb.clone()));
        let Some(fb) = fb else { return };
        let mut last: Option<Vec<FbDevice>> = None;
        while !cancel.is_cancelled() {
            if let Ok(list) = fb.devices()
                && last.as_ref() != Some(&list)
            {
                last = Some(list.clone());
                if !jobs.send(Event::Fastboot(FbEvent::Devices(list)), Some(&cancel)) {
                    return;
                }
            }
            for _ in 0..30 {
                if cancel.is_cancelled() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

pub fn vars(jobs: &Jobs, fb: Fastboot, key: FbKey) {
    jobs.spawn("fastboot-vars", move |jobs| {
        let result = fb.getvar_all(&key.serial).map_err(|e| e.to_string());
        send(jobs, FbEvent::Vars { key, result });
    });
}

/// The partition's size from `getvar all` (`partition-size:<p>: 0x...`).
/// On an A/B phone only `<p>_a` and `<p>_b` have sizes (buddy review 1,
/// M7): the slot written is looked up - the one given, both (the smaller),
/// or the current slot. None when it is not known (then the question needs
/// the typed serial).
pub fn partition_size(
    vars: &std::collections::BTreeMap<String, String>,
    partition: &str,
    slot: Option<buddy_fastboot::Slot>,
) -> Option<u64> {
    // (a logical partition in fastbootd is resized by the flash: its size
    // now is no limit - "not known", as image.rs says, with the typed
    // serial then: 012-correctness F5)
    let logical = |p: &str| {
        vars.get(&format!("is-logical:{p}"))
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("yes"))
    };
    let size = |p: &str| {
        if logical(p) {
            return None;
        }
        let v = vars.get(&format!("partition-size:{p}"))?;
        u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok()
    };
    let has_suffix = partition.ends_with("_a") || partition.ends_with("_b");
    if has_suffix {
        return size(partition);
    }
    use buddy_fastboot::Slot;
    match slot {
        Some(Slot::A) => size(&format!("{partition}_a")),
        Some(Slot::B) => size(&format!("{partition}_b")),
        Some(Slot::All) => {
            let (a, b) = (
                size(&format!("{partition}_a")),
                size(&format!("{partition}_b")),
            );
            match (a, b) {
                (Some(a), Some(b)) => Some(a.min(b)),
                _ => size(partition),
            }
        }
        _ => size(partition).or_else(|| {
            let cur = vars
                .get("current-slot")?
                .trim()
                .trim_start_matches('_')
                .to_owned();
            if cur == "a" || cur == "b" {
                size(&format!("{partition}_{cur}"))
            } else {
                None
            }
        }),
    }
}

pub fn check(
    jobs: &Jobs,
    key: FbKey,
    image: PathBuf,
    partition: String,
    slot: Option<buddy_fastboot::Slot>,
    size: Option<u64>,
) {
    jobs.spawn("fastboot-check", move |jobs| {
        let result = check_image(&image, &partition, size).map_err(|e| e.to_string());
        send(
            jobs,
            FbEvent::Checked {
                key,
                image,
                partition,
                slot,
                result,
            },
        );
    });
}

/// A change after the user said yes: the identity read again and compared,
/// the image's stamp compared, then run (journaled).
pub fn change(
    jobs: &Jobs,
    fb: Fastboot,
    key: FbKey,
    identity: Identity,
    stamp: Option<Stamp>,
    change: Change,
    stop: Arc<AtomicBool>,
) {
    jobs.spawn("fastboot-change", move |jobs| {
        let what = change.describe();
        let run = || -> Result<(String, PathBuf), String> {
            let now = fb.getvar_all(&key.serial).map_err(|e| e.to_string())?;
            // (the device list last)
            let devices = fb.devices().map_err(|e| e.to_string())?;
            identity.same(&devices, &now).map_err(|e| e.to_string())?;
            if let (Some(st), Change::Flash { image, .. } | Change::Boot(image)) = (&stamp, &change)
            {
                same_file(image, st).map_err(|e| e.to_string())?;
            }
            let (out, journal) = fb
                .change(&key.serial, &change, &journal_dir(), &stop)
                .map_err(|e| e.to_string())?;
            Ok((
                buddy_fastboot::run::tail(&buddy_fastboot::run::without_marks(&out.text)),
                journal,
            ))
        };
        let (result, journal) = match run() {
            Ok((t, j)) => (Ok(t), Some(j)),
            Err(e) => (Err(e), None),
        };
        send(
            jobs,
            FbEvent::Done {
                key,
                what,
                result,
                journal,
            },
        );
        send(jobs, FbEvent::Journals(journals(&journal_dir())));
    });
}

#[cfg(test)]
mod review1 {
    use super::*;
    use buddy_fastboot::Slot;

    /// Review 1, M7: on an A/B phone the size is the slot's.
    #[test]
    fn partition_sizes_by_slot() {
        let vars = buddy_fastboot::parse_vars(
            "(bootloader) partition-size:boot_a: 0x4000000\n(bootloader) partition-size:boot_b: 0x2000000\n(bootloader) current-slot: b\n(bootloader) partition-size:misc: 0x100000\n",
        );
        assert_eq!(partition_size(&vars, "boot", None), Some(0x2000000));
        assert_eq!(
            partition_size(&vars, "boot", Some(Slot::A)),
            Some(0x4000000)
        );
        assert_eq!(
            partition_size(&vars, "boot", Some(Slot::All)),
            Some(0x2000000)
        );
        assert_eq!(partition_size(&vars, "boot_a", None), Some(0x4000000));
        assert_eq!(partition_size(&vars, "misc", None), Some(0x100000));
        assert_eq!(partition_size(&vars, "dtbo", None), None);
    }
}
