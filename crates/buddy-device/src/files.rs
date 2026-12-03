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

/// A storage root under one of these (a user's storage, an SD card):
/// `/storage/<x>`, `/storage/emulated/<n>`, `/mnt/media_rw/<x>`,
/// `/mnt/user/<n>`, `/mnt/user/<n>/<x>`, `/data/media/<n>`.
fn storage_root(n: &[u8]) -> bool {
    let parts: Vec<&[u8]> = n.split(|&c| c == b'/').filter(|p| !p.is_empty()).collect();
    matches!(
        parts.as_slice(),
        [b"storage", _]
            | [b"storage", b"emulated", _]
            | [b"mnt", b"media_rw", _]
            | [b"mnt", b"user", _]
            | [b"mnt", b"user", _, _]
            | [b"mnt", b"runtime", _, _]
            | [b"mnt", b"pass_through", _, _]
            | [b"data", b"media", _]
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

fn normalize(path: &[u8]) -> Vec<u8> {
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

/// What each path is on the phone (`readlink -f`: aliases such as
/// `/storage/self/primary` or `/mnt/sdcard` resolved), in order.
fn resolve_all(dev: &Device, paths: &[Vec<u8>], cancel: &Cancel) -> Result<Vec<Vec<u8>>> {
    let mark = buddy_adb::shell::marker();
    let mut parts = Vec::with_capacity(paths.len());
    for p in paths {
        parts.push(
            Cmd::new("readlink")
                .lit("-f")
                .lit("--")
                .path(p)?
                .then(Cmd::new("echo").arg(&mark)?),
        );
    }
    let mut out = Vec::with_capacity(paths.len());
    for c in dev.joined(parts) {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let o = dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(60)).with_cancel(cancel),
        )?;
        let sep = format!("{mark}\n").into_bytes();
        let mut rest: &[u8] = &o.stdout;
        while let Some(i) = rest.windows(sep.len()).position(|w| w == sep.as_slice()) {
            let one = &rest[..i];
            out.push(one.strip_suffix(b"\n").unwrap_or(one).to_vec());
            rest = &rest[i + sep.len()..];
        }
    }
    if out.len() != paths.len() {
        return Err(AdbError::Fail(
            "the paths could not be resolved on the phone".into(),
        ));
    }
    Ok(out)
}

/// Deletes files and folders (recursively). The caller has asked (gate B).
/// Each path is checked as given and as the phone resolves it; the
/// deletes go in as few commands as fit, and before each one the phone's
/// transport is checked to still be this phone (M6).
pub fn delete(dev: &Device, paths: &[Vec<u8>], cancel: &Cancel) -> Result<()> {
    let refuse = |p: &[u8]| {
        AdbError::Refused(format!(
            "{} is never deleted",
            buddy_adb::text::show_bytes(p, 200)
        ))
    };
    for p in paths {
        if !may_delete(p) {
            return Err(refuse(p));
        }
    }
    dev.still_same(cancel)?;
    for (p, real) in paths.iter().zip(resolve_all(dev, paths, cancel)?) {
        // (an empty answer: a path that is not there - nothing to resolve)
        if !real.is_empty() && !may_delete(&real) {
            return Err(refuse(p));
        }
    }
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

/// Renames `from` to `to`; refused when `to` exists.
pub fn rename(dev: &Device, from: &[u8], to: &[u8]) -> Result<()> {
    if stat(dev, to, &Ctl::timeout(SHORT))?.is_some() {
        return Err(AdbError::Refused("the new name exists already".into()));
    }
    dev.run_ok(
        &Cmd::new("mv").lit("-n").lit("--").path(from)?.path(to)?,
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

pub use crate::transfer::{
    Conflict, Copied, FileError, Opts, Progress, Report, pull, pull_with, push, push_with,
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
    dst.with_file_name(format!(
        ".buddy-part-{}",
        &buddy_adb::shell::marker()[..16]
    ))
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
    join(
        &parent(dst),
        format!(".buddy-part-{h:016x}").as_bytes(),
    )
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
