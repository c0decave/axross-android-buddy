//! The outbox on disk: one file per send (`<ref>.json`, 0600, in a 0700
//! folder per phone), written whole to a part file, fsync'd, renamed, the
//! folder fsync'd. A torn or unreadable file is moved to `.corrupt` and
//! reported, never read as empty. `<ref>.ended` (a tombstone) keeps a send
//! that was forgotten from coming back from another process's older write.
//! `<ref>.lease` is locked while a process sends or checks that send.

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
    /// When a proving `not_found` was first seen (ms; the second must come
    /// at least the gap later).
    pub not_found_at: Option<u64>,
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
        let n = recipients.len();
        Entry {
            client_ref: buddy_companion::auth::client_ref(),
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
            not_found_at: None,
        }
    }

    pub fn summary(&self) -> Summary {
        let all = |f: &dyn Fn(State) -> bool| {
            !self.states.is_empty() && self.states.iter().all(|&s| f(s))
        };
        if all(&|s| s == State::NotSent) {
            Summary::NotSent
        } else if self.states.iter().any(|&s| s == State::Unknown) {
            Summary::Uncertain
        } else if self.states.iter().any(|&s| s == State::Sending) {
            if self.phase == Phase::Handed {
                Summary::Sending
            } else {
                Summary::Queued
            }
        } else if self.states.iter().any(|&s| s == State::Queued) {
            Summary::Queued
        } else if self.states.iter().any(|&s| s == State::Accepted) {
            Summary::Sending
        } else if self.states.iter().any(|&s| s == State::Failed) {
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

    /// This process's lease on a send; None when another one holds it.
    pub fn lease(&self, r: &str) -> io::Result<Option<Lease>> {
        let p = self.path(r, "lease")?;
        let f = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&p)?;
        match f.try_lock() {
            Ok(()) => Ok(Some(Lease { _file: f })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    /// Every send kept, and the names of files that could not be read
    /// (moved to `.corrupt`). Part files older than a minute are removed.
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
            if self.dir.join(format!("{r}.ended")).exists() {
                continue;
            }
            match fs::read(&p)
                .ok()
                .and_then(|b| serde_json::from_slice::<Entry>(&b).ok())
            {
                Some(entry) if entry.client_ref == r => out.push(entry),
                _ => {
                    let _ = fs::rename(&p, self.dir.join(format!("{name}.corrupt")));
                    corrupt.push(name);
                }
            }
        }
        out.sort_by_key(|e| e.created_ms);
        Ok((out, corrupt))
    }

    /// Forgets a send: a tombstone, then the file goes.
    pub fn forget(&self, r: &str) -> io::Result<()> {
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
