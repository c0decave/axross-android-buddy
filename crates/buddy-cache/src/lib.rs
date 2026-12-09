//! The program's local cache (docs/CACHE.md): one SQLite file per phone,
//! every row sealed (crate::crypto) under the phone's own key, which lives
//! only in the OS keyring (crate::keyring). No keyring, no cache.
//!
//! [`Cache`] is the process's one door to the files: it opens a phone's
//! file once (one connection, one writer, behind a mutex), clears and
//! forgets phones, and lists them. A [`Device`] is a phone's open file; it
//! goes stale when the phone's cache is cleared (calls answer
//! [`Error::Gone`]) and is opened again through the `Cache` only.
//!
//! Every call blocks (SQLite, the keyring): workers only. Nothing of a row
//! is ever logged - counts and the reasons for a wipe only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use buddy_messages::bugle::{Bugle, BugleThread, Counts};
use buddy_messages::chats::ChatMessage;
use buddy_messages::{Contact, Message, Thread};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub mod crypto;
pub mod fsperm;
pub mod keyring;
pub mod store;
pub mod sync;

use crypto::Master;
use keyring::{KeyError, Keyring};
use store::{OpenError, Store, StoreError, Tbl};

/// A phone's id in the cache: the first 16 bytes (hex) of SHA-256 over its
/// own serial and its android_id - never the ADB serial (over Wi-Fi an
/// address), never the serial alone.
pub fn device_id(serialno: &str, android_id: &str) -> String {
    let d = ring::digest::digest(
        &ring::digest::SHA256,
        format!("axross-buddy-cache\n{serialno}\n{android_id}").as_bytes(),
    );
    d.as_ref()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The keyring entry of a phone.
pub fn account(id: &str) -> String {
    format!("cache-{id}")
}

/// Why there is no cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Off {
    /// The keyring is missing, locked or failed.
    Keyring(KeyError),
    /// Turned off (the setting, privacy mode, a build without it).
    Disabled(String),
    /// The file can't be made or used.
    Failed(String),
}

impl std::fmt::Display for Off {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Off::Keyring(e) => write!(f, "{e}"),
            Off::Disabled(s) => f.write_str(s),
            Off::Failed(s) => write!(f, "the cache can't be used: {s}"),
        }
    }
}

/// What a call on an open phone's file can end in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The phone's cache was cleared meanwhile: this handle is done.
    Gone,
    /// The file was damaged (a row did not authenticate, SQLite said
    /// corrupt): it was deleted; open again and read everything again.
    Wiped(String),
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Gone => f.write_str("the cache was cleared"),
            Error::Wiped(s) => write!(f, "the cache was damaged and was deleted ({s})"),
            Error::Io(s) => write!(f, "the cache failed: {s}"),
        }
    }
}

/// The phone's name in the Settings list (sealed in the file).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub model: String,
    pub serialno: String,
}

/// A phone that has a cache, as Settings lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cached {
    pub id: String,
    /// None: the key is not there to read it (no keyring, lost).
    pub label: Option<Label>,
    /// The files' size on disk.
    pub bytes: u64,
}

/// A conversation as kept: its row as the phone listed it last, and the
/// fingerprint `(date, count)` its kept messages were read at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedThread {
    pub thread: Thread,
    /// The phone's `date` and `message_count` when its messages were last
    /// read (0, 0: never).
    pub date: u64,
    pub count: u64,
    /// Every message of it was read once (later reads add to it).
    pub complete: bool,
}

/// When a list was read last, and what of it is kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceState {
    /// Milliseconds since 1970.
    pub synced_ms: u64,
    /// A whole read is kept (an incremental one may follow).
    pub complete: bool,
    /// The phone's count when read (calls' `total`, the chat copy's `kept`).
    pub count: u64,
    /// Google Messages' read: its counts.
    #[serde(default)]
    pub counts: Option<Counts>,
}

/// The sources [`SourceState`] is kept for.
pub mod source {
    pub const THREADS: &str = "threads";
    pub const CONTACTS: &str = "contacts";
    pub const CALLS: &str = "calls";
    pub const CHATS: &str = "chats";
    pub const BUGLE: &str = "bugle";
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A message's place in its conversation: the companion's cursor.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MsgKey {
    pub date: u64,
    pub kind: String,
    pub id: u64,
}

impl MsgKey {
    pub fn of(m: &Message) -> MsgKey {
        MsgKey {
            date: m.date,
            kind: m.kind.clone(),
            id: m.id,
        }
    }
    /// The companion's order (MessageOrder): date, an MMS before an SMS at
    /// the same millisecond, then id.
    pub fn order(&self) -> (u64, u8, u64) {
        (self.date, u8::from(self.kind == "sms"), self.id)
    }
    /// The row's own key.
    pub fn natural(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }
}

fn group(thread: u64) -> String {
    format!("t:{thread}")
}

fn bugle_group(thread: u64) -> String {
    format!("b:{thread}")
}

struct Slot {
    store: Mutex<Option<Store>>,
}

struct Inner {
    root: PathBuf,
    keyring: Option<Arc<dyn Keyring>>,
    off: Option<String>,
    slots: Mutex<HashMap<String, Arc<Slot>>>,
}

/// The process's cache: its folder, its keyring, the open files.
#[derive(Clone)]
pub struct Cache {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("root", &self.inner.root)
            .field("off", &self.inner.off)
            .finish()
    }
}

impl Cache {
    /// The cache in `root` (`<data>/axross-android-buddy/cache`), keys in
    /// `keyring`.
    pub fn new(root: PathBuf, keyring: Arc<dyn Keyring>) -> Cache {
        Cache {
            inner: Arc::new(Inner {
                root,
                keyring: Some(keyring),
                off: None,
                slots: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// No cache (why): every open says so; clear and list still work on
    /// what is in `root` (the files; keys can't be reached).
    pub fn disabled(root: PathBuf, why: &str) -> Cache {
        Cache {
            inner: Arc::new(Inner {
                root,
                keyring: None,
                off: Some(why.to_owned()),
                slots: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// Why this cache is off for good (made by [`Cache::disabled`]).
    pub fn off(&self) -> Option<&str> {
        self.inner.off.as_deref()
    }

    /// The keyring's name, None when there is none.
    pub fn keyring_name(&self) -> Option<&'static str> {
        self.inner.keyring.as_ref().map(|k| k.name())
    }

    fn path(&self, id: &str) -> PathBuf {
        self.inner.root.join(format!("{id}.db"))
    }

    fn slot(&self, id: &str) -> Arc<Slot> {
        self.inner
            .slots
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_insert_with(|| {
                Arc::new(Slot {
                    store: Mutex::new(None),
                })
            })
            .clone()
    }

    fn delete_files(&self, id: &str) -> Result<(), String> {
        let mut err = None;
        for f in store::files(&self.path(id)) {
            match std::fs::remove_file(&f) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => err = Some(e.to_string()),
            }
        }
        err.map_or(Ok(()), Err)
    }

    /// A phone's file, opened (made, with a new key, when there is none).
    /// A key that is lost or does not open the file, a damaged file: the
    /// file is deleted and a new one made.
    pub fn open(&self, id: &str, label: &Label) -> Result<Device, Off> {
        if !valid_id(id) {
            return Err(Off::Failed("not a phone id".into()));
        }
        let Some(keyring) = self.inner.keyring.clone() else {
            return Err(Off::Disabled(
                self.inner.off.clone().unwrap_or_else(|| "off".into()),
            ));
        };
        let slot = self.slot(id);
        let mut g = slot.store.lock().unwrap();
        if g.is_none() {
            let path = self.path(id);
            let acct = account(id);
            let master = match keyring.get_key(&acct).map_err(Off::Keyring)? {
                Some(b) => match Master::from_hex(&b) {
                    Some(m) => Some(m),
                    None => {
                        log::warn!("cache: the keyring's entry is not a key: a new key and file");
                        None
                    }
                },
                None => None,
            };
            let master = match master {
                Some(m) => m,
                None => {
                    // (no key: whatever file is there can't be read)
                    if path.exists() {
                        log::warn!(
                            "cache: the key of a phone's cache is gone: its file is deleted"
                        );
                    }
                    self.delete_files(id).map_err(Off::Failed)?;
                    let m = Master::random().map_err(Off::Failed)?;
                    keyring
                        .set_key(
                            &acct,
                            "axross-android-buddy: a phone's local cache",
                            m.to_hex().as_bytes(),
                        )
                        .map_err(Off::Keyring)?;
                    m
                }
            };
            fsperm::private_dir(&self.inner.root).map_err(|e| Off::Failed(e.to_string()))?;
            let s = match Store::open(&path, id, &master) {
                Ok(s) => s,
                Err(OpenError::Io(e)) => return Err(Off::Failed(e)),
                Err(e) => {
                    log::warn!(
                        "cache: a phone's cache can't be used ({}): deleted, read again",
                        match &e {
                            OpenError::WrongKey => "its key does not open it".to_owned(),
                            OpenError::Corrupt(w) => w.clone(),
                            OpenError::Io(w) => w.clone(),
                        }
                    );
                    self.delete_files(id).map_err(Off::Failed)?;
                    Store::open(&path, id, &master).map_err(|e| Off::Failed(format!("{e:?}")))?
                }
            };
            *g = Some(s);
        }
        if let Some(s) = g.as_mut() {
            let _ = s.set_meta("label", label);
        }
        drop(g);
        Ok(Device {
            id: id.to_owned(),
            slot,
            cache: self.clone(),
        })
    }

    /// A phone's cache deleted: its key out of the keyring first (what is
    /// left of the file is unreadable from then on), then its files. The
    /// open handle goes stale.
    pub fn clear(&self, id: &str) -> Result<(), String> {
        if !valid_id(id) {
            return Err("not a phone id".into());
        }
        let slot = self.slot(id);
        let mut g = slot.store.lock().unwrap();
        *g = None;
        let key = match &self.inner.keyring {
            Some(k) => k.delete_key(&account(id)).map_err(|e| e.to_string()),
            None => Ok(()),
        };
        let files = self.delete_files(id);
        drop(g);
        match (files, key) {
            (Err(e), _) => Err(format!("its files can't be deleted: {e}")),
            (Ok(()), Err(e)) => Err(format!(
                "its files are deleted; its key could not be removed from the keyring ({e})"
            )),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    /// The phones with a file here (ids), and those open.
    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(&self.inner.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_suffix(".db")
                    .filter(|id| valid_id(id))
                    .map(str::to_owned)
            })
            .collect();
        for id in self.inner.slots.lock().unwrap().keys() {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids.sort();
        ids
    }

    /// Every phone's cache deleted; how many, and the errors.
    pub fn clear_all(&self) -> (usize, Vec<String>) {
        let mut n = 0;
        let mut errs = Vec::new();
        for id in self.ids() {
            let had = self.path(&id).exists();
            match self.clear(&id) {
                Ok(()) => n += usize::from(had),
                Err(e) => errs.push(e),
            }
        }
        (n, errs)
    }

    /// The phones with a cache, their labels read where the key is there.
    pub fn list(&self) -> Vec<Cached> {
        let mut out = Vec::new();
        for id in self.ids() {
            let path = self.path(&id);
            let bytes: u64 = store::files(&path)
                .iter()
                .filter_map(|f| std::fs::metadata(f).ok())
                .map(|m| m.len())
                .sum();
            if bytes == 0 {
                continue;
            }
            out.push(Cached {
                label: self.label_of(&id),
                id,
                bytes,
            });
        }
        out
    }

    fn label_of(&self, id: &str) -> Option<Label> {
        let slot = self.slot(id);
        let mut g = slot.store.lock().unwrap();
        if let Some(s) = g.as_ref() {
            return s.meta("label").ok().flatten();
        }
        let k = self.inner.keyring.as_ref()?;
        let m = Master::from_hex(&k.get_key(&account(id)).ok()??)?;
        let s = Store::open(&self.path(id), id, &m).ok()?;
        let l = s.meta("label").ok().flatten();
        // (kept open: the next use needs no keyring call)
        *g = Some(s);
        l
    }

    /// The caches of a phone by its own serial (a Wi-Fi phone forgotten):
    /// cleared; how many.
    pub fn forget_serial(&self, serialno: &str) -> usize {
        if serialno.is_empty() {
            return 0;
        }
        self.list()
            .into_iter()
            .filter(|c| c.label.as_ref().is_some_and(|l| l.serialno == serialno))
            .filter(|c| self.clear(&c.id).is_ok())
            .count()
    }
}

/// A phone's open file.
#[derive(Clone)]
pub struct Device {
    pub id: String,
    slot: Arc<Slot>,
    cache: Cache,
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Device({})", self.id)
    }
}

impl Device {
    /// `f` on the open file; a damaged file is deleted on the spot (and
    /// this handle goes stale).
    fn with<R>(&self, f: impl FnOnce(&mut Store) -> Result<R, StoreError>) -> Result<R, Error> {
        let mut g = self.slot.store.lock().unwrap();
        let Some(s) = g.as_mut() else {
            return Err(Error::Gone);
        };
        // (cleared by another process - another window: its file gone, the
        // connection would go on in a deleted file)
        if !s.path.exists() {
            *g = None;
            return Err(Error::Gone);
        }
        match f(s) {
            Ok(r) => Ok(r),
            Err(StoreError::Io(e)) => Err(Error::Io(e)),
            Err(StoreError::Damaged(why)) => {
                log::warn!("cache: a phone's cache is damaged ({why}): deleted, read again");
                *g = None;
                let _ = self.cache.delete_files(&self.id);
                Err(Error::Wiped(why))
            }
        }
    }

    /// Whether this handle still has its file (not cleared meanwhile).
    pub fn is_open(&self) -> bool {
        self.slot.store.lock().unwrap().is_some()
    }

    pub fn state(&self, name: &str) -> Result<SourceState, Error> {
        self.with(|s| s.get(Tbl::State, name))
            .map(Option::unwrap_or_default)
    }

    pub fn set_state(&self, name: &str, st: &SourceState) -> Result<(), Error> {
        self.with(|s| s.put(Tbl::State, name, None, st))
    }

    /// The conversations, newest first.
    pub fn threads(&self) -> Result<Vec<CachedThread>, Error> {
        let mut v: Vec<CachedThread> = self.with(|s| s.all(Tbl::Thread))?;
        v.sort_by(|a, b| {
            b.thread
                .date
                .cmp(&a.thread.date)
                .then(b.thread.id.cmp(&a.thread.id))
        });
        Ok(v)
    }

    pub fn thread(&self, id: u64) -> Result<Option<CachedThread>, Error> {
        self.with(|s| s.get(Tbl::Thread, &id.to_string()))
    }

    pub fn put_threads(&self, list: &[CachedThread]) -> Result<(), Error> {
        self.with(|s| {
            s.put_all(
                Tbl::Thread,
                list.iter().map(|t| (t.thread.id.to_string(), None, t)),
            )
            .map(|_| ())
        })
    }

    /// Conversations gone from the phone: their rows and their messages.
    pub fn drop_threads(&self, ids: &[u64]) -> Result<(), Error> {
        self.with(|s| {
            s.delete_all(Tbl::Thread, ids.iter().map(u64::to_string))?;
            for id in ids {
                s.delete_group(Tbl::Message, &group(*id))?;
            }
            Ok(())
        })
    }

    /// A conversation's kept messages, oldest first.
    pub fn messages(&self, thread: u64) -> Result<Vec<Message>, Error> {
        let mut v: Vec<Message> = self.with(|s| s.group(Tbl::Message, &group(thread)))?;
        v.sort_by_key(|m| MsgKey::of(m).order());
        Ok(v)
    }

    pub(crate) fn put_messages(&self, thread: u64, msgs: &[Message]) -> Result<(), Error> {
        let g = group(thread);
        self.with(|s| {
            s.put_all(
                Tbl::Message,
                msgs.iter()
                    .map(|m| (MsgKey::of(m).natural(), Some(g.clone()), m)),
            )
            .map(|_| ())
        })
    }

    pub(crate) fn delete_messages(&self, keys: &[MsgKey]) -> Result<(), Error> {
        self.with(|s| {
            s.delete_all(Tbl::Message, keys.iter().map(MsgKey::natural))
                .map(|_| ())
        })
    }

    pub(crate) fn replace_messages(&self, thread: u64, msgs: &[Message]) -> Result<(), Error> {
        self.with(|s| {
            s.replace_group(
                Tbl::Message,
                &group(thread),
                msgs.iter().map(|m| (MsgKey::of(m).natural(), m)),
            )
            .map(|_| ())
        })
    }

    /// The contacts (the phone's order: by name).
    pub fn contacts(&self) -> Result<Vec<Contact>, Error> {
        let mut v: Vec<(u64, Contact)> = self.with(|s| s.all(Tbl::Contact))?;
        v.sort_by_key(|(i, _)| *i);
        Ok(v.into_iter().map(|(_, c)| c).collect())
    }

    /// The contacts replaced by a whole read (their order kept).
    pub fn replace_contacts(&self, list: &[Contact]) -> Result<(), Error> {
        let rows: Vec<(u64, &Contact)> = list
            .iter()
            .enumerate()
            .map(|(i, c)| (i as u64, c))
            .collect();
        self.with(|s| {
            s.replace_all(
                Tbl::Contact,
                rows.iter().map(|r| (r.1.id.to_string(), None, r)),
            )
            .map(|_| ())
        })?;
        self.set_state(
            source::CONTACTS,
            &SourceState {
                synced_ms: now_ms(),
                complete: true,
                count: list.len() as u64,
                counts: None,
            },
        )
    }

    /// Rows of a list kept whole by key (the call log's).
    pub fn rows<T: DeserializeOwned>(&self, tbl: Tbl) -> Result<Vec<T>, Error> {
        self.with(|s| s.all(tbl))
    }

    pub(crate) fn put_rows<T: Serialize>(
        &self,
        tbl: Tbl,
        rows: &[(String, T)],
    ) -> Result<(), Error> {
        self.with(|s| {
            s.put_all(tbl, rows.iter().map(|(k, v)| (k.clone(), None, v)))
                .map(|_| ())
        })
    }

    /// A list kept whole by key replaced by a whole read (the call log
    /// read through the shell).
    pub fn replace_rows<T: Serialize>(&self, tbl: Tbl, rows: &[(String, T)]) -> Result<(), Error> {
        self.with(|s| {
            s.replace_all(tbl, rows.iter().map(|(k, v)| (k.clone(), None, v)))
                .map(|_| ())
        })
    }

    /// The chat copy as kept, newest first.
    pub fn chats(&self) -> Result<Vec<ChatMessage>, Error> {
        let mut v: Vec<ChatMessage> = self.with(|s| s.all(Tbl::Chat))?;
        v.sort_by_key(|c| std::cmp::Reverse(c.id));
        Ok(v)
    }

    /// Google Messages' read as kept (None: never read).
    pub fn bugle(&self) -> Result<Option<Bugle>, Error> {
        let st = self.state(source::BUGLE)?;
        if !st.complete {
            return Ok(None);
        }
        let threads: Vec<BugleThread> = self.with(|s| s.all(Tbl::BugleThread))?;
        let mut messages: HashMap<u64, Vec<Message>> = HashMap::new();
        for t in &threads {
            let m: Vec<Message> =
                self.with(|s| s.group(Tbl::BugleMessage, &bugle_group(t.thread.id)))?;
            messages.insert(t.thread.id, m);
        }
        let mut threads = threads;
        threads.sort_by(|a, b| {
            b.thread
                .date
                .cmp(&a.thread.date)
                .then(b.thread.id.cmp(&a.thread.id))
        });
        Ok(Some(Bugle::from_parts(
            threads,
            messages,
            st.counts.unwrap_or_default(),
        )))
    }

    /// A read of Google Messages' database kept, instead of the last.
    pub fn put_bugle(&self, b: &Bugle) -> Result<(), Error> {
        self.with(|s| {
            s.replace_all(
                Tbl::BugleThread,
                b.threads.iter().map(|t| (t.thread.id.to_string(), None, t)),
            )?;
            let mut rows: Vec<(String, Option<String>, &Message)> = Vec::new();
            for (t, msgs) in b.all_messages() {
                for m in msgs {
                    rows.push((
                        format!("{t}:{}", MsgKey::of(m).natural()),
                        Some(bugle_group(t)),
                        m,
                    ));
                }
            }
            s.replace_all(Tbl::BugleMessage, rows)?;
            Ok(())
        })?;
        self.set_state(
            source::BUGLE,
            &SourceState {
                synced_ms: now_ms(),
                complete: true,
                count: b.threads.len() as u64,
                counts: Some(b.counts.clone()),
            },
        )
    }

    /// The sealed label (the tests).
    pub fn label(&self) -> Result<Option<Label>, Error> {
        self.with(|s| s.meta("label"))
    }

    /// The file's schema (the tests).
    pub fn version(&self) -> Result<i64, Error> {
        self.with(|s| Ok(s.version()))
    }

    /// The file's path.
    pub fn path(&self) -> PathBuf {
        self.cache.path(&self.id)
    }

    /// The raw connection (the tests: rows moved, damage made).
    #[doc(hidden)]
    pub fn with_raw<R>(&self, f: impl FnOnce(&rusqlite::Connection) -> R) -> Option<R> {
        self.slot.store.lock().unwrap().as_ref().map(|s| f(s.raw()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_ids_are_hashes_of_serial_and_android_id() {
        let a = device_id("R5CT", "abcdef");
        assert!(valid_id(&a), "{a}");
        assert_ne!(a, device_id("R5CT", "abcdeg"));
        assert_ne!(a, device_id("R5CU", "abcdef"));
        assert!(!a.contains("R5CT"));
        assert!(!valid_id("../x"));
        assert!(!valid_id(&"A".repeat(32)));
    }
}
