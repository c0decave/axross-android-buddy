//! The companion's chat copy (protocol 2 revision 5, switch `chat_copy`):
//! the messages the SMS apps' notifications showed - RCS chats among them -
//! kept on the phone from the moment the switch went on. Read with
//! `chats.list`, grouped here into conversations as the tab shows them.

use buddy_adb::text::{clean_line, clean_text};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Message, Thread};

/// One kept message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
// (fields added later read as their defaults: a cached row stays readable -
// review cache-030, L4)
#[serde(default)]
pub struct ChatMessage {
    pub id: u64,
    pub app: String,
    /// The companion's opaque name of the conversation (32 hex).
    pub conversation: String,
    pub title: String,
    /// None: the phone's own user.
    pub sender: Option<String>,
    pub text: String,
    pub when: u64,
    pub group: bool,
}

impl ChatMessage {
    pub fn parse(v: &Value) -> Option<ChatMessage> {
        let conversation = v.get("conversation").and_then(Value::as_str)?;
        if conversation.len() != 32 || !conversation.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let text = v.get("text").and_then(Value::as_str)?;
        Some(ChatMessage {
            id: v.get("id").and_then(Value::as_u64)?,
            app: v
                .get("app")
                .and_then(Value::as_str)
                .map(|s| clean_line(s, 100))
                .unwrap_or_default(),
            conversation: conversation.to_owned(),
            title: v
                .get("title")
                .and_then(Value::as_str)
                .map(|s| clean_line(s, 200))
                .unwrap_or_default(),
            sender: v
                .get("sender")
                .and_then(Value::as_str)
                .map(|s| clean_line(s, 200)),
            text: clean_text(text, 5000),
            when: v.get("when").and_then(Value::as_u64).unwrap_or(0),
            group: v.get("group").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

/// A page of `chats.list`: its messages and where the next one starts.
pub fn parse_page(v: &Value) -> (Vec<ChatMessage>, Option<u64>) {
    let list = v
        .get("messages")
        .and_then(Value::as_array)
        .map(|a| a.iter().take(1000).filter_map(ChatMessage::parse).collect())
        .unwrap_or_default();
    (list, v.get("next").and_then(Value::as_u64))
}

/// A stable id of a conversation for the tab (from its opaque name), with
/// the top bit set so it never meets a thread id of Android's store.
pub fn thread_id(conversation: &str) -> u64 {
    let h = u64::from_str_radix(conversation.get(..15).unwrap_or("0"), 16).unwrap_or(0);
    h | (1 << 63)
}

/// The kept messages as conversations (newest first) - each a [`Thread`]
/// whose title is the notification's title.
pub fn threads(all: &[ChatMessage]) -> Vec<Thread> {
    let mut out: Vec<Thread> = Vec::new();
    for m in all {
        let id = thread_id(&m.conversation);
        match out.iter_mut().find(|t| t.id == id) {
            Some(t) => {
                if m.when >= t.date {
                    t.date = m.when;
                    t.snippet = m.text.chars().take(200).collect();
                    if !m.title.is_empty() {
                        t.title = m.title.clone();
                    }
                }
            }
            None => out.push(Thread {
                id,
                date: m.when,
                unread: 0,
                snippet: m.text.chars().take(200).collect(),
                title: if m.title.is_empty() {
                    "(no title)".into()
                } else {
                    m.title.clone()
                },
                // (the copy knows names as shown, not numbers)
                addresses: Vec::new(),
            }),
        }
    }
    out.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
    out
}

/// A conversation's kept messages, oldest first, as the tab's bubbles: a
/// message of the phone's user is "sent", the others "inbox"; in a group
/// the sender's name goes before the text.
pub fn messages(all: &[ChatMessage], thread: u64) -> Vec<Message> {
    let mut v: Vec<&ChatMessage> = all
        .iter()
        .filter(|m| thread_id(&m.conversation) == thread)
        .collect();
    v.sort_by(|a, b| a.when.cmp(&b.when).then(a.id.cmp(&b.id)));
    v.into_iter()
        .map(|m| Message {
            kind: "chat".into(),
            id: m.id,
            date: m.when,
            folder: if m.sender.is_none() { "sent" } else { "inbox" }.into(),
            address: m.sender.clone().unwrap_or_default(),
            body: match (&m.sender, m.group) {
                (Some(s), true) if !s.is_empty() => format!("{s}: {}", m.text),
                _ => m.text.clone(),
            },
            status: String::new(),
            attachments: Vec::new(),
            thread_id: thread,
            part_ids: Vec::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const C1: &str = "0123456789abcdef0123456789abcdef";
    const C2: &str = "fedcba9876543210fedcba9876543210";

    fn m(id: u64, conv: &str, sender: Option<&str>, text: &str, when: u64) -> Value {
        json!({"id": id, "app": "com.google.android.apps.messaging", "conversation": conv,
               "title": "Ada", "sender": sender, "text": text, "when": when, "group": false})
    }

    #[test]
    fn kept_messages_become_conversations() {
        let (list, next) = parse_page(&json!({"messages": [
            m(3, C1, None, "back", 3000), m(2, C2, Some("Bob"), "yo", 2500),
            m(1, C1, Some("Ada"), "hi\u{202e}", 1000),
            {"id": 9, "conversation": "not hex", "text": "x"}], "next": null}));
        assert_eq!(list.len(), 3);
        assert_eq!(next, None);
        let t = threads(&list);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].snippet, "back");
        assert!(t[0].id >= 1 << 63);
        let msgs = messages(&list, t[0].id);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].body, "hi\u{fffd}");
        assert_eq!(msgs[0].folder, "inbox");
        assert_eq!(msgs[1].folder, "sent");
        assert_eq!(msgs[1].kind, "chat");
    }
}
