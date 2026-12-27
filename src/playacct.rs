//! The Google account Fetch APK uses, and what buddy remembers of the
//! store: the AAS token and the address (system keyring only; without a
//! usable keyring, memory until buddy ends - and the page says so), the
//! terms box, and the signer of each package fetched before.
//!
//! The password is never asked for or stored. The token is never logged,
//! never shown after it was typed, never on a command line: the types
//! here have no `Debug` that prints it.

use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs::File as LockFile;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use buddy_cache::keyring::{KeyError, Keyring};
use serde::{Deserialize, Serialize};

use crate::apkeep;
use crate::secret::Secret;

const TOKEN_ENTRY: &str = "play-aas-token";
const EMAIL_ENTRY: &str = "play-email";

/// A package name as Google Play knows it.
pub fn check_package(s: &str) -> Result<String, String> {
    let s = s.trim();
    let ok = s.len() <= 200
        && s.split('.').count() >= 2
        && s.split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        && s.starts_with(|c: char| c.is_ascii_alphabetic());
    if ok {
        Ok(s.to_owned())
    } else {
        Err("a package name looks like com.example.app".into())
    }
}

/// A package name, or the `id=` of a Play link.
pub fn parse_target(line: &str) -> Result<String, String> {
    let t = line.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        let rest = t.split_once("://").map(|x| x.1).unwrap_or("");
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if host != "play.google.com" {
            return Err("only play.google.com links are understood".into());
        }
        let query = rest.split_once('?').map(|x| x.1).unwrap_or("");
        let id = query
            .split(['&', '#'])
            .find_map(|kv| kv.strip_prefix("id="))
            .ok_or("the link has no id=")?;
        return check_package(id);
    }
    check_package(t)
}

pub fn check_email(s: &str) -> Result<String, String> {
    let s = s.trim();
    let ok = s.len() <= 320
        && s.matches('@').count() == 1
        && !s.contains(|c: char| c.is_whitespace() || "<>\"'\\,;".contains(c))
        && s.split_once('@').is_some_and(|(l, d)| {
            !l.is_empty()
                && l.len() <= 64
                && d.contains('.')
                && !d.starts_with('.')
                && !d.ends_with('.')
        });
    if ok {
        Ok(s.to_owned())
    } else {
        Err("that is not an e-mail address".into())
    }
}

/// What a pasted token is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// `aas_et/...`: kept as it is.
    Aas,
    /// `oauth2_4/...`: the one-time cookie, traded once for an AAS token.
    Cookie,
}

pub fn token_kind(s: &str) -> Result<TokenKind, String> {
    let s = s.trim();
    if s.starts_with("ya29.") {
        return Err("a token that starts with ya29. (from a token dispenser) is not accepted: use the oauth_token cookie of your own account, or its AAS token".into());
    }
    if apkeep::is_aas_token(s) {
        Ok(TokenKind::Aas)
    } else if apkeep::is_oauth_token(s) {
        Ok(TokenKind::Cookie)
    } else {
        Err("an AAS token starts with aas_et/, the oauth_token cookie with oauth2_4/".into())
    }
}

/// The account in use.
pub struct Held {
    pub email: String,
    pub token: Secret,
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Held(<hidden>)")
    }
}

/// Where the token is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Where {
    Keyring(&'static str),
    /// Memory only, until buddy ends: why not the keyring.
    Session(String),
}

/// A keyring's answer that is not "fine".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountError(pub String);

/// The account store.
pub struct Accounts {
    keyring: Arc<dyn Keyring>,
    session: Mutex<Option<(String, String)>>,
}

impl Accounts {
    pub fn new(keyring: Arc<dyn Keyring>) -> Accounts {
        Accounts {
            keyring,
            session: Mutex::new(None),
        }
    }

    /// Keeps the account: in the keyring, else in memory.
    // gui-worker: the keyring blocks
    pub fn sign_in(&self, email: &str, aas: &str) -> Result<Where, String> {
        let email = check_email(email)?;
        if token_kind(aas)? != TokenKind::Aas {
            return Err("that is not an AAS token".into());
        }
        let stored = self
            .keyring
            .set_key(
                TOKEN_ENTRY,
                "axross-android-buddy: Google Play token",
                aas.trim().as_bytes(),
            )
            .and_then(|()| {
                self.keyring.set_key(
                    EMAIL_ENTRY,
                    "axross-android-buddy: Google Play account",
                    email.as_bytes(),
                )
            });
        match stored {
            Ok(()) => {
                *self.session.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Ok(Where::Keyring(self.keyring.name()))
            }
            Err(e) => {
                // (a half-written pair is not left behind)
                let _ = self.keyring.delete_key(TOKEN_ENTRY);
                let _ = self.keyring.delete_key(EMAIL_ENTRY);
                *self.session.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((email, aas.trim().to_owned()));
                Ok(Where::Session(e.to_string()))
            }
        }
    }

    /// The account, if one is signed in.
    // gui-worker: the keyring blocks
    pub fn held(&self) -> Result<Option<Held>, AccountError> {
        if let Some((e, t)) = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(Some(Held {
                email: e,
                token: Secret::new(t),
            }));
        }
        let get = |name: &str| -> Result<Option<String>, KeyError> {
            Ok(self
                .keyring
                .get_key(name)?
                .and_then(|b| String::from_utf8(b).ok()))
        };
        let (t, e) = match (get(TOKEN_ENTRY), get(EMAIL_ENTRY)) {
            (Ok(t), Ok(e)) => (t, e),
            (Err(KeyError::Unavailable(_)), _) | (_, Err(KeyError::Unavailable(_))) => {
                return Ok(None);
            }
            (Err(e), _) | (_, Err(e)) => return Err(AccountError(e.to_string())),
        };
        match (t, e) {
            (Some(t), Some(e)) if apkeep::is_aas_token(&t) && check_email(&e).is_ok() => {
                Ok(Some(Held {
                    email: e,
                    token: Secret::new(t),
                }))
            }
            _ => Ok(None),
        }
    }

    /// The token is held in memory only (no usable keyring).
    // gui-worker: a lock
    pub fn in_memory_only(&self) -> bool {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub fn keyring_name(&self) -> &'static str {
        self.keyring.name()
    }

    /// Deletes the token and the address.
    // gui-worker: the keyring blocks
    pub fn sign_out(&self) -> Result<(), String> {
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let a = self.keyring.delete_key(TOKEN_ENTRY);
        let b = self.keyring.delete_key(EMAIL_ENTRY);
        match (a, b) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(e), _) | (_, Err(e)) => Err(e.to_string()),
        }
    }
}

/// An address with its middle hidden (the page shows who is signed in
/// without the whole address).
pub fn mask_email(e: &str) -> String {
    match e.split_once('@') {
        Some((l, d)) => {
            let first: String = l.chars().take(1).collect();
            format!("{first}***@{d}")
        }
        None => "***".into(),
    }
}

// ------------------------------------------------------------- remembered

/// Shown to the user, and what the terms box is about.
pub const TERMS: &str = "Downloading apps this way breaks the terms of service of Google Play. Google may suspend or lock the account you use, including everything bought or stored with it (mail, photos, purchases). Use a separate account created only for this, with no payment method and no important data, never your main account. Buddy never stores your password; it keeps a Google token in your system keyring. Only free apps, or apps this account already owns, are downloaded, and buddy never removes copy protection. You are responsible for what you download and how you use it.";

/// One pinned signer and when the user decided it (nanoseconds since
/// 1970; the larger number is the newer decision).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PinRepr")]
struct Pin {
    sha256: String,
    at: u64,
}

/// (a file of the first 0.4.1 builds kept only the fingerprint)
#[derive(Deserialize)]
#[serde(untagged)]
enum PinRepr {
    Plain(String),
    Full { sha256: String, at: u64 },
}

impl From<PinRepr> for Pin {
    fn from(r: PinRepr) -> Pin {
        match r {
            PinRepr::Plain(sha256) => Pin { sha256, at: 0 },
            PinRepr::Full { sha256, at } => Pin { sha256, at },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    /// The tool version whose terms were accepted, and when.
    #[serde(default)]
    terms_for: String,
    #[serde(default)]
    terms_at: u64,
    /// package -> the signer's SHA-256 (hex) and the decision time.
    #[serde(default)]
    signers: BTreeMap<String, Pin>,
    /// package -> when its pin was forgotten (a pin older than this must
    /// not come back from a window that did not know).
    #[serde(default)]
    forgotten: BTreeMap<String, u64>,
    /// `ACCOUNT:package` -> when Google Play handed the app to the account
    /// (it is in that account's library from then on).
    #[serde(default)]
    library: BTreeMap<String, u64>,
}

impl Stored {
    /// When this file last decided about `package`.
    fn known_at(&self, package: &str) -> u64 {
        let p = self.signers.get(package).map_or(0, |p| p.at);
        let f = self.forgotten.get(package).copied().unwrap_or(0);
        p.max(f)
    }
}

/// Why the state file could not be used or changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateError {
    /// The file does not read: nothing is trusted, nothing is changed.
    Damaged(String),
    /// Another window decided about this app after this one looked.
    Changed(String),
    /// The file could not be written.
    Write(String),
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateError::Damaged(s) | StateError::Changed(s) | StateError::Write(s) => {
                f.write_str(s)
            }
        }
    }
}

/// A tag of the account for the state file (never the address itself).
pub fn account_tag(email: &str) -> String {
    let d = ring::digest::digest(
        &ring::digest::SHA256,
        format!("buddy-play-account:{}", email.trim().to_lowercase()).as_bytes(),
    );
    d.as_ref()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// The state file: terms accepted for a tool version, signers per package.
///
/// Every change is made on what is in the file at that moment (under a
/// lock), never on what this window saw when it started: an older window
/// cannot overwrite a newer pin or bring a forgotten one back.
#[derive(Clone, Debug)]
pub struct State {
    pub path: PathBuf,
    stored: Stored,
    /// The file is there and does not read: nothing is trusted and nothing
    /// is fetched until the user resets it (a copy of it is kept).
    pub damaged: Option<String>,
}

/// An advisory lock on `<state>.lock`, held while the file is changed.
struct FileLock {
    #[cfg(unix)]
    _f: LockFile,
    #[cfg(not(unix))]
    path: PathBuf,
}

impl FileLock {
    // gui-worker: a lock file
    fn take(state: &Path) -> Result<FileLock, StateError> {
        let lock = state.with_extension("lock");
        if let Some(d) = lock.parent() {
            std::fs::create_dir_all(d)
                .map_err(|e| StateError::Write(format!("{}: {e}", d.display())))?;
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::OpenOptionsExt;
            let f = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .mode(0o600)
                .open(&lock)
                .map_err(|e| StateError::Write(format!("{}: {e}", lock.display())))?;
            // SAFETY: flock on a descriptor this function owns
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(StateError::Write(format!(
                    "{}: {}",
                    lock.display(),
                    std::io::Error::last_os_error()
                )));
            }
            Ok(FileLock { _f: f })
        }
        #[cfg(not(unix))]
        {
            // (a lock file that is made new, with a way out of a stale one)
            for _ in 0..200 {
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&lock)
                {
                    Ok(_) => return Ok(FileLock { path: lock }),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        let old = std::fs::metadata(&lock)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.elapsed().ok())
                            .is_some_and(|a| a > std::time::Duration::from_secs(30));
                        if old {
                            let _ = std::fs::remove_file(&lock);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    Err(e) => return Err(StateError::Write(format!("{}: {e}", lock.display()))),
                }
            }
            Err(StateError::Write(format!(
                "{} stays locked",
                lock.display()
            )))
        }
    }
}

#[cfg(not(unix))]
impl Drop for FileLock {
    // gui-worker: removes the lock file
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The file as it is now: empty when there is none, an error when it is
/// there and does not read.
// gui-worker: reads a file
fn read_disk(path: &Path) -> Result<Stored, StateError> {
    match std::fs::read(path) {
        Ok(b) if b.len() <= 1 << 20 => serde_json::from_slice::<Stored>(&b)
            .map_err(|e| StateError::Damaged(format!("{} does not read ({e})", path.display()))),
        Ok(_) => Err(StateError::Damaged(format!(
            "{} is too large to be right",
            path.display()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Stored::default()),
        Err(e) => Err(StateError::Damaged(format!("{}: {e}", path.display()))),
    }
}

/// The first `<name>.damaged-N` that is free (or holds these very bytes).
// gui-worker: files
fn damaged_copy_path(path: &Path, bytes: &[u8]) -> Option<PathBuf> {
    let base = path.file_name()?.to_string_lossy().into_owned();
    for n in 1..100 {
        let p = path.with_file_name(format!("{base}.damaged-{n}"));
        match std::fs::read(&p) {
            Ok(old) if old == bytes => return Some(p),
            Ok(_) => {}
            Err(_) => return Some(p),
        }
    }
    None
}

impl State {
    /// Reads the file. A file that does not read is **kept where it is**
    /// (and copied once to `<file>.damaged-N`): every load says so until
    /// [`State::reset_damaged`] moves it away on the user's word.
    // gui-worker: reads a file
    pub fn load(path: &Path) -> State {
        let mut st = State {
            path: path.to_owned(),
            stored: Stored::default(),
            damaged: None,
        };
        match read_disk(path) {
            Ok(s) => st.stored = s,
            Err(StateError::Damaged(why)) => {
                let kept = std::fs::read(path)
                    .ok()
                    .filter(|b| b.len() <= 1 << 20)
                    .and_then(|b| {
                        let to = damaged_copy_path(path, &b)?;
                        if !to.exists() {
                            std::fs::write(&to, &b).ok()?;
                        }
                        Some(to)
                    });
                st.damaged = Some(match kept {
                    Some(c) => format!("{why}; a copy is kept at {}", c.display()),
                    None => why,
                });
            }
            Err(_) => {}
        }
        st
    }

    /// Takes in what is in the file now (a long job calls this before each
    /// package, so a pin another window made is seen).
    // gui-worker: reads a file
    pub fn refresh(&mut self) {
        let fresh = State::load(&self.path);
        self.stored = fresh.stored;
        self.damaged = fresh.damaged;
    }

    /// The user's decision to start over with a file that does not read:
    /// it moves to `<file>.damaged-N` (nothing is deleted) and every signer
    /// is forgotten, so each app asks for its signer again.
    // gui-worker: files
    pub fn reset_damaged(path: &Path) -> Result<PathBuf, StateError> {
        let _lock = FileLock::take(path)?;
        match read_disk(path) {
            Ok(_) => Err(StateError::Changed(
                "the state file reads fine now: nothing was reset".into(),
            )),
            Err(StateError::Damaged(_)) => {
                let bytes = std::fs::read(path).unwrap_or_default();
                let to = damaged_copy_path(path, &bytes)
                    .ok_or_else(|| StateError::Write("too many damaged copies".into()))?;
                std::fs::rename(path, &to)
                    .map_err(|e| StateError::Write(format!("{}: {e}", path.display())))?;
                Ok(to)
            }
            Err(e) => Err(e),
        }
    }

    /// Changes the file as it is now: lock, read, `f`, write, remember.
    // gui-worker: writes a file
    fn change<T>(
        &mut self,
        f: impl FnOnce(&mut Stored, &Stored) -> Result<T, StateError>,
    ) -> Result<T, StateError> {
        if let Some(d) = &self.damaged {
            return Err(StateError::Damaged(d.clone()));
        }
        let _lock = FileLock::take(&self.path)?;
        let mut disk = read_disk(&self.path)?;
        let r = f(&mut disk, &self.stored)?;
        write_atomic(&self.path, &disk)?;
        self.stored = disk;
        Ok(r)
    }

    /// The terms were accepted for this tool version.
    pub fn terms_accepted(&self, tool_version: &str) -> bool {
        self.stored.terms_for == tool_version
    }

    // gui-worker: writes a file
    pub fn accept_terms(&mut self, tool_version: &str) -> Result<(), StateError> {
        self.change(|disk, _| {
            disk.terms_for = tool_version.to_owned();
            disk.terms_at = now_ns().max(disk.terms_at + 1);
            Ok(())
        })
    }

    pub fn signer(&self, package: &str) -> Option<&str> {
        self.stored.signers.get(package).map(|p| p.sha256.as_str())
    }

    /// Pins the signer the user accepted. Refused when another window
    /// decided about this package after this one looked (a newer pin, or a
    /// pin forgotten) and it is not the same signer.
    // gui-worker: writes a file
    pub fn pin_signer(&mut self, package: &str, sha256: &str) -> Result<(), StateError> {
        self.change(|disk, seen| {
            let on_disk = disk.signers.get(package).map(|p| p.sha256.as_str());
            let newer = disk.known_at(package) > seen.known_at(package)
                || (on_disk.is_some() && !seen.signers.contains_key(package));
            if newer && on_disk != Some(sha256) {
                return Err(StateError::Changed(format!(
                    "another window of buddy changed the pinned signer of {package} meanwhile; nothing was overwritten"
                )));
            }
            if on_disk == Some(sha256) {
                return Ok(());
            }
            let at = now_ns().max(disk.known_at(package) + 1);
            disk.forgotten.remove(package);
            disk.signers.insert(
                package.to_owned(),
                Pin {
                    sha256: sha256.to_owned(),
                    at,
                },
            );
            Ok(())
        })
    }

    /// Forgets a package's pinned signer (the next fetch asks again).
    // gui-worker: writes a file
    pub fn forget_signer(&mut self, package: &str) -> Result<bool, StateError> {
        self.change(|disk, _| {
            let had = disk.signers.remove(package).is_some();
            if had {
                let at = now_ns().max(disk.known_at(package) + 1);
                disk.forgotten.insert(package.to_owned(), at);
            }
            Ok(had)
        })
    }

    pub fn pinned_count(&self) -> usize {
        self.stored.signers.len()
    }

    /// Google Play handed this app to the account before: it is in the
    /// library already, so no question is asked.
    pub fn in_library(&self, account: &str, package: &str) -> bool {
        self.stored
            .library
            .contains_key(&format!("{}:{package}", account_tag(account)))
    }

    // gui-worker: writes a file
    pub fn note_library(&mut self, account: &str, package: &str) -> Result<(), StateError> {
        let key = format!("{}:{package}", account_tag(account));
        self.change(|disk, _| {
            disk.library.entry(key).or_insert_with(now_ns);
            Ok(())
        })
    }
}

/// Writes the file through a private, uniquely named temporary file.
// gui-worker: writes a file
fn write_atomic(path: &Path, st: &Stored) -> Result<(), StateError> {
    use std::io::Write;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let werr = |e: std::io::Error| StateError::Write(format!("{}: {e}", path.display()));
    let bytes = serde_json::to_vec_pretty(st).map_err(|e| StateError::Write(e.to_string()))?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(werr)?;
    }
    let part = path.with_extension(format!(
        "part-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let r = o
        .open(&part)
        .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&part, path));
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(werr(e));
    }
    #[cfg(unix)]
    if let Some(d) = path.parent()
        && let Ok(d) = std::fs::File::open(d)
    {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(parse_target("com.example.app").unwrap(), "com.example.app");
        assert_eq!(
            parse_target("https://play.google.com/store/apps/details?id=org.x.y&hl=de").unwrap(),
            "org.x.y"
        );
        assert!(parse_target("https://evil.example/?id=org.x.y").is_err());
        assert!(parse_target("com").is_err());
        assert!(parse_target("com.example/../x").is_err());
        assert!(parse_target("-e.x").is_err());
    }

    #[test]
    fn tokens() {
        assert_eq!(
            token_kind("aas_et/AAAAAAAAAAAAAAAAAAAA").unwrap(),
            TokenKind::Aas
        );
        assert_eq!(
            token_kind("oauth2_4/AAAAAAAAAAAAAAAAAAAA").unwrap(),
            TokenKind::Cookie
        );
        assert!(token_kind("ya29.AAAAAAAAAAAAAAAAAAAAAA").is_err());
        assert!(token_kind("hunter2").is_err());
    }

    #[test]
    fn email() {
        assert!(check_email("a@b.example").is_ok());
        assert!(check_email("a b@c.example").is_err());
        assert!(check_email("a@b").is_err());
        assert_eq!(mask_email("alice@x.example"), "a***@x.example");
    }
}
