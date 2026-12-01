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

/// Done sends are kept this long, then forgotten.
pub const KEEP_DONE: Duration = Duration::from_secs(30 * 86_400);
/// Tombstones are kept this long (an older write comes within a session).
pub const KEEP_ENDED: Duration = Duration::from_secs(7 * 86_400);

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
    Stale,
}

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
        let h = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
        let name: String = h.as_ref()[..12]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = root.join(name);
        private_dir(&dir)?;
        Ok(Outbox { dir })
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
        let bytes = serde_json::to_vec_pretty(e).map_err(io::Error::other)?;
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
        for _ in 0..3 {
            let f = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(p)?;
            match lock_at(p, f)? {
                Locked::Got(f) => return Ok(Some(f)),
                Locked::Held => return Ok(None),
                Locked::Stale => continue,
            }
        }
        Ok(None)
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
            let age = now.saturating_sub(e.created_ms);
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
        let d = std::env::temp_dir().join(format!("buddy-ob-{n}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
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
