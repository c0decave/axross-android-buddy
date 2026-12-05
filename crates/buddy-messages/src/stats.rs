//! What the phone has and why some of it can't be shown: the companion's
//! `messages.stats` (protocol 2 revision 5) - counts only, never a text, a
//! number or a name - turned into the lines the Messages tab shows.
//!
//! The reasons, from AOSP's TelephonyProvider (read for the review
//! "messages missing", 2026-12): an app that is not the default SMS app
//! gets the restricted views (`sms_restricted`: SMS of type 1 and 2;
//! `pdu_restricted`: MMS of box 1 and 2 that are downloaded) since Android
//! 6; since Android 14 every app's SMS, MMS and canonical addresses are
//! limited to the SIMs of its user (`ProviderUtil.getSelectionBySubIds`);
//! RCS chats are not in Android's store at all - Google Messages keeps them
//! in its own database.

use std::collections::BTreeMap;

use serde_json::Value;

/// Google Messages' package: the default SMS app of Pixels (and many
/// others), which keeps RCS chats to itself.
pub const GOOGLE_MESSAGES: &str = "com.google.android.apps.messaging";
/// Samsung Messages, which keeps RCS chats in its own tables too.
pub const SAMSUNG_MESSAGES: &str = "com.samsung.android.messaging";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadCounts {
    pub total: u64,
    /// Android's own count of every thread's messages (of the whole store).
    pub message_count_sum: u64,
    pub count_zero: u64,
    /// Count 0 and nothing readable: on Google Messages most likely RCS.
    pub empty: u64,
    pub none_readable: u64,
    pub partly_readable: u64,
    pub archived: u64,
    pub no_recipients: u64,
}

/// `messages.stats` as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhoneStats {
    pub sdk: u64,
    pub release: String,
    pub default_sms_app: bool,
    pub default_sms_package: Option<String>,
    pub restricted: bool,
    pub sub_filter: bool,
    pub managed: Option<bool>,
    pub profiles: Option<u64>,
    pub read_sms_op: String,
    pub threads: ThreadCounts,
    pub sms_total: u64,
    pub sms_by_type: BTreeMap<String, u64>,
    pub sms_sub_ids: BTreeMap<String, u64>,
    pub mms_total: u64,
    pub mms_listed: u64,
    pub mms_by_box: BTreeMap<String, u64>,
    pub mms_by_type: BTreeMap<String, u64>,
    pub date_zero: u64,
    pub no_thread: u64,
    pub orphan_threads: u64,
    pub orphan_messages: u64,
    pub hidden: u64,
    pub vendor_deleted: Option<u64>,
    pub vendor_hidden: Option<u64>,
    pub chat_copy_on: bool,
    pub chat_copy_kept: u64,
    /// Notification access given (None: not said).
    pub listening: Option<bool>,
}

fn u(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

/// A count map, its keys cut and only so many of them (the phone's answer
/// is not trusted to be small).
fn counts(v: &Value, k: &str) -> BTreeMap<String, u64> {
    v.get(k)
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .take(64)
                .filter_map(|(k, v)| {
                    let k: String = k
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                        .take(16)
                        .collect();
                    Some((k, v.as_u64()?))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn pkg(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?;
    (s.len() <= 200
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_'))
    .then(|| s.to_owned())
}

impl PhoneStats {
    pub fn parse(v: &Value) -> Option<PhoneStats> {
        let t = v.get("threads")?;
        let sms = v.get("sms")?;
        let mms = v.get("mms")?;
        let android = v.get("android").cloned().unwrap_or(Value::Null);
        let profile = v.get("profile").cloned().unwrap_or(Value::Null);
        let orphans = v.get("orphans").cloned().unwrap_or(Value::Null);
        let vendor = v.get("vendor").cloned().unwrap_or(Value::Null);
        let chat = v.get("chat_copy").cloned().unwrap_or(Value::Null);
        Some(PhoneStats {
            sdk: u(&android, "sdk_int"),
            release: android
                .get("release")
                .and_then(Value::as_str)
                .map(|s| {
                    s.chars()
                        .filter(|c| c.is_ascii_graphic())
                        .take(16)
                        .collect()
                })
                .unwrap_or_default(),
            default_sms_app: v.get("default_sms_app").and_then(Value::as_bool)?,
            default_sms_package: pkg(v.get("default_sms_package")),
            restricted: v
                .get("restricted")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            sub_filter: v
                .get("sub_filter")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            managed: profile.get("managed").and_then(Value::as_bool),
            profiles: profile.get("profiles").and_then(Value::as_u64),
            read_sms_op: v
                .get("read_sms_op")
                .and_then(Value::as_str)
                .filter(|s| ["allow", "ignore", "deny", "default", "other"].contains(s))
                .unwrap_or("unknown")
                .to_owned(),
            threads: ThreadCounts {
                total: u(t, "total"),
                message_count_sum: u(t, "message_count_sum"),
                count_zero: u(t, "count_zero"),
                empty: u(t, "empty"),
                none_readable: u(t, "none_readable"),
                partly_readable: u(t, "partly_readable"),
                archived: u(t, "archived"),
                no_recipients: u(t, "no_recipients"),
            },
            sms_total: u(sms, "total"),
            sms_by_type: counts(sms, "by_type"),
            sms_sub_ids: counts(sms, "sub_ids"),
            mms_total: u(mms, "total"),
            // (`listed` leaves out the delivery and read reports, m_type
            // 134/136 - an older companion that does not say it: its total
            // without them; review 0.2.0 correctness I1)
            mms_listed: mms
                .get("listed")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| {
                    let by_type = counts(mms, "by_type");
                    let reports: u64 = ["134", "136"].iter().filter_map(|k| by_type.get(*k)).sum();
                    u(mms, "total").saturating_sub(reports)
                }),
            mms_by_box: counts(mms, "by_box"),
            mms_by_type: counts(mms, "by_type"),
            date_zero: u(sms, "date_zero") + u(mms, "date_zero"),
            no_thread: u(sms, "no_thread") + u(mms, "no_thread"),
            orphan_threads: u(&orphans, "threads"),
            orphan_messages: u(&orphans, "messages"),
            hidden: u(v, "hidden"),
            vendor_deleted: vendor.get("deleted").and_then(Value::as_u64),
            vendor_hidden: vendor.get("hidden").and_then(Value::as_u64),
            chat_copy_on: chat.get("on").and_then(Value::as_bool).unwrap_or(false),
            chat_copy_kept: u(&chat, "kept"),
            listening: chat.get("listening").and_then(Value::as_bool),
        })
    }

    /// Whether the default SMS app keeps chats of its own (RCS): Google
    /// Messages or Samsung Messages.
    pub fn rcs_app(&self) -> bool {
        matches!(
            self.default_sms_package.as_deref(),
            Some(GOOGLE_MESSAGES | SAMSUNG_MESSAGES)
        )
    }

    /// "RCS likely": the default SMS app keeps RCS chats to itself, and
    /// there are conversations with nothing in Android's store.
    pub fn rcs_likely(&self) -> bool {
        self.rcs_app() && (self.threads.empty > 0 || self.threads.none_readable > 0)
    }

    /// MMS that are reports (delivery, read), not messages.
    pub fn mms_reports(&self) -> u64 {
        ["134", "136"]
            .iter()
            .filter_map(|k| self.mms_by_type.get(*k))
            .sum()
    }

    /// The tab's lines: what the phone has, what is shown, what can't be
    /// read and why. `shown`: the conversations the tab lists now.
    pub fn explain(&self, shown: usize) -> Explanation {
        let messages = self.sms_total + self.mms_listed;
        let summary = format!(
            "On the phone (Android's SMS/MMS store): {} SMS, {} MMS in {} conversations.",
            self.sms_total, self.mms_listed, self.threads.total
        );
        let shown_line = format!(
            "Shown: {shown} conversations, {messages} messages readable by the companion{}.",
            if self.orphan_threads > 0 {
                format!(
                    " (with {} conversation(s) of messages Android lists under none)",
                    self.orphan_threads
                )
            } else {
                String::new()
            }
        );
        let mut reasons = Vec::new();
        if self.hidden > 0 {
            reasons.push(format!(
                "Not readable: {} message(s) that Android counts in these conversations but does not give the companion.",
                self.hidden
            ));
        }
        if self.restricted {
            reasons.push(
                "The companion is not the default SMS app, so Android gives it only received and sent SMS and downloaded MMS (Android 6 and later): drafts, the outbox, failed or queued messages and MMS not downloaded yet are left out.".into(),
            );
        }
        if self.sub_filter && (self.managed == Some(true) || self.profiles.unwrap_or(1) > 1) {
            reasons.push(format!(
                "Android 14 and later show each app only the SIMs of its own user or profile{}: messages of a SIM given to {} are not readable here.",
                if self.managed == Some(true) {
                    " - the companion runs in the work profile"
                } else {
                    ""
                },
                if self.managed == Some(true) {
                    "the personal profile"
                } else {
                    "the work profile"
                }
            ));
        }
        if matches!(self.read_sms_op.as_str(), "ignore" | "deny") {
            reasons.push(format!(
                "Android's READ_SMS app-op for the companion is \"{}\": the phone answers with empty lists. Reset it: adb shell appops set <companion package> READ_SMS allow",
                self.read_sms_op
            ));
        }
        if self.threads.empty > 0 || self.threads.none_readable > 0 {
            let n = self.threads.empty + self.threads.none_readable;
            reasons.push(if self.rcs_app() {
                format!(
                    "RCS likely: {n} conversation(s) have no readable SMS or MMS. {} is the default SMS app; it keeps RCS chats (\"Chat\" messages) in its own database, not in Android's store - no other app can read them without root.",
                    if self.default_sms_package.as_deref() == Some(GOOGLE_MESSAGES) {
                        "Google Messages"
                    } else {
                        "Samsung Messages"
                    }
                )
            } else {
                format!("{n} conversation(s) have no readable SMS or MMS.")
            });
        }
        if self.no_thread > 0 {
            reasons.push(format!(
                "{} message(s) belong to no conversation at all (no thread id): they can't be listed.",
                self.no_thread
            ));
        }
        if self.threads.no_recipients > 0 {
            reasons.push(format!(
                "{} conversation(s): who they are with could not be read from Android's address list (shown by their newest message's number).",
                self.threads.no_recipients
            ));
        }
        let reports = self.mms_reports();
        if reports > 0 {
            reasons.push(format!(
                "{reports} MMS row(s) are delivery or read reports, not messages: not shown."
            ));
        }
        if let Some(n) = self.vendor_deleted.filter(|n| *n > 0) {
            reasons.push(format!(
                "{n} SMS are marked deleted by the phone's own message app (its recycle bin)."
            ));
        }
        if let Some(n) = self.vendor_hidden.filter(|n| *n > 0) {
            reasons.push(format!(
                "{n} SMS are marked hidden by the phone's own message app."
            ));
        }
        if self.date_zero > 0 {
            reasons.push(format!(
                "{} message(s) have no date: they are listed as the oldest.",
                self.date_zero
            ));
        }
        Explanation {
            summary,
            shown: shown_line,
            reasons,
            rcs_likely: self.rcs_likely(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Explanation {
    pub summary: String,
    pub shown: String,
    pub reasons: Vec<String>,
    pub rcs_likely: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pixel() -> Value {
        json!({"android": {"sdk_int": 35, "release": "15"},
         "default_sms_app": false, "default_sms_package": GOOGLE_MESSAGES,
         "restricted": true, "sub_filter": true,
         "profile": {"managed": false, "profiles": 1}, "read_sms_op": "allow",
         "threads": {"total": 120, "message_count_sum": 5400, "count_zero": 31, "empty": 31,
                     "none_readable": 2, "partly_readable": 4, "archived": 3, "no_recipients": 0},
         "sms": {"total": 5100, "by_type": {"1": 3000, "2": 2100}, "sub_ids": {"1": 5000, "-1": 100},
                 "date_zero": 0, "no_thread": 0},
         "mms": {"total": 260, "listed": 250, "by_box": {"1": 180, "2": 80},
                 "by_type": {"128": 80, "132": 170, "134": 10}, "sub_ids": {"1": 260},
                 "date_zero": 0, "no_thread": 0},
         "orphans": {"threads": 0, "messages": 0}, "hidden": 50,
         "vendor": {"deleted": null, "hidden": null}, "canonical_addresses": 140,
         "chat_copy": {"on": false, "kept": 0, "listening": true}})
    }

    #[test]
    fn a_pixel_with_google_messages_says_rcs_and_the_restricted_views() {
        let s = PhoneStats::parse(&pixel()).unwrap();
        assert!(s.rcs_likely());
        assert_eq!(s.mms_reports(), 10);
        let e = s.explain(120);
        assert_eq!(
            e.summary,
            "On the phone (Android's SMS/MMS store): 5100 SMS, 250 MMS in 120 conversations."
        );
        assert!(
            e.shown
                .starts_with("Shown: 120 conversations, 5350 messages")
        );
        let all = e.reasons.join("\n");
        assert!(all.contains("Not readable: 50 message(s)"), "{all}");
        assert!(all.contains("not the default SMS app"), "{all}");
        assert!(all.contains("RCS likely: 33 conversation(s)"), "{all}");
        assert!(
            all.contains("Google Messages is the default SMS app"),
            "{all}"
        );
        assert!(
            all.contains("10 MMS row(s) are delivery or read reports"),
            "{all}"
        );
        // (one profile: the SIM filter is not a reason here)
        assert!(!all.contains("work profile"), "{all}");
        assert!(e.rcs_likely);
    }

    /// An answer without `listed` (an older companion): the reports are
    /// not counted as readable messages.
    #[test]
    fn without_listed_the_reports_are_not_messages() {
        let mut v = pixel();
        v["mms"].as_object_mut().unwrap().remove("listed");
        let s = PhoneStats::parse(&v).unwrap();
        assert_eq!(s.mms_listed, 250, "260 rows, 10 of them reports");
        assert!(
            s.explain(120)
                .shown
                .starts_with("Shown: 120 conversations, 5350 messages")
        );
    }

    #[test]
    fn a_work_profile_and_a_soft_denied_app_op_are_said() {
        let mut v = pixel();
        v["profile"] = json!({"managed": true, "profiles": 2});
        v["read_sms_op"] = json!("ignore");
        v["default_sms_package"] = json!("org.fossify.messages");
        v["threads"]["empty"] = json!(0);
        v["threads"]["none_readable"] = json!(0);
        let s = PhoneStats::parse(&v).unwrap();
        assert!(!s.rcs_likely());
        let all = s.explain(1).reasons.join("\n");
        assert!(all.contains("runs in the work profile"), "{all}");
        assert!(
            all.contains("app-op for the companion is \"ignore\""),
            "{all}"
        );
        assert!(!all.contains("RCS"), "{all}");
    }

    #[test]
    fn a_hostile_answer_is_bounded_and_a_broken_one_refused() {
        let mut v = pixel();
        let big: serde_json::Map<String, Value> = (0..1000)
            .map(|i| (format!("k{i}\u{202e}{}", "x".repeat(100)), json!(1)))
            .collect();
        v["sms"]["by_type"] = Value::Object(big);
        v["default_sms_package"] = json!("evil package\u{202e}");
        v["read_sms_op"] = json!("whatever");
        let s = PhoneStats::parse(&v).unwrap();
        assert_eq!(s.sms_by_type.len(), 64);
        assert!(s.sms_by_type.keys().all(|k| k.len() <= 16));
        assert_eq!(s.default_sms_package, None);
        assert_eq!(s.read_sms_op, "unknown");
        assert!(PhoneStats::parse(&json!({"threads": {}})).is_none());
    }
}
