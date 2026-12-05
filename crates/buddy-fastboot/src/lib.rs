//! Fastboot (SPEC section 4.3), through the platform-tools' `fastboot`:
//!
//! - found by an absolute path only (a setting, `BUDDY_FASTBOOT`, the PATH's
//!   absolute entries, the SDK's platform-tools) - never the current folder;
//! - run with argv, never a shell line, always `-s <serial>` (checked), in a
//!   process group of its own (no console window on Windows), output capped
//!   and cleaned, a deadline per command; Stop is TERM to the group, then
//!   KILL;
//! - a change (flash, erase, format, lock/unlock, set_active, boot) writes a
//!   journal (0600 in a 0700 folder) that ends with a random-token end mark,
//!   so the program's own output cannot fake how it ended - also when this
//!   program is quit while a flash goes on (unix: a `sh` wrapper writes it);
//! - the typed-serial rule ([`needs_typed_serial`]), image checks with a
//!   stamp re-checked right before the run, and the identity check
//!   ([`Identity`]) that refuses when the phone is not the one asked about.

pub mod avb;
pub mod bootimg;
pub mod factory;
pub mod image;
pub mod plan;
pub mod run;
pub mod zip;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use image::{ImageCheck, Stamp, check_image};
pub use run::{Fastboot, Output};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// No fastboot program found.
    NotFound,
    /// Refused here before anything ran (a bad serial, a partition name).
    Refused(String),
    /// The program ran and failed (its cleaned output's end).
    Failed {
        status: Option<i32>,
        output: String,
    },
    Timeout,
    Cancelled,
    Io(String),
    /// The phone is not the one asked about: nothing ran.
    Changed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound => f.write_str("fastboot (Android platform-tools) was not found"),
            Error::Refused(m) => write!(f, "not run: {m}"),
            Error::Failed { status, output } => match status {
                Some(s) => write!(f, "fastboot ended with status {s}: {output}"),
                None => write!(f, "fastboot was stopped: {output}"),
            },
            Error::Timeout => f.write_str("fastboot did not finish in time"),
            Error::Cancelled => f.write_str("stopped"),
            Error::Io(m) => write!(f, "{m}"),
            Error::Changed(m) => write!(f, "nothing was done: {m}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// The slowest link a flash is planned for: 256 KiB/s (USB full speed
/// through a hub, with retries).
pub const SLOW_LINK: u64 = 256 * 1024;

/// A serial as fastboot prints it (the same rule as ADB's), and never one
/// `fastboot -s` takes for a USB path or a network target (`usb:1-4`,
/// `tcp:host`, `udp:host`: buddy review 1, L13).
pub fn valid_serial(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    if l.starts_with("usb:") || l.starts_with("tcp:") || l.starts_with("udp:") {
        return false;
    }
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|&c| c.is_ascii_alphanumeric() || b"._:%@-".contains(&c))
}

/// A partition name: `[A-Za-z0-9][A-Za-z0-9_.-]{0,63}`.
pub fn valid_partition(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|&c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

/// One phone in bootloader (or fastbootd) mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FbDevice {
    pub serial: String,
    /// The USB path (`usb:1-2`), empty when not said.
    pub usb: String,
}

/// `fastboot devices -l`: `SERIAL  fastboot usb:1-2 ...` per line.
pub fn parse_devices(text: &str) -> Vec<FbDevice> {
    text.lines()
        .take(256)
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let serial = w.next()?;
            let mode = w.next()?;
            if !valid_serial(serial) || mode != "fastboot" {
                return None;
            }
            let usb = w
                .find_map(|x| x.strip_prefix("usb:"))
                .filter(|u| {
                    u.len() <= 64
                        && u.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
                })
                .unwrap_or("")
                .to_owned();
            Some(FbDevice {
                serial: serial.to_owned(),
                usb,
            })
        })
        .collect()
}

/// `getvar all` (on stderr): `(bootloader) key: value` or `key: value`.
pub fn parse_vars(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines().take(4096) {
        let l = line
            .trim()
            .strip_prefix("(bootloader)")
            .unwrap_or(line.trim())
            .trim();
        // (`key: value` - the key may hold ':' itself, never a space
        // (`partition-size:boot`); a value may hold ':' (`date: 12:34`):
        // split at the first ": " - 012-correctness Info 3)
        let (k, v) = match l.find(": ") {
            Some(i) => (&l[..i], &l[i + 2..]),
            None => match l.strip_suffix(':') {
                Some(k) => (k, ""),
                None => match l.split_once(':') {
                    Some(kv) => kv,
                    None => continue,
                },
            },
        };
        let k = k.trim();
        if k.is_empty()
            || k.len() > 128
            || !k
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-:".contains(&c))
            || matches!(k, "Finished. Total time" | "all" | "getvar")
        {
            continue;
        }
        out.entry(k.to_owned())
            .or_insert_with(|| clean(v.trim(), 200));
    }
    out
}

/// Output from the phone or the program, safe to show.
pub fn clean(s: &str, max: usize) -> String {
    s.chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .filter(|&c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'))
        .take(max)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    A,
    B,
    All,
}

impl Slot {
    fn arg(self) -> &'static str {
        match self {
            Slot::A => "--slot=a",
            Slot::B => "--slot=b",
            Slot::All => "--slot=all",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebootTarget {
    System,
    Bootloader,
    Recovery,
    Fastbootd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
    Unlock,
    Lock,
    UnlockCritical,
    LockCritical,
}

/// A change to a phone in fastboot mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Reboot(RebootTarget),
    SetActive(Slot),
    Flash {
        partition: String,
        image: PathBuf,
        slot: Option<Slot>,
    },
    Erase(String),
    Format(String),
    Flashing(Lock),
    Boot(PathBuf),
    /// `fastboot update <image zip>` (flash-all's last step): every image
    /// of the archive, the dynamic partitions through fastbootd, then a
    /// restart; `-w` (erase the data) only when `wipe`.
    Update {
        zip: PathBuf,
        wipe: bool,
    },
    /// vbmeta written with verity and verification turned off (a GSI on an
    /// unlocked bootloader only, by an explicit choice).
    FlashVbmetaDisabled {
        image: PathBuf,
        slot: Option<Slot>,
    },
    /// `fastboot -w`: the user data erased.
    Wipe,
}

/// Partitions that may be flashed without typing the serial (axross's
/// allow-list); every other one needs it.
pub const SAFE_FLASH: &[&str] = &[
    "boot",
    "init_boot",
    "vendor_boot",
    "vendor_kernel_boot",
    "recovery",
    "dtbo",
    "system",
    "system_ext",
    "vendor",
    "vendor_dlkm",
    "product",
    "odm",
    "odm_dlkm",
];

fn base_partition(p: &str) -> &str {
    p.strip_suffix("_a")
        .or_else(|| p.strip_suffix("_b"))
        .unwrap_or(p)
}

/// Whether the user must type the phone's serial before `c` runs: every
/// erase and format, every lock or unlock, a flash outside the allow-list,
/// to both slots, or with image warnings.
pub fn needs_typed_serial(c: &Change, image_warnings: bool) -> bool {
    match c {
        Change::Reboot(_) | Change::SetActive(_) | Change::Boot(_) => image_warnings,
        Change::Erase(_) | Change::Format(_) | Change::Flashing(_) => true,
        Change::Update { .. } | Change::FlashVbmetaDisabled { .. } | Change::Wipe => true,
        Change::Flash {
            partition, slot, ..
        } => {
            image_warnings
                || *slot == Some(Slot::All)
                || !SAFE_FLASH.contains(&base_partition(partition))
        }
    }
}

impl Change {
    /// The words after `fastboot -s <serial>` (checked).
    pub fn args(&self) -> Result<Vec<String>> {
        let part = |p: &str| {
            if valid_partition(p) {
                Ok(p.to_owned())
            } else {
                Err(Error::Refused("not a partition name".into()))
            }
        };
        let abs = |p: &Path| {
            if p.is_absolute() {
                Ok(p.display().to_string())
            } else {
                Err(Error::Refused("the image needs an absolute path".into()))
            }
        };
        Ok(match self {
            Change::Reboot(t) => match t {
                RebootTarget::System => vec!["reboot".into()],
                RebootTarget::Bootloader => vec!["reboot".into(), "bootloader".into()],
                RebootTarget::Recovery => vec!["reboot".into(), "recovery".into()],
                RebootTarget::Fastbootd => vec!["reboot".into(), "fastboot".into()],
            },
            Change::SetActive(s) => match s {
                Slot::A => vec!["set_active".into(), "a".into()],
                Slot::B => vec!["set_active".into(), "b".into()],
                Slot::All => return Err(Error::Refused("set_active takes a or b".into())),
            },
            Change::Flash {
                partition,
                image,
                slot,
            } => {
                let mut v = vec!["flash".to_owned()];
                if let Some(s) = slot {
                    v.push(s.arg().into());
                }
                v.push(part(partition)?);
                v.push(abs(image)?);
                v
            }
            Change::Erase(p) => vec!["erase".into(), part(p)?],
            Change::Format(p) => vec!["format".into(), part(p)?],
            Change::Flashing(l) => vec![
                "flashing".into(),
                match l {
                    Lock::Unlock => "unlock",
                    Lock::Lock => "lock",
                    Lock::UnlockCritical => "unlock_critical",
                    Lock::LockCritical => "lock_critical",
                }
                .into(),
            ],
            Change::Boot(img) => vec!["boot".into(), abs(img)?],
            Change::Update { zip, wipe } => {
                let mut v = Vec::new();
                if *wipe {
                    v.push("-w".to_owned());
                }
                v.push("update".into());
                v.push(abs(zip)?);
                v
            }
            Change::FlashVbmetaDisabled { image, slot } => {
                let mut v = vec![
                    "--disable-verity".to_owned(),
                    "--disable-verification".into(),
                    "flash".into(),
                ];
                if let Some(s) = slot {
                    v.push(s.arg().into());
                }
                v.push("vbmeta".into());
                v.push(abs(image)?);
                v
            }
            Change::Wipe => vec!["-w".into()],
        })
    }

    /// How long it should take at the slowest link we plan for: a flash at
    /// [`SLOW_LINK`] bytes a second, once per slot it writes (chaos BUG-12:
    /// was 1 MiB/s, one slot, capped at 2 h). Past it a change is stopped
    /// only once its output has been quiet for [`run::QUIET_PAST_DEADLINE`]
    /// - never while it makes progress (see [`run::wait_progress`]).
    pub fn timeout(&self) -> Duration {
        match self {
            Change::Flash { image, slot, .. } => {
                let bytes = std::fs::metadata(image).map(|m| m.len()).unwrap_or(0);
                let slots = if *slot == Some(Slot::All) { 2 } else { 1 };
                Duration::from_secs((120 + bytes / SLOW_LINK) * slots)
            }
            Change::Boot(image) => {
                let bytes = std::fs::metadata(image).map(|m| m.len()).unwrap_or(0);
                Duration::from_secs(120 + bytes / SLOW_LINK)
            }
            Change::Update { zip, .. } => {
                let bytes = std::fs::metadata(zip).map(|m| m.len()).unwrap_or(0);
                Duration::from_secs(600 + bytes / SLOW_LINK)
            }
            Change::FlashVbmetaDisabled { .. } => Duration::from_secs(120),
            Change::Erase(_) | Change::Format(_) | Change::Wipe => Duration::from_secs(600),
            Change::Flashing(_) => Duration::from_secs(300),
            _ => Duration::from_secs(60),
        }
    }

    /// What it does, in words, for the question.
    pub fn describe(&self) -> String {
        match self {
            Change::Reboot(t) => format!("restart into {t:?}"),
            Change::SetActive(s) => format!("make slot {s:?} the active one"),
            Change::Flash { partition, image, slot } => format!(
                "write {} to the partition {partition}{}",
                image.display(),
                match slot {
                    Some(Slot::All) => " in both slots",
                    Some(Slot::A) => " (slot a)",
                    Some(Slot::B) => " (slot b)",
                    None => "",
                }
            ),
            Change::Erase(p) => format!("erase the partition {p} (its data is gone)"),
            Change::Format(p) => format!("format the partition {p} (its data is gone)"),
            Change::Flashing(l) => match l {
                Lock::Unlock | Lock::UnlockCritical => {
                    "unlock the bootloader: the phone erases ALL its data, and its security is lowered".into()
                }
                Lock::Lock | Lock::LockCritical => {
                    "lock the bootloader: the phone erases ALL its data, and with software that is not the maker's it may no longer start".into()
                }
            },
            Change::Boot(i) => format!("start {} once (nothing is written)", i.display()),
            Change::Update { zip, wipe } => format!(
                "write every image of {} (fastboot update){}",
                zip.display(),
                if *wipe {
                    " and ERASE all the phone's data"
                } else {
                    ", the data kept"
                }
            ),
            Change::FlashVbmetaDisabled { image, .. } => format!(
                "write {} to vbmeta with verity and verification turned OFF (the phone no longer checks what it starts)",
                image.display()
            ),
            Change::Wipe => "erase all the phone's data (fastboot -w)".into(),
        }
    }
}

/// What a phone in fastboot mode is, for the identity check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub serial: String,
    pub usb: String,
    pub vars: BTreeMap<String, String>,
}

/// The variables compared before a change.
pub const IDENTITY_VARS: &[&str] = &[
    "product",
    "serialno",
    "is-userspace",
    "unlocked",
    "current-slot",
];

impl Identity {
    pub fn of(dev: &FbDevice, all_vars: &BTreeMap<String, String>) -> Identity {
        Identity {
            serial: dev.serial.clone(),
            usb: dev.usb.clone(),
            vars: IDENTITY_VARS
                .iter()
                .filter_map(|k| all_vars.get(*k).map(|v| ((*k).to_owned(), v.clone())))
                .collect(),
        }
    }

    /// Ok only when `now` (read right before the change) is the same phone:
    /// every variable the first read had is there again and equal (one
    /// missing now is a change: buddy review 1, L13), it is the only phone
    /// with its serial, on the same USB port.
    pub fn same(&self, devices: &[FbDevice], now_vars: &BTreeMap<String, String>) -> Result<()> {
        for (k, v) in &self.vars {
            match now_vars.get(k) {
                Some(n) if n == v => {}
                Some(n) => return Err(Error::Changed(format!("{k} is now {n}, was {v}"))),
                None => return Err(Error::Changed(format!("{k} could not be read again"))),
            }
        }
        let same: Vec<&FbDevice> = devices.iter().filter(|d| d.serial == self.serial).collect();
        match same.as_slice() {
            [] => Err(Error::Changed("the phone is gone".into())),
            [d] if !self.usb.is_empty() && d.usb != self.usb => {
                Err(Error::Changed("the phone is on another USB port".into()))
            }
            [_] => Ok(()),
            _ => Err(Error::Changed("two phones have this serial".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_and_vars() {
        let d = parse_devices("ABC123\tfastboot usb:1-2\nbad line\n-x fastboot\nDEF   fastboot\n");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].usb, "1-2");
        assert_eq!(d[1].usb, "");
        let v = parse_vars(
            "(bootloader) product: sargo\n(bootloader) unlocked: no\n(bootloader) partition-size:boot_a: 0x4000000\nall: \nFinished. Total time: 0.1s\n",
        );
        assert_eq!(v["product"], "sargo");
        assert_eq!(v["partition-size:boot_a"], "0x4000000");
        assert!(!v.contains_key("Finished. Total time"));
    }

    #[test]
    fn the_typed_serial_rule() {
        let flash = |p: &str, slot| Change::Flash {
            partition: p.into(),
            image: "/x.img".into(),
            slot,
        };
        assert!(!needs_typed_serial(&flash("boot", None), false));
        assert!(!needs_typed_serial(&flash("boot_a", Some(Slot::A)), false));
        assert!(needs_typed_serial(&flash("boot", Some(Slot::All)), false));
        assert!(needs_typed_serial(&flash("boot", None), true));
        assert!(needs_typed_serial(&flash("vbmeta", None), false));
        assert!(needs_typed_serial(&flash("abl", None), false));
        assert!(needs_typed_serial(&Change::Erase("userdata".into()), false));
        assert!(needs_typed_serial(&Change::Format("cache".into()), false));
        assert!(needs_typed_serial(&Change::Flashing(Lock::Lock), false));
        assert!(!needs_typed_serial(
            &Change::Reboot(RebootTarget::System),
            false
        ));
        assert!(!needs_typed_serial(&Change::SetActive(Slot::B), false));
    }

    #[test]
    fn args_are_checked() {
        // an absolute path of the platform the tests run on
        let img = if cfg!(windows) { r"C:\i.img" } else { "/i.img" };
        assert_eq!(
            Change::Flash {
                partition: "boot".into(),
                image: img.into(),
                slot: Some(Slot::A)
            }
            .args()
            .unwrap(),
            vec!["flash", "--slot=a", "boot", img]
        );
        assert!(Change::Erase("boot;reboot".into()).args().is_err());
        assert!(Change::Erase("-w".into()).args().is_err());
        assert!(Change::Boot("relative.img".into()).args().is_err());
        assert!(Change::SetActive(Slot::All).args().is_err());
    }

    #[test]
    fn identity() {
        let dev = FbDevice {
            serial: "S1".into(),
            usb: "1-2".into(),
        };
        let vars: BTreeMap<String, String> = [("product", "p"), ("unlocked", "no"), ("other", "x")]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let id = Identity::of(&dev, &vars);
        assert_eq!(id.vars.len(), 2);
        assert!(id.same(std::slice::from_ref(&dev), &vars).is_ok());
        let mut v2 = vars.clone();
        v2.insert("unlocked".into(), "yes".into());
        assert!(id.same(std::slice::from_ref(&dev), &v2).is_err());
        let moved = FbDevice {
            serial: "S1".into(),
            usb: "1-3".into(),
        };
        assert!(id.same(&[moved], &vars).is_err());
        assert!(id.same(&[dev.clone(), dev.clone()], &vars).is_err());
        assert!(id.same(&[], &vars).is_err());
        // a variable the new read does not have is a change (review 1,
        // L13: an empty re-read passed on the serial alone)
        let mut fewer = vars.clone();
        fewer.remove("product");
        assert!(id.same(std::slice::from_ref(&dev), &fewer).is_err());
        assert!(
            id.same(std::slice::from_ref(&dev), &BTreeMap::new())
                .is_err()
        );
        // a variable neither read has is not asked for
        let mut extra = vars.clone();
        extra.remove("other");
        assert!(id.same(&[dev], &extra).is_ok());
    }

    /// Review 1, L13: serials that `fastboot -s` reads as a USB path or a
    /// network target are never taken.
    #[test]
    fn serials_that_are_targets_are_refused() {
        for s in ["usb:1-4", "tcp:10.0.0.2", "udp:host", "USB:1-1"] {
            assert!(!valid_serial(s), "{s}");
        }
        assert!(valid_serial("emulator-5554") && valid_serial("R58M12345"));
        let d = parse_devices("usb:1-4\tfastboot\nGOOD\tfastboot\n");
        assert_eq!(d.len(), 1);
        assert!(
            Change::Flashing(Lock::Lock)
                .describe()
                .contains("erases ALL its data")
        );
    }
}
