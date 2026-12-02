//! Answers read into facts: signal (`+CSQ`, `+CESQ`), registration
//! (`+CREG`, `+CGREG`, `+CEREG`, `+C5GREG`), the operator (`+COPS`), the
//! SIM (`+CPIN`), the cells of a Quectel modem (`+QENG`), and any other
//! answer as a table of its fields. The formats are 3GPP TS 27.007's; the
//! research docs add `+GOOGGETIMEISHA:<64 hex>` and
//! `+GOOGVERIFYIMEISHA: IMEI SHA verified passed`.

use crate::frame::Response;

/// The fields of `+NAME: a,"b,c",d`: ("+NAME", ["a", "b,c", "d"]).
/// A line without a prefix is one field.
pub fn fields(line: &str) -> (String, Vec<String>) {
    let line = line.trim();
    let (prefix, rest) = match line.split_once(':') {
        Some((p, r))
            if !p.is_empty()
                && p.len() <= 32
                && p.starts_with(['+', '^', '$', '!', '%', '#', '*'])
                && !p.contains(' ') =>
        {
            (p.to_owned(), r.trim())
        }
        _ => (String::new(), line),
    };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in rest.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                out.push(cur.trim().to_owned());
                cur.clear();
            }
            _ => cur.push(c),
        }
        if out.len() >= 256 {
            break;
        }
    }
    if !cur.trim().is_empty() || !out.is_empty() {
        out.push(cur.trim().to_owned());
    }
    (prefix, out)
}

fn num(s: &str) -> Option<i64> {
    s.trim().trim_matches('"').parse().ok()
}

fn hex(s: &str) -> Option<u64> {
    let t = s.trim().trim_matches('"');
    if t.is_empty() || t.len() > 16 {
        return None;
    }
    u64::from_str_radix(t, 16).ok()
}

/// `+CSQ: <rssi>,<ber>`: (dBm, bit error rate class), None for 99.
pub fn csq(r: &Response) -> Option<(Option<i32>, Option<u8>)> {
    let v = r.values("+CSQ:");
    let (_, f) = fields(&format!("+CSQ: {}", v.first()?));
    let rssi = num(f.first()?)?;
    let ber = f.get(1).and_then(|b| num(b));
    let dbm = match rssi {
        0..=31 => Some(-113 + 2 * rssi as i32),
        _ => None,
    };
    Some((dbm, ber.filter(|b| (0..=7).contains(b)).map(|b| b as u8)))
}

/// `+CESQ`'s six (or, from Release 15, nine) values as dB/dBm, None for
/// "not known".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cesq {
    pub rxlev_dbm: Option<i32>,
    pub rscp_dbm: Option<i32>,
    pub ecno_db: Option<f32>,
    pub rsrq_db: Option<f32>,
    pub rsrp_dbm: Option<i32>,
    pub ss_rsrq_db: Option<f32>,
    pub ss_rsrp_dbm: Option<i32>,
    pub ss_sinr_db: Option<f32>,
}

pub fn cesq(r: &Response) -> Option<Cesq> {
    let v = r.values("+CESQ:");
    let (_, f) = fields(&format!("+CESQ: {}", v.first()?));
    if f.len() < 6 {
        return None;
    }
    let g = |i: usize| f.get(i).and_then(|s| num(s));
    let mut c = Cesq {
        rxlev_dbm: g(0)
            .filter(|v| (0..=63).contains(v))
            .map(|v| v as i32 - 111),
        rscp_dbm: g(2)
            .filter(|v| (0..=96).contains(v))
            .map(|v| v as i32 - 121),
        ecno_db: g(3)
            .filter(|v| (0..=49).contains(v))
            .map(|v| v as f32 / 2.0 - 24.5),
        rsrq_db: g(4)
            .filter(|v| (0..=34).contains(v))
            .map(|v| v as f32 / 2.0 - 20.0),
        rsrp_dbm: g(5)
            .filter(|v| (0..=97).contains(v))
            .map(|v| v as i32 - 141),
        ..Default::default()
    };
    if f.len() >= 9 {
        c.ss_rsrq_db = g(6)
            .filter(|v| (0..=127).contains(v))
            .map(|v| v as f32 / 2.0 - 43.5);
        c.ss_rsrp_dbm = g(7)
            .filter(|v| (0..=127).contains(v))
            .map(|v| v as i32 - 157);
        c.ss_sinr_db = g(8)
            .filter(|v| (0..=127).contains(v))
            .map(|v| v as f32 / 2.0 - 23.5);
    }
    Some(c)
}

/// 27.007's access technologies (`<AcT>`).
pub fn act_name(act: i64) -> &'static str {
    match act {
        0 => "GSM",
        1 => "GSM Compact",
        2 => "UTRAN (3G)",
        3 => "GSM/EGPRS",
        4 => "UTRAN HSDPA",
        5 => "UTRAN HSUPA",
        6 => "UTRAN HSPA",
        7 => "E-UTRAN (LTE)",
        8 => "EC-GSM-IoT",
        9 => "E-UTRAN NB-IoT",
        10 => "E-UTRA 5GCN",
        11 => "NR 5GCN",
        12 => "NG-RAN",
        13 => "E-UTRA-NR dual (EN-DC)",
        _ => "unknown",
    }
}

/// 27.007's registration states (`<stat>`).
pub fn reg_stat(stat: i64) -> &'static str {
    match stat {
        0 => "not registered, not searching",
        1 => "registered, home network",
        2 => "not registered, searching",
        3 => "registration denied",
        4 => "unknown",
        5 => "registered, roaming",
        6 => "registered for SMS only, home",
        7 => "registered for SMS only, roaming",
        8 => "attached for emergency services only",
        9 => "registered for CSFB not preferred, home",
        10 => "registered for CSFB not preferred, roaming",
        11 => "attached for access to RLOS",
        _ => "unknown",
    }
}

/// A registration answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registration {
    /// "+CREG", "+CGREG", "+CEREG", "+C5GREG".
    pub domain: String,
    pub stat: i64,
    pub area: Option<u64>,
    pub cell: Option<u64>,
    pub act: Option<i64>,
}

impl Registration {
    pub fn registered(&self) -> bool {
        matches!(self.stat, 1 | 5 | 6 | 7 | 9 | 10)
    }
    pub fn roaming(&self) -> bool {
        matches!(self.stat, 5 | 7 | 10)
    }
}

/// `+CREG: <n>,<stat>[,<lac>,<ci>[,<AcT>]]` (a read answer) or, as an
/// unsolicited code, `+CREG: <stat>[,...]` (`unsolicited`).
pub fn registration(line: &str, unsolicited: bool) -> Option<Registration> {
    let (prefix, f) = fields(line);
    if !matches!(prefix.as_str(), "+CREG" | "+CGREG" | "+CEREG" | "+C5GREG") {
        return None;
    }
    let skip = usize::from(!unsolicited);
    let stat = num(f.get(skip)?)?;
    let get = |i: usize| f.get(skip + i).filter(|s| !s.is_empty());
    // +CGREG/+CEREG/+C5GREG carry <rac>/<rai> fields after AcT; the first
    // three after <stat> are always area, cell, AcT
    Some(Registration {
        domain: prefix,
        stat,
        area: get(1).and_then(|s| hex(s)),
        cell: get(2).and_then(|s| hex(s)),
        act: get(3).and_then(|s| num(s)),
    })
}

/// `+COPS: <mode>[,<format>,<oper>[,<AcT>]]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Operator {
    pub mode: i64,
    pub name: Option<String>,
    pub act: Option<i64>,
}

pub fn cops(r: &Response) -> Option<Operator> {
    let v = r.values("+COPS:");
    let (_, f) = fields(&format!("+COPS: {}", v.first()?));
    Some(Operator {
        mode: num(f.first()?)?,
        name: f.get(2).filter(|s| !s.is_empty()).cloned(),
        act: f.get(3).and_then(|s| num(s)),
    })
}

/// `+CPIN: READY` / `SIM PIN` / ...
pub fn cpin(r: &Response) -> Option<String> {
    r.values("+CPIN:").first().map(|s| s.to_string())
}

/// A Quectel `+QENG:` cell (`"servingcell"` or `"neighbourcell ..."`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QengCell {
    pub kind: String,
    pub rat: String,
    pub mcc_mnc: Option<String>,
    pub cell_id: Option<u64>,
    pub pci: Option<i64>,
    pub earfcn: Option<i64>,
    pub band: Option<i64>,
    pub rsrp: Option<i64>,
    pub rsrq: Option<i64>,
}

/// Quectel's `AT+QENG="servingcell"` / `"neighbourcell"` lines (LTE and
/// NR5G-SA as their manuals give them; others with what is known).
pub fn qeng(r: &Response) -> Vec<QengCell> {
    let mut out = Vec::new();
    for l in &r.lines {
        let (p, f) = fields(l);
        if p != "+QENG" || f.is_empty() {
            continue;
        }
        let g = |i: usize| f.get(i).map(String::as_str).unwrap_or("");
        if g(0) == "servingcell" {
            // "servingcell",<state>,"LTE",<is_tdd>,<MCC>,<MNC>,<cellID>,<PCID>,<earfcn>,<freq_band_ind>,<UL_bw>,<DL_bw>,<TAC>,<RSRP>,<RSRQ>,...
            // "servingcell",<state>,"NR5G-SA",<duplex>,<MCC>,<MNC>,<cellID>,<PCID>,<TAC>,<ARFCN>,<band>,<NR_DL_bw>,<RSRP>,<RSRQ>,...
            let rat = g(2).to_owned();
            let (arfcn, band, rsrp, rsrq) = match rat.as_str() {
                "LTE" => (8, 9, 13, 14),
                "NR5G-SA" => (9, 10, 12, 13),
                _ => (usize::MAX, usize::MAX, usize::MAX, usize::MAX),
            };
            out.push(QengCell {
                kind: "serving".into(),
                mcc_mnc: (!g(4).is_empty()).then(|| format!("{}{}", g(4), g(5))),
                cell_id: hex(g(6)),
                pci: num(g(7)),
                earfcn: num(g(arfcn)),
                band: num(g(band)),
                rsrp: num(g(rsrp)),
                rsrq: num(g(rsrq)),
                rat,
            });
        } else if g(0).starts_with("neighbourcell") {
            // "neighbourcell intra","LTE",<earfcn>,<PCID>,<RSRQ>,<RSRP>,<RSSI>,...
            out.push(QengCell {
                kind: g(0).to_owned(),
                rat: g(1).to_owned(),
                earfcn: num(g(2)),
                pci: num(g(3)),
                rsrq: num(g(4)),
                rsrp: num(g(5)),
                ..Default::default()
            });
        }
    }
    out
}

/// The research docs' IMEI-SHA answers: the digest of
/// `+GOOGGETIMEISHA:<64 lowercase hex>`, or the verify result.
pub fn imei_sha(r: &Response) -> Option<String> {
    r.lines.iter().find_map(|l| {
        let v = l.trim().strip_prefix("+GOOGGETIMEISHA:")?.trim();
        (v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())).then(|| v.to_owned())
    })
}

pub fn imei_sha_verified(r: &Response) -> Option<bool> {
    r.lines.iter().find_map(|l| {
        let v = l.trim().strip_prefix("+GOOGVERIFYIMEISHA:")?.trim();
        Some(v.eq_ignore_ascii_case("IMEI SHA verified passed"))
    })
}

/// Facts read from an answer, for the parsed view: (what, value).
pub fn facts(r: &Response) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some((dbm, ber)) = csq(r) {
        out.push((
            "RSSI".into(),
            dbm.map_or("not known".into(), |d| format!("{d} dBm")),
        ));
        if let Some(b) = ber {
            out.push(("Bit error class".into(), b.to_string()));
        }
    }
    if let Some(c) = cesq(r) {
        let mut put = |k: &str, v: Option<String>| {
            if let Some(v) = v {
                out.push((k.to_owned(), v));
            }
        };
        put("RxLev", c.rxlev_dbm.map(|v| format!("{v} dBm")));
        put("RSCP", c.rscp_dbm.map(|v| format!("{v} dBm")));
        put("Ec/No", c.ecno_db.map(|v| format!("{v} dB")));
        put("RSRQ", c.rsrq_db.map(|v| format!("{v} dB")));
        put("RSRP", c.rsrp_dbm.map(|v| format!("{v} dBm")));
        put("SS-RSRQ", c.ss_rsrq_db.map(|v| format!("{v} dB")));
        put("SS-RSRP", c.ss_rsrp_dbm.map(|v| format!("{v} dBm")));
        put("SS-SINR", c.ss_sinr_db.map(|v| format!("{v} dB")));
    }
    for l in &r.lines {
        if let Some(g) = registration(l, false) {
            out.push((g.domain.clone(), reg_stat(g.stat).into()));
            if let Some(a) = g.area {
                out.push((
                    format!("{} area (LAC/TAC)", g.domain),
                    format!("{a:X} ({a})"),
                ));
            }
            if let Some(c) = g.cell {
                out.push((format!("{} cell", g.domain), format!("{c:X} ({c})")));
            }
            if let Some(a) = g.act {
                out.push((format!("{} technology", g.domain), act_name(a).into()));
            }
        }
    }
    if let Some(o) = cops(r) {
        if let Some(n) = o.name {
            out.push(("Operator".into(), n));
        }
        if let Some(a) = o.act {
            out.push(("Technology".into(), act_name(a).into()));
        }
    }
    if let Some(p) = cpin(r) {
        out.push(("SIM".into(), p));
    }
    if let Some(v) = imei_sha_verified(r) {
        out.push((
            "IMEI-SHA check".into(),
            if v { "passed" } else { "not passed" }.into(),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Response, Status};

    fn resp(cmd: &str, lines: &[&str]) -> Response {
        let mut r = Response::not_sent(cmd, Status::Ok, "");
        r.detail = None;
        r.lines = lines.iter().map(|s| s.to_string()).collect();
        r
    }

    #[test]
    fn fields_respect_quotes() {
        assert_eq!(
            fields("+COPS: 0,0,\"Tele,com\",7"),
            (
                "+COPS".into(),
                vec!["0".into(), "0".into(), "Tele,com".into(), "7".into()]
            )
        );
        assert_eq!(fields("Google"), (String::new(), vec!["Google".into()]));
        assert_eq!(fields("+X:"), ("+X".into(), vec![]));
    }

    #[test]
    fn signal() {
        // (the research tool's vectors)
        assert_eq!(
            csq(&resp("AT+CSQ", &["+CSQ: 18,99"])),
            Some((Some(-77), None))
        );
        assert_eq!(csq(&resp("AT+CSQ", &["+CSQ: 99,99"])), Some((None, None)));
        let c = cesq(&resp("AT+CESQ", &["+CESQ: 99,99,255,255,20,44"])).unwrap();
        assert_eq!(c.rsrq_db, Some(-10.0));
        assert_eq!(c.rsrp_dbm, Some(-97));
        assert_eq!(c.rscp_dbm, None);
        let c = cesq(&resp("AT+CESQ", &["+CESQ: 99,99,255,255,255,255,60,70,50"])).unwrap();
        assert_eq!(c.ss_rsrp_dbm, Some(-87));
        assert_eq!(c.ss_sinr_db, Some(1.5));
        assert!(cesq(&resp("AT+CESQ", &["+CESQ: 1,2"])).is_none());
    }

    #[test]
    fn registration_read_and_unsolicited() {
        let g = registration("+CEREG: 2,1,\"00C3\",\"0000A1B2\",7", false).unwrap();
        assert!(g.registered() && !g.roaming());
        assert_eq!(g.area, Some(0xC3));
        assert_eq!(g.cell, Some(0xA1B2));
        assert_eq!(g.act, Some(7));
        let g = registration("+CREG: 5", true).unwrap();
        assert!(g.roaming());
        let g = registration("+CREG: 0,2", false).unwrap();
        assert_eq!(reg_stat(g.stat), "not registered, searching");
        assert!(registration("+CSQ: 1,2", false).is_none());
        assert!(registration("+CEREG: x", false).is_none());
    }

    #[test]
    fn operator_sim_quectel_and_the_research_formats() {
        let o = cops(&resp("AT+COPS?", &["+COPS: 0,0,\"Telekom.de\",7"])).unwrap();
        assert_eq!(o.name.as_deref(), Some("Telekom.de"));
        assert_eq!(o.act, Some(7));
        assert_eq!(
            cpin(&resp("AT+CPIN?", &["+CPIN: READY"])).as_deref(),
            Some("READY")
        );
        let q = qeng(&resp(
            "AT+QENG=\"servingcell\"",
            &[
                "+QENG: \"servingcell\",\"NOCONN\",\"LTE\",\"FDD\",262,01,1A2D103,123,1300,3,5,5,C3F1,-95,-10,-65,15,-",
            ],
        ));
        assert_eq!(q[0].cell_id, Some(0x1A2D103));
        assert_eq!(q[0].earfcn, Some(1300));
        assert_eq!(q[0].band, Some(3));
        assert_eq!(q[0].rsrp, Some(-95));
        let sha = "0f".repeat(32);
        let r = resp("AT+GOOGGETIMEISHA", &[&format!("+GOOGGETIMEISHA:{sha}")]);
        assert_eq!(imei_sha(&r), Some(sha));
        let r = resp(
            "AT+GOOGVERIFYIMEISHA",
            &["+GOOGVERIFYIMEISHA: IMEI SHA verified passed"],
        );
        assert_eq!(imei_sha_verified(&r), Some(true));
        assert!(
            facts(&r)
                .iter()
                .any(|(k, v)| k == "IMEI-SHA check" && v == "passed")
        );
    }

    #[test]
    fn hostile_lines_never_panic() {
        for l in [
            "+CREG:",
            "+CEREG: 2,",
            "\"\"\"",
            ":::",
            "+CSQ: -1,-1",
            &"9".repeat(5000),
        ] {
            let r = resp("AT+X", &[l]);
            let _ = facts(&r);
            let _ = qeng(&r);
            let _ = fields(l);
        }
    }
}
