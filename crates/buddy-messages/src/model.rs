//! Threads, messages and contacts from the companion's JSON, every text
//! cleaned for display (no bidi overrides, no controls), capped.

use buddy_adb::text::{clean_line, clean_text};
use serde_json::Value;

fn s(v: &Value, k: &str, max: usize) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .map(|t| clean_line(t, max))
        .unwrap_or_default()
}

fn u(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: u64,
    pub date: u64,
    pub unread: u64,
    pub snippet: String,
    /// Names where known, else numbers.
    pub title: String,
    pub addresses: Vec<String>,
}

impl Thread {
    pub fn parse(v: &Value) -> Option<Thread> {
        let id = v.get("id").and_then(Value::as_u64)?;
        let recips = v
            .get("recipients")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let addresses: Vec<String> = recips
            .iter()
            .map(|r| s(r, "address", 64))
            .filter(|a| !a.is_empty())
            .take(50)
            .collect();
        let title = recips
            .iter()
            .map(|r| {
                let n = s(r, "name", 80);
                if n.is_empty() { s(r, "address", 64) } else { n }
            })
            .take(10)
            .collect::<Vec<_>>()
            .join(", ");
        Some(Thread {
            id,
            date: u(v, "date"),
            unread: u(v, "unread_count"),
            snippet: s(v, "snippet", 200),
            title,
            addresses,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub kind: String,
    pub id: u64,
    pub date: u64,
    /// inbox, sent, outbox, failed, ...
    pub folder: String,
    pub address: String,
    /// The text, cleaned (line breaks kept), at most 5000 characters.
    pub body: String,
    pub status: String,
}

impl Message {
    pub fn parse(v: &Value) -> Option<Message> {
        let kind = v.get("kind").and_then(Value::as_str)?;
        let body = v
            .get("body")
            .or_else(|| v.get("text"))
            .and_then(Value::as_str)
            .map(|t| clean_text(t, 5000))
            .unwrap_or_default();
        let address = match kind {
            "mms" => v
                .get("addresses")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .map(|a| s(a, "address", 64))
                .unwrap_or_default(),
            _ => s(v, "address", 64),
        };
        Some(Message {
            kind: kind.chars().take(8).collect(),
            id: v.get("id").and_then(Value::as_u64)?,
            date: u(v, "date"),
            folder: s(v, "box", 16),
            address,
            body,
            status: s(v, "status", 16),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contact {
    pub id: u64,
    pub name: String,
    pub starred: bool,
    /// (number as shown, normalized or empty, type)
    pub numbers: Vec<(String, String, String)>,
}

impl Contact {
    pub fn parse(v: &Value) -> Option<Contact> {
        Some(Contact {
            id: v.get("id").and_then(Value::as_u64)?,
            name: s(v, "name", 120),
            starred: v.get("starred").and_then(Value::as_bool).unwrap_or(false),
            numbers: v
                .get("numbers")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .take(50)
                        .map(|n| (s(n, "number", 64), s(n, "normalized", 64), s(n, "type", 32)))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// A number for a privacy-mode display: only its last two digits.
pub fn masked_number(n: &str) -> String {
    let digits: Vec<char> = n.chars().filter(|c| c.is_ascii_digit()).collect();
    let tail: String = digits[digits.len().saturating_sub(2)..].iter().collect();
    format!("•••{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parsing_cleans() {
        let t = Thread::parse(&json!({"id": 6, "snippet": "\u{202e}gnp.exe", "recipients": [{"address": "+1", "name": null}]})).unwrap();
        assert_eq!(t.snippet, "\u{fffd}gnp.exe");
        assert_eq!(t.title, "+1");
        let m = Message::parse(
            &json!({"kind": "sms", "id": 1, "body": "a\nb\u{1b}[2J", "box": "inbox"}),
        )
        .unwrap();
        assert_eq!(m.body, "a\nb\u{fffd}[2J");
        assert!(Message::parse(&json!({"id": 1})).is_none());
        assert_eq!(masked_number("+1 555-521-5554"), "•••54");
    }
}
