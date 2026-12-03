//! The file manager's jobs: copy and move between this computer and the
//! phone, inside each of them, and the small changes on this computer
//! (delete, rename, a folder's size). Everything here runs on workers
//! (`ops::file_job` and friends): every function is noted `gui-worker`.
//!
//! The rules of a move (SPEC 4.2, the 0.1.2 file manager):
//!
//! - a source is removed only after its copy is verified - the size, and
//!   the SHA-256 of both sides while the job is at most
//!   [`fileops::HASH_LIMIT`] - and only when the whole copy went without
//!   an error: otherwise every source is kept and the report says why;
//! - only the files that were copied are removed (a file skipped because
//!   it exists in the target stays), then their folders where empty;
//! - nothing moves into itself, and a root (of the system, the storage, or
//!   this computer) is never moved;
//! - across the cable (computer and phone) a move is asked first (the
//!   pane's question); the phone's identity is checked before its files
//!   are removed.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use buddy_adb::{AdbError, Cancel};
use buddy_device::Device;
use buddy_device::fileops::{self, HASH_LIMIT, Size};
use buddy_device::files::{self, Conflict, Copied, Opts, Progress, Report};
use buddy_device::identity::Identity;
use buddy_device::transfer::{MAX_ITEMS, SAME_TIME, free_local_name, goes, split_ext};

/// Where the sources of a job are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Srcs {
    Pc(Vec<PathBuf>),
    Phone(Vec<Vec<u8>>),
}

/// The folder a job copies or moves into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dest {
    Pc(PathBuf),
    Phone(Vec<u8>),
}

/// A copy or a move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileJob {
    pub srcs: Srcs,
    pub dest: Dest,
    pub moving: bool,
    pub conflict: Conflict,
}

impl FileJob {
    pub fn count(&self) -> usize {
        match &self.srcs {
            Srcs::Pc(v) => v.len(),
            Srcs::Phone(v) => v.len(),
        }
    }

    /// Between this computer and the phone.
    pub fn crosses(&self) -> bool {
        matches!(
            (&self.srcs, &self.dest),
            (Srcs::Pc(_), Dest::Phone(_)) | (Srcs::Phone(_), Dest::Pc(_))
        )
    }

    /// Whether the phone's side changes (its listing is read again).
    pub fn touches_phone(&self) -> bool {
        matches!(self.dest, Dest::Phone(_)) || (self.moving && matches!(self.srcs, Srcs::Phone(_)))
    }

    /// Whether this computer's side changes.
    pub fn touches_pc(&self) -> bool {
        matches!(self.dest, Dest::Pc(_)) || (self.moving && matches!(self.srcs, Srcs::Pc(_)))
    }

    /// One line for the job list: "Move 3 item(s) → phone /sdcard/x".
    pub fn label(&self) -> String {
        let what = if self.moving { "Move" } else { "Copy" };
        let into = match &self.dest {
            Dest::Pc(p) => format!("this computer {}", p.display()),
            Dest::Phone(p) => format!("phone {}", buddy_adb::text::show_bytes(p, 80)),
        };
        let n = self.count();
        let one = match &self.srcs {
            Srcs::Pc(v) if n == 1 => v[0].file_name().map(|n| n.to_string_lossy().into_owned()),
            Srcs::Phone(v) if n == 1 => {
                Some(buddy_adb::text::show_bytes(files::base_name(&v[0]), 60))
            }
            _ => None,
        };
        match one {
            Some(name) => format!("{what} {} → {into}", buddy_adb::text::clean_line(&name, 60)),
            None => format!("{what} {n} items → {into}"),
        }
    }
}

fn io_err(p: &Path, e: std::io::Error) -> AdbError {
    AdbError::Refused(format!("{}: {e}", p.display()))
}

// gui-worker: runs the job (ops::file_job's worker; the tests)
pub fn run(
    dev: Option<&Device>,
    job: &FileJob,
    identity: Option<&Identity>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report, AdbError> {
    let phone = || dev.ok_or_else(|| AdbError::Refused("no phone".into()));
    // (a move across the cable acts on the phone that was asked about)
    if job.moving && job.crosses() {
        if let Some(i) = identity {
            buddy_device::identity::verify(phone()?, i)?;
        } else {
            return Err(AdbError::Refused(
                "a move across the cable is asked first".into(),
            ));
        }
    }
    match (&job.srcs, &job.dest) {
        (Srcs::Pc(srcs), Dest::Pc(dest)) => {
            if job.moving {
                move_local(srcs, dest, job.conflict, cancel, on_progress)
            } else {
                copy_local(
                    srcs,
                    dest,
                    &Opts::manager(job.conflict),
                    cancel,
                    on_progress,
                )
                .map(|(r, _)| r)
            }
        }
        (Srcs::Phone(srcs), Dest::Phone(dest)) => {
            let dev = phone()?;
            if job.moving {
                fileops::move_within(dev, srcs, dest, job.conflict, cancel, on_progress)
            } else {
                fileops::copy_within(
                    dev,
                    srcs,
                    dest,
                    &Opts::manager(job.conflict),
                    cancel,
                    on_progress,
                )
                .map(|(r, _)| r)
            }
        }
        (Srcs::Pc(srcs), Dest::Phone(dest)) => {
            push_job(phone()?, srcs, dest, job, cancel, on_progress)
        }
        (Srcs::Phone(srcs), Dest::Pc(dest)) => {
            pull_job(phone()?, srcs, dest, job, identity, cancel, on_progress)
        }
    }
}

/// Progress over several sources: each one's own added to the ones before.
struct Sum {
    base: Progress,
}

impl Sum {
    fn feed(&self, p: &Progress) -> Progress {
        Progress {
            bytes_done: self.base.bytes_done + p.bytes_done,
            bytes_total: self.base.bytes_total + p.bytes_total,
            files_done: self.base.files_done + p.files_done,
            files_total: self.base.files_total + p.files_total,
            current: p.current.clone(),
        }
    }
}

// gui-worker: PC -> phone (ops::file_job's worker)
fn push_job(
    dev: &Device,
    srcs: &[PathBuf],
    dest: &[u8],
    job: &FileJob,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report, AdbError> {
    let mut report = Report::default();
    let mut copied: Vec<Copied> = Vec::new();
    let mut folders: Vec<PathBuf> = Vec::new();
    if job.moving {
        for s in srcs {
            refuse_local_root(s)?;
            folders.extend(local_folders(s, cancel)?);
        }
    }
    let mut sum = Sum {
        base: Progress::default(),
    };
    for s in srcs {
        let mut last = Progress::default();
        let (r, c) = files::push_with(
            dev,
            s,
            dest,
            &Opts::manager(job.conflict),
            cancel,
            &mut |p| {
                last = p.clone();
                on_progress(&sum.feed(p));
            },
        )?;
        sum.base = sum.feed(&last);
        report.add(&r);
        copied.extend(c);
    }
    if !job.moving {
        return Ok(report);
    }
    if report.failed() > 0 {
        report.error(
            "(the move)".into(),
            "not every file was copied: no source was removed".into(),
        );
        return Ok(report);
    }
    // verified: the sizes by STAT (the lanes), the SHA-256 when cheap
    let total: u64 = copied.iter().map(|c| c.size).sum();
    if total <= HASH_LIMIT && !copied.is_empty() {
        let paths: Vec<Vec<u8>> = copied.iter().map(|c| c.phone.clone()).collect();
        let sums = fileops::sha256_many(dev, &paths, cancel)?;
        let mut bad = 0;
        for (c, phone_sum) in copied.iter().zip(&sums) {
            let mine = sha256_local(&c.pc, cancel)?;
            if phone_sum.as_deref() != Some(mine.as_str()) {
                bad += 1;
                report.error(
                    c.pc.display().to_string(),
                    "the copy on the phone differs from this file (SHA-256)".into(),
                );
            }
        }
        if bad > 0 {
            report.error(
                "(the move)".into(),
                "a copy did not verify: no source was removed".into(),
            );
            return Ok(report);
        }
        report.hashed += copied.len() as u64;
    }
    let gone: Vec<(PathBuf, u64, Option<PathBuf>)> =
        copied.iter().map(|c| (c.pc.clone(), c.size, None)).collect();
    let mut notes = Report::default();
    report.deleted += remove_local(&gone, &folders, &mut notes, cancel)?;
    report.add(&notes);
    Ok(report)
}

// gui-worker: phone -> PC (ops::file_job's worker)
fn pull_job(
    dev: &Device,
    srcs: &[Vec<u8>],
    dest: &Path,
    job: &FileJob,
    identity: Option<&Identity>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report, AdbError> {
    let mut report = Report::default();
    let mut copied: Vec<Copied> = Vec::new();
    let mut folders: Vec<Vec<u8>> = Vec::new();
    if job.moving {
        // (the one check every removal on the phone goes through: a root
        // by any name - an alias, a mount view - is never moved; 012-security L1)
        files::check_removable(dev, srcs, cancel)?;
        for s in srcs {
            // a link is moved only as a link, which this computer can't
            // take from the phone: never what it leads to (012-security L3)
            if files::lstat(dev, s, cancel)?.is_some_and(|st| st.is_symlink()) {
                return Err(AdbError::Refused(format!(
                    "{} is a link: a link is moved only on the phone (copy it to take what it leads to)",
                    buddy_adb::text::show_bytes(s, 200)
                )));
            }
            folders.extend(fileops::folders_of(dev, s, cancel)?);
        }
    }
    let mut sum = Sum {
        base: Progress::default(),
    };
    for s in srcs {
        let mut last = Progress::default();
        let (r, c) = files::pull_with(
            dev,
            s,
            dest,
            &Opts::manager(job.conflict),
            cancel,
            &mut |p| {
                last = p.clone();
                on_progress(&sum.feed(p));
            },
        )?;
        sum.base = sum.feed(&last);
        report.add(&r);
        copied.extend(c);
    }
    if !job.moving {
        return Ok(report);
    }
    if report.failed() > 0 {
        report.error(
            "(the move)".into(),
            "not every file was copied: no source was removed".into(),
        );
        return Ok(report);
    }
    let mut bad = 0;
    for c in &copied {
        let ok = fs::symlink_metadata(&c.pc).is_ok_and(|m| m.is_file() && m.len() == c.size);
        if !ok {
            bad += 1;
            report.error(c.pc.display().to_string(), "the copy's size differs".into());
        }
    }
    let total: u64 = copied.iter().map(|c| c.size).sum();
    if bad == 0 && total <= HASH_LIMIT && !copied.is_empty() {
        let paths: Vec<Vec<u8>> = copied.iter().map(|c| c.phone.clone()).collect();
        let sums = fileops::sha256_many(dev, &paths, cancel)?;
        for (c, phone_sum) in copied.iter().zip(&sums) {
            let mine = sha256_local(&c.pc, cancel)?;
            if phone_sum.as_deref() != Some(mine.as_str()) {
                bad += 1;
                report.error(
                    buddy_adb::text::show_bytes(&c.phone, 200),
                    "the copy on this computer differs from the phone's file (SHA-256)".into(),
                );
            }
        }
        if bad == 0 {
            report.hashed += copied.len() as u64;
        }
    }
    if bad > 0 {
        report.error(
            "(the move)".into(),
            "a copy did not verify: no source was removed".into(),
        );
        return Ok(report);
    }
    // (the phone asked about, still: then its files go)
    if let Some(i) = identity {
        buddy_device::identity::verify(dev, i)?;
    }
    let done: Vec<Vec<u8>> = copied.iter().map(|c| c.phone.clone()).collect();
    report.deleted += fileops::remove_sources(dev, &done, &folders, cancel)?;
    Ok(report)
}

/// A root of this computer, or the home folder itself: never moved or
/// deleted.
// gui-worker: canonicalize (the moves' and deletes' checks)
fn refuse_local_root(p: &Path) -> Result<(), AdbError> {
    let home = dirs::home_dir();
    let real = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if real.parent().is_none()
        || p.parent().is_none()
        || home
            .as_deref()
            .is_some_and(|h| real == h || fs::canonicalize(h).is_ok_and(|h| h == real))
    {
        return Err(AdbError::Refused(format!(
            "{} is never moved or deleted",
            p.display()
        )));
    }
    Ok(())
}

// gui-worker: the folders of a local source, itself first (none for a file)
fn local_folders(p: &Path, cancel: &Cancel) -> Result<Vec<PathBuf>, AdbError> {
    let mut out = Vec::new();
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if !fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        for e in fs::read_dir(&d).map_err(|e| io_err(&d, e))? {
            let e = e.map_err(|e| io_err(&d, e))?;
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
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

// gui-worker: a move's sources on this computer removed (only files whose
// size is still the copied one, and never one that is its own copy under
// another name), then their folders where empty. `copy`: where each was
// copied on this computer (None: on the phone).
fn remove_local(
    files_done: &[(PathBuf, u64, Option<PathBuf>)],
    folders: &[PathBuf],
    report: &mut Report,
    cancel: &Cancel,
) -> Result<u64, AdbError> {
    let mut n = 0;
    for (p, size, copy) in files_done {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        if copy.as_deref().is_some_and(|c| same_file(p, c)) {
            report.error(
                p.display().to_string(),
                "its copy is this file under another name: kept".into(),
            );
            continue;
        }
        match fs::symlink_metadata(p) {
            Ok(m) if m.is_file() && m.len() == *size => match fs::remove_file(p) {
                Ok(()) => n += 1,
                Err(e) => report.error(p.display().to_string(), format!("not removed: {e}")),
            },
            Ok(_) => report.error(
                p.display().to_string(),
                "changed since it was copied: kept".into(),
            ),
            Err(_) => {}
        }
    }
    let mut dirs = folders.to_vec();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs {
        // (only when empty: a file left in it keeps it)
        let _ = fs::remove_dir(&d);
    }
    Ok(n)
}

// gui-worker: SHA-256 of a local file, lower-case hex
pub fn sha256_local(p: &Path, cancel: &Cancel) -> Result<String, AdbError> {
    let mut f = fs::File::open(p).map_err(|e| io_err(p, e))?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let n = f.read(&mut buf).map_err(|e| io_err(p, e))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(ctx
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Which file or folder a path is on this computer, links followed: the
/// device and inode on Unix; elsewhere the path as the system resolves it
/// (`canonicalize`: links, `.`/`..`, and on Windows the name's real case).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FileId {
    Node(u64, u64),
    Path(PathBuf),
}

// gui-worker: metadata / canonicalize (the moves' and copies' checks)
pub fn file_id(p: &Path) -> Option<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(p).ok().map(|m| FileId::Node(m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        fs::canonicalize(p).ok().map(FileId::Path)
    }
}

/// Whether two paths are one file or folder on this computer (both there).
// gui-worker: file_id
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (file_id(a), file_id(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Whether a source's own folder is `dest`, by any name (a link to it,
/// `/tmp` and `/private/tmp`, another case on Windows and macOS:
/// 012-correctness F1).
// gui-worker: same_file
fn in_dest_already(src: &Path, dest: &Path) -> bool {
    src.parent() == Some(dest) || src.parent().is_some_and(|p| same_file(p, dest))
}

/// Whether one of the target folders that exist already is a source
/// folder under another name: its files would be copied onto themselves -
/// and, in a move, then removed (012-correctness F1).
// gui-worker: file_id
fn local_onto_itself(src_dirs: &[PathBuf], dst_dirs: &[PathBuf]) -> bool {
    let ids: std::collections::HashSet<FileId> =
        src_dirs.iter().filter_map(|d| file_id(d)).collect();
    !ids.is_empty()
        && dst_dirs
            .iter()
            .filter_map(|d| file_id(d))
            .any(|id| ids.contains(&id))
}

/// Whether `dest` is `src` or inside it, on this computer (as the system
/// resolves both, links followed).
// gui-worker: canonicalize (the move's and copy's checks)
fn local_into_itself(src: &Path, dest: &Path) -> bool {
    let s = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    let d = fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    d.starts_with(&s)
}

fn mtime(m: &fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .map(buddy_device::transfer::secs)
        .unwrap_or(0)
}

/// A file copied on this computer: (source, copy, size).
pub type LocalPair = (PathBuf, PathBuf, u64);

/// One local file to copy.
struct LocalItem {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    mtime: i64,
}

// gui-worker: copies on this computer (ops::file_job's worker)
pub fn copy_local(
    srcs: &[PathBuf],
    dest: &Path,
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<(Report, Vec<LocalPair>), AdbError> {
    for s in srcs {
        if local_into_itself(s, dest) {
            return Err(AdbError::Refused(format!(
                "{} can't go into itself",
                s.display()
            )));
        }
    }
    let mut report = Report::default();
    let mut dirs = Vec::new();
    let mut src_dirs = Vec::new();
    let mut items = Vec::new();
    for s in srcs {
        let Some(name) = s.file_name() else {
            report.error(s.display().to_string(), "a path without a name".into());
            continue;
        };
        let meta = match fs::symlink_metadata(s) {
            Ok(m) if m.is_file() || m.is_dir() => m,
            Ok(_) => {
                report.error(
                    s.display().to_string(),
                    "not a regular file or folder (a link is not copied)".into(),
                );
                continue;
            }
            Err(e) => {
                report.error(s.display().to_string(), e.to_string());
                continue;
            }
        };
        let mut top = dest.join(name);
        let here = in_dest_already(s, dest);
        if (here || opts.conflict == Conflict::Rename) && fs::symlink_metadata(&top).is_ok() {
            top = dest.join(free_local_name(dest, name));
            report.renamed += 1;
        }
        plan_local(s, &meta, top, &mut dirs, &mut src_dirs, &mut items, cancel)?;
    }
    if local_onto_itself(&src_dirs, &dirs) {
        return Err(AdbError::Refused(
            "a target folder is a source folder under another name: nothing was copied".into(),
        ));
    }
    for d in &dirs {
        if let Err(e) = fs::create_dir_all(d) {
            report.error(d.display().to_string(), e.to_string());
        }
    }
    report.folders += dirs.len() as u64;
    let mut p = Progress {
        files_total: items.len() as u64,
        bytes_total: items.iter().map(|i| i.size).sum(),
        ..Default::default()
    };
    on_progress(&p);
    let mut done = Vec::new();
    for it in items {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        p.current = it.src.display().to_string();
        let target = fs::symlink_metadata(&it.dst).ok();
        let skip = match &target {
            Some(t) if t.is_dir() => {
                report.error(
                    it.dst.display().to_string(),
                    "a folder is in its place".into(),
                );
                true
            }
            Some(t) => {
                let go = goes(opts.conflict, it.mtime, Some(mtime(t)));
                if !go {
                    report.skipped += 1;
                }
                !go
            }
            None => false,
        };
        if !skip {
            match copy_file(&it.src, &it.dst, it.mtime, cancel) {
                Ok(n) => {
                    report.files += 1;
                    report.bytes += n;
                    done.push((it.src.clone(), it.dst.clone(), n));
                }
                Err(AdbError::Cancelled) => return Err(AdbError::Cancelled),
                Err(e) if opts.keep_going => {
                    report.error(it.src.display().to_string(), e.to_string());
                }
                Err(e) => return Err(e),
            }
        }
        p.files_done += 1;
        p.bytes_done += it.size;
        on_progress(&p);
    }
    Ok((report, done))
}

// gui-worker: a local source's plan (copy_local's; `dirs`: the target's
// folders, `src_dirs`: the source's)
fn plan_local(
    src: &Path,
    meta: &fs::Metadata,
    top: PathBuf,
    dirs: &mut Vec<PathBuf>,
    src_dirs: &mut Vec<PathBuf>,
    items: &mut Vec<LocalItem>,
    cancel: &Cancel,
) -> Result<(), AdbError> {
    if meta.is_file() {
        items.push(LocalItem {
            src: src.to_path_buf(),
            dst: top,
            size: meta.len(),
            mtime: mtime(meta),
        });
        return Ok(());
    }
    if !meta.is_dir() {
        return Err(AdbError::Refused(format!(
            "{} is not a regular file or folder",
            src.display()
        )));
    }
    let mut stack = vec![(src.to_path_buf(), top)];
    while let Some((sdir, ddir)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dirs.push(ddir.clone());
        src_dirs.push(sdir.clone());
        for e in fs::read_dir(&sdir).map_err(|e| io_err(&sdir, e))? {
            if items.len() + dirs.len() + stack.len() >= MAX_ITEMS {
                return Err(AdbError::TooLarge(
                    "the folder tree (over a million entries)",
                ));
            }
            let e = e.map_err(|e| io_err(&sdir, e))?;
            let path = e.path();
            // (links not followed: a link out of the folder is not copied)
            let Ok(m) = fs::symlink_metadata(&path) else {
                continue;
            };
            let to = ddir.join(e.file_name());
            if m.is_dir() {
                stack.push((path, to));
            } else if m.is_file() {
                items.push(LocalItem {
                    src: path,
                    dst: to,
                    size: m.len(),
                    mtime: mtime(&m),
                });
            }
        }
    }
    Ok(())
}

// gui-worker: one file copied through a part file, its time kept
fn copy_file(src: &Path, dst: &Path, mtime: i64, cancel: &Cancel) -> Result<u64, AdbError> {
    // (a short name of its own: a name of 231-255 bytes leaves no room
    // for more - 012-correctness F4)
    let part = dst.with_file_name(format!(
        ".buddy-part-{}",
        &buddy_adb::shell::marker()[..16]
    ));
    let r = (|| -> Result<u64, AdbError> {
        let mut from = fs::File::open(src).map_err(|e| io_err(src, e))?;
        let mut to = fs::File::create(&part).map_err(|e| io_err(&part, e))?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut n = 0u64;
        loop {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            let k = from.read(&mut buf).map_err(|e| io_err(src, e))?;
            if k == 0 {
                break;
            }
            std::io::Write::write_all(&mut to, &buf[..k]).map_err(|e| io_err(&part, e))?;
            n += k as u64;
        }
        to.sync_all().map_err(|e| io_err(&part, e))?;
        drop(to);
        if mtime > 0
            && let Ok(f) = fs::OpenOptions::new().write(true).open(&part)
        {
            let _ = f
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime as u64));
        }
        fs::rename(&part, dst).map_err(|e| io_err(dst, e))?;
        Ok(n)
    })();
    if r.is_err() {
        let _ = fs::remove_file(&part);
    }
    r
}

// gui-worker: moves on this computer (ops::file_job's worker)
fn move_local(
    srcs: &[PathBuf],
    dest: &Path,
    conflict: Conflict,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Report, AdbError> {
    for s in srcs {
        refuse_local_root(s)?;
        if local_into_itself(s, dest) {
            return Err(AdbError::Refused(format!(
                "{} can't go into itself",
                s.display()
            )));
        }
    }
    let mut report = Report::default();
    let mut p = Progress {
        files_total: srcs.len() as u64,
        ..Default::default()
    };
    on_progress(&p);
    for s in srcs {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        p.current = s.display().to_string();
        let Ok(meta) = fs::symlink_metadata(s) else {
            report.error(s.display().to_string(), "not there any more".into());
            continue;
        };
        if in_dest_already(s, dest) {
            report.skipped += 1;
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        let Some(name) = s.file_name() else { continue };
        let mut target = dest.join(name);
        let existing = fs::symlink_metadata(&target).ok();
        let plan = match (&existing, conflict) {
            (None, _) => Some(false),
            // (a folder onto a folder: merged, file by file - as a move
            // across the cable: 012-correctness Info 1)
            (Some(t), Conflict::Skip) if t.is_dir() && meta.is_dir() => Some(false),
            (Some(_), Conflict::Skip) => None,
            (Some(_), Conflict::Rename) => {
                target = dest.join(free_local_name(dest, name));
                report.renamed += 1;
                Some(false)
            }
            (Some(t), Conflict::Newer) if meta.is_file() && t.is_file() => {
                (mtime(&meta) > mtime(t) + SAME_TIME).then_some(true)
            }
            (Some(t), Conflict::Overwrite) if meta.is_file() && t.is_file() => Some(true),
            (Some(_), _) => Some(false),
        };
        let Some(over) = plan else {
            report.skipped += 1;
            p.files_done += 1;
            on_progress(&p);
            continue;
        };
        let clash = existing.is_some() && !over && target == dest.join(name);
        // a rename first: the same file system, nothing in the way
        if !clash && fs::rename(s, &target).is_ok() {
            report.files += 1;
            report.bytes += if meta.is_file() { meta.len() } else { 0 };
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        // a link that could not be renamed (another file system): moved
        // only as a link, never what it leads to (012-security L3)
        if meta.file_type().is_symlink() {
            report.error(
                s.display().to_string(),
                "a link: moved only as a link, on one file system (it stays)".into(),
            );
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        // else: copy, verify, remove
        let folders = local_folders(s, cancel)?;
        let mut items = Vec::new();
        let mut dirs = Vec::new();
        let mut src_dirs = Vec::new();
        plan_local(
            s,
            &meta,
            target.clone(),
            &mut dirs,
            &mut src_dirs,
            &mut items,
            cancel,
        )?;
        if local_onto_itself(&src_dirs, &dirs) {
            report.error(
                s.display().to_string(),
                "the target is this folder under another name: nothing was copied or removed"
                    .into(),
            );
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        let mut r = Report::default();
        for d in &dirs {
            if let Err(e) = fs::create_dir_all(d) {
                r.error(d.display().to_string(), e.to_string());
            }
        }
        let mut done = Vec::new();
        for it in items {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            let go = match fs::symlink_metadata(&it.dst) {
                Ok(t) if t.is_dir() => {
                    r.error(
                        it.dst.display().to_string(),
                        "a folder is in its place".into(),
                    );
                    false
                }
                Ok(t) => {
                    let g = goes(conflict, it.mtime, Some(mtime(&t)));
                    if !g {
                        r.skipped += 1;
                    }
                    g
                }
                Err(_) => true,
            };
            if go {
                match copy_file(&it.src, &it.dst, it.mtime, cancel) {
                    Ok(n) => {
                        r.files += 1;
                        r.bytes += n;
                        done.push((it.src, it.dst, n));
                    }
                    Err(AdbError::Cancelled) => return Err(AdbError::Cancelled),
                    Err(e) => r.error(it.src.display().to_string(), e.to_string()),
                }
            }
        }
        if r.failed() == 0 {
            let total: u64 = done.iter().map(|d| d.2).sum();
            for (a, b, n) in &done {
                let size_ok = fs::metadata(b).is_ok_and(|m| m.len() == *n);
                let hash_ok =
                    total > HASH_LIMIT || sha256_local(a, cancel)? == sha256_local(b, cancel)?;
                if !size_ok || !hash_ok {
                    r.error(
                        a.display().to_string(),
                        "the copy differs from the source: the source is kept".into(),
                    );
                }
            }
            if r.failed() == 0 {
                if total <= HASH_LIMIT {
                    r.hashed += done.len() as u64;
                }
                let gone: Vec<(PathBuf, u64, Option<PathBuf>)> = done
                    .iter()
                    .map(|(a, b, n)| (a.clone(), *n, Some(b.clone())))
                    .collect();
                let mut notes = Report::default();
                r.deleted += remove_local(&gone, &folders, &mut notes, cancel)?;
                r.add(&notes);
            }
        }
        report.add(&r);
        p.files_done += 1;
        on_progress(&p);
    }
    Ok(report)
}

// gui-worker: the pane's Delete on this computer (asked first; ops::delete_local)
pub fn delete_local(paths: &[PathBuf], cancel: &Cancel) -> Result<u64, AdbError> {
    for p in paths {
        refuse_local_root(p)?;
    }
    let mut n = 0;
    for p in paths {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let m = fs::symlink_metadata(p).map_err(|e| io_err(p, e))?;
        // (a link is removed, never what it leads to)
        if m.is_dir() {
            fs::remove_dir_all(p).map_err(|e| io_err(p, e))?;
        } else {
            fs::remove_file(p).map_err(|e| io_err(p, e))?;
        }
        n += 1;
    }
    Ok(n)
}

// gui-worker: the pane's Rename on this computer (ops::change)
pub fn rename_local(from: &Path, to: &Path) -> Result<(), AdbError> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(AdbError::Refused("the new name exists already".into()));
    }
    fs::rename(from, to).map_err(|e| io_err(from, e))
}

// gui-worker: Properties' size of a local file or folder (ops::folder_size)
pub fn local_size(p: &Path, cancel: &Cancel) -> Result<Size, AdbError> {
    let m = fs::symlink_metadata(p).map_err(|e| io_err(p, e))?;
    let mut size = Size::default();
    if !m.is_dir() {
        size.files = 1;
        size.bytes = m.len();
        return Ok(size);
    }
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = fs::symlink_metadata(e.path()) else {
                continue;
            };
            if m.is_dir() {
                size.folders += 1;
                if size.files + size.folders >= MAX_ITEMS as u64 {
                    return Err(AdbError::TooLarge(
                        "the folder tree (over a million entries)",
                    ));
                }
                stack.push(e.path());
            } else if m.is_file() {
                size.files += 1;
                size.bytes += m.len();
            }
        }
    }
    Ok(size)
}

/// `name` with ` (k)` before the extension (for display and the tests).
pub fn numbered_name(name: &str, k: u32) -> String {
    let (stem, ext) = split_ext(name);
    format!("{stem} ({k}){ext}")
}
