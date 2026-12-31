//! Files on the phone: listings through the sync service only (never `ls`:
//! names with newlines or invalid UTF-8 round-trip), folder changes through
//! argv commands, transfers both ways with progress, cancel and an atomic
//! upload (a part file, then a rename).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use buddy_adb::sync::{DirEntry, FileStat, Sync};
use buddy_adb::{AdbError, Cancel, Ctl, Result};

use crate::{Cmd, Device, SHORT};

/// The most entries a listing returns.
pub const MAX_ENTRIES: usize = 200_000;
/// A transfer fails after this long without a byte moving.
pub const STALL: Duration = Duration::from_secs(60);
/// Paths a delete must never start at (checked on the path as given and
/// on the phone's own `readlink -f` of it).
const NEVER_DELETE: &[&[u8]] = &[
    b"/",
    b"/sdcard",
    b"/storage",
    b"/storage/emulated",
    b"/storage/emulated/0",
    b"/storage/self",
    b"/storage/self/primary",
    b"/data",
    b"/data/media",
    b"/data/media/0",
    b"/system",
    b"/vendor",
    b"/product",
    b"/apex",
    b"/mnt",
    b"/mnt/sdcard",
    b"/mnt/user",
    b"/mnt/media_rw",
    b"/mnt/runtime",
    b"/mnt/pass_through",
];

/// A storage root under one of these (a user's storage, an SD card, and
/// the mount views of them): `/storage/<x>`, `/mnt/<a>/<b>[/<c>]`
/// (`/mnt/user/<n>/<uuid>`, `/mnt/runtime/write/<uuid>`,
/// `/mnt/pass_through/0/<uuid>`, ...), `/data/media/<n>` - and, at any
/// depth, a path that ends in `emulated`, `emulated/<n>`, `self` or
/// `self/primary`: `/mnt/user/0/emulated/0` is the storage's FUSE mount
/// itself on Android 11+, `/mnt/runtime/write/emulated/0` on Android 10,
/// and mount points are not links (`readlink -f` gives them back
/// unchanged: 012-security L2).
fn storage_root(n: &[u8]) -> bool {
    let parts: Vec<&[u8]> = n.split(|&c| c == b'/').filter(|p| !p.is_empty()).collect();
    let digits = |p: &[u8]| !p.is_empty() && p.iter().all(u8::is_ascii_digit);
    let tail = match parts.as_slice() {
        [.., b"emulated"] | [.., b"self"] | [.., b"self", b"primary"] => true,
        [.., b"emulated", n] => digits(n),
        _ => false,
    };
    let mnt = match parts.as_slice() {
        [b"mnt", ..] if parts.len() <= 3 => true,
        // (/mnt/media_rw/<uuid>/x and /mnt/expand/<uuid>/x are folders
        // of an SD card; /mnt/user/0/<uuid> is a card's root)
        [b"mnt", x, _, _] => *x != b"media_rw" && *x != b"expand",
        [b"mnt", b"expand", _, b"media", n] => digits(n),
        _ => false,
    };
    tail || mnt
        || matches!(
            parts.as_slice(),
            [b"storage", _] | [b"storage", b"emulated", _] | [b"data", b"media", _]
        )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: Vec<u8>,
    pub stat: FileStat,
    /// A symlink that leads to a folder.
    pub link_dir: bool,
}

impl RemoteEntry {
    pub fn is_dir(&self) -> bool {
        self.stat.is_dir() || self.link_dir
    }
}

/// `dir` + `/` + `name`.
pub fn join(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut p = dir.to_vec();
    if !p.ends_with(b"/") {
        p.push(b'/');
    }
    p.extend_from_slice(name);
    p
}

/// The folder above (`/` stays `/`).
pub fn parent(path: &[u8]) -> Vec<u8> {
    let trimmed = if path.len() > 1 {
        path.strip_suffix(b"/").unwrap_or(path)
    } else {
        path
    };
    match trimmed.iter().rposition(|&c| c == b'/') {
        Some(0) | None => b"/".to_vec(),
        Some(i) => trimmed[..i].to_vec(),
    }
}

pub fn base_name(path: &[u8]) -> &[u8] {
    let trimmed = path.strip_suffix(b"/").unwrap_or(path);
    trimmed.rsplit(|&c| c == b'/').next().unwrap_or(trimmed)
}

pub(crate) fn normalize(path: &[u8]) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for p in path.split(|&c| c == b'/') {
        match p {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let mut out = Vec::new();
    for p in parts {
        out.push(b'/');
        out.extend_from_slice(p);
    }
    if out.is_empty() {
        out.push(b'/');
    }
    out
}

/// A folder's entries, folders first, then by name.
pub fn list(dev: &Device, dir: &[u8], ctl: &Ctl) -> Result<Vec<RemoteEntry>> {
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, ctl)?;
    let entries: Vec<DirEntry> = s.list(dir, MAX_ENTRIES)?;
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let link_dir = if e.stat.is_symlink() && s.usable() {
            matches!(s.stat(&join(dir, &e.name)), Ok(Some(st)) if st.is_dir())
        } else {
            false
        };
        out.push(RemoteEntry {
            name: e.name,
            stat: e.stat,
            link_dir,
        });
    }
    if s.usable() {
        s.quit();
    }
    out.sort_by(|a, b| {
        b.is_dir()
            .cmp(&a.is_dir())
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

pub fn stat(dev: &Device, path: &[u8], ctl: &Ctl) -> Result<Option<FileStat>> {
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, ctl)?;
    let r = s.stat(path);
    s.quit();
    r
}

/// The prefixes of the private copies made in `/data/local/tmp` by a root
/// read: Google Messages' database (`axross-rcs-<16 hex>`, src/rcs.rs),
/// an app's data (`buddy-data-<16 hex>`, bootroot::backup_full /
/// restore_data) - and the checked copy of a root save of the editor
/// (`buddy-edit-<16 hex>`, edit::ROOT_STAGING).
pub const PRIVATE_COPY_PREFIXES: &[&str] = &["axross-rcs-", "buddy-data-", "buddy-edit-"];

/// Whether `name` (in `/data/local/tmp`) is one of this program's private
/// copies: a prefix of [`PRIVATE_COPY_PREFIXES`] and 16 lower-case hex
/// digits - or the fixed name 0.2.0-preview.1 used for an app's data
/// (`buddy-data-<package>.tar`).
pub fn is_private_copy(name: &[u8]) -> bool {
    let hex16 =
        |r: &[u8]| r.len() == 16 && r.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    PRIVATE_COPY_PREFIXES.iter().any(|p| {
        name.strip_prefix(p.as_bytes()).is_some_and(|r| {
            hex16(r)
                || (*p == "buddy-data-"
                    && r.strip_suffix(b".tar").is_some_and(|pkg| {
                        std::str::from_utf8(pkg).is_ok_and(crate::cmd::is_package)
                    }))
        })
    })
}

/// A fresh name for a private copy: `prefix` and 16 random hex digits
/// (unguessable: nothing can prepare a folder of that name first).
pub fn private_copy_name(prefix: &str) -> String {
    let mut b = [0u8; 8];
    if ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).is_err() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        b = (t ^ u64::from(std::process::id()).rotate_left(32)).to_le_bytes();
    }
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{prefix}{hex}")
}

/// The private copies this process is using right now (by name): a sweep
/// never removes them.
static HELD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A private copy in use: [`sweep_tmp`] and [`private_leftovers`] leave its
/// name alone until this is dropped.
#[derive(Debug)]
pub struct TmpHold(String);

impl TmpHold {
    pub fn new(name: &str) -> TmpHold {
        HELD.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(name.to_owned());
        TmpHold(name.to_owned())
    }

    pub fn name(&self) -> &str {
        &self.0
    }
}

impl Drop for TmpHold {
    fn drop(&mut self) {
        let mut h = HELD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(i) = h.iter().position(|n| n == &self.0) {
            h.swap_remove(i);
        }
    }
}

fn held(name: &[u8]) -> bool {
    HELD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|n| n.as_bytes() == name)
}

/// The private copies an earlier read left in `/data/local/tmp` (a cut
/// cable, a quit, a crash) that this process does not use: full paths.
/// Their names are checked by [`is_private_copy`], so a root `rm -rf` of
/// them is safe to write into a script.
pub fn private_leftovers(dev: &Device, cancel: &Cancel) -> Result<Vec<Vec<u8>>> {
    let ctl = Ctl::timeout(SHORT).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let list = s.list(b"/data/local/tmp", MAX_ENTRIES);
    if s.usable() {
        s.quit();
    }
    Ok(list?
        .into_iter()
        .filter(|e| is_private_copy(&e.name) && !held(&e.name))
        .map(|e| join(b"/data/local/tmp", &e.name))
        .collect())
}

/// The `su -c` script that removes `paths` (from [`private_leftovers`]:
/// names already checked); None when there is nothing to remove.
pub fn private_leftovers_script(paths: &[Vec<u8>]) -> Option<String> {
    let names: Vec<String> = paths
        .iter()
        .filter_map(|p| p.strip_prefix(b"/data/local/tmp/"))
        .filter(|n| is_private_copy(n))
        .map(|n| format!("/data/local/tmp/{}", String::from_utf8_lossy(n)))
        .collect();
    (!names.is_empty()).then(|| format!("rm -rf -- {}", names.join(" ")))
}

/// What a cut cable or a quit left in /data/local/tmp, removed: the live
/// view's phone recordings (`buddy-rec-*.mp4`, older than 10 minutes),
/// staged installs (`.buddy-install-*`, older than an hour) and - at any
/// age, unless this process uses them - the private copies of a root read
/// ([`is_private_copy`]: Google Messages' database, an app's data; review
/// 0.2.0 privacy M3, robustness M2) - never kept for whoever has ADB on
/// the phone next (012-privacy L3, 012-robustness L3). Runs when a phone is
/// opened and when a live view starts. A private copy still owned by root
/// (a read cut before it was given to the shell user) stays: the next root
/// read removes it with root ([`private_leftovers`]). Ages by the phone's
/// own clock. Returns how many went.
pub fn sweep_tmp(dev: &Device, cancel: &Cancel) -> Result<usize> {
    let now = dev
        .run_ok(&Cmd::new("date").lit("+%s"), &Ctl::timeout(SHORT))?
        .stdout_text()
        .trim()
        .parse::<i64>()
        .map_err(|_| AdbError::Fail("the phone did not say its time".into()))?;
    let ctl = Ctl::timeout(SHORT).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let list = s.list(b"/data/local/tmp", MAX_ENTRIES);
    if s.usable() {
        s.quit();
    }
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut private = Vec::new();
    for e in list? {
        let age = now - e.stat.mtime;
        let n = &e.name;
        if n.starts_with(b"buddy-rec-") && n.ends_with(b".mp4") && e.stat.is_file() && age > 600 {
            files.push(join(b"/data/local/tmp", n));
        // (a replace's checked copies, left by a quit or a cut cable:
        // review 0.2.2 confirmation, L-c)
        } else if (n.starts_with(b".buddy-install-") || n.starts_with(b".buddy-replace-"))
            && age > 3600
        {
            dirs.push(join(b"/data/local/tmp", n));
        } else if is_private_copy(n) && !held(n) {
            private.push(join(b"/data/local/tmp", n));
        }
    }
    let mut gone = files.len() + dirs.len();
    for (head, paths) in [
        (Cmd::new("rm").lit("-f").lit("--"), &files),
        (Cmd::new("rm").lit("-rf").lit("--"), &dirs),
    ] {
        for c in dev.with_paths(&head, paths)? {
            dev.run_ok(&c, &Ctl::timeout(SHORT).with_cancel(cancel))?;
        }
    }
    // (one by one: a copy root still owns fails alone, the rest go)
    for p in &private {
        let c = Cmd::new("rm").lit("-rf").lit("--").path(p)?;
        if dev
            .run(&c, &Ctl::timeout(SHORT).with_cancel(cancel))
            .is_ok_and(|o| o.status == 0)
        {
            gone += 1;
        }
    }
    Ok(gone)
}

/// The entry itself (a link as a link); None when it is not there.
pub fn lstat(dev: &Device, path: &[u8], cancel: &Cancel) -> Result<Option<FileStat>> {
    let ctl = Ctl::timeout(SHORT).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let r = s.lstat(path);
    if s.usable() {
        s.quit();
    }
    r
}

pub fn mkdir(dev: &Device, path: &[u8]) -> Result<()> {
    dev.run_ok(
        &Cmd::new("mkdir").lit("-p").lit("--").path(path)?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

/// Whether a delete may start at `path` (never a root of the system or of
/// the storage).
pub fn may_delete(path: &[u8]) -> bool {
    let n = normalize(path);
    n.len() > 1 && !NEVER_DELETE.contains(&n.as_slice()) && !storage_root(&n)
}

/// Each path's command run with a marker after it; each one's output (in
/// order, many paths per shell command).
pub(crate) fn sections(
    dev: &Device,
    paths: &[Vec<u8>],
    cancel: &Cancel,
    each: impl Fn(&[u8]) -> Result<Cmd>,
) -> Result<Vec<Vec<u8>>> {
    let mark = buddy_adb::shell::marker();
    let mut parts = Vec::with_capacity(paths.len());
    for p in paths {
        parts.push(each(p)?.then(Cmd::new("echo").arg(&mark)?));
    }
    let sep = format!("{mark}\n").into_bytes();
    let mut out = Vec::with_capacity(paths.len());
    for c in dev.joined(parts) {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let o = dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(600)).with_cancel(cancel),
        )?;
        let mut rest: &[u8] = &o.stdout;
        while let Some(i) = rest.windows(sep.len()).position(|w| w == sep.as_slice()) {
            out.push(rest[..i].to_vec());
            rest = &rest[i + sep.len()..];
        }
    }
    if out.len() != paths.len() {
        return Err(AdbError::Fail("the phone's answer was incomplete".into()));
    }
    Ok(out)
}

/// A path as the phone sees it: where it leads (`readlink -f`, links
/// followed) and which file or folder it is (`stat -L -c %d:%i`: device
/// and inode - one folder under two names, a bind mount included, is
/// one identity).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Real {
    /// Empty where the phone could not say.
    pub path: Vec<u8>,
    /// None where the phone could not say (not there, or an old phone
    /// without `stat -c`).
    pub id: Option<(u64, u64)>,
}

impl Real {
    /// Whether two paths are one file or folder: by identity where both
    /// are known, else by the resolved paths.
    pub fn same(&self, o: &Real) -> bool {
        match (self.id, o.id) {
            (Some(a), Some(b)) => a == b,
            _ => !self.path.is_empty() && normalize(&self.path) == normalize(&o.path),
        }
    }
}

/// `dev:ino` as `stat -c %d:%i` prints it.
fn parse_id(o: &[u8]) -> Option<(u64, u64)> {
    let t = String::from_utf8_lossy(o);
    let (d, i) = t.trim().split_once(':')?;
    Some((d.parse().ok()?, i.parse().ok()?))
}

/// What each path is on the phone (see [`Real`]), in order.
pub fn resolve(dev: &Device, paths: &[Vec<u8>], cancel: &Cancel) -> Result<Vec<Real>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let links = sections(dev, paths, cancel, |p| {
        Cmd::new("readlink").lit("-f").lit("--").path(p)
    })?;
    let ids = sections(dev, paths, cancel, |p| {
        Cmd::new("stat")
            .lit("-L")
            .lit("-c")
            .lit("%d:%i")
            .lit("--")
            .path(p)
    })?;
    Ok(links
        .into_iter()
        .zip(ids)
        .map(|(l, i)| Real {
            path: l.strip_suffix(b"\n").unwrap_or(&l).to_vec(),
            id: parse_id(&i),
        })
        .collect())
}

/// The roots whose identity a removable path must not have: the
/// system's and the storage's, under their usual names.
const ROOTS_BY_ID: &[&[u8]] = &[
    b"/",
    b"/data",
    b"/data/media",
    b"/data/media/0",
    b"/storage",
    b"/storage/emulated",
    b"/storage/emulated/0",
    b"/sdcard",
];

/// The one check before anything on the phone is removed (a delete, the
/// sources of a move): refused when a path is a root of the system or of
/// the storage - as given ([`may_delete`]), as the phone resolves it
/// (`readlink -f`: `/proc/self/root/sdcard`, a link made in
/// /data/local/tmp), and by identity (`stat -L`: a mount view such as
/// `/mnt/user/0/emulated/0` is the storage itself, though no link leads
/// there - 012-security L1, L2). Ok: what each path is.
pub fn check_removable(dev: &Device, paths: &[Vec<u8>], cancel: &Cancel) -> Result<Vec<Real>> {
    let refuse = |p: &[u8]| {
        AdbError::Refused(format!(
            "{} is never deleted or moved (a root of the system or of the storage)",
            buddy_adb::text::show_bytes(p, 200)
        ))
    };
    for p in paths {
        if !may_delete(p) {
            return Err(refuse(p));
        }
    }
    let mut all: Vec<Vec<u8>> = paths.to_vec();
    all.extend(ROOTS_BY_ID.iter().map(|r| r.to_vec()));
    let real = resolve(dev, &all, cancel)?;
    let (mine, roots) = real.split_at(paths.len());
    let root_ids: Vec<(u64, u64)> = roots.iter().filter_map(|r| r.id).collect();
    for (p, r) in paths.iter().zip(mine) {
        // (an empty answer: a path that is not there - nothing to resolve)
        if !r.path.is_empty() && !may_delete(&r.path) {
            return Err(refuse(p));
        }
        if r.id.is_some_and(|id| root_ids.contains(&id)) {
            return Err(refuse(p));
        }
    }
    Ok(mine.to_vec())
}

/// Deletes files and folders (recursively). The caller has asked (gate B).
/// Each path is checked by [`check_removable`]; the deletes go in as few
/// commands as fit, and before each one the phone's transport is checked
/// to still be this phone (M6).
pub fn delete(dev: &Device, paths: &[Vec<u8>], cancel: &Cancel) -> Result<()> {
    for p in paths {
        if !may_delete(p) {
            return Err(AdbError::Refused(format!(
                "{} is never deleted",
                buddy_adb::text::show_bytes(p, 200)
            )));
        }
    }
    dev.still_same(cancel)?;
    check_removable(dev, paths, cancel)?;
    let head = Cmd::new("rm").lit("-rf").lit("--");
    for c in dev.with_paths(&head, paths)? {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dev.still_same(cancel)?;
        dev.run_ok(
            &c,
            &Ctl::timeout(Duration::from_secs(3600)).with_cancel(cancel),
        )?;
    }
    Ok(())
}

/// Whether two names differ only in case (`photo.JPG`, `photo.jpg`) - or
/// in what else the widest fold takes as one name (`Straße`, `STRASSE`;
/// NFC and NFD: [`crate::fold::Fold::Phone`]). The renames that use it
/// check the identity too.
pub fn case_only(a: &[u8], b: &[u8]) -> bool {
    let f = crate::fold::Fold::Phone;
    a != b && f.key_bytes(a) == f.key_bytes(b)
}

/// Renames `from` to `to`; refused when `to` exists - unless `to` is
/// `from` itself under a name that differs only in case (the shared
/// storage ignores case: `photo.JPG` -> `photo.jpg` finds the file
/// itself), which goes through a temporary name in two steps
/// (012-correctness F9). Each step is checked: a step `mv -n` skipped
/// (toybox says 0) puts the file back under its old name; a cut between
/// them names the temporary file in the error, and the folder's next
/// listing gives it its new name ([`list_finishing`]: 012-confirmation N4).
pub fn rename(dev: &Device, from: &[u8], to: &[u8]) -> Result<()> {
    let ctl = Ctl::timeout(SHORT);
    if stat(dev, to, &ctl)?.is_some() {
        let same_folder = normalize(&parent(from)) == normalize(&parent(to));
        let itself = same_folder && case_only(base_name(from), base_name(to)) && {
            let r = resolve(dev, &[from.to_vec(), to.to_vec()], &Cancel::new())?;
            r[0].id.is_some() && r[0].same(&r[1])
        };
        if !itself {
            return Err(AdbError::Refused("the new name exists already".into()));
        }
        return rename_in_two(dev, from, to, &ctl);
    }
    dev.run_ok(
        &Cmd::new("mv").lit("-n").lit("--").path(from)?.path(to)?,
        &ctl,
    )?;
    Ok(())
}

/// The start of a case-only rename's temporary name.
const RENAME_TAG: &[u8] = b".buddy-rename-";

/// A case-only rename's temporary name beside `from`:
/// `.buddy-rename-<12 hex>.<new name>` (the new name only while the whole
/// fits a name's 255 bytes): a rename cut half-way is finished from it.
fn rename_tmp(from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut n = RENAME_TAG.to_vec();
    n.extend_from_slice(&buddy_adb::shell::marker().as_bytes()[..12]);
    let new = base_name(to);
    if n.len() + 1 + new.len() <= 255 {
        n.push(b'.');
        n.extend_from_slice(new);
    }
    join(&parent(from), &n)
}

/// A temporary name of a case-only rename, with or without the new name in
/// it. It starts with a dot, but it is a file of the user's: the panes show
/// it also while they hide hidden files.
pub fn is_rename_temp(name: &[u8]) -> bool {
    name.strip_prefix(RENAME_TAG)
        .and_then(|r| r.get(..12))
        .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit))
}

/// The new name a case-only rename's temporary name carries (None: not
/// one, or one without it).
pub fn rename_left(name: &[u8]) -> Option<&[u8]> {
    let rest = name.strip_prefix(RENAME_TAG)?;
    let (hex, rest) = (rest.get(..12)?, rest.get(12..)?);
    if !hex.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let new = rest.strip_prefix(b".")?;
    (!new.is_empty() && !new.contains(&b'/') && new != b"." && new != b"..").then_some(new)
}

/// `mv -n from tmp`, then `mv -n tmp to`, each checked.
fn rename_in_two(dev: &Device, from: &[u8], to: &[u8], ctl: &Ctl) -> Result<()> {
    let tmp = rename_tmp(from, to);
    let shown = buddy_adb::text::show_bytes(&tmp, 200);
    let half = |e: Option<AdbError>| {
        let why = e.as_ref().map(|e| format!("{e}; ")).unwrap_or_default();
        let msg = format!(
            "{why}the rename stopped half-way: the file may be left as {shown} - \
             it gets its new name when this folder is listed again"
        );
        match e {
            Some(e) if e.is_connection() => AdbError::Lost(msg),
            _ => AdbError::Fail(msg),
        }
    };
    let mv = |a: &[u8], b: &[u8]| -> Result<()> {
        dev.run_ok(&Cmd::new("mv").lit("-n").lit("--").path(a)?.path(b)?, ctl)?;
        Ok(())
    };
    match mv(from, &tmp) {
        Ok(()) => {}
        // (whether it moved is unknown)
        Err(e) if e.is_connection() || e == AdbError::Timeout => return Err(half(Some(e))),
        Err(e) => return Err(e),
    }
    match stat(dev, &tmp, ctl) {
        Ok(Some(_)) => {}
        // (skipped: the file is where it was)
        Ok(None) => return Err(AdbError::Fail("not renamed".into())),
        Err(e) => return Err(half(Some(e))),
    }
    if let Err(e) = mv(&tmp, to)
        && (e.is_connection() || e == AdbError::Timeout)
    {
        return Err(half(Some(e)));
    }
    match stat(dev, &tmp, ctl) {
        Ok(None) => Ok(()),
        Err(e) => Err(half(Some(e))),
        // (the second step skipped or refused - something took the new
        // name meanwhile: back to the old one)
        Ok(Some(_)) => {
            let _ = mv(&tmp, from);
            match stat(dev, &tmp, ctl) {
                Ok(None) => Err(AdbError::Refused(
                    "the new name was taken meanwhile: the old name is kept".into(),
                )),
                Ok(Some(_)) => Err(half(None)),
                Err(e) => Err(half(Some(e))),
            }
        }
    }
}

/// A folder's entries as [`list`], after case-only renames cut half-way
/// in it are finished: each `.buddy-rename-<hex>.<name>` whose new name is
/// free there (as the folder compares names) goes to it with `mv -n`
/// (012-confirmation N4). Where one can't, it stays and is listed. After
/// any try the folder is listed anew: the command of the cut rename may
/// still have been running on the phone and have moved the file first - our
/// `mv` then fails, and the first listing's hidden name is no longer true.
pub fn list_finishing(dev: &Device, dir: &[u8], ctl: &Ctl) -> Result<Vec<RemoteEntry>> {
    let entries = list(dev, dir, ctl)?;
    if !entries.iter().any(|e| rename_left(&e.name).is_some()) {
        return Ok(entries);
    }
    let fold = crate::transfer::phone_fold(dir);
    let taken: std::collections::HashSet<Vec<u8>> =
        entries.iter().map(|e| fold.key_bytes(&e.name)).collect();
    let mut tried = false;
    for e in &entries {
        let Some(new) = rename_left(&e.name) else {
            continue;
        };
        if taken.contains(&fold.key_bytes(new)) {
            continue;
        }
        let c = Cmd::new("mv")
            .lit("-n")
            .lit("--")
            .path(&join(dir, &e.name))?
            .path(&join(dir, new))?;
        tried = true;
        match dev.run_ok(&c, ctl) {
            Err(e) if e.is_connection() => return Err(e),
            _ => {}
        }
    }
    if !tried {
        return Ok(entries);
    }
    list(dev, dir, ctl)
}

pub use crate::transfer::{
    Conflict, Copied, FileError, Opts, Progress, Report, pull, pull_many, pull_with, push,
    push_many, push_with,
};

pub(crate) fn mtime_secs(m: &fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// A file of this computer that could not be read or written: that
/// file's error, never the connection's (012-correctness F4).
pub(crate) fn local_err(p: &Path, e: std::io::Error) -> AdbError {
    AdbError::Local(format!("{}: {e}", p.display()))
}

/// `.buddy-part-<hex>` beside the target on this computer: a short name of
/// its own (a part named after a file of 231-255 bytes was longer than a
/// name may be: 012-correctness F4).
pub(crate) fn part_path(dst: &Path) -> PathBuf {
    dst.with_file_name(format!(".buddy-part-{}", &buddy_adb::shell::marker()[..16]))
}

/// `.buddy-part-<hex>` beside the target on the phone, the same for the
/// same file (target, size, time) in every run (chaos BUG-05): a rerun
/// after an unplug finds a part uploaded whole and puts it in place instead
/// of leaving it behind and uploading it again; a partial one it writes
/// over. A short name of its own, whatever the target's length (F4).
pub(crate) fn remote_part(dst: &[u8], size: u64, mtime: i64) -> Vec<u8> {
    // FNV-1a 64: stable across runs and versions (no secret involved)
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in dst
        .iter()
        .copied()
        .chain(size.to_le_bytes())
        .chain(mtime.to_le_bytes())
    {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    join(&parent(dst), format!(".buddy-part-{h:016x}").as_bytes())
}

/// The phone's name for a local path (its last component as bytes).
pub(crate) fn remote_name(p: &Path) -> Result<Vec<u8>> {
    let n = p
        .file_name()
        .ok_or_else(|| AdbError::Refused("a path without a name".into()))?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(n.as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        Ok(n.to_string_lossy().into_owned().into_bytes())
    }
}

/// A phone name as a name on this computer; true when it had to change.
pub fn local_name(n: &[u8]) -> (std::ffi::OsString, bool) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        if n.is_empty() || n == b"." || n == b".." {
            return ("_".into(), true);
        }
        (std::ffi::OsString::from_vec(n.to_vec()), false)
    }
    #[cfg(not(unix))]
    {
        let (s, changed) = windows_name(n);
        (s.into(), changed)
    }
}

/// A phone name as a Windows file name: characters Windows refuses and
/// trailing dots and spaces replaced, and the device names (`CON`, `NUL`,
/// `COM1`, `aux.txt`, ...) given a `_` in front; true when it changed.
pub fn windows_name(n: &[u8]) -> (String, bool) {
    let s = String::from_utf8_lossy(n);
    let mut changed = matches!(s, std::borrow::Cow::Owned(_));
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                changed = true;
                '_'
            } else {
                c
            }
        })
        .collect();
    while out.ends_with('.') || out.ends_with(' ') {
        out.pop();
        changed = true;
    }
    if out.is_empty() {
        out.push('_');
        changed = true;
    }
    // the part before the first dot, trailing spaces ignored (as Windows)
    let stem = out
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.chars().count() == 4
        && stem
            .chars()
            .nth(3)
            .is_some_and(|c| c.is_ascii_digit() || "¹²³".contains(c)));
    if reserved {
        out.insert(0, '_');
        changed = true;
    }
    (out, changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaos BUG-05: a part's name is the same for the same file in every
    /// run, and another for another size or time.
    #[test]
    fn part_names_are_stable_per_file() {
        let a = remote_part(b"/sdcard/Music/a.mp3", 10, 1_700_000_000);
        assert_eq!(a, remote_part(b"/sdcard/Music/a.mp3", 10, 1_700_000_000));
        assert!(a.starts_with(b"/sdcard/Music/.buddy-part-"), "{a:?}");
        assert_eq!(a.len(), b"/sdcard/Music/.buddy-part-".len() + 16);
        // (a name of 255 bytes: the part's stays short - 012-correctness F4)
        let long = [b'x'; 255];
        let p = remote_part(&join(b"/sdcard", &long), 1, 1);
        assert!(base_name(&p).len() < 40);
        assert_ne!(a, remote_part(b"/sdcard/Music/a.mp3", 11, 1_700_000_000));
        assert_ne!(a, remote_part(b"/sdcard/Music/a.mp3", 10, 1_700_000_001));
        assert_ne!(a, remote_part(b"/sdcard/Music/b.mp3", 10, 1_700_000_000));
    }

    #[test]
    fn paths() {
        assert_eq!(join(b"/sdcard", b"a"), b"/sdcard/a");
        assert_eq!(join(b"/", b"a"), b"/a");
        assert_eq!(parent(b"/sdcard/a"), b"/sdcard");
        assert_eq!(parent(b"/sdcard"), b"/");
        assert_eq!(parent(b"/"), b"/");
        assert_eq!(base_name(b"/a/b/"), b"b");
    }

    #[test]
    fn roots_are_never_deleted() {
        for p in [
            &b"/"[..],
            b"/sdcard/",
            b"/sdcard/../data",
            b"/storage/emulated/0/.",
            b"//system",
        ] {
            assert!(!may_delete(p), "{}", String::from_utf8_lossy(p));
        }
        assert!(may_delete(b"/sdcard/Download/x"));
    }
}
