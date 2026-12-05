//! Boot and root, the phone's side (over ADB): what the wizards read and do
//! while Android runs.
//!
//! - the properties (`getprop`) the unlock wizard and the relock check read;
//! - the relock check's report ([`stock_report`]): a user build with
//!   release keys, dm-verity enforcing, "OEM unlocking" still allowed, no
//!   trace of Magisk, KernelSU or APatch (their apps, `su` binaries,
//!   properties, mounts) - anything that is not, or that cannot be told,
//!   refuses the lock. These properties alone can't tell the maker's build
//!   from a custom OS built with release keys, or a patched boot image
//!   whose root app is gone: the wizard needs the factory image too (its
//!   vbmeta, and the boot images compared in fastbootd);
//! - Magisk's steps: the image pushed to Download, the app opened, the
//!   patched image found - made after the push, by the Magisk app;
//! - Dynamic System Updates (a GSI started next to the installed system);
//! - root extras: Magisk modules (enable, disable, remove at the next
//!   restart - Magisk's own marker files), an app's data saved and put
//!   back with `su`.
//!
//! Nothing here writes a partition: flashing is fastboot's, behind its gate.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use buddy_adb::{AdbError, Cancel, Ctl, Result};

use crate::files::{self, Conflict};
use crate::{Cmd, Device, cmd};

const SHORT: Duration = Duration::from_secs(15);

/// `getprop`'s `[key]: [value]` lines (cleaned, at most 4096).
pub fn parse_getprop(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for l in text.lines().take(4096) {
        let Some(rest) = l.strip_prefix('[') else {
            continue;
        };
        let Some((k, v)) = rest.split_once("]: [") else {
            continue;
        };
        let v = v.strip_suffix(']').unwrap_or(v);
        if cmd::is_property(k) {
            out.insert(k.to_owned(), buddy_adb::text::clean_line(v, 500));
        }
    }
    out
}

/// Every property.
pub fn props(dev: &Device) -> Result<BTreeMap<String, String>> {
    Ok(parse_getprop(&dev.text(&Cmd::new("getprop"))?))
}

/// "OEM unlocking" in the developer options: `sys.oem_unlock_allowed`
/// (Some(true) on, Some(false) off, None when the phone does not say).
pub fn oem_unlock_allowed(props: &BTreeMap<String, String>) -> Option<bool> {
    match props.get("sys.oem_unlock_allowed").map(|v| v.trim()) {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    }
}

/// Apps that give root, by package.
pub const ROOT_APPS: &[(&str, &str)] = &[
    ("com.topjohnwu.magisk", "Magisk"),
    ("io.github.vvb2060.magisk", "Magisk Alpha"),
    ("io.github.huskydg.magisk", "Kitsune Mask"),
    ("me.weishu.kernelsu", "KernelSU"),
    ("com.rifsxd.ksunext", "KernelSU Next"),
    ("me.bmax.apatch", "APatch"),
    ("eu.chainfire.supersu", "SuperSU"),
];

/// Where a `su` (or Magisk's own files) may be, readable by the shell.
pub const SU_PATHS: &[&str] = &[
    "/system/bin/su",
    "/system/xbin/su",
    "/system/sbin/su",
    "/sbin/su",
    "/vendor/bin/su",
    "/debug_ramdisk/su",
    "/debug_ramdisk/magisk",
    "/sbin/magisk",
    "/system/bin/magisk",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    /// It could not be told: as good as a fail for the lock.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub what: String,
    pub verdict: Verdict,
    pub detail: String,
}

/// The relock check's report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StockReport {
    pub lines: Vec<Line>,
    /// The bootloader is locked already: there is nothing to lock.
    pub already_locked: bool,
}

impl StockReport {
    pub fn push(&mut self, what: &str, verdict: Verdict, detail: impl Into<String>) {
        self.lines.push(Line {
            what: what.to_owned(),
            verdict,
            detail: detail.into(),
        });
    }

    /// Every line passed.
    pub fn stock(&self) -> bool {
        !self.lines.is_empty() && self.lines.iter().all(|l| l.verdict == Verdict::Pass)
    }

    /// Why not: the lines that did not pass.
    pub fn reasons(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter(|l| l.verdict != Verdict::Pass)
            .map(|l| format!("{}: {}", l.what, l.detail))
            .collect()
    }
}

/// What the relock check reads over ADB.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StockInputs {
    pub props: BTreeMap<String, String>,
    pub packages: Vec<String>,
    /// [`SU_PATHS`] that exist.
    pub su_found: Vec<String>,
    /// `/proc/mounts`.
    pub mounts: String,
}

/// Reads what the relock check needs (no root needed).
pub fn read_stock_inputs(dev: &Device, cancel: &Cancel) -> Result<StockInputs> {
    let props = props(dev)?;
    let packages = crate::packages::list(dev, cancel)?
        .into_iter()
        .map(|p| p.name)
        .collect();
    let mut s = buddy_adb::Sync::open(&dev.adb, &dev.t, &dev.features, &Ctl::timeout(SHORT))?;
    let mut su_found = Vec::new();
    for p in SU_PATHS {
        if s.lstat(p.as_bytes())?.is_some() {
            su_found.push((*p).to_owned());
        }
    }
    s.quit();
    let mounts = dev
        .run(&Cmd::new("cat").lit("/proc/mounts"), &Ctl::timeout(SHORT))
        .map(|o| o.stdout_text())
        .unwrap_or_default();
    Ok(StockInputs {
        props,
        packages,
        su_found,
        mounts,
    })
}

/// Lines of `/proc/mounts` that are a root tool's.
pub fn root_mounts(mounts: &str) -> Vec<String> {
    mounts
        .lines()
        .take(4096)
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("magisk")
                || low.contains("/debug_ramdisk")
                || low.starts_with("ksu ")
                || low.contains("kernelsu")
                || low.contains("apatch")
        })
        .map(|l| buddy_adb::text::clean_line(l, 200))
        .take(8)
        .collect()
}

/// The relock check's verdict on what was read.
pub fn stock_report(i: &StockInputs) -> StockReport {
    let mut r = StockReport::default();
    let p = |k: &str| {
        i.props
            .get(k)
            .map(|v| v.trim().to_owned())
            .unwrap_or_default()
    };
    // the lock state
    let locked = p("ro.boot.flash.locked");
    let state = p("ro.boot.vbmeta.device_state");
    if locked == "1" || state == "locked" {
        r.already_locked = true;
    }
    match (locked.as_str(), state.as_str()) {
        ("0", "unlocked") | ("0", "") | ("", "unlocked") => r.push(
            "Bootloader",
            Verdict::Pass,
            "unlocked (ro.boot.flash.locked=0) - the state a lock starts from",
        ),
        _ if r.already_locked => r.push(
            "Bootloader",
            Verdict::Fail,
            "already locked: there is nothing to lock",
        ),
        _ => r.push(
            "Bootloader",
            Verdict::Unknown,
            format!("the lock state is not reported (ro.boot.flash.locked={locked:?}, ro.boot.vbmeta.device_state={state:?})"),
        ),
    }
    // (review 0.2.0 security M3) a lock that fails to start the phone can
    // only be undone while "OEM unlocking" stays allowed
    let oem = p("sys.oem_unlock_allowed");
    r.push(
        "OEM unlocking",
        match oem.as_str() {
            "1" => Verdict::Pass,
            "0" => Verdict::Fail,
            _ => Verdict::Unknown,
        },
        match oem.as_str() {
            "1" => "allowed: if the locked phone does not start, it can be unlocked again".to_owned(),
            "0" => "off (Developer options → OEM unlocking): if the lock leaves the phone unable to start, it can't be unlocked again - turn it on first".to_owned(),
            _ => format!("not reported (sys.oem_unlock_allowed={oem:?}): whether the phone could be unlocked again is not known"),
        },
    );
    // the build
    let ty = p("ro.build.type");
    r.push(
        "Build type",
        if ty == "user" {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        if ty == "user" {
            "user (a release build)".to_owned()
        } else {
            format!("{ty:?}: not a release build (userdebug/eng builds are not the maker's)")
        },
    );
    let tags = p("ro.build.tags");
    r.push(
        "Build keys",
        if tags == "release-keys" {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        if tags == "release-keys" {
            "release-keys".to_owned()
        } else {
            format!("{tags:?}: not signed with release keys")
        },
    );
    let dbg = p("ro.debuggable");
    r.push(
        "Debuggable",
        if dbg == "0" || dbg.is_empty() && ty == "user" {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        format!("ro.debuggable={dbg:?}"),
    );
    // verified boot
    let vbs = p("ro.boot.verifiedbootstate");
    match vbs.as_str() {
        "orange" => r.push(
            "Verified boot",
            Verdict::Pass,
            "orange - as always while unlocked; green again once locked with the maker's software",
        ),
        "green" => r.push("Verified boot", Verdict::Pass, "green"),
        "yellow" => r.push(
            "Verified boot",
            Verdict::Fail,
            "yellow: started with a custom signing key - lock only with that system's own instructions",
        ),
        other => r.push(
            "Verified boot",
            Verdict::Unknown,
            format!("{other:?}: not a state a stock phone reports"),
        ),
    }
    let verity = p("ro.boot.veritymode");
    match verity.as_str() {
        "enforcing" | "eio" => r.push("dm-verity", Verdict::Pass, verity),
        "disabled" | "logging" => r.push(
            "dm-verity",
            Verdict::Fail,
            format!("{verity}: vbmeta was flashed with verity or verification turned off (--disable-verity/--disable-verification) - flash the factory vbmeta first"),
        ),
        _ => r.push(
            "dm-verity",
            Verdict::Unknown,
            "the phone does not report its verity mode (ro.boot.veritymode)",
        ),
    }
    let digest = p("ro.boot.vbmeta.digest");
    if digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit()) {
        r.push(
            "vbmeta digest",
            Verdict::Pass,
            format!("reported: {digest}"),
        );
    } else {
        r.push(
            "vbmeta digest",
            Verdict::Unknown,
            "not reported - verification may be off",
        );
    }
    // root traces
    let apps: Vec<String> = ROOT_APPS
        .iter()
        .filter(|(pkg, _)| i.packages.iter().any(|x| x == pkg))
        .map(|(pkg, name)| format!("{name} ({pkg})"))
        .collect();
    r.push(
        "Root apps",
        if apps.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        if apps.is_empty() {
            "none of Magisk, KernelSU, APatch, SuperSU installed (a hidden, renamed Magisk app is not found this way: the other checks still look for it)".to_owned()
        } else {
            format!("installed: {} - uninstall root completely first (Magisk: Uninstall → Complete uninstall)", apps.join(", "))
        },
    );
    r.push(
        "su binaries",
        if i.su_found.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        if i.su_found.is_empty() {
            "none found".to_owned()
        } else {
            format!("found: {}", i.su_found.join(", "))
        },
    );
    let props_hit: Vec<String> = i
        .props
        .iter()
        .filter(|(k, v)| {
            let k = k.to_ascii_lowercase();
            let v = v.to_ascii_lowercase();
            k.contains("magisk")
                || k.contains("kernelsu")
                || k.contains("ksud")
                || k.contains("apatch")
                || v.contains("magisk")
        })
        .map(|(k, _)| k.clone())
        .take(8)
        .collect();
    r.push(
        "Root properties",
        if props_hit.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        if props_hit.is_empty() {
            "none".to_owned()
        } else {
            format!("set: {}", props_hit.join(", "))
        },
    );
    let m = root_mounts(&i.mounts);
    r.push(
        "Root mounts",
        if m.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        if m.is_empty() {
            "none".to_owned()
        } else {
            format!("mounted: {}", m.join(" | "))
        },
    );
    r
}

// --- Magisk ---

pub const MAGISK_PACKAGE: &str = "com.topjohnwu.magisk";
/// Where images go for Magisk to patch, and where it writes the result.
pub const DOWNLOAD: &[u8] = b"/sdcard/Download";

/// A file name this program writes on the phone: letters, digits, `._-`.
pub fn plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('.')
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// Pushes an image to Download (for Magisk to patch); its path there.
pub fn push_to_download(
    dev: &Device,
    local: &Path,
    cancel: &Cancel,
    progress: &mut dyn FnMut(&files::Progress),
) -> Result<Vec<u8>> {
    let name = local
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| plain_name(n))
        .ok_or_else(|| AdbError::Refused("the image's name is not a plain file name".into()))?
        .to_owned();
    files::push(dev, local, DOWNLOAD, Conflict::Overwrite, cancel, progress)?;
    let mut p = DOWNLOAD.to_vec();
    p.push(b'/');
    p.extend_from_slice(name.as_bytes());
    Ok(p)
}

/// The phone's clock (seconds since 1970): the wizard reads it right
/// before the stock image is copied, so a patched image older than the
/// copy is never taken (review 0.2.0 security H1).
pub fn phone_now(dev: &Device) -> Result<i64> {
    dev.run_ok(&Cmd::new("date").lit("+%s"), &Ctl::timeout(SHORT))?
        .stdout_text()
        .trim()
        .parse::<i64>()
        .map_err(|_| AdbError::Fail("the phone did not say its time".into()))
}

/// A `magisk_patched*.img` in Download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patched {
    pub path: Vec<u8>,
    pub name: String,
    pub mtime: i64,
    pub size: u64,
    /// The app the phone's media store names as its maker (None: the
    /// phone can't say - Android 9 and older).
    pub owner: Option<String>,
}

/// The `magisk_patched*.img` files in Download (regular files only).
pub fn patched_images(dev: &Device) -> Result<Vec<Patched>> {
    let mut s = buddy_adb::Sync::open(&dev.adb, &dev.t, &dev.features, &Ctl::timeout(SHORT))?;
    let list = s.list(DOWNLOAD, 10_000)?;
    s.quit();
    Ok(list
        .into_iter()
        .filter(|e| {
            let n = String::from_utf8_lossy(&e.name).to_ascii_lowercase();
            n.starts_with("magisk_patched") && n.ends_with(".img")
        })
        .filter(|e| e.stat.is_file())
        .map(|e| {
            let mut p = DOWNLOAD.to_vec();
            p.push(b'/');
            p.extend_from_slice(&e.name);
            Patched {
                path: p,
                name: String::from_utf8_lossy(&e.name).into_owned(),
                mtime: e.stat.mtime,
                size: e.stat.size,
                owner: None,
            }
        })
        .collect())
}

/// A Download file's name and the app the media store names as its maker
/// (None: NULL).
pub type MediaOwner = (String, Option<String>);

/// The columns asked for, in this order.
const MEDIA_PROJECTION: &str = "_id:relative_path:_display_name:owner_package_name";

/// `content query`'s answer for [`MEDIA_PROJECTION`]: (name, owner; None
/// for NULL) per row. `content` prints values raw, so the answer is taken
/// only when every line is a well-formed row (`Row: <n> ` numbered from
/// 0, the projected keys in order, no control character, a plain file
/// name) or "No result found." - a name with a line break could otherwise
/// forge a row (confirmation review L1). Rows without `_id` and
/// `relative_path` (an older answer's two columns) are read too.
pub fn parse_media_owners(text: &str) -> std::result::Result<Vec<MediaOwner>, String> {
    let bad = || {
        "the phone's media store answered in a form this program does not read safely: the patched image is not flashed".to_string()
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim() == "No result found." {
            continue;
        }
        if line.chars().any(char::is_control) {
            return Err(bad());
        }
        let rest = line
            .strip_prefix(&format!("Row: {} ", out.len()))
            .ok_or_else(bad)?;
        let mut rest = rest;
        if let Some(r) = rest.strip_prefix("_id=") {
            let (id, r) = r.split_once(", ").ok_or_else(bad)?;
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            let r = r.strip_prefix("relative_path=").ok_or_else(bad)?;
            let (path, r) = r.split_once(", ").ok_or_else(bad)?;
            if path != "Download/" {
                return Err(bad());
            }
            rest = r;
        }
        let rest = rest.strip_prefix("_display_name=").ok_or_else(bad)?;
        let (name, owner) = rest.rsplit_once(", owner_package_name=").ok_or_else(bad)?;
        if !plain_name(name) {
            return Err(bad());
        }
        let owner = owner.trim();
        let owner = (owner != "NULL").then(|| owner.to_owned());
        if owner.as_deref().is_some_and(|o| !crate::cmd::is_package(o)) {
            return Err(bad());
        }
        out.push((name.to_owned(), owner));
    }
    Ok(out)
}

/// Which app made each `magisk_patched*` file of Download (the folder
/// itself: `relative_path='Download/'`), as the phone's media store says
/// (Android 10+: `owner_package_name`). None when the phone has no such
/// column (Android 9 and older); an error when it should have one and does
/// not answer, or answers in a form that is not read safely.
pub fn media_owners(dev: &Device, sdk: u32) -> Result<Option<Vec<MediaOwner>>> {
    if sdk < 29 {
        // (no owner column before Android 10)
        return Ok(None);
    }
    let out = dev.run(
        &Cmd::new("content")
            .lit("query")
            .lit("--uri")
            .lit("content://media/external/downloads")
            .lit("--projection")
            .lit(MEDIA_PROJECTION)
            .lit("--where")
            .lit("relative_path='Download/' AND _display_name LIKE 'magisk_patched%'"),
        &Ctl::timeout(SHORT),
    )?;
    let err = String::from_utf8_lossy(&out.stderr);
    let text = out.stdout_text();
    if out.status != 0
        || err.contains("Error")
        || err.contains("Exception")
        || text.starts_with("Error while accessing provider")
    {
        return Err(AdbError::Fail(
            "the phone's media store did not say which app made the patched image".into(),
        ));
    }
    parse_media_owners(&text).map(Some).map_err(AdbError::Fail)
}

/// The patched image to flash, by the rules of review 0.2.0 security H1:
/// made after this run's copy of the stock image (`since`, the phone's
/// clock), and - where the phone can say (Android 10+) - made by the Magisk
/// app (its media-store owner). The newest of those; an error that says
/// why when there is none. (The image is then compared with the stock
/// image - the same header and kernel, another ramdisk - before it can be
/// flashed: src/bootroot.rs.)
pub fn pick_patched(
    mut found: Vec<Patched>,
    since: i64,
    owners: Option<&[MediaOwner]>,
) -> std::result::Result<Patched, String> {
    if found.is_empty() {
        return Err(
            "no magisk_patched-*.img in Download yet: patch the image in Magisk first".into(),
        );
    }
    found.sort_by_key(|p| std::cmp::Reverse(p.mtime));
    let fresh: Vec<Patched> = found.into_iter().filter(|p| p.mtime >= since).collect();
    if fresh.is_empty() {
        return Err("the magisk_patched images in Download are older than this run's copy of the stock image: patch the copied image in Magisk again (an older patched image may be of another build)".into());
    }
    let Some(owners) = owners else {
        return Ok(fresh[0].clone());
    };
    // (one row per name, or the name is not known: two rows of one name -
    // a pending or trashed copy - are never decided by their order)
    let owner_of = |name: &str| -> Option<Option<String>> {
        let mut rows = owners.iter().filter(|(n, _)| n == name);
        let first = rows.next()?;
        rows.next().is_none().then(|| first.1.clone())
    };
    for p in &fresh {
        if let Some(Some(o)) = owner_of(&p.name)
            && o == MAGISK_PACKAGE
        {
            let mut p = p.clone();
            p.owner = Some(o);
            return Ok(p);
        }
    }
    let p = &fresh[0];
    let who = match owner_of(&p.name) {
        Some(Some(o)) => format!("names {o} as its maker"),
        Some(None) => "names no app as its maker".into(),
        None if owners.iter().any(|(n, _)| *n == p.name) => {
            "has more than one entry of that name".into()
        }
        None => "does not know the file".into(),
    };
    Err(format!(
        "{} in Download was not made by the Magisk app ({MAGISK_PACKAGE}): the phone's media store {who}. It is not flashed - any app can put a file into Download. Delete it, and patch the image in Magisk again (a hidden Magisk app: restore it first, Magisk → Settings → Restore the app).",
        p.name
    ))
}

/// Opens an app by its launcher activity.
pub fn open_app(dev: &Device, package: &str) -> Result<String> {
    let out = dev.text(
        &Cmd::new("cmd")
            .lit("package")
            .lit("resolve-activity")
            .lit("--brief")
            .lit("-c")
            .lit("android.intent.category.LAUNCHER")
            .arg(cmd::package(package)?)?,
    )?;
    let comp = out
        .lines()
        .map(str::trim)
        .rfind(|l| l.contains('/') && !l.contains(' '))
        .filter(|c| {
            c.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._/$".contains(&b))
        })
        .ok_or_else(|| {
            AdbError::Fail(format!(
                "{package} has no launcher activity (not installed?)"
            ))
        })?
        .to_owned();
    dev.run_ok(
        &Cmd::new("am").lit("start").lit("-n").arg(&comp)?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(comp)
}

/// Whether a package is installed.
pub fn installed(dev: &Device, package: &str) -> Result<bool> {
    let out = dev.run(
        &Cmd::new("pm").lit("path").arg(cmd::package(package)?)?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(out.status == 0 && out.stdout_text().contains("package:"))
}

// --- Dynamic System Updates ---

pub const DSU_ACTIVITY: &str = "com.android.dynsystem/com.android.dynsystem.VerificationActivity";

/// Starts the DSU installer with a GSI archive already on the phone (a
/// path under /sdcard): Android installs it next to the system and offers
/// to start it - nothing installed is wiped; a restart without it goes
/// back.
pub fn dsu_start(dev: &Device, remote: &[u8], userdata_bytes: u64) -> Result<()> {
    let path = std::str::from_utf8(remote)
        .ok()
        .filter(|p| {
            p.starts_with("/sdcard/")
                && p.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
        })
        .ok_or_else(|| AdbError::Refused("the GSI's path is not a plain /sdcard path".into()))?;
    let path = path.replacen("/sdcard/", "/storage/emulated/0/", 1);
    // (the developer feature flag DSU needs on some releases)
    let _ = dev.run(
        &Cmd::new("setprop")
            .lit("persist.sys.fflag.override.settings_dynamic_system")
            .lit("true"),
        &Ctl::timeout(SHORT),
    );
    dev.run_ok(
        &Cmd::new("am")
            .lit("start-activity")
            .lit("-n")
            .lit(DSU_ACTIVITY)
            .lit("-a")
            .lit("android.os.image.action.START_INSTALL")
            .lit("-d")
            .arg(&format!("file://{path}"))?
            .lit("--el")
            .lit("KEY_USERDATA_SIZE")
            .arg(&userdata_bytes.to_string())?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

// --- root extras ---

fn su(script: &str) -> Result<Cmd> {
    Cmd::new("su").lit("-c").arg(script)
}

/// A Magisk module's id: Magisk's own rule.
pub fn module_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && b.len() <= 64
        && b[0].is_ascii_alphabetic()
        && b.iter()
            .all(|&c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

pub const MODULES: &str = "/data/adb/modules";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub disabled: bool,
    /// Removed at the next restart.
    pub remove: bool,
}

fn prop_field(text: &str, key: &str) -> String {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(|v| buddy_adb::text::clean_line(v.trim(), 200))
        .unwrap_or_default()
}

/// The Magisk modules (`su` needed).
pub fn modules(dev: &Device) -> Result<Vec<Module>> {
    let ctl = Ctl::timeout(SHORT);
    let ls = dev.run(&su(&format!("ls {MODULES}"))?, &ctl)?;
    if ls.status != 0 {
        let e = String::from_utf8_lossy(&ls.stderr).to_string();
        if e.contains("No such file") {
            return Ok(Vec::new());
        }
        return Err(AdbError::Fail(format!(
            "the modules could not be listed (root refused?): {}",
            buddy_adb::text::clean_line(&e, 200)
        )));
    }
    let mut out = Vec::new();
    for id in ls
        .stdout_text()
        .split_whitespace()
        .filter(|i| module_id(i))
        .take(200)
    {
        let prop = dev
            .run(&su(&format!("cat {MODULES}/{id}/module.prop"))?, &ctl)?
            .stdout_text();
        let marks = dev
            .run(&su(&format!("ls {MODULES}/{id}"))?, &ctl)?
            .stdout_text();
        let has = |m: &str| marks.split_whitespace().any(|x| x == m);
        let name = prop_field(&prop, "name");
        out.push(Module {
            id: id.to_owned(),
            name: if name.is_empty() { id.to_owned() } else { name },
            version: prop_field(&prop, "version"),
            author: prop_field(&prop, "author"),
            description: prop_field(&prop, "description"),
            disabled: has("disable"),
            remove: has("remove"),
        });
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleAction {
    Enable,
    Disable,
    /// Magisk removes it at the next restart (`remove` marker).
    Remove,
    /// The remove marker taken back.
    KeepAfterAll,
}

/// A module's marker set or cleared, as the Magisk app does; it takes
/// effect at the next restart.
pub fn module_set(dev: &Device, id: &str, a: ModuleAction) -> Result<()> {
    if !module_id(id) {
        return Err(AdbError::Refused("not a module id".into()));
    }
    let d = format!("{MODULES}/{id}");
    let script = match a {
        ModuleAction::Enable => format!("rm -f {d}/disable"),
        ModuleAction::Disable => format!("touch {d}/disable"),
        ModuleAction::Remove => format!("touch {d}/remove"),
        ModuleAction::KeepAfterAll => format!("rm -f {d}/remove"),
    };
    dev.run_ok(&su(&script)?, &Ctl::timeout(SHORT))?;
    Ok(())
}

/// The private folder an app's data passes through on the phone
/// (`/data/local/tmp/buddy-data-<16 hex>`: unguessable, made with umask
/// 077, given to the shell user only for the pull, swept when a cut leaves
/// it - files::sweep_tmp; review 0.2.0 security L2, privacy M2).
fn tmp_dir() -> files::TmpHold {
    files::TmpHold::new(&files::private_copy_name("buddy-data-"))
}

/// The lowest user id of an app (below: system services and shared system
/// ids, whose data is never backed up or replaced with root here: review
/// 0.2.0 security I3).
pub const FIRST_APP_UID: u32 = 10_000;

/// The installed app `package` (its user id checked: an app's, not the
/// system's).
fn app_uid(dev: &Device, package: &str, cancel: &Cancel) -> Result<u32> {
    let p = crate::packages::list(dev, cancel)?
        .into_iter()
        .find(|p| p.name == package)
        .ok_or_else(|| {
            AdbError::Refused(format!("{package} is not installed: install its APK first"))
        })?;
    let uid = p
        .uid
        .ok_or_else(|| AdbError::Fail("the app's user id is not known".into()))?;
    if uid < FIRST_APP_UID {
        return Err(AdbError::Refused(format!(
            "{package} is part of the system (user id {uid}): its data is not saved or replaced here"
        )));
    }
    Ok(uid)
}

/// This program's own leftovers of an earlier app-data backup or restore
/// (a cut cable, a crash) removed with root: the private copies in
/// `/data/local/tmp` and unfinished restore folders in `/data/data`.
fn sweep_leftovers(dev: &Device, cancel: &Cancel) {
    // (only names this process does not hold: another job's private folder
    // - its archive, its extraction - is never touched; confirmation
    // review L4)
    if let Ok(left) = files::private_leftovers(dev, cancel)
        && let Some(s) = files::private_leftovers_script(&left)
        && let Ok(c) = su(&s)
    {
        let _ = dev.run(&c, &Ctl::cleanup(SHORT));
    }
}

/// A folder of this computer made the user's alone (0700 on Unix).
fn make_private(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| AdbError::Local(e.to_string()))?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// A new file of this computer, the user's alone (0600 on Unix), never
/// over one there.
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

/// An app's full backup: its APKs and `meta.json` (as the Apps tab's
/// backup), plus `data.tar` - its private data, `/data/data/<package>`,
/// read with `su` while the app is stopped. The backup's folder is the
/// user's alone (0700) and `data.tar` 0600: it holds the app's tokens,
/// keys and chats (review 0.2.0 privacy M2). On the phone the archive is
/// made in a private folder (umask 077, an unguessable name, given to the
/// shell user only to be pulled) and deleted - also when the job is
/// stopped; a cut cable's leftover is swept at the next connect.
pub fn backup_full(
    dev: &Device,
    package: &str,
    into: &Path,
    cancel: &Cancel,
    progress: &mut dyn FnMut(&files::Progress),
) -> Result<PathBuf> {
    let package = cmd::package(package)?;
    app_uid(dev, package, cancel)?;
    sweep_leftovers(dev, cancel);
    let dir = crate::packages::backup(dev, package, into, cancel, progress)?;
    make_private(&dir)?;
    let hold = tmp_dir();
    let tmp = format!("/data/local/tmp/{}", hold.name());
    let remote = format!("{tmp}/data.tar");
    let ctl = Ctl::timeout(Duration::from_secs(600)).with_cancel(cancel);
    crate::packages::force_stop(dev, package)?;
    let r = (|| {
        dev.run_ok(
            &su(&format!(
                "umask 077 && mkdir {tmp} && tar -cf {remote} -C /data/data {package} && chown -R 2000:2000 {tmp}"
            ))?,
            &ctl,
        )?;
        let part = dir.join(format!(
            ".data.tar.part-{}",
            &hold.name()["buddy-data-".len()..]
        ));
        let r = (|| {
            let mut f = create_private(&part).map_err(|e| AdbError::Local(e.to_string()))?;
            let total = files::stat(
                dev,
                remote.as_bytes(),
                &Ctl::timeout(SHORT).with_cancel(cancel),
            )?
            .map(|s| s.size)
            .ok_or_else(|| AdbError::Fail("the app's data was not saved on the phone".into()))?;
            let ctl = Ctl::stall(files::STALL).with_cancel(cancel);
            let mut s = buddy_adb::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
            s.recv(remote.as_bytes(), &mut f, &mut |done| {
                progress(&files::Progress {
                    bytes_done: done,
                    bytes_total: total,
                    files_done: 0,
                    files_total: 1,
                    current: "data.tar".into(),
                })
            })?;
            s.quit();
            f.sync_all().map_err(|e| AdbError::Local(e.to_string()))?;
            drop(f);
            std::fs::rename(&part, dir.join("data.tar")).map_err(|e| AdbError::Local(e.to_string()))
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        r
    })();
    // (deleted also when the job was stopped: a clean-up the job's cancel
    // does not stop)
    let _ = dev.run(&su(&format!("rm -rf {tmp}"))?, &Ctl::cleanup(SHORT));
    drop(hold);
    r?;
    Ok(dir)
}

/// The package a full backup's `meta.json` names (the folder `data.tar`
/// is in); None when it has none or names none.
pub fn backup_package(tar: &Path) -> Option<String> {
    let meta = std::fs::read(tar.parent()?.join("meta.json")).ok()?;
    if meta.len() > 1 << 20 {
        return None;
    }
    let text = String::from_utf8(meta).ok()?;
    let at = text.find("\"package\"")? + "\"package\"".len();
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let name = &rest[..rest.find('"')?];
    cmd::is_package(name).then(|| name.to_owned())
}

/// A file read through, hashed on the way.
struct Hashing<R> {
    r: R,
    hash: ring::digest::Context,
}

impl<R: std::io::Read> std::io::Read for Hashing<R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.r.read(b)?;
        self.hash.update(&b[..n]);
        Ok(n)
    }
}

/// An app's data put back from a full backup's `data.tar` (the app must be
/// installed: its user id is the one it has now). The app's present data
/// is replaced. Before anything is changed (review 0.2.0 security M2):
/// - the backup's `meta.json` must name `package` (a backup of another app
///   is refused), and the app must be an app (user id 10000 or above);
/// - every member of the archive is checked here ([`crate::tarcheck`]):
///   only `<package>` and what is under it, no absolute names, no `..`, no
///   member through a link, no device nodes;
/// - the archive is sent straight from the backup (no copy in a shared
///   folder here) into a private folder on the phone, and the bytes sent
///   must hash to the bytes checked.
///
/// On the phone, root extracts into a fresh folder of its own; only then
/// is the app's folder replaced by the extracted one (a cut or a failure
/// before that leaves the app's data as it was - robustness L2).
pub fn restore_data(dev: &Device, package: &str, tar: &Path, cancel: &Cancel) -> Result<()> {
    let package = cmd::package(package)?;
    match backup_package(tar) {
        Some(p) if p == package => {}
        Some(p) => {
            return Err(AdbError::Refused(format!(
                "this backup is of {p}, not of {package}: pick {package}'s backup folder (or type {p})"
            )));
        }
        None => {
            return Err(AdbError::Refused(
                "the backup's meta.json is missing or names no app: pick the folder a full backup made".into(),
            ));
        }
    }
    let local_err = |e: std::io::Error| AdbError::Local(e.to_string());
    let checked = {
        let mut f = std::fs::File::open(tar).map_err(local_err)?;
        crate::tarcheck::check_app_tar(&mut f, package).map_err(AdbError::Refused)?
    };
    let uid = app_uid(dev, package, cancel)?;
    sweep_leftovers(dev, cancel);
    let hold = tmp_dir();
    let tmp = format!("/data/local/tmp/{}", hold.name());
    let remote = format!("{tmp}/data.tar");
    // (the extraction in the same private folder, so it is held and swept
    // with it; /data/local/tmp is on /data: the moves are renames)
    let stage = format!("{tmp}/stage");
    let live = format!("/data/data/{package}");
    let r = (|| {
        dev.run_ok(
            &Cmd::new("sh")
                .lit("-c")
                .arg(&format!("umask 077 && mkdir {tmp}"))?,
            &Ctl::timeout(SHORT).with_cancel(cancel),
        )?;
        let file = std::fs::File::open(tar).map_err(local_err)?;
        let mut input = Hashing {
            r: std::io::BufReader::new(file),
            hash: ring::digest::Context::new(&ring::digest::SHA256),
        };
        let ctl = Ctl::stall(files::STALL).with_cancel(cancel);
        let mut s = buddy_adb::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        let sent = s.send(remote.as_bytes(), 0o600, 0, &mut input, &mut |_| {})?;
        s.quit();
        if sent != checked.bytes || input.hash.finish().as_ref() != checked.sha256.as_slice() {
            return Err(AdbError::Refused(
                "the backup file changed while it was sent: nothing was restored".into(),
            ));
        }
        crate::packages::force_stop(dev, package)?;
        dev.run_ok(
            &su(&format!(
                "umask 077 && mkdir {stage} && tar -xf {remote} -C {stage}"
            ))?,
            &Ctl::timeout(Duration::from_secs(1800)).with_cancel(cancel),
        )?;
        // (the swap by renames, never cancelled half way: the app's data is
        // moved aside first, the new folder put in its place, and on a
        // failure the old one goes back - confirmation review L4)
        let swap = Ctl::cleanup(SHORT);
        dev.run_ok(&su(&format!("mv {live} {stage}/old"))?, &swap)?;
        if let Err(e) = dev.run_ok(&su(&format!("mv {stage}/{package} {live}"))?, &swap) {
            let _ = dev.run(&su(&format!("mv {stage}/old {live}"))?, &swap);
            return Err(e);
        }
        dev.run_ok(
            &su(&format!(
                "chown -R {uid}:{uid} {live} && restorecon -R {live}"
            ))?,
            &Ctl::timeout(Duration::from_secs(1800)).with_cancel(cancel),
        )?;
        Ok(())
    })();
    let _ = dev.run(&su(&format!("rm -rf {tmp}"))?, &Ctl::cleanup(SHORT));
    drop(hold);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stock_props() -> BTreeMap<String, String> {
        parse_getprop(
            "[ro.build.type]: [user]\n[ro.build.tags]: [release-keys]\n[ro.debuggable]: [0]\n[ro.boot.verifiedbootstate]: [orange]\n[ro.boot.veritymode]: [enforcing]\n[ro.boot.flash.locked]: [0]\n[ro.boot.vbmeta.device_state]: [unlocked]\n[ro.boot.vbmeta.digest]: [0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef]\n[sys.oem_unlock_allowed]: [1]\n",
        )
    }

    #[test]
    fn a_stock_phone_passes() {
        let i = StockInputs {
            props: stock_props(),
            packages: vec!["com.android.settings".into()],
            su_found: vec![],
            mounts: "/dev/block/dm-0 / ext4 ro 0 0\n".into(),
        };
        let r = stock_report(&i);
        assert!(r.stock(), "{:?}", r.reasons());
        assert!(!r.already_locked);
        assert_eq!(oem_unlock_allowed(&i.props), Some(true));
    }

    #[test]
    fn root_traces_refuse() {
        let base = StockInputs {
            props: stock_props(),
            ..Default::default()
        };
        let mut i = base.clone();
        i.packages.push("com.topjohnwu.magisk".into());
        assert!(!stock_report(&i).stock());
        let mut i = base.clone();
        i.su_found.push("/debug_ramdisk/su".into());
        assert!(!stock_report(&i).stock());
        let mut i = base.clone();
        i.mounts = "magisk /debug_ramdisk tmpfs rw 0 0\n".into();
        assert!(!stock_report(&i).stock());
        let mut i = base.clone();
        i.props
            .insert("init.svc.magisk_daemon".into(), "running".into());
        assert!(!stock_report(&i).stock());
        let mut i = base.clone();
        i.props
            .insert("ro.boot.veritymode".into(), "disabled".into());
        let r = stock_report(&i);
        assert!(r.reasons().iter().any(|x| x.contains("disable-verity")));
        let mut i = base.clone();
        i.props.insert("ro.build.tags".into(), "test-keys".into());
        assert!(!stock_report(&i).stock());
        let mut i = base;
        i.props.insert("ro.boot.flash.locked".into(), "1".into());
        assert!(stock_report(&i).already_locked);
    }

    #[test]
    fn names() {
        assert!(module_id("zygisk_shamiko") && !module_id("../x") && !module_id("a"));
        assert!(plain_name("init_boot.img") && !plain_name("a b.img") && !plain_name(".x"));
    }
}
