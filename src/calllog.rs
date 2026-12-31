//! The phone's call log, read-only (0.2.0): number and name, the kind of
//! call (in, out, missed, rejected, blocked, ...), date, duration, SIM.
//!
//! Android guards it with READ_CALL_LOG. Two ways in, in this order:
//!
//! 1. the companion's `calls.list` (protocol 2 revision 5, capability
//!    `calls.list`; the companion holds READ_CALL_LOG - granted over ADB
//!    from here, as its other permissions);
//! 2. the ADB shell: `content query --uri content://call_log/calls`. The
//!    shell user holds READ_CALL_LOG from Android 12 on (AOSP
//!    frameworks/base packages/Shell/AndroidManifest.xml: not in
//!    android-11.0.0_r1, in android-12.0.0_r1 and later); older phones,
//!    and vendors who take it away, answer "Permission Denial" - then the
//!    pane says what is missing and how to get it.
//!
//! Nothing is written on the phone; numbers and names never reach the log.

use std::time::Duration;

use buddy_adb::{Cancel, Ctl};
use buddy_companion::setup::Trust;
use buddy_device::{Cmd, Device};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What kind of call (Android's CallLog.Calls TYPE).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallKind {
    Incoming,
    Outgoing,
    Missed,
    Voicemail,
    Rejected,
    Blocked,
    /// Answered on another device.
    Elsewhere,
    #[default]
    Other,
}

impl CallKind {
    pub fn from_type(t: i64) -> CallKind {
        match t {
            1 => CallKind::Incoming,
            2 => CallKind::Outgoing,
            3 => CallKind::Missed,
            4 => CallKind::Voicemail,
            5 => CallKind::Rejected,
            6 => CallKind::Blocked,
            7 => CallKind::Elsewhere,
            _ => CallKind::Other,
        }
    }

    pub fn from_name(s: &str) -> CallKind {
        match s {
            "incoming" => CallKind::Incoming,
            "outgoing" => CallKind::Outgoing,
            "missed" => CallKind::Missed,
            "voicemail" => CallKind::Voicemail,
            "rejected" => CallKind::Rejected,
            "blocked" => CallKind::Blocked,
            "answered_externally" => CallKind::Elsewhere,
            _ => CallKind::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CallKind::Incoming => "incoming",
            CallKind::Outgoing => "outgoing",
            CallKind::Missed => "missed",
            CallKind::Voicemail => "voicemail",
            CallKind::Rejected => "rejected",
            CallKind::Blocked => "blocked",
            CallKind::Elsewhere => "answered elsewhere",
            CallKind::Other => "other",
        }
    }

    pub const FILTERS: [CallKind; 6] = [
        CallKind::Incoming,
        CallKind::Outgoing,
        CallKind::Missed,
        CallKind::Rejected,
        CallKind::Blocked,
        CallKind::Voicemail,
    ];
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
// (a field added later reads as its default: the cache stays readable)
#[serde(default)]
pub struct Call {
    pub id: u64,
    /// As the phone keeps it; empty for a hidden or unknown number.
    pub number: String,
    pub name: String,
    pub kind: CallKind,
    /// Milliseconds.
    pub date: u64,
    /// Seconds.
    pub duration: u64,
    /// "SIM 1", "SIM 2" (empty when the phone does not say).
    pub sim: String,
    pub video: bool,
}

impl Call {
    /// What a search looks in: the number (digits too) and the name.
    pub fn matches(&self, q: &str) -> bool {
        if q.is_empty() {
            return true;
        }
        let ql = q.to_lowercase();
        let qd = buddy_messages::model::digits(q);
        self.name.to_lowercase().contains(&ql)
            || self.number.to_lowercase().contains(&ql)
            || (qd.len() >= 3 && buddy_messages::model::digits(&self.number).contains(&qd))
    }
}

/// Where the log was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    Companion,
    Shell,
    /// The local cache: shown at once, the phone is being read.
    Cache,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallLog {
    pub calls: Vec<Call>,
    pub via: Via,
    /// Said beside the list (why the other way was not taken).
    pub note: Option<String>,
}

/// Why the log can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallError {
    /// Android refused READ_CALL_LOG to both ways: what to do (and the
    /// companion's package, when it can be granted the permission from
    /// here).
    Permission {
        text: String,
        grant_to: Option<String>,
    },
    Other(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Permission { text, .. } | CallError::Other(text) => f.write_str(text),
        }
    }
}

/// The most calls kept (Android keeps 500 per account by default).
pub const MAX_CALLS: usize = 100_000;

/// The columns asked for, in their order (the free texts last: a name with
/// ", x=" in it can't be taken for the next column).
pub const PROJECTION: &str = "_id:date:duration:type:subscription_id:features:number:name";

/// `content query`'s rows: `Row: <n> k1=v1, k2=v2, ...` with the columns
/// of [`PROJECTION`] in order; `NULL` is none. A value that runs over a
/// line break goes on in the next line (the last column: the name).
pub fn parse_rows(out: &str) -> Vec<Vec<(String, Option<String>)>> {
    let cols: Vec<&str> = PROJECTION.split(':').collect();
    let mut rows: Vec<String> = Vec::new();
    for line in out.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix("Row: ") {
            let rest = rest.split_once(' ').map_or("", |(_, r)| r);
            rows.push(rest.to_owned());
        } else if let Some(last) = rows.last_mut() {
            last.push('\n');
            last.push_str(line);
        }
    }
    rows.iter()
        .map(|r| {
            let mut out = Vec::new();
            let mut rest = r.as_str();
            for (k, c) in cols.iter().enumerate() {
                let head = format!("{c}=");
                let Some(v) = rest.strip_prefix(&head) else {
                    break;
                };
                let (val, next) = match cols.get(k + 1) {
                    Some(n) => match v.find(&format!(", {n}=")) {
                        Some(i) => (&v[..i], &v[i + 2..]),
                        None => (v, ""),
                    },
                    None => (v.trim_end_matches('\n'), ""),
                };
                let val = (val != "NULL").then(|| val.to_owned());
                out.push(((*c).to_owned(), val));
                rest = next;
            }
            out
        })
        .collect()
}

/// SIM labels by account (the raw account id - often a SIM's ICCID - is
/// never shown or kept).
#[derive(Default)]
struct Sims(Vec<String>);

impl Sims {
    /// The accounts known up front, in a fixed order whatever the rows'
    /// order: by number where they are subscription ids (their order is
    /// the order the SIMs were added), else as text.
    fn sorted(mut all: Vec<String>) -> Sims {
        all.retain(|a| !a.is_empty());
        all.sort_by(|a, b| match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => a.len().cmp(&b.len()).then(a.cmp(b)),
        });
        all.dedup();
        Sims(all)
    }

    fn label(&mut self, account: Option<&str>) -> String {
        let Some(a) = account.filter(|a| !a.is_empty()) else {
            return String::new();
        };
        let k = match self.0.iter().position(|x| x == a) {
            Some(k) => k,
            None => {
                self.0.push(a.to_owned());
                self.0.len() - 1
            }
        };
        format!("SIM {}", k + 1)
    }
}

fn clean(s: &str, max: usize) -> String {
    buddy_adb::text::clean_line(s, max)
}

/// The shell's answer as calls (newest first).
pub fn from_shell(out: &str) -> Vec<Call> {
    let rows = parse_rows(out);
    let mut sims = Sims::sorted(
        rows.iter()
            .filter_map(|r| {
                r.iter()
                    .find(|(c, _)| c == "subscription_id")
                    .and_then(|(_, v)| v.clone())
            })
            .collect(),
    );
    let mut calls: Vec<Call> = rows
        .into_iter()
        .filter_map(|r| {
            let get = |k: &str| {
                r.iter()
                    .find(|(c, _)| c == k)
                    .and_then(|(_, v)| v.as_deref())
            };
            let num = |k: &str| get(k).and_then(|v| v.trim().parse::<i64>().ok());
            Some(Call {
                id: num("_id")? as u64,
                number: clean(get("number").unwrap_or(""), 64),
                name: clean(get("name").unwrap_or(""), 120),
                kind: CallKind::from_type(num("type").unwrap_or(0)),
                date: num("date").unwrap_or(0).max(0) as u64,
                duration: num("duration").unwrap_or(0).max(0) as u64,
                sim: sims.label(get("subscription_id")),
                video: num("features").unwrap_or(0) & 1 == 1,
            })
        })
        .take(MAX_CALLS)
        .collect();
    calls.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
    calls
}

/// Whether the shell's answer is Android refusing the permission.
pub fn refused(out: &str) -> bool {
    out.contains("Permission Denial")
        || out.contains("SecurityException")
        || out.contains("requires android.permission.READ_CALL_LOG")
}

/// The log through the ADB shell.
// gui-worker: the call log's worker
pub fn read_shell(dev: &Device, cancel: &Cancel) -> Result<Vec<Call>, CallError> {
    let out = dev
        .run(
            &Cmd::new("content")
                .lit("query")
                .lit("--uri")
                .lit("content://call_log/calls")
                .lit("--projection")
                .lit(PROJECTION),
            &Ctl::timeout(Duration::from_secs(60)).with_cancel(cancel),
        )
        .map_err(|e| CallError::Other(e.to_string()))?;
    let text = out.stdout_text() + &String::from_utf8_lossy(&out.stderr);
    if refused(&text) {
        return Err(CallError::Permission {
            text: "Android refused the ADB shell the call log (READ_CALL_LOG: the shell has it from Android 12 on)".into(),
            grant_to: None,
        });
    }
    if out.status != 0 && !text.contains("Row: ") && !text.contains("No result found") {
        return Err(CallError::Other(format!(
            "the phone could not read its call log ({})",
            clean(text.lines().next().unwrap_or("no answer"), 160)
        )));
    }
    Ok(from_shell(&text))
}

/// One page of the companion's `calls.list` as calls, each with its raw
/// account where the companion gave no SIM slot (labelled by
/// [`label_accounts`] once every page is in: the same numbering as the
/// shell's path - review 0.2.0 correctness I3).
pub fn from_companion(v: &Value) -> Vec<(Call, Option<String>)> {
    v.get("calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let s = |k: &str, max: usize| {
                c.get(k)
                    .and_then(Value::as_str)
                    .map(|t| clean(t, max))
                    .unwrap_or_default()
            };
            let (sim, account) = match c.get("sim_slot").and_then(Value::as_u64) {
                Some(slot) if slot < 16 => (format!("SIM {}", slot + 1), None),
                _ => (
                    String::new(),
                    c.get("account")
                        .and_then(Value::as_str)
                        .filter(|a| !a.is_empty() && a.len() <= 256)
                        .map(str::to_owned),
                ),
            };
            Some((
                Call {
                    id: c.get("id").and_then(Value::as_u64)?,
                    number: s("number", 64),
                    name: s("name", 120),
                    kind: CallKind::from_name(&s("type", 32)),
                    date: c.get("date").and_then(Value::as_u64).unwrap_or(0),
                    duration: c.get("duration").and_then(Value::as_u64).unwrap_or(0),
                    sim,
                    video: c.get("video").and_then(Value::as_bool).unwrap_or(false),
                },
                account,
            ))
        })
        .collect()
}

/// The calls whose SIM is named by an account labelled in the accounts'
/// fixed order (as the shell's path does); the accounts are then dropped.
pub fn label_accounts(rows: Vec<(Call, Option<String>)>) -> Vec<Call> {
    let mut sims = Sims::sorted(rows.iter().filter_map(|(_, a)| a.clone()).collect());
    rows.into_iter()
        .map(|(mut c, a)| {
            if a.is_some() {
                c.sim = sims.label(a.as_deref());
            }
            c
        })
        .collect()
}

/// The log through the companion (every page); Ok(None) when it has no
/// `calls.list`.
// gui-worker: the call log's worker
pub fn read_companion(
    dev: &Device,
    trust: Trust,
    cancel: &Cancel,
) -> Result<Option<Vec<Call>>, (CallError, Option<String>)> {
    let s = crate::export::connect(dev, trust).map_err(|e| (CallError::Other(e), None))?;
    if !s.hello.has("calls.list") {
        s.close();
        return Ok(None);
    }
    let package = s.hello.package.clone();
    let mut out: Vec<(Call, Option<String>)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut offset = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err((CallError::Other("cancelled".into()), None));
        }
        let v = match s.call(
            "calls.list",
            json!({"offset": offset, "limit": 500}),
            Duration::from_secs(30),
        ) {
            Ok(v) => v,
            Err(buddy_companion::Error::Remote { code, .. }) if code == "permission_denied" => {
                s.close();
                return Err((
                    CallError::Permission {
                        text: "the companion lacks READ_CALL_LOG".into(),
                        grant_to: Some(package),
                    },
                    None,
                ));
            }
            Err(e) => return Err((CallError::Other(e.to_string()), None)),
        };
        let page = from_companion(&v);
        let got = page.len();
        for c in page {
            if seen.insert(c.0.id) {
                out.push(c);
            }
        }
        let next = v
            .get("next_offset")
            .and_then(Value::as_u64)
            .filter(|n| *n > offset && got > 0);
        match next {
            Some(n) if out.len() < MAX_CALLS => offset = n,
            _ => break,
        }
    }
    s.close();
    let mut out = label_accounts(out);
    out.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
    Ok(Some(out))
}

/// The call log: the companion's first, else the shell's; both refused:
/// what is missing, and how to get it.
// gui-worker: the call log's worker
pub fn read(dev: &Device, trust: Trust, cancel: &Cancel) -> Result<CallLog, CallError> {
    let mut grant_to = None;
    let why_not = match read_companion(dev, trust, cancel) {
        Ok(Some(calls)) => {
            log::info!("call log: {} calls through the companion", calls.len());
            return Ok(CallLog {
                calls,
                via: Via::Companion,
                note: None,
            });
        }
        Ok(None) => "this companion has no call log (0.3.0 and later have)".to_owned(),
        Err((CallError::Permission { text, grant_to: g }, _)) => {
            grant_to = g;
            text
        }
        Err((e, _)) => e.to_string(),
    };
    match read_shell(dev, cancel) {
        Ok(calls) => {
            log::info!("call log: {} calls through the ADB shell", calls.len());
            Ok(CallLog {
                calls,
                via: Via::Shell,
                note: Some(format!("read through the ADB shell ({why_not})")),
            })
        }
        Err(CallError::Permission { .. }) => Err(CallError::Permission {
            text: format!(
                "Android lets this program read the call log neither way: {why_not}; and the ADB shell holds READ_CALL_LOG only from Android 12 on (this phone refused it). {}",
                if grant_to.is_some() {
                    "Grant the companion READ_CALL_LOG (the button, or on the phone: Settings → Apps → axross companion → Permissions → Call logs → Allow)."
                } else {
                    "Install or update the axross companion (0.3.0 or later) from the Messages tab, and grant it READ_CALL_LOG."
                }
            ),
            grant_to,
        }),
        Err(e) => Err(CallError::Other(format!("{e} (the companion: {why_not})"))),
    }
}

/// A call as the local cache keeps it: with the companion's account
/// label, so the SIMs are named again over the whole kept list.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub call: Call,
    pub account: Option<String>,
}

fn kept_key(k: &Kept) -> (u64, u64) {
    (k.call.id, k.call.date)
}

fn labelled(rows: Vec<Kept>) -> Vec<Call> {
    let mut out = label_accounts(rows.into_iter().map(|k| (k.call, k.account)).collect());
    out.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
    out
}

/// The call log with the local cache (docs/CACHE.md): what is kept is
/// given to `shown` at once; then only the new calls are read through the
/// companion (a total that does not add up: all of them) and kept. The
/// shell's way reads all and replaces the kept list. No cache (off, no
/// keyring, privacy mode): [`read`].
// gui-worker: the call log's worker
pub fn read_cached(
    dev: &Device,
    trust: Trust,
    cancel: &Cancel,
    cache: Option<&buddy_cache::Cache>,
    user: bool,
    shown: &mut dyn FnMut(CallLog),
) -> Result<CallLog, CallError> {
    // (the user's Read again: a whole read is taken as it is, even of
    // none; otherwise one far shorter than kept waits for a later read -
    // review cache-030, D1)
    let ask = if user {
        buddy_cache::sync::Ask::User
    } else {
        buddy_cache::sync::Ask::Auto
    };
    let Some(kept_in) = cache.filter(|c| c.off().is_none()).and_then(|c| {
        match crate::cache::open_for(c, dev, false) {
            Ok(d) => Some(d),
            Err(e) => {
                log::info!("call log: no cache for this phone: {e}");
                None
            }
        }
    }) else {
        return read(dev, trust, cancel);
    };
    let tbl = buddy_cache::store::Tbl::Call;
    match kept_in.rows::<Kept>(tbl) {
        Ok(rows) if !rows.is_empty() => shown(CallLog {
            calls: labelled(rows),
            via: Via::Cache,
            note: Some("from the cache: the phone is being read for new calls".into()),
        }),
        _ => {}
    }
    let how = buddy_cache::sync::Keyed {
        tbl,
        name: buddy_cache::source::CALLS,
        page: 500,
        cap: MAX_CALLS,
        key: &kept_key,
    };
    type Read = (Vec<Kept>, Option<String>);
    let through_companion = (|| -> Result<Option<Read>, (CallError, Option<String>)> {
        let s = crate::export::connect(dev, trust).map_err(|e| (CallError::Other(e), None))?;
        if !s.hello.has("calls.list") {
            s.close();
            return Ok(None);
        }
        let package = s.hello.package.clone();
        let mut denied = false;
        let mut fetch = |offset: u64,
                         limit: u64|
         -> Result<buddy_cache::sync::Rows<Kept>, String> {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            match s.call(
                "calls.list",
                json!({"offset": offset, "limit": limit}),
                Duration::from_secs(30),
            ) {
                Ok(v) => Ok((
                    from_companion(&v)
                        .into_iter()
                        .map(|(call, account)| Kept { call, account })
                        .collect(),
                    v.get("total").and_then(Value::as_u64),
                    v.get("next_offset").and_then(Value::as_u64),
                )),
                Err(buddy_companion::Error::Remote { code, .. }) if code == "permission_denied" => {
                    denied = true;
                    Err("permission_denied".into())
                }
                Err(e) => Err(e.to_string()),
            }
        };
        let r = buddy_cache::sync::sync_keyed(&kept_in, &how, ask, &mut fetch);
        s.close();
        match r {
            Ok((rows, buddy_cache::sync::Outcome::Held { read, kept })) => {
                Ok(Some((rows, Some(held_note(read, kept)))))
            }
            Ok((rows, _)) => Ok(Some((rows, None))),
            Err(_) if denied => Err((
                CallError::Permission {
                    text: "the companion lacks READ_CALL_LOG".into(),
                    grant_to: Some(package),
                },
                None,
            )),
            Err(e) => Err((CallError::Other(e.to_string()), None)),
        }
    })();
    match through_companion {
        Ok(Some((rows, note))) => {
            log::info!(
                "call log: {} calls kept, new ones through the companion",
                rows.len()
            );
            Ok(CallLog {
                calls: labelled(rows),
                via: Via::Companion,
                note,
            })
        }
        // (no calls.list, refused: the shell's way, kept whole)
        _ => {
            let r = read(dev, trust, cancel)?;
            if r.via == Via::Shell {
                let rows: Vec<(String, Kept)> = r
                    .calls
                    .iter()
                    .map(|c| {
                        let k = Kept {
                            call: c.clone(),
                            account: None,
                        };
                        let (id, date) = kept_key(&k);
                        (format!("{id}:{date}"), k)
                    })
                    .collect();
                // (through the same guard as the companion's whole read:
                // one far shorter than kept waits - review cache-030, D12)
                let name = buddy_cache::source::CALLS;
                match kept_in.replace_whole(tbl, name, &rows, user) {
                    Ok(true) => {}
                    Ok(false) => {
                        if let Ok(kept) = kept_in.rows::<Kept>(tbl) {
                            let note = held_note(rows.len(), kept.len());
                            return Ok(CallLog {
                                calls: labelled(kept),
                                via: Via::Shell,
                                note: Some(note),
                            });
                        }
                    }
                    Err(e) => log::info!("call log: not kept ({e})"),
                }
            }
            Ok(r)
        }
    }
}

/// What the list says when the phone's read was far shorter than the
/// kept calls and not taken (counts only).
fn held_note(read: usize, kept: usize) -> String {
    format!(
        "kept from the cache: the phone listed {read} calls of {kept} kept - kept until a later read agrees; Read again takes the phone's list"
    )
}

/// READ_CALL_LOG granted to the companion over ADB (the user's click; the
/// companion's packages only).
// gui-worker: the call log's grant job
pub fn grant(dev: &Device, package: &str) -> Result<(), String> {
    use buddy_companion::setup;
    if package != setup::PACKAGE && package != setup::DEBUG_PACKAGE {
        return Err("not the companion".into());
    }
    buddy_device::packages::set_permission(
        dev,
        package,
        "android.permission.READ_CALL_LOG",
        true,
    )
    .map(|_| ())
    .map_err(|e| {
        let t = e.to_string();
        if t.contains("restricted") || t.contains("SecurityException") || t.contains("not allowed")
        {
            "Android refused READ_CALL_LOG: it is hard-restricted for an app installed outside ADB. Install the companion from this program, or on the phone: App info → the three-dot menu → \"Allow restricted settings\", then grant it there".into()
        } else {
            t
        }
    })
}

/// "1:05:09", "4:32", "0:07".
pub fn duration_text(s: u64) -> String {
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// The calls as CSV (RFC 4180, formula cells defused).
pub fn csv(calls: &[Call]) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = crate::export::formats::csv_row(
        &mut out,
        &[
            "date (UTC)",
            "date_ms",
            "type",
            "number",
            "name",
            "duration_s",
            "sim",
            "video",
        ],
    );
    for c in calls {
        let _ = crate::export::formats::csv_row(
            &mut out,
            &[
                &crate::backup::utc_text((c.date / 1000) as i64),
                &c.date.to_string(),
                c.kind.label(),
                &c.number,
                &c.name,
                &c.duration.to_string(),
                &c.sim,
                if c.video { "1" } else { "0" },
            ],
        );
    }
    out
}

/// The CSV written into `dir` as a new file (0600); its path.
// gui-worker: the call log's export job
pub fn write_csv(dir: &std::path::Path, calls: &[Call]) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    if !dir.is_absolute() {
        return Err("choose the folder on this computer it goes to".into());
    }
    // (the user's own folder keeps its mode - their home, a share, a
    // project folder; only a folder made here is the user's alone. The
    // file itself is 0600 either way: review 0.2.0 privacy L1)
    if !dir.is_dir() {
        crate::backup::private_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let (y, mo, d, h, mi, s) = crate::backup::civil(crate::backup::now_secs());
    for k in 0..100 {
        let name = if k == 0 {
            format!("call-log-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}.csv")
        } else {
            format!("call-log-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{k}.csv")
        };
        let p = dir.join(name);
        match crate::backup::create_private(&p) {
            Ok(mut f) => {
                f.write_all(&csv(calls))
                    .and_then(|()| f.sync_all())
                    .map_err(|e| format!("{}: {e}", p.display()))?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    Err("no free file name".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_parse_with_odd_names() {
        let out = "Row: 0 _id=7, date=1700000000000, duration=65, type=1, subscription_id=8901260000000000001, features=0, number=+15555215554, name=Lovelace, Ada, x=1\n\
                   Row: 1 _id=8, date=1700000100000, duration=0, type=3, subscription_id=NULL, features=1, number=, name=NULL\n\
                   Row: 2 _id=9, date=1700000200000, duration=3, type=6, subscription_id=2, features=0, number=+15550000000, name=Two\nlines\n";
        let calls = from_shell(out);
        assert_eq!(calls.len(), 3);
        // newest first
        assert_eq!(calls[0].id, 9);
        assert_eq!(calls[0].kind, CallKind::Blocked);
        assert_eq!(calls[0].name, "Two lines");
        assert_eq!(calls[0].sim, "SIM 1", "subscription ids in their order");
        assert_eq!(calls[1].kind, CallKind::Missed);
        assert!(calls[1].video);
        assert_eq!(calls[1].number, "");
        assert_eq!(calls[1].sim, "");
        assert_eq!(calls[2].name, "Lovelace, Ada, x=1");
        assert_eq!(calls[2].duration, 65);
        assert_eq!(calls[2].sim, "SIM 2");
        assert!(!format!("{calls:?}").contains("8901260000000000001"));
    }

    #[test]
    fn refusals_are_recognised() {
        assert!(refused(
            "Error while accessing provider:call_log\njava.lang.SecurityException: Permission Denial: opening provider com.android.providers.contacts.CallLogProvider from ProcessRecord{...} (pid=1, uid=2000) requires android.permission.READ_CALL_LOG or android.permission.WRITE_CALL_LOG"
        ));
        assert!(!refused("No result found."));
        assert!(from_shell("No result found.\n").is_empty());
    }

    /// Review 0.2.0 correctness I3: the companion's pages give the same
    /// SIM numbers as the shell's path, whatever account comes first.
    #[test]
    fn companion_accounts_are_numbered_as_the_shells() {
        let page =
            |calls: serde_json::Value| from_companion(&serde_json::json!({ "calls": calls }));
        let mut rows = page(serde_json::json!([
            {"id": 1, "type": "incoming", "date": 3, "account": "8"},
        ]));
        rows.extend(page(serde_json::json!([
            {"id": 2, "type": "incoming", "date": 2, "account": "2"},
            {"id": 3, "type": "incoming", "date": 1, "sim_slot": 1},
        ])));
        let calls = label_accounts(rows);
        assert_eq!(calls[0].sim, "SIM 2", "subscription 8 after 2");
        assert_eq!(calls[1].sim, "SIM 1");
        assert_eq!(calls[2].sim, "SIM 2", "a slot is named by its slot");
        let shell = from_shell(
            "Row: 0 _id=1, date=3, duration=0, type=1, subscription_id=8, features=0, number=1, name=NULL\n\
             Row: 1 _id=2, date=2, duration=0, type=1, subscription_id=2, features=0, number=1, name=NULL\n",
        );
        assert_eq!(shell[0].sim, calls[0].sim);
        assert_eq!(shell[1].sim, calls[1].sim);
    }

    /// Review 0.2.0 privacy L1: the CSV is 0600, the user's folder keeps
    /// its mode; a folder made for it is the user's alone.
    #[cfg(unix)]
    #[test]
    fn the_csv_leaves_the_users_folder_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let d = buddy_fake::scratch::shared(format!("calllog-l1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        let f = write_csv(&d, &[]).unwrap();
        assert_eq!(mode(&d), 0o755, "the user's folder kept its mode");
        assert_eq!(mode(&f), 0o600);
        let made = d.join("new");
        write_csv(&made, &[]).unwrap();
        assert_eq!(mode(&made), 0o700);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn search_and_durations() {
        let c = Call {
            id: 1,
            number: "+1 555-521-5554".into(),
            name: "Ada".into(),
            kind: CallKind::Incoming,
            date: 0,
            duration: 3725,
            sim: String::new(),
            video: false,
        };
        assert!(c.matches("ada"));
        assert!(c.matches("5215554"));
        assert!(!c.matches("bob"));
        assert_eq!(duration_text(3725), "1:02:05");
        assert_eq!(duration_text(65), "1:05");
    }
}
