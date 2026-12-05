//! The export of SMS/MMS and contacts (0.2.0), and the restore where
//! Android allows one.
//!
//! - Read through the companion's paging calls, every page:
//!   `threads.list` (offset), `messages.list` per conversation (cursor),
//!   `contacts.list` (offset); an MMS's attachments by `mms.part_data`.
//! - Written as the "SMS Backup & Restore" XML, CSV and a readable HTML
//!   page; the contacts as vCard 3.0 or 4.0 and CSV; the attachments into
//!   a folder. The folder is the user's alone (0700, files 0600), with a
//!   README that says it holds personal data. The XML is read back and its
//!   messages counted, the vCards too, before the export is called done.
//! - What is not in it, and why, from revision 5's `messages.stats` where
//!   the companion has it (drafts and the outbox while the companion is
//!   not the default SMS app, RCS chats, other SIMs' messages).
//! - RCS: the root read of Google Messages (branch messages-rcs) plugs in
//!   at [`RCS_SOURCE`], behind its own opt-in.
//! - Restore: SMS only, through the companion's `backup.restore.*` - the
//!   phone's user approves on the phone, and Android lets only the default
//!   SMS app write messages, so the companion asks to become it for the
//!   restore. Contacts: the .vcf handed to the phone's Contacts app (its
//!   VIEW intent): the phone's user confirms there.

pub mod formats;
pub mod xml;

use std::collections::HashMap;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Ctl};
use buddy_companion::setup::{self, SetupError, Trust};
use buddy_companion::{Session, Token};
use buddy_device::{Cmd, Device, SHORT};
use serde_json::{Value, json};

use crate::backup::{create_private, private_dir};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsgKind {
    Sms,
    Mms,
}

/// An MMS attachment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExPart {
    pub part_id: u64,
    pub mime: String,
    pub name: String,
    /// Its file in the export's folder (relative), once saved.
    pub file: Option<String>,
    pub size: u64,
}

/// A message as exported: every field the companion gives, the texts
/// whole (only characters XML refuses are left out).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExMessage {
    pub kind: MsgKind,
    pub id: u64,
    pub thread_id: u64,
    /// An SMS's address; an MMS's sender (or first recipient).
    pub address: String,
    /// An MMS's addresses with their roles (from, to, cc, bcc).
    pub addrs: Vec<(String, String)>,
    /// Milliseconds.
    pub date: u64,
    pub date_sent: u64,
    pub folder: String,
    pub read: bool,
    pub seen: bool,
    pub status: String,
    pub body: String,
    pub subject: Option<String>,
    pub sub_id: i64,
    pub locked: bool,
    pub m_type: Option<u64>,
    pub parts: Vec<ExPart>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExNumber {
    pub number: String,
    pub normalized: String,
    pub kind: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExContact {
    pub id: u64,
    pub name: String,
    pub starred: bool,
    pub numbers: Vec<ExNumber>,
}

/// A text as exported: characters XML refuses left out, at most 1 MB.
fn text(v: &Value, k: &str) -> String {
    let s = v.get(k).and_then(Value::as_str).unwrap_or("");
    let mut out: String = s.chars().filter(|c| xml::xml_char(*c)).collect();
    if out.len() > 1024 * 1024 {
        let mut cut = 1024 * 1024;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out
}

fn short(v: &Value, k: &str, max: usize) -> String {
    text(v, k).chars().take(max).collect()
}

impl ExMessage {
    pub fn parse(v: &Value) -> Option<ExMessage> {
        let kind = match v.get("kind").and_then(Value::as_str)? {
            "sms" => MsgKind::Sms,
            "mms" => MsgKind::Mms,
            _ => return None,
        };
        let addrs: Vec<(String, String)> = v
            .get("addresses")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .take(200)
                    .map(|x| (short(x, "address", 256), short(x, "role", 8)))
                    .filter(|(a, _)| !a.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let address = match kind {
            MsgKind::Sms => short(v, "address", 256),
            MsgKind::Mms => addrs
                .iter()
                .find(|(_, r)| r == "from")
                .or(addrs.first())
                .map(|(a, _)| a.clone())
                .unwrap_or_default(),
        };
        let parts = v
            .get("attachments")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .take(100)
                    .filter_map(|p| {
                        let mime = short(p, "mime", 100);
                        if mime.starts_with("text/plain") || mime == "application/smil" {
                            return None;
                        }
                        Some(ExPart {
                            part_id: p.get("part_id").and_then(Value::as_u64)?,
                            mime,
                            name: short(p, "name", 200),
                            file: None,
                            size: 0,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let u = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        let bo = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        Some(ExMessage {
            kind,
            id: v.get("id").and_then(Value::as_u64)?,
            thread_id: u("thread_id"),
            address,
            addrs,
            date: u("date"),
            date_sent: u("date_sent"),
            folder: short(v, "box", 16),
            read: bo("read", true),
            seen: bo("seen", true),
            status: short(v, "status", 16),
            body: match kind {
                MsgKind::Sms => text(v, "body"),
                MsgKind::Mms => text(v, "text"),
            },
            subject: v
                .get("subject")
                .and_then(Value::as_str)
                .map(|_| short(v, "subject", 1000)),
            sub_id: v.get("sub_id").and_then(Value::as_i64).unwrap_or(-1),
            locked: bo("locked", false),
            m_type: v.get("m_type").and_then(Value::as_u64),
            parts,
        })
    }

    /// Sent by this phone (else received).
    pub fn outgoing(&self) -> bool {
        matches!(
            self.folder.as_str(),
            "sent" | "outbox" | "failed" | "queued" | "draft"
        )
    }
}

impl ExContact {
    pub fn parse(v: &Value) -> Option<ExContact> {
        Some(ExContact {
            id: v.get("id").and_then(Value::as_u64)?,
            name: short(v, "name", 500),
            starred: v.get("starred").and_then(Value::as_bool).unwrap_or(false),
            numbers: v
                .get("numbers")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .take(100)
                        .map(|n| ExNumber {
                            number: short(n, "number", 100),
                            normalized: short(n, "normalized", 100),
                            kind: short(n, "type", 32),
                            label: short(n, "label", 100),
                        })
                        .filter(|n| !n.number.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

// --- what an export takes ------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub xml: bool,
    pub csv: bool,
    pub html: bool,
    /// The MMS attachments saved into `attachments/` (and into the XML).
    pub attachments: bool,
    pub contacts_vcf: bool,
    /// vCard 4.0 (else 3.0).
    pub vcard4: bool,
    pub contacts_csv: bool,
    /// The root read of Google Messages too (its own opt-in; only where
    /// [`RCS_SOURCE`] is set).
    pub rcs: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            xml: true,
            csv: true,
            html: true,
            attachments: true,
            contacts_vcf: true,
            vcard4: false,
            contacts_csv: true,
            rcs: false,
        }
    }
}

impl Options {
    pub fn messages(&self) -> bool {
        self.xml || self.csv || self.html
    }
    pub fn contacts(&self) -> bool {
        self.contacts_vcf || self.contacts_csv
    }
}

/// The hook for RCS chats: Google Messages' own database read through
/// root (`crate::rcs::read_google_messages`, as
/// `buddy_messages::bugle::Bugle`) and its chats mapped to [`ExMessage`]s
/// (`kind` SMS or MMS by whether they carry attachments; RCS has no box of
/// its own in the XML) by `crate::rcs::export_rcs` - the export offers it
/// behind its own opt-in ([`Options::rcs`]). (None in a build without the
/// root reader: the pane then says it is not in this build.)
pub type RcsReader = fn(&Device, &Cancel) -> Result<Vec<ExMessage>, String>;
pub const RCS_SOURCE: Option<RcsReader> = Some(crate::rcs::export_rcs);

/// How far an export is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub phase: String,
    pub threads: u64,
    pub threads_done: u64,
    pub messages: u64,
    pub attachments: u64,
    pub contacts: u64,
}

/// `messages.stats` as the export needs it: counts only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub restricted: bool,
    pub sub_filter: bool,
    pub default_sms_app: bool,
    pub read_sms_op: String,
    pub sms_total: Option<u64>,
    pub mms_total: Option<u64>,
    pub threads_empty: u64,
    pub none_readable: u64,
    pub partly_readable: u64,
    pub hidden: u64,
}

impl Stats {
    pub fn parse(v: &Value) -> Stats {
        let n = |a: &str, b: &str| v.get(a).and_then(|x| x.get(b)).and_then(Value::as_u64);
        Stats {
            restricted: v
                .get("restricted")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            sub_filter: v
                .get("sub_filter")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            default_sms_app: v
                .get("default_sms_app")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            read_sms_op: short(v, "read_sms_op", 16),
            sms_total: n("sms", "total"),
            mms_total: n("mms", "total"),
            threads_empty: n("threads", "empty").unwrap_or(0),
            none_readable: n("threads", "none_readable").unwrap_or(0),
            partly_readable: n("threads", "partly_readable").unwrap_or(0),
            hidden: v.get("hidden").and_then(Value::as_u64).unwrap_or(0),
        }
    }
}

/// What is not in an export, each as one line for the pane and the
/// README. `stats`: revision 5's counts (None: an older companion - then
/// only what is always true is said).
pub fn not_included(
    stats: Option<&Stats>,
    sms: u64,
    mms: u64,
    rcs_read: bool,
    attachments_failed: u64,
) -> Vec<String> {
    let mut out = Vec::new();
    match stats {
        Some(s) => {
            if s.read_sms_op == "ignore" {
                out.push("Android answers the companion's reads with empty lists (its READ_SMS app-op is \"ignore\"): allow SMS for the companion in the phone's settings.".into());
            }
            if let Some(t) = s.sms_total
                && t > sms
            {
                out.push(format!(
                    "{} of the phone's {t} SMS could not be read.",
                    t - sms
                ));
            }
            if let Some(t) = s.mms_total
                && t > mms
            {
                out.push(format!(
                    "{} of the phone's {t} MMS could not be read.",
                    t - mms
                ));
            }
            if s.restricted {
                out.push("Drafts, the outbox, failed and queued messages and MMS not downloaded yet: Android shows them only to the default SMS app (the companion is not).".into());
            }
            if s.sub_filter {
                out.push("Android 14 and later show an app only the messages of the SIMs of its user: another user's or profile's SIM messages are not in it.".into());
            }
            if s.threads_empty > 0 {
                out.push(format!("{} conversation(s) hold nothing Android's message store gives out - most likely RCS chats (Google Messages' chat features), which are not in Android's store at all.", s.threads_empty));
            }
            if s.none_readable + s.partly_readable > 0 {
                out.push(format!(
                    "{} conversation(s) could be read only in part, {} not at all.",
                    s.partly_readable, s.none_readable
                ));
            }
            if s.hidden > 0 {
                out.push(format!(
                    "{} message(s) are hidden by the phone's vendor (a spam or archive folder of its own).",
                    s.hidden
                ));
            }
        }
        None => out.push("This companion can't count what the phone has (update it to 0.3.0): what is missing can't be said. Always missing without root: RCS chats; while the companion is not the default SMS app: drafts, the outbox, failed and queued messages.".into()),
    }
    if !rcs_read {
        out.push("RCS chats (Google Messages' chat features) are not in Android's message store: they are not in this export. With root, the read of Google Messages' own database can add them (its own opt-in, where this build has it).".into());
    }
    if attachments_failed > 0 {
        out.push(format!(
            "{attachments_failed} MMS attachment(s) could not be fetched (too large for the connection, or gone)."
        ));
    }
    out
}

// --- the companion ----------------------------------------------------------------

/// A session with the companion of its own (the Messages tab's worker keeps
/// its own).
// gui-worker: export and call-log workers
pub fn connect(dev: &Device, trust: Trust) -> Result<Session, String> {
    let inst = setup::find(dev, trust).map_err(|e| match e {
        SetupError::NotInstalled => {
            "the axross companion is not installed on the phone (install it from the Messages tab)"
                .to_owned()
        }
        e => e.to_string(),
    })?;
    let token = Token::generate();
    setup::start(dev, &inst, &token).map_err(|e| e.to_string())?;
    setup::connect(
        dev,
        &inst,
        &token,
        env!("CARGO_PKG_VERSION"),
        Duration::from_secs(8),
    )
    .map_err(|e| e.to_string())
}

/// A call's error as the pane says it: a missing permission named, with
/// how to grant it.
pub fn call_error(e: buddy_companion::Error) -> String {
    match e {
        buddy_companion::Error::Remote { code, data, .. } if code == "permission_denied" => {
            let p = data
                .get("permission")
                .and_then(Value::as_str)
                .map(|p| p.trim_start_matches("android.permission."))
                .filter(|p| p.len() <= 64 && p.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
                .unwrap_or("");
            if p.is_empty() {
                "the companion lacks a permission it needs".into()
            } else {
                crate::messages::permission_text(p)
            }
        }
        e => e.to_string(),
    }
}

fn call(s: &Session, method: &str, params: Value) -> Result<Value, String> {
    s.call(method, params, Duration::from_secs(60))
        .map_err(call_error)
}

/// The most read (memory stays bounded; past it the export says so).
pub const MAX_THREADS: usize = 200_000;
pub const MAX_MESSAGES: usize = 2_000_000;
pub const MAX_CONTACTS: usize = 200_000;

/// What was read from the phone.
#[derive(Debug, Default)]
pub struct Read {
    pub messages: Vec<ExMessage>,
    pub contacts: Vec<ExContact>,
    /// Address -> the name the phone's conversations give it.
    pub names: HashMap<String, String>,
    /// Thread -> its title (names or numbers).
    pub titles: HashMap<u64, String>,
    pub stats: Option<Stats>,
    pub capped: bool,
    pub rcs_read: bool,
}

/// Reads every page of the conversations, their messages and the contacts.
// gui-worker: the export's worker
pub fn read_all(
    s: &Session,
    opts: &Options,
    cancel: &Cancel,
    p: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Read, String> {
    let mut r = Read::default();
    if opts.messages() {
        p.phase = "reading the conversations".into();
        on_progress(p);
        let mut threads: Vec<u64> = Vec::new();
        let mut offset = 0u64;
        loop {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            let v = call(s, "threads.list", json!({"offset": offset, "limit": 500}))?;
            let page = v
                .get("threads")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for t in &page {
                let Some(id) = t.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                if threads.contains(&id) {
                    continue;
                }
                let mut title = Vec::new();
                for rc in t
                    .get("recipients")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .take(50)
                {
                    let a = short(rc, "address", 256);
                    let n = short(rc, "name", 200);
                    if !a.is_empty() && !n.is_empty() {
                        r.names.insert(a.clone(), n.clone());
                    }
                    title.push(if n.is_empty() { a } else { n });
                }
                r.titles.insert(id, title.join(", "));
                threads.push(id);
            }
            p.threads = threads.len() as u64;
            on_progress(p);
            let next = v
                .get("next_offset")
                .and_then(Value::as_u64)
                .filter(|n| *n > offset && !page.is_empty());
            match next {
                Some(n) if threads.len() < MAX_THREADS => offset = n,
                Some(_) => {
                    r.capped = true;
                    break;
                }
                None => break,
            }
        }
        p.phase = "reading the messages".into();
        for t in threads {
            let mut before: Option<Value> = None;
            let mut last_key: Option<(u64, u8, u64)> = None;
            loop {
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                let mut params = json!({"thread_id": t, "limit": 500});
                if let Some(b) = &before {
                    params["before"] = b.clone();
                }
                let v = call(s, "messages.list", params)?;
                for m in v
                    .get("messages")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(m) = ExMessage::parse(m) {
                        r.messages.push(m);
                    }
                }
                p.messages = r.messages.len() as u64;
                on_progress(p);
                if r.messages.len() >= MAX_MESSAGES {
                    r.capped = true;
                    break;
                }
                // (the cursor must move on: a companion that gives the same
                // one again is not followed for ever)
                let next = v.get("next").filter(|n| n.is_object()).cloned();
                let key = next.as_ref().map(|n| {
                    (
                        n.get("date").and_then(Value::as_u64).unwrap_or(0),
                        u8::from(n.get("kind").and_then(Value::as_str) == Some("sms")),
                        n.get("id").and_then(Value::as_u64).unwrap_or(0),
                    )
                });
                match (next, key) {
                    (Some(n), Some(k)) if last_key.is_none_or(|l| k < l) => {
                        last_key = Some(k);
                        before = Some(n);
                    }
                    _ => break,
                }
            }
            p.threads_done += 1;
            on_progress(p);
            if r.capped {
                break;
            }
        }
        // (one message once, whichever page had it)
        let mut seen = std::collections::HashSet::new();
        r.messages
            .retain(|m| seen.insert((m.kind == MsgKind::Sms, m.id)));
        r.messages
            .sort_by(|a, b| a.date.cmp(&b.date).then(a.id.cmp(&b.id)));
        if s.hello.has("messages.stats") {
            r.stats = call(s, "messages.stats", json!({}))
                .ok()
                .map(|v| Stats::parse(&v));
        }
    }
    if opts.contacts() {
        p.phase = "reading the contacts".into();
        on_progress(p);
        let mut offset = 0u64;
        loop {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            let v = call(s, "contacts.list", json!({"offset": offset, "limit": 1000}))?;
            let page = v
                .get("contacts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for c in &page {
                if let Some(c) = ExContact::parse(c)
                    && !r.contacts.iter().any(|x| x.id == c.id)
                {
                    r.contacts.push(c);
                }
            }
            p.contacts = r.contacts.len() as u64;
            on_progress(p);
            let next = v
                .get("next_offset")
                .and_then(Value::as_u64)
                .filter(|n| *n > offset && !page.is_empty());
            match next {
                Some(n) if r.contacts.len() < MAX_CONTACTS => offset = n,
                Some(_) => {
                    r.capped = true;
                    break;
                }
                None => break,
            }
        }
    }
    Ok(r)
}

/// An attachment's file name in the export: `<mms id>-<part id>-<name>`,
/// only safe characters (never a path).
pub fn part_file_name(msg: u64, part: &ExPart) -> String {
    let clean: String = part
        .name
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(60)
        .collect();
    let clean = clean.trim_start_matches('.');
    let ext = match part.mime.as_str() {
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "video/mp4" => ".mp4",
        "video/3gpp" => ".3gp",
        "audio/amr" => ".amr",
        "text/x-vcard" | "text/vcard" => ".vcf",
        _ => ".bin",
    };
    if clean.is_empty() {
        format!("{msg}-{}{ext}", part.part_id)
    } else if clean.contains('.') {
        format!("{msg}-{}-{clean}", part.part_id)
    } else {
        format!("{msg}-{}-{clean}{ext}", part.part_id)
    }
}

/// The MMS attachments fetched (`mms.part_data`) into `dir`; the count
/// that could not be.
// gui-worker: the export's worker
pub fn fetch_attachments(
    s: &Session,
    messages: &mut [ExMessage],
    dir: &Path,
    cancel: &Cancel,
    p: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<u64, String> {
    let mut failed = 0;
    let mut made = false;
    if !s.hello.has("mms.part_data") {
        return Ok(messages.iter().map(|m| m.parts.len() as u64).sum());
    }
    p.phase = "fetching the MMS attachments".into();
    for m in messages.iter_mut().filter(|m| m.kind == MsgKind::Mms) {
        for part in &mut m.parts {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            let got = call(s, "mms.part_data", json!({"part_id": part.part_id})).and_then(|v| {
                let blob = v
                    .get("data")
                    .and_then(|d| d.get("blob"))
                    .and_then(Value::as_u64)
                    .ok_or("no data")?;
                s.take_blob(blob)
                    .ok_or_else(|| "the attachment did not arrive whole".to_owned())
            });
            let Ok(bytes) = got else {
                failed += 1;
                continue;
            };
            if !made {
                private_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                made = true;
            }
            let name = part_file_name(m.id, part);
            let path = dir.join(&name);
            let mut f = create_private(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            f.write_all(&bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            part.file = Some(format!("attachments/{name}"));
            part.size = bytes.len() as u64;
            p.attachments += 1;
            on_progress(p);
        }
    }
    Ok(failed)
}

/// What an export wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Written {
    pub dir: PathBuf,
    pub files: Vec<String>,
    pub sms: u64,
    pub mms: u64,
    pub attachments: u64,
    pub contacts: u64,
    pub missing: Vec<String>,
    /// The XML and the vCards were read back and hold what was written.
    pub verified: Vec<String>,
}

impl Written {
    pub fn summary(&self) -> String {
        format!(
            "{} SMS, {} MMS ({} attachments), {} contacts - {}",
            self.sms,
            self.mms,
            self.attachments,
            self.contacts,
            if self.verified.is_empty() {
                "written".into()
            } else {
                format!("{} read back and checked", self.verified.join(", "))
            }
        )
    }
}

pub const PRIVACY_NOTICE: &str = "This folder holds personal data: messages, phone numbers, names and the pictures people sent. It was written for this computer's user alone (on Linux and macOS: readable by no one else). Keep it private, never upload it anywhere you don't trust, and delete it when it is not needed any more.";

/// A new file in the export's folder (0600).
// gui-worker: the export's worker
fn new_file(dir: &Path, name: &str) -> Result<BufWriter<fs::File>, String> {
    let p = dir.join(name);
    create_private(&p)
        .map(BufWriter::new)
        .map_err(|e| format!("{}: {e}", p.display()))
}

fn io(e: std::io::Error) -> String {
    format!("the export could not be written: {e}")
}

/// The files written into `dir` (made by the caller, 0700).
// gui-worker: the export's worker
pub fn write_all(
    dir: &Path,
    r: &Read,
    opts: &Options,
    missing: &[String],
    created_ms: u64,
) -> Result<Written, String> {
    let mut w = Written {
        dir: dir.to_path_buf(),
        sms: r.messages.iter().filter(|m| m.kind == MsgKind::Sms).count() as u64,
        mms: r.messages.iter().filter(|m| m.kind == MsgKind::Mms).count() as u64,
        attachments: r
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter(|p| p.file.is_some())
            .count() as u64,
        contacts: r.contacts.len() as u64,
        missing: missing.to_vec(),
        ..Default::default()
    };
    let name_of = |a: &str| r.names.get(a).cloned().unwrap_or_default();
    // README: the notice, what is in it, what is not
    {
        let mut f = new_file(dir, "README.txt")?;
        let mut t = format!(
            "axross-android-buddy export, {}\n\n{PRIVACY_NOTICE}\n\nIn it: {} SMS, {} MMS, {} attachments, {} contacts.\n",
            crate::backup::utc_text((created_ms / 1000) as i64),
            w.sms,
            w.mms,
            w.attachments,
            w.contacts
        );
        if r.capped {
            t.push_str(
                "\nThe phone had more than this program reads at once: the oldest are left out.\n",
            );
        }
        if !missing.is_empty() {
            t.push_str("\nNot in it:\n");
            for m in missing {
                t.push_str(&format!("- {m}\n"));
            }
        }
        t.push_str("\nsms-backup.xml is in the format of \"SMS Backup & Restore\" (that app and others restore it); messages.csv and messages.html are for reading; contacts.vcf imports into any contacts app.\n");
        f.write_all(t.as_bytes()).map_err(io)?;
        f.flush().map_err(io)?;
        w.files.push("README.txt".into());
    }
    if opts.xml {
        let mut f = new_file(dir, "sms-backup.xml")?;
        formats::sbr_head(&mut f, r.messages.len(), created_ms).map_err(io)?;
        for m in &r.messages {
            let mut data = |k: usize| -> Option<Vec<u8>> {
                let rel = m.parts.get(k)?.file.as_ref()?;
                if !opts.attachments {
                    return None;
                }
                fs::read(dir.join(rel)).ok()
            };
            formats::sbr_message(&mut f, m, &name_of(&m.address), &mut data).map_err(io)?;
        }
        formats::sbr_tail(&mut f).map_err(io)?;
        f.flush().map_err(io)?;
        drop(f);
        // read back: well-formed, and every message there
        let back = fs::read(dir.join("sms-backup.xml")).map_err(io)?;
        let back =
            String::from_utf8(back).map_err(|_| "the XML written is not UTF-8".to_owned())?;
        let (mut sms, mut mms) = (0u64, 0u64);
        xml::each_element(&back, false, &mut |e| {
            match (e.name.as_str(), e.depth) {
                ("sms", 1) => sms += 1,
                ("mms", 1) => mms += 1,
                _ => {}
            }
            Ok(())
        })
        .map_err(|e| format!("the XML written does not read back: {e}"))?;
        if (sms, mms) != (w.sms, w.mms) {
            return Err(format!(
                "the XML written holds {sms} SMS and {mms} MMS, not {} and {}",
                w.sms, w.mms
            ));
        }
        w.files.push("sms-backup.xml".into());
        w.verified.push("the XML".into());
    }
    if opts.csv {
        let mut f = new_file(dir, "messages.csv")?;
        formats::csv_row(
            &mut f,
            &[
                "date (UTC)",
                "date_ms",
                "kind",
                "direction",
                "box",
                "conversation",
                "address",
                "contact",
                "text",
                "attachments",
                "read",
                "sim",
            ],
        )
        .map_err(io)?;
        for m in &r.messages {
            let addr = if m.kind == MsgKind::Mms && !m.addrs.is_empty() {
                m.addrs
                    .iter()
                    .map(|(a, _)| a.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            } else {
                m.address.clone()
            };
            let att = m
                .parts
                .iter()
                .map(|p| p.file.clone().unwrap_or_else(|| p.mime.clone()))
                .collect::<Vec<_>>()
                .join("; ");
            formats::csv_row(
                &mut f,
                &[
                    &crate::backup::utc_text((m.date / 1000) as i64),
                    &m.date.to_string(),
                    if m.kind == MsgKind::Sms { "sms" } else { "mms" },
                    if m.outgoing() { "out" } else { "in" },
                    &m.folder,
                    &m.thread_id.to_string(),
                    &addr,
                    &name_of(&m.address),
                    &m.body,
                    &att,
                    if m.read { "1" } else { "0" },
                    &m.sub_id.to_string(),
                ],
            )
            .map_err(io)?;
        }
        f.flush().map_err(io)?;
        w.files.push("messages.csv".into());
    }
    if opts.html {
        let mut f = new_file(dir, "messages.html")?;
        let mut t = String::from(formats::HTML_HEAD);
        t.push_str(&format!(
            "<p class=\"notice\">{}</p>\n<p>{} SMS, {} MMS, written {}.</p>\n",
            formats::html(PRIVACY_NOTICE),
            w.sms,
            w.mms,
            crate::backup::utc_text((created_ms / 1000) as i64)
        ));
        f.write_all(t.as_bytes()).map_err(io)?;
        // by conversation, newest conversation first
        let mut by: HashMap<u64, Vec<&ExMessage>> = HashMap::new();
        for m in &r.messages {
            by.entry(m.thread_id).or_default().push(m);
        }
        let mut order: Vec<(u64, u64)> = by
            .iter()
            .map(|(t, ms)| (*t, ms.last().map_or(0, |m| m.date)))
            .collect();
        order.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        for (t, _) in order {
            let title = r
                .titles
                .get(&t)
                .cloned()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Conversation {t}"));
            let mut s = format!("<h2>{}</h2>\n", formats::html(&title));
            for m in &by[&t] {
                s.push_str(&format!(
                    "<div class=\"m{}\"><div class=\"meta\">{} · {}{}</div>{}",
                    if m.outgoing() { " out" } else { "" },
                    formats::html(&crate::backup::utc_text((m.date / 1000) as i64)),
                    formats::html(if m.outgoing() { "sent" } else { "received" }),
                    if m.outgoing() || m.address.is_empty() {
                        String::new()
                    } else {
                        let n = name_of(&m.address);
                        format!(
                            " · {}",
                            formats::html(if n.is_empty() { &m.address } else { &n })
                        )
                    },
                    formats::html(&m.body)
                ));
                for p in &m.parts {
                    match &p.file {
                        Some(rel) if p.mime.starts_with("image/") => s.push_str(&format!(
                            "<img src=\"{}\" alt=\"{}\">",
                            formats::href(rel),
                            formats::html(&p.name)
                        )),
                        Some(rel) => s.push_str(&format!(
                            "<div><a href=\"{}\">{}</a></div>",
                            formats::href(rel),
                            formats::html(if p.name.is_empty() { rel } else { &p.name })
                        )),
                        None => s.push_str(&format!(
                            "<div class=\"meta\">[{} not saved]</div>",
                            formats::html(&p.mime)
                        )),
                    }
                }
                s.push_str("</div>\n");
            }
            f.write_all(s.as_bytes()).map_err(io)?;
        }
        f.write_all(b"</body></html>\n").map_err(io)?;
        f.flush().map_err(io)?;
        w.files.push("messages.html".into());
    }
    if opts.contacts_vcf {
        let mut f = new_file(dir, "contacts.vcf")?;
        formats::vcards(&mut f, &r.contacts, opts.vcard4).map_err(io)?;
        f.flush().map_err(io)?;
        drop(f);
        let back = fs::read_to_string(dir.join("contacts.vcf")).map_err(io)?;
        let cards = formats::read_vcards(&back)
            .map_err(|e| format!("the vCards written do not read back: {e}"))?;
        if cards.len() != r.contacts.len() {
            return Err(format!(
                "the vCard file holds {} contacts, not {}",
                cards.len(),
                r.contacts.len()
            ));
        }
        w.files.push("contacts.vcf".into());
        w.verified.push("the vCards".into());
    }
    if opts.contacts_csv {
        let mut f = new_file(dir, "contacts.csv")?;
        let most = r
            .contacts
            .iter()
            .map(|c| c.numbers.len())
            .max()
            .unwrap_or(1)
            .max(1);
        let mut head: Vec<String> = vec!["Name".into(), "Starred".into()];
        for k in 1..=most {
            head.push(format!("Phone {k} - Type"));
            head.push(format!("Phone {k} - Value"));
        }
        let head: Vec<&str> = head.iter().map(String::as_str).collect();
        formats::csv_row(&mut f, &head).map_err(io)?;
        for c in &r.contacts {
            let mut row: Vec<String> =
                vec![c.name.clone(), if c.starred { "yes" } else { "" }.into()];
            for n in &c.numbers {
                row.push(if n.kind == "custom" && !n.label.is_empty() {
                    n.label.clone()
                } else {
                    n.kind.clone()
                });
                row.push(n.number.clone());
            }
            let row: Vec<&str> = row.iter().map(String::as_str).collect();
            formats::csv_row(&mut f, &row).map_err(io)?;
        }
        f.flush().map_err(io)?;
        w.files.push("contacts.csv".into());
    }
    Ok(w)
}

/// The export's folder: `<base>/<phone>/export-<date>-<time>` (new, 0700).
// gui-worker: the export's worker
pub fn new_dir(base: &Path, phone_folder: &str, created_ms: u64) -> Result<PathBuf, String> {
    let (y, mo, d, h, mi, s) = crate::backup::civil((created_ms / 1000) as i64);
    let parent = base.join(phone_folder);
    private_dir(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    for k in 0..100 {
        let name = if k == 0 {
            format!("export-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
        } else {
            format!("export-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{k}")
        };
        let p = parent.join(name);
        match fs::create_dir(&p) {
            Ok(()) => {
                private_dir(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    Err("no free folder name for the export".into())
}

/// A whole export: read, fetch the attachments, write, check.
// gui-worker: the export's worker
#[allow(clippy::too_many_arguments)]
pub fn export(
    dev: &Device,
    trust: Trust,
    base: &Path,
    phone_folder: &str,
    opts: &Options,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Written, String> {
    if !opts.messages() && !opts.contacts() {
        return Err("choose what to export".into());
    }
    if !base.is_absolute() {
        return Err("choose the folder on this computer the export goes to".into());
    }
    let mut p = Progress {
        phase: "connecting to the companion".into(),
        ..Default::default()
    };
    on_progress(&p);
    let s = connect(dev, trust)?;
    let mut r = read_all(&s, opts, cancel, &mut p, on_progress)?;
    let created_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if opts.rcs
        && let Some(reader) = RCS_SOURCE
    {
        p.phase = "reading Google Messages (root)".into();
        on_progress(&p);
        let mut more = reader(dev, cancel)?;
        r.messages.append(&mut more);
        r.messages
            .sort_by(|a, b| a.date.cmp(&b.date).then(a.id.cmp(&b.id)));
        r.rcs_read = true;
    }
    let dir = new_dir(base, phone_folder, created_ms)?;
    let failed = if opts.attachments && opts.messages() {
        fetch_attachments(
            &s,
            &mut r.messages,
            &dir.join("attachments"),
            cancel,
            &mut p,
            on_progress,
        )?
    } else {
        0
    };
    s.close();
    let sms = r.messages.iter().filter(|m| m.kind == MsgKind::Sms).count() as u64;
    let mms = r.messages.len() as u64 - sms;
    let missing = if opts.messages() {
        not_included(r.stats.as_ref(), sms, mms, r.rcs_read, failed)
    } else {
        Vec::new()
    };
    p.phase = "writing".into();
    on_progress(&p);
    let w = write_all(&dir, &r, opts, &missing, created_ms)?;
    log::info!(
        "export: {} SMS, {} MMS, {} attachments, {} contacts written",
        w.sms,
        w.mms,
        w.attachments,
        w.contacts
    );
    Ok(w)
}

// --- the restore ---------------------------------------------------------------------

/// One SMS to restore (what `backup.restore.chunk` takes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreSms {
    pub address: String,
    pub body: String,
    pub date: u64,
    pub date_sent: u64,
    pub folder: &'static str,
    pub read: bool,
    pub seen: bool,
}

impl RestoreSms {
    fn json(&self) -> Value {
        // (the SIM is left to the phone: an id from another phone or an
        // older SIM would name the wrong one)
        json!({"kind": "sms", "address": self.address, "body": self.body, "date": self.date,
               "date_sent": self.date_sent, "box": self.folder, "read": self.read,
               "seen": self.seen, "sub_id": -1})
    }
}

/// An "SMS Backup & Restore" file's SMS (MMS are counted, not restored).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestoreFile {
    pub sms: Vec<RestoreSms>,
    pub mms: u64,
    /// SMS of a kind Android has no box for (left out).
    pub odd: u64,
}

/// The most SMS one restore takes (the companion's limit).
pub const MAX_RESTORE: usize = 1_000_000;

pub fn read_restore_file(text: &str) -> Result<RestoreFile, String> {
    let mut out = RestoreFile::default();
    let mut root: Option<String> = None;
    xml::each_element(text, true, &mut |e| {
        if e.depth == 0 {
            root = Some(e.name.clone());
            if e.name != "smses" {
                return Err("not an SMS backup (its root is not <smses>)".into());
            }
            return Ok(());
        }
        match (e.name.as_str(), e.depth) {
            ("mms", 1) => out.mms += 1,
            ("sms", 1) => {
                let num = |k: &str| e.get(k).and_then(|v| v.trim().parse::<u64>().ok());
                let ty = num("type").unwrap_or(0);
                let Some(folder) = u8::try_from(ty).ok().and_then(formats::sms_folder) else {
                    out.odd += 1;
                    return Ok(());
                };
                let Some(date) = num("date") else {
                    out.odd += 1;
                    return Ok(());
                };
                let text = |k: &str| e.get(k).filter(|v| *v != "null").unwrap_or("").to_owned();
                if out.sms.len() >= MAX_RESTORE {
                    return Err(format!("more than {MAX_RESTORE} SMS in one file"));
                }
                out.sms.push(RestoreSms {
                    // (bounded as the companion counts: UTF-16 units, Java's
                    // String length - review 0.2.0 correctness L6)
                    address: utf16_prefix(&text("address"), 256),
                    body: utf16_prefix(&text("body"), 100_000),
                    date,
                    date_sent: num("date_sent").unwrap_or(0),
                    folder,
                    read: num("read") != Some(0),
                    seen: true,
                });
            }
            _ => {}
        }
        Ok(())
    })?;
    if root.is_none() {
        return Err("an empty file".into());
    }
    Ok(out)
}

/// A restore's states as the pane shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreState {
    /// The phone shows its question: the user answers there.
    Asking,
    Writing {
        done: u64,
        total: u64,
    },
}

/// What a restore did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restored {
    pub inserted: u64,
    pub skipped: u64,
    pub rejected: u64,
    /// The messaging app that was the default before: the user makes it
    /// the default again (Android lets no app give the role back).
    pub previous_default: Option<String>,
}

/// How long the phone's user has to answer (the companion's own limit is
/// 5 minutes).
pub const ASK_LIMIT: Duration = Duration::from_secs(330);

/// The longest prefix of `s` of at most `max` UTF-16 units (never a cut
/// surrogate pair).
pub fn utf16_prefix(s: &str, max: usize) -> String {
    let mut units = 0;
    let mut end = 0;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > max {
            break;
        }
        end = i + c.len_utf8();
    }
    s[..end].to_owned()
}

/// Ends a restore on the companion whatever way the restore stops (review
/// 0.2.0 correctness F2, robustness M3): `backup.restore.end` sent once,
/// best effort, on the restore's own session (the companion takes it only
/// from there; a closed session ends it on the companion's side). With
/// the end the companion asks the phone's user to make their messaging
/// app the default again.
struct EndGuard<'a> {
    s: &'a Session,
    id: u64,
    ended: bool,
}

impl EndGuard<'_> {
    // gui-worker: the restore's worker
    fn end(&mut self) -> Option<Value> {
        if self.ended {
            return None;
        }
        self.ended = true;
        if !self.s.is_open() {
            return None;
        }
        call(self.s, "backup.restore.end", json!({"restore_id": self.id})).ok()
    }
}

impl Drop for EndGuard<'_> {
    // gui-worker: the restore's worker
    fn drop(&mut self) {
        let _ = self.end();
    }
}

/// What the pane says after a restore that stopped once the phone's user
/// had said yes: how many were written, and that the messaging app must
/// be made the default again.
fn stopped_after_yes(why: &str, done: &Restored) -> String {
    let app = done
        .previous_default
        .as_deref()
        .map(|p| format!(" ({p})"))
        .unwrap_or_default();
    format!(
        "partly restored: {why}. {} SMS were written before it stopped ({} were there already). On the phone, make your messaging app{app} the default SMS app again (Settings › Apps › Default apps › SMS app) - the companion asks for it in a notification.",
        done.inserted, done.skipped
    )
}

/// Restores SMS through the companion: it asks the phone's user, becomes
/// the default SMS app with their yes, inserts what is not there yet, and
/// asks them at the end to make their own app the default again. The end
/// is sent on every way out after the start - an error, a cancel, the
/// phone not answering - so the companion never stays the default SMS app
/// with a restore nobody ends.
// gui-worker: the restore's worker
pub fn restore(
    dev: &Device,
    trust: Trust,
    items: &[RestoreSms],
    cancel: &Cancel,
    on_state: &mut dyn FnMut(RestoreState),
) -> Result<Restored, String> {
    if items.is_empty() {
        return Err("no SMS in the file".into());
    }
    let s = connect(dev, trust)?;
    if !s.hello.has("backup.restore") {
        return Err("this companion can't restore messages (update it)".into());
    }
    let v = call(
        &s,
        "backup.restore.begin",
        json!({"sms_count": items.len(), "source": "axross-android-buddy"}),
    )?;
    let id = v
        .get("restore_id")
        .and_then(Value::as_u64)
        .ok_or("the companion gave no restore id")?;
    let mut guard = EndGuard {
        s: &s,
        id,
        ended: false,
    };
    on_state(RestoreState::Asking);
    let started = Instant::now();
    loop {
        if cancel.is_cancelled() {
            return Err("cancelled: nothing was written".into());
        }
        if started.elapsed() > ASK_LIMIT {
            return Err("the phone's user did not answer: nothing was written".into());
        }
        if !s.is_open() {
            return Err(format!(
                "the companion closed the connection ({}): nothing was written",
                s.reason()
            ));
        }
        let Ok(ev) = s.events().recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        if ev.name != "backup.restore.state"
            || ev.data.get("restore_id").and_then(Value::as_u64) != Some(id)
        {
            continue;
        }
        match ev.data.get("state").and_then(Value::as_str).unwrap_or("") {
            "approved" => break,
            "denied" => return Err("the phone's user said no: nothing was written".into()),
            "not_default_sms_app" => {
                return Err("Android refused: only the default SMS app may write messages, and the companion was not made the default on the phone. Nothing was written.".into());
            }
            "expired" => {
                return Err("the phone's user did not answer in time: nothing was written".into());
            }
            _ => {}
        }
    }
    let mut done = Restored::default();
    let total = items.len() as u64;
    let mut failed = None;
    for chunk in items.chunks(500) {
        if cancel.is_cancelled() {
            break;
        }
        let items: Vec<Value> = chunk.iter().map(RestoreSms::json).collect();
        let v = match call(
            &s,
            "backup.restore.chunk",
            json!({"restore_id": id, "items": items}),
        ) {
            Ok(v) => v,
            Err(e) => {
                failed = Some(e);
                break;
            }
        };
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        done.inserted += n("inserted");
        done.skipped += n("skipped");
        done.rejected += n("rejected");
        on_state(RestoreState::Writing {
            done: done.inserted + done.skipped + done.rejected,
            total,
        });
    }
    let end = guard.end();
    drop(guard);
    if let Some(v) = &end {
        done.previous_default = v
            .get("previous_default_sms_package")
            .and_then(Value::as_str)
            .filter(|p| crate::messenger::valid_package(p))
            .map(str::to_owned);
    }
    log::info!(
        "restore: {} inserted, {} skipped, {} rejected{}",
        done.inserted,
        done.skipped,
        done.rejected,
        if end.is_some() { "" } else { " (not ended)" }
    );
    s.close();
    if let Some(e) = failed {
        return Err(stopped_after_yes(&e, &done));
    }
    if cancel.is_cancelled() {
        return Err(stopped_after_yes("cancelled", &done));
    }
    if end.is_none() {
        return Err(stopped_after_yes(
            "the companion did not confirm the end",
            &done,
        ));
    }
    Ok(done)
}

// --- contacts into the phone ---------------------------------------------------------------

/// The pushed vCard files' prefix in the share folder.
pub const VCF_PREFIX: &str = "axross-contacts-";

/// A .vcf handed to the phone's Contacts app: pushed into the share folder
/// of the media store, and opened with a VIEW intent - the phone's user
/// confirms the import there. Returns the file's path on the phone (it is
/// removed again with [`remove_pushed`], or when older than an hour at the
/// next import).
// gui-worker: the import's worker
pub fn import_vcf(dev: &Device, vcf: &Path, cancel: &Cancel) -> Result<String, String> {
    let meta = fs::metadata(vcf).map_err(|e| format!("{}: {e}", vcf.display()))?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 64 * 1024 * 1024 {
        return Err("not a vCard file (empty, a folder, or over 64 MB)".into());
    }
    let text =
        fs::read_to_string(vcf).map_err(|_| "not a vCard file (not UTF-8 text)".to_owned())?;
    let cards = formats::read_vcards(&text).map_err(|e| format!("not a vCard file: {e}"))?;
    if cards.is_empty() {
        return Err("the file holds no contact".into());
    }
    sweep_pushed(dev, false);
    let stamp = crate::backup::now_secs();
    let name = format!("{VCF_PREFIX}{stamp}.vcf");
    let dir = crate::messenger::SHARE_DIR;
    let target = format!("{dir}/{name}");
    let user = buddy_device::packages::current_user(dev).map_err(|e| e.to_string())?;
    dev.run_ok(&Cmd::new("mkdir").lit("-p").lit(dir), &Ctl::timeout(SHORT))
        .map_err(|e| e.to_string())?;
    let ctl = Ctl::stall(Duration::from_secs(30)).with_cancel(cancel);
    let mut s = buddy_adb::sync::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)
        .map_err(|e| e.to_string())?;
    s.send(
        target.as_bytes(),
        0o644,
        buddy_adb::sync::now_mtime(),
        &mut text.as_bytes(),
        &mut |_| {},
    )
    .map_err(|e| e.to_string())?;
    s.quit();
    let mut uri = None;
    for i in 0..12 {
        if cancel.is_cancelled() {
            remove_pushed(dev, &target);
            return Err("cancelled".into());
        }
        let out = dev
            .run_ok(
                &Cmd::new("content")
                    .lit("query")
                    .lit("--user")
                    .arg(&user.to_string())
                    .map_err(|e| e.to_string())?
                    .lit("--uri")
                    .lit("content://media/external/file")
                    .lit("--projection")
                    .lit("_id")
                    .lit("--where")
                    .arg(&format!(
                        "_data='/storage/emulated/0/Download/axross-share/{name}'"
                    ))
                    .map_err(|e| e.to_string())?,
                &Ctl::timeout(SHORT),
            )
            .map(|o| o.stdout_text())
            .unwrap_or_default();
        uri = crate::messenger::media_uri(&out);
        if uri.is_some() {
            break;
        }
        if i == 0 {
            let _ = dev.run(
                &Cmd::new("am")
                    .lit("broadcast")
                    .lit("-a")
                    .lit("android.intent.action.MEDIA_SCANNER_SCAN_FILE")
                    .lit("-d")
                    .arg(&format!("file://{target}"))
                    .map_err(|e| e.to_string())?,
                &Ctl::timeout(SHORT),
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let Some(uri) = uri else {
        remove_pushed(dev, &target);
        return Err("the phone's media store did not take the file in time: try again".into());
    };
    let c = Cmd::new("am")
        .lit("start")
        .lit("--user")
        .arg(&user.to_string())
        .map_err(|e| e.to_string())?
        .lit("-a")
        .lit("android.intent.action.VIEW")
        .lit("-d")
        .arg(&uri)
        .map_err(|e| e.to_string())?
        .lit("-t")
        .lit("text/x-vcard")
        .lit("--grant-read-uri-permission");
    let out = dev
        .run(&c, &Ctl::timeout(SHORT))
        .map_err(|e| e.to_string())?;
    let said = out.stdout_text() + &String::from_utf8_lossy(&out.stderr);
    if out.status != 0 || said.contains("Error") {
        remove_pushed(dev, &target);
        return Err(
            "no app on the phone opens vCard files (install or enable a contacts app)".into(),
        );
    }
    log::info!(
        "contacts: a vCard file of {} contacts handed to the phone",
        cards.len()
    );
    Ok(target)
}

/// The pushed vCard removed from the phone.
// gui-worker: the import's worker
pub fn remove_pushed(dev: &Device, target: &str) {
    let dir = crate::messenger::SHARE_DIR;
    let Some(name) = target.strip_prefix(&format!("{dir}/")) else {
        return;
    };
    if !name.starts_with(VCF_PREFIX) || name.contains('/') {
        return;
    }
    if let Ok(c) = Cmd::new("rm").lit("-f").lit("--").path(target.as_bytes()) {
        let _ = dev.run(&c, &Ctl::timeout(SHORT));
    }
}

/// Pushed vCards older than an hour (or all) removed from the share folder.
// gui-worker: the import's worker
pub fn sweep_pushed(dev: &Device, all: bool) {
    let dir = crate::messenger::SHARE_DIR;
    let Ok(list) = buddy_device::files::list(dev, dir.as_bytes(), &Ctl::timeout(SHORT)) else {
        return;
    };
    let now = crate::backup::now_secs();
    for e in list {
        if e.is_dir() || !e.name.starts_with(VCF_PREFIX.as_bytes()) {
            continue;
        }
        if all || now - e.stat.mtime > 3600 {
            remove_pushed(dev, &format!("{dir}/{}", String::from_utf8_lossy(&e.name)));
        }
    }
}
