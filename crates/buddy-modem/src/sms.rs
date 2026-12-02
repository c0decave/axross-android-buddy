//! SMS in PDU mode (3GPP 23.040, 27.005): the GSM 7-bit alphabet and its
//! extension table, septet packing, UCS2, SMS-SUBMIT for `AT+CMGS` (long
//! texts split with a concatenation header), and SMS-DELIVER, SMS-SUBMIT
//! and SMS-STATUS-REPORT read back from `+CMGL` / `+CMGR`.
//!
//! Everything here is a pure function on bounded input: a hostile PDU is
//! an error, never a panic.

use std::fmt;

/// The GSM 7-bit default alphabet (23.038 6.2.1). 0x1B is the escape to
/// the extension table.
pub const GSM7: [char; 128] = [
    '@', '£', '$', '¥', 'è', 'é', 'ù', 'ì', 'ò', 'Ç', '\n', 'Ø', 'ø', '\r', 'Å', 'å', //
    'Δ', '_', 'Φ', 'Γ', 'Λ', 'Ω', 'Π', 'Ψ', 'Σ', 'Θ', 'Ξ', '\u{1b}', 'Æ', 'æ', 'ß', 'É', //
    ' ', '!', '"', '#', '¤', '%', '&', '\'', '(', ')', '*', '+', ',', '-', '.', '/', //
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ':', ';', '<', '=', '>', '?', //
    '¡', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', //
    'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z', 'Ä', 'Ö', 'Ñ', 'Ü', '§', //
    '¿', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', //
    'p', 'q', 'r', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', 'ä', 'ö', 'ñ', 'ü', 'à', //
];

/// The extension table (after 0x1B).
pub const GSM7_EXT: [(u8, char); 10] = [
    (0x0A, '\u{0c}'),
    (0x14, '^'),
    (0x28, '{'),
    (0x29, '}'),
    (0x2F, '\\'),
    (0x3C, '['),
    (0x3D, '~'),
    (0x3E, ']'),
    (0x40, '|'),
    (0x65, '€'),
];

const ESC: u8 = 0x1B;

/// The septets of one character, or None when it is not in the alphabet.
pub fn gsm7_char(c: char) -> Option<Vec<u8>> {
    if c != '\u{1b}'
        && let Some(i) = GSM7.iter().position(|&g| g == c)
    {
        return Some(vec![i as u8]);
    }
    GSM7_EXT
        .iter()
        .find(|(_, e)| *e == c)
        .map(|(code, _)| vec![ESC, *code])
}

/// A text as septets (escapes included); None when a character does not fit.
pub fn gsm7_encode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        out.extend(gsm7_char(c)?);
    }
    Some(out)
}

/// Septets as text: an unknown extension code reads as its default-table
/// character (23.038), a lone escape at the end as a space.
pub fn gsm7_decode(septets: &[u8]) -> String {
    let mut s = String::with_capacity(septets.len());
    let mut i = 0;
    while i < septets.len() {
        let v = septets[i] & 0x7F;
        if v == ESC {
            match septets.get(i + 1) {
                Some(&n) => {
                    let n = n & 0x7F;
                    match GSM7_EXT.iter().find(|(code, _)| *code == n) {
                        Some((_, c)) => s.push(*c),
                        None if n == ESC => s.push(' '),
                        None => s.push(GSM7[n as usize]),
                    }
                    i += 2;
                }
                None => {
                    s.push(' ');
                    i += 1;
                }
            }
        } else {
            s.push(GSM7[v as usize]);
            i += 1;
        }
    }
    s
}

/// Packs septets into octets, starting `shift` bits in (the fill bits
/// after a user data header).
pub fn pack7(septets: &[u8], shift: usize) -> Vec<u8> {
    let bits = shift + septets.len() * 7;
    let mut out = vec![0u8; bits.div_ceil(8)];
    let mut pos = shift;
    for &s in septets {
        let v = (s & 0x7F) as u16;
        let byte = pos / 8;
        let bit = pos % 8;
        let w = v << bit;
        out[byte] |= (w & 0xFF) as u8;
        if bit > 1 && byte + 1 < out.len() {
            out[byte + 1] |= (w >> 8) as u8;
        }
        pos += 7;
    }
    out
}

/// `count` septets out of `data`, starting `shift` bits in; None when the
/// data is too short.
pub fn unpack7(data: &[u8], shift: usize, count: usize) -> Option<Vec<u8>> {
    let need = (shift + count.checked_mul(7)?).div_ceil(8);
    if need > data.len() {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut pos = shift;
    for _ in 0..count {
        let byte = pos / 8;
        let bit = pos % 8;
        let lo = data[byte] as u16;
        let hi = data.get(byte + 1).copied().unwrap_or(0) as u16;
        out.push((((lo | (hi << 8)) >> bit) & 0x7F) as u8);
        pos += 7;
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmsError {
    /// Not an even number of hex digits.
    BadHex,
    /// A field runs past the end of the PDU.
    Truncated(&'static str),
    /// An address with characters a number cannot have.
    BadAddress(String),
    /// Compressed user data (23.042) is not read.
    Compressed,
    /// More parts than one concatenated message can have.
    TooLong,
    /// Nothing to send to, or nothing at all.
    Empty,
    /// A message type this does not read.
    Unsupported(&'static str),
}

impl fmt::Display for SmsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SmsError::BadHex => f.write_str("not a hex PDU"),
            SmsError::Truncated(w) => write!(f, "the PDU ends inside its {w}"),
            SmsError::BadAddress(a) => write!(f, "not a phone number: {a}"),
            SmsError::Compressed => f.write_str("compressed text is not supported"),
            SmsError::TooLong => f.write_str("the text needs more than 255 parts"),
            SmsError::Empty => f.write_str("empty"),
            SmsError::Unsupported(w) => write!(f, "not supported: {w}"),
        }
    }
}

impl std::error::Error for SmsError {}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02X}"));
    }
    s
}

/// Hex digits as bytes (whitespace around is ignored).
pub fn from_hex(s: &str) -> Result<Vec<u8>, SmsError> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(SmsError::BadHex);
    }
    Ok((0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap_or(0))
        .collect())
}

/// The semi-octets of a number: digits, `*` and `#` (and a..c).
fn semi_octets(digits: &str) -> Result<Vec<u8>, SmsError> {
    let mut nib = Vec::with_capacity(digits.len());
    for c in digits.chars() {
        nib.push(match c {
            '0'..='9' => c as u8 - b'0',
            '*' => 0xA,
            '#' => 0xB,
            'a' | 'A' => 0xC,
            'b' | 'B' => 0xD,
            'c' | 'C' => 0xE,
            _ => return Err(SmsError::BadAddress(digits.to_owned())),
        });
    }
    let mut out = Vec::with_capacity(nib.len().div_ceil(2));
    for pair in nib.chunks(2) {
        let lo = pair[0];
        let hi = pair.get(1).copied().unwrap_or(0xF);
        out.push(lo | (hi << 4));
    }
    Ok(out)
}

fn nibble_char(n: u8) -> Option<char> {
    match n {
        0..=9 => Some((b'0' + n) as char),
        0xA => Some('*'),
        0xB => Some('#'),
        0xC => Some('a'),
        0xD => Some('b'),
        0xE => Some('c'),
        _ => None,
    }
}

fn digits_of(octets: &[u8], count: usize) -> String {
    let mut s = String::with_capacity(count);
    for b in octets {
        for n in [b & 0x0F, b >> 4] {
            if s.len() >= count {
                break;
            }
            match nibble_char(n) {
                Some(c) => s.push(c),
                None => return s,
            }
        }
    }
    s
}

/// A destination: (TON/NPI, digits) - `+` makes it international.
fn parse_number(number: &str) -> Result<(u8, String), SmsError> {
    let n: String = number.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    let (ton, digits) = match n.strip_prefix('+') {
        Some(rest) => (0x91, rest.to_owned()),
        None => (0x81, n.clone()),
    };
    if digits.is_empty() {
        return Err(SmsError::Empty);
    }
    if digits.len() > 20
        || !digits
            .chars()
            .all(|c| c.is_ascii_digit() || c == '*' || c == '#')
    {
        return Err(SmsError::BadAddress(number.to_owned()));
    }
    Ok((ton, digits))
}

/// How a submit is made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmitOptions {
    /// Relative validity in minutes (None: the network's default).
    pub validity: Option<u32>,
    /// Ask for a status report.
    pub status_report: bool,
    /// The concatenation reference of a long text.
    pub reference: u8,
}

impl Default for SubmitOptions {
    fn default() -> Self {
        SubmitOptions {
            validity: Some(24 * 60),
            status_report: false,
            reference: 0,
        }
    }
}

/// One PDU for `AT+CMGS=<tpdu_len>`, the hex given after the prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmitPdu {
    pub hex: String,
    /// Octets after the SMSC part.
    pub tpdu_len: usize,
}

/// The relative validity period octet for `minutes` (the next value up).
pub fn validity_octet(minutes: u32) -> u8 {
    let m = minutes.max(5);
    if m <= 720 {
        (m.div_ceil(5) - 1) as u8
    } else if m <= 1440 {
        (143 + (m - 720).div_ceil(30)) as u8
    } else if m <= 30 * 1440 {
        (166 + m.div_ceil(1440)) as u8
    } else {
        (192 + m.div_ceil(10080)).min(255) as u8
    }
}

enum Body {
    Gsm7(Vec<u8>),
    Ucs2(Vec<u16>),
}

/// Splits septets into parts of at most `max`, an escape pair kept whole.
fn split_septets(s: &[u8], max: usize) -> Vec<Vec<u8>> {
    let mut parts = Vec::new();
    let mut cur = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let w = if s[i] == ESC && i + 1 < s.len() { 2 } else { 1 };
        if cur.len() + w > max {
            parts.push(std::mem::take(&mut cur));
        }
        cur.extend_from_slice(&s[i..i + w]);
        i += w;
    }
    if !cur.is_empty() || parts.is_empty() {
        parts.push(cur);
    }
    parts
}

/// Splits UTF-16 into parts of at most `max` units, a surrogate pair kept
/// whole.
fn split_units(u: &[u16], max: usize) -> Vec<Vec<u16>> {
    let mut parts = Vec::new();
    let mut cur = Vec::new();
    let mut i = 0;
    while i < u.len() {
        let w = if (0xD800..0xDC00).contains(&u[i]) && i + 1 < u.len() {
            2
        } else {
            1
        };
        if cur.len() + w > max {
            parts.push(std::mem::take(&mut cur));
        }
        cur.extend_from_slice(&u[i..i + w]);
        i += w;
    }
    if !cur.is_empty() || parts.is_empty() {
        parts.push(cur);
    }
    parts
}

/// SMS-SUBMIT PDUs for `text` to `to`: GSM 7-bit when every character
/// fits, else UCS2; a long text in concatenated parts.
pub fn encode_submit(
    smsc: Option<&str>,
    to: &str,
    text: &str,
    opts: &SubmitOptions,
) -> Result<Vec<SubmitPdu>, SmsError> {
    let mut smsc_part = Vec::new();
    match smsc {
        None => smsc_part.push(0),
        Some(s) => {
            let (ton, digits) = parse_number(s)?;
            let oct = semi_octets(&digits)?;
            smsc_part.push((oct.len() + 1) as u8);
            smsc_part.push(ton);
            smsc_part.extend(oct);
        }
    }
    let (ton, digits) = parse_number(to)?;
    let da_oct = semi_octets(&digits)?;

    let (parts, dcs): (Vec<Body>, u8) = match gsm7_encode(text) {
        Some(s) if s.len() <= 160 => (vec![Body::Gsm7(s)], 0x00),
        Some(s) => (
            split_septets(&s, 153).into_iter().map(Body::Gsm7).collect(),
            0x00,
        ),
        None => {
            let u: Vec<u16> = text.encode_utf16().collect();
            if u.len() <= 70 {
                (vec![Body::Ucs2(u)], 0x08)
            } else {
                (
                    split_units(&u, 67).into_iter().map(Body::Ucs2).collect(),
                    0x08,
                )
            }
        }
    };
    if parts.len() > 255 {
        return Err(SmsError::TooLong);
    }
    let total = parts.len();
    let mut out = Vec::with_capacity(total);
    for (i, body) in parts.into_iter().enumerate() {
        let udh: Option<[u8; 6]> =
            (total > 1).then(|| [5, 0x00, 3, opts.reference, total as u8, (i + 1) as u8]);
        let mut fo = 0x01u8;
        if opts.validity.is_some() {
            fo |= 0x10;
        }
        if opts.status_report {
            fo |= 0x20;
        }
        if udh.is_some() {
            fo |= 0x40;
        }
        let mut t = vec![fo, 0x00, digits.len() as u8, ton];
        t.extend_from_slice(&da_oct);
        t.push(0x00); // PID
        t.push(dcs);
        if let Some(m) = opts.validity {
            t.push(validity_octet(m));
        }
        match body {
            Body::Gsm7(sept) => {
                let (head_septets, shift, head) = match &udh {
                    Some(h) => {
                        let bits = h.len() * 8;
                        let hs = bits.div_ceil(7);
                        (hs, hs * 7 - bits, h.to_vec())
                    }
                    None => (0, 0, Vec::new()),
                };
                t.push((head_septets + sept.len()) as u8);
                t.extend_from_slice(&head);
                t.extend(pack7(&sept, shift));
            }
            Body::Ucs2(units) => {
                let head = udh.map(|h| h.to_vec()).unwrap_or_default();
                let mut ud = head;
                for u in units {
                    ud.extend_from_slice(&u.to_be_bytes());
                }
                t.push(ud.len() as u8);
                t.extend(ud);
            }
        }
        let mut all = smsc_part.clone();
        all.extend_from_slice(&t);
        out.push(SubmitPdu {
            hex: hex(&all),
            tpdu_len: t.len(),
        });
    }
    Ok(out)
}

/// The message types read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Deliver,
    Submit,
    StatusReport,
}

/// How the text is coded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coding {
    Gsm7,
    Data8,
    Ucs2,
}

/// A service centre time stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timestamp {
    /// Two digits, as the network gives it.
    pub year: u8,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// Quarters of an hour from GMT.
    pub tz_quarters: i8,
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let q = self.tz_quarters as i32;
        let sign = if q < 0 { '-' } else { '+' };
        let m = q.abs() * 15;
        write!(
            f,
            "{:02}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}:{:02}",
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
            m / 60,
            m % 60
        )
    }
}

fn swapped(b: u8) -> u8 {
    (b & 0x0F) * 10 + (b >> 4)
}

fn timestamp(b: &[u8]) -> Timestamp {
    let tz = b[6];
    let q = ((tz & 0x07) * 10 + (tz >> 4)) as i8;
    Timestamp {
        year: swapped(b[0]),
        month: swapped(b[1]),
        day: swapped(b[2]),
        hour: swapped(b[3]),
        minute: swapped(b[4]),
        second: swapped(b[5]),
        tz_quarters: if tz & 0x08 != 0 { -q } else { q },
    }
}

/// A concatenation header's facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Concat {
    pub reference: u16,
    pub total: u8,
    pub seq: u8,
}

/// One PDU read back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pdu {
    /// The service centre, when the PDU had one.
    pub smsc: Option<String>,
    pub kind: Kind,
    /// The sender (deliver), recipient (submit, status report).
    pub address: String,
    /// The message reference (submit, status report).
    pub reference: Option<u8>,
    /// SCTS (deliver, status report).
    pub timestamp: Option<Timestamp>,
    /// The discharge time (status report).
    pub discharge: Option<Timestamp>,
    /// TP-ST (status report).
    pub status: Option<u8>,
    pub status_report_requested: bool,
    pub pid: u8,
    pub dcs: u8,
    pub coding: Coding,
    /// The message class, when the DCS gives one.
    pub class: Option<u8>,
    pub concat: Option<Concat>,
    /// Every header element (IEI, data), the concatenation's included.
    pub udh: Vec<(u8, Vec<u8>)>,
    pub text: String,
    /// The user data as bytes (8-bit data; the text's bytes otherwise).
    pub data: Vec<u8>,
}

impl Pdu {
    /// One line for a list.
    pub fn summary(&self) -> String {
        let who = match self.kind {
            Kind::Deliver => format!("from {}", self.address),
            Kind::Submit => format!("to {}", self.address),
            Kind::StatusReport => format!("report for {}", self.address),
        };
        let mut s = format!("SMS {who}");
        if let Some(t) = &self.timestamp {
            s.push_str(&format!(" at {t}"));
        }
        if let Some(c) = &self.concat {
            s.push_str(&format!(" (part {}/{})", c.seq, c.total));
        }
        if let Some(st) = self.status {
            s.push_str(&format!(" status {st:#04x}"));
        }
        if !self.text.is_empty() {
            s.push_str(": ");
            s.push_str(&self.text);
        }
        s
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn u8(&mut self, what: &'static str) -> Result<u8, SmsError> {
        let v = *self.b.get(self.at).ok_or(SmsError::Truncated(what))?;
        self.at += 1;
        Ok(v)
    }
    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], SmsError> {
        let end = self.at.checked_add(n).ok_or(SmsError::Truncated(what))?;
        let s = self.b.get(self.at..end).ok_or(SmsError::Truncated(what))?;
        self.at = end;
        Ok(s)
    }
    fn rest(&self) -> &'a [u8] {
        self.b.get(self.at..).unwrap_or(&[])
    }
}

/// An address field whose length is in semi-octets (OA, DA, RA).
fn address(r: &mut Reader<'_>) -> Result<String, SmsError> {
    let len = r.u8("address")? as usize;
    let ton = r.u8("address")?;
    let oct = r.take(len.div_ceil(2), "address")?;
    if ton & 0x70 == 0x50 {
        // alphanumeric: GSM 7-bit packed
        let sept = unpack7(oct, 0, len * 4 / 7).unwrap_or_default();
        return Ok(gsm7_decode(&sept));
    }
    let d = digits_of(oct, len);
    Ok(if ton & 0x70 == 0x10 {
        format!("+{d}")
    } else {
        d
    })
}

/// The SMSC field (its length in octets).
fn smsc_field(r: &mut Reader<'_>) -> Result<Option<String>, SmsError> {
    let len = r.u8("SMSC")? as usize;
    if len == 0 {
        return Ok(None);
    }
    let f = r.take(len, "SMSC")?;
    let d = digits_of(&f[1..], (len - 1) * 2);
    Ok(Some(if f[0] & 0x70 == 0x10 {
        format!("+{d}")
    } else {
        d
    }))
}

/// (coding, class, compressed) of a DCS (23.038 4).
fn dcs_coding(dcs: u8) -> (Coding, Option<u8>, bool) {
    let alpha = |bits: u8| match bits & 0x0C {
        0x04 => Coding::Data8,
        0x08 => Coding::Ucs2,
        _ => Coding::Gsm7,
    };
    match dcs >> 4 {
        0x0..=0x7 => {
            let class = (dcs & 0x10 != 0).then_some(dcs & 0x03);
            (alpha(dcs), class, dcs & 0x20 != 0)
        }
        0xC | 0xD => (Coding::Gsm7, None, false),
        0xE => (Coding::Ucs2, None, false),
        0xF => (
            if dcs & 0x04 != 0 {
                Coding::Data8
            } else {
                Coding::Gsm7
            },
            Some(dcs & 0x03),
            false,
        ),
        _ => (Coding::Gsm7, None, false),
    }
}

/// A PDU with its leading SMSC field (as `+CMGR` and `+CMGL` give it).
pub fn decode(hex: &str) -> Result<Pdu, SmsError> {
    decode_with_len(hex, None)
}

/// A PDU; `tpdu_len` (the `<length>` of `+CMGL`) tells whether an SMSC
/// field leads: when the whole PDU is that long, there is none.
pub fn decode_with_len(hex: &str, tpdu_len: Option<usize>) -> Result<Pdu, SmsError> {
    let b = from_hex(hex)?;
    if b.is_empty() {
        return Err(SmsError::Empty);
    }
    let mut r = Reader { b: &b, at: 0 };
    let smsc = if tpdu_len == Some(b.len()) {
        None
    } else {
        smsc_field(&mut r)?
    };
    let fo = r.u8("first octet")?;
    let udhi = fo & 0x40 != 0;
    let mut pdu = Pdu {
        smsc,
        kind: Kind::Deliver,
        address: String::new(),
        reference: None,
        timestamp: None,
        discharge: None,
        status: None,
        status_report_requested: false,
        pid: 0,
        dcs: 0,
        coding: Coding::Gsm7,
        class: None,
        concat: None,
        udh: Vec::new(),
        text: String::new(),
        data: Vec::new(),
    };
    match fo & 0x03 {
        0 => {
            pdu.kind = Kind::Deliver;
            pdu.status_report_requested = fo & 0x20 != 0;
            pdu.address = address(&mut r)?;
            pdu.pid = r.u8("PID")?;
            pdu.dcs = r.u8("DCS")?;
            pdu.timestamp = Some(timestamp(r.take(7, "time stamp")?));
        }
        1 => {
            pdu.kind = Kind::Submit;
            pdu.status_report_requested = fo & 0x20 != 0;
            pdu.reference = Some(r.u8("reference")?);
            pdu.address = address(&mut r)?;
            pdu.pid = r.u8("PID")?;
            pdu.dcs = r.u8("DCS")?;
            match (fo >> 3) & 0x03 {
                0 => {}
                2 => {
                    r.u8("validity")?;
                }
                _ => {
                    r.take(7, "validity")?;
                }
            }
        }
        2 => {
            pdu.kind = Kind::StatusReport;
            pdu.reference = Some(r.u8("reference")?);
            pdu.address = address(&mut r)?;
            pdu.timestamp = Some(timestamp(r.take(7, "time stamp")?));
            pdu.discharge = Some(timestamp(r.take(7, "discharge time")?));
            pdu.status = Some(r.u8("status")?);
            // (the optional parameters: a PI octet, then what it names)
            let mut opt = Reader { b: r.rest(), at: 0 };
            let Ok(pi) = opt.u8("PI") else {
                return Ok(pdu);
            };
            if pi & 0x01 != 0 {
                pdu.pid = opt.u8("PID")?;
            }
            if pi & 0x02 != 0 {
                pdu.dcs = opt.u8("DCS")?;
            }
            if pi & 0x04 == 0 {
                return Ok(pdu);
            }
            r = Reader {
                b: r.rest(),
                at: opt.at,
            };
        }
        _ => return Err(SmsError::Unsupported("message type 3")),
    }
    let (coding, class, compressed) = dcs_coding(pdu.dcs);
    if compressed {
        return Err(SmsError::Compressed);
    }
    pdu.coding = coding;
    pdu.class = class;
    let udl = r.u8("user data length")? as usize;
    let ud = r.rest();
    let (udh_len, head): (usize, &[u8]) = if udhi {
        let l = *ud.first().ok_or(SmsError::Truncated("user data header"))? as usize;
        let h = ud
            .get(1..1 + l)
            .ok_or(SmsError::Truncated("user data header"))?;
        (1 + l, h)
    } else {
        (0, &[])
    };
    // the header's elements
    let mut i = 0;
    while i + 1 < head.len() {
        let iei = head[i];
        let l = head[i + 1] as usize;
        let Some(d) = head.get(i + 2..i + 2 + l) else {
            return Err(SmsError::Truncated("user data header"));
        };
        match (iei, l) {
            (0x00, 3) => {
                pdu.concat = Some(Concat {
                    reference: d[0] as u16,
                    total: d[1],
                    seq: d[2],
                })
            }
            (0x08, 4) => {
                pdu.concat = Some(Concat {
                    reference: u16::from_be_bytes([d[0], d[1]]),
                    total: d[2],
                    seq: d[3],
                })
            }
            _ => {}
        }
        pdu.udh.push((iei, d.to_vec()));
        i += 2 + l;
    }
    match coding {
        Coding::Gsm7 => {
            let head_bits = udh_len * 8;
            let head_septets = head_bits.div_ceil(7);
            if udl < head_septets {
                return Err(SmsError::Truncated("user data"));
            }
            let sept = unpack7(ud, head_septets * 7, udl - head_septets)
                .ok_or(SmsError::Truncated("user data"))?;
            pdu.text = gsm7_decode(&sept);
            pdu.data = pdu.text.as_bytes().to_vec();
        }
        Coding::Ucs2 | Coding::Data8 => {
            if udl > ud.len() || udl < udh_len {
                return Err(SmsError::Truncated("user data"));
            }
            let body = &ud[udh_len..udl];
            pdu.data = body.to_vec();
            pdu.text = if coding == Coding::Ucs2 {
                let units: Vec<u16> = body
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes(*c))
                    .collect();
                String::from_utf16_lossy(&units)
            } else {
                body.iter().map(|&c| c as char).collect()
            };
        }
    }
    Ok(pdu)
}

/// The most entries read from one listing.
pub const MAX_ENTRIES: usize = 1000;
/// The longest PDU line read (hex digits).
const MAX_HEX: usize = 2 * 400;

/// The fields of a `+CMGL:`/`+CMGR:` line (commas in quotes kept).
fn fields(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    for c in s.chars() {
        match c {
            '"' => q = !q,
            ',' if !q => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|f| f.trim().to_owned()).collect()
}

fn next_pdu(
    lines: &mut std::iter::Peekable<std::str::Lines<'_>>,
    len: Option<usize>,
) -> Result<Pdu, SmsError> {
    while let Some(l) = lines.peek() {
        if l.trim().is_empty() {
            lines.next();
        } else {
            break;
        }
    }
    match lines.peek() {
        Some(l) if !l.trim_start().starts_with('+') => {
            let l = lines.next().unwrap_or_default().trim();
            if l.len() > MAX_HEX {
                return Err(SmsError::Unsupported("a PDU longer than 400 octets"));
            }
            decode_with_len(l, len)
        }
        _ => Err(SmsError::Truncated("listing (no PDU line)")),
    }
}

/// A PDU-mode `AT+CMGL` answer: (index, stat, the PDU).
pub fn parse_cmgl(text: &str) -> Vec<(u32, u8, Result<Pdu, SmsError>)> {
    let mut out = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        if out.len() >= MAX_ENTRIES {
            break;
        }
        let Some(rest) = l.trim().strip_prefix("+CMGL:") else {
            continue;
        };
        let f = fields(rest);
        let (Some(idx), Some(stat)) = (
            f.first().and_then(|x| x.parse().ok()),
            f.get(1).and_then(|x| x.parse().ok()),
        ) else {
            continue;
        };
        let len = f
            .last()
            .and_then(|x| x.parse().ok())
            .filter(|_| f.len() >= 3);
        out.push((idx, stat, next_pdu(&mut lines, len)));
    }
    out
}

/// A PDU-mode `AT+CMGR` answer: (stat, the PDU).
pub fn parse_cmgr(text: &str) -> Option<(u8, Result<Pdu, SmsError>)> {
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        let Some(rest) = l.trim().strip_prefix("+CMGR:") else {
            continue;
        };
        let f = fields(rest);
        let stat = f.first()?.parse().ok()?;
        let len = f
            .last()
            .and_then(|x| x.parse().ok())
            .filter(|_| f.len() >= 2);
        return Some((stat, next_pdu(&mut lines, len)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn hellohello_packs_as_the_spec_says() {
        let s = gsm7_encode("hellohello").unwrap();
        assert_eq!(hex(&pack7(&s, 0)), "E8329BFD4697D9EC37");
        let back = unpack7(&from_hex("E8329BFD4697D9EC37").unwrap(), 0, 10).unwrap();
        assert_eq!(gsm7_decode(&back), "hellohello");
    }

    #[test]
    fn the_27005_deliver_example() {
        let p = decode("07917283010010F5040BC87238880900F10000993092516195800AE8329BFD4697D9EC37")
            .unwrap();
        assert_eq!(p.kind, Kind::Deliver);
        assert_eq!(p.smsc.as_deref(), Some("+27381000015"));
        assert_eq!(p.address, "27838890001");
        assert_eq!(p.text, "hellohello");
        let t = p.timestamp.unwrap();
        assert_eq!(
            (t.year, t.month, t.day, t.hour, t.minute, t.second),
            (99, 3, 29, 15, 16, 59)
        );
        assert_eq!(t.tz_quarters, 8);
        assert_eq!(t.to_string(), "99-03-29 15:16:59 +02:00");
        assert!(p.summary().contains("hellohello"));
    }

    #[test]
    fn a_short_submit() {
        let opts = SubmitOptions {
            validity: None,
            ..Default::default()
        };
        let v = encode_submit(None, "+491701234567", "hellohello", &opts).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].hex, "0001000C9194711032547600000AE8329BFD4697D9EC37");
        assert_eq!(v[0].tpdu_len, v[0].hex.len() / 2 - 1);
        let p = decode(&v[0].hex).unwrap();
        assert_eq!(p.kind, Kind::Submit);
        assert_eq!(p.address, "+491701234567");
        assert_eq!(p.text, "hellohello");
        // with an SMSC, a validity and a report
        let o = SubmitOptions {
            validity: Some(60),
            status_report: true,
            reference: 0,
        };
        let v = encode_submit(Some("+4917212345"), "0123", "x", &o).unwrap();
        let p = decode(&v[0].hex).unwrap();
        assert_eq!(p.smsc.as_deref(), Some("+4917212345"));
        assert!(p.status_report_requested);
        assert_eq!(p.address, "0123");
        assert_eq!(v[0].tpdu_len, v[0].hex.len() / 2 - 7);
    }

    #[test]
    fn validity_octets() {
        assert_eq!(validity_octet(5), 0);
        assert_eq!(validity_octet(720), 143);
        assert_eq!(validity_octet(24 * 60), 167);
        assert_eq!(validity_octet(2 * 1440), 168);
        assert_eq!(validity_octet(100_000_000), 255);
    }

    #[test]
    fn bad_numbers() {
        let o = SubmitOptions::default();
        assert!(matches!(
            encode_submit(None, "", "x", &o),
            Err(SmsError::Empty)
        ));
        assert!(matches!(
            encode_submit(None, "12a", "x", &o),
            Err(SmsError::BadAddress(_))
        ));
        assert!(encode_submit(None, "+", "x", &o).is_err());
    }

    fn roundtrip(text: &str) -> usize {
        let opts = SubmitOptions {
            reference: 7,
            ..Default::default()
        };
        let v = encode_submit(None, "+123", text, &opts).unwrap();
        let mut got = String::new();
        for (i, p) in v.iter().enumerate() {
            let d = decode(&p.hex).unwrap();
            if v.len() > 1 {
                let c = d.concat.unwrap();
                assert_eq!(
                    (c.reference, c.total, c.seq),
                    (7, v.len() as u8, i as u8 + 1)
                );
            }
            got.push_str(&d.text);
        }
        assert_eq!(got, text);
        v.len()
    }

    #[test]
    fn concatenation_boundaries() {
        assert_eq!(roundtrip(&"a".repeat(160)), 1);
        assert_eq!(roundtrip(&"a".repeat(161)), 2);
        assert_eq!(roundtrip(&"a".repeat(306)), 2);
        assert_eq!(roundtrip(&"a".repeat(307)), 3);
        // an escape pair is never split: 152 + "€" would be 154 septets
        let t = format!("{}€{}", "a".repeat(152), "b".repeat(20));
        assert_eq!(roundtrip(&t), 2);
        assert_eq!(roundtrip(&"ж".repeat(70)), 1);
        assert_eq!(roundtrip(&"ж".repeat(71)), 2);
        // a surrogate pair is never split
        let t = format!("{}😀{}", "ж".repeat(66), "ж".repeat(10));
        assert_eq!(roundtrip(&t), 2);
    }

    #[test]
    fn random_round_trips() {
        let pool: Vec<char> = "abcXYZ 0189@£$¥èΔ_ß{}[]~^|\\€\n.?!äöüжß😀中"
            .chars()
            .collect();
        let mut r = Rng(0x1234_5678_9abc_def1);
        for _ in 0..300 {
            let n = (r.next() % 400) as usize;
            let s: String = (0..n)
                .map(|_| pool[(r.next() % pool.len() as u64) as usize])
                .collect();
            if s.is_empty() {
                continue;
            }
            roundtrip(&s);
        }
        let ascii: String = "only ascii {braces} [x] ~ €".into();
        roundtrip(&ascii);
    }

    #[test]
    fn hostile_hex_never_panics() {
        assert_eq!(decode("0"), Err(SmsError::BadHex));
        assert_eq!(decode("zz"), Err(SmsError::BadHex));
        assert_eq!(decode(""), Err(SmsError::Empty));
        assert!(decode("07").is_err());
        assert!(decode("00").is_err());
        assert!(decode("0004").is_err());
        // user data length far beyond the data
        assert!(decode("00040B91947110325476F80000993092516195809FE832").is_err());
        let mut r = Rng(99);
        for _ in 0..5000 {
            let n = (r.next() % 60) as usize;
            let h: String = (0..n).map(|_| format!("{:02X}", r.next() as u8)).collect();
            let _ = decode(&h);
            let _ = decode_with_len(&h, Some(n));
            let _ = parse_cmgl(&format!("+CMGL: 1,0,,{n}\r\n{h}\r\n"));
        }
        let _ = gsm7_decode(&[0x1B]);
        let _ = gsm7_decode(&[0xFF, 0x1B, 0xFF]);
    }

    #[test]
    fn alphanumeric_sender_and_status_report() {
        // TON 0x50, "Test" packed (4 septets -> 4 octets, 7 semi-octets... len 8)
        let sept = gsm7_encode("Test").unwrap();
        let packed = pack7(&sept, 0);
        let mut b = vec![0x00, 0x04, (packed.len() * 2) as u8, 0xD0];
        b.extend_from_slice(&packed);
        b.extend_from_slice(&[0x00, 0x00]);
        b.extend_from_slice(&[0x52, 0x21, 0x10, 0x11, 0x00, 0x00, 0x18]);
        b.push(2);
        b.extend(pack7(&gsm7_encode("hi").unwrap(), 0));
        let p = decode(&hex(&b)).unwrap();
        assert_eq!(p.address, "Test");
        assert_eq!(p.text, "hi");
        assert_eq!(p.timestamp.unwrap().tz_quarters, -1);
        // a status report
        let rep =
            "000206".to_owned() + "0B919471103254F6" + "52211011000000" + "52211011000500" + "00";
        let p = decode(&rep).unwrap();
        assert_eq!(p.kind, Kind::StatusReport);
        assert_eq!(p.reference, Some(6));
        assert_eq!(p.address, "+49170123456");
        assert_eq!(p.status, Some(0));
    }

    #[test]
    fn ucs2_and_8bit_and_class() {
        let v = encode_submit(None, "1", "Привет 😀", &SubmitOptions::default()).unwrap();
        let p = decode(&v[0].hex).unwrap();
        assert_eq!(p.coding, Coding::Ucs2);
        assert_eq!(p.text, "Привет 😀");
        assert_eq!(dcs_coding(0xF4), (Coding::Data8, Some(0), false));
        assert_eq!(dcs_coding(0x10), (Coding::Gsm7, Some(0), false));
        assert_eq!(dcs_coding(0x18), (Coding::Ucs2, Some(0), false));
        assert!(dcs_coding(0x20).2);
    }

    #[test]
    fn listings() {
        let pdu = "07917283010010F5040BC87238880900F10000993092516195800AE8329BFD4697D9EC37";
        let t = format!("+CMGL: 1,1,,23\r\n{pdu}\r\n+CMGL: 4,0,\"x,y\",23\r\n{pdu}\r\n\r\nOK\r\n");
        let v = parse_cmgl(&t);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].0, 1);
        assert_eq!(v[1].0, 4);
        assert_eq!(v[1].2.as_ref().unwrap().text, "hellohello");
        // the length tells that there is no SMSC field
        let tpdu = &pdu[16..];
        let v = parse_cmgl(&format!("+CMGL: 2,1,,{}\n{tpdu}\n", tpdu.len() / 2));
        assert_eq!(v[0].2.as_ref().unwrap().text, "hellohello");
        let (stat, p) = parse_cmgr(&format!("+CMGR: 0,,23\r\n{pdu}\r\nOK")).unwrap();
        assert_eq!(stat, 0);
        assert_eq!(p.unwrap().address, "27838890001");
        // a header with no PDU line after it
        let v = parse_cmgl("+CMGL: 1,1,,23\r\nOK\r\n");
        assert!(v[0].2.is_err());
    }
}
