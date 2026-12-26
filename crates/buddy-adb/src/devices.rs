//! `host:devices-l` and `host:track-devices-l`: the phones the server knows,
//! each with its transport id - the key every service is opened by.

use crate::error::{AdbError, Result};

/// How to reach one device: its transport id where the server gives one
/// (adb 1.0.41+, 2018), else its serial.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Transport {
    pub serial: String,
    pub transport_id: Option<u64>,
}

impl Transport {
    /// The host request that switches a connection to this device.
    pub fn switch_request(&self) -> String {
        match self.transport_id {
            Some(id) => format!("host:transport-id:{id}"),
            None => format!("host:transport:{}", self.serial),
        }
    }

    /// The prefix for host services about this device (`<prefix>:features`).
    pub fn host_prefix(&self) -> String {
        match self.transport_id {
            Some(id) => format!("host-transport-id:{id}"),
            None => format!("host-serial:{}", self.serial),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DeviceState {
    Device,
    Recovery,
    Sideload,
    Bootloader,
    Rescue,
    Unauthorized,
    Authorizing,
    Connecting,
    Offline,
    NoPermissions,
    Host,
    /// Listed, but its serial can't be passed on safely (none, or with
    /// characters a serial never has): shown, never used.
    UnusableSerial(String),
    Other(String),
}

impl DeviceState {
    fn parse(s: &str) -> Self {
        match s {
            "device" => Self::Device,
            "recovery" => Self::Recovery,
            "sideload" => Self::Sideload,
            "bootloader" => Self::Bootloader,
            "rescue" => Self::Rescue,
            "unauthorized" => Self::Unauthorized,
            "authorizing" => Self::Authorizing,
            "connecting" => Self::Connecting,
            "offline" => Self::Offline,
            "host" => Self::Host,
            other => Self::Other(crate::text::clean_line(other, 32)),
        }
    }

    /// Whether services can be opened (shell, sync).
    pub fn usable(&self) -> bool {
        matches!(self, Self::Device | Self::Recovery | Self::Rescue)
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Device => "ready",
            Self::Recovery => "recovery",
            Self::Sideload => "sideload",
            Self::Bootloader => "bootloader",
            Self::Rescue => "rescue",
            Self::Unauthorized => "not allowed yet - confirm on the phone",
            Self::Authorizing => "authorizing",
            Self::Connecting => "connecting",
            Self::Offline => "offline",
            Self::NoPermissions => "no USB permission (udev rules?)",
            Self::Host => "host",
            Self::UnusableSerial(s) => s,
            Self::Other(s) => s,
        }
    }
}

/// One line of `devices-l`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceEntry {
    pub serial: String,
    pub state: DeviceState,
    pub product: String,
    pub model: String,
    pub device: String,
    pub usb: String,
    pub transport_id: Option<u64>,
}

impl DeviceEntry {
    pub fn transport(&self) -> Transport {
        Transport {
            serial: self.serial.clone(),
            transport_id: self.transport_id,
        }
    }
}

pub const MAX_LINES: usize = 256;
pub const MAX_LINE: usize = 1024;

/// A serial as the server prints it: `[A-Za-z0-9][A-Za-z0-9._:%@-]{0,127}`
/// (USB serials, `emulator-5554`, `192.168.1.5:5555`, mDNS names).
pub fn valid_serial(s: &str) -> bool {
    // (an IPv6 network transport: `[fe80::1]:5555`, whole - brackets only
    // where they are an address's - review wifi F7)
    if s.starts_with('[') {
        return s.len() <= 128
            && s.parse::<std::net::SocketAddr>()
                .is_ok_and(|a| a.is_ipv6() && a.to_string() == s);
    }
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|&c| c.is_ascii_alphanumeric() || b"._:%@-".contains(&c))
}

fn valid_field(s: &str) -> bool {
    s.len() <= 64
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// Serials that are not unique to a phone: never a key for stored data.
pub fn placeholder_serial(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "0123456789abcdef" | "0123456789" | "unknown" | "1234567890abcdef" | "abcdef0123456789"
    ) || l.bytes().all(|c| c == b'0')
}

/// The text of `host:devices-l`. Lines that do not parse are left out (and
/// counted in the second value).
pub fn parse_devices_l(text: &[u8]) -> (Vec<DeviceEntry>, usize) {
    let mut out = Vec::new();
    let mut bad = 0;
    for line in text.split(|&c| c == b'\n').take(MAX_LINES) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_LINE {
            bad += 1;
            continue;
        }
        let Ok(line) = std::str::from_utf8(line) else {
            bad += 1;
            continue;
        };
        match parse_line(line) {
            Some(e) => out.push(e),
            None => bad += 1,
        }
    }
    (out, bad)
}

const STATES: &[&str] = &[
    "device",
    "recovery",
    "sideload",
    "bootloader",
    "rescue",
    "unauthorized",
    "authorizing",
    "connecting",
    "offline",
    "host",
    "unknown",
];

fn parse_line(line: &str) -> Option<DeviceEntry> {
    // The serial is everything before the state; it may be adb's
    // "(no serial number)" or hold spaces: such a phone is listed as
    // unusable (never hidden, never addressed by that serial).
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let at = (1..tokens.len()).find(|&i| {
        STATES.contains(&tokens[i])
            || (tokens[i] == "no" && tokens.get(i + 1) == Some(&"permissions"))
    })?;
    let raw_serial = tokens[..at].join(" ");
    let unusable = if valid_serial(&raw_serial) {
        None
    } else if raw_serial == "(no serial number)" {
        Some("no serial number: the program can't address it safely".to_owned())
    } else {
        Some(format!(
            "unusable serial \"{}\": the program can't address it safely",
            crate::text::clean_line(&raw_serial, 40)
        ))
    };
    let serial = if unusable.is_some() {
        crate::text::clean_line(&raw_serial, 40)
    } else {
        raw_serial
    };
    let serial = serial.as_str();
    let mut words = tokens[at..].iter().copied().peekable();
    let first = words.next()?;
    let state = if first == "no" && words.peek() == Some(&"permissions") {
        // "no permissions (missing udev rules? ...); see [http://...]": the
        // explanation runs until the key:value fields
        while let Some(w) = words.peek() {
            if is_field(w) {
                break;
            }
            words.next();
        }
        DeviceState::NoPermissions
    } else {
        DeviceState::parse(first)
    };
    let state = match unusable {
        Some(why) => DeviceState::UnusableSerial(why),
        None => state,
    };
    let mut e = DeviceEntry {
        serial: serial.to_owned(),
        state,
        product: String::new(),
        model: String::new(),
        device: String::new(),
        usb: String::new(),
        transport_id: None,
    };
    for w in words {
        let Some((k, v)) = w.split_once(':') else {
            continue;
        };
        if !valid_field(v) {
            continue;
        }
        match k {
            "product" => e.product = v.to_owned(),
            "model" => e.model = v.to_owned(),
            "device" => e.device = v.to_owned(),
            "usb" => e.usb = v.to_owned(),
            "transport_id" => e.transport_id = v.parse().ok(),
            _ => {}
        }
    }
    Some(e)
}

fn is_field(w: &str) -> bool {
    ["usb:", "product:", "model:", "device:", "transport_id:"]
        .iter()
        .any(|p| w.starts_with(p))
}

/// The serials that appear more than once (two phones, one serial).
pub fn duplicate_serials(list: &[DeviceEntry]) -> Vec<String> {
    let mut seen = std::collections::HashMap::<&str, usize>::new();
    for e in list {
        *seen.entry(&e.serial).or_default() += 1;
    }
    let mut d: Vec<String> = seen
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(s, _)| s.to_owned())
        .collect();
    d.sort();
    d
}

pub(crate) fn check_serial(s: &str) -> Result<()> {
    if valid_serial(s) {
        Ok(())
    } else {
        Err(AdbError::Refused("not a valid serial".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devices_l() {
        let text = b"emulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:1\n\
R58M12345              unauthorized usb:1-2 transport_id:7\n\
ZY223     no permissions (missing udev rules? user is in the plugdev group); see [http://developer.android.com/tools/device.html] usb:1-3 transport_id:9\n";
        let (list, bad) = parse_devices_l(text);
        assert_eq!(bad, 0);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].serial, "emulator-5554");
        assert_eq!(list[0].state, DeviceState::Device);
        assert_eq!(list[0].model, "sdk_gphone64_x86_64");
        assert_eq!(list[0].transport_id, Some(1));
        assert_eq!(list[1].state, DeviceState::Unauthorized);
        assert_eq!(list[1].usb, "1-2");
        assert_eq!(list[2].state, DeviceState::NoPermissions);
        assert_eq!(list[2].transport_id, Some(9));
    }

    #[test]
    fn hostile_lines_are_dropped() {
        let text = b"ok\xff device\nfine device model:a\x1bb transport_id:2\n";
        let (list, bad) = parse_devices_l(text);
        assert_eq!(bad, 1);
        assert_eq!(list.len(), 1);
        // a field with a control character is left empty, the line kept
        assert_eq!(list[0].model, "");
        assert_eq!(list[0].transport_id, Some(2));
    }

    /// Review 1, L7: a phone without a serial, or with one adb prints but
    /// no serial has, is listed as unusable - never hidden, never usable.
    #[test]
    fn unusable_serials_are_shown_not_hidden() {
        let text = b"(no serial number)     device usb:1-4 product:p model:M transport_id:3\n\
ab?cd  device transport_id:4\n\
two words  offline transport_id:5\n\
-s evil device transport_id:6\n";
        let (list, bad) = parse_devices_l(text);
        assert_eq!(bad, 0);
        assert_eq!(list.len(), 4);
        for e in &list {
            assert!(!e.state.usable(), "{e:?}");
            assert!(matches!(e.state, DeviceState::UnusableSerial(_)), "{e:?}");
        }
        assert_eq!(list[0].serial, "(no serial number)");
        assert_eq!(list[0].transport_id, Some(3));
        assert_eq!(list[0].model, "M");
        assert!(list[0].state.label().contains("no serial number"));
        assert_eq!(list[2].serial, "two words");
    }

    #[test]
    fn duplicates_and_placeholders() {
        let text =
            b"AAA device transport_id:1\nAAA device transport_id:2\nBBB device transport_id:3\n";
        let (list, _) = parse_devices_l(text);
        assert_eq!(duplicate_serials(&list), vec!["AAA".to_owned()]);
        assert!(placeholder_serial("0123456789ABCDEF"));
        assert!(!placeholder_serial("R58M12345"));
    }

    #[test]
    fn transport_requests() {
        let t = Transport {
            serial: "x".into(),
            transport_id: Some(5),
        };
        assert_eq!(t.switch_request(), "host:transport-id:5");
        assert_eq!(t.host_prefix(), "host-transport-id:5");
    }
}
