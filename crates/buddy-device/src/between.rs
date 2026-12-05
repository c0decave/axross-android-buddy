//! Phone to phone (0.2.0): files and folders of phone A copied or moved
//! into a folder of phone B, through this computer - without a file on it
//! where that is not needed.
//!
//! - One plan first: A's tree listed, the names folded as B's folder
//!   compares them ([`phone_fold`]: case, full case folding, NFC and NFD on
//!   the shared storage), per folder and across every source of the job -
//!   `README` and `readme` from two of A's folders never land on one name
//!   of B's (012-robustness M3, 012-confirmation N1). A name given a number
//!   is always hashed in the check.
//! - Each file streamed: A's `RECV` feeds B's `SEND` through a bounded
//!   buffer ([`CHUNKS`] blocks of at most 64 KiB) on two sync connections of
//!   a lane, the SHA-256 taken of the bytes as they pass. Nothing of it is
//!   written on this computer.
//! - On B under a part name of the job's own (two jobs never share one:
//!   012-robustness L2, review N-I6), put in place with `mv -n` onto a name
//!   that was free (`-f` where the conflict rule replaces) and the file's
//!   own token, then looked at with STAT (size).
//! - A file whose stream broke on B's side while B is still the same phone
//!   (a connection's hiccup) is sent once more from a private file of this
//!   computer (the spool: [`Spool`]), which is removed after; A is read once
//!   more for it, B gets it from the file.
//! - Checked ([`verify`]): B's size by STAT; the SHA-256 on both phones
//!   (`sha256sum`, or toybox's, or - a phone with neither - the file read
//!   back) against the stream's, while the job is at most
//!   [`fileops::hash_limit`] (and always for a name given a number).
//! - A move ([`move_between_into`]): both phones checked to be the ones
//!   asked about before anything starts and again before A loses anything;
//!   A's sources only when every copy went and verified, each looked at
//!   again first (size and time: 012-robustness M2); a root of A's system
//!   or storage is never moved, a link only inside its phone (012-security
//!   L1, L3).
//! - One phone on two connections (USB and Wi-Fi) is one phone: refused
//!   ([`same_phone`]) - its "copy" would be the file itself, and a move
//!   would remove the only one.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use buddy_adb::sync::Sync;
use buddy_adb::{AdbError, Cancel, Ctl, Result};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, unbounded};

use crate::fileops::{self, Source, hash_limit};
use crate::files::{self, MAX_ENTRIES, STALL, base_name, join, parent};
use crate::identity::{self, Identity};
use crate::transfer::{
    Conflict, MAX_ITEMS, Opts, Progress, Report, goes, mkdir_many, numbered, phone_fold,
    unique_bytes,
};
use crate::{Cmd, Device, SHORT};

/// Blocks of a file in flight between the two phones at most (each at
/// most 64 KiB: a lane holds about 1 MiB).
pub const CHUNKS: usize = 16;
/// Part files on B put in place by one command ...
const RENAME_BATCH: usize = 64;
/// ... and at most this many bytes of them wait.
const RENAME_BYTES: u64 = 32 * 1024 * 1024;

/// A file copied whole from A to B: its two places, its size, its source's
/// time as listed, and the SHA-256 of the bytes that went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub src: Vec<u8>,
    pub dst: Vec<u8>,
    pub size: u64,
    pub mtime: i64,
    /// Its name was given a number (one name with another on B): always
    /// hashed.
    pub collided: bool,
    /// The SHA-256 of the stream, lower-case hex.
    pub sha256: String,
}

/// Where a file goes when its stream to B broke and B is still there: a
/// private folder of this computer (made 0700 by the caller, never the
/// shared /tmp); None: such a file fails. `force`: every file goes this way
/// (the tests).
#[derive(Clone, Debug, Default)]
pub struct Spool {
    pub dir: Option<PathBuf>,
    pub force: bool,
}

/// Whether two devices are one phone: one transport, or the same
/// android_id and boot (one phone over USB and over Wi-Fi shows twice -
/// different serials, one storage). Without an android_id on either: the
/// boot, the hardware serial and the build all the same.
pub fn same_phone(a: &Device, ia: &Identity, b: &Device, ib: &Identity) -> bool {
    if a.t == b.t {
        return true;
    }
    match (&a.android_id, &b.android_id) {
        (Some(x), Some(y)) => x == y && ia.boot_id == ib.boot_id,
        _ => {
            !ia.boot_id.is_empty()
                && ia.boot_id == ib.boot_id
                && ia.serialno == ib.serialno
                && ia.fingerprint == ib.fingerprint
        }
    }
}

/// The two phones read and told apart: Err when they are one phone.
pub fn two_phones(a: &Device, b: &Device) -> Result<(Identity, Identity)> {
    let ia = identity::read(a)?;
    let ib = identity::read(b)?;
    if same_phone(a, &ia, b, &ib) {
        return Err(AdbError::Refused(ONE_PHONE.into()));
    }
    Ok((ia, ib))
}

/// Why a job between a phone and itself is refused.
pub const ONE_PHONE: &str = "the two panes show one phone (connected twice - over USB and over \
     Wi-Fi?): nothing was copied or removed. Copy inside it in one pane";

/// A free name on B for `name` in `dir` (a "Rename"): numbered until B has
/// no such name AND no other source of this plan was given it - the plan's
/// own names do not exist on B yet, so B's STAT alone would hand two
/// sources that fold together one name (review 0.2.0 correctness L2). The
/// name given is taken in `taken`.
fn free_name_on_b(
    s: &mut Sync,
    dir: &[u8],
    name: &[u8],
    taken: &mut HashSet<Vec<u8>>,
    fold: crate::transfer::Fold,
) -> Result<Vec<u8>> {
    for k in 2..10_000 {
        let c = numbered(name, k);
        let key = fold.key_bytes(&c);
        if taken.contains(&key) {
            continue;
        }
        if s.stat(&join(dir, &c))?.is_none() {
            taken.insert(key);
            return Ok(c);
        }
    }
    Err(AdbError::Refused("no free name".into()))
}

/// Whether `name` is a part file of this program's form: `.buddy-part-`
/// and 16 hex digits (the PC->phone push's and this module's own).
pub fn is_part_name(name: &[u8]) -> bool {
    name.len() == b".buddy-part-".len() + 16
        && name.starts_with(b".buddy-part-")
        && name[b".buddy-part-".len()..]
            .iter()
            .all(u8::is_ascii_hexdigit)
}

/// The most folders [`sweep_parts`] looks into for one job.
const SWEEP_FOLDERS: usize = 512;
/// A part file older than this (by the phone's clock) is no live job's.
const PART_AGE: i64 = 3600;

/// This program's part files left in `folders` on `dev` by a job that was
/// cut (B unplugged or out of Wi-Fi mid-copy: its parts stay hidden on B,
/// review 0.2.0 robustness L5), removed when older than an hour - a live
/// job's parts are written to or renamed within that. Folders that are
/// not there are skipped; at most [`SWEEP_FOLDERS`] are looked into.
/// Best effort: returns how many went.
pub fn sweep_parts(dev: &Device, folders: &[Vec<u8>], cancel: &Cancel) -> Result<usize> {
    let now = dev
        .run_ok(&Cmd::new("date").lit("+%s"), &Ctl::timeout(SHORT))?
        .stdout_text()
        .trim()
        .parse::<i64>()
        .map_err(|_| AdbError::Fail("the phone did not say its time".into()))?;
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut seen = HashSet::new();
    let mut old = Vec::new();
    for dir in folders {
        if seen.len() >= SWEEP_FOLDERS {
            break;
        }
        if !seen.insert(dir.clone()) {
            continue;
        }
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let Ok(list) = s.list(dir, MAX_ENTRIES) else {
            if !s.usable() {
                s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
            }
            continue;
        };
        for e in list {
            if is_part_name(&e.name) && e.stat.is_file() && now - e.stat.mtime > PART_AGE {
                old.push(join(dir, &e.name));
            }
        }
    }
    if s.usable() {
        s.quit();
    }
    for c in dev.with_paths(&Cmd::new("rm").lit("-f").lit("--"), &old)? {
        dev.run_ok(&c, &Ctl::timeout(SHORT).with_cancel(cancel))?;
    }
    Ok(old.len())
}

/// One file to copy.
#[derive(Clone, Debug)]
struct Item {
    src: Vec<u8>,
    dst: Vec<u8>,
    size: u64,
    mtime: i64,
    collided: bool,
}

/// The plan: A's sources listed, B's folders and files named.
fn plan(
    a: &Device,
    b: &Device,
    srcs: &[Vec<u8>],
    dest: &[u8],
    opts: &Opts,
    cancel: &Cancel,
    report: &mut Report,
) -> Result<(Vec<Vec<u8>>, Vec<Item>)> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut sa = Sync::open(&a.adb, &a.t, &a.features, &ctl)?;
    let mut sb: Option<Sync> = None;
    let fold = phone_fold(dest);
    let mut top_taken = HashSet::new();
    let mut dirs: Vec<Vec<u8>> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    for src in srcs {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let shown = buddy_adb::text::show_bytes(src, 200);
        let Some(st) = sa.stat(src)? else {
            report.error(shown, "not there any more".into());
            continue;
        };
        if !st.is_dir() && !st.is_file() {
            report.error(shown, "not a regular file or folder".into());
            continue;
        }
        let (name, renumbered) = unique_bytes(&mut top_taken, base_name(src), fold);
        report.renamed += renumbered as u64;
        let mut top = join(dest, &name);
        if opts.conflict == Conflict::Rename {
            if sb.is_none() {
                sb = Some(Sync::open(&b.adb, &b.t, &b.features, &ctl)?);
            }
            let s = sb.as_mut().expect("opened");
            if s.stat(&top)?.is_some() {
                top = join(dest, &free_name_on_b(s, dest, &name, &mut top_taken, fold)?);
                report.renamed += 1;
            }
        }
        // (a name B may take as another's: hashed)
        let unsure = fold.unsure(base_name(src));
        if st.is_file() {
            items.push(Item {
                src: src.clone(),
                dst: top,
                size: st.size,
                mtime: st.mtime,
                collided: renumbered || unsure,
            });
            continue;
        }
        let mut stack = vec![(src.clone(), top, unsure)];
        while let Some((sdir, ddir, unsure)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            dirs.push(ddir.clone());
            let mut taken = HashSet::new();
            for e in sa.list(&sdir, MAX_ENTRIES)? {
                if items.len() + dirs.len() + stack.len() >= MAX_ITEMS {
                    return Err(AdbError::TooLarge(
                        "the folder tree (over a million entries)",
                    ));
                }
                // (links and device nodes inside a folder are left where
                // they are, never followed: 012-robustness I3)
                if !e.stat.is_dir() && !e.stat.is_file() {
                    report.left += 1;
                    continue;
                }
                let unsure = unsure || fold.unsure(&e.name);
                let (n, renumbered) = unique_bytes(&mut taken, &e.name, fold);
                report.renamed += renumbered as u64;
                let from = join(&sdir, &e.name);
                let to = join(&ddir, &n);
                if e.stat.is_dir() {
                    stack.push((from, to, unsure));
                } else {
                    items.push(Item {
                        src: from,
                        dst: to,
                        size: e.stat.size,
                        mtime: e.stat.mtime,
                        collided: renumbered || unsure,
                    });
                }
            }
        }
    }
    if sa.usable() {
        sa.quit();
    }
    if let Some(s) = sb
        && s.usable()
    {
        s.quit();
    }
    Ok((dirs, items))
}

/// Copies files and folders of phone A into phone B's folder `dest` (see
/// the module's notes): sizes checked, not yet hashed ([`verify`]). What
/// was done so far stays in `report` and `moved` when it ends with an error
/// (a cancel, a cable: 012-robustness L1).
#[allow(clippy::too_many_arguments)]
pub fn copy_between_into(
    a: &Device,
    srcs: &[Vec<u8>],
    b: &Device,
    dest: &[u8],
    opts: &Opts,
    spool: &Spool,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
    moved: &mut Vec<Moved>,
) -> Result<()> {
    if srcs.is_empty() {
        return Ok(());
    }
    let (dirs, items) = plan(a, b, srcs, dest, opts, cancel, report)?;
    // (an earlier job's parts, left when B went away mid-copy: swept from
    // the folders this one writes into, best effort)
    let mut folders = vec![dest.to_vec()];
    folders.extend(dirs.iter().cloned());
    let _ = sweep_parts(b, &folders, cancel);
    if cancel.is_cancelled() {
        return Err(AdbError::Cancelled);
    }
    mkdir_many(b, &dirs, cancel)?;
    report.folders += dirs.len() as u64;
    let mut p = Progress {
        files_total: items.len() as u64,
        bytes_total: items.iter().map(|i| i.size).sum(),
        ..Default::default()
    };
    on_progress(&p);
    run_lanes(
        a,
        b,
        items,
        opts,
        spool,
        cancel,
        &mut p,
        on_progress,
        moved,
        report,
    )
}

/// What the lanes tell the caller's thread.
enum Msg {
    Bytes(u64),
    File {
        skipped: bool,
        bytes: u64,
        moved: Option<Moved>,
    },
    Current(String),
    Error {
        path: String,
        why: String,
        bytes: u64,
    },
}

/// Why a lane stopped working on an item.
enum Stop {
    /// This file only (noted; the next goes when the job keeps going).
    File(AdbError),
    /// A connection, a phone gone, a cancel: everything stops.
    All(AdbError),
}

impl From<AdbError> for Stop {
    fn from(e: AdbError) -> Stop {
        Stop::All(e)
    }
}

/// A sync answer's error: the file's own, or the connection's.
fn sync_err(e: AdbError) -> Stop {
    match e {
        AdbError::Fail(_) | AdbError::NotFound(_) | AdbError::Refused(_) | AdbError::Local(_) => {
            Stop::File(e)
        }
        e => Stop::All(e),
    }
}

/// Which end of a stream failed.
#[derive(Debug)]
enum Fault {
    /// Phone A (reading).
    A(AdbError),
    /// Phone B (writing).
    B(AdbError),
    /// This computer (the spool).
    Local(AdbError),
}

impl Fault {
    fn stop(self) -> Stop {
        match self {
            Fault::A(e) | Fault::B(e) => sync_err(e),
            Fault::Local(e) => Stop::File(e),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_lanes(
    a: &Device,
    b: &Device,
    items: Vec<Item>,
    opts: &Opts,
    spool: &Spool,
    cancel: &Cancel,
    progress: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
    moved: &mut Vec<Moved>,
    report: &mut Report,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let lanes = opts.lanes.clamp(1, 8).min(items.len());
    let (qtx, qrx) = unbounded();
    for it in items {
        let _ = qtx.send(it);
    }
    drop(qtx);
    // (the job's own part names: a marker and a counter shared by the lanes)
    let mark = buddy_adb::shell::marker();
    let next = AtomicU64::new(0);
    let (mtx, mrx) = unbounded::<Msg>();
    let results: Vec<Result<()>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..lanes)
            .map(|_| {
                let (q, m) = (qrx.clone(), mtx.clone());
                let (mark, next) = (&mark, &next);
                scope.spawn(move || {
                    let r = lane(a, b, &q, &m, opts, spool, cancel, mark, next);
                    if r.is_err() {
                        cancel.cancel();
                    }
                    r
                })
            })
            .collect();
        drop(mtx);
        for msg in mrx.iter() {
            match msg {
                Msg::Bytes(n) => progress.bytes_done += n,
                Msg::File {
                    skipped,
                    bytes,
                    moved: m,
                } => {
                    progress.files_done += 1;
                    if skipped {
                        report.skipped += 1;
                        progress.bytes_done += bytes;
                    } else {
                        report.files += 1;
                        report.bytes += bytes;
                    }
                    if let Some(m) = m {
                        moved.push(m);
                    }
                }
                Msg::Current(c) => progress.current = c,
                Msg::Error { path, why, bytes } => {
                    progress.files_done += 1;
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

/// A part on B waiting to be put in place.
struct Pending {
    part: Vec<u8>,
    item: Item,
    /// The bytes that went.
    size: u64,
    sha256: String,
    /// The target was there and may be replaced.
    over: bool,
}

/// Removes parts on B (best effort, while B is the same phone).
fn remove_parts(b: &Device, parts: &[Vec<u8>]) {
    if parts.is_empty() || b.still_same(&Cancel::new()).is_err() {
        return;
    }
    if let Ok(cmds) = b.with_paths(&Cmd::new("rm").lit("-f").lit("--"), parts) {
        for c in cmds {
            let _ = b.run(&c, &Ctl::timeout(SHORT));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lane(
    a: &Device,
    b: &Device,
    q: &Receiver<Item>,
    m: &Sender<Msg>,
    opts: &Opts,
    spool: &Spool,
    cancel: &Cancel,
    mark: &str,
    next: &AtomicU64,
) -> Result<()> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    // (each new connection: still these phones? M6)
    a.still_same(cancel)?;
    b.still_same(cancel)?;
    let mut sa = Sync::open(&a.adb, &a.t, &a.features, &ctl)?;
    let mut sb = Sync::open(&b.adb, &b.t, &b.features, &ctl)?;
    let mut pending: Vec<Pending> = Vec::new();
    let r = (|| -> Result<()> {
        while let Ok(item) = q.recv() {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            if !sa.usable() {
                a.still_same(cancel)?;
                sa = Sync::open(&a.adb, &a.t, &a.features, &ctl)?;
            }
            if !sb.usable() {
                b.still_same(cancel)?;
                sb = Sync::open(&b.adb, &b.t, &b.features, &ctl)?;
            }
            let shown = buddy_adb::text::show_bytes(&item.src, 200);
            let size = item.size;
            let _ = m.send(Msg::Current(shown.clone()));
            let mut sent = 0u64;
            let one = Lane {
                a,
                b,
                m,
                opts,
                spool,
                cancel,
                ctl: &ctl,
                mark,
                next,
            };
            match one.file(&mut sa, &mut sb, item, &mut pending, &mut sent) {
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
            let waiting: u64 = pending.iter().map(|p| p.size).sum();
            if pending.len() >= RENAME_BATCH || waiting >= RENAME_BYTES {
                finish(b, &mut sb, &mut pending, m, opts, cancel, &ctl)?;
            }
        }
        finish(b, &mut sb, &mut pending, m, opts, cancel, &ctl)
    })();
    if r.is_err() && !pending.is_empty() {
        // (this lane's parts are not left behind on B while it is there)
        let parts: Vec<Vec<u8>> = pending.iter().map(|p| p.part.clone()).collect();
        remove_parts(b, &parts);
    }
    if sa.usable() {
        sa.quit();
    }
    if sb.usable() {
        sb.quit();
    }
    r
}

/// What a lane works with.
struct Lane<'a> {
    a: &'a Device,
    b: &'a Device,
    m: &'a Sender<Msg>,
    opts: &'a Opts,
    spool: &'a Spool,
    cancel: &'a Cancel,
    ctl: &'a Ctl,
    mark: &'a str,
    next: &'a AtomicU64,
}

impl Lane<'_> {
    /// One file: looked at on B, streamed to a part of the job's own,
    /// waiting to be put in place. `sent`: its bytes counted so far.
    fn file(
        &self,
        sa: &mut Sync,
        sb: &mut Sync,
        item: Item,
        pending: &mut Vec<Pending>,
        sent: &mut u64,
    ) -> std::result::Result<(), Stop> {
        let target = sb.stat(&item.dst).map_err(sync_err)?;
        if let Some(st) = target
            && st.is_dir()
        {
            return Err(Stop::File(AdbError::Refused(format!(
                "a folder is in the place of {} on phone B",
                buddy_adb::text::show_bytes(&item.dst, 200)
            ))));
        }
        if !goes(self.opts.conflict, item.mtime, target.map(|t| t.mtime)) {
            let _ = self.m.send(Msg::File {
                skipped: true,
                bytes: item.size,
                moved: None,
            });
            return Ok(());
        }
        // (a short part name of the job's own: 012-correctness F4,
        // 012-robustness L2)
        let k = self.next.fetch_add(1, Ordering::Relaxed);
        let part = join(
            &parent(&item.dst),
            format!(".buddy-part-{}{k:04x}", &self.mark[..12]).as_bytes(),
        );
        let stamp = item.mtime.clamp(0, u32::MAX as i64) as u32;
        // (bytes counted once: a file sent again counts only what is
        // beyond what its first try counted)
        let m = self.m;
        let counted = std::cell::Cell::new(*sent);
        let mut count = |n: u64| {
            let c = counted.get();
            if n > c {
                let _ = m.send(Msg::Bytes(n - c));
                counted.set(n);
            }
        };
        let spool_dir = self.spool.dir.as_deref();
        let first = match spool_dir {
            Some(d) if self.spool.force => {
                via_spool(d, sa, sb, &item.src, &part, stamp, &mut count, self.cancel)
            }
            _ => direct(sa, sb, &item.src, &part, stamp, &mut count, self.cancel),
        };
        let streamed = match first {
            Ok(x) => Ok(x),
            // B's connection broke while B is there (a hiccup): once more,
            // from a private file of this computer, removed after
            Err(Fault::B(e))
                if (e.is_connection()
                    || e == AdbError::Timeout
                    || matches!(e, AdbError::Protocol(_)))
                    && spool_dir.is_some()
                    && !self.cancel.is_cancelled() =>
            {
                self.b.still_same(self.cancel)?;
                *sb = Sync::open(&self.b.adb, &self.b.t, &self.b.features, self.ctl)?;
                remove_parts(self.b, std::slice::from_ref(&part));
                if !sa.usable() {
                    self.a.still_same(self.cancel)?;
                    *sa = Sync::open(&self.a.adb, &self.a.t, &self.a.features, self.ctl)?;
                }
                via_spool(
                    spool_dir.expect("checked"),
                    sa,
                    sb,
                    &item.src,
                    &part,
                    stamp,
                    &mut count,
                    self.cancel,
                )
            }
            Err(f) => Err(f),
        };
        *sent = counted.get();
        let (n, sha256) = match streamed {
            Ok(x) => x,
            Err(f) => {
                // (a part left by a broken stream is removed while B is there)
                remove_parts(self.b, std::slice::from_ref(&part));
                if self.cancel.is_cancelled() {
                    return Err(Stop::All(AdbError::Cancelled));
                }
                return Err(f.stop());
            }
        };
        // a file that changed between its listing and its copy (still
        // written on A): not put in place - a move keeps it (012-robustness M2)
        if !sa.size_is(item.size, n) {
            remove_parts(self.b, std::slice::from_ref(&part));
            *sent = item.size;
            return Err(Stop::File(AdbError::Refused(format!(
                "changed on phone A while it was copied ({n} bytes, listed {}): not put on phone B",
                item.size
            ))));
        }
        *sent = item.size;
        pending.push(Pending {
            part,
            item,
            size: n,
            sha256,
            over: target.is_some(),
        });
        Ok(())
    }
}

/// What goes from A's reader to B's writer.
enum Chunk {
    Data(Vec<u8>),
    End,
    Failed,
}

/// A's side of a stream: each block into the bounded channel, hashed.
struct ChanWriter {
    tx: Sender<Chunk>,
    ctx: ring::digest::Context,
}

impl Write for ChanWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.ctx.update(b);
        self.tx
            .send(Chunk::Data(b.to_vec()))
            .map_err(|_| std::io::Error::other("phone B stopped taking the file"))?;
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// B's side of a stream: the blocks as they come, cancel looked at.
struct ChanReader<'a> {
    rx: Receiver<Chunk>,
    buf: Vec<u8>,
    pos: usize,
    done: bool,
    cancel: &'a Cancel,
}

impl Read for ChanReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos == self.buf.len() {
            if self.done {
                return Ok(0);
            }
            if self.cancel.is_cancelled() {
                return Err(std::io::Error::other("cancelled"));
            }
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Chunk::Data(d)) => {
                    self.buf = d;
                    self.pos = 0;
                }
                Ok(Chunk::End) => {
                    self.done = true;
                    return Ok(0);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Chunk::Failed) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(std::io::Error::other("phone A stopped sending the file"));
                }
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

fn hex(d: ring::digest::Digest) -> String {
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// One file streamed from A's `RECV` into B's `SEND` (no file on this
/// computer): (bytes, SHA-256), or which side failed.
#[allow(clippy::too_many_arguments)]
fn direct(
    sa: &mut Sync,
    sb: &mut Sync,
    src: &[u8],
    part: &[u8],
    stamp: u32,
    count: &mut dyn FnMut(u64),
    cancel: &Cancel,
) -> std::result::Result<(u64, String), Fault> {
    let (tx, rx) = bounded::<Chunk>(CHUNKS);
    std::thread::scope(|sc| {
        let reader = sc.spawn(move || {
            let mut w = ChanWriter {
                tx,
                ctx: ring::digest::Context::new(&ring::digest::SHA256),
            };
            match sa.recv(src, &mut w, &mut |_| {}) {
                Ok(n) => {
                    let ChanWriter { tx, ctx } = w;
                    let _ = tx.send(Chunk::End);
                    Ok((n, hex(ctx.finish())))
                }
                Err(e) => {
                    let _ = w.tx.send(Chunk::Failed);
                    Err(e)
                }
            }
        });
        let mut rd = ChanReader {
            rx,
            buf: Vec::new(),
            pos: 0,
            done: false,
            cancel,
        };
        let sent = sb.send(part, 0o644, stamp, &mut rd, &mut |n| count(n));
        // (B done or failed: A's side sees it at its next block)
        drop(rd);
        let got = reader.join().unwrap_or(Err(AdbError::Cancelled));
        match (got, sent) {
            (Ok((n, sha)), Ok(m)) if n == m => Ok((n, sha)),
            (Ok(_), Ok(_)) => Err(Fault::B(AdbError::Fail(
                "phone B took another number of bytes than phone A sent".into(),
            ))),
            // (A's "writing" error is B's end; anything else is A's)
            (Err(AdbError::Local(_)), Err(eb)) => Err(Fault::B(eb)),
            (Err(ea), _) => Err(Fault::A(ea)),
            (Ok(_), Err(eb)) => Err(Fault::B(eb)),
        }
    })
}

/// A private file of this computer for one spooled file: made new (0600
/// on Unix) under a random name; removed when dropped.
struct SpoolFile {
    path: PathBuf,
}

impl SpoolFile {
    fn create(dir: &Path) -> std::io::Result<(SpoolFile, std::fs::File)> {
        let path = dir.join(format!(
            ".buddy-spool-{}",
            &buddy_adb::shell::marker()[..16]
        ));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).read(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let f = o.open(&path)?;
        Ok((SpoolFile { path }, f))
    }
}

impl Drop for SpoolFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Hashes what is written into a file.
struct HashFile {
    f: std::io::BufWriter<std::fs::File>,
    ctx: ring::digest::Context,
}

impl Write for HashFile {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = self.f.write(b)?;
        self.ctx.update(&b[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.f.flush()
    }
}

/// One file through a private file of this computer: A into it, then it to
/// B; removed after, whatever happened.
#[allow(clippy::too_many_arguments)]
fn via_spool(
    dir: &Path,
    sa: &mut Sync,
    sb: &mut Sync,
    src: &[u8],
    part: &[u8],
    stamp: u32,
    count: &mut dyn FnMut(u64),
    cancel: &Cancel,
) -> std::result::Result<(u64, String), Fault> {
    let local = |e: std::io::Error| Fault::Local(AdbError::Local(format!("the spool file: {e}")));
    let (guard, file) = SpoolFile::create(dir).map_err(local)?;
    let mut w = HashFile {
        f: std::io::BufWriter::new(file),
        ctx: ring::digest::Context::new(&ring::digest::SHA256),
    };
    let n = match sa.recv(src, &mut w, &mut |_| {}) {
        Ok(n) => n,
        Err(AdbError::Local(e)) => return Err(Fault::Local(AdbError::Local(e))),
        Err(e) => return Err(Fault::A(e)),
    };
    w.flush().map_err(local)?;
    let HashFile { f, ctx } = w;
    let sha = hex(ctx.finish());
    let mut file = f.into_inner().map_err(|e| local(e.into_error()))?;
    use std::io::Seek;
    file.seek(std::io::SeekFrom::Start(0)).map_err(local)?;
    if cancel.is_cancelled() {
        return Err(Fault::A(AdbError::Cancelled));
    }
    let mut r = std::io::BufReader::new(file);
    let m = sb
        .send(part, 0o644, stamp, &mut r, &mut |k| count(k))
        .map_err(Fault::B)?;
    drop(guard);
    if m != n {
        return Err(Fault::B(AdbError::Fail(
            "phone B took another number of bytes than phone A sent".into(),
        )));
    }
    Ok((n, sha))
}

/// The parts on B renamed to their names (many per command), each checked:
/// put by this job's own command (its token), the right size, the part gone.
fn finish(
    b: &Device,
    sb: &mut Sync,
    pending: &mut Vec<Pending>,
    m: &Sender<Msg>,
    opts: &Opts,
    cancel: &Cancel,
    ctl: &Ctl,
) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let mark = buddy_adb::shell::marker();
    let mut parts = Vec::with_capacity(pending.len());
    for (k, p) in pending.iter().enumerate() {
        parts.push(
            Cmd::new("mv")
                .lit(if p.over { "-f" } else { "-n" })
                .lit("--")
                .path(&p.part)?
                .path(&p.item.dst)?
                .and(Cmd::new("echo").arg(&format!("{mark}-{k}"))?),
        );
    }
    let mut said: Vec<u8> = Vec::new();
    for c in b.joined(parts) {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        b.still_same(cancel)?;
        let o = b.run(
            &c,
            &Ctl::timeout(Duration::from_secs(120)).with_cancel(cancel),
        )?;
        said.extend_from_slice(&o.stdout);
    }
    let said: HashSet<&[u8]> = said.split(|&c| c == b'\n').collect();
    if !sb.usable() {
        b.still_same(cancel)?;
        *sb = Sync::open(&b.adb, &b.t, &b.features, ctl)?;
    }
    let mut left = Vec::new();
    for (k, p) in pending.drain(..).enumerate() {
        let placed = match sb.stat(&p.item.dst)? {
            Some(st) => sb.size_is(st.size, p.size),
            None => false,
        };
        let mine = said.contains(format!("{mark}-{k}").as_bytes());
        let done = placed && mine && sb.stat(&p.part)?.is_none();
        if !done {
            let shown = buddy_adb::text::show_bytes(&p.item.dst, 200);
            if !opts.keep_going {
                return Err(AdbError::Fail(format!(
                    "{shown} could not be put in place on phone B"
                )));
            }
            left.push(p.part);
            let _ = m.send(Msg::Error {
                path: shown,
                why: "could not be put in place on phone B (or the name was taken meanwhile)"
                    .into(),
                bytes: 0,
            });
            continue;
        }
        let _ = m.send(Msg::File {
            skipped: false,
            bytes: p.size,
            moved: opts.record.then_some(Moved {
                src: p.item.src,
                dst: p.item.dst,
                size: p.size,
                mtime: p.item.mtime,
                collided: p.item.collided,
                sha256: p.sha256,
            }),
        });
    }
    remove_parts(b, &left);
    Ok(())
}

/// The SHA-256 of files on a phone: its own tool (`sha256sum`, toybox's),
/// or - where it gave none - each file read back here and hashed. None
/// where neither worked.
pub fn sums_on(dev: &Device, paths: &[Vec<u8>], cancel: &Cancel) -> Result<Vec<Option<String>>> {
    let mut sums = fileops::sha256_many(dev, paths, cancel)?;
    if sums.iter().all(Option::is_some) {
        return Ok(sums);
    }
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    for (k, sum) in sums.iter_mut().enumerate() {
        if sum.is_some() {
            continue;
        }
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if !s.usable() {
            dev.still_same(cancel)?;
            s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        }
        struct Hasher(ring::digest::Context);
        impl Write for Hasher {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.update(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut h = Hasher(ring::digest::Context::new(&ring::digest::SHA256));
        match s.recv(&paths[k], &mut h, &mut |_| {}) {
            Ok(_) => *sum = Some(hex(h.0.finish())),
            Err(e) if e.is_connection() || e == AdbError::Cancelled => return Err(e),
            Err(_) => {}
        }
    }
    if s.usable() {
        s.quit();
    }
    Ok(sums)
}

/// The copies checked by SHA-256 on both phones against the stream's -
/// all while the job is at most [`hash_limit`], else those whose names were
/// given a number. Ok((hashed, files that differ, each with why)).
pub fn verify(
    a: &Device,
    b: &Device,
    moved: &[Moved],
    cancel: &Cancel,
) -> Result<(u64, Vec<(String, String)>)> {
    let total: u64 = moved.iter().map(|m| m.size).sum();
    let pick: Vec<&Moved> = if total > hash_limit() {
        moved.iter().filter(|m| m.collided).collect()
    } else {
        moved.iter().collect()
    };
    if pick.is_empty() {
        return Ok((0, Vec::new()));
    }
    let srcs: Vec<Vec<u8>> = pick.iter().map(|m| m.src.clone()).collect();
    let dsts: Vec<Vec<u8>> = pick.iter().map(|m| m.dst.clone()).collect();
    let on_a = sums_on(a, &srcs, cancel)?;
    let on_b = sums_on(b, &dsts, cancel)?;
    let mut bad = Vec::new();
    for ((m, x), y) in pick.iter().zip(&on_a).zip(&on_b) {
        let why = match (x, y) {
            (None, _) => Some("phone A could not hash its file: not verified"),
            (_, None) => Some("phone B could not hash the copy: not verified"),
            (Some(x), _) if *x != m.sha256 => {
                Some("phone A's file is not what was sent (changed since?)")
            }
            (_, Some(y)) if *y != m.sha256 => Some("the copy on phone B differs (SHA-256)"),
            _ => None,
        };
        if let Some(why) = why {
            bad.push((buddy_adb::text::show_bytes(&m.src, 200), why.to_owned()));
        }
    }
    Ok((pick.len() as u64, bad))
}

/// Moves files and folders of phone A into phone B's folder `dest`: copied,
/// verified, and only then removed from A (see the module's notes). `ia`,
/// `ib`: the phones as asked about. What was done stays in `report` when it
/// ends with an error.
#[allow(clippy::too_many_arguments)]
pub fn move_between_into(
    a: &Device,
    ia: &Identity,
    srcs: &[Vec<u8>],
    b: &Device,
    ib: &Identity,
    dest: &[u8],
    conflict: Conflict,
    spool: &Spool,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
) -> Result<()> {
    if srcs.is_empty() {
        return Ok(());
    }
    // the phones asked about, both - and two of them
    identity::verify(a, ia)?;
    identity::verify(b, ib)?;
    if same_phone(a, ia, b, ib) {
        return Err(AdbError::Refused(ONE_PHONE.into()));
    }
    // (a root by any name is never moved: 012-security L1)
    files::check_removable(a, srcs, cancel)?;
    let mut folders: Vec<Vec<u8>> = Vec::new();
    for s in srcs {
        // a link moves only as a link, which only its own phone can do:
        // never what it leads to (012-security L3)
        if files::lstat(a, s, cancel)?.is_some_and(|st| st.is_symlink()) {
            return Err(AdbError::Refused(format!(
                "{} is a link: a link is moved only inside its phone (copy it to take what it leads to)",
                buddy_adb::text::show_bytes(s, 200)
            )));
        }
        folders.extend(fileops::folders_of(a, s, cancel)?);
    }
    let mut moved = Vec::new();
    copy_between_into(
        a,
        srcs,
        b,
        dest,
        &Opts::manager(conflict),
        spool,
        cancel,
        on_progress,
        report,
        &mut moved,
    )?;
    if report.failed() > 0 {
        report.error(
            "(the move)".into(),
            "not every file was copied: no source was removed".into(),
        );
        return Ok(());
    }
    let (hashed, bad) = verify(a, b, &moved, cancel)?;
    if !bad.is_empty() {
        for (p, why) in bad {
            report.error(p, why);
        }
        report.error(
            "(the move)".into(),
            "a copy did not verify: no source was removed".into(),
        );
        return Ok(());
    }
    report.hashed += hashed;
    // (both phones still the ones asked about: then A's files go - each
    // looked at again first, a file changed since its copy kept)
    identity::verify(a, ia)?;
    identity::verify(b, ib)?;
    let done: Vec<Source> = moved
        .iter()
        .map(|m| Source {
            path: m.src.clone(),
            size: m.size,
            mtime: m.mtime,
        })
        .collect();
    let n = fileops::remove_sources(a, &done, &folders, report, cancel)?;
    report.deleted += n;
    Ok(())
}
