//! The OS keyrings, behind one small trait: the Secret Service on Linux,
//! Credential Manager on Windows, the Keychain on macOS - and an in-memory
//! one for the tests. A keyring that is missing, locked or does not answer
//! in time is an error the cache turns into "off, because …": there is
//! never a key on disk.
//!
//! Every call blocks (D-Bus, an OS service): workers only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// The service name every entry carries.
pub const SERVICE: &str = "axross-android-buddy";

/// Why the keyring did not do it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// There is none, it is not reachable, or it did not answer in time.
    Unavailable(String),
    /// It is locked (or access was refused): unlock it and try again.
    Locked(String),
    /// Anything else it said.
    Failed(String),
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyError::Unavailable(s) => write!(f, "no keyring: {s}"),
            KeyError::Locked(s) => write!(f, "the keyring is locked: {s}"),
            KeyError::Failed(s) => write!(f, "the keyring failed: {s}"),
        }
    }
}

/// One keyring. `account` names the entry (`cache-<device id>`); the
/// secret is a few bytes (the key as hex text).
pub trait Keyring: Send + Sync {
    /// What it is, for the Settings page ("Secret Service", ...).
    fn name(&self) -> &'static str;
    /// The secret, or None when there is no such entry.
    fn get_key(&self, account: &str) -> Result<Option<Vec<u8>>, KeyError>;
    /// The secret stored (replacing an entry of the same account).
    fn set_key(&self, account: &str, label: &str, secret: &[u8]) -> Result<(), KeyError>;
    /// The entry deleted (none: fine).
    fn delete_key(&self, account: &str) -> Result<(), KeyError>;
    /// Every secret stored for `account` (a keyring that keeps more than
    /// one - the Secret Service's collections): the cache tries each
    /// against the file. Empty: none.
    fn get_keys(&self, account: &str) -> Result<Vec<Vec<u8>>, KeyError> {
        Ok(self.get_key(account)?.into_iter().collect())
    }
    /// What the user should know of how it keeps the key (macOS: the
    /// device-only attribute was refused), None: nothing.
    fn note(&self) -> Option<String> {
        None
    }
}

/// This system's keyring.
pub fn system() -> Arc<dyn Keyring> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux::SecretService)
    }
    #[cfg(windows)]
    {
        Arc::new(windows::CredentialManager)
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::Keychain)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        Arc::new(Missing("this system has no keyring buddy can use".into()))
    }
}

/// A keyring that is not there (the reason said).
pub struct Missing(pub String);

impl Keyring for Missing {
    fn name(&self) -> &'static str {
        "none"
    }
    fn get_key(&self, _: &str) -> Result<Option<Vec<u8>>, KeyError> {
        Err(KeyError::Unavailable(self.0.clone()))
    }
    fn set_key(&self, _: &str, _: &str, _: &[u8]) -> Result<(), KeyError> {
        Err(KeyError::Unavailable(self.0.clone()))
    }
    fn delete_key(&self, _: &str) -> Result<(), KeyError> {
        Err(KeyError::Unavailable(self.0.clone()))
    }
}

/// How the in-memory keyring behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Open,
    Locked,
    Gone,
}

/// The tests' keyring: entries in memory, and a switch to make it locked
/// or missing; it counts its calls.
#[derive(Default)]
pub struct Memory {
    entries: Mutex<HashMap<String, Vec<u8>>>,
    mode: Mutex<Option<Mode>>,
    calls: Mutex<Vec<String>>,
}

impl Memory {
    pub fn new() -> Arc<Memory> {
        Arc::new(Memory::default())
    }
    pub fn set_mode(&self, m: Mode) {
        *self.mode.lock().unwrap() = Some(m);
    }
    /// The entries' accounts.
    pub fn accounts(&self) -> Vec<String> {
        let mut v: Vec<String> = self.entries.lock().unwrap().keys().cloned().collect();
        v.sort();
        v
    }
    /// An entry dropped behind the cache's back (a keyring reset).
    pub fn lose(&self, account: &str) {
        self.entries.lock().unwrap().remove(account);
    }
    /// An entry replaced behind the cache's back.
    pub fn replace(&self, account: &str, secret: &[u8]) {
        self.entries
            .lock()
            .unwrap()
            .insert(account.to_owned(), secret.to_vec());
    }
    /// The calls made ("get cache-…", "set …", "delete …").
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    fn check(&self, what: &str, account: &str) -> Result<(), KeyError> {
        self.calls.lock().unwrap().push(format!("{what} {account}"));
        match self.mode.lock().unwrap().unwrap_or(Mode::Open) {
            Mode::Open => Ok(()),
            Mode::Locked => Err(KeyError::Locked("the test keyring is locked".into())),
            Mode::Gone => Err(KeyError::Unavailable("the test keyring is gone".into())),
        }
    }
}

impl Keyring for Memory {
    fn name(&self) -> &'static str {
        "test keyring"
    }
    fn get_key(&self, account: &str) -> Result<Option<Vec<u8>>, KeyError> {
        self.check("get", account)?;
        Ok(self.entries.lock().unwrap().get(account).cloned())
    }
    fn set_key(&self, account: &str, _label: &str, secret: &[u8]) -> Result<(), KeyError> {
        self.check("set", account)?;
        self.entries
            .lock()
            .unwrap()
            .insert(account.to_owned(), secret.to_vec());
        Ok(())
    }
    fn delete_key(&self, account: &str) -> Result<(), KeyError> {
        self.check("delete", account)?;
        self.entries.lock().unwrap().remove(account);
        Ok(())
    }
}

/// Runs `f` on a thread of its own and waits at most `limit`: a keyring
/// that hangs (a D-Bus service that never answers, a prompt nobody sees)
/// is "unavailable", never a worker stuck for good.
pub(crate) fn within<T: Send + 'static>(
    limit: std::time::Duration,
    what: &str,
    f: impl FnOnce() -> Result<T, KeyError> + Send + 'static,
) -> Result<T, KeyError> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("keyring".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| KeyError::Failed(format!("no thread for the keyring: {e}")))?;
    match rx.recv_timeout(limit) {
        Ok(r) => r,
        Err(_) => Err(KeyError::Unavailable(format!(
            "{what} did not answer within {} s",
            limit.as_secs()
        ))),
    }
}

/// The time a keyring call may take.
pub const LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hanging_keyring_is_unavailable() {
        let t = std::time::Instant::now();
        let r: Result<(), _> = within(std::time::Duration::from_millis(100), "the test", || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            Ok(())
        });
        assert!(matches!(r, Err(KeyError::Unavailable(_))), "{r:?}");
        assert!(t.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn the_memory_keyring_switches() {
        let m = Memory::new();
        m.set_key("a", "l", b"x").unwrap();
        assert_eq!(m.get_key("a").unwrap(), Some(b"x".to_vec()));
        m.set_mode(Mode::Locked);
        assert!(matches!(m.get_key("a"), Err(KeyError::Locked(_))));
        m.set_mode(Mode::Gone);
        assert!(matches!(m.get_key("a"), Err(KeyError::Unavailable(_))));
        m.set_mode(Mode::Open);
        m.delete_key("a").unwrap();
        assert_eq!(m.get_key("a").unwrap(), None);
    }
}
