//! The cache against the fake phone and its fake companion: a first sync
//! reads everything, the next only what is new (the companion's requests
//! counted); deletes and edits on the phone; RCS (Google Messages' read and
//! the chat copy); contacts and the call log; no plaintext in the file; a
//! moved row; the keyring missing, locked or losing the key; clear and
//! forget; a damaged file; a migration; many threads at once.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_cache::keyring::{KeyError, Keyring as _, Memory, Mode};
use buddy_cache::store::Tbl;
use buddy_cache::sync::{self, Outcome, SyncError};
use buddy_cache::{Cache, Device, Error, Label, MsgKey, Off, device_id, source};
use buddy_companion::Session;
use buddy_companion::setup::{self, Trust};
use buddy_device::Device as Phone_;
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use buddy_messages::{Contact, Message, Thread};
use serde_json::{Value, json};

const DEV: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

/// Words that must never be in the file as they are.
const NAME: &str = "Zebedee Quartermaine";
const NUMBER: &str = "+15559871234";
const SECRET: &str = "pineapple-rendezvous-at-noon";

fn tmp(n: &str) -> PathBuf {
    let d = buddy_fake::scratch::shared(format!("buddy-cache-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn connect(f: &FakeServer, id: u64) -> Session {
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let t = Transport {
        serial: "C1".into(),
        transport_id: Some(id),
    };
    let d = Phone_::open(&adb, &t, &Ctl::timeout(Duration::from_secs(5))).unwrap();
    let i = setup::find(&d, DEV).unwrap();
    let token = buddy_companion::Token::generate();
    setup::start(&d, &i, &token).unwrap();
    setup::connect(&d, &i, &token, "test", Duration::from_secs(5)).unwrap()
}

fn msg(kind: &str, id: u64, date: u64, thread: u64, body: &str) -> Value {
    json!({"kind": kind, "id": id, "date": date, "box": "inbox", "address": NUMBER,
           "body": body, "status": "complete", "thread_id": thread})
}

/// The phone's store: conversations of messages (any order given), the
/// threads list made from them as Android counts (newest first).
fn set_store(f: &FakeServer, id: u64, store: &BTreeMap<u64, Vec<Value>>) {
    let p = f.phone(id);
    let mut p = p.lock().unwrap();
    let c = p.companion.as_mut().unwrap();
    c.messages.clear();
    let mut threads = Vec::new();
    for (t, msgs) in store {
        let mut m = msgs.clone();
        let key = |m: &Value| {
            (
                m["date"].as_u64().unwrap(),
                u8::from(m["kind"] == "sms"),
                m["id"].as_u64().unwrap(),
            )
        };
        m.sort_by_key(|x| std::cmp::Reverse(key(x)));
        let date = m.first().map(|x| x["date"].as_u64().unwrap()).unwrap_or(0);
        threads.push(
            json!({"id": t, "date": date, "message_count": m.len(), "unread_count": 0,
            "snippet": "…", "recipients": [{"address": NUMBER, "name": NAME}]}),
        );
        c.messages.insert(*t, m);
    }
    threads.sort_by_key(|t| std::cmp::Reverse(t["date"].as_u64().unwrap()));
    c.threads = threads;
}

fn requests(f: &FakeServer, id: u64) -> Vec<String> {
    let p = f.phone(id);
    let p = p.lock().unwrap();
    p.companion
        .as_ref()
        .unwrap()
        .requests
        .iter()
        .map(|(m, _)| m.clone())
        .filter(|m| !matches!(m.as_str(), "ping" | "subscribe" | "status"))
        .collect()
}

fn reset_requests(f: &FakeServer, id: u64) {
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .requests
        .clear();
}

/// The Messages worker's sync, as src/messages.rs does it: the list, then
/// each conversation whose fingerprint moved.
fn sync_all(s: &Session, dev: &Device, full: bool) -> Vec<(u64, Outcome)> {
    let mut live = Vec::new();
    let mut offset = 0;
    loop {
        let v = s
            .call(
                "threads.list",
                json!({"offset": offset, "limit": 250}),
                Duration::from_secs(10),
            )
            .unwrap();
        for t in v["threads"].as_array().unwrap() {
            live.push((
                Thread::parse(t).unwrap(),
                t["message_count"].as_u64().unwrap_or(0),
            ));
        }
        match v["next_offset"].as_u64() {
            Some(n) => offset = n,
            None => break,
        }
    }
    let due = sync::apply_threads(dev, &live, sync::Listing::Complete).unwrap();
    let due: Vec<(u64, u64, u64)> = if full {
        live.iter().map(|(t, c)| (t.id, t.date, *c)).collect()
    } else {
        due
    };
    let mut out = Vec::new();
    for (t, date, count) in due {
        let mut fetch = |before: Option<&MsgKey>, limit: u64| {
            let mut p = json!({"thread_id": t, "limit": limit});
            if let Some(b) = before {
                p["before"] = json!({"date": b.date, "kind": b.kind, "id": b.id});
            }
            let v = s
                .call("messages.list", p, Duration::from_secs(10))
                .map_err(|e| e.to_string())?;
            let page: Vec<Message> = v["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Message::parse)
                .collect();
            let next = v.get("next").filter(|n| !n.is_null()).map(|n| MsgKey {
                date: n["date"].as_u64().unwrap(),
                kind: n["kind"].as_str().unwrap().into(),
                id: n["id"].as_u64().unwrap(),
            });
            Ok((page, next))
        };
        out.push((
            t,
            sync::sync_thread(
                dev,
                t,
                date,
                count,
                if full {
                    sync::How::Full
                } else {
                    sync::How::Changed
                },
                500,
                &mut fetch,
            )
            .unwrap(),
        ));
    }
    out
}

fn label() -> Label {
    Label {
        model: "Pixel Test".into(),
        serialno: "SER123".into(),
    }
}

/// A cache whose confirming reads need no wait (the 30-s rule has tests
/// of its own: `a_confirming_read_must_come_later`).
fn cache(dir: &std::path::Path, k: &Arc<Memory>) -> Cache {
    let c = Cache::new(dir.to_path_buf(), k.clone());
    c.set_confirm_after_ms(0);
    c
}

fn file_bytes(dev: &Device) -> Vec<u8> {
    let mut all = Vec::new();
    for f in buddy_cache::store::files(&dev.path()) {
        if let Ok(b) = std::fs::read(&f) {
            all.extend(b);
        }
    }
    all
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// 3 conversations of 40, 3 and 700 messages (two pages); a first sync reads
/// them whole; the next reads the list only; one new message reads one
/// short page of its conversation.
#[test]
fn first_sync_is_full_then_only_what_is_new() {
    let f = FakeServer::start();
    let id = f.add_phone("C1", Phone::default().with_companion(FakeCompanion::new()));
    let mut store = BTreeMap::new();
    store.insert(
        5,
        (1..=40)
            .map(|i| msg("sms", i, 1_000 + i, 5, "hello"))
            .collect::<Vec<_>>(),
    );
    store.insert(
        6,
        (41..=43)
            .map(|i| msg("sms", i, 2_000 + i, 6, SECRET))
            .collect(),
    );
    store.insert(
        7,
        (100..800)
            .map(|i| msg("sms", i, 10_000 + i, 7, "x"))
            .collect(),
    );
    set_store(&f, id, &store);
    let s = connect(&f, id);
    let k = Memory::new();
    let dir = tmp("first");
    let c = cache(&dir, &k);
    let dev = c.open(&device_id("SER123", "aid1"), &label()).unwrap();
    reset_requests(&f, id);
    let out = sync_all(&s, &dev, false);
    assert_eq!(out.len(), 3);
    assert!(
        out.iter()
            .all(|(_, o)| matches!(o, Outcome::Full { why: "first", .. })),
        "{out:?}"
    );
    assert_eq!(dev.messages(7).unwrap().len(), 700);
    assert_eq!(dev.messages(5).unwrap().len(), 40);
    let first = requests(&f, id);
    assert_eq!(
        first.iter().filter(|m| *m == "messages.list").count(),
        4,
        "{first:?}"
    );
    // nothing new: the list only
    reset_requests(&f, id);
    let out = sync_all(&s, &dev, false);
    assert!(out.is_empty(), "{out:?}");
    assert_eq!(requests(&f, id), ["threads.list"]);
    // one new message in the long conversation: one short page
    store
        .get_mut(&7)
        .unwrap()
        .push(msg("sms", 900, 20_000, 7, "new one"));
    set_store(&f, id, &store);
    reset_requests(&f, id);
    let out = sync_all(&s, &dev, false);
    assert_eq!(
        out,
        [(
            7,
            Outcome::Incremental {
                new: 1,
                deleted: 0,
                requests: 1
            }
        )]
    );
    let r = requests(&f, id);
    assert_eq!(r, ["threads.list", "messages.list"]);
    let p = f.phone(id);
    let limit = p
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .requests
        .last()
        .unwrap()
        .1["limit"]
        .clone();
    assert_eq!(limit, json!(sync::FIRST_PAGE), "a short first page");
    let m = dev.messages(7).unwrap();
    assert_eq!(m.len(), 701);
    assert_eq!(
        m.last().unwrap().body,
        "new one",
        "oldest first, the new one last"
    );
    // the cache reopened (a new run): the same, no read needed
    drop(dev);
    drop(c);
    let c2 = cache(&dir, &k);
    let dev2 = c2.open(&device_id("SER123", "aid1"), &label()).unwrap();
    assert_eq!(dev2.messages(7).unwrap().len(), 701);
    assert_eq!(dev2.threads().unwrap().len(), 3);
}

/// A message deleted on the phone, one edited (its status), a whole
/// conversation deleted: the cache follows.
#[test]
fn deletes_and_edits_on_the_phone() {
    let f = FakeServer::start();
    let id = f.add_phone("C1", Phone::default().with_companion(FakeCompanion::new()));
    let mut store = BTreeMap::new();
    store.insert(
        5,
        (1..=120)
            .map(|i| msg("sms", i, 1_000 + i, 5, "a"))
            .collect::<Vec<_>>(),
    );
    store.insert(
        6,
        (200..=203)
            .map(|i| msg("mms", i, 2_000 + i, 6, "b"))
            .collect(),
    );
    set_store(&f, id, &store);
    let s = connect(&f, id);
    let k = Memory::new();
    let c = cache(&tmp("del"), &k);
    let dev = c.open(&device_id("S", "a"), &label()).unwrap();
    sync_all(&s, &dev, false);
    // an old message deleted (outside the newest page): the count tells
    store.get_mut(&5).unwrap().retain(|m| m["id"] != 2);
    // a new one in the same conversation, and the newest's status changed
    store
        .get_mut(&5)
        .unwrap()
        .push(msg("sms", 900, 5_000, 5, "new"));
    for m in store.get_mut(&5).unwrap().iter_mut() {
        if m["id"] == 120 {
            m["status"] = json!("failed");
        }
    }
    set_store(&f, id, &store);
    let out = sync_all(&s, &dev, false);
    assert_eq!(out.len(), 1);
    // (one new, one gone far back: the count does not move by the one new
    // message the short page found - read whole)
    assert!(
        matches!(out[0].1, Outcome::Full { why: "count", .. }),
        "{out:?}"
    );
    let m = dev.messages(5).unwrap();
    assert_eq!(
        m.len(),
        120,
        "{out:?} {:?}",
        m.iter().map(|x| x.id).collect::<Vec<_>>()
    );
    assert!(!m.iter().any(|x| x.id == 2), "the deleted one is gone");
    assert_eq!(m.iter().find(|x| x.id == 120).unwrap().status, "failed");
    // a recent message deleted: found in the window read, no whole read
    store.get_mut(&5).unwrap().retain(|m| m["id"] != 900);
    store
        .get_mut(&5)
        .unwrap()
        .push(msg("sms", 901, 6_000, 5, "newer"));
    store
        .get_mut(&5)
        .unwrap()
        .push(msg("sms", 902, 6_001, 5, "newest"));
    set_store(&f, id, &store);
    let out = sync_all(&s, &dev, false);
    assert_eq!(
        out,
        [(
            5,
            Outcome::Incremental {
                new: 2,
                deleted: 1,
                requests: 1
            }
        )]
    );
    let m = dev.messages(5).unwrap();
    assert!(!m.iter().any(|x| x.id == 900));
    assert_eq!(m.len(), 121);
    // a conversation deleted
    store.remove(&6);
    set_store(&f, id, &store);
    sync_all(&s, &dev, false);
    // (kept after one listing that lacks it - a glitch, a listing read
    // while conversations moved; the second one deletes it)
    assert!(dev.thread(6).unwrap().is_some());
    sync_all(&s, &dev, false);
    assert!(dev.thread(6).unwrap().is_none());
    assert!(dev.messages(6).unwrap().is_empty());
    // a full re-check reads all and agrees
    let out = sync_all(&s, &dev, true);
    assert!(
        out.iter()
            .all(|(_, o)| matches!(o, Outcome::Full { why: "asked", .. }))
    );
    assert_eq!(dev.messages(5).unwrap().len(), 121);
}

/// RCS: Google Messages' read (its rcs messages) kept and given back; the
/// chat copy kept and read incrementally by id.
#[test]
fn rcs_rows_are_kept() {
    let k = Memory::new();
    let c = cache(&tmp("rcs"), &k);
    let dev = c.open(&device_id("S", "rcs"), &label()).unwrap();
    assert!(dev.bugle().unwrap().is_none(), "never read");
    let th = buddy_messages::bugle::BugleThread {
        thread: Thread {
            id: buddy_messages::bugle::ID_BIT | 3,
            date: 9,
            unread: 0,
            snippet: SECRET.into(),
            title: NAME.into(),
            addresses: vec![NUMBER.into()],
        },
        sms: 1,
        mms: 0,
        rcs: 2,
        sms_thread_id: 5,
    };
    let m = |kind: &str, id: u64, body: &str| Message {
        kind: kind.into(),
        id,
        date: id * 10,
        folder: "inbox".into(),
        address: NUMBER.into(),
        body: body.into(),
        status: String::new(),
        attachments: vec![buddy_messages::model::Attachment::Picture],
        thread_id: th.thread.id,
        part_ids: vec![4],
    };
    let mut msgs = std::collections::HashMap::new();
    msgs.insert(
        th.thread.id,
        vec![
            m("rcs", 2, SECRET),
            m("sms", 1, "plain sms"),
            m("rcs", 3, "chat"),
        ],
    );
    let counts = buddy_messages::bugle::Counts {
        conversations: 1,
        rcs: 2,
        sms: 1,
        ..Default::default()
    };
    let b = buddy_messages::bugle::Bugle::from_parts(vec![th.clone()], msgs, counts.clone());
    dev.put_bugle(&b, false).unwrap();
    let back = dev.bugle().unwrap().unwrap();
    assert_eq!(back.threads, vec![th.clone()]);
    assert_eq!(back.counts, counts);
    let got = back.messages(th.thread.id);
    assert_eq!(got.iter().map(|x| x.id).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(got.iter().filter(|x| x.kind == "rcs").count(), 2);
    assert_eq!(
        got[1].attachments,
        vec![buddy_messages::model::Attachment::Picture]
    );
    assert!(!contains(&file_bytes(&dev), SECRET));
    assert!(!contains(&file_bytes(&dev), NAME));

    // the chat copy: ids rising, newest first; the phone's "kept" count
    let chat = |i: u64| {
        json!({"id": i, "app": "com.google.android.apps.messaging",
               "conversation": "0123456789abcdef0123456789abcdef", "title": NAME,
               "sender": NAME, "text": format!("{SECRET} {i}"), "when": i * 1000, "group": false})
    };
    let mut phone: Vec<Value> = (1..=120).rev().map(chat).collect();
    let asked = std::cell::Cell::new(0usize);
    let fetch_from = |phone: &Vec<Value>| chat_fetch(phone.clone(), &asked);
    let (all, o) =
        sync::sync_chats(&dev, sync::Ask::Auto, 100, 5000, &mut fetch_from(&phone)).unwrap();
    assert_eq!(all.len(), 120);
    assert!(matches!(o, Outcome::Full { why: "first", .. }));
    assert_eq!(asked.get(), 2);
    phone.insert(0, chat(121));
    asked.set(0);
    let (all, o) =
        sync::sync_chats(&dev, sync::Ask::Auto, 100, 5000, &mut fetch_from(&phone)).unwrap();
    assert_eq!(all.len(), 121);
    assert_eq!(all[0].id, 121);
    assert_eq!(
        o,
        Outcome::Incremental {
            new: 1,
            deleted: 0,
            requests: 1
        }
    );
    assert_eq!(asked.get(), 1);
    // the companion pruned the oldest: kept no longer adds up - read whole
    phone.truncate(100);
    let (all, o) =
        sync::sync_chats(&dev, sync::Ask::Auto, 100, 5000, &mut fetch_from(&phone)).unwrap();
    assert!(matches!(o, Outcome::Full { why: "count", .. }));
    assert_eq!(all.len(), 100);
    assert_eq!(dev.chats().unwrap().len(), 100);
    assert!(!contains(&file_bytes(&dev), SECRET));
}

/// Contacts replaced whole; the call log read incrementally with the
/// fake's calls.list, a deleted call reads it whole.
#[test]
fn contacts_and_the_call_log() {
    let f = FakeServer::start();
    let mut fc = FakeCompanion::new();
    fc.revision = 5;
    fc.contacts = vec![
        json!({"id": 1, "name": NAME, "starred": true, "numbers": [{"number": NUMBER, "normalized": NUMBER, "type": "mobile"}]}),
        json!({"id": 2, "name": "Bo", "starred": false, "numbers": []}),
    ];
    let call = |i: u64| {
        json!({"id": i, "number": NUMBER, "name": NAME, "type": "incoming", "date": 1_000 * i,
               "duration": 5, "presentation": "allowed", "sim_slot": 0, "account": "a1", "video": false})
    };
    fc.calls = Some((1..=700).rev().map(call).collect());
    let id = f.add_phone("C1", Phone::default().with_companion(fc));
    let s = connect(&f, id);
    let k = Memory::new();
    let c = cache(&tmp("calls"), &k);
    let dev = c.open(&device_id("S", "calls"), &label()).unwrap();
    // contacts
    let v = s
        .call("contacts.list", json!({}), Duration::from_secs(5))
        .unwrap();
    let list: Vec<Contact> = v["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Contact::parse)
        .collect();
    dev.replace_contacts(&list, false).unwrap();
    assert_eq!(dev.contacts().unwrap(), list, "the phone's order kept");
    assert!(dev.state(source::CONTACTS).unwrap().complete);
    dev.replace_contacts(&list[1..], false).unwrap();
    assert_eq!(
        dev.contacts().unwrap().len(),
        1,
        "a contact deleted on the phone goes"
    );
    // the call log: rows of (id, date) keyed JSON
    let key = |v: &Value| (v["id"].as_u64().unwrap(), v["date"].as_u64().unwrap());
    let calls = sync::Keyed {
        tbl: Tbl::Call,
        name: source::CALLS,
        page: 500,
        cap: 100_000,
        key: &key,
    };
    reset_requests(&f, id);
    let (all, o) = sync::sync_keyed(&dev, &calls, sync::Ask::Auto, &mut calls_fetch(&s)).unwrap();
    assert_eq!(all.len(), 700);
    assert!(matches!(o, Outcome::Full { why: "first", .. }));
    assert_eq!(requests(&f, id), ["calls.list", "calls.list"]);
    // two new calls: one short page
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let calls = p.companion.as_mut().unwrap().calls.as_mut().unwrap();
        calls.insert(0, call(701));
        calls.insert(0, call(702));
    }
    reset_requests(&f, id);
    let (all, o) = sync::sync_keyed(&dev, &calls, sync::Ask::Auto, &mut calls_fetch(&s)).unwrap();
    assert_eq!(
        o,
        Outcome::Incremental {
            new: 2,
            deleted: 0,
            requests: 1
        }
    );
    assert_eq!(all.len(), 702);
    assert_eq!(all[0]["id"], 702, "newest first");
    assert_eq!(requests(&f, id), ["calls.list"]);
    // a call deleted on the phone: the total tells
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        let calls = p.companion.as_mut().unwrap().calls.as_mut().unwrap();
        calls.retain(|c| c["id"] != 10);
    }
    let (all, o) = sync::sync_keyed(&dev, &calls, sync::Ask::Auto, &mut calls_fetch(&s)).unwrap();
    assert!(matches!(o, Outcome::Full { why: "count", .. }), "{o:?}");
    assert_eq!(all.len(), 701);
    assert!(!all.iter().any(|c| c["id"] == 10));
    let bytes = file_bytes(&dev);
    assert!(!contains(&bytes, NAME) && !contains(&bytes, NUMBER));
}

/// The raw files (database, log, shared memory) never hold a name, a
/// number or a text as it is - nor its JSON field names.
#[test]
fn no_plaintext_in_the_file() {
    let f = FakeServer::start();
    let id = f.add_phone("C1", Phone::default().with_companion(FakeCompanion::new()));
    let mut store = BTreeMap::new();
    store.insert(
        5,
        (1..=50)
            .map(|i| msg("sms", i, 1_000 + i, 5, SECRET))
            .collect::<Vec<_>>(),
    );
    set_store(&f, id, &store);
    let s = connect(&f, id);
    let k = Memory::new();
    let c = cache(&tmp("plain"), &k);
    let dev = c.open(&device_id("SER123", "plain"), &label()).unwrap();
    sync_all(&s, &dev, false);
    dev.replace_contacts(
        &[Contact {
            id: 1,
            name: NAME.into(),
            starred: false,
            numbers: vec![(NUMBER.into(), NUMBER.into(), "mobile".into())],
        }],
        false,
    )
    .unwrap();
    let bytes = file_bytes(&dev);
    assert!(bytes.len() > 4096);
    for needle in [
        NAME,
        NUMBER,
        SECRET,
        "5559871234",
        "Zebedee",
        "pineapple",
        "\"body\"",
        "Pixel Test",
        "SER123",
    ] {
        assert!(
            !contains(&bytes, needle),
            "{needle:?} is in the file as it is"
        );
    }
    // (and it reads back)
    assert_eq!(dev.messages(5).unwrap()[0].body, SECRET);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(dev.path()).unwrap().permissions().mode();
        assert_eq!(m & 0o777, 0o600, "{m:o}");
        let d = std::fs::metadata(dev.path().parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(d & 0o777, 0o700, "{d:o}");
        let wal = buddy_cache::store::files(&dev.path())[1].clone();
        let w = std::fs::metadata(&wal).unwrap().permissions().mode();
        assert_eq!(w & 0o077, 0, "the log is the user's only: {w:o}");
    }
}

/// A row copied over another row's key, or into another table: it does not
/// authenticate - the file is deleted and the next open starts empty.
#[test]
fn a_moved_row_fails_authentication() {
    for how in ["other id", "other table"] {
        let k = Memory::new();
        let c = cache(&tmp(&format!("moved-{}", how.replace(' ', ""))), &k);
        let id = device_id("S", how);
        let dev = c.open(&id, &label()).unwrap();
        let mk = |t: u64| CachedThreadRow::make(t);
        dev.put_threads(&[mk(1), mk(2)]).unwrap();
        assert_eq!(dev.threads().unwrap().len(), 2);
        dev.with_raw(|c| match how {
            // thread 1's blob under thread 2's row key
            "other id" => c
                .execute_batch(
                    "UPDATE items SET blob = (SELECT blob FROM items WHERE tbl = 1 ORDER BY rk LIMIT 1)
                     WHERE tbl = 1 AND rk = (SELECT rk FROM items WHERE tbl = 1 ORDER BY rk DESC LIMIT 1)",
                )
                .unwrap(),
            // a thread row moved into the contacts' table
            _ => c
                .execute_batch("UPDATE items SET tbl = 3 WHERE tbl = 1 AND rk = (SELECT rk FROM items WHERE tbl = 1 LIMIT 1)")
                .unwrap(),
        })
        .unwrap();
        let r = match how {
            "other id" => dev.threads().map(|_| ()),
            _ => dev.contacts().map(|_| ()),
        };
        assert!(matches!(r, Err(Error::Wiped(_))), "{how}: {r:?}");
        assert!(!dev.path().exists(), "{how}: the file is deleted");
        assert_eq!(dev.threads(), Err(Error::Gone), "the handle is stale");
        // open again: empty, the same key
        let dev = c.open(&id, &label()).unwrap();
        assert!(dev.threads().unwrap().is_empty());
    }
}

type ChatPage = (
    Vec<buddy_messages::chats::ChatMessage>,
    Option<u64>,
    Option<u64>,
);

/// The fake chat copy's `chats.list`, counting its calls.
fn chat_fetch(
    phone: Vec<Value>,
    asked: &std::cell::Cell<usize>,
) -> impl FnMut(u64, u64) -> Result<ChatPage, String> + '_ {
    move |before, limit| {
        asked.set(asked.get() + 1);
        let rest: Vec<&Value> = phone
            .iter()
            .filter(|m| before == 0 || m["id"].as_u64().unwrap() < before)
            .collect();
        let page: Vec<buddy_messages::chats::ChatMessage> = rest
            .iter()
            .take(limit as usize)
            .filter_map(|v| buddy_messages::chats::ChatMessage::parse(v))
            .collect();
        let next = (rest.len() > limit as usize).then(|| page.last().unwrap().id);
        Ok((page, next, Some(phone.len() as u64)))
    }
}

type CallPage = (Vec<Value>, Option<u64>, Option<u64>);

/// The companion's `calls.list` as rows.
fn calls_fetch(s: &Session) -> impl FnMut(u64, u64) -> Result<CallPage, String> + '_ {
    move |offset, limit| {
        let v = s
            .call(
                "calls.list",
                json!({"offset": offset, "limit": limit}),
                Duration::from_secs(5),
            )
            .map_err(|e| e.to_string())?;
        Ok((
            v["calls"].as_array().unwrap().clone(),
            v["total"].as_u64(),
            v["next_offset"].as_u64(),
        ))
    }
}

struct CachedThreadRow;
impl CachedThreadRow {
    fn make(t: u64) -> buddy_cache::CachedThread {
        buddy_cache::CachedThread {
            thread: Thread {
                id: t,
                date: t,
                unread: 0,
                snippet: SECRET.into(),
                title: NAME.into(),
                addresses: vec![NUMBER.into()],
            },
            ..Default::default()
        }
    }
}

/// No keyring: no cache, and no file. A locked one: the same, said so.
/// The key lost: the file is deleted and the cache starts empty.
#[test]
fn keyring_missing_locked_or_losing_the_key() {
    let k = Memory::new();
    let dir = tmp("keyring");
    let c = cache(&dir, &k);
    let id = device_id("S", "kr");
    k.set_mode(Mode::Gone);
    assert!(matches!(
        c.open(&id, &label()),
        Err(Off::Keyring(KeyError::Unavailable(_)))
    ));
    k.set_mode(Mode::Locked);
    let e = c.open(&id, &label()).unwrap_err();
    assert!(matches!(e, Off::Keyring(KeyError::Locked(_))), "{e:?}");
    assert!(e.to_string().contains("locked"));
    assert!(
        !dir.join(format!("{id}.db")).exists(),
        "no file without a key"
    );
    // a disabled cache never touches the keyring
    let d = Cache::disabled(dir.clone(), "privacy mode is on");
    assert_eq!(
        d.open(&id, &label()).unwrap_err(),
        Off::Disabled("privacy mode is on".into())
    );
    // the real thing
    k.set_mode(Mode::Open);
    let dev = c.open(&id, &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    assert_eq!(k.accounts(), [buddy_cache::account(&id)]);
    let key_hex = k.get_key_for_test(&buddy_cache::account(&id));
    assert_eq!(key_hex.len(), 64);
    assert!(
        !contains(&file_bytes(&dev), &key_hex),
        "the key is not in the file"
    );
    drop(dev);
    // (the first "process" ends: its lock goes with it)
    drop(c);
    // the key lost (a keyring reset) - a new process opens: wiped, empty
    k.lose(&buddy_cache::account(&id));
    let c2 = cache(&dir, &k);
    let dev = c2.open(&id, &label()).unwrap();
    assert!(
        dev.threads().unwrap().is_empty(),
        "the old file is unreadable: wiped"
    );
    dev.put_threads(&[CachedThreadRow::make(2)]).unwrap();
    drop(dev);
    drop(c2);
    // another key in the keyring: the check fails, wiped
    k.replace(&buddy_cache::account(&id), &[b'a'; 64]);
    let c3 = cache(&dir, &k);
    let dev = c3.open(&id, &label()).unwrap();
    assert!(dev.threads().unwrap().is_empty());
}

trait KeyForTest {
    fn get_key_for_test(&self, a: &str) -> String;
}
impl KeyForTest for Memory {
    fn get_key_for_test(&self, a: &str) -> String {
        String::from_utf8(self.get_key(a).unwrap().unwrap()).unwrap()
    }
}

/// Clear: the key out of the keyring, the files gone, the handle stale.
/// Clear all. Forget by serial (a Wi-Fi phone forgotten).
#[test]
fn clear_and_forget() {
    let k = Memory::new();
    let dir = tmp("clear");
    let c = cache(&dir, &k);
    let a = device_id("A", "1");
    let b = device_id("B", "2");
    let da = c
        .open(
            &a,
            &Label {
                model: "A".into(),
                serialno: "SA".into(),
            },
        )
        .unwrap();
    let db = c
        .open(
            &b,
            &Label {
                model: "B".into(),
                serialno: "SB".into(),
            },
        )
        .unwrap();
    da.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    db.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    let list = c.list();
    assert_eq!(list.len(), 2);
    assert!(
        list.iter()
            .any(|x| x.label.as_ref().is_some_and(|l| l.serialno == "SA"))
    );
    c.clear(&a).unwrap();
    assert_eq!(da.threads(), Err(Error::Gone));
    assert!(!da.path().exists());
    assert!(
        buddy_cache::store::files(&da.path())
            .iter()
            .all(|f| !f.exists())
    );
    assert_eq!(k.accounts(), [buddy_cache::account(&b)], "its key is gone");
    // another process (a second window): the lock keeps it from the open
    // phone - its label is not read, nothing opened twice
    let c2 = cache(&dir, &k);
    let l = c2.list();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].label, None, "locked by the first window");
    assert!(matches!(c2.open(&b, &label()), Err(Off::Busy(w)) if w.contains("another window")));
    // it forgets the phone: the first window's handle notices (its file
    // went; Windows deletes no file another process has open)
    #[cfg(unix)]
    {
        c2.forget(&b).unwrap();
        assert!(c2.list().is_empty());
        assert!(k.accounts().is_empty());
        assert_eq!(
            db.threads(),
            Err(Error::Gone),
            "another Cache's handle: its file is gone"
        );
        // forgotten: not made again this run, by that window
        assert!(matches!(c2.open(&b, &label()), Err(Off::Disabled(_))));
        c2.unforget(&b);
    }
    drop((da, db, c, c2));
    // a new process lists what is on disk, labels read
    #[cfg(not(unix))]
    {
        let c2 = cache(&dir, &k);
        assert_eq!(c2.list()[0].label.as_ref().unwrap().model, "B");
        c2.forget(&b).unwrap();
    }
    // clear all
    let c = cache(&dir, &k);
    let d1 = c.open(&a, &label()).unwrap();
    d1.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    let (n, errs) = c.clear_all();
    assert_eq!((n, errs.len()), (1, 0));
    assert!(c.list().is_empty());
    // a keyring that is locked: the files still go, the key's failure said
    let d1 = c.open(&a, &label()).unwrap();
    d1.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    k.set_mode(Mode::Locked);
    let e = c.clear(&a).unwrap_err();
    assert!(e.contains("files are deleted"), "{e}");
    assert!(!d1.path().exists());
}

/// A file that is not a database, a cut one, one of another program: the
/// open deletes it and starts empty.
#[test]
fn a_damaged_file_is_wiped() {
    let k = Memory::new();
    let dir = tmp("corrupt");
    let id = device_id("S", "corrupt");
    {
        let c = cache(&dir, &k);
        let dev = c.open(&id, &label()).unwrap();
        dev.put_threads(&(1..200).map(CachedThreadRow::make).collect::<Vec<_>>())
            .unwrap();
    }
    let path = dir.join(format!("{id}.db"));
    // checkpointed into the file, then its pages overwritten
    {
        let c = cache(&dir, &k);
        let dev = c.open(&id, &label()).unwrap();
        dev.with_raw(|c| c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap());
    }
    let mut b = std::fs::read(&path).unwrap();
    assert!(b.len() > 8192);
    for x in b[4096..].iter_mut() {
        *x = 0xa5;
    }
    std::fs::write(&path, &b).unwrap();
    for f in &buddy_cache::store::files(&path)[1..] {
        let _ = std::fs::remove_file(f);
    }
    let c = cache(&dir, &k);
    let dev = c.open(&id, &label()).unwrap();
    assert!(dev.threads().unwrap().is_empty(), "wiped, empty");
    // garbage from the start
    drop(dev);
    c.clear(&id).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&path, b"SQLite format 3\0this is not a database at all").unwrap();
    let dev = c.open(&id, &label()).unwrap();
    assert!(dev.threads().unwrap().is_empty());
    assert_eq!(dev.version().unwrap(), buddy_cache::store::SCHEMA);
}

/// A file of 0.3.0's first format (schema 2, rows sealed without their
/// group bound) is taken to schema 3: every row opened and sealed again,
/// the manifests made; its rows read as before. A schema-1 file (no rows)
/// opens too.
#[test]
fn schema_2_is_migrated() {
    let k = Memory::new();
    let dir = tmp("migrate");
    let id = device_id("S", "mig");
    let master = [b'7'; 64];
    k.replace(&buddy_cache::account(&id), &master);
    let m = buddy_cache::crypto::Master::from_hex(&master).unwrap();
    let msg = |i: u64| {
        serde_json::to_value(Message {
            kind: "sms".into(),
            id: i,
            date: i,
            body: format!("m{i}"),
            thread_id: 5,
            ..Default::default()
        })
        .unwrap()
    };
    let row = serde_json::to_value(CachedThreadRow::make(5)).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    buddy_cache::store::create_v1(
        &dir.join(format!("{id}.db")),
        &id,
        &m,
        &[
            (Tbl::Thread, "5", None, row),
            (Tbl::Message, "sms:1", Some("t:5"), msg(1)),
            (Tbl::Message, "sms:2", Some("t:5"), msg(2)),
        ],
    )
    .unwrap();
    let c = cache(&dir, &k);
    let dev = c.open(&id, &label()).unwrap();
    assert_eq!(dev.version().unwrap(), buddy_cache::store::SCHEMA);
    let m = dev.messages(5).unwrap();
    assert_eq!(
        m.iter().map(|x| x.body.as_str()).collect::<Vec<_>>(),
        ["m1", "m2"]
    );
    assert_eq!(dev.threads().unwrap().len(), 1);
    // (and now bound: moved to another conversation, it does not open)
    let other = device_id("S", "mig2");
    std::fs::create_dir_all(&dir).unwrap();
    buddy_cache::store::create_at(&dir.join(format!("{other}.db")), 1).unwrap();
    k.replace(&buddy_cache::account(&other), &[b'b'; 64]);
    let dev = c.open(&other, &label()).unwrap();
    assert_eq!(dev.version().unwrap(), buddy_cache::store::SCHEMA);
}

/// Many threads read and write one phone's file while another clears it
/// and opens it again: every call ends (no deadlock), the errors are
/// Gone or nothing, and the file is usable afterwards.
#[test]
fn concurrent_use_and_clear() {
    let k = Memory::new();
    let dir = tmp("conc");
    let c = cache(&dir, &k);
    let id = device_id("S", "conc");
    c.open(&id, &label()).unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut hs = Vec::new();
    for w in 0..4u64 {
        let (c, id, stop) = (c.clone(), id.clone(), stop.clone());
        hs.push(std::thread::spawn(move || {
            let mut n = 0u64;
            let mut gone = 0u64;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let dev = match c.open(&id, &label()) {
                    Ok(d) => d,
                    Err(e) => panic!("{e}"),
                };
                let t = CachedThreadRow::make(w * 1_000_000 + n);
                match dev.put_threads(&[t]).and_then(|_| dev.threads()) {
                    Ok(v) => assert!(v.iter().all(|t| t.thread.title == NAME)),
                    Err(Error::Gone) => gone += 1,
                    Err(e) => panic!("{e}"),
                }
                n += 1;
            }
            (n, gone)
        }));
    }
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(15));
        c.clear(&id).unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut total = 0;
    for h in hs {
        let (n, _) = h.join().unwrap();
        total += n;
    }
    assert!(total > 20, "work was done: {total}");
    let dev = c.open(&id, &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    assert!(!dev.threads().unwrap().is_empty());
}

/// A conversation whose fingerprint did not move is not read at all, even
/// when asked; one whose count moved is.
#[test]
fn an_unchanged_conversation_is_not_read() {
    let k = Memory::new();
    let c = cache(&tmp("unchanged"), &k);
    let dev = c.open(&device_id("S", "unch"), &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(5)]).unwrap();
    let m = |i: u64| Message {
        kind: "sms".into(),
        id: i,
        date: i,
        folder: "inbox".into(),
        address: NUMBER.into(),
        body: "x".into(),
        status: String::new(),
        attachments: vec![],
        thread_id: 5,
        part_ids: vec![],
    };
    let o = sync::sync_thread(&dev, 5, 9, 2, sync::How::Changed, 500, &mut |_, _| {
        Ok((vec![m(2), m(1)], None))
    })
    .unwrap();
    assert!(matches!(o, Outcome::Full { why: "first", .. }));
    let mut asked = 0;
    let o = sync::sync_thread(&dev, 5, 9, 2, sync::How::Changed, 500, &mut |_, _| {
        asked += 1;
        Ok((vec![m(2), m(1)], None))
    })
    .unwrap();
    assert_eq!((o, asked), (Outcome::Unchanged, 0));
    let o = sync::sync_thread(&dev, 5, 10, 3, sync::How::Changed, 500, &mut |_, _| {
        asked += 1;
        Ok((vec![m(3), m(2), m(1)], None))
    })
    .unwrap();
    assert_eq!(asked, 1);
    assert_eq!(
        o,
        Outcome::Incremental {
            new: 1,
            deleted: 0,
            requests: 1
        }
    );
}

/// A sync whose phone fails halfway leaves the cache as it was.
#[test]
fn a_failed_read_changes_nothing() {
    let k = Memory::new();
    let c = cache(&tmp("fail"), &k);
    let dev = c.open(&device_id("S", "fail"), &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(5)]).unwrap();
    let r = sync::sync_thread(&dev, 5, 1, 3, sync::How::Changed, 500, &mut |_, _| {
        Err("cable pulled".into())
    });
    assert_eq!(r, Err(SyncError::Phone("cable pulled".into())));
    assert!(!dev.thread(5).unwrap().unwrap().complete);
    assert!(dev.messages(5).unwrap().is_empty());
}

// ---- review cache-030: the reviewer's repros, turned round (they fail
// on cd9c6d0), and the guards' mutation gaps ----

fn tm(i: u64, t: u64) -> Message {
    Message {
        kind: "sms".into(),
        id: i,
        date: i,
        folder: "inbox".into(),
        address: NUMBER.into(),
        body: format!("{SECRET} {i} of {t}"),
        thread_id: t,
        ..Default::default()
    }
}

/// L1 (r1): a message moved to another conversation (its group column
/// rewritten) does not open there - the group is bound in its seal.
#[test]
fn r1_a_message_moved_to_another_conversation_fails() {
    let k = Memory::new();
    let c = cache(&tmp("r1"), &k);
    let dev = c.open(&device_id("S", "grp"), &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(5), CachedThreadRow::make(6)])
        .unwrap();
    sync::sync_thread(&dev, 5, 2, 2, sync::How::Changed, 500, &mut |_, _| {
        Ok((vec![tm(2, 5), tm(1, 5)], None))
    })
    .unwrap();
    sync::sync_thread(&dev, 6, 20, 1, sync::How::Changed, 500, &mut |_, _| {
        Ok((vec![tm(20, 6)], None))
    })
    .unwrap();
    dev.with_raw(|c| {
        c.execute_batch(
            "UPDATE items SET grp = (SELECT grp FROM items WHERE tbl = 2 GROUP BY grp HAVING count(*) = 1)
             WHERE tbl = 2 AND rk = (SELECT rk FROM items WHERE tbl = 2 AND grp = (SELECT grp FROM items WHERE tbl = 2 GROUP BY grp HAVING count(*) = 2) LIMIT 1)",
        )
        .unwrap()
    })
    .unwrap();
    let r = dev.messages(6);
    assert!(matches!(r, Err(Error::Wiped(_))), "{r:?}");
}

/// L1 (r2): a row rolled back to an older blob of itself is told (the
/// group's manifest), not shown.
#[test]
fn r2_a_rolled_back_row_is_told() {
    let k = Memory::new();
    let c = cache(&tmp("r2"), &k);
    let dev = c.open(&device_id("S", "rb"), &label()).unwrap();
    let ct = |n: &str| Contact {
        id: 1,
        name: n.into(),
        starred: false,
        numbers: vec![],
    };
    dev.replace_contacts(&[ct("OLD")], false).unwrap();
    let old: Vec<u8> = dev
        .with_raw(|c| {
            c.query_row("SELECT blob FROM items WHERE tbl = 3", [], |r| r.get(0))
                .unwrap()
        })
        .unwrap();
    dev.replace_contacts(&[ct("NEW")], false).unwrap();
    assert_eq!(dev.contacts().unwrap()[0].name, "NEW");
    dev.with_raw(|c| {
        c.execute("UPDATE items SET blob = ?1 WHERE tbl = 3", [&old])
            .unwrap()
    })
    .unwrap();
    let r = dev.contacts();
    assert!(
        matches!(r, Err(Error::Wiped(_))),
        "rolled back silently: {r:?}"
    );
}

/// A keyring that hides a locked item (says "none") and refuses the write.
struct HidesWhenLocked(Arc<Memory>);
impl buddy_cache::keyring::Keyring for HidesWhenLocked {
    fn name(&self) -> &'static str {
        "hides"
    }
    fn get_key(&self, _: &str) -> Result<Option<Vec<u8>>, KeyError> {
        Ok(None)
    }
    fn set_key(&self, _: &str, _: &str, _: &[u8]) -> Result<(), KeyError> {
        Err(KeyError::Locked("locked".into()))
    }
    fn delete_key(&self, a: &str) -> Result<(), KeyError> {
        self.0.delete_key(a)
    }
}

/// M3 (r3): a keyring that answers "none" while it is locked: the file is
/// kept (the new key is stored first, and that failed).
#[test]
fn r3_a_locked_keyring_that_answers_none_keeps_the_file() {
    let dir = tmp("r3");
    let k = Memory::new();
    let id = device_id("S", "hide");
    {
        let c = cache(&dir, &k);
        let dev = c.open(&id, &label()).unwrap();
        dev.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    }
    let path = dir.join(format!("{id}.db"));
    assert!(path.exists());
    let c = Cache::new(dir.clone(), Arc::new(HidesWhenLocked(k.clone())));
    let r = c.open(&id, &label());
    assert!(matches!(r, Err(Off::Keyring(KeyError::Locked(_)))), "{r:?}");
    assert!(
        path.exists(),
        "the file was deleted although no new key could be stored"
    );
    drop(c);
    // the keyring back: the same file, the same rows - no wipe, no loop
    let c = cache(&dir, &k);
    assert_eq!(c.open(&id, &label()).unwrap().threads().unwrap().len(), 1);
}

/// A keyring with two entries for the phone (one left in another
/// collection): the one that opens the file is used - no wipe.
struct TwoKeys(Arc<Memory>, Vec<u8>);
impl buddy_cache::keyring::Keyring for TwoKeys {
    fn name(&self) -> &'static str {
        "two"
    }
    fn get_key(&self, a: &str) -> Result<Option<Vec<u8>>, KeyError> {
        Ok(self.get_keys(a)?.into_iter().next())
    }
    fn get_keys(&self, a: &str) -> Result<Vec<Vec<u8>>, KeyError> {
        let mut v = vec![self.1.clone()];
        v.extend(self.0.get_key(a)?);
        Ok(v)
    }
    fn set_key(&self, _: &str, _: &str, _: &[u8]) -> Result<(), KeyError> {
        panic!("no new key may be made: one of the two opens the file")
    }
    fn delete_key(&self, a: &str) -> Result<(), KeyError> {
        self.0.delete_key(a)
    }
}

#[test]
fn of_two_keys_the_one_that_opens_the_file_is_used() {
    let dir = tmp("twokeys");
    let k = Memory::new();
    let id = device_id("S", "two");
    {
        let c = cache(&dir, &k);
        c.open(&id, &label())
            .unwrap()
            .put_threads(&[CachedThreadRow::make(1)])
            .unwrap();
    }
    let c = Cache::new(dir.clone(), Arc::new(TwoKeys(k.clone(), vec![b'e'; 64])));
    assert_eq!(c.open(&id, &label()).unwrap().threads().unwrap().len(), 1);
}

/// Q4 (r4): a complete listing that lacks a conversation (or lists none)
/// keeps it; a second complete listing that still lacks it deletes it.
#[test]
fn r4_a_conversation_goes_only_when_two_listings_lack_it() {
    use sync::Listing::*;
    let k = Memory::new();
    let c = cache(&tmp("r4"), &k);
    let dev = c.open(&device_id("S", "empty"), &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(5)]).unwrap();
    sync::sync_thread(&dev, 5, 2, 2, sync::How::Changed, 500, &mut |_, _| {
        Ok((vec![tm(2, 5), tm(1, 5)], None))
    })
    .unwrap();
    let t9 = CachedThreadRow::make(9).thread;
    sync::apply_threads(&dev, &[(t9.clone(), 1)], Complete).unwrap();
    assert_eq!(
        dev.threads().unwrap().len(),
        2,
        "one listing that lacks it deletes nothing"
    );
    assert_eq!(dev.messages(5).unwrap().len(), 2);
    // (listed again: the mark goes)
    let t5 = dev.thread(5).unwrap().unwrap().thread;
    sync::apply_threads(&dev, &[(t5, 2), (t9.clone(), 1)], Complete).unwrap();
    assert_eq!(dev.thread(5).unwrap().unwrap().missing_since, None);
    sync::apply_threads(&dev, &[(t9.clone(), 1)], Complete).unwrap();
    assert!(dev.thread(5).unwrap().is_some());
    sync::apply_threads(&dev, &[(t9.clone(), 1)], Complete).unwrap();
    assert!(
        dev.thread(5).unwrap().is_none(),
        "two listings lack it: gone"
    );
    assert!(dev.messages(5).unwrap().is_empty());
    // an incomplete listing never marks
    dev.put_threads(&[CachedThreadRow::make(7)]).unwrap();
    sync::apply_threads(&dev, &[(t9.clone(), 1)], Partial).unwrap();
    sync::apply_threads(&dev, &[(t9.clone(), 1)], Partial).unwrap();
    assert!(dev.thread(7).unwrap().is_some());
}

/// C8: a listing of none while conversations are kept never deletes - not
/// on one read, not on many; only the user's explicit re-check does.
#[test]
fn listings_of_none_never_empty_the_cache() {
    use sync::Listing::*;
    let k = Memory::new();
    let c = cache(&tmp("none"), &k);
    let dev = c.open(&device_id("S", "none"), &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(5), CachedThreadRow::make(6)])
        .unwrap();
    for _ in 0..5 {
        sync::apply_threads(&dev, &[], Complete).unwrap();
    }
    assert_eq!(dev.threads().unwrap().len(), 2, "emptied by reads of none");
    sync::apply_threads(&dev, &[], Confirmed).unwrap();
    assert!(dev.threads().unwrap().is_empty(), "the re-check takes it");
}

/// C8: a second read confirms a deletion or a far shorter list only from
/// 30 s after the first (two reads seconds apart - a glitch that lasts -
/// never do).
#[test]
fn a_confirming_read_must_come_later() {
    use sync::Listing::*;
    let k = Memory::new();
    let c = Cache::new(tmp("later"), k.clone());
    let dev = c.open(&device_id("S", "later"), &label()).unwrap();
    assert_eq!(dev.confirm_after_ms(), buddy_cache::CONFIRM_AFTER_MS);
    dev.put_threads(&[CachedThreadRow::make(5)]).unwrap();
    let t9 = CachedThreadRow::make(9).thread;
    for _ in 0..4 {
        sync::apply_threads(&dev, &[(t9.clone(), 1)], Complete).unwrap();
    }
    assert!(dev.thread(5).unwrap().is_some(), "deleted within seconds");
    let list: Vec<Contact> = (1..=10)
        .map(|i| Contact {
            id: i,
            ..Default::default()
        })
        .collect();
    assert!(dev.replace_contacts(&list, false).unwrap());
    for _ in 0..3 {
        assert!(!dev.replace_contacts(&list[..2], false).unwrap());
    }
    assert_eq!(dev.contacts().unwrap().len(), 10);
    // (the same, 30 s later: the clock moved back in the state)
    let mut st = dev.state(source::CONTACTS).unwrap();
    st.pending_ms -= buddy_cache::CONFIRM_AFTER_MS;
    dev.set_state(source::CONTACTS, &st).unwrap();
    assert!(dev.replace_contacts(&list[..2], false).unwrap());
    let mut row = dev.thread(5).unwrap().unwrap();
    row.missing_ms -= buddy_cache::CONFIRM_AFTER_MS;
    dev.put_threads(&[row]).unwrap();
    sync::apply_threads(&dev, &[(t9, 1)], Complete).unwrap();
    assert!(dev.thread(5).unwrap().is_none());
}

/// INFO: a listing that changed nothing writes nothing (no row sealed
/// again).
#[test]
fn an_unchanged_listing_writes_no_row() {
    let k = Memory::new();
    let c = cache(&tmp("nowrite"), &k);
    let dev = c.open(&device_id("S", "nowrite"), &label()).unwrap();
    let live: Vec<(Thread, u64)> = (1..=20)
        .map(|i| (CachedThreadRow::make(i).thread, 3))
        .collect();
    sync::apply_threads(&dev, &live, sync::Listing::Partial).unwrap();
    let blobs = |d: &Device| -> Vec<Vec<u8>> {
        d.with_raw(|c| {
            let mut st = c
                .prepare("SELECT blob FROM items WHERE tbl = 1 ORDER BY rk")
                .unwrap();
            st.query_map([], |r| r.get(0))
                .unwrap()
                .map(|x| x.unwrap())
                .collect()
        })
        .unwrap()
    };
    let before = blobs(&dev);
    sync::apply_threads(&dev, &live, sync::Listing::Partial).unwrap();
    assert_eq!(blobs(&dev), before, "rows sealed again");
}

/// H1 / M1 at the crate: blocked (privacy mode), nothing is opened, read
/// or written, the keyring is not asked - an open handle stops at its
/// next call, a list names no phone; Clear still deletes (its key and
/// files) and makes no new key. Unblocked: it works again.
#[test]
fn a_blocked_cache_reads_writes_and_asks_nothing() {
    let dir = tmp("blocked");
    let k = Memory::new();
    let c = cache(&dir, &k);
    let id = device_id("S", "blocked");
    let dev = c.open(&id, &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    let calls = k.calls().len();
    // (what is on disk before privacy mode: it stays as it is - the file
    // is closed without its closing checkpoint, C7)
    let size = file_bytes(&dev);
    c.block(Some(buddy_cache::Block::Privacy));
    assert!(matches!(dev.threads(), Err(Error::Off(_))));
    assert!(matches!(
        dev.put_threads(&[CachedThreadRow::make(2)]),
        Err(Error::Off(_))
    ));
    assert!(!dev.is_open());
    assert!(matches!(c.open(&id, &label()), Err(Off::Disabled(_))));
    let l = c.list();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].label, None, "no label read in privacy mode");
    assert_eq!(
        k.calls().len(),
        calls,
        "the keyring was asked: {:?}",
        &k.calls()[calls..]
    );
    assert!(file_bytes(&dev) == size, "the files changed once blocked");
    // Clear in privacy mode: the key and the files go; nothing made again
    c.clear(&id).unwrap();
    assert!(k.accounts().is_empty());
    assert!(matches!(c.open(&id, &label()), Err(Off::Disabled(_))));
    assert!(k.accounts().is_empty(), "a new key in privacy mode");
    assert!(!dir.join(format!("{id}.db")).exists());
    c.block(None);
    let dev = c.open(&id, &label()).unwrap();
    assert!(dev.threads().unwrap().is_empty());
}

/// L11: an id that is not a hash is refused (no path built from it).
#[test]
fn only_hashed_ids_are_opened() {
    let k = Memory::new();
    let c = cache(&tmp("ids"), &k);
    for bad in [
        "../../etc/passwd",
        "",
        "ABCDEF0123456789ABCDEF0123456789",
        "x".repeat(32).as_str(),
    ] {
        assert!(
            matches!(c.open(bad, &label()), Err(Off::Failed(_))),
            "{bad:?}"
        );
        assert!(c.clear(bad).is_err());
    }
    assert!(k.calls().is_empty());
}

/// L4: a cached row written by a later buddy (a field added) or an older
/// one (a field missing) still reads.
#[test]
fn rows_of_other_versions_still_read() {
    let m: Message = serde_json::from_value(json!({"kind": "sms", "id": 3, "body": "b",
        "something_new": [1, 2]}))
    .unwrap();
    assert_eq!((m.id, m.body.as_str(), m.date), (3, "b", 0));
    let t: buddy_cache::CachedThread = serde_json::from_value(
        json!({"thread": {"id": 4}, "date": 9, "count": 1, "complete": true}),
    )
    .unwrap();
    assert_eq!((t.thread.id, t.listed_count, t.missing_since), (4, 0, None));
    let s: buddy_cache::SourceState = serde_json::from_value(json!({"synced_ms": 1})).unwrap();
    assert_eq!(s.listings, 0);
    let c: Contact = serde_json::from_value(json!({"id": 1, "name": "n"})).unwrap();
    assert!(c.numbers.is_empty());
}

/// L9: above the cap the call log still reads only what is new (the
/// phone's totals compared), and keeps the newest `cap`.
#[test]
fn above_the_cap_the_read_stays_incremental() {
    let k = Memory::new();
    let c = cache(&tmp("cap"), &k);
    let dev = c.open(&device_id("S", "cap"), &label()).unwrap();
    let call = |i: u64| json!({"id": i, "date": i * 10, "number": NUMBER});
    let mut phone: Vec<Value> = (1..=150).rev().map(call).collect();
    let key = |v: &Value| (v["id"].as_u64().unwrap(), v["date"].as_u64().unwrap());
    let how = sync::Keyed {
        tbl: Tbl::Call,
        name: source::CALLS,
        page: 500,
        cap: 100,
        key: &key,
    };
    let asked = std::cell::Cell::new(0);
    let fetch = |phone: &Vec<Value>| {
        let phone = phone.clone();
        let asked = &asked;
        move |offset: u64, limit: u64| {
            asked.set(asked.get() + 1);
            let page: Vec<Value> = phone
                .iter()
                .skip(offset as usize)
                .take(limit as usize)
                .cloned()
                .collect();
            let next = (phone.len() > (offset + limit) as usize).then_some(offset + limit);
            Ok((page, Some(phone.len() as u64), next))
        }
    };
    let (all, o) = sync::sync_keyed(&dev, &how, sync::Ask::Auto, &mut fetch(&phone)).unwrap();
    assert!(matches!(o, Outcome::Full { .. }));
    assert_eq!(all.len(), 100);
    phone.insert(0, call(151));
    asked.set(0);
    let (all, o) = sync::sync_keyed(&dev, &how, sync::Ask::Auto, &mut fetch(&phone)).unwrap();
    assert_eq!(
        o,
        Outcome::Incremental {
            new: 1,
            deleted: 0,
            requests: 1
        }
    );
    assert_eq!(asked.get(), 1);
    assert_eq!(all.len(), 100);
    assert_eq!(all[0]["id"], 151);
    assert_eq!(dev.rows::<Value>(Tbl::Call).unwrap().len(), 100);
}

/// Q4: a whole read of the contacts far shorter than kept (none, a
/// glitch) replaces nothing until a second read agrees.
#[test]
fn a_far_shorter_whole_read_waits_for_a_second() {
    let k = Memory::new();
    let c = cache(&tmp("short"), &k);
    let dev = c.open(&device_id("S", "short"), &label()).unwrap();
    let list: Vec<Contact> = (1..=10)
        .map(|i| Contact {
            id: i,
            name: format!("c{i}"),
            ..Default::default()
        })
        .collect();
    assert!(dev.replace_contacts(&list, false).unwrap());
    // reads of none: never taken on their own (C8)
    for _ in 0..3 {
        assert!(
            !dev.replace_contacts(&[], false).unwrap(),
            "an empty read taken"
        );
    }
    assert_eq!(dev.contacts().unwrap().len(), 10);
    // a short read: taken only when a second of the same length agrees
    // (another length does not)
    assert!(!dev.replace_contacts(&list[..3], false).unwrap());
    assert!(
        !dev.replace_contacts(&list[..2], false).unwrap(),
        "two lengths taken as agreeing"
    );
    assert_eq!(dev.contacts().unwrap().len(), 10);
    assert!(
        dev.replace_contacts(&list[..2], false).unwrap(),
        "two agree: taken"
    );
    assert_eq!(dev.contacts().unwrap().len(), 2);
    assert!(
        dev.replace_contacts(&list[..6], false).unwrap(),
        "more than half: taken at once"
    );
    // the user's re-check takes even none
    assert!(dev.replace_contacts(&[], true).unwrap());
    assert!(dev.contacts().unwrap().is_empty());
}

/// The call log's and Google Messages' rows are sealed too: no name,
/// number or text in any file (database, log, shared memory).
#[test]
fn no_plaintext_of_calls_and_google_messages() {
    let k = Memory::new();
    let c = cache(&tmp("plain2"), &k);
    let dev = c.open(&device_id("S", "plain2"), &label()).unwrap();
    let key = |v: &Value| (v["id"].as_u64().unwrap(), v["date"].as_u64().unwrap());
    let how = sync::Keyed {
        tbl: Tbl::Call,
        name: source::CALLS,
        page: 500,
        cap: 1000,
        key: &key,
    };
    let calls: Vec<Value> = (1..=20)
        .map(|i| json!({"id": i, "date": i, "number": NUMBER, "name": NAME}))
        .collect();
    sync::sync_keyed(&dev, &how, sync::Ask::Auto, &mut |_, _| {
        Ok((calls.clone(), Some(20), None))
    })
    .unwrap();
    let th = buddy_messages::bugle::BugleThread {
        thread: Thread {
            id: buddy_messages::bugle::ID_BIT | 1,
            title: NAME.into(),
            addresses: vec![NUMBER.into()],
            snippet: SECRET.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut msgs = std::collections::HashMap::new();
    msgs.insert(
        th.thread.id,
        vec![Message {
            kind: "rcs".into(),
            ..tm(1, th.thread.id)
        }],
    );
    dev.put_bugle(
        &buddy_messages::bugle::Bugle::from_parts(vec![th], msgs, Default::default()),
        false,
    )
    .unwrap();
    let bytes = file_bytes(&dev);
    let wal = buddy_cache::store::files(&dev.path())[1].clone();
    assert!(std::fs::metadata(&wal).is_ok(), "the log is read too");
    for needle in [NAME, NUMBER, SECRET, "5559871234", "Zebedee", "pineapple"] {
        assert!(!contains(&bytes, needle), "{needle:?} in the file");
    }
}

// ---- confirmation review of cache-030: its repros (they fail on
// b228b6a) and the mutation survivors' tests ----

/// A keyring whose lookup waits (a Keychain dialog, a slow D-Bus) until
/// told to go on.
struct Slow {
    inner: Arc<Memory>,
    entered: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl buddy_cache::keyring::Keyring for Slow {
    fn name(&self) -> &'static str {
        "slow"
    }
    fn get_key(&self, a: &str) -> Result<Option<Vec<u8>>, KeyError> {
        if let Some(tx) = self.entered.lock().unwrap().take() {
            tx.send(()).unwrap();
            self.go.lock().unwrap().recv().unwrap();
        }
        self.inner.get_key(a)
    }
    fn set_key(&self, a: &str, l: &str, s: &[u8]) -> Result<(), KeyError> {
        self.inner.set_key(a, l, s)
    }
    fn delete_key(&self, a: &str) -> Result<(), KeyError> {
        self.inner.delete_key(a)
    }
}

/// C3: privacy mode turned on (or the switch turned off) while the open
/// waits for the keyring: nothing is made afterwards - no key, no file.
/// (A forget waits for the phone's mutex the open holds; one that came
/// before it is seen under the mutex.)
#[test]
fn privacy_on_while_open_waits_for_the_keyring() {
    for how in ["privacy", "off"] {
        let dir = tmp(&format!("toctou-{how}"));
        let mem = Memory::new();
        let (etx, erx) = std::sync::mpsc::channel();
        let (gtx, grx) = std::sync::mpsc::channel();
        let k = Arc::new(Slow {
            inner: mem.clone(),
            entered: std::sync::Mutex::new(Some(etx)),
            go: std::sync::Mutex::new(grx),
        });
        let c = Cache::new(dir.clone(), k);
        let id = device_id("S", "toctou");
        let (c2, id2) = (c.clone(), id.clone());
        let h = std::thread::spawn(move || c2.open(&id2, &label()).map(|_| ()));
        if erx
            .recv_timeout(std::time::Duration::from_secs(20))
            .is_err()
        {
            panic!("{how}: the open never asked the keyring: {:?}", h.join());
        }
        c.block(Some(if how == "privacy" {
            buddy_cache::Block::Privacy
        } else {
            buddy_cache::Block::Off
        }));
        gtx.send(()).unwrap();
        let r = h.join().unwrap();
        assert!(matches!(r, Err(Off::Disabled(_))), "{how}: {r:?}");
        assert!(mem.accounts().is_empty(), "{how}: a key made");
        let files: Vec<_> = std::fs::read_dir(&dir)
            .map(|d| d.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(files.is_empty(), "{how}: files made: {files:?}");
    }
}

/// C9 (f): the file replaced under an open handle (another process: same
/// path, another file) is told - the handle goes stale.
#[cfg(unix)]
#[test]
fn a_file_replaced_under_an_open_handle_is_told() {
    let k = Memory::new();
    let c = cache(&tmp("replaced"), &k);
    let dev = c.open(&device_id("S", "replaced"), &label()).unwrap();
    dev.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    let p = dev.path();
    let copy = p.with_extension("copy");
    std::fs::copy(&p, &copy).unwrap();
    std::fs::rename(&copy, &p).unwrap();
    assert_eq!(dev.threads(), Err(Error::Gone));
}

/// C9 (y, dd): a whole read that is not the phone's whole list (it
/// changed while read) changes nothing - the call log and the chat copy.
#[test]
fn a_whole_read_short_of_the_phones_count_changes_nothing() {
    let k = Memory::new();
    let c = cache(&tmp("total"), &k);
    let dev = c.open(&device_id("S", "total"), &label()).unwrap();
    let key = |v: &Value| (v["id"].as_u64().unwrap(), v["date"].as_u64().unwrap());
    let how = sync::Keyed {
        tbl: Tbl::Call,
        name: source::CALLS,
        page: 500,
        cap: 1000,
        key: &key,
    };
    let call = |i: u64| json!({"id": i, "date": i});
    sync::sync_keyed(&dev, &how, sync::Ask::Auto, &mut |_, _| {
        Ok(((1..=5).rev().map(call).collect(), Some(5), None))
    })
    .unwrap();
    let r = sync::sync_keyed(&dev, &how, sync::Ask::Full, &mut |_, _| {
        Ok(((1..=3).rev().map(call).collect(), Some(6), None))
    });
    assert!(matches!(r, Err(SyncError::Phone(_))), "{r:?}");
    assert_eq!(dev.rows::<Value>(Tbl::Call).unwrap().len(), 5);
    let chat = |i: u64| {
        buddy_messages::chats::ChatMessage::parse(&json!({"id": i, "app": "a",
            "conversation": "0123456789abcdef0123456789abcdef", "title": "t",
            "sender": null, "text": "x", "when": i, "group": false}))
        .unwrap()
    };
    sync::sync_chats(&dev, sync::Ask::Auto, 100, 5000, &mut |_, _| {
        Ok(((1..=5).rev().map(chat).collect(), None, Some(5)))
    })
    .unwrap();
    let r = sync::sync_chats(&dev, sync::Ask::Full, 100, 5000, &mut |_, _| {
        Ok(((1..=3).rev().map(chat).collect(), None, Some(6)))
    });
    assert!(matches!(r, Err(SyncError::Phone(_))), "{r:?}");
    assert_eq!(dev.chats().unwrap().len(), 5);
}

/// C9 (bb): a conversation whose listing's count is not its kept count is
/// stale (not "synced").
#[test]
fn a_moved_count_is_stale() {
    let mut t = CachedThreadRow::make(1);
    t.complete = true;
    t.date = t.thread.date;
    t.count = 4;
    t.listed_count = 4;
    assert!(!t.stale());
    t.listed_count = 5;
    assert!(t.stale());
    t.listed_count = 4;
    t.thread.date += 1;
    assert!(t.stale());
}

/// C11: the conversation rows are spread over manifest groups (a read or
/// write of one checks its bucket, not the whole table).
#[test]
fn conversation_rows_are_bucketed() {
    let k = Memory::new();
    let c = cache(&tmp("buckets"), &k);
    let dev = c.open(&device_id("S", "buckets"), &label()).unwrap();
    let rows: Vec<_> = (1..=200).map(CachedThreadRow::make).collect();
    dev.put_threads(&rows).unwrap();
    let groups: i64 = dev
        .with_raw(|c| {
            c.query_row(
                "SELECT count(DISTINCT grp) FROM items WHERE tbl = 1",
                [],
                |r| r.get(0),
            )
            .unwrap()
        })
        .unwrap();
    assert_eq!(groups, buddy_cache::THREAD_BUCKETS as i64);
    assert_eq!(dev.threads().unwrap().len(), 200);
    assert!(dev.thread(77).unwrap().is_some());
}

/// The confirmation review's planted links: a link as the database, as
/// its log, as its lock - nothing written through them.
#[cfg(unix)]
#[test]
fn planted_links_do_not_redirect() {
    let base = tmp("links");
    let victim = base.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join("target"), b"keep").unwrap();
    let k = Memory::new();
    let id = device_id("S", "links");
    let root = base.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(victim.join("target"), root.join(format!("{id}.db"))).unwrap();
    let _ = cache(&root, &k).open(&id, &label()).map(|_| ());
    assert_eq!(std::fs::read(victim.join("target")).unwrap(), b"keep");
    let root = base.join("cache3");
    std::fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(victim.join("target"), root.join(format!("{id}.db-wal"))).unwrap();
    let _ = cache(&root, &k)
        .open(&id, &label())
        .map(|d| d.put_threads(&[]).map(|_| ()));
    assert_eq!(std::fs::read(victim.join("target")).unwrap(), b"keep");
    let root = base.join("cache2");
    std::fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(victim.join("target"), root.join(format!("{id}.lock"))).unwrap();
    assert!(cache(&root, &k).open(&id, &label()).is_err());
    assert_eq!(std::fs::read(victim.join("target")).unwrap(), b"keep");
}

/// C5: a junction as the cache folder is refused on Windows (its owner and
/// DACL are never set through it).
#[cfg(windows)]
#[test]
fn a_junction_as_the_cache_folder_is_refused() {
    let base = tmp("junction");
    let target = base.join("target");
    std::fs::create_dir_all(&target).unwrap();
    let link = base.join("cache");
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .status()
        .unwrap()
        .success();
    assert!(ok, "mklink /J");
    let r = buddy_cache::fsperm::private_dir(&link);
    assert!(r.is_err(), "a junction taken: {r:?}");
}

// ---- confirmation review 2 of cache-030: its repros (they fail on
// 63d9de1) and the mutation survivors' tests ----

/// A keyring whose store waits until told to go on; every call after
/// `marked` is noted.
struct SlowSet {
    inner: Arc<Memory>,
    entered: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    after: std::sync::Mutex<Vec<String>>,
    marked: std::sync::atomic::AtomicBool,
}

impl SlowSet {
    fn note(&self, s: String) {
        if self.marked.load(std::sync::atomic::Ordering::SeqCst) {
            self.after.lock().unwrap().push(s);
        }
    }
}

impl buddy_cache::keyring::Keyring for SlowSet {
    fn name(&self) -> &'static str {
        "slow set"
    }
    fn get_key(&self, a: &str) -> Result<Option<Vec<u8>>, KeyError> {
        self.note(format!("get {a}"));
        self.inner.get_key(a)
    }
    fn set_key(&self, a: &str, l: &str, s: &[u8]) -> Result<(), KeyError> {
        self.note(format!("set {a}"));
        let r = self.inner.set_key(a, l, s);
        if let Some(tx) = self.entered.lock().unwrap().take() {
            tx.send(()).unwrap();
            self.go.lock().unwrap().recv().unwrap();
        }
        r
    }
    fn delete_key(&self, a: &str) -> Result<(), KeyError> {
        self.note(format!("delete {a}"));
        self.inner.delete_key(a)
    }
}

/// D3: privacy mode turned on while the keyring stores a new key: the
/// keyring is asked nothing more - no delete, no old key put back - and no
/// file is made.
#[test]
fn a_block_while_the_key_is_stored_asks_the_keyring_nothing_more() {
    for with_old in [true, false] {
        let dir = tmp(&format!("undo-{with_old}"));
        let mem = Memory::new();
        let id = device_id("S", "undo");
        if with_old {
            // (an old key that opens no file)
            mem.set_key(&buddy_cache::account(&id), "x", b"00").unwrap();
        }
        let (etx, erx) = std::sync::mpsc::channel();
        let (gtx, grx) = std::sync::mpsc::channel();
        let k = Arc::new(SlowSet {
            inner: mem.clone(),
            entered: std::sync::Mutex::new(Some(etx)),
            go: std::sync::Mutex::new(grx),
            after: Default::default(),
            marked: Default::default(),
        });
        let c = Cache::new(dir.clone(), k.clone());
        let (c2, id2) = (c.clone(), id.clone());
        let h = std::thread::spawn(move || c2.open(&id2, &label()).map(|_| ()));
        erx.recv_timeout(Duration::from_secs(20))
            .expect("the open never stored a key");
        c.block(Some(buddy_cache::Block::Privacy));
        k.marked.store(true, std::sync::atomic::Ordering::SeqCst);
        gtx.send(()).unwrap();
        let r = h.join().unwrap();
        assert!(matches!(r, Err(Off::Disabled(_))), "{with_old}: {r:?}");
        let after = k.after.lock().unwrap().clone();
        assert!(
            after.is_empty(),
            "{with_old}: the keyring asked after the block: {after:?}"
        );
        assert!(
            !dir.join(format!("{id}.db")).exists(),
            "{with_old}: a file made"
        );
    }
}

/// D4: a conversation listing of one of 200 kept is taken only once a
/// later listing agrees - and then only marks; two such listings never
/// empty the cache.
#[test]
fn a_listing_of_one_of_many_waits_for_a_later_one() {
    use sync::Listing::*;
    let k = Memory::new();
    let c = cache(&tmp("one"), &k);
    let dev = c.open(&device_id("S", "one"), &label()).unwrap();
    let rows: Vec<_> = (1..=200).map(CachedThreadRow::make).collect();
    dev.put_threads(&rows).unwrap();
    let one = vec![(CachedThreadRow::make(1).thread, 0u64)];
    sync::apply_threads(&dev, &one, Complete).unwrap();
    assert!(
        dev.threads()
            .unwrap()
            .iter()
            .all(|t| t.missing_since.is_none()),
        "a listing of one taken at once"
    );
    sync::apply_threads(&dev, &one, Complete).unwrap();
    assert_eq!(
        dev.threads().unwrap().len(),
        200,
        "two listings of one emptied it"
    );
    // (the agreeing one marked them; a third deletes - as any delete)
    sync::apply_threads(&dev, &one, Complete).unwrap();
    assert_eq!(dev.threads().unwrap().len(), 1);
}

/// D4: contacts read half as many each time are not taken read after
/// read: "far shorter" is measured against the last confirmed length.
#[test]
fn contacts_halved_read_after_read_wait() {
    let k = Memory::new();
    let c = Cache::new(tmp("halve"), k.clone());
    let dev = c.open(&device_id("S", "halve"), &label()).unwrap();
    let all: Vec<Contact> = (1..=1024)
        .map(|i| Contact {
            id: i,
            ..Default::default()
        })
        .collect();
    assert!(dev.replace_contacts(&all, false).unwrap());
    let mut n = 1024;
    while n > 1 {
        n /= 2;
        dev.replace_contacts(&all[..n], false).unwrap();
    }
    assert_eq!(dev.contacts().unwrap().len(), 1024, "halved");
    // shorter by a little each time: once it is half of the confirmed
    // length, it waits too
    let mut n = 1024;
    let mut taken = 1024;
    while n > 300 {
        n = n * 9 / 10;
        if dev.replace_contacts(&all[..n], false).unwrap() {
            taken = n;
        }
    }
    assert!(taken > 512, "shrunk by tenths down to {taken}");
    assert_eq!(dev.contacts().unwrap().len(), taken);
    // a growing list moves the length it is measured against
    assert!(dev.replace_contacts(&all, false).unwrap());
    assert!(dev.replace_contacts(&all[..600], false).unwrap());
    assert!(!dev.replace_contacts(&all[..500], false).unwrap());
}

/// m12: a second read of the same short length before the wait is over
/// does not start the wait again - a third read 30 s after the first is
/// taken.
#[test]
fn a_read_between_does_not_start_the_wait_again() {
    let k = Memory::new();
    let c = Cache::new(tmp("between"), k.clone());
    c.set_confirm_after_ms(1500);
    let dev = c.open(&device_id("S", "between"), &label()).unwrap();
    let all: Vec<Contact> = (1..=10)
        .map(|i| Contact {
            id: i,
            ..Default::default()
        })
        .collect();
    assert!(dev.replace_contacts(&all, false).unwrap());
    assert!(!dev.replace_contacts(&all[..2], false).unwrap());
    std::thread::sleep(Duration::from_millis(1000));
    assert!(
        !dev.replace_contacts(&all[..2], false).unwrap(),
        "taken before the wait"
    );
    std::thread::sleep(Duration::from_millis(800));
    assert!(
        dev.replace_contacts(&all[..2], false).unwrap(),
        "the read in between started the wait again"
    );
}

/// D1, D4: the call log cleared on the phone: the program's reads hold
/// the kept calls back (and say so); the user's Read again takes it.
#[test]
fn a_cleared_call_log_is_taken_on_the_users_read() {
    let k = Memory::new();
    let c = cache(&tmp("calls0"), &k);
    let dev = c.open(&device_id("S", "calls0"), &label()).unwrap();
    let key = |v: &Value| (v["id"].as_u64().unwrap(), v["date"].as_u64().unwrap());
    let how = sync::Keyed {
        tbl: Tbl::Call,
        name: source::CALLS,
        page: 500,
        cap: 1000,
        key: &key,
    };
    let call = |i: u64| json!({"id": i, "date": i});
    sync::sync_keyed(&dev, &how, sync::Ask::Auto, &mut |_, _| {
        Ok(((1..=5).rev().map(call).collect(), Some(5), None))
    })
    .unwrap();
    for _ in 0..3 {
        let (rows, o) = sync::sync_keyed(&dev, &how, sync::Ask::Auto, &mut |_, _| {
            Ok((vec![], Some(0), None))
        })
        .unwrap();
        assert_eq!(o, Outcome::Held { read: 0, kept: 5 });
        assert_eq!(rows.len(), 5);
    }
    let (rows, o) = sync::sync_keyed(&dev, &how, sync::Ask::User, &mut |_, _| {
        Ok((vec![], Some(0), None))
    })
    .unwrap();
    assert!(matches!(o, Outcome::Full { rows: 0, .. }), "{o:?}");
    assert!(rows.is_empty());
    assert!(dev.rows::<Value>(Tbl::Call).unwrap().is_empty());
    // (the user's read stays incremental where that is enough)
    let (_, o) = sync::sync_keyed(&dev, &how, sync::Ask::User, &mut |_, _| {
        Ok((vec![call(9)], Some(1), None))
    })
    .unwrap();
    assert!(matches!(o, Outcome::Incremental { new: 1, .. }), "{o:?}");
}

/// D1: Google Messages' read on the user's click is taken as it is, even
/// far shorter than the kept one; the program's own would wait.
#[test]
fn google_messages_read_on_the_users_click_is_taken() {
    use buddy_messages::bugle::{Bugle, BugleThread};
    let k = Memory::new();
    // (the 30-s wait kept: a second read of the same length right after
    // is no confirmation)
    let c = Cache::new(tmp("bugle-user"), k.clone());
    let dev = c.open(&device_id("S", "bugle-user"), &label()).unwrap();
    let b = |n: u64| {
        let threads: Vec<BugleThread> = (1..=n)
            .map(|t| BugleThread {
                thread: CachedThreadRow::make(t).thread,
                ..Default::default()
            })
            .collect();
        Bugle::from_parts(threads, Default::default(), Default::default())
    };
    assert!(dev.put_bugle(&b(10), false).unwrap());
    assert!(!dev.put_bugle(&b(1), false).unwrap());
    assert_eq!(dev.bugle().unwrap().unwrap().threads.len(), 10);
    assert!(dev.put_bugle(&b(1), true).unwrap());
    assert_eq!(dev.bugle().unwrap().unwrap().threads.len(), 1);
}

/// D12: a whole list replaced through the shell's read passes the same
/// guard.
#[test]
fn a_whole_replace_is_guarded() {
    let k = Memory::new();
    let c = cache(&tmp("replace-whole"), &k);
    let dev = c.open(&device_id("S", "replace-whole"), &label()).unwrap();
    let rows: Vec<(String, Value)> = (1..=8)
        .map(|i| (format!("{i}:{i}"), json!({"id": i, "date": i})))
        .collect();
    assert!(
        dev.replace_whole(Tbl::Call, source::CALLS, &rows, false)
            .unwrap()
    );
    assert!(
        !dev.replace_whole(Tbl::Call, source::CALLS, &rows[..0], false)
            .unwrap()
    );
    assert!(
        !dev.replace_whole(Tbl::Call, source::CALLS, &rows[..2], false)
            .unwrap()
    );
    assert_eq!(dev.rows::<Value>(Tbl::Call).unwrap().len(), 8);
    assert!(
        dev.replace_whole(Tbl::Call, source::CALLS, &rows[..0], true)
            .unwrap()
    );
    assert!(dev.rows::<Value>(Tbl::Call).unwrap().is_empty());
}

/// m17: the open conversation's newest page read again with nothing
/// changed writes no message row.
#[test]
fn a_window_read_of_nothing_new_writes_nothing() {
    let k = Memory::new();
    let c = cache(&tmp("window"), &k);
    let dev = c.open(&device_id("S", "window"), &label()).unwrap();
    let msgs: Vec<Message> = (1..=20).rev().map(|i| tm(i, 4)).collect();
    let mut t = CachedThreadRow::make(4).thread;
    t.date = 20;
    let due = sync::apply_threads(&dev, &[(t.clone(), 20)], sync::Listing::Partial).unwrap();
    assert_eq!(due.len(), 1);
    let page = |lim: u64| -> sync::Page { (msgs[..lim.min(20) as usize].to_vec(), None) };
    sync::sync_thread(&dev, 4, 20, 20, sync::How::Changed, 50, &mut |_, l| {
        Ok(page(l))
    })
    .unwrap();
    assert_eq!(dev.messages(4).unwrap().len(), 20);
    let blobs = |d: &Device| -> Vec<Vec<u8>> {
        d.with_raw(|c| {
            let mut st = c
                .prepare("SELECT blob FROM items WHERE tbl = 2 ORDER BY rk")
                .unwrap();
            st.query_map([], |r| r.get(0))
                .unwrap()
                .map(|x| x.unwrap())
                .collect()
        })
        .unwrap()
    };
    let before = blobs(&dev);
    let o = sync::sync_thread(&dev, 4, 20, 20, sync::How::Window, 50, &mut |_, l| {
        Ok(page(l))
    })
    .unwrap();
    assert!(
        matches!(
            o,
            Outcome::Incremental {
                new: 0,
                deleted: 0,
                ..
            }
        ),
        "{o:?}"
    );
    assert_eq!(blobs(&dev), before, "rows sealed again");
}

/// m9: the caller's word that labels must not be read holds: no keyring
/// asked, no label; with it, the label is read.
#[test]
fn a_list_without_labels_asks_the_keyring_nothing() {
    let dir = tmp("nolabels");
    let k = Memory::new();
    let id = device_id("S", "nolabels");
    {
        let c = cache(&dir, &k);
        let dev = c.open(&id, &label()).unwrap();
        dev.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    }
    let c = cache(&dir, &k);
    let n = k.calls().len();
    let l = c.list_with(false);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].label, None);
    assert_eq!(
        k.calls().len(),
        n,
        "the keyring asked: {:?}",
        &k.calls()[n..]
    );
    let l = c.list_with(true);
    assert_eq!(l[0].label, Some(label()));
}

/// m8: privacy mode turned on while a list waits for a label's key: the
/// file is not opened, no label read.
#[test]
fn privacy_on_while_a_label_waits_for_the_keyring() {
    let dir = tmp("label-wait");
    let mem = Memory::new();
    let id = device_id("S", "label-wait");
    {
        let c = cache(&dir, &mem);
        let dev = c.open(&id, &label()).unwrap();
        dev.put_threads(&[CachedThreadRow::make(1)]).unwrap();
    }
    let (etx, erx) = std::sync::mpsc::channel();
    let (gtx, grx) = std::sync::mpsc::channel();
    let k = Arc::new(Slow {
        inner: mem.clone(),
        entered: std::sync::Mutex::new(Some(etx)),
        go: std::sync::Mutex::new(grx),
    });
    let c = Cache::new(dir.clone(), k);
    let c2 = c.clone();
    let h = std::thread::spawn(move || c2.list_with(true));
    erx.recv_timeout(Duration::from_secs(20))
        .expect("the list never asked the keyring");
    c.block(Some(buddy_cache::Block::Privacy));
    gtx.send(()).unwrap();
    let l = h.join().unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].label, None, "a label read after privacy mode came on");
}
