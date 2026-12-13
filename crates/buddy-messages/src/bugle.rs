//! Google Messages' own database, `bugle_db`, read from a copy (root only:
//! the copy is made on the phone by `su`, pulled, read here and deleted -
//! src/rcs.rs). It holds what Android's SMS/MMS store holds for Google
//! Messages - and the RCS chats, which are nowhere else. Read-only, through
//! [`crate::sqlite`]; nothing of it is logged or written anywhere.
//!
//! The schema is AOSP Messaging's (packages/apps/Messaging,
//! `DatabaseHelper`: `conversations`, `messages`, `parts`, `participants`,
//! `conversation_participants`), which Google Messages grew from; columns
//! are found by name, so one a version lacks is read as absent. What tells
//! the kinds apart:
//! - `messages.sms_message_uri` names the row of Android's store a message
//!   is (`content://sms/…`, `content://mms/…`): such a message is an SMS or
//!   MMS, also in Android's store;
//! - without it, `message_protocol` 1 or 2 (MMS, MMS notification) is an
//!   MMS, 0 with an outgoing state not yet final an SMS on its way; a
//!   column `rcs_message_id` that is set, or anything else, a chat message
//!   (RCS) - only in Google Messages' database;
//! - `message_status` below 100 is outgoing (3 a draft: not listed), 100
//!   and up incoming;
//! - a participant whose `sub_id` is -2 is another person; any other value
//!   is the phone's own user (a SIM);
//! - a message's text is in its `parts` (`text`); other parts are
//!   attachments (`content_type`), their files in Google Messages' own
//!   folders - not copied.

use std::collections::HashMap;
use std::path::Path;

use buddy_adb::text::{clean_line, clean_text};

use serde::{Deserialize, Serialize};

use crate::model::{Attachment, Message, Thread};
use crate::sqlite::{Db, Value};

/// The most messages read (memory stays bounded on a huge database).
pub const MAX_MESSAGES: usize = 300_000;
/// Text kept of one part, and parts kept of one message.
const PART_TEXT: usize = 5000;
const PARTS_PER_MESSAGE: usize = 20;

/// Conversation ids of this source carry this bit, so they never meet the
/// thread ids of Android's store (nor the chat copy's, bit 63).
pub const ID_BIT: u64 = 1 << 62;

/// Participants' `sub_id` of another person (AOSP ParticipantData).
const OTHER_THAN_SELF: i64 = -2;

/// A conversation of the database.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
// (fields added later read as their defaults: a cached row stays readable -
// review cache-030, L4)
#[serde(default)]
pub struct BugleThread {
    pub thread: Thread,
    pub sms: u64,
    pub mms: u64,
    pub rcs: u64,
    /// The thread of Android's store it is (0: none).
    pub sms_thread_id: u64,
}

/// How much of what was read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Counts {
    pub conversations: u64,
    pub sms: u64,
    pub mms: u64,
    pub rcs: u64,
    pub drafts: u64,
    /// Messages of no known conversation, or past [`MAX_MESSAGES`].
    pub left_out: u64,
    /// Damaged pages or cells the reader skipped.
    pub damaged: u64,
    /// Pages taken from the write-ahead log (what was not yet in the file).
    pub wal_pages: u64,
}

/// What was read: the conversations (newest first) and their messages.
#[derive(Clone, Debug, Default)]
pub struct Bugle {
    pub threads: Vec<BugleThread>,
    messages: HashMap<u64, Vec<Message>>,
    pub counts: Counts,
}

impl Bugle {
    /// A conversation's messages, oldest first.
    pub fn messages(&self, thread: u64) -> Vec<Message> {
        self.messages.get(&thread).cloned().unwrap_or_default()
    }

    /// Every conversation's messages (oldest first each): what the local
    /// cache keeps of a read (crates/buddy-cache).
    pub fn all_messages(&self) -> impl Iterator<Item = (u64, &[Message])> {
        self.messages.iter().map(|(t, m)| (*t, m.as_slice()))
    }

    /// A read as the local cache gives it back: the conversations (newest
    /// first), each one's messages (sorted here, oldest first) and the counts.
    pub fn from_parts(
        threads: Vec<BugleThread>,
        messages: HashMap<u64, Vec<Message>>,
        counts: Counts,
    ) -> Bugle {
        let mut messages = messages;
        for m in messages.values_mut() {
            m.sort_by_key(|m| (m.date, m.id));
        }
        Bugle {
            threads,
            messages,
            counts,
        }
    }
}

/// A table's rows as (rowid, values by column name).
struct Rows {
    columns: Vec<String>,
}

impl Rows {
    fn at<'a>(&self, row: &'a [Value], name: &str) -> Option<&'a Value> {
        let i = self
            .columns
            .iter()
            .position(|c| c.eq_ignore_ascii_case(name))?;
        row.get(i)
    }
    fn int(&self, row: &[Value], name: &str) -> Option<i64> {
        self.at(row, name).and_then(Value::as_i64)
    }
    fn text(&self, row: &[Value], name: &str) -> Option<String> {
        self.at(row, name)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
}

fn scan(
    db: &mut Db,
    table: &str,
    f: &mut dyn FnMut(&Rows, i64, &[Value]) -> bool,
) -> Result<(), String> {
    let columns = db.columns(table).ok_or_else(|| {
        format!("the database has no table {table}: not Google Messages' database?")
    })?;
    let rows = Rows { columns };
    db.scan(table, &mut |id, v| f(&rows, id, v))
        .map_err(|e| format!("{table}: {e}"))
}

/// A participant: name as shown, number, the phone's own user.
#[derive(Clone, Debug, Default)]
struct Person {
    name: String,
    number: String,
    me: bool,
}

/// What kind a message is (the module's notes).
fn kind(uri: Option<&str>, protocol: i64, status: i64, rcs_id: Option<&str>) -> &'static str {
    match uri {
        Some(u) if u.starts_with("content://sms") => return "sms",
        Some(u) if u.starts_with("content://mms") => return "mms",
        _ => {}
    }
    if rcs_id.is_some_and(|s| !s.is_empty()) {
        return "rcs";
    }
    match protocol {
        1 | 2 => "mms",
        0 if (4..=9).contains(&status) => "sms",
        _ => "rcs",
    }
}

/// The tab's folder for Bugle's status (AOSP MessageData.BUGLE_STATUS_*).
fn folder(status: i64, me: bool) -> &'static str {
    match status {
        1 | 2 => "sent",
        3 => "draft",
        4..=7 => "outbox",
        8 | 9 => "failed",
        s if s >= 100 => "inbox",
        _ if me => "sent",
        _ => "inbox",
    }
}

fn attachment(mime: &str) -> Option<Attachment> {
    let m = mime.to_ascii_lowercase();
    if m.starts_with("text/") || m == "application/smil" || m.is_empty() {
        return None;
    }
    Some(if m.starts_with("image/") {
        Attachment::Picture
    } else if m.starts_with("video/") {
        Attachment::Video
    } else if m.starts_with("audio/") {
        Attachment::Audio
    } else {
        Attachment::File(String::new())
    })
}

/// Reads the copy of `bugle_db` (and its `-wal`, if pulled).
pub fn read(db_path: &Path, wal: Option<&Path>) -> Result<Bugle, String> {
    let mut db = Db::open(db_path, wal).map_err(|e| e.to_string())?;
    let tables = db.tables();
    for t in ["conversations", "messages", "participants"] {
        if !tables.iter().any(|x| x == t) {
            return Err(format!(
                "the database has no table {t}: not Google Messages' database (or a version this program does not know)"
            ));
        }
    }
    // participants
    let mut people: HashMap<i64, Person> = HashMap::new();
    scan(&mut db, "participants", &mut |r, id, v| {
        let sub = r.int(v, "sub_id");
        let number = r
            .text(v, "normalized_destination")
            .or_else(|| r.text(v, "send_destination"))
            .or_else(|| r.text(v, "display_destination"))
            .unwrap_or_default();
        let name = r
            .text(v, "full_name")
            .or_else(|| r.text(v, "display_destination"))
            .unwrap_or_else(|| number.clone());
        people.insert(
            id,
            Person {
                name: clean_line(&name, 80),
                number: clean_line(&number, 64),
                me: sub.is_some_and(|s| s != OTHER_THAN_SELF),
            },
        );
        people.len() < 1_000_000
    })?;
    // who is in each conversation
    let mut members: HashMap<i64, Vec<i64>> = HashMap::new();
    if tables.iter().any(|t| t == "conversation_participants") {
        scan(&mut db, "conversation_participants", &mut |r, _, v| {
            if let (Some(c), Some(p)) = (r.int(v, "conversation_id"), r.int(v, "participant_id")) {
                let m = members.entry(c).or_default();
                if m.len() < 100 {
                    m.push(p);
                }
            }
            true
        })?;
    }
    // parts: text and attachments by message
    let mut parts: HashMap<i64, (Vec<String>, Vec<Attachment>)> = HashMap::new();
    if tables.iter().any(|t| t == "parts") {
        scan(&mut db, "parts", &mut |r, _, v| {
            let Some(m) = r.int(v, "message_id") else {
                return true;
            };
            let e = parts.entry(m).or_default();
            if e.0.len() + e.1.len() >= PARTS_PER_MESSAGE {
                return true;
            }
            let mime = r.text(v, "content_type").unwrap_or_default();
            match r.text(v, "text") {
                Some(t) if mime.is_empty() || mime.starts_with("text/") => {
                    e.0.push(clean_text(&t, PART_TEXT))
                }
                _ => {
                    if let Some(a) = attachment(&mime) {
                        e.1.push(a);
                    }
                }
            }
            parts.len() <= MAX_MESSAGES
        })?;
    }
    // conversations
    let mut convs: HashMap<i64, BugleThread> = HashMap::new();
    scan(&mut db, "conversations", &mut |r, id, v| {
        let others: Vec<&Person> = members
            .get(&id)
            .map(|ps| {
                ps.iter()
                    .filter_map(|p| people.get(p))
                    .filter(|p| !p.me)
                    .collect()
            })
            .unwrap_or_default();
        let name = r.text(v, "name").map(|n| clean_line(&n, 120));
        let title = name.filter(|n| !n.is_empty()).unwrap_or_else(|| {
            others
                .iter()
                .map(|p| p.name.clone())
                .take(10)
                .collect::<Vec<_>>()
                .join(", ")
        });
        let mut addresses: Vec<String> = others
            .iter()
            .map(|p| p.number.clone())
            .filter(|n| !n.is_empty())
            .take(50)
            .collect();
        if addresses.is_empty()
            && let Some(n) = r.text(v, "participant_normalized_destination")
        {
            addresses.push(clean_line(&n, 64));
        }
        convs.insert(
            id,
            BugleThread {
                thread: Thread {
                    id: ID_BIT | (id as u64 & (ID_BIT - 1)),
                    date: r.int(v, "sort_timestamp").unwrap_or(0).max(0) as u64,
                    unread: 0,
                    snippet: r
                        .text(v, "snippet_text")
                        .map(|s| clean_line(&s, 200))
                        .unwrap_or_default(),
                    title,
                    addresses,
                },
                sms: 0,
                mms: 0,
                rcs: 0,
                sms_thread_id: r.int(v, "sms_thread_id").unwrap_or(0).max(0) as u64,
            },
        );
        convs.len() < 1_000_000
    })?;
    // messages
    let mut counts = Counts::default();
    let mut by_conv: HashMap<u64, Vec<Message>> = HashMap::new();
    let mut read = 0usize;
    scan(&mut db, "messages", &mut |r, id, v| {
        let Some(c) = r.int(v, "conversation_id").and_then(|c| convs.get_mut(&c)) else {
            counts.left_out += 1;
            return true;
        };
        if read >= MAX_MESSAGES {
            counts.left_out += 1;
            return true;
        }
        let status = r.int(v, "message_status").unwrap_or(0);
        if status == 3 {
            counts.drafts += 1;
            return true;
        }
        let sender = r.int(v, "sender_id").and_then(|s| people.get(&s));
        let me = sender.is_some_and(|p| p.me);
        let uri = r.text(v, "sms_message_uri");
        let rcs_id = r.text(v, "rcs_message_id");
        let k = kind(
            uri.as_deref(),
            r.int(v, "message_protocol").unwrap_or(0),
            status,
            rcs_id.as_deref(),
        );
        match k {
            "sms" => {
                c.sms += 1;
                counts.sms += 1;
            }
            "mms" => {
                c.mms += 1;
                counts.mms += 1;
            }
            _ => {
                c.rcs += 1;
                counts.rcs += 1;
            }
        }
        let date = r
            .int(v, "received_timestamp")
            .filter(|d| *d > 0)
            .or_else(|| r.int(v, "sent_timestamp"))
            .unwrap_or(0)
            .max(0) as u64;
        let (texts, attachments) = parts.remove(&id).unwrap_or_default();
        read += 1;
        by_conv.entry(c.thread.id).or_default().push(Message {
            kind: k.into(),
            id: id.max(0) as u64,
            date,
            folder: folder(status, me).into(),
            address: if me {
                String::new()
            } else {
                sender.map(|p| p.number.clone()).unwrap_or_default()
            },
            body: texts.join("\n"),
            status: String::new(),
            part_ids: vec![0; attachments.len()],
            attachments,
            thread_id: c.thread.id,
        });
        true
    })?;
    counts.conversations = convs.len() as u64;
    counts.damaged = db.skipped() as u64;
    counts.wal_pages = db.wal_pages() as u64;
    for list in by_conv.values_mut() {
        list.sort_by(|a, b| a.date.cmp(&b.date).then(a.id.cmp(&b.id)));
    }
    let mut threads: Vec<BugleThread> = convs.into_values().collect();
    for t in &mut threads {
        // (the newest message's time where the conversation says none)
        if let Some(last) = by_conv.get(&t.thread.id).and_then(|l| l.last()) {
            t.thread.date = t.thread.date.max(last.date);
        }
    }
    threads.sort_by(|a, b| {
        b.thread
            .date
            .cmp(&a.thread.date)
            .then(b.thread.id.cmp(&a.thread.id))
    });
    Ok(Bugle {
        threads,
        messages: by_conv,
        counts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_folders() {
        assert_eq!(kind(Some("content://sms/5"), 0, 100, None), "sms");
        assert_eq!(kind(Some("content://mms/7"), 1, 100, None), "mms");
        assert_eq!(kind(None, 0, 100, Some("abc")), "rcs");
        assert_eq!(kind(None, 0, 1, None), "rcs");
        assert_eq!(kind(None, 0, 5, None), "sms");
        assert_eq!(kind(None, 2, 101, None), "mms");
        assert_eq!(kind(None, 3, 100, None), "rcs");
        assert_eq!(folder(1, true), "sent");
        assert_eq!(folder(8, true), "failed");
        assert_eq!(folder(100, false), "inbox");
        assert_eq!(folder(0, true), "sent");
        assert_eq!(attachment("image/jpeg"), Some(Attachment::Picture));
        assert_eq!(attachment("text/plain"), None);
        assert_eq!(
            attachment("application/pdf"),
            Some(Attachment::File(String::new()))
        );
    }
}
