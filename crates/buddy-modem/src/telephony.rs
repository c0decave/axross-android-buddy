//! What a phone says about its radio without root: the operator, the radio
//! technology (2G to 5G NR), roaming, the SIM's state, the signal and the
//! cells - from `dumpsys telephony.registry` and the `gsm.*` properties
//! over ADB, and from the companion's `telephony.info` where it has it.
//!
//! - `dumpsys telephony.registry` (the shell holds DUMP): per phone id its
//!   ServiceState, SignalStrength, CellInfo list and TelephonyDisplayInfo,
//!   as AOSP's `toString`s write them. Those differ between Android
//!   releases and vendors, and a user build may hide cell identities
//!   (`***`): the scanner reads `key=value` and `key = value` pairs over
//!   balanced braces and brackets, takes what it can and never panics.
//! - `getprop gsm.*`: comma lists, one entry per slot.
//! - The companion (protocol 2, revision 5, capability `telephony.info`,
//!   READ_PHONE_STATE only): `{}` → `{"subscriptions": [{"sub_id",
//!   "slot_index", "operator_name", "operator_numeric", "sim_state",
//!   "roaming", "data_network_type", "voice_network_type",
//!   "override_network_type", "signal": {"level", "lte": {"rsrp", "rsrq",
//!   "rssnr", "rssi"}|null, "nr": {"ss_rsrp", "ss_rsrq", "ss_sinr",
//!   "csi_rsrp", "csi_rsrq", "csi_sinr"}|null, "gsm": {"rssi"}|null,
//!   "wcdma": {"rscp", "ecno"}|null}|null}], "cells": null, "cells_reason":
//!   "no_location_permission"}`. The program makes that one call itself
//!   and hands the answer to [`from_companion`] and [`merge`].
//!
//! `cmd phone` is not used: its read-only subcommands differ between
//! releases and give nothing the two sources above do not. No identifier
//! is read here at all - no IMSI, ICCID, IMEI or phone number.

use std::time::Duration;

use buddy_adb::{Ctl, shell};
use buddy_device::{Cmd, Device, info};
use serde_json::Value;

/// The most of `dumpsys telephony.registry` read (a real one is far less).
pub const MAX_DUMP: usize = 4 * 1024 * 1024;

/// A radio access technology.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Rat {
    #[default]
    Unknown,
    Gsm,
    Gprs,
    Edge,
    Umts,
    Hspa,
    Cdma,
    Lte,
    /// LTE with carrier aggregation.
    LteCa,
    /// 5G non-standalone (LTE anchor with an NR leg).
    NrNsa,
    /// 5G standalone.
    Nr,
    /// Calls and data over Wi-Fi.
    Iwlan,
}

impl Rat {
    /// "2G" .. "5G", "Wi-Fi", "?".
    pub fn generation(self) -> &'static str {
        match self {
            Rat::Gsm | Rat::Gprs | Rat::Edge | Rat::Cdma => "2G",
            Rat::Umts | Rat::Hspa => "3G",
            Rat::Lte | Rat::LteCa => "4G",
            Rat::NrNsa | Rat::Nr => "5G",
            Rat::Iwlan => "Wi-Fi",
            Rat::Unknown => "?",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Rat::Unknown => "unknown",
            Rat::Gsm => "GSM",
            Rat::Gprs => "GPRS",
            Rat::Edge => "EDGE",
            Rat::Umts => "UMTS",
            Rat::Hspa => "HSPA",
            Rat::Cdma => "CDMA",
            Rat::Lte => "LTE",
            Rat::LteCa => "LTE-CA",
            Rat::NrNsa => "5G NSA",
            Rat::Nr => "5G NR",
            Rat::Iwlan => "IWLAN",
        }
    }

    /// Android's names (`LTE`, `LTE_CA`, `NR`, `HSPAP`, "HSPA+", `lte`,
    /// ...), as the registry, the properties and the companion write them.
    pub fn from_android(s: &str) -> Rat {
        let u = s.trim().to_ascii_uppercase().replace(['-', ' '], "_");
        match u.as_str() {
            "GSM" => Rat::Gsm,
            "GPRS" => Rat::Gprs,
            "EDGE" => Rat::Edge,
            "UMTS" | "TD_SCDMA" | "TDSCDMA" => Rat::Umts,
            "HSDPA" | "HSUPA" | "HSPA" | "HSPAP" | "HSPA+" | "DC_HSPAP" => Rat::Hspa,
            "CDMA" | "1XRTT" | "IS95A" | "IS95B" | "EVDO_0" | "EVDO_A" | "EVDO_B" | "EHRPD"
            | "IDEN" => Rat::Cdma,
            "LTE" => Rat::Lte,
            "LTE_CA" | "LTE+" | "LTEA" | "LTE_A" => Rat::LteCa,
            "NR_NSA" | "NR_NSA_MMWAVE" | "NR_ADVANCED" | "5G_NSA" => Rat::NrNsa,
            "NR" | "NR_SA" | "5G" => Rat::Nr,
            "IWLAN" => Rat::Iwlan,
            _ => Rat::Unknown,
        }
    }
}

/// Signal measurements: dBm for powers, dB for qualities; None when the
/// phone has none or the value is outside the measurement's range.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signal {
    pub rsrp: Option<i32>,
    pub rsrq: Option<i32>,
    /// LTE RSSNR (dB).
    pub sinr: Option<i32>,
    pub rssi: Option<i32>,
    pub rscp: Option<i32>,
    pub ecno: Option<i32>,
    /// Android's 0-4.
    pub level: Option<u8>,
    pub nr_ss_rsrp: Option<i32>,
    pub nr_ss_rsrq: Option<i32>,
    pub nr_ss_sinr: Option<i32>,
}

impl Signal {
    pub fn is_empty(&self) -> bool {
        *self == Signal::default()
    }

    /// `other`'s values where it has one.
    fn overlay(&mut self, other: &Signal) {
        macro_rules! take {
            ($($f:ident),*) => { $( if other.$f.is_some() { self.$f = other.$f; } )* };
        }
        take!(
            rsrp, rsrq, sinr, rssi, rscp, ecno, level, nr_ss_rsrp, nr_ss_rsrq, nr_ss_sinr
        );
    }
}

/// One cell the phone sees.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub rat: Rat,
    /// The serving cell (or one of them).
    pub registered: bool,
    pub mcc_mnc: Option<String>,
    /// CI (LTE), NCI (NR), CID (GSM, WCDMA).
    pub cell_id: Option<u64>,
    /// TAC (LTE, NR) or LAC (GSM, WCDMA).
    pub tac_lac: Option<u32>,
    /// PCI (LTE, NR) or PSC (WCDMA).
    pub pci: Option<u32>,
    /// EARFCN, NR-ARFCN, UARFCN or ARFCN.
    pub arfcn: Option<u32>,
    /// "B3", "n78" (from the cell's bands, else from the EARFCN).
    pub band: Option<String>,
    pub bandwidth_khz: Option<u32>,
    pub signal: Signal,
}

/// One SIM slot's radio state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sim {
    pub slot: u32,
    pub operator: Option<String>,
    pub mcc_mnc: Option<String>,
    pub data_rat: Rat,
    pub voice_rat: Rat,
    pub roaming: Option<bool>,
    pub sim_state: Option<String>,
    /// "in service", "out of service", "emergency only", "power off".
    pub service: Option<String>,
    /// The NR leg's state (NSA): "CONNECTED", "NOT_RESTRICTED", ...
    pub nr_state: Option<String>,
    pub signal: Signal,
}

/// Everything read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModemInfo {
    pub sims: Vec<Sim>,
    pub cells: Vec<Cell>,
    /// Which sources answered.
    pub sources: Vec<String>,
    /// What could not be read, and why.
    pub notes: Vec<String>,
    pub baseband: Option<String>,
}

// --- the scanner ---

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'.'
}

/// The text between the bracket at `open` and its partner (None when it
/// never closes).
fn balanced(s: &str, open: usize) -> Option<&str> {
    let b = s.as_bytes();
    let close = match *b.get(open)? {
        b'{' => b'}',
        b'[' => b']',
        b'(' => b')',
        _ => return None,
    };
    let first = b[open];
    let mut depth = 0usize;
    for (i, &c) in b.iter().enumerate().skip(open) {
        if c == first {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return s.get(open + 1..i);
            }
        }
    }
    None
}

/// Where `key` is written as a key (`key=` or `key = `, not inside
/// another word): the index of its value's first character.
fn key_at(s: &str, key: &str, from: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut at = from;
    while let Some(i) = s.get(at..)?.find(key) {
        let start = at + i;
        let end = start + key.len();
        at = end;
        if start > 0 && is_ident(b[start - 1]) {
            continue;
        }
        let mut j = end;
        while j < b.len() && b[j] == b' ' {
            j += 1;
        }
        if b.get(j) != Some(&b'=') {
            continue;
        }
        j += 1;
        while j < b.len() && b[j] == b' ' {
            j += 1;
        }
        return Some(j);
    }
    None
}

/// The value of `key` in `s`: up to a `,`, `}` or `]` outside brackets,
/// or to the next ` name=` (values may hold spaces: "Vodafone DE").
fn kv<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let start = key_at(s, key, 0)?;
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut i = start;
    while i < b.len() {
        match b[i] {
            b'{' | b'[' | b'(' => depth += 1,
            b'}' | b']' | b')' if depth == 0 => break,
            b'}' | b']' | b')' => depth -= 1,
            b',' if depth == 0 => break,
            b' ' | b'\n' | b'\t' if depth == 0 => {
                // the next key starts here?
                let mut j = i;
                while j < b.len() && matches!(b[j], b' ' | b'\n' | b'\t') {
                    j += 1;
                }
                let k = j;
                while j < b.len() && is_ident(b[j]) {
                    j += 1;
                }
                let mut e = j;
                while e < b.len() && b[e] == b' ' {
                    e += 1;
                }
                if (j > k && b.get(e) == Some(&b'=')) || b[i] == b'\n' {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    Some(s[start..i].trim())
}

/// A leading signed integer ("14(LTE)" is 14).
fn int(v: &str) -> Option<i64> {
    let v = v.trim();
    let end = v
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && c == '-')))
        .map_or(v.len(), |(i, _)| i);
    v[..end].parse().ok()
}

/// The name in parentheses ("14(LTE)" is "LTE"), else the value itself.
fn paren_name(v: &str) -> &str {
    match (v.find('('), v.rfind(')')) {
        (Some(a), Some(b)) if b > a => &v[a + 1..b],
        _ => v,
    }
}

fn range(v: Option<i64>, lo: i32, hi: i32) -> Option<i32> {
    v.filter(|x| (lo as i64..=hi as i64).contains(x))
        .map(|x| x as i32)
}

fn num(s: &str, key: &str, lo: i32, hi: i32) -> Option<i32> {
    range(kv(s, key).and_then(int), lo, hi)
}

fn level(s: &str) -> Option<u8> {
    kv(s, "level")
        .or_else(|| kv(s, "mLevel"))
        .and_then(int)
        .filter(|l| (0..=4).contains(l))
        .map(|l| l as u8)
}

/// The text of a `CellSignalStrengthXxx` within `s`: after its name, to
/// the closing brace or the next `,m` field of SignalStrength.
fn strength<'a>(s: &'a str, kind: &str) -> Option<&'a str> {
    let i = s.find(kind)? + kind.len();
    let rest = s.get(i..)?.trim_start_matches(':').trim_start();
    if rest.starts_with('{') {
        let open = s.len() - rest.len();
        return balanced(s, open);
    }
    // "CellSignalStrengthLte: rssi=-65 ... parametersUseForLevel=0,mNr=..."
    let end = rest
        .find(",m")
        .or_else(|| rest.find(",primary"))
        .or_else(|| rest.find('}'))
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

fn lte_signal(t: &str) -> Signal {
    Signal {
        rsrp: num(t, "rsrp", -156, -31),
        rsrq: num(t, "rsrq", -43, 20),
        sinr: num(t, "rssnr", -23, 40),
        rssi: num(t, "rssi", -140, -25),
        level: level(t),
        ..Signal::default()
    }
}

fn nr_signal(t: &str) -> Signal {
    Signal {
        nr_ss_rsrp: num(t, "ssRsrp", -156, -31),
        nr_ss_rsrq: num(t, "ssRsrq", -43, 20),
        nr_ss_sinr: num(t, "ssSinr", -23, 40),
        level: level(t),
        ..Signal::default()
    }
}

fn gsm_signal(t: &str) -> Signal {
    Signal {
        rssi: num(t, "rssi", -113, -51),
        level: level(t),
        ..Signal::default()
    }
}

fn wcdma_signal(t: &str) -> Signal {
    Signal {
        rscp: num(t, "rscp", -120, -24),
        ecno: num(t, "ecno", -24, 1),
        level: level(t),
        ..Signal::default()
    }
}

/// `mSignalStrength=SignalStrength:{...}`.
fn parse_signal(ss: &str) -> Signal {
    let mut out = Signal::default();
    let mut levels = Vec::new();
    for (kind, f) in [
        ("CellSignalStrengthGsm", gsm_signal as fn(&str) -> Signal),
        ("CellSignalStrengthWcdma", wcdma_signal),
        ("CellSignalStrengthLte", lte_signal),
        ("CellSignalStrengthNr", nr_signal),
    ] {
        // (the "primary=CellSignalStrengthLte" mark is not a measurement)
        let Some(t) = find_strength(ss, kind) else {
            continue;
        };
        let s = f(t);
        let valid = s.rsrp.is_some()
            || s.rssi.is_some()
            || s.rscp.is_some()
            || s.nr_ss_rsrp.is_some()
            || s.sinr.is_some();
        if valid {
            levels.extend(s.level);
            let mut s = s;
            s.level = None;
            out.overlay(&s);
        }
    }
    out.level = levels.into_iter().max();
    out
}

/// The first `kind` followed by its measurements (not `primary=kind`).
fn find_strength<'a>(s: &'a str, kind: &str) -> Option<&'a str> {
    let mut at = 0;
    while let Some(i) = s.get(at..)?.find(kind) {
        let start = at + i;
        at = start + kind.len();
        if s[..start].ends_with("primary=") {
            continue;
        }
        let t = strength(&s[start..], kind)?;
        return Some(t);
    }
    None
}

// LTE bands by downlink EARFCN (3GPP 36.101, table 5.7.3-1; FDD and the
// common TDD bands).
const LTE_BANDS: &[(u32, u32, u32)] = &[
    (1, 0, 599),
    (2, 600, 1199),
    (3, 1200, 1949),
    (4, 1950, 2399),
    (5, 2400, 2649),
    (7, 2750, 3449),
    (8, 3450, 3799),
    (11, 4750, 4949),
    (12, 5010, 5179),
    (13, 5180, 5279),
    (14, 5280, 5379),
    (17, 5730, 5849),
    (18, 5850, 5999),
    (19, 6000, 6149),
    (20, 6150, 6449),
    (21, 6450, 6599),
    (25, 8040, 8689),
    (26, 8690, 9039),
    (28, 9210, 9659),
    (29, 9660, 9769),
    (30, 9770, 9869),
    (32, 9920, 10359),
    (38, 37750, 38249),
    (39, 38250, 38649),
    (40, 38650, 39649),
    (41, 39650, 41589),
    (42, 41590, 43589),
    (43, 43590, 45589),
    (46, 46790, 54539),
    (48, 55240, 56739),
    (66, 66436, 67335),
    (71, 68586, 68935),
];

/// The LTE band of a downlink EARFCN ("B3").
pub fn lte_band(earfcn: u32) -> Option<String> {
    LTE_BANDS
        .iter()
        .find(|(_, lo, hi)| (*lo..=*hi).contains(&earfcn))
        .map(|(b, _, _)| format!("B{b}"))
}

fn bands(s: &str, prefix: &str) -> Option<String> {
    let v = kv(s, "mBands")?;
    let v = v.trim_start_matches('[').trim_end_matches(']');
    let list: Vec<String> = v
        .split(',')
        .filter_map(int)
        .filter(|b| (1..=1024).contains(b))
        .map(|b| format!("{prefix}{b}"))
        .collect();
    (!list.is_empty()).then(|| list.join("+"))
}

fn mcc_mnc(s: &str) -> Option<String> {
    let mcc = kv(s, "mMcc").or_else(|| kv(s, "mMccStr"))?;
    let mnc = kv(s, "mMnc").or_else(|| kv(s, "mMncStr"))?;
    let ok = |x: &str, n: std::ops::RangeInclusive<usize>| {
        n.contains(&x.len()) && x.bytes().all(|c| c.is_ascii_digit())
    };
    (ok(mcc, 3..=3) && ok(mnc, 2..=3)).then(|| format!("{mcc}{mnc}"))
}

fn u(s: &str, key: &str, max: u64) -> Option<u64> {
    kv(s, key)
        .and_then(int)
        .filter(|v| *v >= 0 && (*v as u64) <= max)
        .map(|v| v as u64)
}

/// One `CellIdentityXxx:{...}` (its kind decides the field names).
fn identity(rat: Rat, id: &str, cell: &mut Cell) {
    cell.mcc_mnc = mcc_mnc(id);
    match rat {
        Rat::Nr => {
            cell.cell_id = u(id, "mNci", (1 << 36) - 1);
            cell.tac_lac = u(id, "mTac", 0xFF_FFFF).map(|v| v as u32);
            cell.pci = u(id, "mPci", 1007).map(|v| v as u32);
            cell.arfcn = u(id, "mNrArfcn", 3_279_165).map(|v| v as u32);
            cell.band = bands(id, "n");
        }
        Rat::Lte => {
            cell.cell_id = u(id, "mCi", 0x0FFF_FFFF);
            cell.tac_lac = u(id, "mTac", 0xFFFF).map(|v| v as u32);
            cell.pci = u(id, "mPci", 503).map(|v| v as u32);
            cell.arfcn = u(id, "mEarfcn", 262_143).map(|v| v as u32);
            cell.bandwidth_khz = u(id, "mBandwidth", 100_000)
                .filter(|v| *v > 0)
                .map(|v| v as u32);
            cell.band = bands(id, "B").or_else(|| cell.arfcn.and_then(lte_band));
        }
        Rat::Umts => {
            cell.cell_id = u(id, "mCid", 0x0FFF_FFFF);
            cell.tac_lac = u(id, "mLac", 65_534).map(|v| v as u32);
            cell.pci = u(id, "mPsc", 511).map(|v| v as u32);
            cell.arfcn = u(id, "mUarfcn", 16_383).map(|v| v as u32);
        }
        _ => {
            cell.cell_id = u(id, "mCid", 65_535);
            cell.tac_lac = u(id, "mLac", 65_534).map(|v| v as u32);
            cell.arfcn = u(id, "mArfcn", 1023).map(|v| v as u32);
        }
    }
}

/// `mCellInfo=[CellInfoLte:{...}, CellInfoNr:{...}, ...]`.
fn parse_cells(list: &str) -> Vec<Cell> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = list.get(at..).and_then(|r| r.find("CellInfo")) {
        let start = at + i;
        let rest = &list[start + "CellInfo".len()..];
        let kind: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        let Some(brace) = rest.find('{') else { break };
        let open = start + "CellInfo".len() + brace;
        let Some(body) = balanced(list, open) else {
            break;
        };
        at = open + body.len() + 2;
        let (rat, idk, ssk) = match kind.as_str() {
            "Lte" => (Rat::Lte, "CellIdentityLte", "CellSignalStrengthLte"),
            "Nr" => (Rat::Nr, "CellIdentityNr", "CellSignalStrengthNr"),
            "Wcdma" => (Rat::Umts, "CellIdentityWcdma", "CellSignalStrengthWcdma"),
            "Tdscdma" => (
                Rat::Umts,
                "CellIdentityTdscdma",
                "CellSignalStrengthTdscdma",
            ),
            "Gsm" => (Rat::Gsm, "CellIdentityGsm", "CellSignalStrengthGsm"),
            _ => continue,
        };
        let mut cell = Cell {
            rat,
            registered: kv(body, "mRegistered").is_some_and(|v| v == "YES" || v == "true"),
            ..Cell::default()
        };
        if let Some(j) = body.find(idk)
            && let Some(k) = body[j..].find('{')
            && let Some(id) = balanced(body, j + k)
        {
            identity(rat, id, &mut cell);
        }
        if let Some(t) = find_strength(body, ssk) {
            cell.signal = match rat {
                Rat::Lte => lte_signal(t),
                Rat::Nr => nr_signal(t),
                Rat::Umts => wcdma_signal(t),
                _ => gsm_signal(t),
            };
        }
        out.push(cell);
        if out.len() >= 64 {
            break;
        }
    }
    out
}

fn service(v: &str) -> Option<String> {
    let n = paren_name(v).to_ascii_uppercase();
    let s = match n.as_str() {
        "IN_SERVICE" | "0" => "in service",
        "OUT_OF_SERVICE" | "1" => "out of service",
        "EMERGENCY_ONLY" | "2" => "emergency only",
        "POWER_OFF" | "3" => "power off",
        _ => return None,
    };
    Some(s.into())
}

/// The value of `key=` right after `=`, up to `,`/`}` (a field of the
/// ServiceState itself; bracketed lists are skipped).
fn roaming_word(v: &str) -> Option<bool> {
    match v.trim().to_ascii_uppercase().as_str() {
        "HOME" | "NOT_ROAMING" | "FALSE" | "0" => Some(false),
        "ROAMING" | "DOMESTIC" | "INTERNATIONAL" | "TRUE" | "1" => Some(true),
        _ => None,
    }
}

/// `mServiceState={...}` into `sim`.
fn parse_service_state(ss: &str, sim: &mut Sim) {
    sim.service = kv(ss, "mDataRegState")
        .and_then(service)
        .filter(|s| s == "in service")
        .or_else(|| kv(ss, "mVoiceRegState").and_then(service));
    let alpha = kv(ss, "mOperatorAlphaLong")
        .or_else(|| kv(ss, "mOperatorAlphaShort"))
        .filter(|a| !a.is_empty() && *a != "null");
    sim.operator = alpha.map(|a| clean(a, 64));
    sim.mcc_mnc = kv(ss, "mOperatorNumeric")
        .filter(|n| (5..=6).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit()))
        .map(str::to_owned);
    // the network registrations: PS over WWAN for data, CS for voice
    let mut at = 0;
    while let Some(i) = ss
        .get(at..)
        .and_then(|r| r.find("NetworkRegistrationInfo{"))
    {
        let open = at + i + "NetworkRegistrationInfo".len();
        let Some(nri) = balanced(ss, open) else { break };
        at = open + nri.len() + 2;
        if kv(nri, "transportType").is_some_and(|t| t != "WWAN") {
            continue;
        }
        let rat = kv(nri, "accessNetworkTechnology")
            .map(Rat::from_android)
            .unwrap_or_default();
        let domain = kv(nri, "domain").unwrap_or("");
        let reg = kv(nri, "registrationState").unwrap_or("");
        if domain == "PS" {
            if rat != Rat::Unknown {
                sim.data_rat = rat;
            }
            if let Some(n) = kv(nri, "nrState").filter(|n| !n.starts_with('*') && *n != "NONE") {
                sim.nr_state = Some(clean(n, 32));
            }
            if let Some(r) =
                roaming_word(reg).or_else(|| kv(nri, "roamingType").and_then(roaming_word))
            {
                sim.roaming = Some(r);
            }
        } else if domain == "CS" {
            if rat != Rat::Unknown {
                sim.voice_rat = rat;
            }
            if sim.roaming.is_none()
                && let Some(r) = roaming_word(reg)
            {
                sim.roaming = Some(r);
            }
        }
    }
    if sim.data_rat == Rat::Unknown {
        sim.data_rat = kv(ss, "getRilDataRadioTechnology")
            .map(|v| Rat::from_android(paren_name(v)))
            .unwrap_or_default();
    }
    if sim.voice_rat == Rat::Unknown {
        sim.voice_rat = kv(ss, "getRilVoiceRadioTechnology")
            .map(|v| Rat::from_android(paren_name(v)))
            .unwrap_or_default();
    }
    if sim.roaming.is_none() {
        sim.roaming = kv(ss, "mDataRoamingType")
            .or_else(|| kv(ss, "mVoiceRoamingType"))
            .and_then(roaming_word);
    }
    if sim.data_rat == Rat::Lte && kv(ss, "isUsingCarrierAggregation").is_some_and(|v| v == "true")
    {
        sim.data_rat = Rat::LteCa;
    }
    if sim.nr_state.is_none()
        && let Some(n) = kv(ss, "nrState").or_else(|| kv(ss, "mNrState"))
        && !n.starts_with('*')
        && n != "NONE"
    {
        sim.nr_state = Some(clean(n, 32));
    }
    if matches!(sim.data_rat, Rat::Lte | Rat::LteCa) && sim.nr_state.as_deref() == Some("CONNECTED")
    {
        sim.data_rat = Rat::NrNsa;
    }
}

/// A value for the window: printable, at most `max` characters.
fn clean(s: &str, max: usize) -> String {
    let t: String = s
        .chars()
        .filter(|c| !c.is_control() && !buddy_adb::text::is_hidden(*c))
        .take(max)
        .collect();
    t.trim().to_owned()
}

/// A field of the phone block: `name=` at a line's start, its value to
/// the end of the line (a `{` or `[` to its partner).
fn field<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    let mut at = 0;
    while let Some(i) = block.get(at..)?.find(name) {
        let start = at + i;
        at = start + name.len();
        let line_start = block[..start].rfind('\n').map_or(0, |n| n + 1);
        if !block[line_start..start].trim().is_empty() {
            continue;
        }
        let v = &block[at..];
        let Some(v) = v.strip_prefix('=') else {
            continue;
        };
        let off = block.len() - v.len();
        let first = v.find(['{', '[', '\n']).unwrap_or(v.len());
        return match v.as_bytes().get(first) {
            Some(b'{') | Some(b'[') if v[..first].bytes().all(|c| c != b'\n') => {
                balanced(block, off + first)
            }
            _ => Some(v[..first].trim()),
        };
    }
    None
}

/// `dumpsys telephony.registry`: the SIMs (one per phone id: service
/// state, signal) and the cells all phones see.
pub fn parse_registry(text: &str) -> (Vec<Sim>, Vec<Cell>) {
    let mut cut = text.len().min(MAX_DUMP);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let text = &text[..cut];
    let mut sims = Vec::new();
    let mut cells = Vec::new();
    let mut starts: Vec<(usize, u32)> = Vec::new();
    let mut at = 0;
    while let Some(i) = text[at..].find("Phone Id=") {
        let s = at + i;
        at = s + "Phone Id=".len();
        if let Some(id) = int(&text[at..]).filter(|v| (0..16).contains(v)) {
            starts.push((s, id as u32));
        }
    }
    if starts.is_empty() {
        starts.push((0, 0));
    }
    for (n, (s, id)) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(text.len(), |x| x.0);
        let block = &text[*s..end];
        if sims.iter().any(|x: &Sim| x.slot == *id) {
            continue;
        }
        let mut sim = Sim {
            slot: *id,
            ..Sim::default()
        };
        let mut any = false;
        if let Some(ss) = field(block, "mServiceState") {
            parse_service_state(ss, &mut sim);
            any = true;
        }
        if let Some(sig) = field(block, "mSignalStrength") {
            sim.signal = parse_signal(sig);
            any = true;
        }
        if let Some(d) =
            field(block, "mTelephonyDisplayInfo").or_else(|| field(block, "mDisplayInfo"))
            && let Some(o) = kv(d, "overrideNetwork")
        {
            let r = Rat::from_android(o);
            if r == Rat::NrNsa && matches!(sim.data_rat, Rat::Lte | Rat::LteCa) {
                sim.data_rat = Rat::NrNsa;
            } else if r == Rat::LteCa && sim.data_rat == Rat::Lte {
                sim.data_rat = Rat::LteCa;
            }
        }
        if let Some(list) = field(block, "mCellInfo") {
            for c in parse_cells(list) {
                if !cells.contains(&c) && cells.len() < 64 {
                    cells.push(c);
                }
            }
        }
        if any {
            sims.push(sim);
        }
    }
    (sims, cells)
}

/// `getprop gsm.*`: comma lists, one entry per slot. The baseband comes
/// separately ([`baseband`]).
pub fn parse_props(props: &[(String, String)]) -> Vec<Sim> {
    let get = |k: &str| -> Vec<String> {
        props
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.split(',').map(|x| x.trim().to_owned()).collect())
            .unwrap_or_default()
    };
    let types = get("gsm.network.type");
    let alpha = get("gsm.operator.alpha");
    let numeric = get("gsm.operator.numeric");
    let roaming = get("gsm.operator.isroaming");
    let state = get("gsm.sim.state");
    let slots = [&types, &alpha, &numeric, &roaming, &state]
        .iter()
        .map(|v| v.len())
        .max()
        .unwrap_or(0)
        .min(8);
    let at = |v: &Vec<String>, i: usize| v.get(i).filter(|s| !s.is_empty()).cloned();
    let mut out = Vec::new();
    for i in 0..slots {
        let sim = Sim {
            slot: i as u32,
            operator: at(&alpha, i).map(|a| clean(&a, 64)),
            mcc_mnc: at(&numeric, i)
                .filter(|n| (5..=6).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit())),
            data_rat: at(&types, i)
                .map(|t| Rat::from_android(&t))
                .unwrap_or_default(),
            roaming: at(&roaming, i).and_then(|r| roaming_word(&r)),
            sim_state: at(&state, i).map(|s| clean(&s, 32)),
            ..Sim::default()
        };
        if sim
            != (Sim {
                slot: i as u32,
                ..Sim::default()
            })
        {
            out.push(sim);
        }
    }
    out
}

/// `gsm.version.baseband` (the same build repeated per slot: said once).
pub fn baseband(props: &[(String, String)]) -> Option<String> {
    let v = props
        .iter()
        .find(|(n, _)| n == "gsm.version.baseband")?
        .1
        .trim();
    let mut parts: Vec<&str> = v
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    parts.dedup();
    (!parts.is_empty()).then(|| clean(&parts.join(", "), 200))
}

/// The keys read with getprop.
pub const PROPS: &[&str] = &[
    "gsm.network.type",
    "gsm.operator.alpha",
    "gsm.operator.numeric",
    "gsm.operator.isroaming",
    "gsm.sim.state",
    "gsm.version.baseband",
];

/// `base` with `extra`'s values where `base` has none (per slot).
fn fill(base: &mut Vec<Sim>, extra: Vec<Sim>) {
    for e in extra {
        match base.iter_mut().find(|s| s.slot == e.slot) {
            Some(s) => {
                s.operator = s.operator.take().or(e.operator);
                s.mcc_mnc = s.mcc_mnc.take().or(e.mcc_mnc);
                if s.data_rat == Rat::Unknown {
                    s.data_rat = e.data_rat;
                }
                if s.voice_rat == Rat::Unknown {
                    s.voice_rat = e.voice_rat;
                }
                s.roaming = s.roaming.or(e.roaming);
                s.sim_state = s.sim_state.take().or(e.sim_state);
                s.service = s.service.take().or(e.service);
                s.nr_state = s.nr_state.take().or(e.nr_state);
                let mut sig = e.signal;
                sig.overlay(&s.signal);
                s.signal = sig;
            }
            None => base.push(e),
        }
    }
    base.sort_by_key(|s| s.slot);
}

/// Reads the phone (on a worker): the registry, then the properties; a
/// source that fails is a note, an error only when none answered.
pub fn read(dev: &Device) -> Result<ModemInfo, String> {
    let mut info = ModemInfo::default();
    let cmd = Cmd::new("dumpsys").lit("telephony.registry");
    let ctl = Ctl::timeout(Duration::from_secs(15));
    match shell::run(
        &dev.adb,
        &dev.t,
        &dev.features,
        cmd.bytes(),
        &ctl,
        2 * MAX_DUMP,
    ) {
        Ok(o) if o.status == 0 => {
            let text = String::from_utf8_lossy(&o.stdout);
            let (sims, cells) = parse_registry(&text);
            info.sims = sims;
            info.cells = cells;
            info.sources.push("dumpsys telephony.registry".into());
        }
        Ok(o) => info.notes.push(format!(
            "dumpsys telephony.registry: exit status {}",
            o.status
        )),
        Err(e) => info.notes.push(format!("dumpsys telephony.registry: {e}")),
    }
    match info::props(dev, PROPS) {
        Ok(p) => {
            info.baseband = baseband(&p);
            fill(&mut info.sims, parse_props(&p));
            info.sources.push("getprop gsm.*".into());
        }
        Err(e) => info.notes.push(format!("getprop: {e}")),
    }
    if info.sources.is_empty() {
        return Err(info.notes.join("; "));
    }
    Ok(info)
}

fn jint(v: &Value, key: &str, lo: i32, hi: i32) -> Option<i32> {
    range(v.get(key).and_then(Value::as_i64), lo, hi)
}

fn jstr(v: &Value, key: &str, max: usize) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| clean(s, max))
}

/// The companion's `telephony.info` answer as SIMs.
pub fn from_companion(v: &Value) -> Vec<Sim> {
    let Some(list) = v.get("subscriptions").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<Sim> = Vec::new();
    for s in list.iter().take(8) {
        let Some(slot) = s
            .get("slot_index")
            .and_then(Value::as_i64)
            .filter(|x| (0..16).contains(x))
        else {
            continue;
        };
        let rat = |k: &str| {
            s.get(k)
                .and_then(Value::as_str)
                .map(Rat::from_android)
                .unwrap_or_default()
        };
        let mut data_rat = rat("data_network_type");
        let over = s
            .get("override_network_type")
            .and_then(Value::as_str)
            .map(Rat::from_android);
        if over == Some(Rat::NrNsa) && matches!(data_rat, Rat::Lte | Rat::LteCa) {
            data_rat = Rat::NrNsa;
        }
        let mut signal = Signal::default();
        if let Some(sig) = s.get("signal").filter(|x| x.is_object()) {
            signal.level = sig
                .get("level")
                .and_then(Value::as_u64)
                .filter(|l| *l <= 4)
                .map(|l| l as u8);
            if let Some(l) = sig.get("lte").filter(|x| x.is_object()) {
                signal.rsrp = jint(l, "rsrp", -156, -31);
                signal.rsrq = jint(l, "rsrq", -43, 20);
                signal.sinr = jint(l, "rssnr", -23, 40);
                signal.rssi = jint(l, "rssi", -140, -25);
            }
            if let Some(n) = sig.get("nr").filter(|x| x.is_object()) {
                signal.nr_ss_rsrp = jint(n, "ss_rsrp", -156, -31);
                signal.nr_ss_rsrq = jint(n, "ss_rsrq", -43, 20);
                signal.nr_ss_sinr = jint(n, "ss_sinr", -23, 40);
            }
            if let Some(g) = sig.get("gsm").filter(|x| x.is_object())
                && signal.rssi.is_none()
            {
                signal.rssi = jint(g, "rssi", -113, -51);
            }
            if let Some(w) = sig.get("wcdma").filter(|x| x.is_object()) {
                signal.rscp = jint(w, "rscp", -120, -24);
                signal.ecno = jint(w, "ecno", -24, 1);
            }
        }
        let sim = Sim {
            slot: slot as u32,
            operator: jstr(s, "operator_name", 64),
            mcc_mnc: jstr(s, "operator_numeric", 6)
                .filter(|n| (5..=6).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit())),
            data_rat,
            voice_rat: rat("voice_network_type"),
            roaming: s.get("roaming").and_then(Value::as_bool),
            sim_state: jstr(s, "sim_state", 32),
            service: None,
            nr_state: None,
            signal,
        };
        if !out.iter().any(|x| x.slot == sim.slot) {
            out.push(sim);
        }
    }
    out
}

/// The companion's SIMs into `info`: its values win where it has one.
pub fn merge(info: &mut ModemInfo, sims: Vec<Sim>) {
    if !sims.is_empty() && !info.sources.iter().any(|s| s == "companion") {
        info.sources.push("companion".into());
    }
    for c in sims {
        match info.sims.iter_mut().find(|s| s.slot == c.slot) {
            Some(s) => {
                if c.operator.is_some() {
                    s.operator = c.operator;
                }
                if c.mcc_mnc.is_some() {
                    s.mcc_mnc = c.mcc_mnc;
                }
                if c.data_rat != Rat::Unknown {
                    // (the registry knows NSA and CA where the companion
                    // only says LTE)
                    let finer =
                        matches!(s.data_rat, Rat::NrNsa | Rat::LteCa) && c.data_rat == Rat::Lte;
                    if !finer {
                        s.data_rat = c.data_rat;
                    }
                }
                if c.voice_rat != Rat::Unknown {
                    s.voice_rat = c.voice_rat;
                }
                if c.roaming.is_some() {
                    s.roaming = c.roaming;
                }
                if c.sim_state.is_some() {
                    s.sim_state = c.sim_state;
                }
                s.signal.overlay(&c.signal);
            }
            None => info.sims.push(c),
        }
    }
    info.sims.sort_by_key(|s| s.slot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Android 14 on a Pixel 7 (LTE with an NR NSA leg), as AOSP's
    /// toStrings write it; cell identities as a debug build shows them.
    const A14: &str = "last known state:
  Phone Id=0
  mCallState=0
  mRingingCallState=0
  mForegroundCallState=0
  mServiceState={mVoiceRegState=0(IN_SERVICE), mDataRegState=0(IN_SERVICE), mChannelNumber=1300, duplexMode()=1, mCellBandwidths=[20000], mOperatorAlphaLong=Vodafone DE, mOperatorAlphaShort=Vodafone, isManualNetworkSelection=false(automatic), getRilVoiceRadioTechnology=14(LTE), getRilDataRadioTechnology=14(LTE), mCssIndicator=unsupported, mCdmaRoamingIndicator=-1, mCdmaDefaultRoamingIndicator=-1, VoiceRegState=0(IN_SERVICE), DataRegState=0(IN_SERVICE), mIsEmergencyOnly=false, isUsingCarrierAggregation=false, mArfcnRsrpBoost=0, mNetworkRegistrationInfos=[NetworkRegistrationInfo{ domain=CS transportType=WWAN registrationState=HOME roamingType=NOT_ROAMING accessNetworkTechnology=LTE rejectCause=0 emergencyEnabled=false availableServices=[VOICE, SMS, VIDEO] cellIdentity=CellIdentityLte:{ mCi=*** mPci=*** mTac=*** mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=262 mMnc=02 mAlphaLong=Vodafone DE mAlphaShort=Vodafone mAdditionalPlmns={} mCsgInfo=null} voiceSpecificInfo=VoiceSpecificRegistrationInfo { mCssSupported=false mRoamingIndicator=0 mSystemIsInPrl=0 mDefaultRoamingIndicator=0} dataSpecificInfo=null nrState=**** rRplmn=26202 isUsingCarrierAggregation=false}, NetworkRegistrationInfo{ domain=PS transportType=WWAN registrationState=HOME roamingType=NOT_ROAMING accessNetworkTechnology=LTE rejectCause=0 emergencyEnabled=false availableServices=[DATA] cellIdentity=CellIdentityLte:{ mCi=*** mPci=*** mTac=*** mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=262 mMnc=02 mAlphaLong=Vodafone DE mAlphaShort=Vodafone mAdditionalPlmns={} mCsgInfo=null} voiceSpecificInfo=null dataSpecificInfo=android.telephony.DataSpecificRegistrationInfo :{ maxDataCalls = 16 isDcNrRestricted = false isNrAvailable = true isEnDcAvailable = true mLteVopsSupportInfo = LteVopsSupportInfo :  mVopsSupport = 2 mEmcBearerSupport = 3 mIsUsingCarrierAggregation = false } nrState=CONNECTED rRplmn=26202 isUsingCarrierAggregation=false}, NetworkRegistrationInfo{ domain=PS transportType=WLAN registrationState=NOT_REG_OR_SEARCHING roamingType=NOT_ROAMING accessNetworkTechnology=UNKNOWN rejectCause=0 emergencyEnabled=false availableServices=[] cellIdentity=null voiceSpecificInfo=null dataSpecificInfo=null nrState=**** rRplmn= isUsingCarrierAggregation=false}], mNrFrequencyRange=1, mOperatorAlphaLongRaw=Vodafone DE, mOperatorAlphaShortRaw=Vodafone, mIsDataRoamingFromRegistration=false, mIsIwlanPreferred=false}
  mSignalStrength=SignalStrength:{mCdma=CellSignalStrengthCdma: cdmaDbm=2147483647 cdmaEcio=2147483647 evdoDbm=2147483647 evdoEcio=2147483647 evdoSnr=2147483647 level=0,mGsm=CellSignalStrengthGsm: rssi=2147483647 ber=2147483647 mTa=2147483647 mLevel=0,mWcdma=CellSignalStrengthWcdma: ss=2147483647 ber=2147483647 rscp=2147483647 ecno=2147483647 level=0,mTdscdma=CellSignalStrengthTdscdma: rssi=2147483647 ber=2147483647 rscp=2147483647 level=0,mLte=CellSignalStrengthLte: rssi=-65 rsrp=-96 rsrq=-11 rssnr=14 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0,mNr=CellSignalStrengthNr:{ csiRsrp = 2147483647 csiRsrq = 2147483647 csiCqiTableIndex = 2147483647 csiCqiReport = [] ssRsrp = -92 ssRsrq = -11 ssSinr = 17 level = 4 parametersUseForLevel = 0 timingAdvance = 2147483647 },primary=CellSignalStrengthLte,voice RAT=13,data RAT=13}
  mMessageWaiting=false
  mCallForwarding=false
  mDataActivity=0
  mDataConnectionState=2
  mCellIdentity=CellIdentityLte:{ mCi=*** mPci=*** mTac=*** mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=262 mMnc=02 mAlphaLong=Vodafone DE mAlphaShort=Vodafone mAdditionalPlmns={} mCsgInfo=null}
  mCellInfo=[CellInfoLte:{mRegistered=YES mTimeStamp=1234567890ns mCellConnectionStatus=1 CellIdentityLte:{ mCi=26893313 mPci=287 mTac=48003 mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=262 mMnc=02 mAlphaLong=Vodafone DE mAlphaShort=Vodafone mAdditionalPlmns={} mCsgInfo=null} CellSignalStrengthLte: rssi=-65 rsrp=-96 rsrq=-11 rssnr=14 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0 android.telephony.CellConfigLte :{ isEndcAvailable = true }}, CellInfoLte:{mRegistered=NO mTimeStamp=1234567890ns mCellConnectionStatus=0 CellIdentityLte:{ mCi=2147483647 mPci=101 mTac=2147483647 mEarfcn=6300 mBands=[] mBandwidth=2147483647 mMcc=null mMnc=null mAlphaLong= mAlphaShort= mAdditionalPlmns={} mCsgInfo=null} CellSignalStrengthLte: rssi=2147483647 rsrp=-110 rsrq=-14 rssnr=2147483647 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=1 parametersUseForLevel=0 android.telephony.CellConfigLte :{ isEndcAvailable = false }}, CellInfoNr:{ mRegistered = NO mTimeStamp = 1234567890ns mCellConnectionStatus = 2 CellIdentityNr:{ mPci = 417 mTac = 2147483647 mNrArfcn = 636666 mBands = [78] mMcc = null mMnc = null mNci = 9223372036854775807 mAlphaLong =  mAlphaShort =  mAdditionalPlmns = {} } CellSignalStrengthNr:{ csiRsrp = 2147483647 csiRsrq = 2147483647 csiCqiTableIndex = 2147483647 csiCqiReport = [] ssRsrp = -92 ssRsrq = -11 ssSinr = 17 level = 4 parametersUseForLevel = 0 timingAdvance = 2147483647 } }]
  mTelephonyDisplayInfo=TelephonyDisplayInfo {network=LTE, overrideNetwork=NR_NSA, isRoaming=false}
  mDataConnectionNetworkType=13
  Phone Id=1
  mCallState=0
  mServiceState={mVoiceRegState=1(OUT_OF_SERVICE), mDataRegState=1(OUT_OF_SERVICE), mChannelNumber=-1, duplexMode()=0, mCellBandwidths=[], mOperatorAlphaLong=null, mOperatorAlphaShort=null, isManualNetworkSelection=false(automatic), getRilVoiceRadioTechnology=0(Unknown), getRilDataRadioTechnology=0(Unknown), mNetworkRegistrationInfos=[], mNrFrequencyRange=0, mIsIwlanPreferred=false}
  mSignalStrength=SignalStrength:{mCdma=CellSignalStrengthCdma: cdmaDbm=2147483647 cdmaEcio=2147483647 evdoDbm=2147483647 evdoEcio=2147483647 evdoSnr=2147483647 level=0,mGsm=CellSignalStrengthGsm: rssi=2147483647 ber=2147483647 mTa=2147483647 mLevel=0,mWcdma=CellSignalStrengthWcdma: ss=2147483647 ber=2147483647 rscp=2147483647 ecno=2147483647 level=0,mTdscdma=CellSignalStrengthTdscdma: rssi=2147483647 ber=2147483647 rscp=2147483647 level=0,mLte=CellSignalStrengthLte: rssi=2147483647 rsrp=2147483647 rsrq=2147483647 rssnr=2147483647 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=0 parametersUseForLevel=0,mNr=CellSignalStrengthNr:{ csiRsrp = 2147483647 csiRsrq = 2147483647 csiCqiTableIndex = 2147483647 csiCqiReport = [] ssRsrp = 2147483647 ssRsrq = 2147483647 ssSinr = 2147483647 level = 0 parametersUseForLevel = 0 timingAdvance = 2147483647 },primary=CellSignalStrengthCdma,voice RAT=0,data RAT=0}
  mCellInfo=[]
  mTelephonyDisplayInfo=TelephonyDisplayInfo {network=UNKNOWN, overrideNetwork=NONE, isRoaming=false}
";

    /// Android 10/11: roaming in the ServiceState's roaming types, WCDMA
    /// and GSM cells.
    const A11: &str = "Phone Id=0
  mServiceState={mVoiceRegState=0(IN_SERVICE), mDataRegState=0(IN_SERVICE), mVoiceRoamingType=international, mDataRoamingType=international, mVoiceOperatorAlphaLong=Orange F, mOperatorAlphaLong=Orange F, mOperatorNumeric=20801, getRilVoiceRadioTechnology=3(UMTS), getRilDataRadioTechnology=11(HSPAP), mNetworkRegistrationInfos=[]}
  mSignalStrength=SignalStrength:{mCdma=CellSignalStrengthCdma: cdmaDbm=2147483647 level=0,mGsm=CellSignalStrengthGsm: rssi=2147483647 ber=99 mTa=2147483647 mLevel=0,mWcdma=CellSignalStrengthWcdma: ss=-85 ber=99 rscp=-95 ecno=-8 level=3,mTdscdma=CellSignalStrengthTdscdma: rssi=2147483647 level=0,mLte=CellSignalStrengthLte: rssi=2147483647 rsrp=2147483647 rsrq=2147483647 rssnr=2147483647 level=0,mNr=CellSignalStrengthNr:{ csiRsrp = 2147483647 ssRsrp = 2147483647 ssRsrq = 2147483647 ssSinr = 2147483647 level = 0 }}
  mCellInfo=[CellInfoWcdma:{mRegistered=YES mTimeStamp=1ns mCellConnectionStatus=1 CellIdentityWcdma:{ mLac=12011 mCid=5503013 mPsc=211 mUarfcn=10638 mMcc=208 mMnc=01 mAlphaLong=Orange F mAlphaShort=Orange} CellSignalStrengthWcdma: ss=-85 ber=99 rscp=-95 ecno=-8 level=3}, CellInfoGsm:{mRegistered=NO mTimeStamp=1ns mCellConnectionStatus=0 CellIdentityGsm:{ mLac=12011 mCid=31041 mArfcn=62 mBsic=0x2a mMcc=208 mMnc=01 mAlphaLong= mAlphaShort=} CellSignalStrengthGsm: rssi=-79 ber=99 mTa=2147483647 mLevel=3}]
";

    #[test]
    fn android_14_lte_with_an_nr_leg() {
        let (sims, cells) = parse_registry(A14);
        assert_eq!(sims.len(), 2);
        let s = &sims[0];
        assert_eq!(s.slot, 0);
        assert_eq!(s.operator.as_deref(), Some("Vodafone DE"));
        assert_eq!(s.data_rat, Rat::NrNsa);
        assert_eq!(s.voice_rat, Rat::Lte);
        assert_eq!(s.roaming, Some(false));
        assert_eq!(s.service.as_deref(), Some("in service"));
        assert_eq!(s.nr_state.as_deref(), Some("CONNECTED"));
        assert_eq!(s.signal.rsrp, Some(-96));
        assert_eq!(s.signal.rsrq, Some(-11));
        assert_eq!(s.signal.sinr, Some(14));
        assert_eq!(s.signal.rssi, Some(-65));
        assert_eq!(s.signal.nr_ss_rsrp, Some(-92));
        assert_eq!(s.signal.nr_ss_sinr, Some(17));
        assert_eq!(s.signal.level, Some(4));
        // (the GSM and WCDMA placeholders are no values)
        assert_eq!(s.signal.rscp, None);
        let o = &sims[1];
        assert_eq!(o.slot, 1);
        assert_eq!(o.service.as_deref(), Some("out of service"));
        assert_eq!(o.operator, None);
        assert_eq!(o.data_rat, Rat::Unknown);
        assert!(o.signal.is_empty());

        assert_eq!(cells.len(), 3);
        let c = &cells[0];
        assert!(c.registered);
        assert_eq!(c.rat, Rat::Lte);
        assert_eq!(c.cell_id, Some(26_893_313));
        assert_eq!(c.tac_lac, Some(48_003));
        assert_eq!(c.pci, Some(287));
        assert_eq!(c.arfcn, Some(1300));
        assert_eq!(c.band.as_deref(), Some("B3"));
        assert_eq!(c.bandwidth_khz, Some(20_000));
        assert_eq!(c.mcc_mnc.as_deref(), Some("26202"));
        assert_eq!(c.signal.rsrp, Some(-96));
        let n = &cells[1];
        assert!(!n.registered);
        assert_eq!(n.cell_id, None);
        assert_eq!(n.pci, Some(101));
        assert_eq!(n.band.as_deref(), Some("B20"));
        assert_eq!(n.signal.rsrp, Some(-110));
        assert_eq!(n.signal.sinr, None);
        let nr = &cells[2];
        assert_eq!(nr.rat, Rat::Nr);
        assert_eq!(nr.pci, Some(417));
        assert_eq!(nr.arfcn, Some(636_666));
        assert_eq!(nr.band.as_deref(), Some("n78"));
        assert_eq!(nr.cell_id, None);
        assert_eq!(nr.signal.nr_ss_rsrp, Some(-92));
    }

    #[test]
    fn android_11_umts_roaming() {
        let (sims, cells) = parse_registry(A11);
        let s = &sims[0];
        assert_eq!(s.operator.as_deref(), Some("Orange F"));
        assert_eq!(s.mcc_mnc.as_deref(), Some("20801"));
        assert_eq!(s.data_rat, Rat::Hspa);
        assert_eq!(s.voice_rat, Rat::Umts);
        assert_eq!(s.roaming, Some(true));
        assert_eq!(s.signal.rscp, Some(-95));
        assert_eq!(s.signal.ecno, Some(-8));
        assert_eq!(s.signal.level, Some(3));
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].rat, Rat::Umts);
        assert_eq!(cells[0].cell_id, Some(5_503_013));
        assert_eq!(cells[0].tac_lac, Some(12_011));
        assert_eq!(cells[0].pci, Some(211));
        assert_eq!(cells[0].arfcn, Some(10_638));
        assert_eq!(cells[1].rat, Rat::Gsm);
        assert_eq!(cells[1].cell_id, Some(31_041));
        assert_eq!(cells[1].arfcn, Some(62));
        assert_eq!(cells[1].signal.rssi, Some(-79));
        assert_eq!(cells[1].mcc_mnc.as_deref(), Some("20801"));
    }

    #[test]
    fn carrier_aggregation_and_display_info() {
        let t = "Phone Id=0\n  mServiceState={mDataRegState=0(IN_SERVICE), getRilDataRadioTechnology=14(LTE), isUsingCarrierAggregation=true}\n  mTelephonyDisplayInfo=TelephonyDisplayInfo {network=LTE, overrideNetwork=LTE_CA, isRoaming=false}\n";
        let (sims, _) = parse_registry(t);
        assert_eq!(sims[0].data_rat, Rat::LteCa);
        let t = "Phone Id=0\n  mServiceState={mDataRegState=0(IN_SERVICE), getRilDataRadioTechnology=14(LTE)}\n  mTelephonyDisplayInfo=TelephonyDisplayInfo {network=LTE, overrideNetwork=NR_NSA, isRoaming=false}\n";
        assert_eq!(parse_registry(t).0[0].data_rat, Rat::NrNsa);
        let t = "Phone Id=0\n  mServiceState={mDataRegState=0(IN_SERVICE), mNetworkRegistrationInfos=[NetworkRegistrationInfo{ domain=PS transportType=WWAN registrationState=ROAMING roamingType=INTERNATIONAL accessNetworkTechnology=NR nrState=NONE}]}\n";
        let s = &parse_registry(t).0[0];
        assert_eq!(s.data_rat, Rat::Nr);
        assert_eq!(s.roaming, Some(true));
        assert_eq!(s.nr_state, None);
    }

    #[test]
    fn hostile_text_never_panics() {
        let mut seeds = vec![
            String::new(),
            "Phone Id=".into(),
            "Phone Id=99999999999999999999".into(),
            "mServiceState={".into(),
            "mServiceState={mOperatorAlphaLong=".into(),
            "mSignalStrength=SignalStrength:{mLte=CellSignalStrengthLte".into(),
            "mCellInfo=[CellInfoLte:{CellIdentityLte:{ mCi=".into(),
            "mCellInfo=[CellInfoNr:{ CellIdentityNr:{ mBands = [99999999999999999999999] } }]"
                .into(),
            "mCellInfo=[CellInfo".into(),
            "mCellInfo=[CellInfoLte".into(),
            "primary=CellSignalStrengthLte".into(),
            "äöü mServiceState={mOperatorAlphaLong=ü\u{202e}x}".into(),
        ];
        // every prefix of the real dumps
        for t in [A14, A11] {
            let mut i = 0;
            while i < t.len() {
                if t.is_char_boundary(i) {
                    seeds.push(t[..i].to_owned());
                }
                i += 97;
            }
        }
        // unbalanced brackets and deep nesting
        seeds.push(format!(
            "Phone Id=0\nmServiceState={}",
            "{[(".repeat(10_000)
        ));
        seeds.push(format!(
            "Phone Id=0\nmCellInfo=[{}]",
            "CellInfoLte:{".repeat(5000)
        ));
        for s in &seeds {
            let _ = parse_registry(s);
        }
        // bidi controls are left out of names
        let (sims, _) = parse_registry(
            "Phone Id=0\n  mServiceState={mOperatorAlphaLong=Evil\u{202e}Net, mDataRegState=0(IN_SERVICE)}\n",
        );
        assert_eq!(sims[0].operator.as_deref(), Some("EvilNet"));
    }

    #[test]
    fn a_huge_dump_is_cut() {
        let big = format!(
            "Phone Id=0\n  mServiceState={{mOperatorAlphaLong=X, mDataRegState=0(IN_SERVICE)}}\n{}",
            "x".repeat(MAX_DUMP + 10)
        );
        let (sims, _) = parse_registry(&big);
        assert_eq!(sims[0].operator.as_deref(), Some("X"));
    }

    #[test]
    fn properties_per_slot() {
        let p: Vec<(String, String)> = [
            ("gsm.network.type", "LTE,Unknown"),
            ("gsm.operator.alpha", "Telekom.de,"),
            ("gsm.operator.numeric", "26201,"),
            ("gsm.operator.isroaming", "false,false"),
            ("gsm.sim.state", "LOADED,ABSENT"),
            (
                "gsm.version.baseband",
                "g5300q-241205-250127-B-12973597,g5300q-241205-250127-B-12973597",
            ),
        ]
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect();
        let sims = parse_props(&p);
        assert_eq!(sims.len(), 2);
        assert_eq!(sims[0].operator.as_deref(), Some("Telekom.de"));
        assert_eq!(sims[0].mcc_mnc.as_deref(), Some("26201"));
        assert_eq!(sims[0].data_rat, Rat::Lte);
        assert_eq!(sims[0].roaming, Some(false));
        assert_eq!(sims[0].sim_state.as_deref(), Some("LOADED"));
        assert_eq!(sims[1].sim_state.as_deref(), Some("ABSENT"));
        assert_eq!(sims[1].operator, None);
        assert_eq!(
            baseband(&p).as_deref(),
            Some("g5300q-241205-250127-B-12973597")
        );
        // the registry's values stay, the properties fill the gaps
        let (mut reg, _) = parse_registry(A14);
        fill(&mut reg, sims);
        assert_eq!(reg[0].operator.as_deref(), Some("Vodafone DE"));
        assert_eq!(reg[0].mcc_mnc.as_deref(), Some("26201"));
        assert_eq!(reg[0].sim_state.as_deref(), Some("LOADED"));
        assert_eq!(reg[1].sim_state.as_deref(), Some("ABSENT"));
    }

    #[test]
    fn the_companions_answer() {
        let v = json!({"subscriptions": [
            {"sub_id": 1, "slot_index": 0, "operator_name": "Telekom.de",
             "operator_numeric": "26201", "sim_state": "ready", "roaming": false,
             "data_network_type": "lte", "voice_network_type": "lte",
             "override_network_type": null,
             "signal": {"level": 3,
                 "lte": {"rsrp": -97, "rsrq": -12, "rssnr": 13, "rssi": 2147483647i64},
                 "nr": {"ss_rsrp": -90, "ss_rsrq": -10, "ss_sinr": 18,
                        "csi_rsrp": null, "csi_rsrq": null, "csi_sinr": null},
                 "gsm": null, "wcdma": null}},
            {"sub_id": 2, "slot_index": 1, "operator_name": null, "operator_numeric": "12",
             "sim_state": "absent", "roaming": false, "data_network_type": "unknown",
             "voice_network_type": "unknown", "override_network_type": null, "signal": null},
            {"sub_id": 3, "slot_index": -1},
            "garbage"],
            "cells": null, "cells_reason": "no_location_permission"});
        let sims = from_companion(&v);
        assert_eq!(sims.len(), 2);
        assert_eq!(sims[0].signal.rsrp, Some(-97));
        assert_eq!(sims[0].signal.rssi, None);
        assert_eq!(sims[0].signal.nr_ss_sinr, Some(18));
        assert_eq!(sims[0].signal.level, Some(3));
        assert_eq!(sims[1].mcc_mnc, None);
        assert!(sims[1].signal.is_empty());
        assert!(from_companion(&json!({})).is_empty());
        assert!(from_companion(&json!({"subscriptions": 5})).is_empty());

        let (reg, cells) = parse_registry(A14);
        let mut info = ModemInfo {
            sims: reg,
            cells,
            ..ModemInfo::default()
        };
        merge(&mut info, sims);
        let s = &info.sims[0];
        // the companion's values win, the registry keeps what it alone has
        assert_eq!(s.operator.as_deref(), Some("Telekom.de"));
        assert_eq!(s.signal.rsrp, Some(-97));
        assert_eq!(s.signal.rssi, Some(-65));
        assert_eq!(s.data_rat, Rat::NrNsa);
        assert_eq!(s.sim_state.as_deref(), Some("ready"));
        assert_eq!(info.sims[1].sim_state.as_deref(), Some("absent"));
        assert!(info.sources.contains(&"companion".to_owned()));
    }

    /// The companion's own fixture for revision 5 (axross-android-companion,
    /// protocol/fixtures/sessions/telephony.json, as merged into its 0.3.0
    /// work at d6ab8f3), byte for byte, and every value docs/PROTOCOL.md
    /// section 7 names for the network types and the SIM state.
    #[test]
    fn the_companions_fixture_and_its_vocabulary() {
        let v: Value = serde_json::from_str(
            r#"{"subscriptions": [
              {"sub_id": 1, "slot_index": 0, "operator_name": "Telekom.de",
               "operator_numeric": "26201", "sim_state": "ready", "roaming": false,
               "data_network_type": "lte", "voice_network_type": "lte",
               "override_network_type": null,
               "signal": {"level": 3,
                          "lte": {"rsrp": -96, "rsrq": -11, "rssnr": 14, "rssi": -65},
                          "nr": {"ss_rsrp": -92, "ss_rsrq": -11, "ss_sinr": 17,
                                 "csi_rsrp": null, "csi_rsrq": null, "csi_sinr": null},
                          "gsm": null, "wcdma": null}},
              {"sub_id": 2, "slot_index": 1, "operator_name": null,
               "operator_numeric": null, "sim_state": "absent", "roaming": false,
               "data_network_type": "unknown", "voice_network_type": "unknown",
               "override_network_type": null, "signal": null}],
             "cells": null, "cells_reason": "no_location_permission"}"#,
        )
        .unwrap();
        let sims = from_companion(&v);
        assert_eq!(sims.len(), 2);
        let s = &sims[0];
        assert_eq!((s.slot, s.operator.as_deref()), (0, Some("Telekom.de")));
        assert_eq!(s.mcc_mnc.as_deref(), Some("26201"));
        assert_eq!((s.data_rat, s.voice_rat), (Rat::Lte, Rat::Lte));
        assert_eq!(s.roaming, Some(false));
        assert_eq!(s.sim_state.as_deref(), Some("ready"));
        assert_eq!(
            (
                s.signal.level,
                s.signal.rsrp,
                s.signal.rsrq,
                s.signal.sinr,
                s.signal.rssi
            ),
            (Some(3), Some(-96), Some(-11), Some(14), Some(-65))
        );
        assert_eq!(
            (
                s.signal.nr_ss_rsrp,
                s.signal.nr_ss_rsrq,
                s.signal.nr_ss_sinr
            ),
            (Some(-92), Some(-11), Some(17))
        );
        let s = &sims[1];
        assert_eq!(
            (s.slot, s.operator.as_deref(), s.mcc_mnc.as_deref()),
            (1, None, None)
        );
        assert_eq!(s.sim_state.as_deref(), Some("absent"));
        assert!(s.signal.is_empty());
        // (no identifier in the answer, so none in what is kept)
        assert!(!format!("{sims:?}").contains("cells_reason"));
        for name in [
            "gprs", "edge", "umts", "cdma", "evdo_0", "evdo_a", "1xrtt", "hsdpa", "hsupa", "hspa",
            "iden", "evdo_b", "lte", "ehrpd", "hspap", "gsm", "td_scdma", "iwlan", "lte_ca", "nr",
        ] {
            assert_ne!(Rat::from_android(name), Rat::Unknown, "{name}");
        }
        for other in ["unknown", "something_new", ""] {
            assert_eq!(Rat::from_android(other), Rat::Unknown, "{other}");
        }
        for state in [
            "absent",
            "pin_required",
            "puk_required",
            "network_locked",
            "ready",
            "not_ready",
            "perm_disabled",
            "card_io_error",
            "card_restricted",
            "unknown",
        ] {
            let mut v = v.clone();
            v["subscriptions"][0]["sim_state"] = state.into();
            assert_eq!(from_companion(&v)[0].sim_state.as_deref(), Some(state));
        }
    }

    #[test]
    fn rat_names_and_generations() {
        assert_eq!(Rat::from_android("LTE_CA"), Rat::LteCa);
        assert_eq!(Rat::from_android("nr"), Rat::Nr);
        assert_eq!(Rat::from_android("HSPA+"), Rat::Hspa);
        assert_eq!(Rat::from_android("td_scdma"), Rat::Umts);
        assert_eq!(Rat::from_android("Unknown"), Rat::Unknown);
        assert_eq!(Rat::NrNsa.generation(), "5G");
        assert_eq!(Rat::Edge.generation(), "2G");
        assert_eq!(Rat::Iwlan.generation(), "Wi-Fi");
        assert_eq!(lte_band(1300).as_deref(), Some("B3"));
        assert_eq!(lte_band(6300).as_deref(), Some("B20"));
        assert_eq!(lte_band(99_999), None);
    }

    /// The real reader against the fake phone's dumpsys and properties.
    #[test]
    fn read_through_adb() {
        use buddy_adb::{Adb, Server, Transport};
        use buddy_fake::{FakeServer, Phone};
        let f = FakeServer::start();
        let mut phone = Phone::new("Pixel_7");
        phone
            .dumpsys
            .insert("telephony.registry".into(), A14.to_owned());
        phone
            .props
            .insert("gsm.sim.state".into(), "LOADED,ABSENT".into());
        phone.props.insert(
            "gsm.version.baseband".into(),
            "g5300q-241205-250127-B-12973597".into(),
        );
        let id = f.add_phone("TEL1", phone);
        let adb = Adb::new(Server::new(f.addr).unwrap());
        let t = Transport {
            serial: "TEL1".into(),
            transport_id: Some(id),
        };
        let dev = std::thread::spawn(move || {
            let d = Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(10))).unwrap();
            read(&d)
        })
        .join()
        .unwrap()
        .unwrap();
        assert_eq!(dev.sims[0].operator.as_deref(), Some("Vodafone DE"));
        assert_eq!(dev.sims[0].sim_state.as_deref(), Some("LOADED"));
        assert_eq!(dev.cells.len(), 3);
        assert_eq!(
            dev.baseband.as_deref(),
            Some("g5300q-241205-250127-B-12973597")
        );
        assert_eq!(dev.sources.len(), 2);
    }
}
