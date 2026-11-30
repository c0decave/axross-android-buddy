//! Files on the phone: listings through the sync service only (never `ls`:
//! names with newlines or invalid UTF-8 round-trip), folder changes through
//! argv commands, transfers both ways with progress, cancel and an atomic
//! upload (a part file, then a rename).

use std::fs;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use buddy_adb::sync::{DirEntry, FileStat, Sync};
use buddy_adb::{AdbError, Cancel, Ctl, Result};

use crate::{Cmd, Device, SHORT};

/// The most entries a listing returns.
pub const MAX_ENTRIES: usize = 200_000;
/// A transfer fails after this long without a byte moving.
pub const STALL: Duration = Duration::from_secs(60);
/// Paths a delete must never start at.
const NEVER_DELETE: &[&[u8]] = &[
    b"/",
    b"/sdcard",
    b"/storage",
    b"/storage/emulated",
    b"/storage/emulated/0",
    b"/data",
    b"/system",
    b"/vendor",
    b"/product",
    b"/apex",
    b"/mnt",
];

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
    n.len() > 1 && !NEVER_DELETE.contains(&n.as_slice())
}

/// Deletes files and folders (recursively). The caller has asked (gate B).
pub fn delete(dev: &Device, paths: &[Vec<u8>], cancel: &Cancel) -> Result<()> {
    for p in paths {
        if !may_delete(p) {
            return Err(AdbError::Refused(format!(
                "{} is never deleted",
                buddy_adb::text::show_bytes(p, 200)
            )));
        }
    }
    for p in paths {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dev.run_ok(
            &Cmd::new("rm").lit("-rf").lit("--").path(p)?,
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

/// When the target exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Skip,
    Overwrite,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub files_done: u64,
    pub files_total: u64,
    /// The file now (for display; cleaned).
    pub current: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    pub skipped: u64,
    /// Names that had to change on this computer (not valid here).
    pub renamed: u64,
}

enum Item<S, D> {
    Dir(D),
    File {
        src: S,
        dst: D,
        size: u64,
        mtime: i64,
    },
}

/// A file or folder from the phone into the local folder `local_dir`.
pub fn pull(
    dev: &Device,
    remote: &[u8],
    local_dir: &Path,
    conflict: Conflict,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut report = Report::default();
    // the plan first (the totals for the progress)
    let mut plan: Vec<Item<Vec<u8>, PathBuf>> = Vec::new();
    let st = s
        .stat(remote)?
        .ok_or_else(|| AdbError::NotFound(buddy_adb::text::show_bytes(remote, 200)))?;
    let (name, renamed) = local_name(base_name(remote));
    report.renamed += renamed as u64;
    let top = local_dir.join(name);
    if st.is_dir() {
        let mut stack = vec![(remote.to_vec(), top)];
        while let Some((rdir, ldir)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            plan.push(Item::Dir(ldir.clone()));
            for e in s.list(&rdir, MAX_ENTRIES)? {
                let (n, renamed) = local_name(&e.name);
                report.renamed += renamed as u64;
                let src = join(&rdir, &e.name);
                if e.stat.is_dir() {
                    stack.push((src, ldir.join(n)));
                } else if e.stat.is_file() {
                    plan.push(Item::File {
                        src,
                        dst: ldir.join(n),
                        size: e.stat.size,
                        mtime: e.stat.mtime,
                    });
                }
                // (symlinks and device nodes inside a folder are left: a
                // pull of /dev/zero never ends)
            }
        }
    } else if st.is_file() {
        plan.push(Item::File {
            src: remote.to_vec(),
            dst: top,
            size: st.size,
            mtime: st.mtime,
        });
    } else {
        return Err(AdbError::Refused("not a regular file or folder".into()));
    }
    let mut p = Progress::default();
    for i in &plan {
        if let Item::File { size, .. } = i {
            p.files_total += 1;
            p.bytes_total += size;
        }
    }
    on_progress(&p);
    for item in plan {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        match item {
            Item::Dir(d) => {
                fs::create_dir_all(&d).map_err(|e| local_err(&d, e))?;
                report.folders += 1;
            }
            Item::File {
                src,
                dst,
                size,
                mtime: _,
            } => {
                p.current = buddy_adb::text::show_bytes(&src, 200);
                if dst.exists() && conflict == Conflict::Skip {
                    report.skipped += 1;
                    p.files_done += 1;
                    p.bytes_done += size;
                    on_progress(&p);
                    continue;
                }
                if !s.usable() {
                    s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
                }
                let part = part_path(&dst);
                let file = fs::File::create(&part).map_err(|e| local_err(&part, e))?;
                let mut w = BufWriter::new(file);
                let base = p.bytes_done;
                let r = s.recv(&src, &mut w, &mut |n| {
                    p.bytes_done = base + n;
                    on_progress(&p);
                });
                let r = r.and_then(|n| {
                    w.flush().map_err(|e| local_err(&part, e))?;
                    Ok(n)
                });
                drop(w);
                match r {
                    Ok(n) => {
                        fs::rename(&part, &dst).map_err(|e| {
                            let _ = fs::remove_file(&part);
                            local_err(&dst, e)
                        })?;
                        report.files += 1;
                        report.bytes += n;
                        p.files_done += 1;
                        p.bytes_done = base + n;
                        on_progress(&p);
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&part);
                        return Err(e);
                    }
                }
            }
        }
    }
    if s.usable() {
        s.quit();
    }
    Ok(report)
}

/// A file or folder from this computer into the phone's folder `remote_dir`.
pub fn push(
    dev: &Device,
    local: &Path,
    remote_dir: &[u8],
    conflict: Conflict,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut report = Report::default();
    let mut plan: Vec<Item<PathBuf, Vec<u8>>> = Vec::new();
    let meta = fs::symlink_metadata(local).map_err(|e| local_err(local, e))?;
    let name = remote_name(local)?;
    let top = join(remote_dir, &name);
    if meta.is_dir() {
        let mut stack = vec![(local.to_path_buf(), top)];
        while let Some((ldir, rdir)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            plan.push(Item::Dir(rdir.clone()));
            let rd = fs::read_dir(&ldir).map_err(|e| local_err(&ldir, e))?;
            for e in rd {
                let e = e.map_err(|e| local_err(&ldir, e))?;
                let path = e.path();
                // (not followed: a link out of the folder is not copied)
                let m = fs::symlink_metadata(&path).map_err(|e| local_err(&path, e))?;
                let dst = join(&rdir, &remote_name(&path)?);
                if m.is_dir() {
                    stack.push((path, dst));
                } else if m.is_file() {
                    plan.push(Item::File {
                        src: path,
                        dst,
                        size: m.len(),
                        mtime: mtime_secs(&m),
                    });
                }
            }
        }
    } else if meta.is_file() {
        plan.push(Item::File {
            src: local.to_path_buf(),
            dst: top,
            size: meta.len(),
            mtime: mtime_secs(&meta),
        });
    } else {
        return Err(AdbError::Refused("not a regular file or folder".into()));
    }
    let mut p = Progress::default();
    for i in &plan {
        if let Item::File { size, .. } = i {
            p.files_total += 1;
            p.bytes_total += size;
        }
    }
    on_progress(&p);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    for item in plan {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        match item {
            Item::Dir(d) => {
                mkdir(dev, &d)?;
                report.folders += 1;
            }
            Item::File {
                src,
                dst,
                size,
                mtime,
            } => {
                p.current = src.display().to_string();
                if !s.usable() {
                    s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
                }
                match s.stat(&dst)? {
                    Some(st) if st.is_dir() => {
                        return Err(AdbError::Refused(format!(
                            "a folder is in the place of {}",
                            buddy_adb::text::show_bytes(&dst, 200)
                        )));
                    }
                    Some(_) if conflict == Conflict::Skip => {
                        report.skipped += 1;
                        p.files_done += 1;
                        p.bytes_done += size;
                        on_progress(&p);
                        continue;
                    }
                    _ => {}
                }
                let file = fs::File::open(&src).map_err(|e| local_err(&src, e))?;
                let mut r = BufReader::new(file);
                let part = remote_part(&dst);
                let base = p.bytes_done;
                let sent = s.send(
                    &part,
                    0o644,
                    mtime.clamp(0, u32::MAX as i64) as u32,
                    &mut r,
                    &mut |n| {
                        p.bytes_done = base + n;
                        on_progress(&p);
                    },
                );
                let sent = match sent {
                    Ok(n) => n,
                    Err(e) => {
                        let _ = dev.run(
                            &Cmd::new("rm").lit("-f").lit("--").path(&part)?,
                            &Ctl::timeout(SHORT),
                        );
                        return Err(e);
                    }
                };
                dev.run_ok(
                    &Cmd::new("mv").lit("-f").lit("--").path(&part)?.path(&dst)?,
                    &Ctl::timeout(SHORT).with_cancel(cancel),
                )?;
                report.files += 1;
                report.bytes += sent;
                p.files_done += 1;
                on_progress(&p);
            }
        }
    }
    if s.usable() {
        s.quit();
    }
    Ok(report)
}

fn mtime_secs(m: &fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn local_err(p: &Path, e: std::io::Error) -> AdbError {
    AdbError::Io(format!("{}: {e}", p.display()))
}

/// `.name.buddy-part-<hex>` beside the target on this computer.
fn part_path(dst: &Path) -> PathBuf {
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    dst.with_file_name(format!(
        ".{name}.buddy-part-{}",
        &buddy_adb::shell::marker()[..12]
    ))
}

fn remote_part(dst: &[u8]) -> Vec<u8> {
    let dir = parent(dst);
    let mut name = b".".to_vec();
    name.extend_from_slice(base_name(dst));
    name.extend_from_slice(format!(".buddy-part-{}", &buddy_adb::shell::marker()[..12]).as_bytes());
    join(&dir, &name)
}

/// The phone's name for a local path (its last component as bytes).
fn remote_name(p: &Path) -> Result<Vec<u8>> {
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
        (out.into(), changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
