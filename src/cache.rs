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

/// Why the cache is not used for a phone now, if it is not: the setting,
/// then privacy mode.
pub fn why_off(setting: bool, privacy: bool) -> Option<String> {
    if !setting {
        Some("the local cache is turned off (Settings → Privacy and messages)".into())
    } else if privacy {
        Some("privacy mode is on: nothing is read from or written to the cache".into())
    } else {
        None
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
// gui-worker: the Messages worker and the call log's job
pub fn open_for(cache: &Cache, dev: &Device) -> Result<buddy_cache::Device, String> {
    // (a placeholder serial is told apart by the android_id)
    let (serialno, android_id) = phone_ids(dev)?;
    let model = dev
        .text(&buddy_device::Cmd::new("getprop").lit("ro.product.model"))
        .map(|m| buddy_adb::text::clean_line(m.trim(), 64))
        .unwrap_or_default();
    let id = buddy_cache::device_id(&serialno, &android_id);
    cache
        .open(&id, &Label { model, serialno })
        .map_err(|e| e.to_string())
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

/// The phones with a cache, listed on a worker.
pub fn list(jobs: &Jobs, cache: &Cache) {
    let cache = cache.clone();
    jobs.spawn("cache-list", move |jobs| {
        let l = cache.list();
        jobs.send(Event::Cache(CacheEvent::List(l)), None);
    });
}

/// One phone's cache cleared (`id`), or every phone's (None).
pub fn clear(jobs: &Jobs, cache: &Cache, id: Option<String>) {
    let cache = cache.clone();
    jobs.spawn("cache-clear", move |jobs| {
        let r = match &id {
            Some(id) => cache
                .clear(id)
                .map(|()| "The phone's cache and its key were deleted.".to_owned()),
            None => match cache.clear_all() {
                (n, e) if e.is_empty() => Ok(format!(
                    "Every phone's cache was deleted ({n}), and their keys."
                )),
                (n, e) => Err(format!("{n} deleted; {}", e.join("; "))),
            },
        };
        jobs.send(Event::Cache(CacheEvent::Cleared(r)), None);
        let l = cache.list();
        jobs.send(Event::Cache(CacheEvent::List(l)), None);
    });
}

/// The caches of a phone forgotten by its own serial (Connect over Wi-Fi →
/// Forget).
pub fn forget_serial(jobs: &Jobs, cache: &Cache, serialno: String) {
    let cache = cache.clone();
    jobs.spawn("cache-forget", move |jobs| {
        let n = cache.forget_serial(&serialno);
        if n > 0 {
            jobs.send(
                Event::Cache(CacheEvent::Cleared(Ok(format!(
                    "The forgotten phone's cache was deleted ({n})."
                )))),
                None,
            );
        }
    });
}

/// A moment (ms since 1970) as the computer's local time, "2026-12-09
/// 14:02" (the cache strip's "last synced").
pub fn clock_text(ms: u64) -> String {
    let utc = i64::try_from(ms / 1000).unwrap_or(0);
    crate::ui::filelist::when(utc + crate::localtime::offset(utc))
}
