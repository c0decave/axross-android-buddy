//! The incremental sync (docs/CACHE.md, section 3): what is read from the
//! phone to bring a kept list up to date, and how its deletes and edits
//! are found. The phone is asked through closures (the Messages worker's
//! companion session, the tests' fakes); the cache's lock is never held
//! while the phone is asked.

use std::collections::{HashMap, HashSet};

use buddy_messages::chats::ChatMessage;
use buddy_messages::{Message, Thread};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::store::Tbl;
use crate::{CachedThread, Device, Error, MsgKey, now_ms, source};

/// What a sync of one list did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing changed on the phone: nothing was read.
    Unchanged,
    /// Only the new part was read.
    Incremental {
        new: usize,
        deleted: usize,
        /// How many pages were read.
        requests: usize,
    },
    /// Everything was read again and replaced (`why`: first read, a
    /// count that did not add up, asked for).
    Full { rows: usize, why: &'static str },
    /// Read whole, but far shorter than the list's confirmed length and
    /// not confirmed yet: the kept list stays (and is what is returned) -
    /// the caller says so (review cache-030, D1).
    Held { read: usize, kept: usize },
}

/// Who asked for a read of a whole list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The program (a connect, a change): only what is new is read where
    /// that is enough; a far shorter whole read waits for a later one.
    Auto,
    /// The user's own read (Read again, Reload): read as `Auto`, but a
    /// whole read is taken as it is, even a read of none.
    User,
    /// The user's Full re-check: read whole, taken as it is.
    Full,
}

impl Ask {
    fn full(self) -> bool {
        self == Ask::Full
    }
    fn explicit(self) -> bool {
        self != Ask::Auto
    }
}

/// Why a sync stopped. The cache is as it was before (each step writes in
/// one transaction).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncError {
    /// The phone's answer (not connected, a permission, ...).
    Phone(String),
    /// The cache (cleared meanwhile, damaged and deleted).
    Cache(Error),
}

impl From<Error> for SyncError {
    fn from(e: Error) -> SyncError {
        SyncError::Cache(e)
    }
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::Phone(s) => f.write_str(s),
            SyncError::Cache(e) => write!(f, "{e}"),
        }
    }
}

/// The first page of an incremental read: small (one new message reads
/// one short page).
pub const FIRST_PAGE: u64 = 50;

/// How a conversation is brought up to date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// Only when its fingerprint moved.
    Changed,
    /// Its newest page read again even when the fingerprint did not move:
    /// the open conversation on every change and Reload - a status, read
    /// or delivery change moves neither date nor count (review cache-030,
    /// M2).
    Window,
    /// Read whole and replaced (Full re-check).
    Full,
}

/// The conversations as the phone listed them (with each one's
/// `message_count`): their rows updated - only those that changed are
/// written; those whose messages need a read are returned in the
/// listing's order (newest first) as (id, date, count). `complete`: the
/// listing is the phone's whole list - a kept conversation missing from it
/// is marked, and deleted with its messages only when a **later** complete
/// listing lacks it too (one listing read while conversations moved, one
/// glitch that lists none, never empties the cache - review cache-030, Q4).
/// What a conversation listing is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listing {
    /// Not the phone's whole list (capped, failed midway): nothing goes.
    Partial,
    /// The phone's whole list.
    Complete,
    /// The whole list, read on the user's explicit re-check: what it
    /// lacks goes at once, even when it lists none.
    Confirmed,
}

pub fn apply_threads(
    dev: &Device,
    live: &[(Thread, u64)],
    listing: Listing,
) -> Result<Vec<(u64, u64, u64)>, Error> {
    let kept: HashMap<u64, CachedThread> = dev
        .threads()?
        .into_iter()
        .map(|t| (t.thread.id, t))
        .collect();
    // (a listing of none, or of half the conversations or less, is no
    // proof on its own: only a later listing that agrees or the user's
    // re-check takes it - review cache-030, C8 and D4; until then it is
    // read as a partial one: nothing goes)
    // (conversations already marked missing are not counted as kept: the
    // listing that confirms their delete is no new shortening)
    let listed = kept.values().filter(|k| k.missing_since.is_none()).count();
    let complete = match listing {
        Listing::Partial => false,
        Listing::Complete => dev.accept_whole(source::THREADS, listed, live.len(), false)?,
        Listing::Confirmed => dev.accept_whole(source::THREADS, listed, live.len(), true)?,
    };
    let mut st = dev.state(source::THREADS)?;
    if complete {
        st.listings += 1;
    }
    let now = now_ms();
    let mut rows = Vec::new();
    let mut due = Vec::new();
    for (t, count) in live {
        let old = kept.get(&t.id);
        let row = CachedThread {
            thread: t.clone(),
            date: old.map_or(0, |o| o.date),
            count: old.map_or(0, |o| o.count),
            complete: old.is_some_and(|o| o.complete),
            listed_count: *count,
            missing_since: None,
            missing_ms: 0,
        };
        if row.stale() {
            due.push((t.id, t.date, *count));
        }
        if old != Some(&row) {
            rows.push(row);
        }
    }
    let mut gone = Vec::new();
    if complete {
        let live_ids: HashSet<u64> = live.iter().map(|(t, _)| t.id).collect();
        for (id, k) in &kept {
            if live_ids.contains(id) {
                continue;
            }
            match k.missing_since {
                _ if listing == Listing::Confirmed => gone.push(*id),
                Some(n)
                    if n < st.listings
                        && now.saturating_sub(k.missing_ms) >= dev.confirm_after_ms() =>
                {
                    gone.push(*id)
                }
                Some(_) => {}
                None => rows.push(CachedThread {
                    missing_since: Some(st.listings),
                    missing_ms: now,
                    ..k.clone()
                }),
            }
        }
    }
    if !rows.is_empty() {
        dev.put_threads(&rows)?;
    }
    if !gone.is_empty() {
        dev.drop_threads(&gone)?;
    }
    if complete {
        st.synced_ms = now_ms();
        st.complete = true;
        st.count = live.len() as u64;
        dev.set_state(source::THREADS, &st)?;
    }
    Ok(due)
}

/// A page of a conversation: newest first, and the cursor of the page
/// before it (None: the oldest was read).
pub type Page = (Vec<Message>, Option<MsgKey>);

/// Reads a page of a conversation: `(before, limit)`.
pub type FetchMessages<'a> = dyn FnMut(Option<&MsgKey>, u64) -> Result<Page, String> + 'a;

/// A page of an offset-paged list: rows, the phone's total, the next
/// offset.
pub type Rows<T> = (Vec<T>, Option<u64>, Option<u64>);

/// Reads a page of an offset-paged list: `(offset, limit)`.
pub type FetchRows<'a, T> = dyn FnMut(u64, u64) -> Result<Rows<T>, String> + 'a;

/// A page of the chat copy: messages, the next `before`, the phone's
/// `kept`.
pub type Chats = (Vec<ChatMessage>, Option<u64>, Option<u64>);

/// Reads a page of the chat copy: `(before, limit)`.
pub type FetchChats<'a> = dyn FnMut(u64, u64) -> Result<Chats, String> + 'a;

/// A list kept by `(id, date)` keys (the call log): where, and how.
pub struct Keyed<'a, T> {
    pub tbl: Tbl,
    /// Its [`crate::SourceState`]'s name.
    pub name: &'a str,
    pub page: u64,
    /// The most rows kept (the newest).
    pub cap: usize,
    /// A row's `(id, date)`.
    pub key: &'a dyn Fn(&T) -> (u64, u64),
}

/// One conversation brought up to date. `date` and `count` are the phone's
/// for it now (its listing). `fetch(before, limit)` reads a page.
pub fn sync_thread(
    dev: &Device,
    thread: u64,
    date: u64,
    count: u64,
    how: How,
    page: u64,
    fetch: &mut FetchMessages<'_>,
) -> Result<Outcome, SyncError> {
    let Some(mut row) = dev.thread(thread)? else {
        return Err(SyncError::Phone("no such conversation in the list".into()));
    };
    let same = row.complete && row.date == date && row.count == count;
    if how == How::Changed && same {
        return Ok(Outcome::Unchanged);
    }
    if how != How::Full && row.complete {
        let kept = dev.messages(thread)?;
        let newest = kept.iter().map(|m| MsgKey::of(m).order()).max();
        let mut fetched: Vec<Message> = Vec::new();
        let mut cursor: Option<MsgKey> = None;
        let mut requests = 0;
        let reached = loop {
            let limit = if requests == 0 {
                FIRST_PAGE.min(page)
            } else {
                page
            };
            let (p, next) = fetch(cursor.as_ref(), limit).map_err(SyncError::Phone)?;
            requests += 1;
            let reached = newest.is_some_and(|n| p.iter().any(|m| MsgKey::of(m).order() <= n));
            fetched.extend(p);
            match next {
                Some(n) if !reached && cursor.as_ref() != Some(&n) => cursor = Some(n),
                _ => break reached,
            }
        };
        let kept_keys: HashSet<(u64, u8, u64)> =
            kept.iter().map(|m| MsgKey::of(m).order()).collect();
        let got: HashSet<(u64, u8, u64)> = fetched.iter().map(|m| MsgKey::of(m).order()).collect();
        // the window read: from its oldest message on (all of it when the
        // read reached no kept message)
        let low = if reached {
            got.iter().min().copied()
        } else {
            None
        };
        let new = fetched
            .iter()
            .filter(|m| !kept_keys.contains(&MsgKey::of(m).order()))
            .count();
        let gone: Vec<MsgKey> = kept
            .iter()
            .map(MsgKey::of)
            .filter(|k| low.is_none_or(|l| k.order() >= l) && !got.contains(&k.order()))
            .collect();
        // the phone's count moved by what was read: nothing else changed
        // (a delete further back, a message the companion can't see:
        // the count tells - read whole)
        let expected = row.count as i64 + new as i64 - gone.len() as i64;
        if expected == count as i64 {
            // (only what differs written: a window re-read of nothing new
            // writes nothing - review cache-030, C11)
            let kept_by: HashMap<(u64, u8, u64), &Message> =
                kept.iter().map(|m| (MsgKey::of(m).order(), m)).collect();
            let changed: Vec<Message> = fetched
                .iter()
                .filter(|m| kept_by.get(&MsgKey::of(m).order()) != Some(m))
                .cloned()
                .collect();
            if !changed.is_empty() {
                dev.put_messages(thread, &changed)?;
            }
            if !gone.is_empty() {
                dev.delete_messages(&gone)?;
            }
            let before = row.clone();
            row.date = date;
            row.count = count;
            row.listed_count = count;
            if row != before {
                dev.put_threads(&[row])?;
            }
            return Ok(Outcome::Incremental {
                new,
                deleted: gone.len(),
                requests,
            });
        }
        log::debug!("cache: a conversation's count did not add up: read whole");
        return whole(dev, thread, date, count, page, fetch, "count");
    }
    whole(
        dev,
        thread,
        date,
        count,
        page,
        fetch,
        if how == How::Full { "asked" } else { "first" },
    )
}

fn whole(
    dev: &Device,
    thread: u64,
    date: u64,
    count: u64,
    page: u64,
    fetch: &mut FetchMessages<'_>,
    why: &'static str,
) -> Result<Outcome, SyncError> {
    let mut all: Vec<Message> = Vec::new();
    let mut seen: HashSet<(u64, u8, u64)> = HashSet::new();
    let mut cursor: Option<MsgKey> = None;
    loop {
        let (p, next) = fetch(cursor.as_ref(), page).map_err(SyncError::Phone)?;
        let got = p.len();
        for m in p {
            if seen.insert(MsgKey::of(&m).order()) {
                all.push(m);
            }
        }
        match next {
            // (a cursor that does not move on ends it)
            Some(n) if got > 0 && cursor.as_ref() != Some(&n) => cursor = Some(n),
            _ => break,
        }
    }
    dev.replace_messages(thread, &all)?;
    if let Some(mut row) = dev.thread(thread)? {
        row.date = date;
        row.count = count;
        row.listed_count = count;
        row.complete = true;
        dev.put_threads(&[row])?;
    }
    Ok(Outcome::Full {
        rows: all.len(),
        why,
    })
}

/// A list kept by `(id, date)` keys, newest first on the phone, paged by
/// offset with the phone's `total` (the call log): new rows read until a
/// kept one is met; when the phone's total moved by more than the new rows
/// (a delete), it is read whole. Above the cap the newest `cap` are kept
/// and the incremental read still works: it compares the phone's totals,
/// not the kept rows (review cache-030, L9). A whole read that does not
/// match the phone's total, or that is far shorter than what is kept
/// (unconfirmed), changes nothing. `fetch(offset, limit)` → (rows, total,
/// next offset). Returns the kept rows, newest first.
pub fn sync_keyed<T: Serialize + DeserializeOwned + Clone>(
    dev: &Device,
    how: &Keyed<'_, T>,
    ask: Ask,
    fetch: &mut FetchRows<'_, T>,
) -> Result<(Vec<T>, Outcome), SyncError> {
    let full = ask.full();
    let Keyed {
        tbl,
        name,
        page,
        cap,
        key,
    } = *how;
    let st = dev.state(name)?;
    let kept: Vec<T> = dev.rows(tbl)?;
    let natural = |t: &T| {
        let (id, date) = key(t);
        format!("{id}:{date}")
    };
    let sorted = |mut v: Vec<T>| {
        v.sort_by(|a, b| {
            let (ia, da) = key(a);
            let (ib, db) = key(b);
            db.cmp(&da).then(ib.cmp(&ia))
        });
        v
    };
    if !full && st.complete {
        let kept_keys: HashSet<(u64, u64)> = kept.iter().map(key).collect();
        let mut new: Vec<T> = Vec::new();
        let mut offset = 0;
        let mut requests = 0;
        let mut total = None;
        loop {
            let limit = if requests == 0 {
                FIRST_PAGE.min(page)
            } else {
                page
            };
            let (p, t, next) = fetch(offset, limit).map_err(SyncError::Phone)?;
            requests += 1;
            total = t.or(total);
            let got = p.len();
            let mut reached = false;
            for r in p {
                if kept_keys.contains(&key(&r)) {
                    reached = true;
                } else if !new.iter().any(|x| key(x) == key(&r)) {
                    new.push(r);
                }
            }
            match next {
                Some(n) if !reached && got > 0 && n > offset && new.len() < cap => offset = n,
                _ => break,
            }
        }
        // (the phone's total moved by the new rows only: nothing deleted)
        if total == Some(st.count + new.len() as u64) {
            let n = new.len();
            let mut all = sorted(kept.into_iter().chain(new.iter().cloned()).collect());
            let dropped: Vec<T> = if all.len() > cap {
                all.split_off(cap)
            } else {
                Vec::new()
            };
            let rows: Vec<(String, T)> = new.iter().map(|r| (natural(r), r.clone())).collect();
            dev.put_rows(tbl, &rows)?;
            if !dropped.is_empty() {
                dev.delete_rows(tbl, dropped.iter().map(natural))?;
            }
            dev.mark_synced(name, total.unwrap_or(0), None)?;
            return Ok((
                all,
                Outcome::Incremental {
                    new: n,
                    deleted: 0,
                    requests,
                },
            ));
        }
    }
    let why = if full {
        "asked"
    } else if st.complete {
        "count"
    } else {
        "first"
    };
    let mut all: Vec<T> = Vec::new();
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut offset = 0;
    let mut total = None;
    loop {
        let (p, t, next) = fetch(offset, page).map_err(SyncError::Phone)?;
        total = t.or(total);
        let got = p.len();
        for r in p {
            if seen.insert(key(&r)) {
                all.push(r);
            }
        }
        match next {
            Some(n) if got > 0 && n > offset && all.len() < cap => offset = n,
            _ => break,
        }
    }
    all.truncate(cap);
    // (a read that is not the phone's whole list - it changed meanwhile -
    // or far shorter than kept and not confirmed: nothing replaced)
    if let Some(t) = total
        && all.len() as u64 != t.min(cap as u64)
    {
        return Err(SyncError::Phone(
            "the list changed while it was read: read it again".into(),
        ));
    }
    if !dev.accept_whole(name, kept.len(), all.len(), ask.explicit())? {
        let held = Outcome::Held {
            read: all.len(),
            kept: kept.len(),
        };
        return Ok((sorted(kept), held));
    }
    let rows: Vec<(String, T)> = all.iter().map(|r| (natural(r), r.clone())).collect();
    dev.replace_rows(tbl, &rows)?;
    dev.mark_synced(name, total.unwrap_or(all.len() as u64), None)?;
    let n = all.len();
    Ok((sorted(all), Outcome::Full { rows: n, why }))
}

/// The chat copy (`chats.list`: ids rising, newest first, `before`):
/// pages until an id at or below the newest kept; when the phone's `kept`
/// moved by more than the new messages (it pruned, it was cleared), it is
/// read whole. Above the cap the newest are kept and the incremental read
/// still works (it compares the phone's counts). `fetch(before, limit)` →
/// (messages, next, kept). Returns the kept messages, newest first.
pub fn sync_chats(
    dev: &Device,
    ask: Ask,
    page: u64,
    cap: usize,
    fetch: &mut FetchChats<'_>,
) -> Result<(Vec<ChatMessage>, Outcome), SyncError> {
    let full = ask.full();
    let st = dev.state(source::CHATS)?;
    let kept = dev.chats()?;
    let newest = kept.iter().map(|c| c.id).max().unwrap_or(0);
    if !full && st.complete && !kept.is_empty() {
        let mut new: Vec<ChatMessage> = Vec::new();
        let mut before = 0u64;
        let mut requests = 0;
        let mut phone = None;
        loop {
            let limit = if requests == 0 {
                FIRST_PAGE.min(page)
            } else {
                page
            };
            let (p, next, k) = fetch(before, limit).map_err(SyncError::Phone)?;
            requests += 1;
            phone = phone.or(k);
            let reached = p.iter().any(|c| c.id <= newest);
            new.extend(p.into_iter().filter(|c| c.id > newest));
            match next {
                Some(n) if !reached && (before == 0 || n < before) && new.len() < cap => before = n,
                _ => break,
            }
        }
        if phone == Some(st.count + new.len() as u64) {
            let n = new.len();
            let rows: Vec<(String, ChatMessage)> =
                new.iter().map(|c| (c.id.to_string(), c.clone())).collect();
            dev.put_rows(Tbl::Chat, &rows)?;
            let mut all = new;
            all.extend(kept);
            if all.len() > cap {
                let dropped = all.split_off(cap);
                dev.delete_rows(Tbl::Chat, dropped.iter().map(|c| c.id.to_string()))?;
            }
            dev.mark_synced(source::CHATS, phone.unwrap_or(0), None)?;
            return Ok((
                all,
                Outcome::Incremental {
                    new: n,
                    deleted: 0,
                    requests,
                },
            ));
        }
    }
    let why = if full {
        "asked"
    } else if st.complete {
        "count"
    } else {
        "first"
    };
    let mut all: Vec<ChatMessage> = Vec::new();
    let mut before = 0u64;
    let mut phone = None;
    loop {
        let (p, next, k) = fetch(before, page).map_err(SyncError::Phone)?;
        phone = phone.or(k);
        all.extend(p);
        match next {
            Some(n) if (before == 0 || n < before) && all.len() < cap => before = n,
            _ => break,
        }
    }
    all.truncate(cap);
    if let Some(k) = phone
        && all.len() as u64 != k.min(cap as u64)
    {
        return Err(SyncError::Phone(
            "the chat copy changed while it was read: read it again".into(),
        ));
    }
    if !dev.accept_whole(source::CHATS, kept.len(), all.len(), ask.explicit())? {
        let held = Outcome::Held {
            read: all.len(),
            kept: kept.len(),
        };
        return Ok((kept, held));
    }
    let rows: Vec<(String, ChatMessage)> =
        all.iter().map(|c| (c.id.to_string(), c.clone())).collect();
    dev.replace_rows(Tbl::Chat, &rows)?;
    dev.mark_synced(source::CHATS, phone.unwrap_or(0), None)?;
    let n = all.len();
    Ok((all, Outcome::Full { rows: n, why }))
}
