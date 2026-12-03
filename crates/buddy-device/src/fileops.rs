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

/// The SHA-256 of each file on the phone (`sha256sum`), lower-case hex;
/// None where the phone gave none.
pub fn sha256_many(
    dev: &Device,
    paths: &[Vec<u8>],
    cancel: &Cancel,
) -> Result<Vec<Option<String>>> {
    let out = files::sections(dev, paths, cancel, |p| {
        Cmd::new("sha256sum").lit("--").path(p)
    })?;
    Ok(out
        .into_iter()
        .map(|o| {
            let hex: Vec<u8> = o.iter().copied().take(64).collect();
            (hex.len() == 64 && hex.iter().all(u8::is_ascii_hexdigit))
                .then(|| String::from_utf8_lossy(&hex).to_ascii_lowercase())
        })
        .collect())
}

/// Whether two paths are on one file system (`stat -c %d`); None when
/// the phone does not say.
pub fn same_fs(dev: &Device, a: &[u8], b: &[u8], cancel: &Cancel) -> Result<Option<bool>> {
    let out = files::sections(dev, &[a.to_vec(), b.to_vec()], cancel, |p| {
        Cmd::new("stat").lit("-c").lit("%d").lit("--").path(p)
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
        // (a folder that can't be read is left out, as `du` does)
        let Ok(list) = s.list(&dir, MAX_ENTRIES) else {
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

/// A file copied inside the phone: (source, copy, size).
pub type Pair = (Vec<u8>, Vec<u8>, u64);

/// One file to copy.
struct Item {
    src: Vec<u8>,
    dst: Vec<u8>,
    size: u64,
    mtime: i64,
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
}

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
) -> Result<bool> {
    if src_dirs.is_empty() || dst_dirs.is_empty() {
        return Ok(false);
    }
    let mut all = src_dirs.to_vec();
    all.extend_from_slice(dst_dirs);
    let real = files::resolve(dev, &all, cancel)?;
    let (a, b) = real.split_at(src_dirs.len());
    Ok(b.iter()
        .filter(|d| d.id.is_some() || !d.path.is_empty())
        .any(|d| a.iter().any(|s| s.same(d))))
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
    let checked = check_targets(dev, srcs, dest, false, cancel)?;
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut report = Report::default();
    let mut dirs: Vec<Vec<u8>> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    let mut src_dirs: Vec<Vec<u8>> = Vec::new();
    for (k, src) in srcs.iter().enumerate() {
        let Some(st) = s.stat(src)? else {
            report.error(
                buddy_adb::text::show_bytes(src, 200),
                "not there any more".into(),
            );
            continue;
        };
        let name = base_name(src).to_vec();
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
        plan(&mut s, src, &st, top, &mut dirs, &mut src_dirs, &mut items, cancel)?;
    }
    if s.usable() {
        s.quit();
    }
    if onto_itself(dev, &src_dirs, &dirs, cancel)? {
        return Err(AdbError::Refused(
            "a target folder is a source folder under another name: nothing was copied".into(),
        ));
    }
    crate::transfer::mkdir_many(dev, &dirs, cancel)?;
    report.folders += dirs.len() as u64;
    let (r, pairs) = copy_items(dev, items, opts, cancel, on_progress)?;
    report.add(&r);
    Ok((report, pairs))
}

/// A source's folders and files, its copy under `top` (`dirs`: the
/// target's folders, `src_dirs`: the source's).
#[allow(clippy::too_many_arguments)]
fn plan(
    s: &mut Sync,
    src: &[u8],
    st: &FileStat,
    top: Vec<u8>,
    dirs: &mut Vec<Vec<u8>>,
    src_dirs: &mut Vec<Vec<u8>>,
    items: &mut Vec<Item>,
    cancel: &Cancel,
) -> Result<()> {
    if st.is_file() {
        items.push(Item {
            src: src.to_vec(),
            dst: top,
            size: st.size,
            mtime: st.mtime,
        });
        return Ok(());
    }
    if !st.is_dir() {
        return Err(AdbError::Refused(format!(
            "{} is not a regular file or folder",
            buddy_adb::text::show_bytes(src, 200)
        )));
    }
    let mut stack = vec![(src.to_vec(), top)];
    while let Some((sdir, ddir)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dirs.push(ddir.clone());
        src_dirs.push(sdir.clone());
        for e in s.list(&sdir, MAX_ENTRIES)? {
            if items.len() + dirs.len() + stack.len() >= MAX_ITEMS {
                return Err(AdbError::TooLarge(
                    "the folder tree (over a million entries)",
                ));
            }
            let from = join(&sdir, &e.name);
            let to = join(&ddir, &e.name);
            if e.stat.is_dir() {
                stack.push((from, to));
            } else if e.stat.is_file() {
                items.push(Item {
                    src: from,
                    dst: to,
                    size: e.stat.size,
                    mtime: e.stat.mtime,
                });
            }
            // (links and device nodes inside a folder are left, as a pull
            // leaves them)
        }
    }
    Ok(())
}

/// The files copied, many per command: each to a part name, then into
/// place; checked by STAT after each command.
fn copy_items(
    dev: &Device,
    items: Vec<Item>,
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<(Report, Vec<Pair>)> {
    let mut report = Report::default();
    let mut pairs = Vec::new();
    let mut p = Progress {
        files_total: items.len() as u64,
        bytes_total: items.iter().map(|i| i.size).sum(),
        ..Default::default()
    };
    on_progress(&p);
    if items.is_empty() {
        return Ok((report, pairs));
    }
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut batch: Vec<(Item, Vec<u8>)> = Vec::new();
    let mut batch_bytes = 0u64;
    let mut cmds: Vec<Cmd> = Vec::new();
    let mut it = items.into_iter().peekable();
    while let Some(item) = it.next() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if !s.usable() {
            dev.still_same(cancel)?;
            s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        }
        let target = match s.stat(&item.dst) {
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
        // (a short part name of its own, the same for the same file in
        // every run: a rerun after an unplug writes over what a cut copy
        // left - 012-correctness F4, 012-robustness L3)
        let part = crate::files::remote_part(&item.dst, item.size, item.mtime);
        let c = Cmd::new("cp")
            .lit("-p")
            .lit("--")
            .path(&item.src)?
            .path(&part)?
            .and(
                Cmd::new("mv")
                    .lit("-f")
                    .lit("--")
                    .path(&part)?
                    .path(&item.dst)?,
            );
        batch_bytes += item.size;
        cmds.push(c);
        batch.push((item, part));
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
                &mut report,
                &mut pairs,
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
            &mut report,
            &mut pairs,
            &mut p,
        )?;
        on_progress(&p);
    }
    if s.usable() {
        s.quit();
    }
    Ok((report, pairs))
}

/// One batch's commands run, then each copy checked.
#[allow(clippy::too_many_arguments)]
fn run_batch(
    dev: &Device,
    s: &mut Sync,
    ctl: &Ctl,
    cmds: Vec<Cmd>,
    batch: Vec<(Item, Vec<u8>)>,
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
    let r = (|| -> Result<()> {
        for c in dev.joined(cmds) {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            dev.still_same(cancel)?;
            dev.run(&c, &Ctl::timeout(limit).with_cancel(cancel))?;
        }
        Ok(())
    })();
    if let Err(e) = r {
        // (the parts of this batch removed while the phone is there)
        let parts: Vec<Vec<u8>> = batch.iter().map(|(_, part)| part.clone()).collect();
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
    let mut left = Vec::new();
    for (item, part) in batch {
        p.files_done += 1;
        p.bytes_done += item.size;
        let placed = match s.stat(&item.dst)? {
            Some(st) => s.size_is(st.size, item.size),
            None => false,
        };
        let done = placed && s.stat(&part)?.is_none();
        if done {
            report.files += 1;
            report.bytes += item.size;
            pairs.push((item.src, item.dst, item.size));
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
/// checked already). Ok(number hashed) - 0 above [`HASH_LIMIT`]; Err with
/// the files that differ.
pub fn verify_pairs(
    dev: &Device,
    pairs: &[Pair],
    cancel: &Cancel,
) -> Result<std::result::Result<u64, Vec<String>>> {
    let total: u64 = pairs.iter().map(|p| p.2).sum();
    if total > HASH_LIMIT || pairs.is_empty() {
        return Ok(Ok(0));
    }
    let mut paths = Vec::with_capacity(pairs.len() * 2);
    for (a, b, _) in pairs {
        paths.push(a.clone());
        paths.push(b.clone());
    }
    let sums = sha256_many(dev, &paths, cancel)?;
    let mut bad = Vec::new();
    for (k, (a, _, _)) in pairs.iter().enumerate() {
        let (x, y) = (&sums[2 * k], &sums[2 * k + 1]);
        if x.is_none() || x != y {
            bad.push(buddy_adb::text::show_bytes(a, 200));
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
pub fn remove_sources(
    dev: &Device,
    files_done: &[Vec<u8>],
    folders: &[Vec<u8>],
    cancel: &Cancel,
) -> Result<u64> {
    // the files: `rm -f`, never recursive (a folder that took a copied
    // file's place since is not removed), each checked against the roots
    for p in files_done {
        if !files::may_delete(p) {
            return Err(AdbError::Refused(format!(
                "{} is never deleted",
                buddy_adb::text::show_bytes(p, 200)
            )));
        }
    }
    for c in dev.with_paths(&Cmd::new("rm").lit("-f").lit("--"), files_done)? {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dev.still_same(cancel)?;
        dev.run_ok(
            &c,
            &Ctl::timeout(Duration::from_secs(600)).with_cancel(cancel),
        )?;
    }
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
    Ok(files_done.len() as u64)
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
    if srcs.is_empty() {
        return Ok(Report::default());
    }
    let checked = check_targets(dev, srcs, dest, true, cancel)?;
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut report = Report::default();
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
        let name = base_name(src).to_vec();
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
                    let c = Cmd::new("mv").lit("-n").lit("--").path(src)?.path(&target)?;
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
        let (mut r, pairs) = match copy_one(dev, src, &target, &opts, cancel) {
            Ok(x) => x,
            Err(e @ AdbError::Refused(_)) => {
                report.error(shown, e.to_string());
                p.files_done += 1;
                on_progress(&p);
                continue;
            }
            Err(e) => return Err(e),
        };
        let hashed = match verify_pairs(dev, &pairs, cancel)? {
            Ok(n) => n,
            Err(bad) => {
                for b in bad {
                    r.error(
                        b,
                        "the copy differs from the source (SHA-256): the source is kept".into(),
                    );
                }
                report.add(&r);
                p.files_done += 1;
                on_progress(&p);
                continue;
            }
        };
        r.hashed += hashed;
        if r.failed() > 0 {
            // (an error in the copy: every source kept)
            report.add(&r);
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        let done: Vec<Vec<u8>> = pairs.iter().map(|(a, _, _)| a.clone()).collect();
        r.deleted += remove_sources(dev, &done, &folders, cancel)?;
        report.add(&r);
        p.files_done += 1;
        on_progress(&p);
    }
    Ok(report)
}

/// One source copied to exactly `target` (its name already chosen);
/// refused before anything is copied when a target folder is a source
/// folder under another name.
fn copy_one(
    dev: &Device,
    src: &[u8],
    target: &[u8],
    opts: &Opts,
    cancel: &Cancel,
) -> Result<(Report, Vec<Pair>)> {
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
        target.to_vec(),
        &mut dirs,
        &mut src_dirs,
        &mut items,
        cancel,
    )?;
    if s.usable() {
        s.quit();
    }
    if onto_itself(dev, &src_dirs, &dirs, cancel)? {
        return Err(AdbError::Refused(
            "the target is this folder under another name: nothing was copied or removed".into(),
        ));
    }
    crate::transfer::mkdir_many(dev, &dirs, cancel)?;
    let (mut r, pairs) = copy_items(dev, items, opts, cancel, &mut |_| {})?;
    r.folders += dirs.len() as u64;
    Ok((r, pairs))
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
