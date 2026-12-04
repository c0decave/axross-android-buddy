//! The radio's signal, light: `dumpsys telephony.registry`'s
//! `mSignalStrength` per SIM slot - the technology, dBm and Android's
//! 0..4 level. Nothing else of the registry is taken (it also holds the
//! last caller's number, the operator and the cell's identity).

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    /// The SIM slot (Phone Id).
    pub slot: u8,
    /// "LTE", "5G NR", "WCDMA", "GSM", "CDMA", "TD-SCDMA" - or "no
    /// signal" when every technology is invalid (no SIM, no service).
    pub tech: &'static str,
    pub dbm: Option<i32>,
    /// Android's bars, 0..=4.
    pub level: Option<u8>,
    /// The technology Android takes as the main one.
    pub primary: bool,
}

const INVALID: i64 = i32::MAX as i64;

/// The technologies of Android 10's SignalStrength: (the field, its
/// name, the dBm key).
const TECHS: &[(&str, &str, &str)] = &[
    ("mLte=CellSignalStrengthLte:", "LTE", "rsrp"),
    ("mNr=CellSignalStrengthNr:", "5G NR", "ssRsrp"),
    ("mWcdma=CellSignalStrengthWcdma:", "WCDMA", "rscp"),
    ("mGsm=CellSignalStrengthGsm:", "GSM", "rssi"),
    ("mCdma=CellSignalStrengthCdma:", "CDMA", "cdmaDbm"),
    ("mTdscdma=CellSignalStrengthTdscdma:", "TD-SCDMA", "rscp"),
];

/// A `key=value` of a segment as a number (the key a whole word).
fn kv(seg: &str, key: &str) -> Option<i64> {
    seg.split(|c: char| c.is_whitespace() || c == '{' || c == '}' || c == ',')
        .find_map(|tok| tok.strip_prefix(key)?.strip_prefix('='))
        .and_then(|v| v.parse::<i64>().ok())
}

fn dbm(v: Option<i64>) -> Option<i32> {
    v.filter(|&d| d != INVALID && (-160..=-10).contains(&d))
        .map(|d| d as i32)
}

/// Android 10 and later: `SignalStrength:{mCdma=Invalid,...,mLte=
/// CellSignalStrengthLte: rssi=-61 rsrp=-89 ... level=3,...}`.
fn parse_modern(slot: u8, value: &str) -> Vec<Signal> {
    // (Nr prints "ssRsrp = -97": the spaces around = dropped)
    let v = value.replace(" = ", "=");
    let primary = v
        .split("primary=CellSignalStrength")
        .nth(1)
        .map(|p| p.split([',', '}', ' ']).next().unwrap_or(""))
        .unwrap_or("");
    let mut out = Vec::new();
    for (field, name, key) in TECHS {
        let Some(at) = v.find(field) else { continue };
        let rest = &v[at + field.len()..];
        // up to the next field
        let end = [
            "mCdma=",
            "mGsm=",
            "mWcdma=",
            "mTdscdma=",
            "mLte=",
            "mNr=",
            "primary=",
        ]
        .iter()
        .filter_map(|f| rest.find(f))
        .min()
        .unwrap_or(rest.len());
        let seg = &rest[..end];
        let level = kv(seg, "level")
            .filter(|l| (0..=4).contains(l))
            .map(|l| l as u8);
        let d = dbm(kv(seg, key)).or_else(|| dbm(kv(seg, "rssi")));
        if d.is_none() && level.is_none_or(|l| l == 0) {
            continue;
        }
        let short = field
            .split("CellSignalStrength")
            .nth(1)
            .unwrap_or("")
            .trim_end_matches(':');
        out.push(Signal {
            slot,
            tech: name,
            dbm: d,
            level,
            primary: !primary.is_empty() && primary == short,
        });
    }
    out.sort_by_key(|s| !s.primary);
    out
}

/// Android 9 and older: `SignalStrength: 99 0 -120 -160 -120 -1 -1 21
/// -95 -11 126 ... gsm|lte`: GSM's ASU first, LTE's RSRP ninth.
fn parse_old(slot: u8, value: &str) -> Vec<Signal> {
    let n: Vec<i64> = value
        .split_whitespace()
        .skip(1)
        .map_while(|w| w.parse().ok())
        .collect();
    if let Some(rsrp) = dbm(n.get(8).copied()).filter(|d| (-140..=-44).contains(d)) {
        let level = [-128, -118, -108, -98]
            .iter()
            .filter(|&&t| rsrp >= t)
            .count() as u8;
        return vec![Signal {
            slot,
            tech: "LTE",
            dbm: Some(rsrp),
            level: Some(level),
            primary: true,
        }];
    }
    if let Some(&asu) = n.first()
        && (0..=31).contains(&asu)
    {
        let level = match asu {
            12.. => 4,
            8..=11 => 3,
            5..=7 => 2,
            _ => 1,
        };
        return vec![Signal {
            slot,
            tech: "GSM",
            dbm: Some(-113 + 2 * asu as i32),
            level: Some(level),
            primary: true,
        }];
    }
    Vec::new()
}

/// Every slot's signal from `dumpsys telephony.registry` (its "last
/// known state" only; the local logs after it are not read).
pub fn parse_registry(text: &str) -> Vec<Signal> {
    let mut out = Vec::new();
    let mut slot: u8 = 0;
    let mut seen_slot = Vec::new();
    for line in text.lines().take(20_000) {
        if line.starts_with("local logs") {
            break;
        }
        let t = line.trim();
        if let Some(id) = t.strip_prefix("Phone Id=") {
            slot = id.trim().parse().unwrap_or(slot);
            continue;
        }
        let Some(value) = t.strip_prefix("mSignalStrength=") else {
            continue;
        };
        if seen_slot.contains(&slot) || out.len() > 32 {
            continue;
        }
        seen_slot.push(slot);
        let mut s = if value.starts_with("SignalStrength:{") {
            parse_modern(slot, value)
        } else {
            parse_old(slot, value)
        };
        if s.is_empty() {
            s.push(Signal {
                slot,
                tech: "no signal",
                dbm: None,
                level: None,
                primary: true,
            });
        }
        out.extend(s);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_slots_modern() {
        let s = parse_registry(
            "last known state:\n  Phone Id=0\n  mCallIncomingNumber=+15550100\n  mSignalStrength=SignalStrength:{mCdma=Invalid,mGsm=Invalid,mWcdma=Invalid,mTdscdma=Invalid,mLte=CellSignalStrengthLte: rssi=-61 rsrp=-89 rsrq=-9 rssnr=12 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0,mNr=CellSignalStrengthNr:{ csiRsrp = 2147483647 csiRsrq = 2147483647 ssRsrp = -97 ssRsrq = -11 ssSinr = 8 level = 2 parametersUseForLevel = 0 },primary=CellSignalStrengthLte,voice RAT=13,data RAT=13,isNrConnected = false}\n  Phone Id=1\n  mSignalStrength=SignalStrength:{mCdma=Invalid,mGsm=Invalid,mWcdma=Invalid,mTdscdma=Invalid,mLte=Invalid,mNr=Invalid,primary=CellSignalStrengthLte}\nlocal logs:\n  mSignalStrength=SignalStrength:{mLte=CellSignalStrengthLte: rsrp=-50 level=4}\n",
        );
        assert_eq!(s.len(), 3, "{s:?}");
        assert_eq!(s[0].tech, "LTE");
        assert!(s[0].primary);
        assert_eq!(s[0].dbm, Some(-89));
        assert_eq!(s[0].level, Some(3));
        assert_eq!(s[1].tech, "5G NR");
        assert_eq!(s[1].dbm, Some(-97));
        assert_eq!(s[1].level, Some(2));
        assert_eq!(s[2].slot, 1);
        assert_eq!(s[2].tech, "no signal");
    }

    #[test]
    fn wcdma_and_gsm_modern() {
        let s = parse_registry(
            "  mSignalStrength=SignalStrength:{mCdma=Invalid,mGsm=CellSignalStrengthGsm: rssi=-85 ber=2147483647 mTa=2147483647 mLevel=3 level=3,mWcdma=Invalid,mTdscdma=Invalid,mLte=Invalid,mNr=Invalid,primary=CellSignalStrengthGsm}\n",
        );
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].tech, "GSM");
        assert_eq!(s[0].dbm, Some(-85));
    }

    #[test]
    fn old_positional() {
        let s = parse_registry(
            "  mSignalStrength=SignalStrength: 99 0 -120 -160 -120 -1 -1 21 -95 -11 126 2147483647 2147483647 gsm|lte use_rsrp_and_rssnr_for_lte_level  [-128, -118, -108, -98]\n",
        );
        assert_eq!(
            s,
            vec![Signal {
                slot: 0,
                tech: "LTE",
                dbm: Some(-95),
                level: Some(4),
                primary: true
            }]
        );
        let s = parse_registry(
            "  mSignalStrength=SignalStrength: 14 0 -1 -1 -1 -1 -1 99 2147483647 2147483647 2147483647 2147483647 gsm|lte\n",
        );
        assert_eq!(s[0].tech, "GSM");
        assert_eq!(s[0].dbm, Some(-85));
        assert_eq!(s[0].level, Some(4));
        assert!(parse_registry("garbage\n").is_empty());
        assert_eq!(
            parse_registry("  mSignalStrength=junk\n")[0].tech,
            "no signal"
        );
    }
}
