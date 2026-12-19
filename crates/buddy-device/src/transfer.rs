//! Copying both ways, fast for big trees (SPEC section 3.5):
//!
//! - a plan first (the totals for the progress), folders made before files -
//!   on the phone with one `mkdir -p` for many folders;
//! - the files on N lanes (default 4), each with a `sync:` connection of its
//!   own: one slow phone round trip no longer waits for the next file;
//! - uploads land under a part name and are renamed in batches (one shell
//!   command for up to 64 files), then checked with STAT;
//! - modification times kept both ways, so a later sync sees them equal;
//! - the first error stops the other lanes; cancel is looked at per chunk -
//!   or, for the file manager ([`Opts::keep_going`]), an error of one file
//!   (refused by the phone, a local file that can't be written) is noted in
//!   the report and the others go on; only the connection's end stops all;
//! - [`Opts::record`] lists every file copied whole (for a move: only those
//!   sources are deleted, after they are verified).

use std::collections::VecDeque;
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
    /// Copy under a free name: `name (2).ext`, `name (3).ext`, ... (the
    /// top item of a copy; inside a folder made under a new name nothing
    /// clashes - a file that does anyway is left alone).
    Rename,
}

/// How a transfer runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opts {
    pub conflict: Conflict,
    pub lanes: usize,
    /// An error of one file is noted and the others go on.
    pub keep_going: bool,
    /// The files copied whole are listed ([`Copied`]).
    pub record: bool,
}

impl Opts {
    pub fn new(conflict: Conflict) -> Opts {
        Opts {
            conflict,
            lanes: LANES,
            keep_going: false,
            record: false,
        }
    }

    /// The file manager's: errors per file, copies listed.
    pub fn manager(conflict: Conflict) -> Opts {
        Opts {
            keep_going: true,
            record: true,
            ..Opts::new(conflict)
        }
    }
}

/// A file copied whole: its two places, its size and its source's time
/// (a move checks both again before it removes the source: 012-robustness
/// M2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    pub pc: PathBuf,
    pub phone: Vec<u8>,
    pub size: u64,
    /// The source's modification time as it was listed.
    pub mtime: i64,
    /// Its name was given a number (one name with another of the job's
    /// on the target): a move hashes it whatever the job's size.
    pub collided: bool,
}

/// One file's error in a transfer that went on ([`Opts::keep_going`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileError {
    /// The file (for display: cleaned).
    pub path: String,
    pub why: String,
}

/// The most file errors a report keeps (the rest are counted).
pub const MAX_ERRORS: usize = 1000;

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
    /// Names that had to change on this computer (not valid here), or
    /// were given a free name ([`Conflict::Rename`]).
    pub renamed: u64,
    /// The files that failed, each with why (at most [`MAX_ERRORS`]).
    pub errors: Vec<FileError>,
    /// Errors beyond [`MAX_ERRORS`].
    pub errors_more: u64,
    /// Sources a move removed (after their copies were verified).
    pub deleted: u64,
    /// Files whose copy was checked by SHA-256 as well as by size.
    pub hashed: u64,
    /// Links and device nodes inside a folder that were left where they
    /// are (never followed): a move's folder stays for them
    /// (012-robustness I3).
    pub left: u64,
}

impl Report {
    pub fn add(&mut self, o: &Report) {
        self.files += o.files;
        self.folders += o.folders;
        self.bytes += o.bytes;
        self.skipped += o.skipped;
        self.renamed += o.renamed;
        self.deleted += o.deleted;
        self.hashed += o.hashed;
        self.left += o.left;
        self.errors_more += o.errors_more;
        for e in &o.errors {
            self.error(e.path.clone(), e.why.clone());
        }
    }

    /// Notes one file's error.
    pub fn error(&mut self, path: String, why: String) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(FileError { path, why });
        } else {
            self.errors_more += 1;
        }
    }

    /// The files that failed, all told.
    pub fn failed(&self) -> u64 {
        self.errors.len() as u64 + self.errors_more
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
        /// Its name was given a number: another one of the job's names is
        /// the same name on this computer (case, or mapped).
        collided: bool,
    },
    Push {
        src: PathBuf,
        dst: Vec<u8>,
        size: u64,
        mtime: i64,
        /// Its name was given a number: another one of the job's names is
        /// the same name on the phone's storage (case).
        collided: bool,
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
    File {
        skipped: bool,
        bytes: u64,
        copied: Option<Copied>,
    },
    Current(String),
    /// One file failed (the transfer goes on).
    Error {
        path: String,
        why: String,
        bytes: u64,
    },
}

/// Why a lane stopped working on an item.
enum Stop {
    /// This file only: noted, the next one goes ([`Opts::keep_going`]).
    File(AdbError),
    /// The connection or a cancel: everything stops.
    All(AdbError),
}

impl From<AdbError> for Stop {
    fn from(e: AdbError) -> Stop {
        Stop::All(e)
    }
}

/// A sync answer's error: a file's own (refused, not there, this
/// computer's file that can't be written) or the connection's. (After a
/// local write error the connection is out of step: the sync layer marks
/// it broken, and the lane opens another - 012-correctness F8.)
fn sync_err(e: AdbError) -> Stop {
    match e {
        AdbError::Fail(_) | AdbError::NotFound(_) | AdbError::Refused(_) | AdbError::Local(_) => {
            Stop::File(e)
        }
        e => Stop::All(e),
    }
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

/// Puts a finished part file of this computer in place. `over`: the
/// target may be replaced (it was there, and the conflict rule said so);
/// else the name is claimed only while it is free - a hard link fails
/// when the name was taken meanwhile (another job, a lane: 012-robustness
/// L2), where a rename would replace it. Where the file system has no
/// hard links (FAT, exFAT), a free name is renamed onto after a check.
pub fn place_local(part: &Path, dst: &Path, over: bool) -> std::io::Result<()> {
    if over {
        return fs::rename(part, dst);
    }
    match fs::hard_link(part, dst) {
        Ok(()) => {
            let _ = fs::remove_file(part);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "the name was taken meanwhile (by another copy): this one is not put there",
        )),
        Err(_) if fs::symlink_metadata(dst).is_ok() => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "the name was taken meanwhile (by another copy): this one is not put there",
        )),
        Err(_) => fs::rename(part, dst),
    }
}

/// Whether a copy to a target with `target_mtime` goes ahead.
pub fn goes(conflict: Conflict, src_mtime: i64, target_mtime: Option<i64>) -> bool {
    match (conflict, target_mtime) {
        (_, None) => true,
        (Conflict::Skip | Conflict::Rename, Some(_)) => false,
        (Conflict::Overwrite, Some(_)) => true,
        (Conflict::Newer, Some(t)) => src_mtime > t + SAME_TIME,
    }
}

/// Runs the files on `lanes` lanes; progress on this thread. The report
/// and the files copied so far are kept in `report` and `copied` also
/// when it ends with an error (a cancel, the cable: 012-robustness L1).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_lanes(
    dev: &Device,
    items: Vec<FileItem>,
    opts: &Opts,
    cancel: &Cancel,
    progress: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
    copied: &mut Vec<Copied>,
    report: &mut Report,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let lanes = opts.lanes.clamp(1, 16).min(items.len());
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
                    let r = lane(dev, &q, &m, opts, cancel, lanes);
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
                Msg::File {
                    skipped,
                    bytes,
                    copied: c,
                } => {
                    progress.files_done += 1;
                    if skipped {
                        report.skipped += 1;
                        progress.bytes_done += bytes;
                    } else {
                        report.files += 1;
                        report.bytes += bytes;
                    }
                    if let Some(c) = c {
                        copied.push(c);
                    }
                }
                Msg::Current(c) => progress.current = c,
                Msg::Error { path, why, bytes } => {
                    progress.files_done += 1;
                    // (its bytes counted as done: the bar still ends full)
                    progress.bytes_done += bytes;
                    report.error(path, why);
                }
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
    Ok(())
}

/// A part waiting to be put in place.
struct Pending {
    part: Vec<u8>,
    dst: Vec<u8>,
    size: u64,
    src: PathBuf,
    mtime: i64,
    collided: bool,
    /// The target was there and may be replaced (else `mv -n`: the name
    /// is claimed only while free - 012-robustness L2).
    over: bool,
}

fn lane(
    dev: &Device,
    q: &Receiver<FileItem>,
    m: &Sender<Msg>,
    opts: &Opts,
    cancel: &Cancel,
    lanes: usize,
) -> Result<()> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    // (each new connection of a transfer: still this phone? M6)
    dev.still_same(cancel)?;
    let mut sync = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut renames: Vec<Pending> = Vec::new();
    let r = (|| -> Result<()> {
        let mut window: VecDeque<Slot> = VecDeque::new();
        loop {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            if !sync.usable() {
                dev.still_same(cancel)?;
                sync = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
                // (requests asked on the old connection are gone)
                window.iter_mut().for_each(|s| s.asked = None);
            }
            if window.is_empty() {
                match q.recv() {
                    Ok(item) => window.push_back(Slot { item, asked: None }),
                    Err(_) => break,
                }
            }
            // runs of small pulls: their requests sent ahead, one round
            // trip for a run (only while the other lanes have work: a
            // lane does not hoard the queue)
            while window.len() < AHEAD && q.len() > lanes && window.back().is_some_and(small_pull) {
                match q.try_recv() {
                    Ok(item) => window.push_back(Slot { item, asked: None }),
                    Err(_) => break,
                }
            }
            for s in window.iter_mut() {
                if s.asked.is_some() || !small_pull(s) || !sync.usable() {
                    continue;
                }
                let FileItem::Pull {
                    src, dst, mtime, ..
                } = &s.item
                else {
                    continue;
                };
                let there = local_mtime(dst);
                if goes(opts.conflict, *mtime, there) {
                    if sync.recv_ask(src).is_err() {
                        break;
                    }
                    s.asked = Some(there);
                }
            }
            if !sync.usable() {
                dev.still_same(cancel)?;
                sync = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
                window.iter_mut().for_each(|s| s.asked = None);
            }
            let Some(Slot { item, asked }) = window.pop_front() else {
                break;
            };
            let (shown, size) = match &item {
                FileItem::Pull { src, size, .. } => (buddy_adb::text::show_bytes(src, 200), *size),
                FileItem::Push { src, size, .. } => (src.display().to_string(), *size),
            };
            let _ = m.send(Msg::Current(shown.clone()));
            let mut sent = 0u64;
            let r = one(
                dev,
                &mut sync,
                item,
                m,
                opts,
                cancel,
                &ctl,
                &mut renames,
                &mut sent,
                asked,
            );
            match r {
                Ok(()) => {}
                Err(Stop::File(e)) if opts.keep_going => {
                    let _ = m.send(Msg::Error {
                        path: shown,
                        why: e.to_string(),
                        bytes: size.saturating_sub(sent),
                    });
                }
                Err(Stop::File(e) | Stop::All(e)) => return Err(e),
            }
        }
        finish_renames(dev, &mut sync, &mut renames, m, opts, cancel, &ctl)
    })();
    if r.is_err() && !renames.is_empty() && dev.still_same(&Cancel::new()).is_ok() {
        // (part files of this lane are removed again)
        let parts: Vec<Vec<u8>> = renames.iter().map(|p| p.part.clone()).collect();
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

/// How many requests a lane sends ahead.
const AHEAD: usize = 16;
/// Pulls up to this size are asked ahead (a big file is a run of its own).
const SMALL_PULL: u64 = 1 << 20;

/// An item of a lane's window; `asked`: its RECV is sent already (with
/// the local file's mtime then seen).
struct Slot {
    item: FileItem,
    asked: Option<Option<i64>>,
}

fn small_pull(s: &Slot) -> bool {
    matches!(&s.item, FileItem::Pull { size, .. } if *size <= SMALL_PULL)
}

/// One file of a lane. `sent`: its bytes counted so far (a failed file's
/// rest is counted by the caller).
#[allow(clippy::too_many_arguments)]
fn one(
    dev: &Device,
    sync: &mut Sync,
    item: FileItem,
    m: &Sender<Msg>,
    opts: &Opts,
    cancel: &Cancel,
    ctl: &Ctl,
    renames: &mut Vec<Pending>,
    sent: &mut u64,
    asked: Option<Option<i64>>,
) -> std::result::Result<(), Stop> {
    let conflict = opts.conflict;
    match item {
        FileItem::Pull {
            src,
            dst,
            size,
            mtime,
            collided,
        } => {
            let there = match asked {
                Some(t) => t,
                None => local_mtime(&dst),
            };
            // (asked ahead: decided then, its answer is on the way)
            if asked.is_none() && !goes(conflict, mtime, there) {
                let _ = m.send(Msg::File {
                    skipped: true,
                    bytes: size,
                    copied: None,
                });
                return Ok(());
            }
            let part = part_path(&dst);
            let file = match fs::File::create(&part) {
                Ok(f) => f,
                Err(e) => {
                    if asked.is_some() {
                        // (its answer is never read)
                        sync.abandon();
                    }
                    return Err(Stop::File(local_err(&part, e)));
                }
            };
            let mut w = BufWriter::new(file);
            let mut last = 0;
            let mut prog = |n: u64| {
                let _ = m.send(Msg::Bytes(n - last));
                last = n;
            };
            let got = if asked.is_some() {
                sync.recv_answer(&mut w, &mut prog)
            } else {
                sync.recv(&src, &mut w, &mut prog)
            };
            *sent = last;
            let got = got.map_err(sync_err).and_then(|n| {
                w.flush().map_err(|e| Stop::File(local_err(&part, e)))?;
                Ok(n)
            });
            drop(w);
            match got {
                Ok(n) => {
                    // a file that changed between its listing and its copy
                    // (a download, a recording still written): copied as it
                    // was, but never counted as whole - a move keeps its
                    // source (012-robustness M2)
                    let whole = sync.size_is(size, n);
                    place_local(&part, &dst, there.is_some()).map_err(|e| {
                        let _ = fs::remove_file(&part);
                        Stop::File(local_err(&dst, e))
                    })?;
                    set_mtime(&dst, mtime);
                    if !whole {
                        *sent = size;
                        return Err(Stop::File(AdbError::Refused(format!(
                            "changed on the phone while it was copied ({n} bytes, listed {size}): the copy is kept, the phone's file too"
                        ))));
                    }
                    // (the bytes were counted as they came)
                    let _ = m.send(Msg::File {
                        skipped: false,
                        bytes: n,
                        copied: opts.record.then(|| Copied {
                            pc: dst.clone(),
                            phone: src.clone(),
                            size: n,
                            mtime,
                            collided,
                        }),
                    });
                    *sent = size;
                    let _ = m.send(Msg::Bytes(0));
                    Ok(())
                }
                Err(e) => {
                    let _ = fs::remove_file(&part);
                    Err(e)
                }
            }
        }
        FileItem::Push {
            src,
            dst,
            size,
            mtime,
            collided,
        } => {
            let stamp = mtime.clamp(0, u32::MAX as i64);
            let part = remote_part(&dst, size, stamp);
            // (the target and its part file asked in one round trip)
            let mut both = sync
                .stat_many(&[dst.as_slice(), part.as_slice()])
                .map_err(sync_err)?;
            let part_st = both.pop().flatten();
            let target = both.pop().flatten();
            if let Some(st) = target
                && st.is_dir()
            {
                return Err(Stop::File(AdbError::Refused(format!(
                    "a folder is in the place of {}",
                    buddy_adb::text::show_bytes(&dst, 200)
                ))));
            }
            if !goes(conflict, mtime, target.map(|t| t.mtime)) {
                let _ = m.send(Msg::File {
                    skipped: true,
                    bytes: size,
                    copied: None,
                });
                return Ok(());
            }
            // a part of this very file uploaded whole by an earlier run (the
            // cable went before its rename): put in place, not uploaded
            // again (chaos BUG-05)
            let whole = match part_st {
                Some(st) => !st.is_dir() && sync.size_is(st.size, size) && st.mtime == stamp,
                None => false,
            };
            let n = if whole {
                let _ = m.send(Msg::Bytes(size));
                *sent = size;
                size
            } else {
                let file = fs::File::open(&src).map_err(|e| Stop::File(local_err(&src, e)))?;
                let mut r = BufReader::new(file);
                let mut last = 0;
                let n = sync.send(&part, 0o644, stamp as u32, &mut r, &mut |n| {
                    let _ = m.send(Msg::Bytes(n - last));
                    last = n;
                });
                *sent = last;
                n.map_err(sync_err)?
            };
            // (counted again by its rename: what is left of it is told then)
            *sent = size;
            renames.push(Pending {
                part,
                dst,
                size: n,
                src,
                mtime,
                collided,
                over: target.is_some(),
            });
            // (put in place soon: by count, and by bytes)
            let pending: u64 = renames.iter().map(|p| p.size).sum();
            if renames.len() >= RENAME_BATCH || pending >= RENAME_BYTES {
                finish_renames(dev, sync, renames, m, opts, cancel, ctl)?;
            }
            Ok(())
        }
    }
}

/// The part files renamed to their names in one command, then checked.
fn finish_renames(
    dev: &Device,
    sync: &mut Sync,
    renames: &mut Vec<Pending>,
    m: &Sender<Msg>,
    opts: &Opts,
    cancel: &Cancel,
    ctl: &Ctl,
) -> Result<()> {
    if renames.is_empty() {
        return Ok(());
    }
    // one `mv` per file, as many per command as fit (counted in bytes:
    // long names made the old 64-at-once command longer than adb takes);
    // `-n` onto a name that was free: never onto another job's file
    // and each file's own token after its `mv`: counted only by the job
    // whose command put it there (012-robustness L2)
    let mark = buddy_adb::shell::marker();
    let mut parts = Vec::with_capacity(renames.len());
    for (k, p) in renames.iter().enumerate() {
        parts.push(
            Cmd::new("mv")
                .lit(if p.over { "-f" } else { "-n" })
                .lit("--")
                .path(&p.part)?
                .path(&p.dst)?
                .and(Cmd::new("echo").arg(&format!("{mark}-{k}"))?),
        );
    }
    let mut said: Vec<u8> = Vec::new();
    for c in dev.joined(parts) {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dev.still_same(cancel)?;
        let o = dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(120)).with_cancel(cancel),
        )?;
        said.extend_from_slice(&o.stdout);
    }
    let said: std::collections::HashSet<&[u8]> = said.split(|&c| c == b'\n').collect();
    if !sync.usable() {
        dev.still_same(cancel)?;
        *sync = Sync::open(&dev.adb, &dev.t, &dev.features, ctl)?;
    }
    let mut left = Vec::new();
    // (every target and part file asked together: a few round trips)
    let paths: Vec<&[u8]> = renames
        .iter()
        .flat_map(|p| [p.dst.as_slice(), p.part.as_slice()])
        .collect();
    let stats = sync.stat_many(&paths)?;
    drop(paths);
    for (k, p) in renames.drain(..).enumerate() {
        // (a v1 server's sizes are 32 bits: compared so - 012-correctness F7)
        let placed = match &stats[2 * k] {
            Some(st) => sync.size_is(st.size, p.size),
            None => false,
        };
        let mine = said.contains(format!("{mark}-{k}").as_bytes());
        let done = placed && mine && stats[2 * k + 1].is_none();
        if !done {
            let shown = buddy_adb::text::show_bytes(&p.dst, 200);
            if !opts.keep_going {
                return Err(AdbError::Fail(format!("{shown} could not be put in place")));
            }
            left.push(p.part);
            let _ = m.send(Msg::Error {
                path: shown,
                why: "could not be put in place (or the name was taken meanwhile)".into(),
                bytes: 0,
            });
            continue;
        }
        let _ = m.send(Msg::File {
            skipped: false,
            bytes: p.size,
            copied: opts.record.then_some(Copied {
                pc: p.src,
                phone: p.dst,
                size: p.size,
                mtime: p.mtime,
                collided: p.collided,
            }),
        });
    }
    if !left.is_empty() {
        // (a part that was not put in place is not left behind)
        let head = Cmd::new("rm").lit("-f").lit("--");
        for c in dev.with_paths(&head, &left)? {
            let _ = dev.run(&c, &Ctl::timeout(SHORT));
        }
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
    let opts = Opts {
        lanes,
        ..Opts::new(conflict)
    };
    pull_with(dev, remote, local_dir, &opts, cancel, on_progress).map(|(r, _)| r)
}

/// As [`pull`], run as `opts` says; with the files copied whole when
/// [`Opts::record`] asks for them.
pub fn pull_with(
    dev: &Device,
    remote: &[u8],
    local_dir: &Path,
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<(Report, Vec<Copied>)> {
    let mut report = Report::default();
    let mut copied = Vec::new();
    pull_many(
        dev,
        &[remote.to_vec()],
        local_dir,
        opts,
        cancel,
        on_progress,
        &mut report,
        &mut copied,
    )?;
    Ok((report, copied))
}

/// Files and folders from the phone into the local folder `local_dir`, one
/// plan for all of them: names that are one name on this computer (case,
/// or mapped for Windows) get a number across every source of the job, so
/// no two files of a job go to one target and no lane overwrites
/// another's (012-robustness M3, 012-correctness F2). The report and the
/// files copied so far stay in `report` and `copied` when it ends with an
/// error (012-robustness L1).
#[allow(clippy::too_many_arguments)]
pub fn pull_many(
    dev: &Device,
    remotes: &[Vec<u8>],
    local_dir: &Path,
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
    copied: &mut Vec<Copied>,
) -> Result<()> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut items = Vec::new();
    // the target folder's names so far (the sources' top names)
    let mut top_taken = std::collections::HashSet::new();
    // (every source asked in a few round trips; an error ends the job
    // cleanly: the connection is not used again)
    let refs: Vec<&[u8]> = remotes.iter().map(|r| r.as_slice()).collect();
    let stats = s.stat_many(&refs)?;
    for (remote, st) in remotes.iter().zip(stats) {
        let st = st.ok_or_else(|| AdbError::NotFound(buddy_adb::text::show_bytes(remote, 200)))?;
        let (name, renamed) = local_name(base_name(remote));
        // (a name this computer may take as another's: hashed in a move)
        let unsure = Fold::LOCAL.unsure_os(&name);
        let (name, renumbered) = unique_local(&mut top_taken, name);
        report.renamed += (renamed || renumbered) as u64;
        let mut top = local_dir.join(&name);
        if opts.conflict == Conflict::Rename && fs::symlink_metadata(&top).is_ok() {
            top = local_dir.join(free_local_name(local_dir, &name));
            report.renamed += 1;
        }
        if st.is_dir() {
            let mut stack = vec![(remote.to_vec(), top, unsure)];
            while let Some((rdir, ldir, unsure)) = stack.pop() {
                if cancel.is_cancelled() {
                    return Err(AdbError::Cancelled);
                }
                dirs.push(ldir.clone());
                // names that end up the same here (mapped, or only
                // differing in case where that is one name) get a number:
                // never two files into one (buddy review 1, L5)
                let mut taken = std::collections::HashSet::new();
                for e in s.list(&rdir, MAX_ENTRIES)? {
                    if items.len() + dirs.len() + stack.len() >= MAX_ITEMS {
                        return Err(AdbError::TooLarge(
                            "the folder tree (over a million entries)",
                        ));
                    }
                    if !e.stat.is_dir() && !e.stat.is_file() {
                        // (symlinks and device nodes inside a folder are
                        // left: a pull of /dev/zero never ends)
                        report.left += 1;
                        continue;
                    }
                    let (n, renamed) = local_name(&e.name);
                    let unsure = unsure || Fold::LOCAL.unsure_os(&n);
                    let (n, renumbered) = unique_local(&mut taken, n);
                    report.renamed += (renamed || renumbered) as u64;
                    let src = join(&rdir, &e.name);
                    if e.stat.is_dir() {
                        stack.push((src, ldir.join(n), unsure));
                    } else if e.stat.is_file() {
                        items.push(FileItem::Pull {
                            src,
                            dst: ldir.join(n),
                            size: e.stat.size,
                            mtime: e.stat.mtime,
                            collided: renumbered || unsure,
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
                collided: renumbered || unsure,
            });
        } else {
            return Err(AdbError::Refused("not a regular file or folder".into()));
        }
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
    run_lanes(
        dev,
        items,
        opts,
        cancel,
        &mut p,
        on_progress,
        copied,
        report,
    )
}

/// `name`, or `name (2)`, `name (3)`, ... - the first that is not in
/// `dir` on this computer.
// (worker only: buddy-device is never called by the GUI thread)
pub fn free_local_name(dir: &Path, name: &std::ffi::OsStr) -> std::ffi::OsString {
    let s = name.to_string_lossy().into_owned();
    let (stem, ext) = split_ext(&s);
    for k in 2..10_000 {
        let c = std::ffi::OsString::from(format!("{stem} ({k}){ext}"));
        if fs::symlink_metadata(dir.join(&c)).is_err() {
            return c;
        }
    }
    std::ffi::OsString::from(format!(
        "{stem} ({}){ext}",
        &buddy_adb::shell::marker()[..8]
    ))
}

/// A name's stem and extension (`.tar.gz` counts as `.gz`; a leading dot
/// is part of the stem: `.profile`).
pub fn split_ext(s: &str) -> (&str, &str) {
    match s.rfind('.') {
        Some(i) if i > 0 => (&s[..i], &s[i..]),
        _ => (s, ""),
    }
}

/// The same name with ` (k)` before its extension, as bytes.
pub fn numbered(name: &[u8], k: u32) -> Vec<u8> {
    let (stem, ext) = match name.iter().rposition(|&c| c == b'.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, &b""[..]),
    };
    let mut out = stem.to_vec();
    out.extend_from_slice(format!(" ({k})").as_bytes());
    out.extend_from_slice(ext);
    out
}

/// A free name for `name` in the phone's folder `dir` (asked with STAT).
pub fn free_remote_name(s: &mut Sync, dir: &[u8], name: &[u8]) -> Result<Vec<u8>> {
    for k in 2..10_000 {
        let c = numbered(name, k);
        if s.stat(&join(dir, &c))?.is_none() {
            return Ok(c);
        }
    }
    Err(AdbError::Refused("no free name".into()))
}

pub use crate::fold::Fold;

/// Whether names differing only in case are one name on this computer
/// (how they compare: [`Fold::LOCAL`]).
pub const CASE_BLIND: bool = cfg!(any(windows, target_os = "macos"));

/// Whether names differing only in case are one name in the phone's
/// folder `dir`: the shared storage (FUSE or sdcardfs: `/sdcard`,
/// `/storage`, the `/mnt` views, `/data/media`) ignores case on every
/// current Android; `/data` (ext4, f2fs) does not. Anything else counts
/// as case-blind: a name given a number there costs less than a file lost.
pub fn phone_case_blind(dir: &[u8]) -> bool {
    let n = crate::files::normalize(dir);
    let under =
        |root: &[u8]| n == root || (n.starts_with(root) && n.get(root.len()) == Some(&b'/'));
    !(under(b"/data") && !under(b"/data/media"))
}

/// How names compare in the phone's folder `dir` ([`phone_case_blind`]:
/// the storage folds case fully and normalises - 012-confirmation N1).
pub fn phone_fold(dir: &[u8]) -> Fold {
    if phone_case_blind(dir) {
        Fold::Phone
    } else {
        Fold::Exact
    }
}

fn unique_local(
    taken: &mut std::collections::HashSet<String>,
    n: std::ffi::OsString,
) -> (std::ffi::OsString, bool) {
    unique_name(taken, n, Fold::LOCAL)
}

/// `n`, or `n (2)`, `n (3)`, ... when the name is taken in this folder
/// (`taken`: the folder's names so far, as [`Fold::key_os`] keeps them;
/// `fold`: how the folder compares names - `true` for the widest).
pub fn unique_name(
    taken: &mut std::collections::HashSet<String>,
    n: std::ffi::OsString,
    fold: impl Into<Fold>,
) -> (std::ffi::OsString, bool) {
    let fold = fold.into();
    if taken.insert(fold.key_os(&n)) {
        return (n, false);
    }
    let s = n.to_string_lossy().into_owned();
    let (stem, ext) = split_ext(&s);
    for k in 2.. {
        let c = std::ffi::OsString::from(format!("{stem} ({k}){ext}"));
        if taken.insert(fold.key_os(&c)) {
            return (c, true);
        }
    }
    unreachable!()
}

/// A phone name, or the same with ` (k)`, free among `taken` (folded as
/// the folder's file system compares names: [`Fold::key_bytes`]); true
/// when it changed.
pub fn unique_bytes(
    taken: &mut std::collections::HashSet<Vec<u8>>,
    n: &[u8],
    fold: impl Into<Fold>,
) -> (Vec<u8>, bool) {
    let fold = fold.into();
    if taken.insert(fold.key_bytes(n)) {
        return (n.to_vec(), false);
    }
    for k in 2.. {
        let c = numbered(n, k);
        if taken.insert(fold.key_bytes(&c)) {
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
    let opts = Opts {
        lanes,
        ..Opts::new(conflict)
    };
    push_with(dev, local, remote_dir, &opts, cancel, on_progress).map(|(r, _)| r)
}

/// As [`push`], run as `opts` says; with the files copied whole when
/// [`Opts::record`] asks for them.
pub fn push_with(
    dev: &Device,
    local: &Path,
    remote_dir: &[u8],
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<(Report, Vec<Copied>)> {
    let mut report = Report::default();
    let mut copied = Vec::new();
    push_many(
        dev,
        &[local.to_path_buf()],
        remote_dir,
        opts,
        cancel,
        on_progress,
        &mut report,
        &mut copied,
    )?;
    Ok((report, copied))
}

/// Files and folders of this computer into the phone's folder
/// `remote_dir`, one plan for all of them: in the phone's shared storage
/// names that are one name there ([`phone_fold`]: case, full case
/// folding, NFC and NFD) get a number, per folder and across every source
/// of the job - `README` and `readme`, `Straße` and `STRASSE` never
/// overwrite each other there (012-robustness M3, 012-correctness F2,
/// 012-confirmation N1). The report and the files copied so far stay in
/// `report` and `copied` when it ends with an error.
#[allow(clippy::too_many_arguments)]
pub fn push_many(
    dev: &Device,
    locals: &[PathBuf],
    remote_dir: &[u8],
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
    copied: &mut Vec<Copied>,
) -> Result<()> {
    let mut dirs: Vec<Vec<u8>> = Vec::new();
    let mut items = Vec::new();
    let fold = phone_fold(remote_dir);
    let mut top_taken = std::collections::HashSet::new();
    let mut s: Option<Sync> = None;
    for local in locals {
        let meta = fs::symlink_metadata(local).map_err(|e| local_err(local, e))?;
        let rname = remote_name(local)?;
        // (a name the phone may take as another's: hashed in a move)
        let unsure = fold.unsure(&rname);
        let (name, renumbered) = unique_bytes(&mut top_taken, &rname, fold);
        report.renamed += renumbered as u64;
        let mut top = join(remote_dir, &name);
        if opts.conflict == Conflict::Rename {
            if s.is_none() {
                let ctl = Ctl::timeout(SHORT).with_cancel(cancel);
                s = Some(Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?);
            }
            let sy = s.as_mut().expect("opened");
            if sy.stat(&top)?.is_some() {
                top = join(remote_dir, &free_remote_name(sy, remote_dir, &name)?);
                report.renamed += 1;
            }
        }
        if meta.is_dir() {
            let mut stack = vec![(local.to_path_buf(), top, unsure)];
            while let Some((ldir, rdir, unsure)) = stack.pop() {
                if cancel.is_cancelled() {
                    return Err(AdbError::Cancelled);
                }
                dirs.push(rdir.clone());
                let mut taken = std::collections::HashSet::new();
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
                    if !m.is_dir() && !m.is_file() {
                        report.left += 1;
                        continue;
                    }
                    let rname = remote_name(&path)?;
                    let unsure = unsure || fold.unsure(&rname);
                    let (n, renumbered) = unique_bytes(&mut taken, &rname, fold);
                    report.renamed += renumbered as u64;
                    let dst = join(&rdir, &n);
                    if m.is_dir() {
                        stack.push((path, dst, unsure));
                    } else {
                        items.push(FileItem::Push {
                            src: path,
                            dst,
                            size: m.len(),
                            mtime: mtime_secs(&m),
                            collided: renumbered || unsure,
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
                collided: renumbered || unsure,
            });
        } else {
            return Err(AdbError::Refused("not a regular file or folder".into()));
        }
    }
    if let Some(sy) = s
        && sy.usable()
    {
        sy.quit();
    }
    mkdir_many(dev, &dirs, cancel)?;
    report.folders += dirs.len() as u64;
    let mut p = Progress {
        files_total: items.len() as u64,
        bytes_total: items.iter().map(FileItem::size).sum(),
        ..Default::default()
    };
    on_progress(&p);
    run_lanes(
        dev,
        items,
        opts,
        cancel,
        &mut p,
        on_progress,
        copied,
        report,
    )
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
