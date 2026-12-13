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

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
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
    /// Another process (window) has the phone's file open now: try again
    /// later.
    Busy(String),
}

impl std::fmt::Display for Off {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Off::Keyring(e) => write!(f, "{e}"),
            Off::Disabled(s) => f.write_str(s),
            Off::Failed(s) => write!(f, "the cache can't be used: {s}"),
            Off::Busy(s) => f.write_str(s),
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
    /// Blocked now (privacy mode, off): nothing read or written.
    Off(String),
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Gone => f.write_str("the cache was cleared"),
            Error::Off(s) => f.write_str(s),
            Error::Wiped(s) => write!(f, "the cache was damaged and was deleted ({s})"),
            Error::Io(s) => write!(f, "the cache failed: {s}"),
        }
    }
}

/// The phone's name in the Settings list (sealed in the file).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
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

/// A conversation as kept: its row as the phone listed it last (with the
/// listing's count), and the fingerprint `(date, count)` its kept messages
/// were read at. Fields added later read as their defaults (review
/// cache-030, L4: no wipe for a new field).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CachedThread {
    pub thread: Thread,
    /// The phone's `date` and `message_count` when its messages were last
    /// read (0, 0: never).
    pub date: u64,
    pub count: u64,
    /// Every message of it was read once (later reads add to it).
    pub complete: bool,
    /// The `message_count` of the phone's last listing.
    pub listed_count: u64,
    /// Missing from a complete listing (its number): deleted only when a
    /// later complete listing lacks it too (review cache-030, Q4) at least
    /// [`CONFIRM_AFTER_MS`] later (C8).
    pub missing_since: Option<u64>,
    /// When it was first missed (ms since 1970).
    pub missing_ms: u64,
}

impl CachedThread {
    /// Its kept messages are not those the phone listed last (a sync that
    /// failed or did not run yet).
    pub fn stale(&self) -> bool {
        !self.complete || self.thread.date != self.date || self.listed_count != self.count
    }
}

/// When a list was read last, and what of it is kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceState {
    /// Milliseconds since 1970.
    pub synced_ms: u64,
    /// A whole read is kept (an incremental one may follow).
    pub complete: bool,
    /// The phone's count when read (calls' `total`, the chat copy's `kept`).
    pub count: u64,
    /// Google Messages' read: its counts.
    pub counts: Option<Counts>,
    /// Complete listings so far (the conversations' tombstones).
    pub listings: u64,
    /// What a whole read is measured against: the length of the last
    /// confirmed one (a first read, the user's re-check, a far shorter
    /// read a later one agreed with) or more, if the list grew since. A
    /// read of half of it or less waits for a confirming one - measured
    /// against this, not against what is kept, a list never shrinks by
    /// halves read after read (review cache-030, D4).
    pub base: u64,
    /// A whole read far shorter than kept, not taken yet: its length.
    pub pending_short: Option<u64>,
    /// When it was read (ms since 1970): a second read agrees only from
    /// [`CONFIRM_AFTER_MS`] later.
    pub pending_ms: u64,
}

/// A whole read this many rows short of the confirmed length or fewer is
/// never "far shorter" (a short list that lost a row or two), unless it
/// is a read of none.
pub const FEW_GONE: u64 = 2;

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

/// How many manifest groups the conversation rows are spread over.
pub const THREAD_BUCKETS: u64 = 64;

fn thread_bucket(id: u64) -> String {
    format!("tb:{}", id % THREAD_BUCKETS)
}

/// How long a second read must come after a first one before it confirms
/// a deletion or a far shorter list.
pub const CONFIRM_AFTER_MS: u64 = 30_000;

fn group(thread: u64) -> String {
    format!("t:{thread}")
}

fn bugle_group(thread: u64) -> String {
    format!("b:{thread}")
}

/// What stops every read, write and keyring call of the cache for now:
/// set by the program on every frame (privacy mode, the switch), checked
/// by the cache itself - a worker or job already running is stopped at its
/// next call, whatever tab is shown (review cache-030, H1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Privacy,
    Off,
}

impl Block {
    pub fn text(self) -> &'static str {
        match self {
            Block::Privacy => "privacy mode is on: nothing is read from or written to the cache",
            Block::Off => "the local cache is turned off (Settings → Privacy and messages)",
        }
    }
}

/// An open file: the store, the lock file held while it is open (one
/// process per phone), and its identity on disk (a file replaced or
/// deleted by another process is told).
struct Open {
    store: Store,
    _lock: std::fs::File,
    #[cfg(unix)]
    ino: (u64, u64),
}

impl Open {
    fn same_file(&self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            std::fs::symlink_metadata(&self.store.path)
                .is_ok_and(|m| (m.dev(), m.ino()) == self.ino)
        }
        #[cfg(not(unix))]
        {
            self.store.path.exists()
        }
    }
}

struct Slot {
    store: Mutex<Option<Open>>,
}

struct Inner {
    root: PathBuf,
    keyring: Option<Arc<dyn Keyring>>,
    off: Option<String>,
    slots: Mutex<HashMap<String, Arc<Slot>>>,
    /// 0: free; 1: privacy mode; 2: turned off.
    block: AtomicU8,
    /// Phones forgotten this run: not opened again until a new connect or
    /// the switch turned on again.
    forgotten: Mutex<HashSet<String>>,
    /// [`CONFIRM_AFTER_MS`] (the tests shorten it).
    confirm_after: AtomicU64,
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
            .field("block", &self.blocked())
            .finish()
    }
}

/// A phone's lock file (named by its id: nothing of the phone in it).
fn lock_path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.lock"))
}

/// The lock of a phone's file, held while it is open: a second process
/// (another window) gets no handle - never two writers, never two keys
/// made at once (review cache-030, L7).
fn take_lock(root: &Path, id: &str) -> Result<std::fs::File, Off> {
    let p = lock_path(root, id);
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let f = o
        .open(&p)
        .map_err(|e| Off::Failed(format!("its lock: {e}")))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => Err(Off::Busy(
            "another window of buddy uses this phone's cache".into(),
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(Off::Failed(format!("its lock: {e}"))),
    }
}

impl Cache {
    /// The cache in `root` (`<data>/axross-android-buddy/cache`), keys in
    /// `keyring`.
    pub fn new(root: PathBuf, keyring: Arc<dyn Keyring>) -> Cache {
        Cache::make(root, Some(keyring), None)
    }

    /// No cache (why): every open says so; clear and the file list still
    /// work on what is in `root` (the files; keys can't be reached).
    pub fn disabled(root: PathBuf, why: &str) -> Cache {
        Cache::make(root, None, Some(why.to_owned()))
    }

    fn make(root: PathBuf, keyring: Option<Arc<dyn Keyring>>, off: Option<String>) -> Cache {
        Cache {
            inner: Arc::new(Inner {
                root,
                keyring,
                off,
                slots: Mutex::new(HashMap::new()),
                block: AtomicU8::new(0),
                forgotten: Mutex::new(HashSet::new()),
                confirm_after: AtomicU64::new(CONFIRM_AFTER_MS),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// The tests: how long a confirming read must come after the first.
    #[doc(hidden)]
    pub fn set_confirm_after_ms(&self, ms: u64) {
        self.inner.confirm_after.store(ms, Ordering::Relaxed);
    }

    /// Why this cache is off for good (made by [`Cache::disabled`]).
    pub fn off(&self) -> Option<&str> {
        self.inner.off.as_deref()
    }

    /// Stop (Some) or allow (None) every read, write and keyring call:
    /// privacy mode, the switch. Lock-free: the GUI thread sets it.
    pub fn block(&self, why: Option<Block>) {
        let v = match why {
            None => 0,
            Some(Block::Privacy) => 1,
            Some(Block::Off) => 2,
        };
        self.inner.block.store(v, Ordering::SeqCst);
    }

    /// What blocks the cache now.
    pub fn blocked(&self) -> Option<Block> {
        match self.inner.block.load(Ordering::SeqCst) {
            0 => None,
            1 => Some(Block::Privacy),
            _ => Some(Block::Off),
        }
    }

    /// The keyring's name, None when there is none.
    pub fn keyring_name(&self) -> Option<&'static str> {
        self.inner.keyring.as_ref().map(|k| k.name())
    }

    /// What the keyring says of how it keeps the keys (Settings), if
    /// anything.
    pub fn keyring_note(&self) -> Option<String> {
        self.inner.keyring.as_ref().and_then(|k| k.note())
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

    /// A phone forgotten for this run allowed again (a new connect, the
    /// switch turned on again).
    pub fn unforget(&self, id: &str) {
        self.inner.forgotten.lock().unwrap().remove(id);
    }

    pub fn unforget_all(&self) {
        self.inner.forgotten.lock().unwrap().clear();
    }

    /// A phone's file, opened (made, with a new key, when there is none).
    ///
    /// - Blocked (privacy mode, off), forgotten this run, a disabled
    ///   cache: Off, and nothing touched - no keyring call, no file.
    /// - Every key the keyring holds for the phone is tried against the
    ///   file; one that opens it is used.
    /// - None does (lost, replaced, never made): a new key is stored
    ///   **first**; only once the keyring took it is the old file deleted.
    ///   A keyring that refuses (locked) leaves the file as it is
    ///   (review cache-030, M3).
    /// - A damaged file is deleted and made again with the same key; one
    ///   of a newer buddy is left alone (Off).
    pub fn open(&self, id: &str, label: &Label) -> Result<Device, Off> {
        if !valid_id(id) {
            return Err(Off::Failed("not a phone id".into()));
        }
        self.stop(id)?;
        let Some(keyring) = self.inner.keyring.clone() else {
            return Err(Off::Disabled(
                self.inner.off.clone().unwrap_or_else(|| "off".into()),
            ));
        };
        let slot = self.slot(id);
        let mut g = slot.store.lock().unwrap();
        // (again under the phone's mutex: a forget or a block that came
        // while this open waited for it - review cache-030, C3)
        self.stop(id)?;
        if g.as_ref().is_some_and(|o| !o.same_file()) {
            *g = None;
        }
        if g.is_none() {
            fsperm::private_dir(&self.inner.root).map_err(|e| Off::Failed(e.to_string()))?;
            let made_lock = !lock_path(&self.inner.root, id).exists();
            let lock = take_lock(&self.inner.root, id)?;
            let store = match self.open_store(id, &*keyring) {
                Ok(s) => s,
                Err(e) => {
                    // (stopped before any file was made: the lock file
                    // this open made goes too)
                    if made_lock && !self.path(id).exists() {
                        drop(lock);
                        let _ = std::fs::remove_file(lock_path(&self.inner.root, id));
                    }
                    return Err(e);
                }
            };
            #[cfg(unix)]
            let ino = {
                use std::os::unix::fs::MetadataExt;
                std::fs::symlink_metadata(&store.path)
                    .map(|m| (m.dev(), m.ino()))
                    .map_err(|e| Off::Failed(e.to_string()))?
            };
            *g = Some(Open {
                store,
                _lock: lock,
                #[cfg(unix)]
                ino,
            });
        }
        // (blocked meanwhile: nothing written, the file closed again)
        if let Err(e) = self.stop(id) {
            if let Some(o) = g.take() {
                o.store.close_quietly();
            }
            return Err(e);
        }
        if let Some(o) = g.as_mut() {
            let _ = o.store.set_meta("label", label);
        }
        drop(g);
        Ok(Device {
            id: id.to_owned(),
            slot,
            cache: self.clone(),
        })
    }

    /// Why this phone's cache must not be opened now: blocked (privacy
    /// mode, off), or forgotten this run. Checked before the keyring is
    /// asked, again under the phone's mutex, after the keyring answered,
    /// before a key is stored, before a file is made or migrated, and
    /// before the label is written - a block that comes while the keyring
    /// is waited for (a Keychain dialog, a slow D-Bus) makes nothing
    /// (review cache-030, C3).
    fn stop(&self, id: &str) -> Result<(), Off> {
        if let Some(b) = self.blocked() {
            return Err(Off::Disabled(b.text().into()));
        }
        if self.inner.forgotten.lock().unwrap().contains(id) {
            return Err(Off::Disabled(
                "this phone's cache was forgotten: it is kept again when the phone or its companion connects anew".into(),
            ));
        }
        Ok(())
    }

    fn open_store(&self, id: &str, keyring: &dyn Keyring) -> Result<Store, Off> {
        let path = self.path(id);
        let acct = account(id);
        let keys = keyring.get_keys(&acct).map_err(Off::Keyring)?;
        self.stop(id)?;
        let mut wrong = false;
        for k in &keys {
            let Some(m) = Master::from_hex(k) else {
                log::warn!("cache: a keyring entry is not a key: skipped");
                continue;
            };
            self.stop(id)?;
            match Store::open(&path, id, &m) {
                Ok(s) => return Ok(s),
                Err(OpenError::WrongKey) => wrong = true,
                Err(OpenError::Newer(v)) => {
                    return Err(Off::Failed(format!(
                        "this phone's cache was made by a newer buddy (schema {v}): it is left as it is"
                    )));
                }
                Err(OpenError::Io(e)) => return Err(Off::Failed(e)),
                Err(OpenError::Corrupt(w)) => {
                    log::warn!("cache: a phone's cache is damaged ({w}): deleted, read again");
                    self.delete_files(id).map_err(Off::Failed)?;
                    self.stop(id)?;
                    return Store::open(&path, id, &m).map_err(|e| Off::Failed(format!("{e:?}")));
                }
            }
        }
        // (no key opens it, or there is none: a new one - stored before the
        // old file goes)
        let m = Master::random().map_err(Off::Failed)?;
        self.stop(id)?;
        keyring
            .set_key(
                &acct,
                "axross-android-buddy: a phone's local cache",
                m.to_hex().as_bytes(),
            )
            .map_err(Off::Keyring)?;
        // (blocked while the keyring stored it: no file is made with it,
        // and the keyring is not asked again - not even to take the key
        // out (review cache-030, D3). The key stays: a key with no file
        // reads nothing; what it replaced opened no file either - only a
        // key that opens none comes this far. The next open uses it.)
        self.stop(id)?;
        if wrong || path.exists() {
            log::warn!(
                "cache: no key the keyring gives opens a phone's cache: deleted, read again"
            );
        }
        self.delete_files(id).map_err(Off::Failed)?;
        Store::open(&path, id, &m).map_err(|e| Off::Failed(format!("{e:?}")))
    }

    /// A phone's cache deleted: its key out of the keyring first (what is
    /// left of the file is unreadable from then on), then its files. The
    /// open handle goes stale. An explicit act: done in privacy mode too
    /// (it deletes; it never makes or reads).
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
        let _ = std::fs::remove_file(lock_path(&self.inner.root, id));
        drop(g);
        match (files, key) {
            (Err(e), _) => Err(format!("its files can't be deleted: {e}")),
            (Ok(()), Err(e)) => Err(format!(
                "its files are deleted; its key could not be removed from the keyring ({e})"
            )),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    /// A phone forgotten: its cache cleared and not made again this run,
    /// even while it stays connected (until it connects again or the
    /// switch is turned on again).
    pub fn forget(&self, id: &str) -> Result<(), String> {
        if valid_id(id) {
            self.inner.forgotten.lock().unwrap().insert(id.to_owned());
        }
        self.clear(id)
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

    /// The phones with a cache: their ids (hashes) and sizes from the file
    /// names alone; their labels only while the cache is in use (not
    /// blocked) - in privacy mode or with the cache off, no keyring is asked
    /// and no file opened (review cache-030, M1).
    pub fn list(&self) -> Vec<Cached> {
        self.list_with(true)
    }

    /// As [`Cache::list`]; `labels`: the caller's own word on whether
    /// labels may be read (the program decides it on the GUI thread from
    /// the settings it shows - review cache-030, C2). Every phone's label
    /// is read only while the cache is not blocked, checked per phone.
    pub fn list_with(&self, labels: bool) -> Vec<Cached> {
        let read_labels = labels && self.blocked().is_none() && self.inner.keyring.is_some();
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
                label: if read_labels && self.blocked().is_none() {
                    self.label_of(&id)
                } else {
                    None
                },
                id,
                bytes,
            });
        }
        out
    }

    /// A phone's label: from its open file, else read with a key the
    /// keyring gives - the file closed again (never kept open for a list).
    fn label_of(&self, id: &str) -> Option<Label> {
        let slot = self.slot(id);
        let g = slot.store.lock().unwrap();
        if let Some(o) = g.as_ref() {
            return o.store.meta("label").ok().flatten();
        }
        let k = self.inner.keyring.as_ref()?;
        if self.blocked().is_some() || !self.path(id).exists() {
            return None;
        }
        let _lock = take_lock(&self.inner.root, id).ok()?;
        let keys = k.get_keys(&account(id)).ok()?;
        for key in keys {
            // (blocked while the keyring was asked: nothing opened)
            if self.blocked().is_some() {
                return None;
            }
            let Some(m) = Master::from_hex(&key) else {
                continue;
            };
            if let Ok(s) = Store::open(&self.path(id), id, &m) {
                let l = s.meta("label").ok().flatten();
                s.close_quietly();
                return l;
            }
        }
        None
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
    /// `f` on the open file. Blocked (privacy mode, off): nothing done, the
    /// file closed. Cleared or replaced by another process: Gone. A
    /// damaged file is deleted on the spot (and this handle goes stale).
    fn with<R>(&self, f: impl FnOnce(&mut Store) -> Result<R, StoreError>) -> Result<R, Error> {
        let mut g = self.slot.store.lock().unwrap();
        if let Some(b) = self.cache.blocked() {
            // (closed without the closing checkpoint: no I/O at all once
            // blocked - review cache-030, C7)
            if let Some(o) = g.take() {
                o.store.close_quietly();
            }
            return Err(Error::Off(b.text().into()));
        }
        let Some(o) = g.as_mut() else {
            return Err(Error::Gone);
        };
        if !o.same_file() {
            *g = None;
            return Err(Error::Gone);
        }
        match f(&mut o.store) {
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

    /// Whether this handle still has its file (not cleared meanwhile, not
    /// blocked).
    pub fn is_open(&self) -> bool {
        self.cache.blocked().is_none() && self.slot.store.lock().unwrap().is_some()
    }

    /// Closes the file at once when the cache is blocked (the worker told
    /// of privacy mode): nothing open meanwhile.
    pub fn release_if_blocked(&self) {
        if self.cache.blocked().is_some()
            && let Some(o) = self.slot.store.lock().unwrap().take()
        {
            o.store.close_quietly();
        }
    }

    /// Whether the cache is blocked now (privacy mode, off): a job about
    /// to write checks it (the write itself is refused anyway).
    pub fn blocked(&self) -> Option<Block> {
        self.cache.blocked()
    }

    /// How long a confirming read must come after the first (ms).
    pub fn confirm_after_ms(&self) -> u64 {
        self.cache.inner.confirm_after.load(Ordering::Relaxed)
    }

    /// A list replaced by a whole read only when the read is not far
    /// shorter than the list's last confirmed length: a read of none, or
    /// of half of it or less, is taken only when a later read says the
    /// same (a glitch, a list read while it changed - review cache-030,
    /// Q4). True: replace.
    ///
    /// - A read of **none** while something is kept is never taken on its
    ///   own: only on the user's explicit read (`explicit`: a re-check, a
    ///   Read again, Read Google Messages) - a phone that keeps answering
    ///   none (a permission taken away, another profile, a companion
    ///   fault) never empties the cache (review cache-030, C8).
    /// - A read of half or less is taken when a second read of the same
    ///   length comes at least [`CONFIRM_AFTER_MS`] after the first one
    ///   that length (a read in between does not move that time), or on an
    ///   explicit read.
    /// - A read at most [`FEW_GONE`] short of it is taken (a short list
    ///   that lost one or two).
    /// - "Half" is of [`SourceState::base`], the last confirmed length (or
    ///   more): a list read shorter by a little each time still waits once
    ///   it is half of what was confirmed (review cache-030, D4).
    pub fn accept_whole(
        &self,
        name: &str,
        kept: usize,
        read: usize,
        explicit: bool,
    ) -> Result<bool, Error> {
        let mut st = self.state(name)?;
        let (kept, read) = (kept as u64, read as u64);
        let base = st.base.max(kept);
        let now = now_ms();
        let confirmed = explicit
            || (read > 0
                && st.pending_short == Some(read)
                && now.saturating_sub(st.pending_ms) >= self.confirm_after_ms());
        // (a few gone of a short list - one of two contacts deleted - is
        // no glitch's mark: taken; none never is)
        let few = read > 0 && base - read.min(base) <= FEW_GONE;
        if confirmed || base == 0 || read * 2 > base || few {
            // (confirmed, or grown: measured against this from now on;
            // shorter by less than half: against the old length still)
            st.base = if confirmed || read >= base {
                read
            } else {
                base
            };
            st.pending_short = None;
            self.set_state(name, &st)?;
            return Ok(true);
        }
        if st.pending_short != Some(read) {
            log::info!("cache: a list read far shorter than kept: kept until a later read agrees");
            st.pending_short = Some(read);
            st.pending_ms = now;
            self.set_state(name, &st)?;
        }
        Ok(false)
    }

    /// A list read whole or brought up to date: when, and the phone's
    /// count (and Google Messages' counts) - what [`Device::accept_whole`]
    /// keeps (the confirmed length, a read waiting) and the listings stay.
    pub fn mark_synced(&self, name: &str, count: u64, counts: Option<Counts>) -> Result<(), Error> {
        let mut st = self.state(name)?;
        st.synced_ms = now_ms();
        st.complete = true;
        st.count = count;
        st.counts = counts;
        self.set_state(name, &st)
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

    /// Conversation rows, each in one of [`THREAD_BUCKETS`] manifest
    /// groups (by id): reading or writing one checks its bucket, not the
    /// whole table - a first sync of thousands of conversations stays
    /// linear (review cache-030, C11).
    pub fn put_threads(&self, list: &[CachedThread]) -> Result<(), Error> {
        self.with(|s| {
            s.put_all(
                Tbl::Thread,
                list.iter()
                    .map(|t| (t.thread.id.to_string(), Some(thread_bucket(t.thread.id)), t)),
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

    /// The contacts replaced by a whole read (their order kept) - unless
    /// the read is far shorter than what is kept and not confirmed yet
    /// ([`Device::accept_whole`]). True: replaced.
    pub fn replace_contacts(&self, list: &[Contact], explicit: bool) -> Result<bool, Error> {
        let kept = self.with(|s| s.count(Tbl::Contact))? as usize;
        if !self.accept_whole(source::CONTACTS, kept, list.len(), explicit)? {
            return Ok(false);
        }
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
        self.mark_synced(source::CONTACTS, list.len() as u64, None)?;
        Ok(true)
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

    /// Rows of a list kept by key deleted (those past its cap).
    pub(crate) fn delete_rows(
        &self,
        tbl: Tbl,
        naturals: impl IntoIterator<Item = String>,
    ) -> Result<(), Error> {
        let n: Vec<String> = naturals.into_iter().collect();
        self.with(|s| s.delete_all(tbl, n).map(|_| ()))
    }

    /// A list kept whole by key replaced by a whole read (the call log
    /// read through the shell) - through the same guard as every whole
    /// read ([`Device::accept_whole`]: review cache-030, D12). True:
    /// replaced; false: far shorter than kept and not confirmed, kept as
    /// it was.
    pub fn replace_whole<T: Serialize>(
        &self,
        tbl: Tbl,
        name: &str,
        rows: &[(String, T)],
        explicit: bool,
    ) -> Result<bool, Error> {
        let kept = self.with(|s| s.count(tbl))? as usize;
        if !self.accept_whole(name, kept, rows.len(), explicit)? {
            return Ok(false);
        }
        self.replace_rows(tbl, rows)?;
        self.mark_synced(name, rows.len() as u64, None)?;
        Ok(true)
    }

    pub(crate) fn replace_rows<T: Serialize>(
        &self,
        tbl: Tbl,
        rows: &[(String, T)],
    ) -> Result<(), Error> {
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

    /// A read of Google Messages' database kept, instead of the last -
    /// unless far shorter than the last and not confirmed. `explicit`:
    /// the user's own Read Google Messages (taken as it is - review
    /// cache-030, D1). True: kept.
    pub fn put_bugle(&self, b: &Bugle, explicit: bool) -> Result<bool, Error> {
        let kept = self.with(|s| s.count(Tbl::BugleThread))? as usize;
        if !self.accept_whole(source::BUGLE, kept, b.threads.len(), explicit)? {
            return Ok(false);
        }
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
        self.mark_synced(
            source::BUGLE,
            b.threads.len() as u64,
            Some(b.counts.clone()),
        )?;
        Ok(true)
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
        self.slot
            .store
            .lock()
            .unwrap()
            .as_ref()
            .map(|o| f(o.store.raw()))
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
