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
use buddy_cache::keyring::{KeyError, Memory, Mode};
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
    let d = std::env::temp_dir().join(format!("buddy-cache-{n}-{}", std::process::id()));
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
    let due = sync::apply_threads(dev, &live, true).unwrap();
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
            sync::sync_thread(dev, t, date, count, full, 500, &mut fetch).unwrap(),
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

fn cache(dir: &std::path::Path, k: &Arc<Memory>) -> Cache {
    Cache::new(dir.to_path_buf(), k.clone())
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
    dev.put_bugle(&b).unwrap();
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
    let (all, o) = sync::sync_chats(&dev, false, 100, 5000, &mut fetch_from(&phone)).unwrap();
    assert_eq!(all.len(), 120);
    assert!(matches!(o, Outcome::Full { why: "first", .. }));
    assert_eq!(asked.get(), 2);
    phone.insert(0, chat(121));
    asked.set(0);
    let (all, o) = sync::sync_chats(&dev, false, 100, 5000, &mut fetch_from(&phone)).unwrap();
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
    let (all, o) = sync::sync_chats(&dev, false, 100, 5000, &mut fetch_from(&phone)).unwrap();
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
    dev.replace_contacts(&list).unwrap();
    assert_eq!(dev.contacts().unwrap(), list, "the phone's order kept");
    assert!(dev.state(source::CONTACTS).unwrap().complete);
    dev.replace_contacts(&list[1..]).unwrap();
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
    let (all, o) = sync::sync_keyed(&dev, &calls, false, &mut calls_fetch(&s)).unwrap();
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
    let (all, o) = sync::sync_keyed(&dev, &calls, false, &mut calls_fetch(&s)).unwrap();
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
    let (all, o) = sync::sync_keyed(&dev, &calls, false, &mut calls_fetch(&s)).unwrap();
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
    dev.replace_contacts(&[Contact {
        id: 1,
        name: NAME.into(),
        starred: false,
        numbers: vec![(NUMBER.into(), NUMBER.into(), "mobile".into())],
    }])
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
            date: 0,
            count: 0,
            complete: false,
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
    // (the first "process" ends: Windows deletes no file open elsewhere)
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
        use buddy_cache::keyring::Keyring;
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
    // (Windows deletes no file another process has open: that one ends -
    // every handle of it, each holds its Cache)
    #[cfg(not(unix))]
    drop((da, db, c));
    // a new cache in another process lists what is on disk, labels read
    let c2 = cache(&dir, &k);
    let l = c2.list();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].label.as_ref().unwrap().model, "B");
    // forget by serial
    assert_eq!(c2.forget_serial("nope"), 0);
    assert_eq!(c2.forget_serial("SB"), 1);
    assert!(c2.list().is_empty());
    assert!(k.accounts().is_empty());
    #[cfg(unix)]
    assert_eq!(
        db.threads(),
        Err(Error::Gone),
        "another Cache's handle: its file is gone"
    );
    drop(c2);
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

/// A file of schema 1 (no group index) is taken to schema 2, its rows kept.
#[test]
fn schema_1_is_migrated() {
    let k = Memory::new();
    let dir = tmp("migrate");
    let id = device_id("S", "mig");
    {
        let c = cache(&dir, &k);
        let dev = c.open(&id, &label()).unwrap();
        let g = |i: u64, t: u64| Message {
            kind: "sms".into(),
            id: i,
            date: i,
            folder: "inbox".into(),
            address: NUMBER.into(),
            body: format!("m{i}"),
            status: String::new(),
            attachments: vec![],
            thread_id: t,
            part_ids: vec![],
        };
        dev.put_threads(&[CachedThreadRow::make(5)]).unwrap();
        sync::sync_thread(&dev, 5, 9, 2, false, 500, &mut |_, _| {
            Ok((vec![g(2, 5), g(1, 5)], None))
        })
        .unwrap();
        // back to schema 1, as 0.3.0's first files would be
        dev.with_raw(|c| {
            c.execute_batch("DROP INDEX items_grp; PRAGMA user_version = 1;")
                .unwrap()
        });
    }
    let c = cache(&dir, &k);
    let dev = c.open(&id, &label()).unwrap();
    assert_eq!(dev.version().unwrap(), 2);
    let idx: i64 = dev
        .with_raw(|c| {
            c.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'items_grp'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        })
        .unwrap();
    assert_eq!(idx, 1);
    let m = dev.messages(5).unwrap();
    assert_eq!(
        m.iter().map(|x| x.body.as_str()).collect::<Vec<_>>(),
        ["m1", "m2"]
    );
    // a file made at schema 1 by hand (no check row yet, no rows) also opens
    let other = device_id("S", "mig2");
    std::fs::create_dir_all(&dir).unwrap();
    buddy_cache::store::create_at(&dir.join(format!("{other}.db")), 1).unwrap();
    k.replace(&buddy_cache::account(&other), &[b'b'; 64]);
    let dev = c.open(&other, &label()).unwrap();
    assert_eq!(dev.version().unwrap(), 2);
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
    let o = sync::sync_thread(&dev, 5, 9, 2, false, 500, &mut |_, _| {
        Ok((vec![m(2), m(1)], None))
    })
    .unwrap();
    assert!(matches!(o, Outcome::Full { why: "first", .. }));
    let mut asked = 0;
    let o = sync::sync_thread(&dev, 5, 9, 2, false, 500, &mut |_, _| {
        asked += 1;
        Ok((vec![m(2), m(1)], None))
    })
    .unwrap();
    assert_eq!((o, asked), (Outcome::Unchanged, 0));
    let o = sync::sync_thread(&dev, 5, 10, 3, false, 500, &mut |_, _| {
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
    let r = sync::sync_thread(&dev, 5, 1, 3, false, 500, &mut |_, _| {
        Err("cable pulled".into())
    });
    assert_eq!(r, Err(SyncError::Phone("cable pulled".into())));
    assert!(!dev.thread(5).unwrap().unwrap().complete);
    assert!(dev.messages(5).unwrap().is_empty());
}
