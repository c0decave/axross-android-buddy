//! This program's key for the companion's authenticated channel (review
//! net-1 N4): one ECDSA P-256 key per installation, in `companion-key.pk8`
//! beside the settings (hex of the PKCS#8 document, mode 0600 where the
//! system has modes - like ADB's own `adbkey`). Only its public half ever
//! leaves this computer: the phone's companion pins it at pairing
//! ([`buddy_companion::secure`]).
//!
//! Read or made on a worker the first time something needs it (a pinned
//! phone, a pairing); the window asks [`get`] and goes on without it
//! until it is there.
//!
//! A key that cannot be read is **never replaced silently** (review net-2
//! R6): every pairing is held to it, and a new one would orphan them all
//! without a word. Only a file that is absent makes a new key; a file that
//! is unreadable, corrupt, or the wrong kind is an error that keeps the
//! file, says what is wrong, and offers a way out - try again, or make a
//! new key on purpose ([`replace`]: the old file is kept aside, never
//! deleted). A failed load is retried with a growing pause, not once per
//! frame.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use buddy_companion::secure::BuddyKey;

use crate::jobs::Jobs;

static KEY: OnceLock<Arc<BuddyKey>> = OnceLock::new();
static LOADING: AtomicBool = AtomicBool::new(false);
static FAILURE: Mutex<Option<Failure>> = Mutex::new(None);

fn failure() -> std::sync::MutexGuard<'static, Option<Failure>> {
    FAILURE.lock().unwrap_or_else(|e| e.into_inner()) // gui-ok: a short lock, nothing held across a call
}

/// Why the last load failed, and when to try again.
#[derive(Clone, Debug)]
struct Failure {
    what: String,
    /// The file is there but is not a key this program can use (a new one
    /// is the user's choice), or the folder is not writable (a new one
    /// would not be kept either).
    kind: Kind,
    tries: u32,
    next: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The file could not be read (permissions, a sharing violation, disk).
    Unreadable,
    /// The file is there but is not a key (half-written, damaged, foreign).
    Corrupt,
    /// There was none and a new one could not be written.
    NotWritable,
}

/// What the window says of the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    /// Being read or made.
    Loading,
    /// Not started yet.
    Idle,
    Failed {
        what: String,
        kind: Kind,
    },
}

/// The key, once it was loaded.
pub fn get() -> Option<Arc<BuddyKey>> {
    KEY.get().cloned()
}

pub fn status() -> Status {
    if KEY.get().is_some() {
        return Status::Ready;
    }
    if LOADING.load(Ordering::SeqCst) {
        return Status::Loading;
    }
    match failure().as_ref() {
        Some(f) => Status::Failed {
            what: f.what.clone(),
            kind: f.kind,
        },
        None => Status::Idle,
    }
}

/// The pause before a failed load is tried again: 2 s, doubling to a minute.
fn pause(tries: u32) -> Duration {
    Duration::from_secs((2u64 << tries.min(5)).min(60))
}

/// Starts loading it, once - and, after a failure, again only when the
/// pause is over (called every frame by the tabs that need the key).
pub fn ensure(jobs: &Jobs) {
    if KEY.get().is_some() {
        return;
    }
    if let Some(f) = failure().as_ref()
        && Instant::now() < f.next
    {
        return;
    }
    start(jobs, Action::Load);
}

/// The user's "try again": the pause is dropped.
pub fn retry(jobs: &Jobs) {
    *failure() = None;
    start(jobs, Action::Load);
}

/// The user's "make a new key": the file that could not be used is moved
/// aside (never deleted: `companion-key.pk8.old-<time>`), a new key made.
/// Every pairing made with the old key is then orphaned - the phones refuse
/// this program until they are paired again.
pub fn replace(jobs: &Jobs) {
    *failure() = None;
    start(jobs, Action::Replace);
}

#[derive(Clone, Copy)]
enum Action {
    Load,
    Replace,
}

fn start(jobs: &Jobs, action: Action) {
    if KEY.get().is_some() || LOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    jobs.spawn("companion-key", move |_| {
        let p = path();
        let r = match action {
            Action::Load => load_or_create_at(&p),
            Action::Replace => replace_at(&p),
        };
        match r {
            Ok(k) => {
                let _ = KEY.set(k);
                *failure() = None;
            }
            Err((kind, what)) => {
                let mut g = failure();
                let tries = g.as_ref().map_or(0, |f| f.tries + 1);
                // (one line per different reason, not one per try)
                if g.as_ref().is_none_or(|f| f.what != what) {
                    log::warn!("companion: this program's key is not usable ({what})");
                }
                *g = Some(Failure {
                    what,
                    kind,
                    tries,
                    next: Instant::now() + pause(tries),
                });
            }
        }
        LOADING.store(false, Ordering::SeqCst);
    });
}

fn path() -> PathBuf {
    crate::settings::path().with_file_name("companion-key.pk8")
}

type KeyResult = Result<Arc<BuddyKey>, (Kind, String)>;

fn parse(bytes: Vec<u8>) -> Result<BuddyKey, String> {
    String::from_utf8(bytes)
        .ok()
        .and_then(|t| buddy_companion::secure::unhex(t.trim()))
        .and_then(|b| BuddyKey::from_pkcs8(&b))
        .ok_or_else(|| "the file is not a key (damaged, or half written)".to_owned())
}

/// The key at `p`; made when - and only when - there is no such file.
// gui-worker: the companion-key job
pub fn load_or_create_at(p: &Path) -> KeyResult {
    match crate::settings::read_regular(p, 4096) {
        Ok(Some(b)) => parse(b)
            .map(Arc::new)
            .map_err(|e| (Kind::Corrupt, format!("{}: {e}", p.display()))),
        Ok(None) => create_at(p),
        Err(e) => Err((
            Kind::Unreadable,
            format!("{} cannot be read ({e})", p.display()),
        )),
    }
}

/// Makes a key where there is none: written whole to a file of its own,
/// then linked into place - a process that started at the same moment and
/// won leaves its key, and this one takes it.
// gui-worker: the companion-key job
fn create_at(p: &Path) -> KeyResult {
    let k = BuddyKey::generate();
    let fail = |e: std::io::Error| {
        (
            Kind::NotWritable,
            format!("a new key could not be saved in {} ({e})", p.display()),
        )
    };
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(fail)?;
    }
    let text = buddy_companion::secure::hex(k.to_pkcs8());
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = p.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    write_private(&tmp, text.as_bytes(), true).map_err(fail)?;
    let linked = std::fs::hard_link(&tmp, p);
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(Arc::new(k)),
        // (another process made one first: that one is the key)
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => load_or_create_at(p),
        // (a file system without hard links: the file made in place, once)
        Err(_) => match write_private(p, text.as_bytes(), true) {
            Ok(()) => Ok(Arc::new(k)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => load_or_create_at(p),
            Err(e) => Err(fail(e)),
        },
    }
}

// gui-worker: the companion-key job
fn write_private(p: &Path, bytes: &[u8], new: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true);
    if new {
        o.create_new(true);
    } else {
        o.create(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(p)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// The unusable file moved aside, a new key made.
// gui-worker: the companion-key job
pub fn replace_at(p: &Path) -> KeyResult {
    if std::fs::symlink_metadata(p).is_ok() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let aside = p.with_extension(format!("pk8.old-{stamp}"));
        std::fs::rename(p, &aside).map_err(|e| {
            (
                Kind::Unreadable,
                format!(
                    "{} could not be moved aside ({e}): move or delete it yourself",
                    p.display()
                ),
            )
        })?;
        log::warn!("companion: the unusable key file was moved aside; a new key is made");
    }
    create_at(p)
}

/// What the Companion tab says when the key is not there, with the way out
/// (no dead end).
pub fn failure_text(what: &str, kind: Kind) -> String {
    match kind {
        Kind::Unreadable => format!(
            "This program's key file could not be read: {what}. The file is kept as it is - a new key would orphan every phone paired with this one. Fix what blocks it (its permissions, another program holding it, the disk) and try again; or make a new key on purpose and pair the phones again."
        ),
        Kind::Corrupt => format!(
            "This program's key file is damaged: {what}. It is kept as it is. If you have a copy (a backup of the settings folder), put it back and try again; or make a new key - the damaged file is kept aside - and pair the phones again."
        ),
        Kind::NotWritable => format!(
            "This program cannot save its key: {what}. Free space or fix the permissions of the settings folder and try again. Until then phones cannot be paired, and a phone that is paired is refused rather than talked to in the clear."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = buddy_fake::scratch::shared(format!("buddy-key-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn absent_makes_a_key_and_a_second_read_is_the_same_key() {
        let d = dir("absent");
        let p = d.join("companion-key.pk8");
        let a = load_or_create_at(&p).unwrap();
        let b = load_or_create_at(&p).unwrap();
        assert_eq!(a.public(), b.public());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // (no temporary file is left)
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
    }

    /// R6.1: a file that cannot be used is an error, and stays as it is.
    #[test]
    fn a_damaged_file_is_an_error_and_is_never_overwritten() {
        let d = dir("corrupt");
        let p = d.join("companion-key.pk8");
        std::fs::write(&p, "00aa-half-written").unwrap();
        match load_or_create_at(&p) {
            Err((Kind::Corrupt, w)) => assert!(w.contains("not a key"), "{w}"),
            other => panic!("{:?}", other.map(|k| k.public())),
        }
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "00aa-half-written");
        // too large: the same
        std::fs::write(&p, "a".repeat(10_000)).unwrap();
        assert!(matches!(load_or_create_at(&p), Err((Kind::Unreadable, _))));
        assert_eq!(std::fs::read_to_string(&p).unwrap().len(), 10_000);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_is_an_error_not_a_new_key() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("perm");
        let p = d.join("companion-key.pk8");
        let k = load_or_create_at(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        // (root reads anything: the check is skipped there)
        if std::fs::read(&p).is_ok() {
            return;
        }
        assert!(matches!(load_or_create_at(&p), Err((Kind::Unreadable, _))));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(load_or_create_at(&p).unwrap().public(), k.public());
    }

    #[test]
    fn a_folder_in_its_place_is_an_error() {
        let d = dir("folder");
        let p = d.join("companion-key.pk8");
        std::fs::create_dir(&p).unwrap();
        assert!(matches!(load_or_create_at(&p), Err((Kind::Unreadable, _))));
        assert!(p.is_dir());
    }

    /// The way out: the unusable file is kept aside, a new key is made.
    #[test]
    fn replacing_keeps_the_old_file_aside() {
        let d = dir("replace");
        let p = d.join("companion-key.pk8");
        std::fs::write(&p, "not a key").unwrap();
        let k = replace_at(&p).unwrap();
        assert_eq!(load_or_create_at(&p).unwrap().public(), k.public());
        let aside: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".old-"))
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(
            std::fs::read_to_string(aside[0].path()).unwrap(),
            "not a key"
        );
    }

    /// R6.4: two processes starting together end with one key.
    #[test]
    fn two_makers_at_once_agree_on_one_key() {
        let d = dir("race");
        let p = Arc::new(d.join("companion-key.pk8"));
        let hs: Vec<_> = (0..6)
            .map(|_| {
                let p = p.clone();
                std::thread::spawn(move || load_or_create_at(&p).unwrap().public())
            })
            .collect();
        let keys: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        assert!(keys.windows(2).all(|w| w[0] == w[1]), "{keys:?}");
    }

    /// R6.2: the pause grows and is capped.
    #[test]
    fn a_failed_load_waits_longer_each_time() {
        let p: Vec<u64> = (0..8).map(|t| pause(t).as_secs()).collect();
        assert_eq!(p, vec![2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn every_failure_says_what_to_do() {
        for k in [Kind::Unreadable, Kind::Corrupt, Kind::NotWritable] {
            let t = failure_text("x", k);
            assert!(t.contains("try again") || t.contains("Try again"), "{t}");
            assert!(t.contains("pair"), "{t}");
        }
    }
}
