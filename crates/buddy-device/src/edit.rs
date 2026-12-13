//! Files edited on the phone (0.3.0, the file manager's editor): a file
//! read whole (up to [`EDIT_LIMIT`]) or a page at a time (larger, read
//! only), a save that never leaves a cut file, a new file that never
//! overwrites, and the check whether the file changed since it was opened.
//!
//! A save, step by step (every step's failure leaves the file as it was):
//!
//! 1. the file on the phone is compared with the version opened - size,
//!    time and SHA-256 - unless the user chose to overwrite: a change is
//!    [`EditError::Changed`], with the new version's hash;
//! 2. the bytes go to a temporary file beside it
//!    (`.<name>.buddy-edit-<12 hex>`), with the file's permission bits;
//! 3. its size and its SHA-256, taken on the phone (`sha256sum`, toybox's,
//!    or read back: [`crate::between::sums_on`]), are compared with the
//!    bytes' own;
//! 4. owner and mode are set as the file's where they differ (the shell
//!    user may not be allowed: said, not an error);
//! 5. the file is looked at once more (size, time) - then `mv -f` renames
//!    the temporary file over it: one `rename(2)` in one folder, so the
//!    file is either the old or the new one, never a part of either. A
//!    connection lost during the rename is [`EditError::Unsure`] (reopen
//!    to see which).
//!
//! Root (`su -c`) is used only when the caller passes [`How::Root`] - the
//! user's explicit choice in the editor, asked once for a file (it holds
//! until that file's editor closes; copies are never saved as root): the
//! bytes are checked in a private copy in `/data/local/tmp` first (swept at
//! the next connect when a cut leaves it:
//! [`crate::files::PRIVATE_COPY_PREFIXES`]), then root copies, gives the
//! copy the file's owner, then its mode (in that order: a `chown` clears
//! setuid), then its SELinux label (`chcon`), checks and renames as above.
//! A program (a file with an x bit, setuid or setgid) is never saved as
//! root: its file capabilities can't be kept. Without root a place the
//! shell user may not write is [`EditError::Denied`].
//!
//! Never edited, root or not ([`never_edited`]): the phone's identity and
//! radio calibration (EFS, persist, NV data: IMEI, MAC, serial), the
//! kernel's views (`/proc`, `/sys`) and the device nodes (`/dev`).
//!
//! Nothing here logs: neither the bytes nor the path.

use std::io::Cursor;
use std::time::Duration;

use buddy_adb::sync::{FileStat, Sync, now_mtime};
use buddy_adb::{AdbError, Cancel, Ctl};

use crate::files::{self, STALL, TmpHold, base_name, join, parent};
use crate::{Cmd, Device, SHORT};

/// Files up to this size are read whole and can be edited; larger ones are
/// shown read-only, a page at a time.
pub const EDIT_LIMIT: u64 = 16 << 20;
/// A page of a larger file (read with `dd`).
pub const PAGE: u64 = 1 << 20;
/// The block `dd` reads a page in.
const BLOCK: u64 = 64 << 10;
/// What a temporary file's name holds after the file's own name.
pub const TEMP_TAG: &[u8] = b".buddy-edit-";
/// The prefix of the private copy a root save checks first (in
/// `/data/local/tmp`; also in [`crate::files::PRIVATE_COPY_PREFIXES`]).
pub const ROOT_STAGING: &str = "buddy-edit-";

/// How the phone is written: as ADB's shell user, or as root (`su -c`),
/// only when the user chose that for this file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Shell,
    Root,
}

/// A version of the file: what a later save compares with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub size: u64,
    pub mtime: i64,
    /// Lower-case hex; None where it could not be had.
    pub sha256: Option<String>,
}

/// A file opened.
#[derive(Clone, Debug)]
pub struct Opened {
    /// The file itself (a link's target, as the phone resolves it).
    pub path: Vec<u8>,
    /// Opened through a link: the link's own path.
    pub via_link: Option<Vec<u8>>,
    /// The permission bits.
    pub mode: u32,
    pub version: Version,
    /// The bytes; None above [`EDIT_LIMIT`] (read a page at a time:
    /// [`read_page`]).
    pub data: Option<Vec<u8>>,
    /// What the user is told, in words: the file's other hard links, the
    /// temporary files an interrupted save had left beside it (removed).
    pub notes: Vec<String>,
}

/// A save's or a new file's result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub path: Vec<u8>,
    pub version: Version,
    /// What could not be kept (the owner, the mode), in words.
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The shell user may not read or write there (a folder of the system
    /// or of root, a read-only file system). `su`: the phone has an `su`
    /// (looked for, never run: root mode can be offered).
    Denied {
        why: String,
        su: bool,
    },
    /// The file is not the version opened (None: it is gone).
    Changed {
        now: Option<Version>,
    },
    /// A new file's name is taken.
    Exists,
    /// Nothing changed on the phone; why.
    Failed(String),
    /// The connection went during the rename: the file is the old or the
    /// new version, whole either way - which is not known.
    Unsure(String),
    Cancelled,
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::Denied { why, .. } => write!(f, "not allowed: {why}"),
            EditError::Changed { now: Some(_) } => {
                f.write_str("the file changed on the phone since it was opened")
            }
            EditError::Changed { now: None } => f.write_str("the file is no longer on the phone"),
            EditError::Exists => f.write_str("a file or folder of that name exists already"),
            EditError::Failed(m) => f.write_str(m),
            EditError::Unsure(m) => write!(
                f,
                "{m} - the file is whole, but whether it is the old or the new version is not known: reopen it"
            ),
            EditError::Cancelled => f.write_str("cancelled - the file is as it was"),
        }
    }
}

impl From<AdbError> for EditError {
    fn from(e: AdbError) -> EditError {
        match e {
            AdbError::Cancelled => EditError::Cancelled,
            e => EditError::Failed(e.to_string()),
        }
    }
}

type R<T> = std::result::Result<T, EditError>;

/// Whether an error is the phone's "not allowed" (a permission, a
/// read-only file system).
pub fn is_denied(e: &AdbError) -> bool {
    let t = match e {
        AdbError::Fail(t) => t.as_str(),
        AdbError::Exit { stderr, .. } => stderr.as_str(),
        _ => return false,
    };
    let t = t.to_ascii_lowercase();
    [
        "permission denied",
        "read-only file system",
        "operation not permitted",
    ]
    .iter()
    .any(|w| t.contains(w))
}

/// Whether the phone has an `su` on its path (looked for with `which`:
/// nothing is asked on the phone).
pub fn has_su(dev: &Device) -> bool {
    dev.run(&Cmd::new("which").lit("su"), &Ctl::timeout(SHORT))
        .is_ok_and(|o| o.status == 0 && !o.stdout.trim_ascii().is_empty())
}

fn denied(dev: &Device, why: &str) -> EditError {
    EditError::Denied {
        why: why.to_owned(),
        su: has_su(dev),
    }
}

/// The SHA-256 of bytes, lower-case hex.
pub fn sha256_hex(b: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, b);
    d.as_ref().iter().map(|x| format!("{x:02x}")).collect()
}

/// The places the editor never reads or writes, root or not, and why
/// (SECURITY.md's never-list: no IMEI, MAC or serial editing, no NV
/// identity writes - review 1 L3).
const NEVER: &[(&str, &str)] = &[
    ("/efs", IDENTITY),
    ("/sec_efs", IDENTITY),
    ("/mnt/vendor/efs", IDENTITY),
    ("/persist", IDENTITY),
    ("/mnt/vendor/persist", IDENTITY),
    ("/nvdata", IDENTITY),
    ("/mnt/vendor/nvdata", IDENTITY),
    ("/nvcfg", IDENTITY),
    ("/mnt/vendor/nvcfg", IDENTITY),
    ("/protect_f", IDENTITY),
    ("/protect_s", IDENTITY),
    ("/mnt/vendor/protect_f", IDENTITY),
    ("/mnt/vendor/protect_s", IDENTITY),
    ("/data/nvram", IDENTITY),
    ("/data/vendor/nvram", IDENTITY),
    ("/data/vendor/radio", IDENTITY),
    ("/factory", IDENTITY),
    ("/mnt/vendor/factory", IDENTITY),
    // (more of the same under other makers' names: the modem's own EFS
    // and its backup, the modem's NV folders, the files the Wi-Fi and
    // Bluetooth addresses are read from)
    ("/cpefs", IDENTITY),
    ("/mnt/vendor/cpefs", IDENTITY),
    ("/mnt/vendor/efs_backup", IDENTITY),
    ("/mnt/vendor/modem_userdata", IDENTITY),
    ("/mnvm2:0", IDENTITY),
    ("/3rdmodemnvm", IDENTITY),
    ("/3rdmodemnvmbkp", IDENTITY),
    ("/modem_secure", IDENTITY),
    ("/data/radio", IDENTITY),
    ("/data/misc/radio", IDENTITY),
    ("/data/vendor/mac_addr", IDENTITY),
    ("/data/vendor/wifi/wlan_mac.bin", IDENTITY),
    (
        "/dev",
        "it holds the phone's devices and partitions, not files",
    ),
    (
        "/proc",
        "it is the kernel's view of the running system, not files",
    ),
    ("/sys", "it is the kernel's view of the hardware, not files"),
    ("/d", "it is the kernel's debug view, not files"),
];

const IDENTITY: &str =
    "it holds the phone's identity and radio calibration (IMEI, MAC, serial: NV data)";

/// Why the editor refuses `path` (None: it may be edited): a place of the
/// never-list, root or not (review 1 L3).
pub fn never_edited(path: &[u8]) -> Option<String> {
    let p = crate::fileops::normalize(path);
    NEVER.iter().find_map(|(at, why)| {
        let at = at.as_bytes();
        (p == at || (p.starts_with(at) && p.get(at.len()) == Some(&b'/'))).then(|| {
            format!(
                "buddy never edits files in {}: {why}",
                String::from_utf8_lossy(at)
            )
        })
    })
}

fn refuse_never(path: &[u8]) -> R<()> {
    match never_edited(path) {
        Some(why) => Err(EditError::Failed(why)),
        None => Ok(()),
    }
}

/// What a name typed for a new file has wrong (None: fine): one name, not
/// a path, at most 255 bytes.
pub fn name_problem(name: &[u8]) -> Option<&'static str> {
    if name.is_empty() {
        Some("a name is needed")
    } else if name == b"." || name == b".." {
        Some("\".\" and \"..\" are not names")
    } else if name.contains(&b'/') {
        Some("a name can't hold \"/\" (it is one name, not a path)")
    } else if name.contains(&0) {
        Some("a name can't hold a NUL")
    } else if name.len() > 255 {
        Some("a name is at most 255 bytes")
    } else {
        None
    }
}

fn stat(dev: &Device, path: &[u8], cancel: &Cancel) -> R<Option<FileStat>> {
    Ok(files::stat(
        dev,
        path,
        &Ctl::timeout(SHORT).with_cancel(cancel),
    )?)
}

/// The file's version on the phone now (its hash taken on the phone).
pub fn version_now(dev: &Device, path: &[u8], cancel: &Cancel) -> R<Option<Version>> {
    let Some(st) = stat(dev, path, cancel)? else {
        return Ok(None);
    };
    let sum = crate::between::sums_on(dev, &[path.to_vec()], cancel)?
        .pop()
        .flatten();
    Ok(Some(Version {
        size: st.size,
        mtime: st.mtime,
        sha256: sum,
    }))
}

/// Opens a file: its bytes up to [`EDIT_LIMIT`], else only what it is
/// (pages: [`read_page`]). A link is followed to its file. `progress`
/// gets (bytes read, of).
pub fn open(
    dev: &Device,
    path: &[u8],
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> R<Opened> {
    refuse_never(path)?;
    let l = files::lstat(dev, path, cancel)?
        .ok_or_else(|| EditError::Failed("no such file on the phone".into()))?;
    // (resolved whole: a link on the way - a folder's - to a place of the
    // never-list is refused as the place itself)
    let to = files::resolve(dev, &[path.to_vec()], cancel)?
        .into_iter()
        .next()
        .map(|r| r.path)
        .unwrap_or_default();
    if !to.is_empty() {
        refuse_never(&to)?;
    }
    let (real, via_link) = if l.is_symlink() {
        if to.is_empty() {
            return Err(EditError::Failed(
                "a link whose target the phone does not say".into(),
            ));
        }
        (to, Some(path.to_vec()))
    } else {
        (path.to_vec(), None)
    };
    for attempt in 0..2 {
        let st = stat(dev, &real, cancel)?
            .ok_or_else(|| EditError::Failed("no such file on the phone".into()))?;
        if !st.is_file() {
            return Err(EditError::Failed(
                "not a regular file (a folder, a device or a pipe is not edited)".into(),
            ));
        }
        if st.size > EDIT_LIMIT {
            return Ok(Opened {
                path: real,
                via_link,
                mode: st.mode & 0o7777,
                version: Version {
                    size: st.size,
                    mtime: st.mtime,
                    sha256: None,
                },
                data: None,
                notes: Vec::new(),
            });
        }
        let ctl = Ctl::stall(STALL).with_cancel(cancel);
        let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        let mut data = Vec::with_capacity(st.size as usize);
        let total = st.size;
        let mut capped = CapWriter {
            out: &mut data,
            cap: EDIT_LIMIT as usize,
        };
        match s.recv(&real, &mut capped, &mut |n| progress(n, total)) {
            Ok(_) => {}
            Err(e) if is_denied(&e) => {
                return Err(EditError::Denied {
                    why: "ADB's shell user may not read this file".into(),
                    su: false,
                });
            }
            Err(e) => return Err(e.into()),
        }
        if s.usable() {
            s.quit();
        }
        // (read while it was written: once more, then said)
        let after = stat(dev, &real, cancel)?;
        if after.is_some_and(|a| a.size == data.len() as u64 && a.mtime == st.mtime) {
            let sum = sha256_hex(&data);
            let notes = opened_notes(dev, &real, cancel);
            return Ok(Opened {
                path: real,
                via_link,
                mode: st.mode & 0o7777,
                version: Version {
                    size: data.len() as u64,
                    mtime: st.mtime,
                    sha256: Some(sum),
                },
                data: Some(data),
                notes,
            });
        }
        if attempt == 1 {
            break;
        }
    }
    Err(EditError::Failed(
        "the file changed on the phone while it was read (something writes it): try again".into(),
    ))
}

/// What is said when a file opens: its other hard links (a save gives the
/// path a new file: review 1 L10) and the temporary files of an
/// interrupted save beside it - removed (review 1 L8). Best effort.
fn opened_notes(dev: &Device, path: &[u8], cancel: &Cancel) -> Vec<String> {
    let mut notes = Vec::new();
    let links = Cmd::new("stat")
        .lit("-c")
        .lit("%h")
        .lit("--")
        .path(path)
        .ok()
        .and_then(|c| {
            dev.run_ok(&c, &Ctl::timeout(SHORT).with_cancel(cancel))
                .ok()
        })
        .and_then(|o| o.stdout_text().trim().parse::<u64>().ok());
    if let Some(n) = links.filter(|&n| n > 1) {
        notes.push(format!(
            "this file has {n} hard links: a save gives this name the new bytes, the other {} keep the old ones",
            n - 1
        ));
    }
    let dir = parent(path);
    let mine = {
        let mut m = vec![b'.'];
        m.extend_from_slice(cut_name(base_name(path), 255 - 1 - TEMP_TAG.len() - 12));
        m.extend_from_slice(TEMP_TAG);
        m
    };
    let left: Vec<Vec<u8>> = files::list(dev, &dir, &Ctl::timeout(SHORT).with_cancel(cancel))
        .map(|l| {
            l.into_iter()
                .filter(|e| {
                    e.name.len() == mine.len() + 12
                        && e.name.starts_with(&mine)
                        && e.name[mine.len()..].iter().all(u8::is_ascii_hexdigit)
                        && e.stat.is_file()
                })
                .map(|e| join(&dir, &e.name))
                .collect()
        })
        .unwrap_or_default();
    let mut removed = 0;
    for t in &left {
        if Cmd::new("rm")
            .lit("-f")
            .lit("--")
            .path(t)
            .is_ok_and(|c| dev.run_ok(&c, &Ctl::timeout(SHORT)).is_ok())
        {
            removed += 1;
        }
    }
    if removed > 0 {
        notes.push(format!(
            "{removed} temporary file(s) an interrupted save had left beside it were removed"
        ));
    }
    notes
}

/// Keeps at most `cap` bytes (a file that grew past the limit while read).
struct CapWriter<'a> {
    out: &'a mut Vec<u8>,
    cap: usize,
}

impl std::io::Write for CapWriter<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if self.out.len() + b.len() > self.cap {
            return Err(std::io::Error::other(
                "the file grew past the editor's limit",
            ));
        }
        self.out.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Page `page` ([`PAGE`] bytes) of a file of `size` bytes, read in place
/// with `dd`.
pub fn read_page(dev: &Device, path: &[u8], size: u64, page: u64, cancel: &Cancel) -> R<Vec<u8>> {
    let from = page.saturating_mul(PAGE);
    if from >= size {
        return Ok(Vec::new());
    }
    let want = (size - from).min(PAGE);
    let mut src = b"if=".to_vec();
    src.extend_from_slice(path);
    let c = Cmd::new("dd")
        .path(&src)?
        .arg(&format!("bs={BLOCK}"))?
        .arg(&format!("skip={}", from / BLOCK))?
        .arg(&format!("count={}", PAGE / BLOCK))?
        .quiet();
    let out = dev.exec(
        &c,
        &Ctl::timeout(Duration::from_secs(60)).with_cancel(cancel),
        PAGE as usize + 1,
    )?;
    if out.len() as u64 != want {
        return Err(EditError::Failed(
            "the phone gave a part of the file of another length (did it change?)".into(),
        ));
    }
    Ok(out)
}

/// A temporary name beside `path`: `.<name>.buddy-edit-<12 hex>`, the
/// name cut to keep it within 255 bytes.
pub fn temp_beside(path: &[u8]) -> Vec<u8> {
    let mark = buddy_adb::shell::marker();
    let tag = &mark.as_bytes()[..12];
    let name = base_name(path);
    let room = 255 - 1 - TEMP_TAG.len() - tag.len();
    let mut n = vec![b'.'];
    n.extend_from_slice(cut_name(name, room));
    n.extend_from_slice(TEMP_TAG);
    n.extend_from_slice(tag);
    join(&parent(path), &n)
}

/// `b` cut to at most `max` bytes - at a character's boundary where it is
/// UTF-8 (a cut inside a character makes a name root mode refuses: review
/// 1 L6).
pub fn cut_name(b: &[u8], max: usize) -> &[u8] {
    if b.len() <= max {
        return b;
    }
    match std::str::from_utf8(b) {
        Ok(s) => {
            let mut i = max;
            while !s.is_char_boundary(i) {
                i -= 1;
            }
            &b[..i]
        }
        Err(_) => &b[..max],
    }
}

/// Whether a name is one of the editor's temporary files.
pub fn is_temp(name: &[u8]) -> bool {
    name.starts_with(b".") && name.windows(TEMP_TAG.len()).any(|w| w == TEMP_TAG)
}

/// Saves `data` over `path`. `expect`: the version opened (a change since
/// is [`EditError::Changed`]); None: the user chose to overwrite whatever
/// is there. `mode`: the file's permission bits. `progress`: (sent, of).
#[allow(clippy::too_many_arguments)]
pub fn save(
    dev: &Device,
    path: &[u8],
    data: &[u8],
    mode: u32,
    expect: Option<&Version>,
    how: How,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> R<Saved> {
    refuse_never(path)?;
    dev.still_same(cancel)?;
    // (resolved: a link to a place of the never-list is that place)
    refuse_never(&real_as(dev, path, how, cancel)?)?;
    let st = stat_as(dev, path, how, true, cancel)?;
    // (the file's hash as checked: looked at again right before the rename)
    let mut sum_then: Option<String> = None;
    if let Some(v) = expect {
        let Some(st) = st else {
            return Err(EditError::Changed { now: None });
        };
        if st.size != v.size || st.mtime != v.mtime {
            return Err(EditError::Changed {
                now: version_now(dev, path, cancel)?,
            });
        }
        if let Some(want) = &v.sha256 {
            let now = sum_as(dev, path, how, cancel)?;
            sum_then = now.clone();
            if now.as_ref().is_some_and(|h| h != want) {
                return Err(EditError::Changed {
                    now: Some(Version {
                        size: st.size,
                        mtime: st.mtime,
                        sha256: now,
                    }),
                });
            }
        }
    }
    if st.is_some_and(|s| !s.is_file()) {
        return Err(EditError::Failed("not a regular file".into()));
    }
    // (a program is never saved as root: its file capabilities - and a
    // setuid bit - can't be kept by a copy: review 1 M4)
    if how == How::Root
        && let Some(s) = st
        && s.mode & 0o6111 != 0
    {
        return Err(EditError::Failed(
            "a program (an executable file) is never saved as root: its file capabilities and setuid bits can't be kept, and a wrong one can stop the phone from starting - the file is unchanged".into(),
        ));
    }
    if st.is_some() && sum_then.is_none() {
        sum_then = sum_as(dev, path, how, cancel)?;
    }
    write_new(
        dev,
        path,
        data,
        mode,
        how,
        Place::Over(st, sum_then),
        cancel,
        progress,
    )
}

/// Makes a new file `name` in `dir` with `data` (may be empty); never
/// over an existing one ([`EditError::Exists`]).
pub fn create(
    dev: &Device,
    dir: &[u8],
    name: &[u8],
    data: &[u8],
    how: How,
    cancel: &Cancel,
) -> R<Saved> {
    create_with(dev, dir, name, data, how, cancel, &mut |_, _| {})
}

/// [`create`] with progress: (sent, of).
pub fn create_with(
    dev: &Device,
    dir: &[u8],
    name: &[u8],
    data: &[u8],
    how: How,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> R<Saved> {
    if let Some(p) = name_problem(name) {
        return Err(EditError::Failed(p.into()));
    }
    let path = join(dir, name);
    refuse_never(&path)?;
    dev.still_same(cancel)?;
    // (the folder resolved: a link to a place of the never-list is that
    // place)
    let real = real_as(dev, dir, how, cancel)?;
    if !real.is_empty() {
        refuse_never(&join(&real, name))?;
    }
    if stat_as(dev, &path, how, false, cancel)?.is_some() {
        return Err(EditError::Exists);
    }
    write_new(dev, &path, data, 0o644, how, Place::New, cancel, progress)
}

/// Where `path` leads, as the phone resolves it (`readlink -f`), for the
/// never-list. The shell user's answer may be empty (it can't look into
/// most places of the never-list - and can't write there either). Root
/// mode asks as root, and a path root does not resolve is refused: a link
/// made in a folder of the shell user's (`/data/local/tmp/l` -> `/efs`)
/// would else lead a write as root into a place nobody checked.
fn real_as(dev: &Device, path: &[u8], how: How, cancel: &Cancel) -> R<Vec<u8>> {
    match how {
        How::Shell => Ok(files::resolve(dev, &[path.to_vec()], cancel)?
            .into_iter()
            .next()
            .map(|r| r.path)
            .unwrap_or_default()),
        How::Root => {
            let c = Cmd::new("readlink").lit("-f").lit("--").path(path)?;
            let o = su_run(dev, &c, cancel)?;
            let real = o.strip_suffix(b"\n").unwrap_or(&o).to_vec();
            if real.first() != Some(&b'/') {
                return Err(EditError::Failed(
                    "the phone did not say where this path leads: nothing is written as root in a place that could not be checked".into(),
                ));
            }
            Ok(real)
        }
    }
}

/// Where the checked temporary file goes.
#[derive(Clone)]
enum Place {
    /// Over the file, as it was when checked (None: it was not there),
    /// and its SHA-256 then (None: not known).
    Over(Option<FileStat>, Option<String>),
    /// A new file: never over anything.
    New,
}

/// A file's stat as the shell user or as root (`lstat`: links not
/// followed) - root sees in folders the shell user can't search (review 1
/// L2).
fn stat_as(
    dev: &Device,
    path: &[u8],
    how: How,
    follow: bool,
    cancel: &Cancel,
) -> R<Option<FileStat>> {
    match how {
        How::Shell if follow => stat(dev, path, cancel),
        How::Shell => Ok(files::lstat(dev, path, cancel)?),
        How::Root => {
            let mut c = Cmd::new("stat");
            if follow {
                c = c.lit("-L");
            }
            let c = c.lit("-c").lit("%f %s %Y").lit("--").path(path)?;
            let o = dev.run(
                &su_cmd(&c)?,
                &Ctl::timeout(Duration::from_secs(30)).with_cancel(cancel),
            )?;
            let t = String::from_utf8_lossy(&o.stdout);
            let mut w = t.split_whitespace();
            let parsed = (|| {
                let mode = u32::from_str_radix(w.next()?, 16).ok()?;
                let size = w.next()?.parse().ok()?;
                let mtime = w.next()?.parse().ok()?;
                Some(FileStat { mode, size, mtime })
            })();
            match parsed {
                Some(st) if o.status == 0 => Ok(Some(st)),
                _ if String::from_utf8_lossy(&o.stderr).contains("No such file") => Ok(None),
                _ => Err(EditError::Failed(format!(
                    "the phone did not say what is there as root ({})",
                    buddy_adb::text::show_bytes(o.stderr.trim_ascii(), 200)
                ))),
            }
        }
    }
}

/// A file's SHA-256 on the phone, as the shell user or as root (None: the
/// phone could not say).
fn sum_as(dev: &Device, path: &[u8], how: How, cancel: &Cancel) -> R<Option<String>> {
    match how {
        How::Shell => Ok(crate::between::sums_on(dev, &[path.to_vec()], cancel)?
            .pop()
            .flatten()),
        How::Root => {
            let c = Cmd::new("sha256sum").lit("--").path(path)?;
            let o = su_run(dev, &c, cancel)?;
            let hex: Vec<u8> = o.iter().copied().take(64).collect();
            Ok((hex.len() == 64 && hex.iter().all(u8::is_ascii_hexdigit))
                .then(|| String::from_utf8_lossy(&hex).to_ascii_lowercase()))
        }
    }
}

/// A file's SELinux label as root sees it (None: no label said - a phone
/// without SELinux, an old `stat`).
fn label_of(dev: &Device, path: &[u8], cancel: &Cancel) -> R<Option<String>> {
    let c = Cmd::new("stat").lit("-c").lit("%C").lit("--").path(path)?;
    let o = su_run(dev, &c, cancel)?;
    let t = String::from_utf8_lossy(&o).trim().to_owned();
    let ok = t.split(':').count() >= 4
        && t.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_:.,-".contains(&c));
    Ok(ok.then_some(t))
}

#[allow(clippy::too_many_arguments)]
fn write_new(
    dev: &Device,
    path: &[u8],
    data: &[u8],
    mode: u32,
    how: How,
    place: Place,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> R<Saved> {
    let want = sha256_hex(data);
    let total = data.len() as u64;
    let mut tmp = temp_beside(path);
    if stat_as(dev, &tmp, how, false, cancel)?.is_some() {
        tmp = temp_beside(path);
    }
    let owner = match place {
        Place::Over(Some(_), _) => owner_of(dev, path, how, cancel),
        _ => None,
    };
    let mut notes = Vec::new();
    match how {
        How::Shell => {
            send(dev, &tmp, data, mode, cancel, progress).map_err(|e| match e {
                Sent::Denied => denied(dev, "ADB's shell user may not write in this folder (it belongs to the system or to root, or is read-only)"),
                Sent::Err(e) => e,
            })?;
            let check = (|| -> R<()> {
                verify(dev, &tmp, total, &want, How::Shell, cancel)?;
                if let Some((o, m)) = &owner {
                    keep_owner(dev, &tmp, o, m, How::Shell, &mut notes, cancel);
                }
                Ok(())
            })();
            if let Err(e) = check {
                remove(dev, &tmp, How::Shell);
                return Err(e);
            }
        }
        How::Root => {
            let over = matches!(place, Place::Over(Some(_), _));
            if owner.is_none() && over {
                notes.push(
                    "its owner and permissions were not readable: the saved file has root's".into(),
                );
            }
            // (the file's SELinux label, kept: a copy gets the folder's,
            // and a service's file with the wrong one stops the service -
            // review 1 M4)
            let label = if over {
                label_of(dev, path, cancel)?
            } else {
                None
            };
            if over && label.is_none() {
                notes
                    .push("its SELinux label was not said: the saved file has the folder's".into());
            }
            // (held - no sweep removes it - until it is removed below)
            let (staging, _hold) = root_stage(dev, data, &want, cancel, progress)?;
            let r = (|| -> R<()> {
                let mut c = Cmd::new("cp")
                    .lit("--")
                    .path(staging.as_bytes())?
                    .path(&tmp)?;
                // (the owner first: a chown clears setuid and setgid, the
                // mode after it sets them as they were - review 1 M4)
                if let Some((o, m)) = &owner {
                    c = c
                        .and(Cmd::new("chown").arg(o)?.lit("--").path(&tmp)?)
                        .and(Cmd::new("chmod").arg(m)?.lit("--").path(&tmp)?);
                } else {
                    // (no owner to keep - a new file: the mode asked for,
                    // not the private copy's 0600 nothing but root reads)
                    let m = format!("{:o}", mode & 0o777);
                    c = c.and(Cmd::new("chmod").arg(&m)?.lit("--").path(&tmp)?);
                }
                if let Some(l) = &label {
                    c = c.and(Cmd::new("chcon").lit("--").arg(l)?.path(&tmp)?);
                }
                su_run(dev, &c, cancel)?;
                verify(dev, &tmp, total, &want, How::Root, cancel)?;
                if let Some(l) = &label
                    && label_of(dev, &tmp, cancel)?.as_deref() != Some(l.as_str())
                {
                    return Err(EditError::Failed(
                        "the SELinux label could not be kept: the file is unchanged".into(),
                    ));
                }
                Ok(())
            })();
            let _ = dev.run(
                &Cmd::new("rm")
                    .lit("-f")
                    .lit("--")
                    .path(staging.as_bytes())?,
                &Ctl::timeout(SHORT),
            );
            if let Err(e) = r {
                remove(dev, &tmp, How::Root);
                return Err(e);
            }
        }
    }
    // (looked at once more right before the rename: a change since the
    // check keeps the file as it is now)
    // (and its hash: a write of the same size in the same second is seen
    // too - review 1 L4)
    if let Place::Over(Some(was), sum_then) = &place {
        let now = stat_as(dev, path, how, true, cancel).and_then(|st| match st {
            Some(n) if n.size == was.size && n.mtime == was.mtime => match sum_then {
                Some(h) => match sum_as(dev, path, how, cancel)? {
                    Some(now_h) if now_h != *h => Ok(Some((n, Some(now_h)))),
                    _ => Ok(None),
                },
                None => Ok(None),
            },
            Some(n) => Ok(Some((n, None))),
            None => Err(EditError::Changed { now: None }),
        });
        match now {
            Ok(None) => {}
            Ok(Some((n, h))) => {
                remove(dev, &tmp, how);
                return Err(EditError::Changed {
                    now: Some(Version {
                        size: n.size,
                        mtime: n.mtime,
                        sha256: h,
                    }),
                });
            }
            Err(e) => {
                remove(dev, &tmp, how);
                return Err(e);
            }
        }
    }
    if cancel.is_cancelled() {
        remove(dev, &tmp, how);
        return Err(EditError::Cancelled);
    }
    // the rename: not cancelled once sent (its outcome would be unknown)
    let new = matches!(place, Place::New);
    let mv = Cmd::new("mv")
        .lit(if new { "-n" } else { "-f" })
        .lit("--")
        .path(&tmp)?
        .path(path)?;
    let r = match how {
        How::Shell => dev.run_ok(&mv, &Ctl::timeout(SHORT)).map(|_| ()),
        How::Root => su_cmd(&mv).and_then(|c| dev.run_ok(&c, &Ctl::timeout(SHORT)).map(|_| ())),
    };
    match r {
        Ok(()) => {}
        Err(e) if e.is_connection() || e == AdbError::Timeout => {
            return Err(EditError::Unsure(format!(
                "the connection went at the rename ({e})"
            )));
        }
        Err(e) => {
            remove(dev, &tmp, how);
            if is_denied(&e) {
                return Err(denied(dev, "ADB's shell user may not change this file"));
            }
            return Err(e.into());
        }
    }
    // (a new file: `mv -n` skips a name that came meanwhile - the
    // temporary file is then still there)
    if new && stat_as(dev, &tmp, how, false, &Cancel::new())?.is_some() {
        remove(dev, &tmp, how);
        return Err(EditError::Exists);
    }
    let after = stat_as(dev, path, how, true, &Cancel::new()).map_err(|e| match e {
        EditError::Failed(m) => EditError::Unsure(m),
        e => e,
    })?;
    match after {
        Some(st) if st.is_file() && st.size == total => Ok(Saved {
            path: path.to_vec(),
            version: Version {
                size: st.size,
                mtime: st.mtime,
                sha256: Some(want),
            },
            notes,
        }),
        _ => Err(EditError::Unsure(
            "the file after the rename is not what was written".into(),
        )),
    }
}

enum Sent {
    Denied,
    Err(EditError),
}

/// The bytes sent to `to` with the sync service.
fn send(
    dev: &Device,
    to: &[u8],
    data: &[u8],
    mode: u32,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> std::result::Result<(), Sent> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s =
        Sync::open(&dev.adb, &dev.t, &dev.features, &ctl).map_err(|e| Sent::Err(e.into()))?;
    let total = data.len() as u64;
    let r = s.send(
        to,
        mode & 0o7777,
        now_mtime(),
        &mut Cursor::new(data),
        &mut |n| progress(n, total),
    );
    match r {
        Ok(_) => {
            if s.usable() {
                s.quit();
            }
            Ok(())
        }
        Err(e) => {
            drop(s);
            // (a part may be there: removed, best effort - a cut cable
            // leaves it, hidden, beside the file that is unchanged)
            remove(dev, to, How::Shell);
            if is_denied(&e) {
                Err(Sent::Denied)
            } else {
                Err(Sent::Err(e.into()))
            }
        }
    }
}

/// The temporary file's size and SHA-256 on the phone are the bytes'.
fn verify(dev: &Device, tmp: &[u8], total: u64, want: &str, how: How, cancel: &Cancel) -> R<()> {
    let bad = |what: &str| {
        EditError::Failed(format!(
            "the copy on the phone is not what was sent ({what}): the file is unchanged"
        ))
    };
    let sum = match how {
        How::Shell => {
            let st = stat(dev, tmp, cancel)?.ok_or_else(|| bad("it is not there"))?;
            if st.size != total {
                return Err(bad("its size differs"));
            }
            crate::between::sums_on(dev, &[tmp.to_vec()], cancel)?
                .pop()
                .flatten()
        }
        How::Root => {
            let c = Cmd::new("sha256sum").lit("--").path(tmp)?;
            let o = su_run(dev, &c, cancel)?;
            let hex: Vec<u8> = o.iter().copied().take(64).collect();
            (hex.len() == 64 && hex.iter().all(u8::is_ascii_hexdigit))
                .then(|| String::from_utf8_lossy(&hex).to_ascii_lowercase())
        }
    };
    match sum {
        Some(h) if h == want => Ok(()),
        Some(_) => Err(bad("its SHA-256 differs")),
        None => Err(bad("the phone gave no SHA-256 of it")),
    }
}

/// The file's owner (`uid:gid`) and mode (octal), as `stat` says; None
/// where the phone does not say.
fn owner_of(dev: &Device, path: &[u8], how: How, cancel: &Cancel) -> Option<(String, String)> {
    let c = Cmd::new("stat")
        .lit("-c")
        .lit("%u:%g %a")
        .lit("--")
        .path(path)
        .ok()?;
    let o = match how {
        How::Shell => dev
            .run_ok(&c, &Ctl::timeout(SHORT).with_cancel(cancel))
            .ok()?
            .stdout_text(),
        How::Root => String::from_utf8_lossy(&su_run(dev, &c, cancel).ok()?).into_owned(),
    };
    let (own, mode) = o.trim().split_once(' ')?;
    let (u, g) = own.split_once(':')?;
    let num = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let octal =
        |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|c| (b'0'..=b'7').contains(&c));
    (num(u) && num(g) && octal(mode)).then(|| (own.to_owned(), mode.to_owned()))
}

/// Owner and mode set as the file's where they differ; what could not be
/// is noted.
fn keep_owner(
    dev: &Device,
    tmp: &[u8],
    owner: &str,
    mode: &str,
    how: How,
    notes: &mut Vec<String>,
    cancel: &Cancel,
) {
    let Some((o, m)) = owner_of(dev, tmp, how, cancel) else {
        return;
    };
    let ctl = Ctl::timeout(SHORT).with_cancel(cancel);
    // (the owner first: a chown clears setuid and setgid - review 1 M4)
    let mut owner_changed = false;
    if o != owner && how == How::Shell {
        let ok = Cmd::new("chown")
            .arg(owner)
            .and_then(|c| c.lit("--").path(tmp))
            .and_then(|c| dev.run_ok(&c, &ctl).map(|_| ()))
            .is_ok();
        owner_changed = ok;
        if !ok {
            notes.push(format!(
                "its owner could not be kept (it was {owner}, the saved file is {o}: the shell user can't give files away)"
            ));
        }
    }
    if m != mode || owner_changed {
        let ok = Cmd::new("chmod")
            .arg(mode)
            .and_then(|c| c.lit("--").path(tmp))
            .and_then(|c| dev.run_ok(&c, &ctl).map(|_| ()))
            .is_ok();
        if !ok {
            notes.push(format!(
                "its permissions could not be kept ({mode}; now {m})"
            ));
        }
    }
}

/// `su -c '<cmd>'`.
fn su_cmd(c: &Cmd) -> buddy_adb::Result<Cmd> {
    let script = std::str::from_utf8(c.bytes())
        .map_err(|_| AdbError::Refused("root mode takes paths of plain text only".into()))?;
    Cmd::new("su").lit("-c").arg(script)
}

/// Runs `c` as root; its output. A refusal of root is said as such.
fn su_run(dev: &Device, c: &Cmd, cancel: &Cancel) -> R<Vec<u8>> {
    let o = dev.run(
        &su_cmd(c)?,
        &Ctl::timeout(Duration::from_secs(120)).with_cancel(cancel),
    )?;
    if o.status != 0 {
        let e = String::from_utf8_lossy(&o.stderr).to_ascii_lowercase();
        if e.contains("not found") || e.contains("denied") || e.contains("not allowed") {
            return Err(EditError::Failed(
                "root was not given (su refused or is not there): the file is unchanged".into(),
            ));
        }
        return Err(EditError::Failed(
            AdbError::Exit {
                status: o.status,
                stderr: buddy_adb::text::show_bytes(o.stderr.trim_ascii(), 300),
            }
            .to_string(),
        ));
    }
    Ok(o.stdout)
}

/// The bytes in a private copy in `/data/local/tmp`, checked there.
fn root_stage(
    dev: &Device,
    data: &[u8],
    want: &str,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> R<(String, TmpHold)> {
    let name = files::private_copy_name(ROOT_STAGING);
    let hold = TmpHold::new(&name);
    let path = format!("/data/local/tmp/{name}");
    send(dev, path.as_bytes(), data, 0o600, cancel, progress).map_err(|e| match e {
        Sent::Denied => EditError::Failed("/data/local/tmp is not writable on this phone".into()),
        Sent::Err(e) => e,
    })?;
    if let Err(e) = verify(
        dev,
        path.as_bytes(),
        data.len() as u64,
        want,
        How::Shell,
        cancel,
    ) {
        remove(dev, path.as_bytes(), How::Shell);
        return Err(e);
    }
    Ok((path, hold))
}

/// A temporary file removed, best effort.
fn remove(dev: &Device, p: &[u8], how: How) {
    let Ok(c) = Cmd::new("rm").lit("-f").lit("--").path(p) else {
        return;
    };
    let c = match how {
        How::Shell => Ok(c),
        How::Root => su_cmd(&c),
    };
    if let Ok(c) = c {
        let _ = dev.run(&c, &Ctl::timeout(SHORT));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_names_stay_beside_the_file_and_within_a_name() {
        let t = temp_beside(b"/sdcard/Download/note.txt");
        assert!(t.starts_with(b"/sdcard/Download/.note.txt.buddy-edit-"));
        assert!(is_temp(base_name(&t)));
        let long = [b'a'; 255];
        let p = join(b"/sdcard", &long);
        let t = temp_beside(&p);
        assert_eq!(base_name(&t).len(), 255);
        assert_eq!(parent(&t), b"/sdcard");
        assert!(!is_temp(b"note.txt"));
        // (a long name of non-ASCII characters: cut between two of them)
        let u = "\u{e4}".repeat(120);
        let t = temp_beside(&join(b"/sdcard", u.as_bytes()));
        assert!(std::str::from_utf8(&t).is_ok());
        assert!(base_name(&t).len() <= 255);
    }

    #[test]
    fn names() {
        assert!(name_problem(b"a.txt").is_none());
        assert!(name_problem(b"").is_some());
        assert!(name_problem(b"..").is_some());
        assert!(name_problem(b"a/b").is_some());
        assert!(name_problem(b"a\0").is_some());
        assert!(name_problem(&[b'x'; 256]).is_some());
    }

    #[test]
    fn refusals() {
        assert!(is_denied(&AdbError::Fail(
            "couldn't create file: Permission denied".into()
        )));
        assert!(is_denied(&AdbError::Exit {
            status: 1,
            stderr: "mv: Read-only file system".into()
        }));
        assert!(!is_denied(&AdbError::Fail("No such file".into())));
        assert!(!is_denied(&AdbError::Timeout));
    }

    #[test]
    fn the_never_list_by_path() {
        for p in [
            &b"/efs"[..],
            b"/efs/imei/x",
            b"/mnt/vendor/persist/wlan_mac.bin",
            b"/cpefs/nv_data.bin",
            b"/mnt/vendor/efs_backup/a",
            b"/data/vendor/wifi/wlan_mac.bin",
            b"/data//vendor/./mac_addr/x/../y",
            b"/dev/block/by-name/frp",
            b"/proc/self/root/sdcard/a.txt",
        ] {
            assert!(never_edited(p).is_some(), "{}", String::from_utf8_lossy(p));
        }
        for p in [
            &b"/sdcard/Download/efs"[..],
            b"/efsx/a",
            b"/data/vendor/wifi/other.conf",
            b"/data/local/tmp/persist",
            b"/system/etc/hosts",
        ] {
            assert!(never_edited(p).is_none(), "{}", String::from_utf8_lossy(p));
        }
    }

    #[test]
    fn hashes() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
