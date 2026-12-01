//! The fields of an X.509 certificate that are shown.

use crate::der::{self, Result, Tlv, expect, items, oid, read};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cert {
    /// The subject's attributes in the certificate's order: (name, value).
    pub subject: Vec<(String, String)>,
    pub issuer: Vec<(String, String)>,
    /// Seconds since the epoch.
    pub not_before: i64,
    pub not_after: i64,
    pub serial: String,
    /// "RSA 2048", "EC P-256", "Ed25519", or the algorithm's OID.
    pub key: String,
    pub sha256: [u8; 32],
    /// The subject as DER (for Android's file name).
    pub subject_der: Vec<u8>,
    pub issuer_der: Vec<u8>,
    /// The certificate itself, exactly (what is pushed to a phone; never
    /// bytes that followed it in a file).
    pub raw: Vec<u8>,
}

fn attr_name(o: &str) -> String {
    match o {
        "2.5.4.3" => "CN",
        "2.5.4.6" => "C",
        "2.5.4.7" => "L",
        "2.5.4.8" => "ST",
        "2.5.4.10" => "O",
        "2.5.4.11" => "OU",
        "2.5.4.5" => "serialNumber",
        "2.5.4.9" => "street",
        "1.2.840.113549.1.9.1" => "emailAddress",
        "0.9.2342.19200300.100.1.25" => "DC",
        other => return other.to_owned(),
    }
    .to_owned()
}

/// A directory string's text (the string types X.509 uses).
fn text(t: &Tlv) -> String {
    let s = match t.tag {
        0x0c | 0x13 | 0x16 | 0x1a => String::from_utf8_lossy(t.value).into_owned(),
        // Teletex: as Latin-1
        0x14 => t.value.iter().map(|&b| b as char).collect(),
        // BMP: UTF-16 BE
        0x1e => {
            let u: Vec<u16> = t
                .value
                .chunks(2)
                .filter(|c| c.len() == 2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&u)
        }
        // Universal: UTF-32 BE
        0x1c => t
            .value
            .chunks(4)
            .filter(|c| c.len() == 4)
            .map(|c| {
                char::from_u32(u32::from_be_bytes([c[0], c[1], c[2], c[3]])).unwrap_or('\u{fffd}')
            })
            .collect(),
        _ => "?".into(),
    };
    buddy_adb::text::clean_line(&s, 256)
}

fn name(t: &Tlv) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for set in items(t.value, 64)? {
        if set.tag != 0x31 {
            return Err("a name part that is not a SET".into());
        }
        for atv in items(set.value, 16)? {
            let parts = items(atv.value, 2)?;
            let [o, v] = parts.as_slice() else {
                return Err("an attribute that is not a pair".into());
            };
            if o.tag != 0x06 {
                return Err("an attribute without an object identifier".into());
            }
            out.push((attr_name(&oid(o.value)?), text(v)));
        }
    }
    Ok(out)
}

fn digits(b: &[u8]) -> Result<i64> {
    let s = std::str::from_utf8(b).map_err(|_| "a time that is not text")?;
    if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
        return Err("a time with other than digits".into());
    }
    s.parse().map_err(|_| "a time out of range".into())
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn month_days(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// UTCTime (YYMMDDHHMMSSZ) or GeneralizedTime (YYYYMMDDHHMMSSZ).
fn time(t: &Tlv) -> Result<i64> {
    let v = t.value;
    let (y, rest) = match t.tag {
        0x17 if v.len() == 13 => {
            let yy = digits(&v[..2])?;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, &v[2..])
        }
        0x18 if v.len() == 15 => (digits(&v[..4])?, &v[4..]),
        _ => return Err("a time in a form not used by certificates".into()),
    };
    if rest[10] != b'Z' {
        return Err("a time not in UTC".into());
    }
    let f = |i: usize| digits(&rest[i..i + 2]);
    let (mo, d, h, mi, s) = (f(0)?, f(2)?, f(4)?, f(6)?, f(8)?);
    if !(1..=12).contains(&mo) || d < 1 || d > month_days(y, mo) || h > 23 || mi > 59 || s > 59 {
        return Err("a time out of range".into());
    }
    Ok(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
}

/// `2036-11-28 00:35:50 UTC`.
pub fn show_time(t: i64) -> String {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    // civil from days (inverse of the above)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

fn key(spki: &Tlv) -> Result<String> {
    let parts = items(spki.value, 2)?;
    let [alg, bits] = parts.as_slice() else {
        return Err("a bad public key".into());
    };
    let a = items(alg.value, 2)?;
    let algo = oid(a.first().ok_or("no key algorithm")?.value)?;
    Ok(match algo.as_str() {
        "1.2.840.113549.1.1.1" => {
            // BIT STRING (unused bits byte) -> SEQUENCE { modulus, exponent }
            let inner = bits.value.get(1..).ok_or("an empty key")?;
            let (seq, _) = expect(inner, 0x30)?;
            let (m, _) = expect(seq.value, 0x02)?;
            let digits: Vec<u8> = m.value.iter().copied().skip_while(|&b| b == 0).collect();
            let bits = match digits.first() {
                Some(&top) => (digits.len() - 1) * 8 + (8 - top.leading_zeros() as usize),
                None => 0,
            };
            format!("RSA {bits}")
        }
        "1.2.840.10045.2.1" => {
            let curve = a
                .get(1)
                .map(|c| oid(c.value))
                .transpose()?
                .unwrap_or_default();
            match curve.as_str() {
                "1.2.840.10045.3.1.7" => "EC P-256".into(),
                "1.3.132.0.34" => "EC P-384".into(),
                "1.3.132.0.35" => "EC P-521".into(),
                c => format!("EC {c}"),
            }
        }
        "1.3.101.112" => "Ed25519".into(),
        other => other.to_owned(),
    })
}

/// A certificate (DER).
pub fn parse(der_bytes: &[u8]) -> Result<Cert> {
    if der_bytes.len() > crate::pem::MAX_CERT {
        return Err("larger than a certificate".into());
    }
    let (cert, rest) = expect(der_bytes, 0x30)?;
    if !rest.is_empty() {
        return Err("bytes after the certificate".into());
    }
    let (tbs, _) = expect(cert.value, 0x30)?;
    let mut fields = items(tbs.value, 16)?.into_iter();
    let mut f = fields.next().ok_or("an empty certificate")?;
    if f.tag == 0xa0 {
        f = fields.next().ok_or("no serial")?;
    }
    if f.tag != 0x02 || f.value.len() > 64 {
        return Err("no serial number".into());
    }
    let serial: String = f.value.iter().map(|b| format!("{b:02X}")).collect();
    let _sig = fields.next().ok_or("no signature algorithm")?;
    let issuer = fields.next().ok_or("no issuer")?;
    let validity = fields.next().ok_or("no validity")?;
    let subject = fields.next().ok_or("no subject")?;
    let spki = fields.next().ok_or("no public key")?;
    for t in [&issuer, &validity, &subject, &spki] {
        if t.tag != 0x30 {
            return Err("a field that is not a SEQUENCE".into());
        }
    }
    let times = items(validity.value, 2)?;
    let [nb, na] = times.as_slice() else {
        return Err("a bad validity".into());
    };
    let sha = ring::digest::digest(&ring::digest::SHA256, cert.raw);
    let _ = read;
    Ok(Cert {
        subject: name(&subject)?,
        issuer: name(&issuer)?,
        not_before: time(nb)?,
        not_after: time(na)?,
        serial,
        key: key(&spki)?,
        sha256: sha.as_ref().try_into().unwrap(),
        subject_der: subject.raw.to_vec(),
        issuer_der: issuer.raw.to_vec(),
        raw: cert.raw.to_vec(),
    })
}

impl Cert {
    /// RFC 4514: the last attribute first, as OpenSSL prints it, with the
    /// special characters of a value escaped (so `CN=a\,O=Bank` can't pass
    /// for two attributes).
    pub fn subject_text(&self) -> String {
        show_name(&self.subject)
    }

    pub fn issuer_text(&self) -> String {
        show_name(&self.issuer)
    }

    /// The common name, else the organisation, else the whole subject.
    pub fn title(&self) -> String {
        for k in ["CN", "OU", "O"] {
            if let Some((_, v)) = self.subject.iter().rev().find(|(n, _)| n == k) {
                return v.clone();
            }
        }
        self.subject_text()
    }

    /// `09:DB:66:...` as OpenSSL shows a fingerprint.
    pub fn fingerprint(&self) -> String {
        self.sha256
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }

    /// Android's file name for it: `<subject_hash_old>.0`.
    pub fn android_name(&self) -> String {
        let h = crate::md5::md5(&self.subject_der);
        format!("{:08x}.0", u32::from_le_bytes([h[0], h[1], h[2], h[3]]))
    }

    /// The issuer is the subject, byte for byte (not by the shown text).
    pub fn self_signed(&self) -> bool {
        self.subject_der == self.issuer_der
    }
}

/// An attribute value escaped as RFC 4514 says.
pub fn escape_value(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let n = v.chars().count();
    for (i, c) in v.chars().enumerate() {
        match c {
            '"' | '+' | ',' | ';' | '<' | '>' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '#' if i == 0 => out.push_str("\\#"),
            ' ' if i == 0 || i + 1 == n => out.push_str("\\ "),
            _ => out.push(c),
        }
    }
    out
}

fn show_name(n: &[(String, String)]) -> String {
    n.iter()
        .rev()
        .map(|(k, v)| format!("{k}={}", escape_value(v)))
        .collect::<Vec<_>>()
        .join(",")
}

pub use der::Tlv as DerTlv;
