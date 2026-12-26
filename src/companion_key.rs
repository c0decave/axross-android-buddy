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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use buddy_companion::secure::BuddyKey;

use crate::jobs::Jobs;

static KEY: OnceLock<Arc<BuddyKey>> = OnceLock::new();
static LOADING: AtomicBool = AtomicBool::new(false);

/// The key, once it was loaded.
pub fn get() -> Option<Arc<BuddyKey>> {
    KEY.get().cloned()
}

/// Starts loading it, once.
pub fn ensure(jobs: &Jobs) {
    if KEY.get().is_some() || LOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    jobs.spawn("companion-key", |_| {
        match load_or_create() {
            Some(k) => {
                let _ = KEY.set(k);
            }
            None => {
                log::warn!("companion: this program's key could not be read or made");
                // (tried again later, not in a loop: the next frame that needs it)
                LOADING.store(false, Ordering::SeqCst);
            }
        }
    });
}

fn path() -> std::path::PathBuf {
    crate::settings::path().with_file_name("companion-key.pk8")
}

// gui-worker: the companion-key job
fn load_or_create() -> Option<Arc<BuddyKey>> {
    let p = path();
    let read = crate::settings::read_regular(&p, 4096)
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|t| buddy_companion::secure::unhex(t.trim()))
        .and_then(|b| BuddyKey::from_pkcs8(&b));
    if let Some(k) = read {
        return Some(Arc::new(k));
    }
    let k = BuddyKey::generate();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&p).ok()?;
    use std::io::Write;
    f.write_all(buddy_companion::secure::hex(k.to_pkcs8()).as_bytes())
        .ok()?;
    Some(Arc::new(k))
}
