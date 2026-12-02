//! Presets for modems on this computer: the standard 3GPP commands
//! (TS 27.007 and 27.005) and the common vendors' own queries.
//!
//! Only reads and harmless state queries are here - nothing that changes
//! the modem's configuration, and never an identity writer (the gate in
//! crate::risk refuses those anyway; a test holds both). Every preset
//! still passes the same gate as a typed command.

use std::fmt;

/// Who made a modem (or the standard commands every one has).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Vendor {
    Standard,
    Quectel,
    Sierra,
    Huawei,
    MediaTek,
    Google,
}

impl Vendor {
    pub const ALL: [Vendor; 6] = [
        Vendor::Standard,
        Vendor::Quectel,
        Vendor::Sierra,
        Vendor::Huawei,
        Vendor::MediaTek,
        Vendor::Google,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Vendor::Standard => "3GPP standard (27.007 / 27.005)",
            Vendor::Quectel => "Quectel",
            Vendor::Sierra => "Sierra Wireless",
            Vendor::Huawei => "Huawei",
            Vendor::MediaTek => "MediaTek (generic)",
            Vendor::Google => "Google Pixel",
        }
    }
}

impl fmt::Display for Vendor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The vendor of a USB device by its vendor id, where it is one of ours.
pub fn from_usb(vid: u16) -> Option<Vendor> {
    match vid {
        0x2c7c => Some(Vendor::Quectel),
        0x1199 => Some(Vendor::Sierra),
        0x12d1 => Some(Vendor::Huawei),
        0x0e8d => Some(Vendor::MediaTek),
        0x18d1 => Some(Vendor::Google),
        _ => None,
    }
}

/// One preset command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub vendor: Vendor,
    pub group: &'static str,
    pub label: &'static str,
    pub command: &'static str,
    pub note: &'static str,
}

const fn p(
    vendor: Vendor,
    group: &'static str,
    label: &'static str,
    command: &'static str,
    note: &'static str,
) -> Preset {
    Preset {
        vendor,
        group,
        label,
        command,
        note,
    }
}

use Vendor::{Google as G, Huawei as H, MediaTek as M, Quectel as Q, Sierra as S, Standard as STD};

const STANDARD: &[Preset] = &[
    p(STD, "Identity", "Manufacturer", "AT+CGMI", ""),
    p(STD, "Identity", "Model", "AT+CGMM", ""),
    p(STD, "Identity", "Firmware revision", "AT+CGMR", ""),
    p(
        STD,
        "Identity",
        "IMEI (read)",
        "AT+CGSN",
        "Masked until revealed.",
    ),
    p(
        STD,
        "Identity",
        "IMSI (read)",
        "AT+CIMI",
        "Masked until revealed.",
    ),
    p(
        STD,
        "Identity",
        "ICCID (read)",
        "AT+CCID",
        "Not in 27.007, but most modems have it. Masked until revealed.",
    ),
    p(
        STD,
        "Identity",
        "Own numbers",
        "AT+CNUM",
        "Masked until revealed.",
    ),
    p(STD, "SIM", "PIN state", "AT+CPIN?", ""),
    p(STD, "Signal", "Signal quality", "AT+CSQ", ""),
    p(
        STD,
        "Signal",
        "Extended signal quality",
        "AT+CESQ",
        "RSRP / RSRQ / SS-RSRP as 27.007 indices.",
    ),
    p(STD, "Registration", "CS registration", "AT+CREG?", ""),
    p(STD, "Registration", "GPRS registration", "AT+CGREG?", ""),
    p(
        STD,
        "Registration",
        "EPS (LTE) registration",
        "AT+CEREG?",
        "",
    ),
    p(STD, "Registration", "5GS registration", "AT+C5GREG?", ""),
    p(STD, "Network", "Current operator", "AT+COPS?", ""),
    p(
        STD,
        "Network",
        "Scan operators",
        "AT+COPS=?",
        "Slow: a full scan can take minutes and drops data meanwhile.",
    ),
    p(STD, "Network", "Functionality level", "AT+CFUN?", ""),
    p(STD, "Network", "Activity state", "AT+CPAS", ""),
    p(STD, "Network", "Last error report", "AT+CEER", ""),
    p(STD, "Data", "PDP contexts", "AT+CGDCONT?", ""),
    p(STD, "Data", "PDP addresses", "AT+CGPADDR", ""),
    p(STD, "Data", "Packet attach state", "AT+CGATT?", ""),
    p(
        STD,
        "System",
        "Verbose errors",
        "AT+CMEE=2",
        "Errors as text (+CME ERROR: <text>); changes only how errors read.",
    ),
    p(STD, "System", "Clock", "AT+CCLK?", ""),
    p(STD, "System", "List commands", "AT+CLAC", ""),
    p(STD, "SMS", "Message format", "AT+CMGF?", ""),
    p(STD, "SMS", "Message storage", "AT+CPMS?", ""),
    p(
        STD,
        "SMS",
        "List all messages (PDU)",
        "AT+CMGL=4",
        "PDU mode (AT+CMGF=0); messages are personal data: masked until revealed.",
    ),
    p(STD, "SMS", "Service centre", "AT+CSCA?", ""),
    p(
        STD,
        "USSD",
        "USSD state",
        "AT+CUSD?",
        "A USSD code is sent through the USSD helper, which asks first.",
    ),
];

const QUECTEL: &[Preset] = &[
    p(Q, "Identity", "Firmware revision", "AT+QGMR", ""),
    p(
        Q,
        "Identity",
        "ICCID (read)",
        "AT+QCCID",
        "Masked until revealed.",
    ),
    p(Q, "SIM", "SIM inserted status", "AT+QSIMSTAT?", ""),
    p(Q, "Signal", "Signal per RAT", "AT+QCSQ", ""),
    p(
        Q,
        "Network",
        "Serving cell",
        "AT+QENG=\"servingcell\"",
        "Cell id, EARFCN / NR-ARFCN, band, RSRP, RSRQ, SINR.",
    ),
    p(
        Q,
        "Network",
        "Neighbour cells",
        "AT+QENG=\"neighbourcell\"",
        "",
    ),
    p(Q, "Network", "Network information", "AT+QNWINFO", ""),
    p(Q, "Network", "Service provider name", "AT+QSPN", ""),
    p(
        Q,
        "Network",
        "Band configuration (read)",
        "AT+QCFG=\"band\"",
        "",
    ),
    p(
        Q,
        "Network",
        "Mode preference (read, 5G modules)",
        "AT+QNWPREFCFG=\"mode_pref\"",
        "",
    ),
    p(Q, "System", "Temperatures", "AT+QTEMP", ""),
    p(Q, "System", "MBN configurations", "AT+QMBNCFG=\"List\"", ""),
];

const SIERRA: &[Preset] = &[
    p(S, "Identity", "Product information", "ATI", ""),
    p(S, "Identity", "Firmware images", "AT!IMAGE?", ""),
    p(
        S,
        "Identity",
        "PRI (carrier configuration) id",
        "AT!PRIID?",
        "",
    ),
    p(S, "Network", "Status", "AT!GSTATUS?", ""),
    p(S, "Network", "LTE information", "AT!LTEINFO?", ""),
    p(S, "Network", "RAT selection (read)", "AT!SELRAT?", ""),
    p(S, "Network", "Band selection (read)", "AT!BAND?", ""),
    p(S, "System", "Temperature", "AT!PCTEMP?", ""),
];

const HUAWEI: &[Preset] = &[
    p(H, "Identity", "Product information", "ATI", ""),
    p(
        H,
        "Identity",
        "ICCID (read)",
        "AT^ICCID?",
        "Masked until revealed.",
    ),
    p(H, "SIM", "Card mode", "AT^CARDMODE", ""),
    p(H, "Network", "System information", "AT^SYSINFOEX", ""),
    p(
        H,
        "Network",
        "System configuration (read)",
        "AT^SYSCFGEX?",
        "",
    ),
    p(H, "Network", "Serving cell", "AT^MONSC", ""),
    p(H, "Network", "Neighbour cells", "AT^MONNC", ""),
    p(H, "Signal", "Signal per RAT", "AT^HCSQ?", ""),
    p(H, "System", "Chip temperature", "AT^CHIPTEMP?", ""),
];

const MEDIATEK: &[Preset] = &[
    p(
        M,
        "Identity",
        "IMEI (read)",
        "AT+EGMR=0,7",
        "The read form (0) only. Masked until revealed.",
    ),
    p(
        M,
        "Identity",
        "Serial number (read)",
        "AT+EGMR=0,5",
        "The read form (0) only.",
    ),
    p(M, "Network", "RAT mode (read)", "AT+ERAT?", ""),
];

const GOOGLE: &[Preset] = &[
    p(
        G,
        "Identity",
        "Modem software version",
        "AT+GOOGGETSWVERSION",
        "",
    ),
    p(G, "Identity", "Modem build date", "AT+GOOGGETBUILDDATE", ""),
    p(G, "Identity", "Modem hardware", "AT+GOOGGETHWINFO", ""),
    p(G, "Network", "Network information", "AT+GOOGNWINFO", ""),
    p(G, "System", "Thermistors", "AT+GOOGTHERMISTOR?", ""),
];

/// The presets of one vendor (the standard ones are [`Vendor::Standard`]'s).
pub fn presets(v: Vendor) -> &'static [Preset] {
    match v {
        Vendor::Standard => STANDARD,
        Vendor::Quectel => QUECTEL,
        Vendor::Sierra => SIERRA,
        Vendor::Huawei => HUAWEI,
        Vendor::MediaTek => MEDIATEK,
        Vendor::Google => GOOGLE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::risk::{Form, form_of, not_offered};

    /// The only set forms among the presets: each one reads or only
    /// changes how errors are written.
    const HARMLESS_SET_FORMS: &[&str] = &[
        "AT+CMEE=2",
        "AT+CMGL=4",
        "AT+QENG=\"servingcell\"",
        "AT+QENG=\"neighbourcell\"",
        "AT+QCFG=\"band\"",
        "AT+QNWPREFCFG=\"mode_pref\"",
        "AT+QMBNCFG=\"List\"",
        "AT+EGMR=0,7",
        "AT+EGMR=0,5",
    ];

    #[test]
    fn presets_never_write_an_identity() {
        for v in Vendor::ALL {
            for p in presets(v) {
                assert_eq!(p.vendor, v, "{}", p.command);
                assert_eq!(not_offered(p.command), None, "{}", p.command);
                assert!(p.command.starts_with("AT"), "{}", p.command);
                if form_of(p.command) == Form::Set {
                    assert!(
                        HARMLESS_SET_FORMS.contains(&p.command),
                        "{} is a set form that is not on the list",
                        p.command
                    );
                }
            }
        }
    }

    #[test]
    fn no_known_writer_is_a_preset() {
        for v in Vendor::ALL {
            for p in presets(v) {
                let u = p.command.to_ascii_uppercase();
                for bad in [
                    "EGMR=1",
                    "PHYNUM",
                    "NVENCRYPTIMEI",
                    "NVWR",
                    "QCNV",
                    "SETNV",
                    "SNWRITE",
                ] {
                    assert!(!u.contains(bad), "{}", p.command);
                }
            }
        }
    }

    #[test]
    fn usb_vendor_ids() {
        assert_eq!(from_usb(0x2c7c), Some(Vendor::Quectel));
        assert_eq!(from_usb(0x1199), Some(Vendor::Sierra));
        assert_eq!(from_usb(0x12d1), Some(Vendor::Huawei));
        assert_eq!(from_usb(0x0e8d), Some(Vendor::MediaTek));
        assert_eq!(from_usb(0x18d1), Some(Vendor::Google));
        assert_eq!(from_usb(0x1234), None);
        for v in Vendor::ALL {
            assert!(!presets(v).is_empty());
            assert!(!v.name().is_empty());
        }
    }
}
