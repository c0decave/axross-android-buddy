//! The connection log: why a phone was lost or the ADB server went away,
//! each with its time - in memory only (never written to a file), shown in
//! the View menu's "Connection log" and in each phone row's tooltip.
//!
//! The reasons come from two places: the hub (the server: its device list
//! ended, its watchdog, a new server - another `host:version`, transport
//! ids numbered anew, the list ended and a fresh server answering) and the
//! window (each phone: its state changed, it left the list, its transport
//! id changed, another phone came with its serial).

use std::collections::{BTreeMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use buddy_adb::{DeviceEntry, DeviceState};

/// The most notes kept (the oldest go first).
pub const KEEP: usize = 500;

/// Said when a new server is detected.
pub const RESTARTED: &str = "The ADB server was restarted, maybe by another adb (Android Studio, scrcpy, a different adb version)";

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub at: SystemTime,
    /// The phone it is about (None: the server).
    pub serial: Option<String>,
    pub text: String,
}

#[derive(Default)]
pub struct ConnLog {
    notes: VecDeque<Note>,
}

impl ConnLog {
    pub fn push(&mut self, serial: Option<String>, text: impl Into<String>) {
        if self.notes.len() >= KEEP {
            self.notes.pop_front();
        }
        self.notes.push_back(Note {
            at: SystemTime::now(),
            serial,
            text: text.into(),
        });
    }

    /// Oldest first.
    pub fn notes(&self) -> impl DoubleEndedIterator<Item = &Note> {
        self.notes.iter()
    }

    pub fn len(&self) -> usize {
        self.notes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    pub fn clear(&mut self) {
        self.notes.clear();
    }

    /// The last `n` notes about a phone or the server, newest first.
    pub fn about(&self, serial: &str, n: usize) -> Vec<&Note> {
        self.notes
            .iter()
            .rev()
            .filter(|x| x.serial.as_deref().is_none_or(|s| s == serial))
            .take(n)
            .collect()
    }
}

/// "17:03:12 UTC".
pub fn clock(t: SystemTime) -> String {
    let s = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) % 86_400;
    format!("{:02}:{:02}:{:02} UTC", s / 3600, s / 60 % 60, s % 60)
}

/// One line of the log: "17:03:12 UTC  PHONE1: text".
pub fn line(n: &Note) -> String {
    match &n.serial {
        Some(s) => format!("{}  {s}: {}", clock(n.at), n.text),
        None => format!("{}  {}", clock(n.at), n.text),
    }
}

/// A state, said with what it usually means.
pub fn state_text(s: &DeviceState) -> String {
    match s {
        DeviceState::Device => "ready".into(),
        DeviceState::Offline => "offline (the phone stopped answering the ADB server: try another USB cable or port first; also USB power saving, or another program on the phone's USB connection)".into(),
        DeviceState::Unauthorized => "unauthorized (allow USB debugging for this computer on the phone)".into(),
        DeviceState::Authorizing => "authorizing".into(),
        DeviceState::Connecting => "connecting".into(),
        DeviceState::Recovery => "in recovery".into(),
        DeviceState::Sideload => "in sideload".into(),
        DeviceState::Bootloader => "in the bootloader".into(),
        DeviceState::Rescue => "in rescue mode".into(),
        DeviceState::NoPermissions => "no permissions (the USB device can't be opened: udev rules)".into(),
        other => other.label().to_owned(),
    }
}

/// What changed for each phone from one device list to the next: (serial,
/// note). `server_gone`: the new (empty) list is because the server went.
pub fn list_changes(
    old: &[DeviceEntry],
    new: &[DeviceEntry],
    server_gone: bool,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let new_by_serial: BTreeMap<&str, Vec<&DeviceEntry>> =
        new.iter().fold(BTreeMap::new(), |mut m, e| {
            m.entry(e.serial.as_str()).or_insert_with(Vec::new).push(e);
            m
        });
    for o in old {
        let now = new_by_serial.get(o.serial.as_str());
        let same = now.and_then(|v| v.iter().find(|e| e.transport_id == o.transport_id));
        match (same, now) {
            (Some(e), _) => {
                if e.state != o.state {
                    out.push((
                        o.serial.clone(),
                        format!(
                            "state {} → {}",
                            o.state.label(),
                            state_text(&e.state)
                        ),
                    ));
                }
            }
            (None, Some(v)) if v.len() == 1 => {
                let e = v[0];
                out.push((
                    o.serial.clone(),
                    format!(
                        "transport id changed ({} → {}): the phone connected to the ADB server again (USB reset, cable), or the server was restarted",
                        id(o.transport_id),
                        id(e.transport_id)
                    ),
                ));
            }
            (None, _) if server_gone => out.push((
                o.serial.clone(),
                "lost with the ADB server (see the server's note)".into(),
            )),
            (None, _) => out.push((
                o.serial.clone(),
                "removed from the ADB server's device list, the server staying the same: try another USB cable or port first (a USB 2 port, no hub or front panel) - the kernel log can stay silent while adb loses a phone; also unplugged, USB power saving, or another program on the phone's USB connection".into(),
            )),
        }
    }
    for e in new {
        if !old.iter().any(|o| o.serial == e.serial) {
            out.push((
                e.serial.clone(),
                format!("listed, {}", state_text(&e.state)),
            ));
        }
    }
    out
}

fn id(t: Option<u64>) -> String {
    t.map_or_else(|| "none".into(), |t| t.to_string())
}

/// The hub's view of the server across its device-list connections: what
/// tells that a new server answers.
#[derive(Default, Debug)]
pub struct ServerWatch {
    version: Option<u32>,
    /// Why the last device list ended (or the server did not answer).
    ended: Option<String>,
    /// The transport ids of the last list, by serial; and the highest seen.
    ids: BTreeMap<String, u64>,
    max_id: u64,
    /// A restart already said for this connection.
    said: bool,
}

impl ServerWatch {
    /// The device list ended, or the server did not answer.
    pub fn ended(&mut self, why: &str) {
        if self.ended.is_none() {
            self.ended = Some(why.to_owned());
        }
    }

    /// `host:version` answered before a new device list: the notes to log.
    pub fn answered(&mut self, version: u32) -> Vec<String> {
        let mut out = Vec::new();
        self.said = false;
        if let Some(v) = self.version
            && v != version
        {
            out.push(format!(
                "{RESTARTED}: its version changed ({v} → {version}) - two adb versions on this computer stop each other's server"
            ));
            self.said = true;
        } else if self.version.is_some()
            && let Some(why) = self.ended.as_ref()
        {
            out.push(format!(
                "The ADB server answers again (before: {why}); if nothing stopped it on purpose, it was probably restarted, maybe by another adb (Android Studio, scrcpy, a different adb version)"
            ));
        }
        self.version = Some(version);
        self.ended = None;
        out
    }

    /// A device list: on the first of a connection, numbering started
    /// again (a phone's id lower than before, or an old id given to
    /// another phone) is a new server.
    pub fn list(&mut self, list: &[DeviceEntry], first: bool) -> Vec<String> {
        let mut out = Vec::new();
        if first && !self.said && self.max_id > 0 {
            let renumbered = list.iter().any(|e| {
                let Some(t) = e.transport_id else {
                    return false;
                };
                match self.ids.get(&e.serial) {
                    Some(&old) => t < old,
                    None => self.ids.iter().any(|(s, &o)| o == t && *s != e.serial),
                }
            });
            if renumbered {
                out.push(format!("{RESTARTED}: the transport ids were numbered anew"));
                self.said = true;
            }
        }
        self.ids = list
            .iter()
            .filter_map(|e| Some((e.serial.clone(), e.transport_id?)))
            .collect();
        self.max_id = self
            .max_id
            .max(self.ids.values().copied().max().unwrap_or(0));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(serial: &str, state: DeviceState, t: u64) -> DeviceEntry {
        DeviceEntry {
            serial: serial.into(),
            state,
            product: String::new(),
            model: String::new(),
            device: String::new(),
            usb: String::new(),
            transport_id: Some(t),
        }
    }

    #[test]
    fn each_kind_of_change_is_named() {
        let old = vec![
            e("A", DeviceState::Device, 1),
            e("B", DeviceState::Device, 2),
            e("C", DeviceState::Device, 3),
        ];
        let new = vec![
            e("A", DeviceState::Offline, 1),
            e("B", DeviceState::Device, 7),
            e("D", DeviceState::Unauthorized, 8),
        ];
        let c = list_changes(&old, &new, false);
        let find = |s: &str| {
            c.iter()
                .find(|(x, _)| x == s)
                .map(|(_, t)| t.clone())
                .unwrap()
        };
        assert!(find("A").starts_with("state ready → offline"), "{c:?}");
        assert!(find("B").contains("transport id changed (2 → 7)"), "{c:?}");
        assert!(find("C").starts_with("removed from the ADB server's device list"));
        assert!(find("D").contains("unauthorized"));
        let gone = list_changes(&old, &[], true);
        assert_eq!(gone.len(), 3);
        assert!(
            gone.iter()
                .all(|(_, t)| t.contains("lost with the ADB server"))
        );
    }

    #[test]
    fn a_new_server_is_told_by_its_version_or_its_numbering() {
        let mut w = ServerWatch::default();
        assert!(w.answered(41).is_empty());
        assert!(w.list(&[e("A", DeviceState::Device, 5)], true).is_empty());
        // the same server, the list connection lost: no restart claimed
        assert!(w.answered(41).is_empty());
        assert!(w.list(&[e("A", DeviceState::Device, 5)], true).is_empty());
        // numbered anew
        w.ended("the ADB server ended the device list");
        let n = w.answered(41);
        assert!(n[0].contains("answers again"), "{n:?}");
        let n = w.list(&[e("A", DeviceState::Device, 1)], true);
        assert!(
            n[0].starts_with(RESTARTED) && n[0].contains("numbered anew"),
            "{n:?}"
        );
        // another version
        let n = w.answered(39);
        assert!(
            n[0].starts_with(RESTARTED) && n[0].contains("41 → 39"),
            "{n:?}"
        );
        // (said once per connection)
        assert!(w.list(&[e("A", DeviceState::Device, 1)], true).is_empty());
        // an id another phone had
        assert!(w.answered(39).is_empty());
        w.list(
            &[
                e("A", DeviceState::Device, 4),
                e("B", DeviceState::Device, 6),
            ],
            false,
        );
        let n = w.list(&[e("B", DeviceState::Device, 4)], true);
        assert!(n.iter().any(|x| x.contains("numbered anew")), "{n:?}");
    }

    #[test]
    fn the_log_keeps_the_newest_and_finds_a_phones_notes() {
        let mut l = ConnLog::default();
        for i in 0..KEEP + 10 {
            l.push(Some(format!("P{}", i % 2)), format!("n{i}"));
        }
        l.push(None, "server");
        assert_eq!(l.len(), KEEP);
        let a = l.about("P1", 3);
        assert_eq!(a[0].text, "server");
        assert_eq!(a[1].text, format!("n{}", KEEP + 9));
        assert_eq!(
            clock(UNIX_EPOCH + std::time::Duration::from_secs(3723)),
            "01:02:03 UTC"
        );
    }
}
