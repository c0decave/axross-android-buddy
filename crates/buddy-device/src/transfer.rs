//! Copying both ways, fast for big trees (SPEC section 3.5):
//!
//! - a plan first (the totals for the progress), folders made before files -
//!   on the phone with one `mkdir -p` for many folders;
//! - the files on N lanes (default 4), each with a `sync:` connection of its
//!   own: one slow phone round trip no longer waits for the next file;
//! - uploads land under a part name and are renamed in batches (one shell
//!   command for up to 64 files), then checked with STAT;
//! - modification times kept both ways, so a later sync sees them equal;
//! - the first error stops the other lanes; cancel is looked at per chunk.

use std::fs;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use buddy_adb::sync::Sync;
use buddy_adb::{AdbError, Cancel, Ctl, Result};
use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::files::{
    MAX_ENTRIES, STALL, base_name, join, local_err, local_name, mtime_secs, part_path, remote_name,
    remote_part,
};
use crate::{Cmd, Device, SHORT};

/// When the target exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Skip,
    Overwrite,
    /// Overwrite only when the source is newer (by more than 2 s).
    Newer,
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

impl Report {
    pub fn add(&mut self, o: &Report) {
        self.files += o.files;
        self.folders += o.folders;
        self.bytes += o.bytes;
        self.skipped += o.skipped;
        self.renamed += o.renamed;
    }
}

/// The lanes a transfer uses by default.
pub const LANES: usize = 4;
/// Part files uploaded before they are put in place (the commands that
/// do it are cut by bytes: [`Device::batch_bytes`]).
const RENAME_BATCH: usize = 64;
/// ... and at most this many bytes of them wait (chaos BUG-05).
const RENAME_BYTES: u64 = 32 * 1024 * 1024;
/// The most files and folders one transfer takes (a hostile or huge tree
/// is refused before it fills the memory: buddy review 1, L3).
pub const MAX_ITEMS: usize = 1_000_000;
/// Times within this are the same (FAT keeps two seconds).
pub const SAME_TIME: i64 = 2;

#[derive(Clone, Debug)]
pub(crate) enum FileItem {
    Pull {
        src: Vec<u8>,
        dst: PathBuf,
        size: u64,
        mtime: i64,
    },
    Push {
        src: PathBuf,
        dst: Vec<u8>,
        size: u64,
        mtime: i64,
    },
}

impl FileItem {
    fn size(&self) -> u64 {
        match self {
            FileItem::Pull { size, .. } | FileItem::Push { size, .. } => *size,
        }
    }
}

/// What the lanes tell the caller's thread.
enum Msg {
    Bytes(u64),
    File { skipped: bool, bytes: u64 },
    Current(String),
}

/// Makes folders on the phone, many in one `mkdir -p`.
pub fn mkdir_many(dev: &Device, dirs: &[Vec<u8>], cancel: &Cancel) -> Result<()> {
    let head = Cmd::new("mkdir").lit("-p").lit("--");
    for c in dev.with_paths(&head, dirs)? {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dev.still_same(cancel)?;
        dev.run_ok(
            &c,
            &Ctl::timeout(Duration::from_secs(60)).with_cancel(cancel),
        )?;
    }
    Ok(())
}

fn set_mtime(path: &Path, secs: i64) {
    if secs <= 0 {
        return;
    }
    if let Ok(f) = fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(UNIX_EPOCH + Duration::from_secs(secs as u64));
    }
}

fn local_mtime(path: &Path) -> Option<i64> {
    fs::metadata(path).ok().map(|m| mtime_secs(&m))
}

/// Whether a copy to a target with `target_mtime` goes ahead.
fn goes(conflict: Conflict, src_mtime: i64, target_mtime: Option<i64>) -> bool {
    match (conflict, target_mtime) {
        (_, None) => true,
        (Conflict::Skip, Some(_)) => false,
        (Conflict::Overwrite, Some(_)) => true,
        (Conflict::Newer, Some(t)) => src_mtime > t + SAME_TIME,
    }
}

/// Runs the files on `lanes` lanes; progress on this thread.
pub(crate) fn run_lanes(
    dev: &Device,
    items: Vec<FileItem>,
    conflict: Conflict,
    lanes: usize,
    cancel: &Cancel,
    progress: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report> {
    let mut report = Report::default();
    if items.is_empty() {
        return Ok(report);
    }
    let lanes = lanes.clamp(1, 16).min(items.len());
    let (qtx, qrx) = unbounded();
    for it in items {
        let _ = qtx.send(it);
    }
    drop(qtx);
    let (mtx, mrx) = unbounded::<Msg>();
    let results: Vec<Result<()>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..lanes)
            .map(|_| {
                let (q, m) = (qrx.clone(), mtx.clone());
                scope.spawn(move || {
                    let r = lane(dev, &q, &m, conflict, cancel);
                    if r.is_err() {
                        // the first error stops the others
                        cancel.cancel();
                    }
                    r
                })
            })
            .collect();
        drop(mtx);
        // (the progress, here: the caller's callback is not Sync)
        for msg in mrx.iter() {
            match msg {
                Msg::Bytes(n) => progress.bytes_done += n,
                Msg::File { skipped, bytes } => {
                    progress.files_done += 1;
                    if skipped {
                        report.skipped += 1;
                        progress.bytes_done += bytes;
                    } else {
                        report.files += 1;
                        report.bytes += bytes;
                    }
                }
                Msg::Current(c) => progress.current = c,
            }
            on_progress(progress);
        }
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(Err(AdbError::Cancelled)))
            .collect()
    });
    // the first real error, else a cancel
    let mut cancelled = false;
    for r in results {
        match r {
            Err(AdbError::Cancelled) => cancelled = true,
            Err(e) => return Err(e),
            Ok(()) => {}
        }
    }
    if cancelled {
        return Err(AdbError::Cancelled);
    }
    Ok(report)
}

fn lane(
    dev: &Device,
    q: &Receiver<FileItem>,
    m: &Sender<Msg>,
    conflict: Conflict,
    cancel: &Cancel,
) -> Result<()> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    // (each new connection of a transfer: still this phone? M6)
    dev.still_same(cancel)?;
    let mut sync = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut renames: Vec<(Vec<u8>, Vec<u8>, u64)> = Vec::new();
    let r = (|| -> Result<()> {
        while let Ok(item) = q.recv() {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            if !sync.usable() {
                dev.still_same(cancel)?;
                sync = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
            }
            match item {
                FileItem::Pull {
                    src,
                    dst,
                    size,
                    mtime,
                } => {
                    let _ = m.send(Msg::Current(buddy_adb::text::show_bytes(&src, 200)));
                    if !goes(conflict, mtime, local_mtime(&dst)) {
                        let _ = m.send(Msg::File {
                            skipped: true,
                            bytes: size,
                        });
                        continue;
                    }
                    let part = part_path(&dst);
                    let file = fs::File::create(&part).map_err(|e| local_err(&part, e))?;
                    let mut w = BufWriter::new(file);
                    let mut last = 0;
                    let got = sync.recv(&src, &mut w, &mut |n| {
                        let _ = m.send(Msg::Bytes(n - last));
                        last = n;
                    });
                    let got = got.and_then(|n| {
                        w.flush().map_err(|e| local_err(&part, e))?;
                        Ok(n)
                    });
                    drop(w);
                    match got {
                        Ok(n) => {
                            fs::rename(&part, &dst).map_err(|e| {
                                let _ = fs::remove_file(&part);
                                local_err(&dst, e)
                            })?;
                            set_mtime(&dst, mtime);
                            // (the bytes were counted as they came)
                            let _ = m.send(Msg::File {
                                skipped: false,
                                bytes: n,
                            });
                            let _ = m.send(Msg::Bytes(0));
                        }
                        Err(e) => {
                            let _ = fs::remove_file(&part);
                            return Err(e);
                        }
                    }
                }
                FileItem::Push {
                    src,
                    dst,
                    size,
                    mtime,
                } => {
                    let _ = m.send(Msg::Current(src.display().to_string()));
                    let target = sync.stat(&dst)?;
                    if let Some(st) = target
                        && st.is_dir()
                    {
                        return Err(AdbError::Refused(format!(
                            "a folder is in the place of {}",
                            buddy_adb::text::show_bytes(&dst, 200)
                        )));
                    }
                    if !goes(conflict, mtime, target.map(|t| t.mtime)) {
                        let _ = m.send(Msg::File {
                            skipped: true,
                            bytes: size,
                        });
                        continue;
                    }
                    let stamp = mtime.clamp(0, u32::MAX as i64);
                    let part = remote_part(&dst, size, stamp);
                    // a part of this very file uploaded whole by an earlier
                    // run (the cable went before its rename): put in place,
                    // not uploaded again (chaos BUG-05)
                    let whole = sync
                        .stat(&part)?
                        .is_some_and(|st| !st.is_dir() && st.size == size && st.mtime == stamp);
                    let sent = if whole {
                        let _ = m.send(Msg::Bytes(size));
                        size
                    } else {
                        let file = fs::File::open(&src).map_err(|e| local_err(&src, e))?;
                        let mut r = BufReader::new(file);
                        let mut last = 0;
                        sync.send(&part, 0o644, stamp as u32, &mut r, &mut |n| {
                            let _ = m.send(Msg::Bytes(n - last));
                            last = n;
                        })?
                    };
                    renames.push((part, dst, sent));
                    // (put in place soon: by count, and by bytes)
                    let pending: u64 = renames.iter().map(|(_, _, n)| *n).sum();
                    if renames.len() >= RENAME_BATCH || pending >= RENAME_BYTES {
                        finish_renames(dev, &mut sync, &mut renames, m, cancel, &ctl)?;
                    }
                }
            }
        }
        finish_renames(dev, &mut sync, &mut renames, m, cancel, &ctl)
    })();
    if r.is_err() && !renames.is_empty() && dev.still_same(&Cancel::new()).is_ok() {
        // (part files of this lane are removed again)
        let parts: Vec<Vec<u8>> = renames.iter().map(|(p, _, _)| p.clone()).collect();
        let head = Cmd::new("rm").lit("-f").lit("--");
        if let Ok(cmds) = dev.with_paths(&head, &parts) {
            for c in cmds {
                let _ = dev.run(&c, &Ctl::timeout(SHORT));
            }
        }
    }
    if sync.usable() {
        sync.quit();
    }
    r
}

/// The part files renamed to their names in one command, then checked.
fn finish_renames(
    dev: &Device,
    sync: &mut Sync,
    renames: &mut Vec<(Vec<u8>, Vec<u8>, u64)>,
    m: &Sender<Msg>,
    cancel: &Cancel,
    ctl: &Ctl,
) -> Result<()> {
    if renames.is_empty() {
        return Ok(());
    }
    // one `mv` per file, as many per command as fit (counted in bytes:
    // long names made the old 64-at-once command longer than adb takes)
    let mut parts = Vec::with_capacity(renames.len());
    for (part, dst, _) in renames.iter() {
        parts.push(Cmd::new("mv").lit("-f").lit("--").path(part)?.path(dst)?);
    }
    for c in dev.joined(parts) {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dev.still_same(cancel)?;
        dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(120)).with_cancel(cancel),
        )?;
    }
    if !sync.usable() {
        dev.still_same(cancel)?;
        *sync = Sync::open(&dev.adb, &dev.t, &dev.features, ctl)?;
    }
    for (part, dst, size) in renames.drain(..) {
        let done =
            sync.stat(&dst)?.is_some_and(|st| st.size == size) && sync.stat(&part)?.is_none();
        if !done {
            return Err(AdbError::Fail(format!(
                "{} could not be put in place",
                buddy_adb::text::show_bytes(&dst, 200)
            )));
        }
        let _ = m.send(Msg::File {
            skipped: false,
            bytes: size,
        });
    }
    Ok(())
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
    pull_lanes(dev, remote, local_dir, conflict, LANES, cancel, on_progress)
}

pub fn pull_lanes(
    dev: &Device,
    remote: &[u8],
    local_dir: &Path,
    conflict: Conflict,
    lanes: usize,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut report = Report::default();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut items = Vec::new();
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
            dirs.push(ldir.clone());
            // names that end up the same here (mapped, or only differing in
            // case where that is one name) get a number: never two files
            // into one (buddy review 1, L5)
            let mut taken = std::collections::HashSet::new();
            for e in s.list(&rdir, MAX_ENTRIES)? {
                if items.len() + dirs.len() + stack.len() >= MAX_ITEMS {
                    return Err(AdbError::TooLarge(
                        "the folder tree (over a million entries)",
                    ));
                }
                let (n, renamed) = local_name(&e.name);
                let (n, renumbered) = unique_local(&mut taken, n);
                report.renamed += (renamed || renumbered) as u64;
                let src = join(&rdir, &e.name);
                if e.stat.is_dir() {
                    stack.push((src, ldir.join(n)));
                } else if e.stat.is_file() {
                    items.push(FileItem::Pull {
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
        items.push(FileItem::Pull {
            src: remote.to_vec(),
            dst: top,
            size: st.size,
            mtime: st.mtime,
        });
    } else {
        return Err(AdbError::Refused("not a regular file or folder".into()));
    }
    if s.usable() {
        s.quit();
    }
    for d in &dirs {
        fs::create_dir_all(d).map_err(|e| local_err(d, e))?;
    }
    report.folders += dirs.len() as u64;
    let mut p = Progress {
        files_total: items.len() as u64,
        bytes_total: items.iter().map(FileItem::size).sum(),
        ..Default::default()
    };
    on_progress(&p);
    let r = run_lanes(dev, items, conflict, lanes, cancel, &mut p, on_progress)?;
    report.add(&r);
    Ok(report)
}

/// Whether names differing only in case are one name on this computer.
pub const CASE_BLIND: bool = cfg!(any(windows, target_os = "macos"));

/// How a local name compares with others in its folder.
fn fold(n: &std::ffi::OsStr, case_blind: bool) -> String {
    let s = n.to_string_lossy();
    if case_blind {
        s.to_lowercase()
    } else {
        s.into_owned()
    }
}

fn unique_local(
    taken: &mut std::collections::HashSet<String>,
    n: std::ffi::OsString,
) -> (std::ffi::OsString, bool) {
    unique_name(taken, n, CASE_BLIND)
}

/// `n`, or `n (2)`, `n (3)`, ... when the name is taken in this folder
/// (`taken`: the folder's names so far, as [`fold`] keeps them).
pub fn unique_name(
    taken: &mut std::collections::HashSet<String>,
    n: std::ffi::OsString,
    case_blind: bool,
) -> (std::ffi::OsString, bool) {
    let fold = |n: &std::ffi::OsStr| fold(n, case_blind);
    if taken.insert(fold(&n)) {
        return (n, false);
    }
    let s = n.to_string_lossy().into_owned();
    let (stem, ext) = match s.rfind('.') {
        Some(i) if i > 0 => (&s[..i], &s[i..]),
        _ => (s.as_str(), ""),
    };
    for k in 2.. {
        let c = std::ffi::OsString::from(format!("{stem} ({k}){ext}"));
        if taken.insert(fold(&c)) {
            return (c, true);
        }
    }
    unreachable!()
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
    push_lanes(dev, local, remote_dir, conflict, LANES, cancel, on_progress)
}

pub fn push_lanes(
    dev: &Device,
    local: &Path,
    remote_dir: &[u8],
    conflict: Conflict,
    lanes: usize,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report> {
    let mut report = Report::default();
    let mut dirs: Vec<Vec<u8>> = Vec::new();
    let mut items = Vec::new();
    let meta = fs::symlink_metadata(local).map_err(|e| local_err(local, e))?;
    let top = join(remote_dir, &remote_name(local)?);
    if meta.is_dir() {
        let mut stack = vec![(local.to_path_buf(), top)];
        while let Some((ldir, rdir)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            dirs.push(rdir.clone());
            for e in fs::read_dir(&ldir).map_err(|e| local_err(&ldir, e))? {
                if items.len() + dirs.len() + stack.len() >= MAX_ITEMS {
                    return Err(AdbError::TooLarge(
                        "the folder tree (over a million entries)",
                    ));
                }
                let e = e.map_err(|e| local_err(&ldir, e))?;
                let path = e.path();
                // (not followed: a link out of the folder is not copied)
                let m = fs::symlink_metadata(&path).map_err(|e| local_err(&path, e))?;
                let dst = join(&rdir, &remote_name(&path)?);
                if m.is_dir() {
                    stack.push((path, dst));
                } else if m.is_file() {
                    items.push(FileItem::Push {
                        src: path,
                        dst,
                        size: m.len(),
                        mtime: mtime_secs(&m),
                    });
                }
            }
        }
    } else if meta.is_file() {
        items.push(FileItem::Push {
            src: local.to_path_buf(),
            dst: top,
            size: meta.len(),
            mtime: mtime_secs(&meta),
        });
    } else {
        return Err(AdbError::Refused("not a regular file or folder".into()));
    }
    mkdir_many(dev, &dirs, cancel)?;
    report.folders += dirs.len() as u64;
    let mut p = Progress {
        files_total: items.len() as u64,
        bytes_total: items.iter().map(FileItem::size).sum(),
        ..Default::default()
    };
    on_progress(&p);
    let r = run_lanes(dev, items, conflict, lanes, cancel, &mut p, on_progress)?;
    report.add(&r);
    Ok(report)
}

/// Seconds since the epoch of a time (0 before it).
pub fn secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicts() {
        assert!(goes(Conflict::Skip, 10, None));
        assert!(!goes(Conflict::Skip, 10, Some(1)));
        assert!(goes(Conflict::Overwrite, 1, Some(10)));
        assert!(goes(Conflict::Newer, 100, Some(10)));
        assert!(!goes(Conflict::Newer, 11, Some(10)));
        assert!(!goes(Conflict::Newer, 5, Some(10)));
    }
}
