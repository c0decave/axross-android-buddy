//! The outbox on disk: one file per send (`<ref>.json`, 0600, in a 0700
//! folder per phone), written whole to a part file, fsync'd, renamed, the
//! folder fsync'd. A torn file (not JSON, or not this send) is moved to
//! `.corrupt` and reported, never read as empty; a file that merely could
//! not be read now stays where it is and is reported. `<ref>.ended` (a
//! tombstone) keeps a send that was forgotten from coming back from another
//! process's older write. `<ref>.lease` is locked while a process sends or
//! checks that send, and every decision is taken on the copy read from disk
//! under that lease ([`Outbox::get`]), never on one held in memory.
//! `owner.lock` is held by the one process that serves the phone; any other
//! gets a view only ([`Outbox::claim`]).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Written, not handed over yet.
    Queued,
    /// Handed over (or about to be): from here on only proof says "not sent".
    Handed,
    /// Every recipient final, or the user forgot it.
    Done,
}

/// One recipient's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Queued,
    /// The request went out; no answer yet.
    Sending,
    /// The companion accepted it; the radio's report is due.
    Accepted,
    Sent,
    Delivered,
    Failed,
    /// May have been sent: never "not sent" without proof.
    Unknown,
    NotSent,
}

impl State {
    pub fn is_final(self) -> bool {
        matches!(
            self,
            State::Sent | State::Delivered | State::Failed | State::NotSent
        )
    }
}

/// What a send is, in one word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Summary {
    Queued,
    Sending,
    Sent,
    Delivered,
    /// Some recipients failed.
    Failed,
    /// "?": may have been sent.
    Uncertain,
    NotSent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub client_ref: String,
    pub recipients: Vec<String>,
    pub text: String,
    pub sub_id: i64,
    pub created_ms: u64,
    pub phase: Phase,
    pub states: Vec<State>,
    /// The send store of the session it went over, and that session's
    /// `next_id` - the proof of "never accepted" needs both.
    pub store: String,
    pub floor: u64,
    pub send_id: Option<u64>,
    /// The last reason, for the user (an error code, "answer lost", ...).
    pub note: String,
    /// The companion session that carried it (its hello's `session`):
    /// "never accepted" needs that one closed (chaos BUG-08). Empty for a
    /// send made before, or over a companion that does not say.
    #[serde(default)]
    pub session: String,
    /// When it was done (ms since 1970; 0: not done, or a send from
    /// before this field): what [`KEEP_DONE`] counts from.
    #[serde(default)]
    pub done_ms: u64,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Entry {
    pub fn new(
        recipients: Vec<String>,
        text: String,
        sub_id: i64,
        store: String,
        floor: u64,
    ) -> Entry {
        Entry::with_ref(
            buddy_companion::auth::client_ref(),
            recipients,
            text,
            sub_id,
            store,
            floor,
        )
    }

    /// As [`Entry::new`], with a client_ref made earlier (at the question:
    /// the same yes twice is the same send).
    pub fn with_ref(
        client_ref: String,
        recipients: Vec<String>,
        text: String,
        sub_id: i64,
        store: String,
        floor: u64,
    ) -> Entry {
        let n = recipients.len();
        Entry {
            client_ref,
            recipients,
            text,
            sub_id,
            created_ms: now_ms(),
            phase: Phase::Queued,
            states: vec![State::Queued; n],
            store,
            floor,
            send_id: None,
            note: String::new(),
            session: String::new(),
            done_ms: 0,
        }
    }

    pub fn summary(&self) -> Summary {
        let all = |f: &dyn Fn(State) -> bool| {
            !self.states.is_empty() && self.states.iter().all(|&s| f(s))
        };
        if all(&|s| s == State::NotSent) {
            Summary::NotSent
        } else if self.states.contains(&State::Unknown) {
            Summary::Uncertain
        } else if self.states.contains(&State::Sending) {
            if self.phase == Phase::Handed {
                Summary::Sending
            } else {
                Summary::Queued
            }
        } else if self.states.contains(&State::Queued) {
            Summary::Queued
        } else if self.states.contains(&State::Accepted) {
            Summary::Sending
        } else if self.states.contains(&State::Failed) {
            Summary::Failed
        } else if all(&|s| s == State::Delivered) {
            Summary::Delivered
        } else {
            Summary::Sent
        }
    }

    pub fn is_final(&self) -> bool {
        self.states.iter().all(|s| s.is_final())
    }

    pub fn set_all(&mut self, s: State) {
        for x in &mut self.states {
            // (a delivered recipient never goes back)
            if *x != State::Delivered {
                *x = s;
            }
        }
    }
}

/// A client_ref as a file name: `[A-Za-z0-9_-]{1,64}`.
pub fn valid_ref(r: &str) -> bool {
    !r.is_empty()
        && r.len() <= 64
        && r.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

pub struct Outbox {
    pub dir: PathBuf,
}

/// The lock that makes this process the one that sends or checks a send.
pub struct Lease {
    _file: fs::File,
}

/// The lock that makes this process the one that serves a phone's outbox.
pub struct Claim {
    _file: fs::File,
}

/// Done sends are kept this long after they were done, then forgotten.
pub const KEEP_DONE: Duration = Duration::from_secs(30 * 86_400);

/// A send as it is kept once it went: what it said and to whom are not
/// kept on this computer after the phone reported it sent or delivered -
/// the client_ref, the states and the phase are all that the dedupe and
/// the outbox need (012-privacy L4). A send not sent, failed or uncertain
/// keeps both: it is shown, and may be sent again.
pub fn kept_form(e: &Entry) -> Entry {
    let mut k = e.clone();
    if k.phase == Phase::Done && k.done_ms == 0 {
        k.done_ms = now_ms();
    }
    if k.phase == Phase::Done && matches!(k.summary(), Summary::Sent | Summary::Delivered) {
        k.text.clear();
        for r in &mut k.recipients {
            // (the count stays: one state per recipient)
            *r = "•••".into();
        }
    }
    k
}
/// Tombstones are kept this long (an older write comes within a session).
pub const KEEP_ENDED: Duration = Duration::from_secs(7 * 86_400);

/// A key's folder name: 12 bytes of its SHA-256 (the key never on disk).
fn folder_name(key: &str) -> String {
    let h = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    h.as_ref()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A phone's outbox key that survives a new adb serial (a Wi-Fi roam, USB
/// against Wi-Fi: chaos BUG-13): its hardware serial (`ro.serialno`) and
/// 16 bytes of the SHA-256 of its android_id - as the concurrency design's
/// PhoneId.
pub fn phone_key(serialno: &str, android_id: &str) -> String {
    let h = ring::digest::digest(&ring::digest::SHA256, android_id.as_bytes());
    let id: String = h.as_ref()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("phone-id:{serialno}:{id}")
}

fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn private_open(path: &Path) -> io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

enum Locked {
    Got(fs::File),
    /// Another process holds it.
    Held,
    /// The file was removed (a tidy-up) after it was opened: open again.
    /// (Unix only: Windows does not remove a file another process has open.)
    #[cfg_attr(not(unix), allow(dead_code))]
    Stale,
}

/// How long a lock that looks held is looked at again before it is taken as
/// held by another process: longer than a starting child process keeps the
/// copy of this process's open files it gets (until its exec: 40 ms at most
/// measured on a loaded machine), far shorter than a send holds its lease.
pub const LOCK_SETTLE: Duration = Duration::from_millis(500);

/// Takes `f`'s lock, and checks that `f` is still the file at `p`: a lease
/// file removed by a tidy-up and made again would otherwise be two locks
/// on two files.
fn lock_at(p: &Path, f: fs::File) -> io::Result<Locked> {
    match f.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(Locked::Held),
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let held = f.metadata()?;
        match fs::metadata(p) {
            Ok(now) if now.ino() == held.ino() && now.dev() == held.dev() => {}
            _ => return Ok(Locked::Stale),
        }
    }
    #[cfg(not(unix))]
    let _ = p;
    Ok(Locked::Got(f))
}

impl Outbox {
    /// The outbox of one phone (`key`: what names it, hashed for the folder).
    pub fn open(root: &Path, key: &str) -> io::Result<Outbox> {
        let dir = root.join(folder_name(key));
        private_dir(&dir)?;
        Ok(Outbox { dir })
    }

    /// The outbox of `key` if it is there (nothing made).
    pub fn existing(root: &Path, key: &str) -> Option<Outbox> {
        let dir = root.join(folder_name(key));
        dir.is_dir().then_some(Outbox { dir })
    }

    /// Every outbox under `root`.
    pub fn all(root: &Path) -> Vec<Outbox> {
        let Ok(rd) = fs::read_dir(root) else {
            return Vec::new();
        };
        rd.filter_map(|d| d.ok())
            .filter(|d| {
                let n = d.file_name();
                let n = n.to_string_lossy();
                n.len() == 24 && n.bytes().all(|c| c.is_ascii_hexdigit())
            })
            .filter(|d| d.path().is_dir())
            .map(|d| Outbox { dir: d.path() })
            .collect()
    }

    /// Moves the sends of `from` that `take` accepts into this outbox (an
    /// outbox kept under an older key: chaos BUG-13). Each under its lease
    /// in `from`: written here first, then forgotten there - never lost,
    /// at worst (a crash between) in both, where this one's copy is the
    /// one read. One already here is left where it is. The count moved.
    pub fn adopt(&self, from: &Outbox, take: &dyn Fn(&Entry) -> bool) -> io::Result<usize> {
        if from.dir == self.dir {
            return Ok(0);
        }
        let (entries, _) = from.load()?;
        let mut n = 0;
        for e in entries {
            if !take(&e) {
                continue;
            }
            let Ok(Some(lease)) = from.lease(&e.client_ref) else {
                continue;
            };
            let Ok(Some(e)) = from.get(&e.client_ref) else {
                continue;
            };
            if self.get(&e.client_ref)?.is_some() || self.path(&e.client_ref, "ended")?.exists() {
                continue;
            }
            self.put(&e)?;
            from.forget_held(&e.client_ref, &lease)?;
            n += 1;
        }
        Ok(n)
    }

    fn path(&self, r: &str, ext: &str) -> io::Result<PathBuf> {
        if !valid_ref(r) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a client_ref",
            ));
        }
        Ok(self.dir.join(format!("{r}.{ext}")))
    }

    /// Writes an entry: part file, fsync, rename, the folder fsync'd. A
    /// forgotten send (its tombstone) is never written again.
    pub fn put(&self, e: &Entry) -> io::Result<()> {
        if self.path(&e.client_ref, "ended")?.exists() {
            return Err(io::Error::other("this send was forgotten"));
        }
        let target = self.path(&e.client_ref, "json")?;
        let part = self
            .dir
            .join(format!(".{}.json.part-{}", e.client_ref, now_ms()));
        let bytes = serde_json::to_vec_pretty(&kept_form(e)).map_err(io::Error::other)?;
        let r = (|| {
            let mut f = private_open(&part)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&part, &target)?;
            #[cfg(unix)]
            fs::File::open(&self.dir)?.sync_all()?;
            Ok(())
        })();
        if r.is_err() {
            let _ = fs::remove_file(&part);
        }
        r
    }

    fn open_lock(&self, p: &Path) -> io::Result<Option<fs::File>> {
        // (a lock that looks held is looked at again for LOCK_SETTLE: a
        // child process this one is starting holds a copy of every open
        // file - the lock with it - until its exec, though nobody holds the
        // lock (CI run 48631013349: a resend after resolve answered "busy"
        // while another test started a process). A lock another process
        // really holds is held longer: then None, as before)
        let until = std::time::Instant::now() + LOCK_SETTLE;
        let mut stale = 0;
        loop {
            let f = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(p)?;
            match lock_at(p, f)? {
                Locked::Got(f) => return Ok(Some(f)),
                Locked::Held if std::time::Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Locked::Held => return Ok(None),
                Locked::Stale if stale < 2 => stale += 1,
                Locked::Stale => return Ok(None),
            }
        }
    }

    /// This process's lease on a send; None when another one holds it.
    pub fn lease(&self, r: &str) -> io::Result<Option<Lease>> {
        let p = self.path(r, "lease")?;
        Ok(self.open_lock(&p)?.map(|f| Lease { _file: f }))
    }

    /// The right to serve this outbox (send, check, write events): one
    /// process at a time; None when another holds it.
    pub fn claim(&self) -> io::Result<Option<Claim>> {
        Ok(self
            .open_lock(&self.dir.join("owner.lock"))?
            .map(|f| Claim { _file: f }))
    }

    /// One send as it is on disk now: None when there is none, or it was
    /// forgotten. Not JSON (torn): moved to `.corrupt`, an error. Could not
    /// be read: an error, the file stays.
    pub fn get(&self, r: &str) -> io::Result<Option<Entry>> {
        if self.path(r, "ended")?.exists() {
            return Ok(None);
        }
        let p = self.path(r, "json")?;
        let b = match fs::read(&p) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        match serde_json::from_slice::<Entry>(&b) {
            Ok(e) if e.client_ref == r => Ok(Some(e)),
            _ => {
                let _ = fs::rename(&p, self.dir.join(format!("{r}.json.corrupt")));
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the send's file is torn (moved to .corrupt)",
                ))
            }
        }
    }

    /// Every send kept, and the names of files that could not be read:
    /// torn ones (moved to `.corrupt`) and, marked so, ones unreadable for
    /// now (left in place). Part files older than a minute are removed.
    pub fn load(&self) -> io::Result<(Vec<Entry>, Vec<String>)> {
        let mut out = Vec::new();
        let mut corrupt = Vec::new();
        for e in fs::read_dir(&self.dir)? {
            let p = e?.path();
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.contains(".part-") {
                let old = fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|d| d > Duration::from_secs(60));
                if old {
                    let _ = fs::remove_file(&p);
                }
                continue;
            }
            let Some(r) = name.strip_suffix(".json") else {
                continue;
            };
            if !valid_ref(r) {
                continue;
            }
            match self.get(r) {
                Ok(Some(entry)) => out.push(entry),
                Ok(None) => {}
                Err(e) if e.kind() == io::ErrorKind::InvalidData => corrupt.push(name),
                Err(e) => corrupt.push(format!("{name} (could not be read now: {e})")),
            }
        }
        out.sort_by_key(|e| e.created_ms);
        Ok((out, corrupt))
    }

    /// Tidies up (the outbox's owner only): Done sends older than
    /// [`KEEP_DONE`] are forgotten, tombstones older than [`KEEP_ENDED`]
    /// and lease files of sends that are gone are removed (each under its
    /// own lock). Returns how many sends were forgotten.
    pub fn tidy(&self, _claim: &Claim) -> io::Result<usize> {
        let now = now_ms();
        let mut forgotten = 0;
        let (entries, _) = self.load()?;
        for e in &entries {
            // (a done send from its end: 012-correctness Info 5; an open
            // one - "?", it may have gone - never: it stays until the user
            // forgets it, review L15)
            let since = if e.done_ms > 0 {
                e.done_ms
            } else {
                e.created_ms
            };
            let age = now.saturating_sub(since);
            if e.phase == Phase::Done && age > KEEP_DONE.as_millis() as u64 {
                // (under its lease: never while another process checks it)
                if let Ok(Some(l)) = self.lease(&e.client_ref) {
                    self.forget_held(&e.client_ref, &l)?;
                    forgotten += 1;
                }
            }
        }
        for d in fs::read_dir(&self.dir)? {
            let p = d?.path();
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(r) = name.strip_suffix(".ended") {
                let old = fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|d| d > KEEP_ENDED);
                if old && valid_ref(r) && !self.dir.join(format!("{r}.json")).exists() {
                    let _ = fs::remove_file(&p);
                }
            } else if let Some(r) = name.strip_suffix(".lease")
                && valid_ref(r)
                && !self.dir.join(format!("{r}.json")).exists()
                && let Ok(Some(_l)) = self.lease(r)
            {
                let _ = fs::remove_file(&p);
            }
        }
        Ok(forgotten)
    }

    /// Forgets a send under its lease: refused (an error of kind
    /// WouldBlock) while another process or this one sends or checks it -
    /// the record of a send in flight never vanishes (review 2, N-L3).
    pub fn forget(&self, r: &str) -> io::Result<()> {
        match self.lease(r)? {
            Some(l) => self.forget_held(r, &l),
            None => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "the send is being sent or checked: try again in a moment",
            )),
        }
    }

    /// Forgets a send whose lease `_lease` is held here: a tombstone, then
    /// the file goes.
    pub fn forget_held(&self, r: &str, _lease: &Lease) -> io::Result<()> {
        let t = self.path(r, "ended")?;
        let _ = private_open(&t);
        let _ = fs::remove_file(self.path(r, "json")?);
        let _ = fs::remove_file(self.path(r, "lease")?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(n: &str) -> PathBuf {
        let d = buddy_fake::scratch::shared(format!("buddy-ob-{n}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    /// Chaos BUG-13: an outbox under an older key is taken over - each send
    /// moved under its lease, one held elsewhere or already here left alone.
    #[test]
    fn adopt_moves_what_is_free_and_new() {
        let root = tmp("adopt");
        let old = Outbox::open(&root, "phone:10.0.0.5:5555:android_id:abc").unwrap();
        let new = Outbox::open(&root, &phone_key("SER1", "abc")).unwrap();
        assert_ne!(old.dir, new.dir);
        let a = Entry::new(vec!["+1".into()], "a".into(), -1, "s1".into(), 5);
        let b = Entry::new(vec!["+1".into()], "b".into(), -1, "s1".into(), 5);
        let c = Entry::new(vec!["+1".into()], "c".into(), -1, "other".into(), 5);
        for e in [&a, &b, &c] {
            old.put(e).unwrap();
        }
        let held = old.lease(&b.client_ref).unwrap().unwrap();
        let n = new.adopt(&old, &|e| e.store == "s1").unwrap();
        assert_eq!(n, 1);
        assert_eq!(new.get(&a.client_ref).unwrap(), Some(a.clone()));
        assert_eq!(old.get(&a.client_ref).unwrap(), None);
        // held elsewhere: stays; another store: stays
        assert!(old.get(&b.client_ref).unwrap().is_some());
        assert!(old.get(&c.client_ref).unwrap().is_some());
        drop(held);
        assert_eq!(new.adopt(&old, &|e| e.store == "s1").unwrap(), 1);
        assert_eq!(Outbox::all(&root).len(), 2);
        assert!(Outbox::existing(&root, "phone:nothing").is_none());
    }

    #[test]
    fn put_load_forget_corrupt_lease() {
        let root = tmp("a");
        let ob = Outbox::open(&root, "phone:X").unwrap();
        let e = Entry::new(vec!["+1".into()], "hi".into(), -1, "s".into(), 5);
        ob.put(&e).unwrap();
        let (l, c) = ob.load().unwrap();
        assert_eq!(l, vec![e.clone()]);
        assert!(c.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = fs::metadata(ob.dir.join(format!("{}.json", e.client_ref))).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(&ob.dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        // a torn file: moved away and said, never read as empty
        fs::write(ob.dir.join("deadbeef.json"), b"{\"client_ref\": \"dead").unwrap();
        let (l, c) = ob.load().unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(c, vec!["deadbeef.json".to_owned()]);
        // one lease at a time (also across processes: a file lock)
        let a = ob.lease(&e.client_ref).unwrap();
        assert!(a.is_some());
        assert!(ob.lease(&e.client_ref).unwrap().is_none());
        drop(a);
        assert!(ob.lease(&e.client_ref).unwrap().is_some());
        // forgotten: gone, and an older write cannot bring it back
        ob.forget(&e.client_ref).unwrap();
        assert!(ob.load().unwrap().0.is_empty());
        assert!(ob.put(&e).is_err());
        assert!(ob.lease("../x").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// A lease this process let go of while a child process was being
    /// started - the child holding a copy of the open lease file, so of its
    /// lock, until its exec (simulated by a duplicate of the file, which is
    /// what the child's copy is) - is taken once the copy is gone, not
    /// reported held by another process (CI run 48631013349). One that is
    /// really held on is still None.
    #[test]
    fn a_lease_held_only_by_a_starting_childs_copy_is_taken() {
        let root = buddy_fake::scratch::shared(format!("buddy-ob-copy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let ob = Outbox::open(&root, "phone:copy").unwrap();
        let r = "c0ffee00";
        let a = ob.lease(r).unwrap().unwrap();
        let copy = a._file.try_clone().unwrap();
        drop(a);
        let t = std::time::Instant::now();
        let gone = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(copy);
        });
        let b = ob.lease(r).unwrap();
        assert!(b.is_some(), "a copy that went after 100 ms: taken");
        assert!(
            t.elapsed() >= Duration::from_millis(90),
            "{:?}",
            t.elapsed()
        );
        gone.join().unwrap();
        // held longer than LOCK_SETTLE: held
        let copy = b.unwrap()._file.try_clone().unwrap();
        let t = std::time::Instant::now();
        assert!(ob.lease(r).unwrap().is_none());
        assert!(t.elapsed() >= LOCK_SETTLE, "{:?}", t.elapsed());
        drop(copy);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn summaries() {
        let mut e = Entry::new(
            vec!["a".into(), "b".into()],
            "t".into(),
            -1,
            String::new(),
            0,
        );
        assert_eq!(e.summary(), Summary::Queued);
        e.phase = Phase::Handed;
        e.set_all(State::Sending);
        assert_eq!(e.summary(), Summary::Sending);
        e.states = vec![State::Sent, State::Unknown];
        assert_eq!(e.summary(), Summary::Uncertain);
        e.states = vec![State::Delivered, State::Sent];
        assert_eq!(e.summary(), Summary::Sent);
        e.states = vec![State::NotSent, State::NotSent];
        assert_eq!(e.summary(), Summary::NotSent);
        e.states = vec![State::Delivered, State::Failed];
        e.set_all(State::Sent);
        assert_eq!(
            e.states,
            vec![State::Delivered, State::Sent],
            "delivered never goes back"
        );
    }
}
