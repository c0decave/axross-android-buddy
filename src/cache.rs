//! The local cache's place in the program (docs/CACHE.md,
//! crates/buddy-cache): its folder beside the outboxes, the system's
//! keyring, a phone's id, and the Settings page's jobs (list, clear,
//! forget). Every call here blocks: workers only.

use std::path::PathBuf;

use buddy_cache::{Cache, Cached, Label};
use buddy_device::Device;

use crate::jobs::{Event, Jobs};

/// `<data>/axross-android-buddy/cache` (`BUDDY_STATE_DIR` for `<data>`,
/// as the outboxes).
pub fn root() -> PathBuf {
    std::env::var_os("BUDDY_STATE_DIR")
        .map(PathBuf::from)
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(crate::settings::fallback_dir)
        .join("axross-android-buddy")
        .join("cache")
}

/// The cache with this system's keyring (main: the program).
pub fn system() -> Cache {
    Cache::new(root(), buddy_cache::keyring::system()) // gui-ok: makes the backend's handle, calls nothing
}

/// No cache: the window a test builds (it sets a keyring of its own when
/// it tests the cache - never the user's).
pub fn none() -> Cache {
    Cache::disabled(root(), "no keyring was set up for this window")
}

/// What blocks the cache now: the switch, then privacy mode. The App
/// gives it to the cache on every frame (`Cache::block`), which enforces it
/// on every read, write and keyring call - whatever tab is shown.
pub fn block_of(setting: bool, privacy: bool) -> Option<buddy_cache::Block> {
    if !setting {
        Some(buddy_cache::Block::Off)
    } else if privacy {
        Some(buddy_cache::Block::Privacy)
    } else {
        None
    }
}

/// Why the cache is not used for a phone now, if it is not.
pub fn why_off(setting: bool, privacy: bool) -> Option<String> {
    block_of(setting, privacy).map(|b| b.text().to_owned())
}

/// Why a phone's cache could not be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenFailed {
    /// The keyring (missing, locked): asked again only on the user's
    /// Reload.
    Keyring(String),
    /// Another window has the phone's file open: tried again shortly.
    Busy(String),
    Other(String),
}

impl std::fmt::Display for OpenFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenFailed::Keyring(s) | OpenFailed::Busy(s) | OpenFailed::Other(s) => f.write_str(s),
        }
    }
}

/// The phone's own serial and android_id: who it is, whatever the ADB
/// serial (over Wi-Fi an address). The outbox and the cache are keyed by
/// them.
// gui-worker: the Messages worker and the call log's job
pub fn phone_ids(dev: &Device) -> Result<(String, String), String> {
    let id = dev
        .text(
            &buddy_device::Cmd::new("settings")
                .lit("get")
                .lit("secure")
                .lit("android_id"),
        )
        .map_err(|e| format!("the phone's identity can't be read: {e}"))?;
    let id = id.trim();
    if id.is_empty() || id == "null" || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err("the phone's identity (android_id) can't be read".into());
    }
    let serialno = dev
        .text(&buddy_device::Cmd::new("getprop").lit("ro.serialno"))
        .map_err(|e| format!("the phone's identity can't be read: {e}"))?;
    let serialno: String = serialno
        .trim()
        .chars()
        .filter(|c| c.is_ascii_graphic())
        .take(64)
        .collect();
    Ok((serialno, id.to_owned()))
}

/// The phone's cache, opened (made with a new key when it has none).
/// `fresh`: the phone connected anew (a worker's first open) - one
/// forgotten earlier this run is allowed again.
// gui-worker: the call log's job
pub fn open_for(
    cache: &Cache,
    dev: &Device,
    fresh: bool,
) -> Result<buddy_cache::Device, OpenFailed> {
    let (id, label) = ids_for(cache, dev)?;
    open_id(cache, &id, &label, fresh)
}

/// The phone's id in the cache and its label, read from the phone
/// (nothing read while the cache is blocked).
// gui-worker: the Messages worker and the call log's job
pub fn ids_for(cache: &Cache, dev: &Device) -> Result<(String, Label), OpenFailed> {
    if let Some(b) = cache.blocked() {
        return Err(OpenFailed::Other(b.text().into()));
    }
    // (a placeholder serial is told apart by the android_id)
    let (serialno, android_id) = phone_ids(dev).map_err(OpenFailed::Other)?;
    let model = dev
        .text(&buddy_device::Cmd::new("getprop").lit("ro.product.model"))
        .map(|m| buddy_adb::text::clean_line(m.trim(), 64))
        .unwrap_or_default();
    let id = buddy_cache::device_id(&serialno, &android_id);
    Ok((id, Label { model, serialno }))
}

/// A phone's cache opened by its id (the phone asked nothing).
// gui-worker: the Messages worker and the call log's job
pub fn open_id(
    cache: &Cache,
    id: &str,
    label: &Label,
    fresh: bool,
) -> Result<buddy_cache::Device, OpenFailed> {
    if fresh {
        cache.unforget(id);
    }
    cache.open(id, label).map_err(|e| match e {
        buddy_cache::Off::Keyring(k) => OpenFailed::Keyring(k.to_string()),
        buddy_cache::Off::Busy(s) => OpenFailed::Busy(s),
        e => OpenFailed::Other(e.to_string()),
    })
}

/// What the Settings page's cache jobs answer.
#[derive(Clone, Debug)]
pub enum CacheEvent {
    /// The phones with a cache (their labels decrypted where the keyring
    /// gave the key).
    List(Vec<Cached>),
    /// A clear or forget finished: what to say.
    Cleared(Result<String, String>),
}

/// The phones with a cache, listed on a worker; `labels`: whether their
/// labels may be read (decided on the GUI thread from the settings it
/// shows: never in privacy mode or with the cache off - review cache-030,
/// C2; the cache checks its block per phone too).
pub fn list(jobs: &Jobs, cache: &Cache, labels: bool) {
    let cache = cache.clone();
    jobs.spawn("cache-list", move |jobs| {
        let l = cache.list_with(labels);
        jobs.send(Event::Cache(CacheEvent::List(l)), None);
    });
}

/// What a clear does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clear {
    /// Every phone's cache (filled again at the next sync while it is on).
    All,
    /// Every phone's, and the switch turned off (the caller turns it off).
    AllAndOff,
    /// One phone's, forgotten: not made again this run, even while it
    /// stays connected.
    Forget(String),
}

/// A clear on a worker: the keys out of the keyring, the files deleted.
pub fn clear(jobs: &Jobs, cache: &Cache, what: Clear) {
    let cache = cache.clone();
    jobs.spawn("cache-clear", move |jobs| {
        let r = match &what {
            Clear::Forget(id) => cache.forget(id).map(|()| {
                "The phone's cache and its key were deleted; it is not kept again until it connects anew.".to_owned()
            }),
            Clear::All | Clear::AllAndOff => match cache.clear_all() {
                (n, e) if e.is_empty() => Ok(if what == Clear::All {
                    format!(
                        "Every phone's cache was deleted ({n}), and their keys. While the cache is on, it is filled again at the next sync."
                    )
                } else {
                    format!("Every phone's cache was deleted ({n}), and their keys; the cache is off.")
                }),
                (n, e) => Err(format!("{n} deleted; {}", e.join("; "))),
            },
        };
        jobs.send(Event::Cache(CacheEvent::Cleared(r)), None);
        let l = cache.list();
        jobs.send(Event::Cache(CacheEvent::List(l)), None);
    });
}

/// A forgotten Wi-Fi phone's cache, by its cache id only - never by a
/// serial (two phones with one placeholder serial: review cache-030, L5).
pub fn forget(jobs: &Jobs, cache: &Cache, id: String) {
    clear(jobs, cache, Clear::Forget(id));
}

/// A moment (ms since 1970) as the computer's local time, "2026-12-09
/// 14:02" (the cache strip's "last synced").
pub fn clock_text(ms: u64) -> String {
    let utc = i64::try_from(ms / 1000).unwrap_or(0);
    crate::ui::filelist::when(utc + crate::localtime::offset(utc))
}
