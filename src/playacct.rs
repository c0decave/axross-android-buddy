//! The Google account Fetch APK uses, and what buddy remembers of the
//! store: the AAS token and the address (system keyring only; without a
//! usable keyring, memory until buddy ends - and the page says so), the
//! terms box, and the signer of each package fetched before.
//!
//! The password is never asked for or stored. The token is never logged,
//! never shown after it was typed, never on a command line: the types
//! here have no `Debug` that prints it.

use std::collections::BTreeMap;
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Stored {
    /// The tool version whose terms were accepted.
    #[serde(default)]
    terms_for: String,
    /// package -> the signer's SHA-256 (hex).
    #[serde(default)]
    signers: BTreeMap<String, String>,
}

/// The state file: terms accepted for a tool version, signers per package.
#[derive(Clone, Debug)]
pub struct State {
    pub path: PathBuf,
    stored: Stored,
    /// The file is there and does not read: nothing is trusted and nothing
    /// is fetched until it is repaired (a copy is kept).
    pub damaged: Option<String>,
}

impl State {
    // gui-worker: reads a file
    pub fn load(path: &Path) -> State {
        let mut st = State {
            path: path.to_owned(),
            stored: Stored::default(),
            damaged: None,
        };
        match std::fs::read(path) {
            Ok(b) if b.len() <= 1 << 20 => match serde_json::from_slice::<Stored>(&b) {
                Ok(s) => st.stored = s,
                Err(e) => {
                    let aside = path.with_extension("damaged");
                    let _ = std::fs::rename(path, &aside);
                    st.damaged = Some(format!(
                        "{} does not read ({e}); it was moved to {}",
                        path.display(),
                        aside.display()
                    ));
                }
            },
            Ok(_) => st.damaged = Some(format!("{} is too large to be right", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => st.damaged = Some(format!("{}: {e}", path.display())),
        }
        st
    }

    // gui-worker: writes a file
    fn save(&self) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&self.stored).map_err(|e| e.to_string())?;
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let part = self.path.with_extension("part");
        let _ = std::fs::remove_file(&part);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        use std::io::Write;
        o.open(&part)
            .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()))
            .and_then(|()| std::fs::rename(&part, &self.path))
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// The terms were accepted for this tool version.
    pub fn terms_accepted(&self, tool_version: &str) -> bool {
        self.stored.terms_for == tool_version
    }

    // gui-worker: writes a file
    pub fn accept_terms(&mut self, tool_version: &str) -> Result<(), String> {
        if self.damaged.is_some() {
            return Err("the state file is damaged".into());
        }
        self.stored.terms_for = tool_version.to_owned();
        self.save()
    }

    pub fn signer(&self, package: &str) -> Option<&str> {
        self.stored.signers.get(package).map(String::as_str)
    }

    // gui-worker: writes a file
    pub fn pin_signer(&mut self, package: &str, sha256: &str) -> Result<(), String> {
        if self.damaged.is_some() {
            return Err("the state file is damaged".into());
        }
        self.stored
            .signers
            .insert(package.to_owned(), sha256.to_owned());
        self.save()
    }

    /// Forgets a package's pinned signer (the next fetch asks again).
    // gui-worker: writes a file
    pub fn forget_signer(&mut self, package: &str) -> Result<bool, String> {
        if self.damaged.is_some() {
            return Err("the state file is damaged".into());
        }
        let had = self.stored.signers.remove(package).is_some();
        if had {
            self.save()?;
        }
        Ok(had)
    }

    pub fn pinned_count(&self) -> usize {
        self.stored.signers.len()
    }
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
