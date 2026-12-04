//! A stand-in for Android's SMS/MMS store as the companion sees it, for the
//! "messages missing" tests: the provider's tables (threads, sms, pdu) with
//! the views and filters AOSP's TelephonyProvider applies, and the
//! companion's reading of them, ported from its Java line by line:
//!
//! - an app that is not the default SMS app reads `sms_restricted` (type 1
//!   and 2) and `pdu_restricted` (msg_box 1 and 2, m_type not 130) -
//!   ProviderUtil.isAccessRestricted, Android 6+;
//! - Android 14+: rows of SIMs not associated with the user are left out
//!   (sub_id IN (...)) - ProviderUtil.getSelectionBySubIds; the threads
//!   table is not filtered;
//! - `threads.message_count` counts SMS of type != 3 and MMS of m_type 128,
//!   130, 132 outside box 3, of the whole store (MmsSmsDatabaseHelper);
//! - messages.list: MessageOrder (smsAfter, mmsAfter, the merge of limit +
//!   1 rows of each, SMS dates in ms, MMS in s); revision 5 leaves MMS
//!   reports (m_type 134, 136) out;
//! - threads.list: the threads table by date, then (revision 5) the
//!   orphans - messages whose thread_id names no thread;
//! - messages.stats (revision 5).
//!
//! `revision` < 5 is the companion before this work (0.2.1): no orphans,
//! reports listed, no stats.

use serde_json::{Value, json};

/// An SMS row (date in ms).
#[derive(Clone, Debug)]
pub struct Sms {
    pub id: u64,
    pub thread_id: Option<u64>,
    pub address: String,
    pub date: i64,
    /// 1 inbox, 2 sent, 3 draft, 4 outbox, 5 failed, 6 queued.
    pub kind: u8,
    pub body: String,
    pub sub_id: i64,
}

/// An MMS row (date in seconds).
#[derive(Clone, Debug)]
pub struct Mms {
    pub id: u64,
    pub thread_id: Option<u64>,
    pub address: String,
    pub date: i64,
    pub msg_box: u8,
    /// 128 sent, 130 notification (not downloaded), 132 received, 134
    /// delivery report, 136 read report.
    pub m_type: u32,
    pub text: String,
    pub sub_id: i64,
}

/// A row of the threads table (message_count is computed).
#[derive(Clone, Debug)]
pub struct ThreadRow {
    pub id: u64,
    pub date: i64,
    pub addresses: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct FakeTelephony {
    /// The companion is the default SMS app (no restricted views).
    pub default_app: bool,
    pub default_sms_package: Option<String>,
    pub sdk: u64,
    /// Android 14's SIM filter: the sub_ids this user sees (None: all).
    pub subs: Option<Vec<i64>>,
    pub threads: Vec<ThreadRow>,
    pub sms: Vec<Sms>,
    pub mms: Vec<Mms>,
}

impl Default for FakeTelephony {
    fn default() -> Self {
        FakeTelephony {
            default_app: false,
            default_sms_package: Some("com.google.android.apps.messaging".into()),
            sdk: 35,
            subs: None,
            threads: Vec::new(),
            sms: Vec::new(),
            mms: Vec::new(),
        }
    }
}

/// The protocol's cursor (`before`, `next`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub date: i64,
    pub sms: bool,
    pub id: u64,
}

impl Cursor {
    fn parse(v: &Value) -> Option<Cursor> {
        Some(Cursor {
            date: v.get("date")?.as_i64()?,
            sms: v.get("kind")?.as_str()? == "sms",
            id: v.get("id")?.as_u64()?,
        })
    }
}

/// MessageOrder.smsAfter: "date < ? OR (date = ? AND _id < ?)" after an
/// SMS, "date < ?" after an MMS.
fn sms_after(c: Option<Cursor>, s: &Sms) -> bool {
    match c {
        None => true,
        Some(c) if c.sms => s.date < c.date || (s.date == c.date && s.id < c.id),
        Some(c) => s.date < c.date,
    }
}

/// MessageOrder.mmsAfter (MMS dates in seconds).
fn mms_after(c: Option<Cursor>, m: &Mms) -> bool {
    let Some(c) = c else { return true };
    let below = (c.date - 1).div_euclid(1000);
    if c.date.rem_euclid(1000) != 0 {
        return m.date <= below;
    }
    let same = c.date / 1000;
    if c.sms {
        m.date <= below || m.date == same
    } else {
        m.date <= below || (m.date == same && m.id < c.id)
    }
}

impl FakeTelephony {
    fn sub_ok(&self, sub: i64) -> bool {
        self.subs.as_ref().is_none_or(|s| s.contains(&sub))
    }

    /// What the companion may read (the views and the SIM filter).
    pub fn sms_visible(&self, s: &Sms) -> bool {
        (self.default_app || matches!(s.kind, 1 | 2)) && self.sub_ok(s.sub_id)
    }

    pub fn mms_visible(&self, m: &Mms) -> bool {
        (self.default_app || (matches!(m.msg_box, 1 | 2) && m.m_type != 130))
            && self.sub_ok(m.sub_id)
    }

    /// Android's message_count (of the whole store).
    pub fn message_count(&self, thread: u64) -> u64 {
        let s = self
            .sms
            .iter()
            .filter(|s| s.thread_id == Some(thread) && s.kind != 3)
            .count();
        let m = self
            .mms
            .iter()
            .filter(|m| {
                m.thread_id == Some(thread) && m.msg_box != 3 && matches!(m.m_type, 128 | 130 | 132)
            })
            .count();
        (s + m) as u64
    }

    fn listed_mms(&self, m: &Mms, revision: u64) -> bool {
        self.mms_visible(m) && (revision < 5 || matches!(m.m_type, 128 | 130 | 132))
    }

    fn sms_json(s: &Sms) -> Value {
        let b = [
            "other", "inbox", "sent", "draft", "outbox", "failed", "queued",
        ];
        json!({"kind": "sms", "id": s.id, "thread_id": s.thread_id.unwrap_or(0), "address": s.address,
               "date": s.date, "box": b.get(s.kind as usize).copied().unwrap_or("other"),
               "read": true, "seen": true, "status": "none", "body": s.body, "sub_id": s.sub_id})
    }

    fn mms_json(m: &Mms) -> Value {
        let b = ["other", "inbox", "sent", "draft", "outbox"];
        json!({"kind": "mms", "id": m.id, "thread_id": m.thread_id.unwrap_or(0), "date": m.date * 1000,
               "box": b.get(m.msg_box as usize).copied().unwrap_or("other"), "read": true, "seen": true,
               "subject": null, "m_type": m.m_type,
               "addresses": [{"address": m.address, "role": if m.msg_box == 1 { "from" } else { "to" }}],
               "text": m.text, "attachments": [], "sub_id": m.sub_id})
    }

    /// messages.list as SmsStore.messages + MessageOrder.merge make it.
    pub fn messages_list(&self, params: &Value, revision: u64) -> Value {
        let thread = params.get("thread_id").and_then(Value::as_u64).unwrap_or(0);
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(1, 500) as usize;
        let before = params.get("before").and_then(Cursor::parse);
        // each table: its rows after the cursor, "date DESC, _id DESC", limit + 1
        let mut sms: Vec<&Sms> = self
            .sms
            .iter()
            .filter(|s| s.thread_id == Some(thread) && self.sms_visible(s) && sms_after(before, s))
            .collect();
        sms.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
        sms.truncate(limit + 1);
        let mut mms: Vec<&Mms> = self
            .mms
            .iter()
            .filter(|m| {
                m.thread_id == Some(thread) && self.listed_mms(m, revision) && mms_after(before, m)
            })
            .collect();
        mms.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
        mms.truncate(limit + 1);
        // the merge: date desc, SMS before MMS at one millisecond, id desc
        let mut all: Vec<(i64, bool, u64, Value)> = sms
            .iter()
            .map(|s| (s.date, true, s.id, Self::sms_json(s)))
            .chain(
                mms.iter()
                    .map(|m| (m.date * 1000, false, m.id, Self::mms_json(m))),
            )
            .collect();
        all.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2)));
        let next = (all.len() > limit).then(|| {
            let l = &all[limit - 1];
            json!({"date": l.0, "kind": if l.1 { "sms" } else { "mms" }, "id": l.2})
        });
        all.truncate(limit);
        json!({"messages": all.into_iter().map(|x| x.3).collect::<Vec<_>>(), "next": next})
    }

    fn known(&self, t: u64) -> bool {
        self.threads.iter().any(|x| x.id == t)
    }

    /// Orphans: thread ids of readable messages not in the threads table,
    /// with their count and newest date (ms), newest first.
    pub fn orphans(&self) -> Vec<(u64, u64, i64)> {
        let mut found: Vec<(u64, u64, i64)> = Vec::new();
        let mut add = |t: u64, date: i64| match found.iter_mut().find(|f| f.0 == t) {
            Some(f) => {
                f.1 += 1;
                f.2 = f.2.max(date);
            }
            None => found.push((t, 1, date)),
        };
        for s in &self.sms {
            if let Some(t) = s.thread_id.filter(|t| *t > 0 && !self.known(*t))
                && self.sms_visible(s)
            {
                add(t, s.date);
            }
        }
        for m in &self.mms {
            if let Some(t) = m.thread_id.filter(|t| *t > 0 && !self.known(*t))
                && self.listed_mms(m, 5)
            {
                add(t, m.date * 1000);
            }
        }
        found.sort_by(|a, b| b.2.cmp(&a.2).then(b.0.cmp(&a.0)));
        found
    }

    /// threads.list: the table by date, then (revision 5) the orphans.
    pub fn threads_list(&self, params: &Value, revision: u64) -> Value {
        let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .clamp(1, 1000) as usize;
        let mut rows: Vec<&ThreadRow> = self.threads.iter().collect();
        rows.sort_by_key(|t| std::cmp::Reverse(t.date));
        let mut all: Vec<Value> = rows
            .iter()
            .map(|t| {
                json!({"id": t.id, "date": t.date, "message_count": self.message_count(t.id),
                       "unread_count": 0, "snippet": null, "read": true, "has_attachment": false,
                       "error": false, "archived": false,
                       "recipients": t.addresses.iter().map(|a| json!({"address": a, "contact_id": null, "name": null})).collect::<Vec<_>>()})
            })
            .collect();
        if revision >= 5 {
            for (t, n, date) in self.orphans() {
                all.push(json!({"id": t, "date": date, "message_count": n, "unread_count": 0,
                    "snippet": null, "read": true, "has_attachment": false, "error": false,
                    "archived": false, "recipients": [], "recipients_from": "messages", "orphan": true}));
            }
        }
        let page: Vec<Value> = all.iter().skip(offset).take(limit).cloned().collect();
        let next = (all.len() > offset + limit).then_some(offset + limit);
        json!({"threads": page, "next_offset": next})
    }

    /// messages.stats as MessageStats counts.
    pub fn stats(&self) -> Value {
        let total_count: u64 = self.threads.iter().map(|t| self.message_count(t.id)).sum();
        let (mut empty, mut count_zero, mut none, mut partly, mut readable_sum) =
            (0, 0, 0, 0, 0u64);
        for t in &self.threads {
            let count = self.message_count(t.id);
            let readable = (self
                .sms
                .iter()
                .filter(|s| s.thread_id == Some(t.id) && self.sms_visible(s) && s.kind != 3)
                .count()
                + self
                    .mms
                    .iter()
                    .filter(|m| {
                        m.thread_id == Some(t.id)
                            && self.mms_visible(m)
                            && m.msg_box != 3
                            && matches!(m.m_type, 128 | 130 | 132)
                    })
                    .count()) as u64;
            readable_sum += readable.min(count);
            if count == 0 {
                count_zero += 1;
            }
            if readable == 0 && count == 0 {
                empty += 1;
            } else if readable == 0 {
                none += 1;
            } else if readable < count {
                partly += 1;
            }
        }
        let mut by_type = serde_json::Map::new();
        for s in self.sms.iter().filter(|s| self.sms_visible(s)) {
            let e = by_type.entry(s.kind.to_string()).or_insert(json!(0));
            *e = json!(e.as_u64().unwrap_or(0) + 1);
        }
        let mut mms_by_type = serde_json::Map::new();
        for m in self.mms.iter().filter(|m| self.mms_visible(m)) {
            let e = mms_by_type.entry(m.m_type.to_string()).or_insert(json!(0));
            *e = json!(e.as_u64().unwrap_or(0) + 1);
        }
        let orphans = self.orphans();
        let no_thread = self
            .sms
            .iter()
            .filter(|s| self.sms_visible(s) && s.thread_id.is_none_or(|t| t == 0))
            .count();
        json!({
            "android": {"sdk_int": self.sdk, "release": "15"},
            "default_sms_app": self.default_app,
            "default_sms_package": self.default_sms_package,
            "restricted": !self.default_app,
            "sub_filter": self.sdk >= 34,
            "profile": {"managed": false, "profiles": 1},
            "read_sms_op": "allow",
            "threads": {"total": self.threads.len(), "message_count_sum": total_count,
                        "count_zero": count_zero, "empty": empty, "none_readable": none,
                        "partly_readable": partly, "archived": 0, "no_recipients": 0},
            "sms": {"total": self.sms.iter().filter(|s| self.sms_visible(s)).count(),
                    "by_type": by_type, "sub_ids": {}, "date_zero": 0, "no_thread": no_thread},
            "mms": {"total": self.mms.iter().filter(|m| self.mms_visible(m)).count(),
                    "listed": self.mms.iter().filter(|m| self.listed_mms(m, 5)).count(),
                    "by_box": {}, "by_type": mms_by_type, "sub_ids": {}, "date_zero": 0, "no_thread": 0},
            "orphans": {"threads": orphans.len(),
                        "messages": orphans.iter().map(|o| o.1).sum::<u64>() + no_thread as u64},
            "hidden": total_count.saturating_sub(readable_sum),
            "vendor": {"deleted": null, "hidden": null},
            "canonical_addresses": self.threads.len(),
            "chat_copy": {"on": false, "kept": 0, "listening": true}
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator (no crate needed).
    struct Lcg(u64);
    impl Lcg {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % n
        }
    }

    /// The companion's paging (ported from MessageOrder) visits every
    /// listed message of a thread once, in order, at any page size - with
    /// ties everywhere: SMS of one millisecond, MMS of one second, an SMS
    /// at the millisecond an MMS's second starts, date 0, and reports that
    /// are not listed (the Java side's PagingTest, here without a JVM).
    #[test]
    fn paging_visits_every_message_once_with_ties() {
        let mut r = Lcg(7);
        for round in 0..60 {
            let mut t = FakeTelephony {
                default_app: round % 3 == 0,
                ..Default::default()
            };
            t.threads.push(ThreadRow {
                id: 1,
                date: 0,
                addresses: vec!["+15555550100".into()],
            });
            let n = 1 + r.below(80);
            for i in 1..=n {
                let mut sec = 1_764_150_000 + r.below(4) as i64;
                if r.below(10) == 0 {
                    sec = 0;
                }
                if r.below(2) == 0 {
                    t.sms.push(Sms {
                        id: i,
                        thread_id: Some(1),
                        address: "+15555550100".into(),
                        date: sec * 1000 + [0, 0, 250, 999][r.below(4) as usize],
                        kind: [1, 2, 5, 3][r.below(4) as usize],
                        body: format!("s{i}"),
                        sub_id: 1,
                    });
                } else {
                    t.mms.push(Mms {
                        id: i,
                        thread_id: Some(1),
                        address: "+15555550100".into(),
                        date: sec,
                        msg_box: [1, 2, 4][r.below(3) as usize],
                        m_type: [128, 132, 130, 134][r.below(4) as usize],
                        text: format!("m{i}"),
                        sub_id: 1,
                    });
                }
            }
            let mut want: Vec<String> = t
                .sms
                .iter()
                .filter(|s| t.sms_visible(s))
                .map(|s| format!("sms:{}", s.id))
                .chain(
                    t.mms
                        .iter()
                        .filter(|m| t.listed_mms(m, 5))
                        .map(|m| format!("mms:{}", m.id)),
                )
                .collect();
            want.sort();
            for limit in [1u64, 2, 3, 7, 500] {
                let mut seen = Vec::new();
                let mut keys = Vec::new();
                let mut before = Value::Null;
                loop {
                    let mut p = json!({"thread_id": 1, "limit": limit});
                    if !before.is_null() {
                        p["before"] = before.clone();
                    }
                    let v = t.messages_list(&p, 5);
                    for m in v["messages"].as_array().unwrap() {
                        seen.push(format!("{}:{}", m["kind"].as_str().unwrap(), m["id"]));
                        keys.push((
                            m["date"].as_i64().unwrap(),
                            m["kind"] == "sms",
                            m["id"].as_u64().unwrap(),
                        ));
                    }
                    before = v["next"].clone();
                    if before.is_null() {
                        break;
                    }
                }
                // newest first, as the protocol orders
                assert!(
                    keys.windows(2)
                        .all(|w| (w[0].0, w[0].1, w[0].2) > (w[1].0, w[1].1, w[1].2)),
                    "round {round} limit {limit}: out of order"
                );
                seen.sort();
                assert_eq!(seen, want, "round {round} limit {limit}");
            }
        }
    }

    #[test]
    fn the_restricted_views_and_the_counts() {
        let mut t = FakeTelephony::default();
        t.threads.push(ThreadRow {
            id: 1,
            date: 1,
            addresses: vec![],
        });
        t.threads.push(ThreadRow {
            id: 2,
            date: 2,
            addresses: vec![],
        });
        let sms = |id, kind| Sms {
            id,
            thread_id: Some(1),
            address: String::new(),
            date: id as i64,
            kind,
            body: String::new(),
            sub_id: 1,
        };
        t.sms.extend([sms(1, 1), sms(2, 2), sms(3, 5), sms(4, 3)]);
        let s = t.stats();
        assert_eq!(s["threads"]["message_count_sum"], 3);
        assert_eq!(s["hidden"], 1);
        assert_eq!(s["threads"]["empty"], 1);
        assert_eq!(s["sms"]["total"], 2);
        t.default_app = true;
        assert_eq!(t.stats()["hidden"], 0);
    }
}
