//! The file manager's work inside the phone: copy and move between the
//! phone's own folders, a folder's size, SHA-256 of files on the phone.
//!
//! - Commands are built with [`Cmd`] (every path single-quoted, `--` before
//!   paths): names with spaces, quotes, newlines or any bytes but NUL pass.
//! - A copy goes file by file (`cp -p` to a part name, then `mv -f` into
//!   place), many files per command, each checked with STAT after: a cut
//!   cable leaves a part file, never a short file under the real name.
//! - A move is a rename (`mv`) when the source and the target folder are
//!   on one file system and the target name is free. Otherwise it is a
//!   copy, verified (size, and SHA-256 when cheap), and only then are the
//!   sources removed - only the files that were copied and verified, and
//!   their folders only when empty after. Nothing is ever moved into
//!   itself, and a source that is a root of the system or of the storage
//!   is refused ([`files::may_delete`]).

use std::time::Duration;

use buddy_adb::sync::{FileStat, Sync};
use buddy_adb::{AdbError, Cancel, Ctl, Result};

use crate::files::{self, MAX_ENTRIES, STALL, base_name, join, parent};
use crate::transfer::{Conflict, MAX_ITEMS, Opts, Progress, Report, SAME_TIME, goes};
use crate::{Cmd, Device, SHORT};

/// Copies are verified by SHA-256 as well as by size while all of them
/// together are at most this large (the phone hashes; above this only the
/// sizes are compared).
pub const HASH_LIMIT: u64 = 512 * 1024 * 1024;

thread_local! {
    static LIMIT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The hash limit in force on this thread: [`HASH_LIMIT`], or what
/// [`with_hash_limit`] set (the tests: a job "above the limit" without
/// half a gigabyte in memory).
pub fn hash_limit() -> u64 {
    LIMIT.with(|l| l.get()).unwrap_or(HASH_LIMIT)
}

/// Runs `f` with another hash limit on this thread (the tests).
#[doc(hidden)]
pub fn with_hash_limit<R>(limit: u64, f: impl FnOnce() -> R) -> R {
    let before = LIMIT.with(|l| l.replace(Some(limit)));
    let r = f();
    LIMIT.with(|l| l.set(before));
    r
}
/// Files copied by one command at most ...
const COPY_BATCH: usize = 64;
/// ... and at most this many bytes of them.
const COPY_BYTES: u64 = 64 * 1024 * 1024;

/// A path made comparable: `/a//b/./c/` -> `/a/b/c`.
pub fn normalize(path: &[u8]) -> Vec<u8> {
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

/// Whether `dest` is `src` or inside it (a folder can't go into itself).
pub fn into_itself(src: &[u8], dest: &[u8]) -> bool {
    let (s, d) = (normalize(src), normalize(dest));
    if s == b"/" {
        return true;
    }
    d == s || (d.starts_with(&s) && d.get(s.len()) == Some(&b'/'))
}

/// The SHA-256 of each file on the phone (`sha256sum`; where that gave
/// none, toybox's own - a phone whose `sha256sum` is not on the path or is
/// another tool's), lower-case hex; None where the phone gave none.
pub fn sha256_many(
    dev: &Device,
    paths: &[Vec<u8>],
    cancel: &Cancel,
) -> Result<Vec<Option<String>>> {
    let parse = |o: &[u8]| {
        let hex: Vec<u8> = o.iter().copied().take(64).collect();
        (hex.len() == 64 && hex.iter().all(u8::is_ascii_hexdigit))
            .then(|| String::from_utf8_lossy(&hex).to_ascii_lowercase())
    };
    let out = files::sections(dev, paths, cancel, |p| {
        Cmd::new("sha256sum").lit("--").path(p)
    })?;
    let mut sums: Vec<Option<String>> = out.iter().map(|o| parse(o)).collect();
    let missing: Vec<usize> = (0..sums.len()).filter(|&k| sums[k].is_none()).collect();
    if !missing.is_empty() {
        let again: Vec<Vec<u8>> = missing.iter().map(|&k| paths[k].clone()).collect();
        let out = files::sections(dev, &again, cancel, |p| {
            Cmd::new("toybox").lit("sha256sum").lit("--").path(p)
        })?;
        for (k, o) in missing.into_iter().zip(out) {
            sums[k] = parse(&o);
        }
    }
    Ok(sums)
}

/// Whether two paths are on one file system (`stat -L -c %d`); None when
/// the phone does not say.
pub fn same_fs(dev: &Device, a: &[u8], b: &[u8], cancel: &Cancel) -> Result<Option<bool>> {
    let out = files::sections(dev, &[a.to_vec(), b.to_vec()], cancel, |p| {
        // (-L: a folder that is a link - /sdcard - is on the file system it
        // leads to: 012-confirmation N-I3)
        Cmd::new("stat")
            .lit("-L")
            .lit("-c")
            .lit("%d")
            .lit("--")
            .path(p)
    })?;
    let num = |o: &[u8]| -> Option<u64> { String::from_utf8_lossy(o).trim().parse().ok() };
    Ok(match (num(&out[0]), num(&out[1])) {
        (Some(x), Some(y)) => Some(x == y),
        _ => None,
    })
}

/// A folder's size: (bytes, files, folders) - the files inside it, all
/// levels down (links not followed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub bytes: u64,
    pub files: u64,
    pub folders: u64,
    /// Folders that could not be read (their content is not in the count:
    /// the total is "at least" - 012-robustness I2).
    pub unreadable: u64,
}

/// What a file or folder on the phone holds, all told.
pub fn tree_size(dev: &Device, path: &[u8], cancel: &Cancel) -> Result<Size> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut size = Size::default();
    let st = s
        .stat(path)?
        .ok_or_else(|| AdbError::NotFound(buddy_adb::text::show_bytes(path, 200)))?;
    if !st.is_dir() {
        size.files = 1;
        size.bytes = st.size;
        return Ok(size);
    }
    let mut stack = vec![path.to_vec()];
    while let Some(dir) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if !s.usable() {
            s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        }
        // (a folder that can't be read is left out, as `du` does - and
        // counted, so the total says it is a lower bound)
        let Ok(list) = s.list(&dir, MAX_ENTRIES) else {
            size.unreadable += 1;
            continue;
        };
        for e in list {
            if e.stat.is_dir() {
                size.folders += 1;
                if size.files + size.folders >= MAX_ITEMS as u64 {
                    return Err(AdbError::TooLarge(
                        "the folder tree (over a million entries)",
                    ));
                }
                stack.push(join(&dir, &e.name));
            } else if e.stat.is_file() {
                size.files += 1;
                size.bytes += e.stat.size;
            }
        }
    }
    if s.usable() {
        s.quit();
    }
    Ok(size)
}

/// A file copied inside the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    pub src: Vec<u8>,
    pub dst: Vec<u8>,
    pub size: u64,
    /// The source's time as it was listed (checked again before a move
    /// removes it: 012-robustness M2).
    pub mtime: i64,
    /// Its name was given a number (one name with another on the target):
    /// a move hashes it whatever the job's size.
    pub collided: bool,
}

/// A source a move removes once its copy is verified: its size and time
/// as they were copied, checked again first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub path: Vec<u8>,
    pub size: u64,
    pub mtime: i64,
}

/// One file to copy.
struct Item {
    src: Vec<u8>,
    dst: Vec<u8>,
    size: u64,
    mtime: i64,
    /// Its name was given a number (one name with another on the target).
    collided: bool,
}

/// What [`check_targets`] found: each source, each source's folder and
/// the target folder as the phone resolves them.
struct Checked {
    parents: Vec<files::Real>,
    dest: files::Real,
}

impl Checked {
    /// Whether source `k` is in the target folder already - by any name
    /// (`/sdcard/DCIM/x` into `/storage/emulated/0/DCIM`: 012-correctness F1).
    fn here(&self, k: usize, src: &[u8], dest: &[u8]) -> bool {
        normalize(&parent(src)) == normalize(dest) || self.parents[k].same(&self.dest)
    }

    /// Whether the phone said which folder source `k`'s folder and the
    /// target folder are (`stat -c`: none on Android 5's toolbox, and
    /// none where it fails). Without both, [`Checked::here`] compares
    /// resolved paths only - a mount under two names goes unseen.
    fn knows(&self, k: usize) -> bool {
        self.dest.id.is_some() && self.parents[k].id.is_some()
    }
}

/// Why a move onto something that is there was refused where the phone
/// can't say which file a path is (012-confirmation N2).
pub const UNKNOWN_IDENTITY: &str = "not moved: the target is there, and the phone can't say \
     whether it is this file or folder under another name (no `stat -c` on it)";

/// The folder `dest` checked for each source: refused (nothing done) when
/// it is inside the source, by any name, or (a move) the source is a root
/// of the system or the storage by any name ([`files::check_removable`]).
fn check_targets(
    dev: &Device,
    srcs: &[Vec<u8>],
    dest: &[u8],
    moving: bool,
    cancel: &Cancel,
) -> Result<Checked> {
    let itself = |s: &[u8]| {
        AdbError::Refused(format!(
            "{} can't go into itself",
            buddy_adb::text::show_bytes(s, 200)
        ))
    };
    for s in srcs {
        if into_itself(s, dest) {
            return Err(itself(s));
        }
        if moving && !files::may_delete(s) {
            return Err(AdbError::Refused(format!(
                "{} is never moved",
                buddy_adb::text::show_bytes(s, 200)
            )));
        }
    }
    // (and as the phone resolves them: /sdcard and /storage/emulated/0
    // are one folder)
    let real = if moving {
        files::check_removable(dev, srcs, cancel)?
    } else {
        files::resolve(dev, srcs, cancel)?
    };
    let mut more: Vec<Vec<u8>> = srcs.iter().map(|s| parent(s)).collect();
    more.push(dest.to_vec());
    let mut found = files::resolve(dev, &more, cancel)?;
    let real_dest = found.pop().unwrap_or_default();
    for (s, r) in srcs.iter().zip(&real) {
        if !r.path.is_empty() && !real_dest.path.is_empty() && into_itself(&r.path, &real_dest.path)
        {
            return Err(itself(s));
        }
        if r.same(&real_dest) {
            return Err(itself(s));
        }
    }
    Ok(Checked {
        parents: found,
        dest: real_dest,
    })
}

/// Whether a copy's planned folders include a source folder under
/// another name (a target folder that is a link to, or a mount of, a
/// folder being copied): its files would be copied onto themselves - and,
/// in a move, then removed (012-correctness F1). Folders that do not exist
/// yet have no identity and never match.
fn onto_itself(
    dev: &Device,
    src_dirs: &[Vec<u8>],
    dst_dirs: &[Vec<u8>],
    cancel: &Cancel,
) -> Result<Targets> {
    let mut t = Targets::default();
    if src_dirs.is_empty() || dst_dirs.is_empty() {
        return Ok(t);
    }
    let mut all = src_dirs.to_vec();
    all.extend_from_slice(dst_dirs);
    let real = files::resolve(dev, &all, cancel)?;
    let (a, b) = real.split_at(src_dirs.len());
    t.onto_itself = b
        .iter()
        .filter(|d| d.id.is_some() || !d.path.is_empty())
        .any(|d| a.iter().any(|s| s.same(d)));
    // (the target folders that were not there: nothing of another is in
    // the way of their files - no STAT each. Only where the phone says
    // identities at all: the sources' folders, which exist, have one.)
    if a.iter().any(|s| s.id.is_some()) {
        t.new_dirs = dst_dirs
            .iter()
            .zip(b)
            .filter(|(_, r)| r.id.is_none())
            .map(|(d, _)| normalize(d))
            .collect();
    }
    Ok(t)
}

/// What a copy's target folders are: one of them a source folder under
/// another name, and which of them this job makes (were not there).
#[derive(Default)]
struct Targets {
    onto_itself: bool,
    new_dirs: std::collections::HashSet<Vec<u8>>,
}

/// Copies files and folders into the phone's folder `dest`. A source
/// already in `dest` is copied under a free name (`a (2).txt`). Returns
/// the report and the files copied whole.
pub fn copy_within(
    dev: &Device,
    srcs: &[Vec<u8>],
    dest: &[u8],
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<(Report, Vec<Pair>)> {
    let mut report = Report::default();
    let mut pairs = Vec::new();
    copy_within_into(
        dev,
        srcs,
        dest,
        opts,
        cancel,
        on_progress,
        &mut report,
        &mut pairs,
    )?;
    Ok((report, pairs))
}

/// As [`copy_within`]; what was done so far stays in `report` and `pairs`
/// when it ends with an error (a cancel, the cable: 012-robustness L1).
#[allow(clippy::too_many_arguments)]
pub fn copy_within_into(
    dev: &Device,
    srcs: &[Vec<u8>],
    dest: &[u8],
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
    pairs: &mut Vec<Pair>,
) -> Result<()> {
    let checked = check_targets(dev, srcs, dest, false, cancel)?;
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut dirs: Vec<Vec<u8>> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    let mut src_dirs: Vec<Vec<u8>> = Vec::new();
    // (names that are one name in the target folder - case, on the shared
    // storage - get a number across the job's sources: 012-robustness M3)
    let fold = crate::transfer::phone_fold(dest);
    let mut top_taken = std::collections::HashSet::new();
    for (k, src) in srcs.iter().enumerate() {
        let Some(st) = s.stat(src)? else {
            report.error(
                buddy_adb::text::show_bytes(src, 200),
                "not there any more".into(),
            );
            continue;
        };
        let (name, renumbered) =
            crate::transfer::unique_bytes(&mut top_taken, base_name(src), fold);
        report.renamed += renumbered as u64;
        let mut top = join(dest, &name);
        // (a copy into its own folder - by any name -, or a clash with
        // Rename: a free name)
        let here = checked.here(k, src, dest);
        if (here || opts.conflict == Conflict::Rename) && s.stat(&top)?.is_some() {
            top = join(
                dest,
                &crate::transfer::free_remote_name(&mut s, dest, &name)?,
            );
            report.renamed += 1;
        }
        let into = Into {
            top,
            fold,
            collided: renumbered,
            unsure: fold.unsure(base_name(src)),
        };
        plan(
            &mut s,
            src,
            &st,
            into,
            &mut dirs,
            &mut src_dirs,
            &mut items,
            report,
            cancel,
        )?;
    }
    if s.usable() {
        s.quit();
    }
    let targets = onto_itself(dev, &src_dirs, &dirs, cancel)?;
    if targets.onto_itself {
        return Err(AdbError::Refused(
            "a target folder is a source folder under another name: nothing was copied".into(),
        ));
    }
    crate::transfer::mkdir_many(dev, &dirs, cancel)?;
    report.folders += dirs.len() as u64;
    copy_items(
        dev,
        items,
        opts,
        cancel,
        on_progress,
        report,
        pairs,
        &targets.new_dirs,
    )
}

/// Where a source's copy goes: its top name, how the target compares
/// names, whether its top name was given a number, and whether it may be
/// one name with another there without the fold seeing it
/// ([`crate::fold::Fold::unsure`]: its files are hashed in a move).
struct Into {
    top: Vec<u8>,
    fold: crate::fold::Fold,
    collided: bool,
    unsure: bool,
}

/// A source's folders and files, its copy under `into.top` (`dirs`: the
/// target's folders, `src_dirs`: the source's). Links and device nodes
/// inside a folder are left (as a pull leaves them) and counted in
/// `report.left` (012-robustness I3).
#[allow(clippy::too_many_arguments)]
fn plan(
    s: &mut Sync,
    src: &[u8],
    st: &FileStat,
    into: Into,
    dirs: &mut Vec<Vec<u8>>,
    src_dirs: &mut Vec<Vec<u8>>,
    items: &mut Vec<Item>,
    report: &mut Report,
    cancel: &Cancel,
) -> Result<()> {
    if st.is_file() {
        items.push(Item {
            src: src.to_vec(),
            dst: into.top,
            size: st.size,
            mtime: st.mtime,
            collided: into.collided || into.unsure,
        });
        return Ok(());
    }
    if !st.is_dir() {
        return Err(AdbError::Refused(format!(
            "{} is not a regular file or folder",
            buddy_adb::text::show_bytes(src, 200)
        )));
    }
    let mut stack = vec![(src.to_vec(), into.top, into.unsure)];
    while let Some((sdir, ddir, unsure)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dirs.push(ddir.clone());
        src_dirs.push(sdir.clone());
        let mut taken = std::collections::HashSet::new();
        for e in s.list(&sdir, MAX_ENTRIES)? {
            if items.len() + dirs.len() + stack.len() >= MAX_ITEMS {
                return Err(AdbError::TooLarge(
                    "the folder tree (over a million entries)",
                ));
            }
            if !e.stat.is_dir() && !e.stat.is_file() {
                report.left += 1;
                continue;
            }
            let from = join(&sdir, &e.name);
            let unsure = unsure || into.fold.unsure(&e.name);
            let (n, renumbered) = crate::transfer::unique_bytes(&mut taken, &e.name, into.fold);
            report.renamed += renumbered as u64;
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
    Ok(())
}

/// The files copied, many per command: each to a part name, then into
/// place; checked by STAT after each command.
#[allow(clippy::too_many_arguments)]
fn copy_items(
    dev: &Device,
    items: Vec<Item>,
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
    pairs: &mut Vec<Pair>,
    new_dirs: &std::collections::HashSet<Vec<u8>>,
) -> Result<()> {
    let mut p = Progress {
        files_total: items.len() as u64,
        bytes_total: items.iter().map(|i| i.size).sum(),
        ..Default::default()
    };
    on_progress(&p);
    if items.is_empty() {
        return Ok(());
    }
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut batch: Vec<(Item, Vec<u8>, String)> = Vec::new();
    let mut batch_bytes = 0u64;
    let mut cmds: Vec<Cmd> = Vec::new();
    let mark = buddy_adb::shell::marker();
    let mut tokens = 0u64;
    let mut it = items.into_iter().peekable();
    while let Some(item) = it.next() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if !s.usable() {
            dev.still_same(cancel)?;
            s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        }
        // (in a folder this job made, nothing is in the way: no STAT)
        let fresh = new_dirs.contains(&normalize(&parent(&item.dst)));
        let target = match if fresh { Ok(None) } else { s.stat(&item.dst) } {
            Ok(t) => t,
            Err(e @ (AdbError::Fail(_) | AdbError::NotFound(_))) if opts.keep_going => {
                p.files_done += 1;
                p.bytes_done += item.size;
                report.error(buddy_adb::text::show_bytes(&item.dst, 200), e.to_string());
                continue;
            }
            Err(e) => return Err(e),
        };
        let skip = match target {
            Some(t) if t.is_dir() => {
                let why = "a folder is in its place".to_owned();
                if !opts.keep_going {
                    return Err(AdbError::Refused(format!(
                        "{}: {why}",
                        buddy_adb::text::show_bytes(&item.dst, 200)
                    )));
                }
                report.error(buddy_adb::text::show_bytes(&item.dst, 200), why);
                true
            }
            Some(t) => {
                let go = goes(opts.conflict, item.mtime, Some(t.mtime));
                if !go {
                    report.skipped += 1;
                }
                !go
            }
            None => false,
        };
        if skip {
            p.files_done += 1;
            p.bytes_done += item.size;
            on_progress(&p);
            continue;
        }
        // (a short part name of its own - 012-correctness F4 - and this
        // job's own: two jobs copying one file into one folder never share
        // a part, so "the part is gone" proves the job's own `mv` placed
        // the file - 012-robustness L2. The parts of a batch are removed
        // when it fails while the phone is there.)
        let part = join(
            &parent(&item.dst),
            format!(".buddy-part-{}", tokens_tag(&mark, tokens)).as_bytes(),
        );
        // (`mv -n` onto a name that was free: never onto a file another
        // job put there meanwhile; and each file's own token after it, so
        // a copy is counted only by the job whose command put it there -
        // 012-robustness L2)
        let token = format!("{mark}-{}", tokens);
        tokens += 1;
        let c = Cmd::new("cp")
            .lit("-p")
            .lit("--")
            .path(&item.src)?
            .path(&part)?
            .and(
                Cmd::new("mv")
                    .lit(if target.is_some() { "-f" } else { "-n" })
                    .lit("--")
                    .path(&part)?
                    .path(&item.dst)?,
            )
            .and(Cmd::new("echo").arg(&token)?);
        batch_bytes += item.size;
        cmds.push(c);
        batch.push((item, part, token));
        let full = batch.len() >= COPY_BATCH || batch_bytes >= COPY_BYTES || it.peek().is_none();
        if full {
            run_batch(
                dev,
                &mut s,
                &ctl,
                std::mem::take(&mut cmds),
                std::mem::take(&mut batch),
                batch_bytes,
                opts,
                cancel,
                report,
                pairs,
                &mut p,
            )?;
            batch_bytes = 0;
            on_progress(&p);
        }
    }
    if !batch.is_empty() {
        run_batch(
            dev,
            &mut s,
            &ctl,
            cmds,
            batch,
            batch_bytes,
            opts,
            cancel,
            report,
            pairs,
            &mut p,
        )?;
        on_progress(&p);
    }
    if s.usable() {
        s.quit();
    }
    Ok(())
}

/// A part's name for file `k` of a job (`mark`: the job's random marker).
fn tokens_tag(mark: &str, k: u64) -> String {
    format!("{}{k:04x}", &mark[..12])
}

/// One batch's commands run, then each copy checked.
#[allow(clippy::too_many_arguments)]
fn run_batch(
    dev: &Device,
    s: &mut Sync,
    ctl: &Ctl,
    cmds: Vec<Cmd>,
    batch: Vec<(Item, Vec<u8>, String)>,
    bytes: u64,
    opts: &Opts,
    cancel: &Cancel,
    report: &mut Report,
    pairs: &mut Vec<Pair>,
    p: &mut Progress,
) -> Result<()> {
    // (a long copy prints nothing: its time limit grows with its size, at
    // 10 MB/s at the least)
    let limit = Duration::from_secs(120 + bytes / (10 * 1024 * 1024));
    let mut said: Vec<u8> = Vec::new();
    let r = (|| -> Result<()> {
        for c in dev.joined(cmds) {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            dev.still_same(cancel)?;
            let o = dev.run(&c, &Ctl::timeout(limit).with_cancel(cancel))?;
            said.extend_from_slice(&o.stdout);
        }
        Ok(())
    })();
    if let Err(e) = r {
        // (the parts of this batch removed while the phone is there)
        let parts: Vec<Vec<u8>> = batch.iter().map(|(_, part, _)| part.clone()).collect();
        if dev.still_same(&Cancel::new()).is_ok()
            && let Ok(cmds) = dev.with_paths(&Cmd::new("rm").lit("-f").lit("--"), &parts)
        {
            for c in cmds {
                let _ = dev.run(&c, &Ctl::timeout(SHORT));
            }
        }
        return Err(e);
    }
    if !s.usable() {
        dev.still_same(cancel)?;
        *s = Sync::open(&dev.adb, &dev.t, &dev.features, ctl)?;
    }
    let said: std::collections::HashSet<&[u8]> = said.split(|&c| c == b'\n').collect();
    let mut left = Vec::new();
    // (the answers are asked for a batch at a time - one round trip for
    // many files, not one each: the placed files first, then the part
    // names of those that are placed and were counted by the command)
    let dsts: Vec<&[u8]> = batch.iter().map(|(i, _, _)| i.dst.as_slice()).collect();
    let placed: Vec<bool> = s
        .stat_many(&dsts)?
        .into_iter()
        .zip(&batch)
        .map(|(st, (item, _, _))| match st {
            Some(st) => s.size_is(st.size, item.size),
            None => false,
        })
        .collect();
    let counted: Vec<usize> = (0..batch.len())
        .filter(|&k| placed[k] && said.contains(batch[k].2.as_bytes()))
        .collect();
    let part_names: Vec<&[u8]> = counted.iter().map(|&k| batch[k].1.as_slice()).collect();
    let part_stats = s.stat_many(&part_names)?;
    let mut part_gone = vec![false; batch.len()];
    for (&k, st) in counted.iter().zip(&part_stats) {
        part_gone[k] = st.is_none();
    }
    for (k, (item, part, _token)) in batch.into_iter().enumerate() {
        p.files_done += 1;
        p.bytes_done += item.size;
        let done = placed[k] && part_gone[k];
        if done {
            report.files += 1;
            report.bytes += item.size;
            pairs.push(Pair {
                src: item.src,
                dst: item.dst,
                size: item.size,
                mtime: item.mtime,
                collided: item.collided,
            });
        } else {
            let shown = buddy_adb::text::show_bytes(&item.src, 200);
            if !opts.keep_going {
                return Err(AdbError::Fail(format!("{shown} could not be copied")));
            }
            report.error(shown, "could not be copied".into());
            left.push(part);
        }
    }
    if !left.is_empty() {
        for c in dev.with_paths(&Cmd::new("rm").lit("-f").lit("--"), &left)? {
            let _ = dev.run(&c, &Ctl::timeout(SHORT));
        }
    }
    Ok(())
}

/// Copies verified: each copy's SHA-256 is its source's (the sizes were
/// checked already). Ok(number hashed) - above [`hash_limit`] only the
/// files whose names collided; Err with the files that differ.
pub fn verify_pairs(
    dev: &Device,
    pairs: &[Pair],
    cancel: &Cancel,
) -> Result<std::result::Result<u64, Vec<String>>> {
    let total: u64 = pairs.iter().map(|p| p.size).sum();
    // (above the limit only the files whose names were given a number -
    // one name with another on a case-blind target - are hashed)
    let pairs: Vec<&Pair> = if total > hash_limit() {
        pairs.iter().filter(|p| p.collided).collect()
    } else {
        pairs.iter().collect()
    };
    if pairs.is_empty() {
        return Ok(Ok(0));
    }
    let mut paths = Vec::with_capacity(pairs.len() * 2);
    for p in &pairs {
        paths.push(p.src.clone());
        paths.push(p.dst.clone());
    }
    let sums = sha256_many(dev, &paths, cancel)?;
    let mut bad = Vec::new();
    for (k, p) in pairs.iter().enumerate() {
        let (x, y) = (&sums[2 * k], &sums[2 * k + 1]);
        if x.is_none() || x != y {
            bad.push(buddy_adb::text::show_bytes(&p.src, 200));
        }
    }
    Ok(if bad.is_empty() {
        Ok(pairs.len() as u64)
    } else {
        Err(bad)
    })
}

/// Removes the sources a move copied: the files, then their folders
/// (deepest first) where they are empty now. `folders`: the folders of
/// the move's sources (`rmdir` leaves one that still holds something).
/// Each file is looked at again first: one whose size or time is no
/// longer what was copied (still being written, changed since) is kept
/// and noted in `report` (012-robustness M2). Returns how many went.
pub fn remove_sources(
    dev: &Device,
    files_done: &[Source],
    folders: &[Vec<u8>],
    report: &mut Report,
    cancel: &Cancel,
) -> Result<u64> {
    // the files: `rm -f`, never recursive (a folder that took a copied
    // file's place since is not removed), each checked against the roots
    for f in files_done {
        if !files::may_delete(&f.path) {
            return Err(AdbError::Refused(format!(
                "{} is never deleted",
                buddy_adb::text::show_bytes(&f.path, 200)
            )));
        }
    }
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    // (looked at a folder at a time - one listing for its files, not a
    // STAT each: 20,000 files are one request)
    let mut by_dir: std::collections::BTreeMap<Vec<u8>, Vec<&Source>> = Default::default();
    for f in files_done {
        by_dir.entry(parent(&f.path)).or_default().push(f);
    }
    let mut gone: Vec<Vec<u8>> = Vec::with_capacity(files_done.len());
    for (dir, fs) in by_dir {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if !s.usable() {
            dev.still_same(cancel)?;
            s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        }
        let now: std::collections::HashMap<Vec<u8>, FileStat> = match s.list(&dir, MAX_ENTRIES) {
            Ok(v) => v.into_iter().map(|e| (e.name, e.stat)).collect(),
            Err(AdbError::NotFound(_)) => Default::default(),
            Err(e) if e.is_connection() || e == AdbError::Cancelled => return Err(e),
            // (a folder that can't be read: its sources are kept)
            Err(_) => {
                for f in fs {
                    report.error(
                        buddy_adb::text::show_bytes(&f.path, 200),
                        "could not be looked at again: kept on the phone".into(),
                    );
                }
                continue;
            }
        };
        for f in fs {
            match now.get(base_name(&f.path)) {
                None => {}
                Some(st) if st.is_file() && s.size_is(st.size, f.size) && st.mtime == f.mtime => {
                    gone.push(f.path.clone());
                }
                Some(_) => report.error(
                    buddy_adb::text::show_bytes(&f.path, 200),
                    "changed since it was copied: kept on the phone".into(),
                ),
            }
        }
    }
    if s.usable() {
        s.quit();
    }
    for c in dev.with_paths(&Cmd::new("rm").lit("-f").lit("--"), &gone)? {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dev.still_same(cancel)?;
        dev.run_ok(
            &c,
            &Ctl::timeout(Duration::from_secs(600)).with_cancel(cancel),
        )?;
    }
    let n = gone.len() as u64;
    let mut dirs: Vec<Vec<u8>> = folders
        .iter()
        .filter(|d| files::may_delete(d))
        .cloned()
        .collect();
    // (deepest first: a parent after its children)
    dirs.sort_by_key(|d| std::cmp::Reverse(d.iter().filter(|&&c| c == b'/').count()));
    dirs.dedup();
    let mut parts = Vec::with_capacity(dirs.len());
    for d in &dirs {
        parts.push(Cmd::new("rmdir").lit("--").path(d)?);
    }
    for c in dev.joined(parts) {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dev.still_same(cancel)?;
        // (a folder that is not empty stays: its status is not an error)
        let _ = dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(60)).with_cancel(cancel),
        );
    }
    Ok(n)
}

/// The folders of a source on the phone, itself first (empty when it is a
/// file): what a move removes once they are empty.
pub fn folders_of(dev: &Device, src: &[u8], cancel: &Cancel) -> Result<Vec<Vec<u8>>> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let r = folders_in(&mut s, src, cancel);
    if s.usable() {
        s.quit();
    }
    r
}

fn folders_in(s: &mut Sync, src: &[u8], cancel: &Cancel) -> Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut stack = vec![src.to_vec()];
    while let Some(d) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if !s.stat(&d)?.is_some_and(|st| st.is_dir()) {
            continue;
        }
        for e in s.list(&d, MAX_ENTRIES)? {
            if e.stat.is_dir() {
                stack.push(join(&d, &e.name));
            }
        }
        out.push(d);
        if out.len() >= MAX_ITEMS {
            return Err(AdbError::TooLarge(
                "the folder tree (over a million entries)",
            ));
        }
    }
    Ok(out)
}

/// Moves files and folders into the phone's folder `dest` (see the
/// module's notes). A source already in `dest` (by any name) is left; a
/// source that is a link is moved as the link, never what it leads to
/// (012-security L3).
pub fn move_within(
    dev: &Device,
    srcs: &[Vec<u8>],
    dest: &[u8],
    conflict: Conflict,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report> {
    let mut report = Report::default();
    move_within_into(dev, srcs, dest, conflict, cancel, on_progress, &mut report)?;
    Ok(report)
}

/// As [`move_within`]; what was done so far stays in `report` when it
/// ends with an error (a cancel, the cable: 012-robustness L1).
pub fn move_within_into(
    dev: &Device,
    srcs: &[Vec<u8>],
    dest: &[u8],
    conflict: Conflict,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
) -> Result<()> {
    if srcs.is_empty() {
        return Ok(());
    }
    let checked = check_targets(dev, srcs, dest, true, cancel)?;
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut p = Progress {
        files_total: srcs.len() as u64,
        ..Default::default()
    };
    on_progress(&p);
    let fs_same = match same_fs(dev, &parent(&srcs[0]), dest, cancel) {
        Ok(x) => x,
        Err(AdbError::Cancelled) => return Err(AdbError::Cancelled),
        Err(e) if e.is_connection() => return Err(e),
        Err(_) => None,
    };
    let fold = crate::transfer::phone_fold(dest);
    let mut top_taken = std::collections::HashSet::new();
    for (k, src) in srcs.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let shown = buddy_adb::text::show_bytes(src, 200);
        p.current = shown.clone();
        let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        let Some(lst) = s.lstat(src)? else {
            report.error(shown, "not there any more".into());
            continue;
        };
        if checked.here(k, src, dest) {
            report.skipped += 1;
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        // (two of the job's names that are one name there: a number)
        let (name, renumbered) =
            crate::transfer::unique_bytes(&mut top_taken, base_name(src), fold);
        report.renamed += renumbered as u64;
        let mut target = join(dest, &name);
        if lst.is_symlink() {
            // a link moves as the link (`mv` keeps it one): never what it
            // leads to; where the target can't take a link, it stays
            match s.lstat(&target)? {
                Some(_) if conflict != Conflict::Rename => {
                    report.skipped += 1;
                }
                existing => {
                    if existing.is_some() {
                        target = join(
                            dest,
                            &crate::transfer::free_remote_name(&mut s, dest, &name)?,
                        );
                        report.renamed += 1;
                    }
                    dev.still_same(cancel)?;
                    let c = Cmd::new("mv")
                        .lit("-n")
                        .lit("--")
                        .path(src)?
                        .path(&target)?;
                    let r = dev.run(
                        &c,
                        &Ctl::timeout(Duration::from_secs(120)).with_cancel(cancel),
                    );
                    if !s.usable() {
                        s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
                    }
                    let moved = s.lstat(src)?.is_none() && s.lstat(&target)?.is_some();
                    match r {
                        _ if moved => report.files += 1,
                        Err(e) if e.is_connection() || e == AdbError::Cancelled => return Err(e),
                        _ => report.error(
                            shown,
                            "a link: moved only as a link, and the target folder took none (it stays)"
                                .into(),
                        ),
                    }
                }
            }
            p.files_done += 1;
            on_progress(&p);
            if s.usable() {
                s.quit();
            }
            continue;
        }
        let Some(st) = s.stat(src)? else {
            report.error(shown, "not there any more".into());
            continue;
        };
        let existing = s.stat(&target)?;
        // a rename when nothing is in the way (or a file over a file)
        let rename = match (&existing, conflict) {
            (None, _) => Some(false),
            // (a folder onto a folder: merged, file by file - each file
            // that exists is skipped and its source kept, as a move across
            // the cable does: 012-correctness Info 1)
            (Some(t), Conflict::Skip) if t.is_dir() && st.is_dir() => Some(false),
            (Some(_), Conflict::Skip) => None,
            (Some(_), Conflict::Rename) => {
                target = join(
                    dest,
                    &crate::transfer::free_remote_name(&mut s, dest, &name)?,
                );
                report.renamed += 1;
                Some(false)
            }
            (Some(t), Conflict::Newer) if st.is_file() && t.is_file() => {
                (st.mtime > t.mtime + SAME_TIME).then_some(true)
            }
            (Some(t), Conflict::Overwrite) if st.is_file() && t.is_file() => Some(true),
            // (a folder in the way: merged by a copy, per file)
            (Some(_), _) => Some(false),
        };
        let Some(over) = rename else {
            report.skipped += 1;
            p.files_done += 1;
            on_progress(&p);
            continue;
        };
        // (something there by this name, and the phone can't say which
        // file a path is: it may be this source under another name - a
        // merge would copy its files onto themselves and remove them, a
        // `mv -f` replace it with itself. Refused: 012-confirmation N2.
        // A copy goes on: through a part file, a file copied onto itself
        // gets its own content back, and its source is never removed.)
        if existing.is_some() && target == join(dest, &name) && !checked.knows(k) {
            report.error(shown, UNKNOWN_IDENTITY.into());
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        let clash = existing.is_some() && !over && target == join(dest, &name);
        if fs_same == Some(true) && !clash {
            let c = Cmd::new("mv")
                .lit(if over { "-f" } else { "-n" })
                .lit("--")
                .path(src)?
                .path(&target)?;
            dev.still_same(cancel)?;
            let r = dev.run(
                &c,
                &Ctl::timeout(Duration::from_secs(120)).with_cancel(cancel),
            );
            if !s.usable() {
                s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
            }
            let moved = s.stat(src)?.is_none() && s.stat(&target)?.is_some();
            match (r, moved) {
                (_, true) => {
                    report.files += 1;
                    report.bytes += if st.is_file() { st.size } else { 0 };
                }
                (Err(e), false) if e.is_connection() || e == AdbError::Cancelled => return Err(e),
                (Err(e), false) => report.error(shown, e.to_string()),
                (Ok(o), false) => {
                    let why =
                        buddy_adb::text::clean_line(String::from_utf8_lossy(&o.stderr).trim(), 200);
                    report.error(
                        shown,
                        if why.is_empty() {
                            "not moved".into()
                        } else {
                            why
                        },
                    );
                }
            }
            p.files_done += 1;
            on_progress(&p);
            if s.usable() {
                s.quit();
            }
            continue;
        }
        // another file system, or a folder to merge: copy, verify, remove
        let folders = folders_in(&mut s, src, cancel)?;
        if s.usable() {
            s.quit();
        }
        let opts = Opts::manager(conflict);
        let failed_before = report.failed();
        let mut pairs = Vec::new();
        // (this source's files and bytes in the job's progress: a move that
        // became a copy shows how far it is - 012-correctness F10)
        let base = p.clone();
        let mut last = p.clone();
        let into = Into {
            top: target.clone(),
            fold,
            collided: renumbered,
            unsure: fold.unsure(base_name(src)),
        };
        let r = copy_one(
            dev,
            src,
            into,
            &opts,
            cancel,
            &mut |q| {
                let mut x = base.clone();
                x.files_total = base.files_total - 1 + q.files_total;
                x.files_done = base.files_done + q.files_done;
                x.bytes_total = base.bytes_total + q.bytes_total;
                x.bytes_done = base.bytes_done + q.bytes_done;
                x.current = if q.current.is_empty() {
                    base.current.clone()
                } else {
                    q.current.clone()
                };
                last = x.clone();
                on_progress(&x);
            },
            report,
            &mut pairs,
        );
        match r {
            Ok(()) => {}
            Err(e @ AdbError::Refused(_)) => {
                report.error(shown, e.to_string());
                p.files_done += 1;
                on_progress(&p);
                continue;
            }
            Err(e) => return Err(e),
        }
        p = last;
        let hashed = match verify_pairs(dev, &pairs, cancel)? {
            Ok(n) => n,
            Err(bad) => {
                for b in bad {
                    report.error(
                        b,
                        "the copy differs from the source (SHA-256): the source is kept".into(),
                    );
                }
                on_progress(&p);
                continue;
            }
        };
        report.hashed += hashed;
        if report.failed() > failed_before {
            // (an error in the copy: every source kept)
            on_progress(&p);
            continue;
        }
        let done: Vec<Source> = pairs
            .iter()
            .map(|p| Source {
                path: p.src.clone(),
                size: p.size,
                mtime: p.mtime,
            })
            .collect();
        let gone = remove_sources(dev, &done, &folders, report, cancel)?;
        report.deleted += gone;
        on_progress(&p);
    }
    Ok(())
}

/// One source copied to exactly `into.top` (its name already chosen);
/// refused before anything is copied when a target folder is a source
/// folder under another name.
#[allow(clippy::too_many_arguments)]
fn copy_one(
    dev: &Device,
    src: &[u8],
    into: Into,
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
    pairs: &mut Vec<Pair>,
) -> Result<()> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let st = s
        .stat(src)?
        .ok_or_else(|| AdbError::NotFound(buddy_adb::text::show_bytes(src, 200)))?;
    let mut dirs = Vec::new();
    let mut src_dirs = Vec::new();
    let mut items = Vec::new();
    plan(
        &mut s,
        src,
        &st,
        into,
        &mut dirs,
        &mut src_dirs,
        &mut items,
        report,
        cancel,
    )?;
    if s.usable() {
        s.quit();
    }
    let targets = onto_itself(dev, &src_dirs, &dirs, cancel)?;
    if targets.onto_itself {
        return Err(AdbError::Refused(
            "the target is this folder under another name: nothing was copied or removed".into(),
        ));
    }
    crate::transfer::mkdir_many(dev, &dirs, cancel)?;
    report.folders += dirs.len() as u64;
    copy_items(
        dev,
        items,
        opts,
        cancel,
        on_progress,
        report,
        pairs,
        &targets.new_dirs,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itself() {
        assert!(into_itself(b"/sdcard/a", b"/sdcard/a"));
        assert!(into_itself(b"/sdcard/a", b"/sdcard/a/b"));
        assert!(into_itself(b"/sdcard/a/", b"/sdcard/./a/b/"));
        assert!(!into_itself(b"/sdcard/a", b"/sdcard/ab"));
        assert!(!into_itself(b"/sdcard/a", b"/sdcard"));
        assert!(into_itself(b"/", b"/sdcard"));
    }
}
