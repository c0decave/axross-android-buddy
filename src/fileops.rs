//! The file manager's jobs: copy and move between this computer and the
//! phone, inside each of them, and the small changes on this computer
//! (delete, rename, a folder's size). Everything here runs on workers
//! (`ops::file_job` and friends): every function is noted `gui-worker`.
//!
//! The rules of a move (SPEC 4.2, the 0.1.2 file manager):
//!
//! - a source is removed only after its copy is verified - the size, and
//!   the SHA-256 of both sides while the job is at most
//!   [`fileops::hash_limit`] - and only when the whole copy went without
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
use buddy_device::fileops::{self, Size};
use buddy_device::files::{self, Conflict, Copied, Opts, Progress, Report};
use buddy_device::identity::Identity;
use buddy_device::transfer::{
    Fold, MAX_ITEMS, SAME_TIME, free_local_name, goes, split_ext, unique_name,
};

/// Another phone than the job's own (the `dev` a job runs with): the
/// phone a pane shows beside it, one end of a phone-to-phone job. Told
/// apart by its key (serial and transport: twins are two).
#[derive(Clone, Debug)]
pub struct OtherPhone {
    pub key: crate::jobs::DeviceKey,
    /// How the window names it ("Pixel 7 · #3fa2").
    pub name: String,
    pub dev: Device,
    /// As read when a move was asked (checked again before anything is
    /// removed); None for a copy.
    pub identity: Option<Identity>,
}

impl PartialEq for OtherPhone {
    fn eq(&self, o: &OtherPhone) -> bool {
        self.key == o.key
    }
}

impl Eq for OtherPhone {}

/// Where the sources of a job are: this computer, the job's own phone, or
/// another phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Srcs {
    Pc(Vec<PathBuf>),
    Phone(Vec<Vec<u8>>),
    Other(Box<OtherPhone>, Vec<Vec<u8>>),
}

/// The folder a job copies or moves into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dest {
    Pc(PathBuf),
    Phone(Vec<u8>),
    Other(Box<OtherPhone>, Vec<u8>),
}

impl Srcs {
    /// The phone's paths (None: this computer's).
    pub fn phone_paths(&self) -> Option<&[Vec<u8>]> {
        match self {
            Srcs::Pc(_) => None,
            Srcs::Phone(v) | Srcs::Other(_, v) => Some(v),
        }
    }

    /// The other phone, when they are on one.
    pub fn other(&self) -> Option<&OtherPhone> {
        match self {
            Srcs::Other(o, _) => Some(o),
            _ => None,
        }
    }
}

impl Dest {
    /// The other phone, when it is on one.
    pub fn other(&self) -> Option<&OtherPhone> {
        match self {
            Dest::Other(o, _) => Some(o),
            _ => None,
        }
    }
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
            Srcs::Phone(v) | Srcs::Other(_, v) => v.len(),
        }
    }

    /// The job with "another phone" that is the job's own phone (`own`)
    /// called its own: a paste of a clip taken from a pane that showed
    /// this phone beside another one.
    pub fn normalized(mut self, own: &crate::jobs::DeviceKey) -> FileJob {
        if let Srcs::Other(o, v) = &self.srcs
            && &o.key == own
        {
            self.srcs = Srcs::Phone(v.clone());
        }
        if let Dest::Other(o, p) = &self.dest
            && &o.key == own
        {
            self.dest = Dest::Phone(p.clone());
        }
        self
    }

    /// Between this computer and a phone, or between two phones.
    pub fn crosses(&self) -> bool {
        match (&self.srcs, &self.dest) {
            (Srcs::Pc(_), Dest::Pc(_)) | (Srcs::Phone(_), Dest::Phone(_)) => false,
            (Srcs::Other(a, _), Dest::Other(b, _)) => a.key != b.key,
            _ => true,
        }
    }

    /// Between two phones.
    pub fn between_phones(&self) -> bool {
        self.crosses() && !matches!(self.srcs, Srcs::Pc(_)) && !matches!(self.dest, Dest::Pc(_))
    }

    /// Whether the job's own phone changes (its listing is read again).
    pub fn touches_phone(&self) -> bool {
        matches!(self.dest, Dest::Phone(_)) || (self.moving && matches!(self.srcs, Srcs::Phone(_)))
    }

    /// Whether this computer's side changes.
    pub fn touches_pc(&self) -> bool {
        matches!(self.dest, Dest::Pc(_)) || (self.moving && matches!(self.srcs, Srcs::Pc(_)))
    }

    /// The other phones the job reads or writes (a change of their
    /// connection cancels it).
    pub fn others(&self) -> Vec<crate::jobs::DeviceKey> {
        let mut v: Vec<crate::jobs::DeviceKey> = Vec::new();
        for o in [self.srcs.other(), self.dest.other()].into_iter().flatten() {
            if !v.contains(&o.key) {
                v.push(o.key.clone());
            }
        }
        v
    }

    /// One line for the job list: "Move 3 item(s) → phone /sdcard/x".
    pub fn label(&self) -> String {
        self.label_as("phone")
    }

    /// As [`FileJob::label`], the job's own phone called `own` ("Pixel 7
    /// · #3fa2") and another by its name: two phones are never both "the
    /// phone".
    pub fn label_as(&self, own: &str) -> String {
        let what = if self.moving { "Move" } else { "Copy" };
        let into = match &self.dest {
            Dest::Pc(p) => format!("this computer {}", p.display()),
            Dest::Phone(p) => format!("{own} {}", buddy_adb::text::show_bytes(p, 80)),
            Dest::Other(o, p) => format!("{} {}", o.name, buddy_adb::text::show_bytes(p, 80)),
        };
        let from = match &self.srcs {
            Srcs::Other(o, _) if self.between_phones() => format!(" from {}", o.name),
            Srcs::Phone(_) if self.between_phones() => format!(" from {own}"),
            _ => String::new(),
        };
        let n = self.count();
        let one = match &self.srcs {
            Srcs::Pc(v) if n == 1 => v[0].file_name().map(|n| n.to_string_lossy().into_owned()),
            Srcs::Phone(v) | Srcs::Other(_, v) if n == 1 => {
                Some(buddy_adb::text::show_bytes(files::base_name(&v[0]), 60))
            }
            _ => None,
        };
        match one {
            Some(name) => format!(
                "{what} {}{from} → {into}",
                buddy_adb::text::clean_line(&name, 60)
            ),
            None => format!("{what} {n} items{from} → {into}"),
        }
    }
}

/// One end of a job, as it runs.
enum End<'a> {
    Pc,
    Phone(&'a Device, Option<&'a Identity>),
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
    let mut report = Report::default();
    run_into(dev, job, identity, cancel, on_progress, &mut report)?;
    Ok(report)
}

/// What a job had done when it stopped (a cancel, the cable, an error):
/// "3 copied, 0 removed - every source kept" (012-robustness L1); None
/// when it had done nothing.
// gui-worker: ops::file_job's worker (text only)
pub fn partial_note(job: &FileJob, r: &Report) -> Option<String> {
    if r.files == 0 && r.deleted == 0 && r.skipped == 0 {
        return None;
    }
    let mut parts = vec![format!(
        "{} file(s) copied ({})",
        r.files,
        buddy_device::info::human_bytes(r.bytes)
    )];
    if r.skipped > 0 {
        parts.push(format!("{} skipped", r.skipped));
    }
    if job.moving {
        parts.push(if r.deleted == 0 {
            "no source removed (the copies made stay beside them)".into()
        } else {
            format!(
                "{} source(s) removed after their copies were verified",
                r.deleted
            )
        });
    }
    Some(format!("by then: {}", parts.join(", ")))
}

// gui-worker: as run; what was done so far stays in `report` when the job
// ends with an error (012-robustness L1)
pub fn run_into(
    dev: Option<&Device>,
    job: &FileJob,
    identity: Option<&Identity>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
) -> Result<(), AdbError> {
    let phone = || dev.ok_or_else(|| AdbError::Refused("no phone".into()));
    let src = match &job.srcs {
        Srcs::Pc(_) => End::Pc,
        Srcs::Phone(_) => End::Phone(phone()?, identity),
        Srcs::Other(o, _) => End::Phone(&o.dev, o.identity.as_ref()),
    };
    let dst = match &job.dest {
        Dest::Pc(_) => End::Pc,
        Dest::Phone(_) => End::Phone(phone()?, identity),
        Dest::Other(o, _) => End::Phone(&o.dev, o.identity.as_ref()),
    };
    // (a move across the cable, or between two phones, acts on the phones
    // that were asked about - each one checked again now)
    if job.moving && job.crosses() {
        for end in [&src, &dst] {
            if let End::Phone(d, id) = end {
                match id {
                    Some(i) => buddy_device::identity::verify(d, i)?,
                    None => {
                        return Err(AdbError::Refused(
                            "a move across the cable or between phones is asked first".into(),
                        ));
                    }
                }
            }
        }
    }
    let phone_srcs = job.srcs.phone_paths().unwrap_or(&[]);
    match (src, &job.srcs, dst, &job.dest) {
        (End::Pc, Srcs::Pc(srcs), End::Pc, Dest::Pc(dest)) => {
            if job.moving {
                move_local(srcs, dest, job.conflict, cancel, on_progress, report)
            } else {
                copy_local_into(
                    srcs,
                    dest,
                    &Opts::manager(job.conflict),
                    cancel,
                    on_progress,
                    report,
                    &mut Vec::new(),
                )
            }
        }
        (End::Phone(a, ia), _, End::Phone(b, ib), Dest::Phone(dest) | Dest::Other(_, dest)) => {
            if a.t == b.t {
                // (one phone on both ends: inside it)
                within(a, phone_srcs, dest, job, cancel, on_progress, report)
            } else {
                between_job(
                    (a, ia),
                    phone_srcs,
                    (b, ib),
                    dest,
                    job,
                    cancel,
                    on_progress,
                    report,
                )
            }
        }
        (End::Pc, Srcs::Pc(srcs), End::Phone(b, _), Dest::Phone(dest) | Dest::Other(_, dest)) => {
            push_job(b, srcs, dest, job, cancel, on_progress, report)
        }
        (End::Phone(a, ia), _, End::Pc, Dest::Pc(dest)) => {
            pull_job(a, phone_srcs, dest, job, ia, cancel, on_progress, report)
        }
        _ => Err(AdbError::Refused("a job whose ends do not match".into())),
    }
}

// gui-worker: a copy or move inside one phone (run_into's)
fn within(
    dev: &Device,
    srcs: &[Vec<u8>],
    dest: &[u8],
    job: &FileJob,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
) -> Result<(), AdbError> {
    if job.moving {
        fileops::move_within_into(dev, srcs, dest, job.conflict, cancel, on_progress, report)
    } else {
        fileops::copy_within_into(
            dev,
            srcs,
            dest,
            &Opts::manager(job.conflict),
            cancel,
            on_progress,
            report,
            &mut Vec::new(),
        )
    }
}

/// The spool of a phone-to-phone job (a file sent again after B's
/// connection broke goes through a private file here): a new 0700 folder,
/// removed with the job. None where there is no private place: such a file
/// fails instead.
struct SpoolDir(Option<PathBuf>);

impl Drop for SpoolDir {
    // gui-worker: dropped by between_job, on the job's worker
    fn drop(&mut self) {
        if let Some(d) = &self.0 {
            let _ = fs::remove_dir_all(d);
        }
    }
}

// gui-worker: phone A -> phone B (run_into's)
#[allow(clippy::too_many_arguments)]
fn between_job(
    (a, ia): (&Device, Option<&Identity>),
    srcs: &[Vec<u8>],
    (b, ib): (&Device, Option<&Identity>),
    dest: &[u8],
    job: &FileJob,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
) -> Result<(), AdbError> {
    use buddy_device::between;
    let dir = SpoolDir(crate::ops::staging("buddy-spool-").ok());
    let spool = between::Spool {
        dir: dir.0.clone(),
        force: false,
    };
    if job.moving {
        let (Some(ia), Some(ib)) = (ia, ib) else {
            return Err(AdbError::Refused(
                "a move between phones is asked first".into(),
            ));
        };
        return between::move_between_into(
            a,
            ia,
            srcs,
            b,
            ib,
            dest,
            job.conflict,
            &spool,
            cancel,
            on_progress,
            report,
        );
    }
    // (one phone on two connections is no copy: refused)
    between::two_phones(a, b)?;
    let mut moved = Vec::new();
    between::copy_between_into(
        a,
        srcs,
        b,
        dest,
        &Opts::manager(job.conflict),
        &spool,
        cancel,
        on_progress,
        report,
        &mut moved,
    )?;
    // (a copy is checked as a move is: B's size by STAT, the SHA-256 on
    // both phones while the job is at most the hash limit)
    let (hashed, bad) = between::verify(a, b, &moved, cancel)?;
    for (p, why) in bad {
        report.error(p, why);
    }
    report.hashed += hashed;
    Ok(())
}

/// The copies to hash: all while the job is at most the hash limit, else
/// only those whose names were given a number - one name with another of
/// the job's on the target (012-robustness M3).
fn to_hash(copied: &[Copied]) -> Vec<&Copied> {
    let total: u64 = copied.iter().map(|c| c.size).sum();
    if total <= fileops::hash_limit() {
        copied.iter().collect()
    } else {
        copied.iter().filter(|c| c.collided).collect()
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
    report: &mut Report,
) -> Result<(), AdbError> {
    let mut copied: Vec<Copied> = Vec::new();
    let mut folders: Vec<PathBuf> = Vec::new();
    if job.moving {
        for s in srcs {
            refuse_local_root(s)?;
            folders.extend(local_folders(s, cancel)?);
        }
    }
    // (one plan for every source: names that are one name on the phone's
    // storage get a number across all of them - 012-robustness M3)
    files::push_many(
        dev,
        srcs,
        dest,
        &Opts::manager(job.conflict),
        cancel,
        on_progress,
        report,
        &mut copied,
    )?;
    if !job.moving {
        return Ok(());
    }
    if report.failed() > 0 {
        report.error(
            "(the move)".into(),
            "not every file was copied: no source was removed".into(),
        );
        return Ok(());
    }
    // verified: the sizes by STAT (the lanes), the SHA-256 when cheap (and
    // always for a name that collided)
    let check = to_hash(&copied);
    if !check.is_empty() {
        let paths: Vec<Vec<u8>> = check.iter().map(|c| c.phone.clone()).collect();
        let sums = fileops::sha256_many(dev, &paths, cancel)?;
        let mut bad = 0;
        for (c, phone_sum) in check.iter().zip(&sums) {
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
            return Ok(());
        }
        report.hashed += check.len() as u64;
    }
    let gone: Vec<Gone> = copied
        .iter()
        .map(|c| Gone {
            path: c.pc.clone(),
            size: c.size,
            mtime: c.mtime,
            copy: None,
        })
        .collect();
    let n = remove_local(&gone, &folders, report, cancel)?;
    report.deleted += n;
    Ok(())
}

// gui-worker: phone -> PC (ops::file_job's worker)
#[allow(clippy::too_many_arguments)]
fn pull_job(
    dev: &Device,
    srcs: &[Vec<u8>],
    dest: &Path,
    job: &FileJob,
    identity: Option<&Identity>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
) -> Result<(), AdbError> {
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
    // (one plan for every source: names that are one name here get a
    // number across all of them - 012-robustness M3, 012-correctness F2)
    files::pull_many(
        dev,
        srcs,
        dest,
        &Opts::manager(job.conflict),
        cancel,
        on_progress,
        report,
        &mut copied,
    )?;
    if !job.moving {
        return Ok(());
    }
    if report.failed() > 0 {
        report.error(
            "(the move)".into(),
            "not every file was copied: no source was removed".into(),
        );
        return Ok(());
    }
    let mut bad = 0;
    for c in &copied {
        let ok = fs::symlink_metadata(&c.pc).is_ok_and(|m| m.is_file() && m.len() == c.size);
        if !ok {
            bad += 1;
            report.error(c.pc.display().to_string(), "the copy's size differs".into());
        }
    }
    let check = to_hash(&copied);
    if bad == 0 && !check.is_empty() {
        let paths: Vec<Vec<u8>> = check.iter().map(|c| c.phone.clone()).collect();
        let sums = fileops::sha256_many(dev, &paths, cancel)?;
        for (c, phone_sum) in check.iter().zip(&sums) {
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
            report.hashed += check.len() as u64;
        }
    }
    if bad > 0 {
        report.error(
            "(the move)".into(),
            "a copy did not verify: no source was removed".into(),
        );
        return Ok(());
    }
    // (the phone asked about, still: then its files go - each looked at
    // again first, a file changed since its copy kept: 012-robustness M2)
    if let Some(i) = identity {
        buddy_device::identity::verify(dev, i)?;
    }
    let done: Vec<fileops::Source> = copied
        .iter()
        .map(|c| fileops::Source {
            path: c.phone.clone(),
            size: c.size,
            mtime: c.mtime,
        })
        .collect();
    let n = fileops::remove_sources(dev, &done, &folders, report, cancel)?;
    report.deleted += n;
    Ok(())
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

/// A source on this computer a move removes once its copy is verified.
struct Gone {
    path: PathBuf,
    size: u64,
    /// Its time when it was copied.
    mtime: i64,
    /// Where it was copied on this computer (None: on the phone).
    copy: Option<PathBuf>,
}

// gui-worker: a move's sources on this computer removed - only files whose
// size and time are still the copied ones (012-robustness M2), and never
// one that is its own copy under another name (012-correctness F1) - then
// their folders where empty
fn remove_local(
    files_done: &[Gone],
    folders: &[PathBuf],
    report: &mut Report,
    cancel: &Cancel,
) -> Result<u64, AdbError> {
    let mut n = 0;
    for g in files_done {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let p = &g.path;
        if g.copy.as_deref().is_some_and(|c| same_file(p, c)) {
            report.error(
                p.display().to_string(),
                "its copy is this file under another name: kept".into(),
            );
            continue;
        }
        match fs::symlink_metadata(p) {
            Ok(m) if m.is_file() && m.len() == g.size && mtime(&m) == g.mtime => {
                match fs::remove_file(p) {
                    Ok(()) => n += 1,
                    Err(e) => report.error(p.display().to_string(), format!("not removed: {e}")),
                }
            }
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
    read_id(p).ok()
}

// gui-worker: metadata / canonicalize
fn read_id(p: &Path) -> std::io::Result<FileId> {
    if UNREADABLE.with(|u| u.borrow().iter().any(|d| p.starts_with(d))) {
        return Err(std::io::Error::other("no identity (a test)"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(p).map(|m| FileId::Node(m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        fs::canonicalize(p).map(FileId::Path)
    }
}

thread_local! {
    static UNREADABLE: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `f` with no identity for the paths under `under` on this thread,
/// as Windows' `canonicalize` gives none on some virtual volumes (the
/// tests: 012-confirmation N2).
#[doc(hidden)]
pub fn with_unreadable_ids<R>(under: &Path, f: impl FnOnce() -> R) -> R {
    UNREADABLE.with(|u| u.borrow_mut().push(under.to_path_buf()));
    let r = f();
    UNREADABLE.with(|u| u.borrow_mut().pop());
    r
}

/// Whether a path is there but the system won't say which file it is
/// (on Windows: `canonicalize` failing on some RAM disks and Dokan or
/// WinFsp mounts; on Unix only where `stat` fails, as a permission or a
/// loop of links). A path that is not there - a link leading nowhere
/// included - is no source under another name: false.
// gui-worker: symlink_metadata, read_id
fn id_unknown(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
        && read_id(p).is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
}

/// Why a move onto something that is there was refused where this
/// computer can't say which file a path is (012-confirmation N2).
pub const UNKNOWN_LOCAL_IDENTITY: &str = "not moved: the target is there, and the system can't \
     say whether it is this file or folder under another name";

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

/// A file copied on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalPair {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub size: u64,
    /// The source's time when it was copied.
    pub mtime: i64,
    /// Its name was given a number (one name with another on the target).
    pub collided: bool,
}

/// One local file to copy.
struct LocalItem {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    mtime: i64,
    collided: bool,
}

// gui-worker: copies on this computer (ops::file_job's worker; the tests)
pub fn copy_local(
    srcs: &[PathBuf],
    dest: &Path,
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<(Report, Vec<LocalPair>), AdbError> {
    let mut report = Report::default();
    let mut done = Vec::new();
    copy_local_into(
        srcs,
        dest,
        opts,
        cancel,
        on_progress,
        &mut report,
        &mut done,
    )?;
    Ok((report, done))
}

// gui-worker: as copy_local; what was done stays in `report` and `done`
// when it ends with an error
pub fn copy_local_into(
    srcs: &[PathBuf],
    dest: &Path,
    opts: &Opts,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
    done: &mut Vec<LocalPair>,
) -> Result<(), AdbError> {
    for s in srcs {
        if local_into_itself(s, dest) {
            return Err(AdbError::Refused(format!(
                "{} can't go into itself",
                s.display()
            )));
        }
    }
    let mut dirs = Vec::new();
    let mut src_dirs = Vec::new();
    let mut items = Vec::new();
    // (two of the job's names that are one name here: a number)
    let mut top_taken = std::collections::HashSet::new();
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
        let unsure = Fold::LOCAL.unsure_os(name);
        let (name, renumbered) = unique_name(&mut top_taken, name.to_os_string(), Fold::LOCAL);
        report.renamed += renumbered as u64;
        let mut top = dest.join(&name);
        let here = in_dest_already(s, dest);
        if (here || opts.conflict == Conflict::Rename) && fs::symlink_metadata(&top).is_ok() {
            top = dest.join(free_local_name(dest, &name));
            report.renamed += 1;
        }
        plan_local(
            s,
            &meta,
            (top, renumbered, unsure),
            &mut dirs,
            &mut src_dirs,
            &mut items,
            report,
            cancel,
        )?;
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
    copy_items_local(
        items,
        opts.conflict,
        opts.keep_going,
        cancel,
        &mut p,
        on_progress,
        report,
        done,
    )
}

// gui-worker: the planned files copied (copy_local's and move_local's)
#[allow(clippy::too_many_arguments)]
fn copy_items_local(
    items: Vec<LocalItem>,
    conflict: Conflict,
    keep_going: bool,
    cancel: &Cancel,
    p: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
    done: &mut Vec<LocalPair>,
) -> Result<(), AdbError> {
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
                let go = goes(conflict, it.mtime, Some(mtime(t)));
                if !go {
                    report.skipped += 1;
                }
                !go
            }
            None => false,
        };
        if !skip {
            match copy_file(&it.src, &it.dst, it.mtime, target.is_some(), cancel) {
                // (a file that changed while it was copied - still written -
                // is copied as it was, but never counted whole: a move
                // keeps it; 012-robustness M2)
                Ok(n) if n != it.size => report.error(
                    it.src.display().to_string(),
                    format!(
                        "changed while it was copied ({n} bytes, listed {}): the source is kept",
                        it.size
                    ),
                ),
                Ok(n) => {
                    report.files += 1;
                    report.bytes += n;
                    done.push(LocalPair {
                        src: it.src.clone(),
                        dst: it.dst.clone(),
                        size: n,
                        mtime: it.mtime,
                        collided: it.collided,
                    });
                }
                Err(AdbError::Cancelled) => return Err(AdbError::Cancelled),
                Err(e) if keep_going => {
                    report.error(it.src.display().to_string(), e.to_string());
                }
                Err(e) => return Err(e),
            }
        }
        p.files_done += 1;
        p.bytes_done += it.size;
        on_progress(p);
    }
    Ok(())
}

// gui-worker: a local source's plan (copy_local's and move_local's;
// `dirs`: the target's folders, `src_dirs`: the source's; names that are
// one name here get a number - 012-robustness M3)
#[allow(clippy::too_many_arguments)]
fn plan_local(
    src: &Path,
    meta: &fs::Metadata,
    (top, collided, unsure): (PathBuf, bool, bool),
    dirs: &mut Vec<PathBuf>,
    src_dirs: &mut Vec<PathBuf>,
    items: &mut Vec<LocalItem>,
    report: &mut Report,
    cancel: &Cancel,
) -> Result<(), AdbError> {
    if meta.is_file() {
        items.push(LocalItem {
            src: src.to_path_buf(),
            dst: top,
            size: meta.len(),
            mtime: mtime(meta),
            collided: collided || unsure,
        });
        return Ok(());
    }
    if !meta.is_dir() {
        return Err(AdbError::Refused(format!(
            "{} is not a regular file or folder",
            src.display()
        )));
    }
    let mut stack = vec![(src.to_path_buf(), top, unsure)];
    while let Some((sdir, ddir, unsure)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        dirs.push(ddir.clone());
        src_dirs.push(sdir.clone());
        let mut taken = std::collections::HashSet::new();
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
            if !m.is_dir() && !m.is_file() {
                report.left += 1;
                continue;
            }
            let unsure = unsure || Fold::LOCAL.unsure_os(&e.file_name());
            let (n, renumbered) = unique_name(&mut taken, e.file_name(), Fold::LOCAL);
            report.renamed += renumbered as u64;
            let to = ddir.join(n);
            if m.is_dir() {
                stack.push((path, to, unsure));
            } else {
                items.push(LocalItem {
                    src: path,
                    dst: to,
                    size: m.len(),
                    mtime: mtime(&m),
                    collided: renumbered || unsure,
                });
            }
        }
    }
    Ok(())
}

// gui-worker: one file copied through a part file, its time kept; `over`:
// the target was there and may be replaced (else its name is claimed only
// while free: 012-robustness L2)
fn copy_file(
    src: &Path,
    dst: &Path,
    mtime: i64,
    over: bool,
    cancel: &Cancel,
) -> Result<u64, AdbError> {
    // (a short name of its own: a name of 231-255 bytes leaves no room
    // for more - 012-correctness F4)
    let part = dst.with_file_name(format!(".buddy-part-{}", &buddy_adb::shell::marker()[..16]));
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
        buddy_device::transfer::place_local(&part, dst, over).map_err(|e| io_err(dst, e))?;
        Ok(n)
    })();
    if r.is_err() {
        let _ = fs::remove_file(&part);
    }
    r
}

// gui-worker: moves on this computer (ops::file_job's worker); what was
// done so far stays in `report` when it ends with an error
fn move_local(
    srcs: &[PathBuf],
    dest: &Path,
    conflict: Conflict,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    report: &mut Report,
) -> Result<(), AdbError> {
    for s in srcs {
        refuse_local_root(s)?;
        if local_into_itself(s, dest) {
            return Err(AdbError::Refused(format!(
                "{} can't go into itself",
                s.display()
            )));
        }
    }
    let mut p = Progress {
        files_total: srcs.len() as u64,
        ..Default::default()
    };
    on_progress(&p);
    let mut top_taken = std::collections::HashSet::new();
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
        // (two of the job's names that are one name here: a number)
        let unsure = Fold::LOCAL.unsure_os(name);
        let (name, renumbered) = unique_name(&mut top_taken, name.to_os_string(), Fold::LOCAL);
        report.renamed += renumbered as u64;
        let mut target = dest.join(&name);
        let existing = fs::symlink_metadata(&target).ok();
        let plan = match (&existing, conflict) {
            (None, _) => Some(false),
            // (a folder onto a folder: merged, file by file - as a move
            // across the cable: 012-correctness Info 1)
            (Some(t), Conflict::Skip) if t.is_dir() && meta.is_dir() => Some(false),
            (Some(_), Conflict::Skip) => None,
            (Some(_), Conflict::Rename) => {
                target = dest.join(free_local_name(dest, &name));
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
        // (something there by this name whose identity, or the source's,
        // the system won't give: it may be this source under another name
        // - a merge would copy its files onto themselves and remove them.
        // Refused: 012-confirmation N2. A copy goes on: through a part
        // file, a file copied onto itself gets its own content back, and
        // no source is removed.)
        if existing.is_some()
            && target == dest.join(&name)
            && (id_unknown(s) || id_unknown(&target))
        {
            report.error(s.display().to_string(), UNKNOWN_LOCAL_IDENTITY.into());
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        let clash = existing.is_some() && !over && target == dest.join(&name);
        // a rename first: the same file system, nothing in the way (a name
        // that is free is claimed only while free: a hard link of a file,
        // a folder's rename refuses a non-empty target)
        if !clash && rename_into(s, &target, over, meta.is_dir()) {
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
            (target.clone(), renumbered, unsure),
            &mut dirs,
            &mut src_dirs,
            &mut items,
            report,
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
        // (a folder of the merge, there already, that the system won't
        // name: 012-confirmation N2)
        if src_dirs.iter().chain(&dirs).any(|d| id_unknown(d)) {
            report.error(s.display().to_string(), UNKNOWN_LOCAL_IDENTITY.into());
            p.files_done += 1;
            on_progress(&p);
            continue;
        }
        let failed_before = report.failed();
        for d in &dirs {
            if let Err(e) = fs::create_dir_all(d) {
                report.error(d.display().to_string(), e.to_string());
            }
        }
        report.folders += dirs.len() as u64;
        // (this source's files and bytes in the job's progress: a move that
        // became a copy shows how far it is - 012-correctness F10)
        p.files_total = p.files_total - 1 + items.len() as u64;
        p.bytes_total += items.iter().map(|i| i.size).sum::<u64>();
        let mut done = Vec::new();
        copy_items_local(
            items,
            conflict,
            true,
            cancel,
            &mut p,
            on_progress,
            report,
            &mut done,
        )?;
        if report.failed() > failed_before {
            continue;
        }
        let total: u64 = done.iter().map(|d| d.size).sum();
        let hash_all = total <= fileops::hash_limit();
        let mut hashed = 0;
        for d in &done {
            let size_ok = fs::metadata(&d.dst).is_ok_and(|m| m.len() == d.size);
            let hash_ok = if hash_all || d.collided {
                hashed += 1;
                sha256_local(&d.src, cancel)? == sha256_local(&d.dst, cancel)?
            } else {
                true
            };
            if !size_ok || !hash_ok {
                report.error(
                    d.src.display().to_string(),
                    "the copy differs from the source: the source is kept".into(),
                );
            }
        }
        if report.failed() == failed_before {
            report.hashed += hashed;
            let gone: Vec<Gone> = done
                .iter()
                .map(|d| Gone {
                    path: d.src.clone(),
                    size: d.size,
                    mtime: d.mtime,
                    copy: Some(d.dst.clone()),
                })
                .collect();
            let n = remove_local(&gone, &folders, report, cancel)?;
            report.deleted += n;
        }
    }
    Ok(())
}

/// A move on one file system: a rename. A file onto a free name is a hard
/// link and then the source's removal, so a name taken meanwhile (another
/// job) is never replaced; a folder's rename refuses a non-empty target
/// itself. Where hard links are not there (FAT), a free name is checked
/// and then renamed onto.
// gui-worker: rename / hard_link
fn rename_into(src: &Path, target: &Path, over: bool, dir: bool) -> bool {
    if over || dir {
        return fs::rename(src, target).is_ok();
    }
    match fs::hard_link(src, target) {
        Ok(()) => {
            if fs::remove_file(src).is_ok() {
                true
            } else {
                let _ = fs::remove_file(target);
                false
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(_) => fs::symlink_metadata(target).is_err() && fs::rename(src, target).is_ok(),
    }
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
//
// A name that differs only in case and finds the file itself (macOS,
// Windows: case-blind) is renamed - never refused as "exists already"
// (012-correctness F9, 012-ui L2).
pub fn rename_local(from: &Path, to: &Path) -> Result<(), AdbError> {
    if fs::symlink_metadata(to).is_ok() {
        // (case, or what else the widest fold takes as one name - the
        // identity decides: 012-confirmation N1)
        let case_only = match (from.file_name(), to.file_name()) {
            (Some(a), Some(b)) => a != b && Fold::Phone.key_os(a) == Fold::Phone.key_os(b),
            _ => false,
        };
        if !(case_only && from.parent() == to.parent() && same_file(from, to)) {
            return Err(AdbError::Refused("the new name exists already".into()));
        }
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
        let Ok(rd) = fs::read_dir(&d) else {
            size.unreadable += 1;
            continue;
        };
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
