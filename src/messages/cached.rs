//! The Messages worker's side of the local cache (docs/CACHE.md): the
//! phone's kept lists shown at once, then brought up to date - the
//! conversation list compared with the kept fingerprints, the open
//! conversation first, then every other one whose fingerprint moved, one
//! between two commands; on every change and Reload the open
//! conversation's newest page is read again whatever its fingerprint (a
//! status moves neither date nor count). A conversation whose read failed
//! stays marked as not synced. Everything here runs on the worker's
//! thread; privacy mode and the switch are enforced by the cache itself
//! (buddy_cache::Cache::block), whatever this worker was told.

use std::collections::{BTreeSet, HashMap, VecDeque};

use buddy_cache::sync::{self, How, Outcome, SyncError};
use buddy_cache::{Cache, MsgKey, source};

use super::*;

/// What the tab says about the cache.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheView {
    /// Why there is no cache for this phone (None: there is).
    pub off: Option<String>,
    /// The keyring it uses ("Secret Service", ...).
    pub keyring: Option<&'static str>,
    /// What the tab shows was read from the cache; the sync is not done.
    pub from_cache: bool,
    /// When the conversations were last synced (ms since 1970).
    pub synced_ms: Option<u64>,
    /// Conversations synced of those due, while a sync runs.
    pub progress: Option<(usize, usize)>,
    /// Conversations whose last read failed: shown from the cache, not
    /// synced.
    pub stale: Vec<u64>,
    /// The phone's id in the cache (the Wi-Fi list's Forget).
    pub id: Option<String>,
    /// Lists the phone read far shorter than kept, not taken yet: what
    /// is shown of them is the kept one (counts only - review cache-030,
    /// D1).
    pub held: Vec<String>,
}

/// The worker's cache state.
pub(super) struct CacheSide {
    pub cache: Cache,
    /// Why it is not to be used (the setting, privacy mode); None: use it.
    pub not_now: Option<String>,
    pub dev: Option<buddy_cache::Device>,
    /// Why it could not be opened (the keyring, the file).
    pub failed: Option<String>,
    /// Conversations to sync: (id, the phone's date, its message_count,
    /// how).
    pub due: VecDeque<(u64, u64, u64, How)>,
    pub due_total: usize,
    /// The conversation list being read: each one's message_count.
    pub counts: HashMap<u64, u64>,
    /// A full re-check asked (the next sync reads everything).
    pub full: bool,
    /// The conversations due are read whole (a full re-check's pass).
    /// The chat copy's next read is whole (a full re-check).
    pub full_chats: bool,
    /// The contacts' next whole read is the user's re-check (a read of
    /// none is taken).
    pub full_contacts: bool,
    pub from_cache: bool,
    pub synced_ms: Option<u64>,
    /// Open it again at the next sync (it was damaged and deleted).
    pub reopen: bool,
    /// The keyring failed (missing, locked): not asked again on its own -
    /// only on the user's Reload (a Keychain dialog at every connect).
    pub keyring_failed: bool,
    /// The open conversation's newest page to be read again with the next
    /// listing (a change, a Reload).
    pub window: bool,
    /// Conversations whose last read failed.
    pub stale: BTreeSet<u64>,
    /// The first open of this worker: a phone forgotten earlier this run
    /// is allowed again (it connected anew).
    pub fresh: bool,
    pub id: Option<String>,
    /// The phone's id and label, read once (a retry asks the phone
    /// nothing again - review cache-030, D2).
    pub ids: Option<(String, buddy_cache::Label)>,
    /// When to try the open again (another window held the file).
    pub retry_at: Option<Instant>,
    /// The wait before the next try: doubled at each, up to
    /// [`RETRY_MAX`].
    pub retry_wait: Duration,
    /// The held file was logged (once per stretch).
    pub busy_logged: bool,
    /// Lists held back (their name: what the tab says).
    pub held: std::collections::BTreeMap<&'static str, String>,
}

/// The first wait before the open is tried again while another window
/// holds the file, and the longest (each try doubles it).
pub(super) const RETRY_FIRST: Duration = Duration::from_secs(1);
pub(super) const RETRY_MAX: Duration = Duration::from_secs(30);

impl CacheSide {
    pub fn new(cache: Cache, not_now: Option<String>) -> CacheSide {
        CacheSide {
            cache,
            not_now,
            dev: None,
            failed: None,
            due: VecDeque::new(),
            due_total: 0,
            counts: HashMap::new(),
            full: false,
            full_chats: false,
            full_contacts: false,
            from_cache: false,
            synced_ms: None,
            reopen: false,
            keyring_failed: false,
            window: false,
            stale: BTreeSet::new(),
            fresh: true,
            id: None,
            ids: None,
            retry_at: None,
            retry_wait: RETRY_FIRST,
            busy_logged: false,
            held: Default::default(),
        }
    }
}

// gui-worker: the messages worker's own thread (start() spawns it)
impl Worker {
    pub(super) fn cache_view(&self) {
        let c = &self.c;
        let off = c
            .cache
            .blocked()
            .map(|b| b.text().to_owned())
            .or_else(|| c.not_now.clone())
            .or_else(|| c.failed.clone())
            .or_else(|| c.dev.is_none().then(|| "not open yet".to_owned()));
        self.emit(MsgEvent::Cache(CacheView {
            keyring: c.cache.keyring_name(),
            off,
            from_cache: c.from_cache && c.dev.is_some(),
            synced_ms: c.synced_ms,
            progress: (c.dev.is_some() && c.due_total > 0)
                .then(|| (c.due_total - c.due.len(), c.due_total)),
            stale: c.stale.iter().copied().collect(),
            id: c.id.clone(),
            held: c.held.values().cloned().collect(),
        }));
    }

    /// The cache dropped (cleared meanwhile, damaged and deleted).
    fn cache_lost(&mut self, e: buddy_cache::Error) {
        log::info!("messages: the cache is gone for now ({e})");
        self.c.reopen = matches!(e, buddy_cache::Error::Wiped(_));
        self.c.dev = None;
        self.c.stale.clear();
        self.c.held.clear();
        self.c.due.clear();
        self.c.due_total = 0;
        self.c.from_cache = false;
        self.c.failed = Some(match e {
            buddy_cache::Error::Gone => {
                "the cache was cleared: it is filled again at the next sync (Reload) while it is on"
                    .into()
            }
            e => e.to_string(),
        });
        self.cache_view();
    }

    /// The phone's cache opened and its lists shown (once per open).
    pub(super) fn cache_open(&mut self) {
        if self.c.not_now.is_some() || self.c.cache.blocked().is_some() {
            self.c.dev = None;
            self.cache_view();
            return;
        }
        if self.c.dev.as_ref().is_some_and(|d| d.is_open()) {
            return;
        }
        // (no cache in this window: nothing asked of the phone for it)
        if let Some(why) = self.c.cache.off() {
            self.c.failed = Some(why.to_owned());
            self.cache_view();
            return;
        }
        self.c.reopen = false;
        // (the phone's id read once: a retry asks the phone nothing)
        let ids = match self.c.ids.clone() {
            Some(x) => Ok(x),
            None => crate::cache::ids_for(&self.c.cache, &self.dev),
        };
        let opened = ids.and_then(|(id, label)| {
            self.c.ids = Some((id.clone(), label.clone()));
            let fresh = std::mem::take(&mut self.c.fresh);
            crate::cache::open_id(&self.c.cache, &id, &label, fresh)
        });
        let dev = match opened {
            Ok(d) => d,
            Err(crate::cache::OpenFailed::Busy(e)) => {
                // (another window still holds the file - a quitting one,
                // or one left open: tried again after 1, 2, 4 ... 30 s,
                // logged once - review cache-030, D2)
                if !std::mem::replace(&mut self.c.busy_logged, true) {
                    log::info!("messages: no cache for this phone for now: {e}");
                }
                let wait = self.c.retry_wait;
                self.c.retry_wait = (wait * 2).min(RETRY_MAX);
                self.c.retry_at = Some(Instant::now() + wait);
                self.c.keyring_failed = false;
                self.c.dev = None;
                self.c.failed = Some(format!("{e} - tried again in {} s", wait.as_secs()));
                self.cache_view();
                return;
            }
            Err(e) => {
                log::info!("messages: no cache for this phone: {e}");
                self.c.keyring_failed = matches!(e, crate::cache::OpenFailed::Keyring(_));
                self.c.retry_at = None;
                self.c.dev = None;
                self.c.failed = Some(e.to_string());
                self.cache_view();
                return;
            }
        };
        self.c.retry_at = None;
        self.c.retry_wait = RETRY_FIRST;
        self.c.busy_logged = false;
        self.c.failed = None;
        self.c.keyring_failed = false;
        self.c.id = Some(dev.id.clone());
        let shown = (|| -> Result<(), buddy_cache::Error> {
            let st = dev.state(source::THREADS)?;
            self.c.synced_ms = (st.synced_ms > 0).then_some(st.synced_ms);
            let rows = dev.threads()?;
            // (conversations whose kept messages are not the phone's last
            // listing: marked until a read brings them)
            self.c.stale = rows
                .iter()
                .filter(|t| t.stale())
                .map(|t| t.thread.id)
                .collect();
            let threads: Vec<Thread> = rows.into_iter().map(|t| t.thread).collect();
            if !threads.is_empty() {
                self.c.from_cache = true;
                self.threads_shown = threads.len();
                self.emit(MsgEvent::Threads {
                    list: threads,
                    done: true,
                    more: false,
                });
            }
            let contacts = dev.contacts()?;
            if !contacts.is_empty() {
                self.contacts_shown = contacts.len();
                self.emit(MsgEvent::Contacts {
                    total: Some(contacts.len() as u64),
                    list: contacts,
                    done: true,
                });
            }
            let chats = dev.chats()?;
            if !chats.is_empty() {
                self.emit(MsgEvent::Chats(Ok(chats)));
            }
            if let Some(b) = dev.bugle()? {
                self.emit(MsgEvent::Rcs(Ok(Arc::new(b))));
            }
            if let Some(t) = self.open_thread {
                let m = cached_page(&dev, t)?;
                if !m.is_empty() {
                    self.emit(MsgEvent::Messages {
                        thread: t,
                        page: m,
                        part: Part::Open,
                        older: None,
                    });
                }
            }
            Ok(())
        })();
        self.c.dev = Some(dev);
        if let Err(e) = shown {
            self.cache_lost(e);
            return;
        }
        self.cache_view();
    }

    /// The setting or privacy mode changed (None: the cache may be used).
    pub(super) fn cache_mode(&mut self, not_now: Option<String>) {
        let was = self.c.not_now.is_some();
        self.c.not_now = not_now;
        if self.c.not_now.is_some() {
            if let Some(d) = self.c.dev.take() {
                d.release_if_blocked();
            }
            self.c.due.clear();
            self.c.due_total = 0;
            self.c.from_cache = false;
            self.c.held.clear();
            self.cache_view();
        } else if was {
            self.cache_open();
            // (what was not written meanwhile: read now)
            if self.session.is_some() {
                self.start_threads();
            }
        }
    }

    /// Before a sync: the cache opened again where it was lost. `user`:
    /// the user's Reload or re-check - only then is a keyring that failed
    /// asked again (never at each connect: review cache-030, L10).
    pub(super) fn cache_again(&mut self, user: bool) {
        if self.c.keyring_failed && !user {
            return;
        }
        if self.c.not_now.is_none()
            && (self.c.dev.as_ref().is_none_or(|d| !d.is_open()) || self.c.reopen)
        {
            self.cache_open();
        }
    }

    /// The open tried again when another window held the phone's file;
    /// once it opens, the lists are read again to fill it.
    pub(super) fn cache_retry(&mut self) {
        if self.c.dev.is_some() || self.c.retry_at.is_none_or(|t| Instant::now() < t) {
            return;
        }
        self.c.retry_at = None;
        self.cache_open();
        if self.c.dev.is_some() && self.session.is_some() {
            self.start_threads();
        }
    }

    /// A page of the conversation list read: its message counts noted.
    pub(super) fn cache_counts(&mut self, page: &Value) {
        if self.c.dev.is_none() {
            return;
        }
        for t in page
            .get("threads")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = t.get("id").and_then(Value::as_u64) {
                let n = t.get("message_count").and_then(Value::as_u64).unwrap_or(0);
                self.c.counts.insert(id, n);
            }
        }
    }

    /// The conversation list read (`complete`: the phone's whole list):
    /// the kept rows updated, the conversations due queued.
    pub(super) fn cache_threads(&mut self, list: &[Thread], complete: bool) {
        let Some(dev) = self.c.dev.clone() else {
            return;
        };
        // (counts not read with this list - the cache opened while it was
        // read: the next listing brings them)
        if self.c.counts.is_empty() && !list.is_empty() {
            return;
        }
        let live: Vec<(Thread, u64)> = list
            .iter()
            .map(|t| (t.clone(), self.c.counts.get(&t.id).copied().unwrap_or(0)))
            .collect();
        self.c.counts.clear();
        // (the user's re-check confirms what a listing lacks at once;
        // otherwise a later listing must agree - review cache-030, C8)
        let listing = match (complete, self.c.full) {
            (false, _) => sync::Listing::Partial,
            (true, true) => sync::Listing::Confirmed,
            (true, false) => sync::Listing::Complete,
        };
        match sync::apply_threads(&dev, &live, listing) {
            Ok(due) => {
                let how = if self.c.full { How::Full } else { How::Changed };
                let due: Vec<(u64, u64, u64)> = if self.c.full {
                    self.c.full = false;
                    self.c.full_chats = true;
                    live.iter().map(|(t, n)| (t.id, t.date, *n)).collect()
                } else {
                    due
                };
                self.c.due = due.into_iter().map(|(t, d, n)| (t, d, n, how)).collect();
                // (a mark of a conversation no longer due - gone from the
                // phone, back to its kept fingerprint - goes: review
                // cache-030, C6; one this listing does not cover - a
                // partial one - stays marked: D5)
                let due_now: Vec<u64> = self.c.due.iter().map(|d| d.0).collect();
                let listed: Vec<u64> = live.iter().map(|(t, _)| t.id).collect();
                keep_marks(&mut self.c.stale, &due_now, &listed, complete);
                // (the open conversation first; on a change or a Reload its
                // newest page is read again even when nothing moved - a
                // status, read or delivery change: review cache-030, M2)
                if let Some(t) = self.open_thread {
                    let window = std::mem::take(&mut self.c.window);
                    match self.c.due.iter().position(|d| d.0 == t) {
                        Some(i) => {
                            let d = self.c.due.remove(i).unwrap();
                            self.c.due.push_front(d);
                        }
                        None if window => {
                            if let Some((th, n)) = live.iter().find(|(x, _)| x.id == t) {
                                self.c.due.push_front((t, th.date, *n, How::Window));
                            }
                        }
                        None => {}
                    }
                }
                self.c.due_total = self.c.due.len();
                if self.c.due.is_empty() {
                    self.cache_synced();
                } else {
                    self.cache_view();
                }
            }
            Err(e) => self.cache_lost(e),
        }
    }

    /// The due conversations done: synced now - unless some read failed
    /// (they stay marked, "last synced" stays what it was: review
    /// cache-030, M4).
    fn cache_synced(&mut self) {
        self.c.due_total = 0;
        if self.c.stale.is_empty() {
            self.c.from_cache = false;
            self.c.synced_ms = Some(buddy_cache::now_ms());
        }
        self.cache_view();
    }

    /// The contacts read whole: kept. Some: the read was far shorter
    /// than kept and held back - the kept contacts, to be shown instead
    /// (and the strip says so).
    pub(super) fn cache_contacts(
        &mut self,
        list: &[Contact],
        complete: bool,
    ) -> Option<Vec<Contact>> {
        // (the re-check's read of the contacts ends here, whole or not:
        // the next one is the program's own again - review cache-030,
        // D11)
        let explicit = std::mem::take(&mut self.c.full_contacts);
        if !complete {
            return None;
        }
        let dev = self.c.dev.clone()?;
        match dev.replace_contacts(list, explicit) {
            Ok(true) => {
                if self.c.held.remove("contacts").is_some() {
                    self.cache_view();
                }
                None
            }
            // (far shorter than kept: the kept ones shown until a second
            // read agrees - and said)
            Ok(false) => match dev.contacts() {
                Ok(kept) => {
                    let t = held_text("contacts", list.len(), kept.len());
                    self.c.held.insert("contacts", t);
                    self.cache_view();
                    Some(kept)
                }
                Err(e) => {
                    self.cache_lost(e);
                    None
                }
            },
            Err(e) => {
                self.cache_lost(e);
                None
            }
        }
    }

    /// The open conversation from the cache: shown at once; true when the
    /// cache has it whole and nothing is due for it (no read needed).
    pub(super) fn cache_open_thread(&mut self, thread: u64) -> bool {
        let Some(dev) = self.c.dev.clone() else {
            return false;
        };
        let row = match dev.thread(thread) {
            Ok(r) => r,
            Err(e) => {
                self.cache_lost(e);
                return false;
            }
        };
        let Some(row) = row else { return false };
        match cached_page(&dev, thread) {
            Ok(m) if !m.is_empty() || row.complete => self.emit(MsgEvent::Messages {
                thread,
                page: m,
                part: Part::Open,
                older: None,
            }),
            Ok(_) => {}
            Err(e) => {
                self.cache_lost(e);
                return false;
            }
        }
        if let Some(i) = self.c.due.iter().position(|d| d.0 == thread) {
            // (due: read next)
            let d = self.c.due.remove(i).unwrap();
            self.c.due.push_front(d);
            return true;
        }
        // (kept and up to date - not a conversation whose last read failed
        // or whose listing moved since)
        !row.stale() && !self.c.stale.contains(&thread)
    }

    /// One conversation due synced (between two commands); false when
    /// none is due.
    pub(super) fn cache_step(&mut self) -> bool {
        let Some(dev) = self.c.dev.clone() else {
            return false;
        };
        let Some((thread, date, count, how)) = self.c.due.pop_front() else {
            return false;
        };
        let session = self.session.as_ref();
        let r = {
            let mut fetch = |before: Option<&MsgKey>, limit: u64| -> Result<sync::Page, String> {
                let mut p = json!({"thread_id": thread, "limit": limit});
                if let Some(b) = before {
                    p["before"] = json!({"date": b.date, "kind": b.kind, "id": b.id});
                }
                let v = session
                    .ok_or("not connected")?
                    .call("messages.list", p, Duration::from_secs(30))
                    .map_err(|e| e.to_string())?;
                let page: Vec<Message> = v
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Message::parse).collect())
                    .unwrap_or_default();
                let next = v.get("next").and_then(Before::parse).map(|b| MsgKey {
                    date: b.date,
                    kind: b.kind,
                    id: b.id,
                });
                Ok((page, next))
            };
            sync::sync_thread(&dev, thread, date, count, how, MESSAGES_PAGE, &mut fetch)
        };
        match r {
            Ok(o) => {
                self.c.stale.remove(&thread);
                if !matches!(o, Outcome::Unchanged) && Some(thread) == self.open_thread {
                    match cached_page(&dev, thread) {
                        Ok(m) => self.emit(MsgEvent::Messages {
                            thread,
                            page: m,
                            part: Part::Open,
                            older: None,
                        }),
                        Err(e) => {
                            self.cache_lost(e);
                            return true;
                        }
                    }
                }
            }
            Err(SyncError::Cache(e)) => {
                self.cache_lost(e);
                return true;
            }
            Err(SyncError::Phone(e)) => {
                // (marked: shown from the cache as not synced; the next
                // listing asks again)
                self.c.stale.insert(thread);
                // (said where it matters: the open conversation)
                if Some(thread) == self.open_thread {
                    self.emit(MsgEvent::Done("Messages".into(), Err(e)));
                }
            }
        }
        if self.c.due.is_empty() {
            self.cache_synced();
        } else {
            self.cache_view();
        }
        true
    }

    /// The chat copy brought up to date through the cache (the kept part
    /// not read again).
    pub(super) fn cache_chats(&mut self) -> Option<Result<Vec<ChatMessage>, String>> {
        let dev = self.c.dev.clone()?;
        let session = self.session.as_ref();
        let mut fetch = |before: u64, limit: u64| -> Result<sync::Chats, String> {
            let v = session
                .ok_or("not connected")?
                .call(
                    "chats.list",
                    json!({"limit": limit, "before": before}),
                    Duration::from_secs(30),
                )
                .map_err(chats_error)?;
            let (page, next) = buddy_messages::chats::parse_page(&v);
            Ok((page, next, v.get("kept").and_then(Value::as_u64)))
        };
        let ask = if std::mem::take(&mut self.c.full_chats) {
            sync::Ask::Full
        } else {
            sync::Ask::Auto
        };
        match sync::sync_chats(&dev, ask, CHATS_PAGE, CHATS_CAP, &mut fetch) {
            Ok((all, o)) => {
                let changed = match o {
                    Outcome::Held { read, kept } => {
                        let t = held_text("chat messages", read, kept);
                        self.c.held.insert("chats", t.clone()) != Some(t)
                    }
                    _ => self.c.held.remove("chats").is_some(),
                };
                if changed {
                    self.cache_view();
                }
                Some(Ok(all))
            }
            Err(SyncError::Phone(e)) => Some(Err(e)),
            Err(SyncError::Cache(e)) => {
                self.cache_lost(e);
                None
            }
        }
    }
}

/// The marks of conversations whose last read failed, after a listing:
/// those due again stay, those the listing shows not due go (gone, or
/// back to their kept fingerprint - review cache-030, C6); a listing that
/// is not the whole list leaves those it does not show marked (D5).
fn keep_marks(stale: &mut BTreeSet<u64>, due: &[u64], listed: &[u64], complete: bool) {
    stale.retain(|t| due.contains(t) || (!complete && !listed.contains(t)));
}

/// What the tab says of a list held back (counts only).
fn held_text(what: &str, read: usize, kept: usize) -> String {
    format!(
        "{what}: the phone listed {read} of {kept} kept - the kept ones are shown until a later read agrees (Full re-check takes the phone's list)"
    )
}

/// The chat copy's errors as the tab says them.
pub(super) fn chats_error(e: buddy_companion::Error) -> String {
    match e {
        buddy_companion::Error::Remote { code, .. } if code == "opt_in_required" => {
            "the chat copy is off on the phone: turn on \"Keep a copy of new chat messages\" in the companion app (it keeps new chats from then on)".to_owned()
        }
        e => e.to_string(),
    }
}

/// A conversation's kept messages as the tab shows them: oldest first, the
/// newest [`MESSAGES_CAP`].
fn cached_page(dev: &buddy_cache::Device, thread: u64) -> Result<Vec<Message>, buddy_cache::Error> {
    let mut m = dev.messages(thread)?;
    let from = m.len().saturating_sub(MESSAGES_CAP);
    Ok(m.split_off(from))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D5: a partial listing keeps the marks of the conversations it does
    /// not show; a whole one drops them; one shown and not due goes.
    #[test]
    fn a_partial_listing_keeps_the_marks_it_does_not_show() {
        let marks = || BTreeSet::from([1u64, 2, 3]);
        let mut s = marks();
        keep_marks(&mut s, &[1], &[1, 2], false);
        assert_eq!(s, BTreeSet::from([1, 3]));
        let mut s = marks();
        keep_marks(&mut s, &[1], &[1, 2], true);
        assert_eq!(s, BTreeSet::from([1]));
    }
}
