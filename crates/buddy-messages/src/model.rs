//! Threads, messages and contacts from the companion's JSON, every text
//! cleaned for display (no bidi overrides, no controls), capped.

use buddy_adb::text::{clean_line, clean_text};
use serde::{Deserialize, Serialize};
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
// (fields added later read as their defaults: a cached row stays readable -
// review cache-030, L4)
#[serde(default)]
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
// (fields added later read as their defaults: a cached row stays readable -
// review cache-030, L4)
#[serde(default)]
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
    /// An MMS's attachments, as the conversation shows them: "picture",
    /// "video", "audio", or the file's name (cleaned, cut) - never their
    /// content (buddy review "messages", MR-L3).
    pub attachments: Vec<Attachment>,
    /// The conversation it is in (0 where the source does not say).
    pub thread_id: u64,
    /// Each attachment's part id (0 where unknown), in the attachments'
    /// order - its picture fetched by `mms.thumbnail` / `mms.part_data`.
    pub part_ids: Vec<u64>,
}

/// What an MMS carries besides its text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Attachment {
    Picture,
    Video,
    Audio,
    /// Another file: its name (may be empty).
    File(String),
}

impl Attachment {
    fn parse(v: &Value) -> Option<Attachment> {
        let mime = v.get("mime").and_then(Value::as_str).unwrap_or("");
        // (the text parts are the body; SMIL is the MMS's layout)
        if mime.starts_with("text/") || mime == "application/smil" {
            return None;
        }
        Some(if mime.starts_with("image/") {
            Attachment::Picture
        } else if mime.starts_with("video/") {
            Attachment::Video
        } else if mime.starts_with("audio/") {
            Attachment::Audio
        } else {
            Attachment::File(s(v, "name", 60))
        })
    }

    /// As a bubble shows it; `privacy`: a file's name hidden too.
    pub fn label(&self, privacy: bool) -> String {
        match self {
            Attachment::Picture => "[picture]".into(),
            Attachment::Video => "[video]".into(),
            Attachment::Audio => "[audio]".into(),
            Attachment::File(n) if n.is_empty() || privacy => "[attachment]".into(),
            Attachment::File(n) => format!("[attachment: {n}]"),
        }
    }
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
        // (each attachment with its part id: the same filter, kept in step)
        let (attachments, part_ids): (Vec<Attachment>, Vec<u64>) = v
            .get("attachments")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .take(20)
                    .filter_map(|x| {
                        Attachment::parse(x)
                            .map(|at| (at, x.get("part_id").and_then(Value::as_u64).unwrap_or(0)))
                    })
                    .unzip()
            })
            .unwrap_or_default();
        Some(Message {
            kind: kind.chars().take(8).collect(),
            id: v.get("id").and_then(Value::as_u64)?,
            date: u(v, "date"),
            folder: s(v, "box", 16),
            address,
            body,
            status: s(v, "status", 16),
            attachments,
            thread_id: u(v, "thread_id"),
            part_ids,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
// (fields added later read as their defaults: a cached row stays readable -
// review cache-030, L4)
#[serde(default)]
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
                    // (one number once, however many accounts - Google,
                    // WhatsApp, Signal - each add it: MR-L1)
                    let mut seen: Vec<String> = Vec::new();
                    a.iter()
                        .take(50)
                        .map(|n| (s(n, "number", 64), s(n, "normalized", 64), s(n, "type", 32)))
                        .filter(|(n, norm, _)| {
                            let k = if norm.is_empty() {
                                digits(n)
                            } else {
                                digits(norm)
                            };
                            if k.is_empty() {
                                return !n.is_empty();
                            }
                            if seen.iter().any(|x| same_number(x, &k)) {
                                return false;
                            }
                            seen.push(k);
                            true
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// A number's digits only.
pub fn digits(n: &str) -> String {
    n.chars().filter(char::is_ascii_digit).collect()
}

/// Whether two numbers are one, as Android's loose comparison takes them:
/// the same digits, or - both at least seven digits long - the same last
/// digits (up to nine): "+49 151 12345678" and "0151 12345678" are one,
/// short codes only when equal (MR-L1: a contact's number opens its
/// conversation).
pub fn same_number(a: &str, b: &str) -> bool {
    let (a, b) = (digits(a), digits(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let n = a.len().min(b.len());
    if n < 7 {
        return false;
    }
    let n = n.min(9);
    a[a.len() - n..] == b[b.len() - n..]
}

/// A set of numbers that answers "is this one of them, as
/// [`same_number`] compares?" without comparing it with each: the numbers
/// of seven digits or more by their last seven (then compared with the few
/// that share them), the shorter ones whole - a contact list of thousands
/// checked against thousands of conversations in linear time.
#[derive(Clone, Debug, Default)]
pub struct NumberSet {
    long: std::collections::HashMap<String, Vec<String>>,
    short: std::collections::HashSet<String>,
}

impl NumberSet {
    pub fn new<'a>(numbers: impl IntoIterator<Item = &'a str>) -> Self {
        let mut s = NumberSet::default();
        for n in numbers {
            let d = digits(n);
            if d.is_empty() {
                continue;
            }
            if d.len() < 7 {
                s.short.insert(d);
            } else {
                s.long
                    .entry(d[d.len() - 7..].to_owned())
                    .or_default()
                    .push(d);
            }
        }
        s
    }

    /// Whether `n` is one of the set's numbers, as [`same_number`] says.
    pub fn contains(&self, n: &str) -> bool {
        let d = digits(n);
        if d.is_empty() {
            return false;
        }
        // (a number under seven digits is one only with an equal one; one
        // of seven or more shares its last seven with any it is one with)
        if d.len() < 7 {
            return self.short.contains(&d);
        }
        self.long
            .get(&d[d.len() - 7..])
            .is_some_and(|v| v.iter().any(|x| same_number(x, &d)))
    }
}

/// A number for a privacy-mode display: only its last two digits.
pub fn masked_number(n: &str) -> String {
    let digits: Vec<char> = n.chars().filter(|c| c.is_ascii_digit()).collect();
    let tail: String = digits[digits.len().saturating_sub(2)..].iter().collect();
    format!("•••{tail}")
}

/// A free text (a reason the phone or the companion gave) with every
/// number in it of five digits or more masked as [`masked_number`]: the
/// privacy mode's view of a text that may name a recipient.
pub fn masked_numbers_in(t: &str) -> String {
    let cs: Vec<char> = t.chars().collect();
    let mut out = String::with_capacity(t.len());
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        let starts =
            c.is_ascii_digit() || (c == '+' && cs.get(i + 1).is_some_and(|d| d.is_ascii_digit()));
        if !starts {
            out.push(c);
            i += 1;
            continue;
        }
        // the run: digits and the separators a number is written with,
        // ending at its last digit
        let (mut j, mut end, mut digits) = (i + 1, i + 1, usize::from(c.is_ascii_digit()));
        while let Some(&d) = cs.get(j) {
            if d.is_ascii_digit() {
                digits += 1;
                j += 1;
                end = j;
            } else if matches!(d, ' ' | '-' | '.' | '(' | ')' | '/') {
                j += 1;
            } else {
                break;
            }
        }
        let run: String = cs[i..end].iter().collect();
        if digits >= 5 {
            out.push_str(&masked_number(&run));
        } else {
            out.push_str(&run);
        }
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The number set says what [`same_number`] says, for every pair of a
    /// mix of lengths and spellings (short codes, national, international,
    /// one digit apart).
    #[test]
    fn the_number_set_agrees_with_same_number() {
        let numbers = [
            "",
            "abc",
            "1",
            "112",
            "22222",
            "123456",
            "1234567",
            "01234567",
            "+4915112345678",
            "015112345678",
            "0151 12345678",
            "12345678",
            "112345678",
            "5112345678",
            "+49 151 12345679",
            "+15555215554",
            "5555215554",
            "555-5215554",
            "15215554",
            "5215554",
            "215554",
            "+1 (555) 521-5554",
            "0049 151 1234 5678",
            "999999999999999",
            "99999999",
            "9999999",
            "999999",
        ];
        for set_of in 0..numbers.len() {
            let some: Vec<&str> = numbers.iter().copied().skip(set_of).step_by(3).collect();
            let set = NumberSet::new(some.iter().copied());
            for n in numbers {
                let want = some.iter().any(|x| same_number(x, n));
                assert_eq!(set.contains(n), want, "{n:?} in {some:?}");
            }
        }
    }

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

    /// MR-L3: an MMS's picture or file is named in the bubble, never empty.
    #[test]
    fn an_mms_names_its_attachments() {
        let m = Message::parse(&json!({"kind": "mms", "id": 4, "box": "inbox", "text": "",
            "addresses": [{"address": "+1"}],
            "attachments": [{"part_id": 1, "mime": "image/jpeg", "name": "IMG_1.jpg"},
                            {"part_id": 2, "mime": "application/smil", "name": null},
                            {"part_id": 3, "mime": "text/vcard", "name": "a.vcf"},
                            {"part_id": 4, "mime": "application/pdf", "name": "plan\u{202e}.pdf"}]}))
        .unwrap();
        assert_eq!(m.attachments.len(), 2, "{:?}", m.attachments);
        assert_eq!(m.attachments[0].label(false), "[picture]");
        assert_eq!(
            m.attachments[1].label(false),
            "[attachment: plan\u{fffd}.pdf]"
        );
        assert_eq!(m.attachments[1].label(true), "[attachment]");
    }

    /// MR-L1: a contact's number once, however many accounts add it.
    #[test]
    fn a_contacts_numbers_are_listed_once() {
        let c = Contact::parse(&json!({"id": 1, "name": "A", "numbers": [
            {"number": "+49 151 12345678", "normalized": "+4915112345678", "type": "mobile"},
            {"number": "0151 12345678", "normalized": "+4915112345678", "type": "mobile"},
            {"number": "+4915112345678", "normalized": null, "type": "mobile"},
            {"number": "030 1234567", "normalized": "+49301234567", "type": "home"}]}))
        .unwrap();
        assert_eq!(c.numbers.len(), 2, "{:?}", c.numbers);
    }

    #[test]
    fn numbers_are_compared_as_android_does() {
        assert!(same_number("+49 151 12345678", "015112345678"));
        assert!(same_number("+4915112345678", "+49 (151) 1234-5678"));
        assert!(!same_number("+4915112345678", "+4915112345679"));
        // short codes: only the same
        assert!(same_number("22000", "22000"));
        assert!(!same_number("122000", "22000"));
        assert!(!same_number("", ""));
    }

    #[test]
    fn numbers_in_a_text_are_masked() {
        assert_eq!(
            masked_numbers_in("invalid recipient +1 555-521-5554, try again"),
            "invalid recipient •••54, try again"
        );
        assert_eq!(
            masked_numbers_in("to 015555215554 and (555) 521 5556."),
            "to •••54 and (•••56."
        );
        // short numbers stay: codes, versions, counts
        assert_eq!(
            masked_numbers_in("error 4 of 12 (companion 0.2.0)"),
            "error 4 of 12 (companion 0.2.0)"
        );
        assert_eq!(masked_numbers_in(""), "");
    }
}
