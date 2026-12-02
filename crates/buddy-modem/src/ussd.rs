//! USSD for `AT+CUSD` (27.007 7.15, 23.038 5): a code as the request
//! string (as text, or packed GSM 7-bit in hex), and the network's
//! `+CUSD:` answers decoded by their data coding scheme.
//!
//! A USSD code can cost money or change a subscription: the window sends
//! one only after a confirmation. This module is the codec only.

use std::fmt;

use crate::sms::{gsm7_decode, gsm7_encode, pack7, unpack7};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UssdError {
    /// Nothing, or more than 182 characters.
    Length,
    /// A character a USSD code does not have.
    BadChar(char),
}

impl fmt::Display for UssdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UssdError::Length => f.write_str("a USSD code has 1 to 182 characters"),
            UssdError::BadChar(c) => write!(f, "{c:?} is not part of a USSD code (0-9 * # +)"),
        }
    }
}

impl std::error::Error for UssdError {}

/// How the modem takes the request string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CusdMode {
    /// The code as text (most modems, `AT+CSCS="GSM"` or `"IRA"`).
    Text,
    /// Packed GSM 7-bit in hex (Qualcomm and some others).
    PackedGsm7,
}

fn check(code: &str) -> Result<(), UssdError> {
    let n = code.chars().count();
    if n == 0 || n > 182 {
        return Err(UssdError::Length);
    }
    if let Some(c) = code
        .chars()
        .find(|c| !(c.is_ascii_digit() || matches!(c, '*' | '#' | '+')))
    {
        return Err(UssdError::BadChar(c));
    }
    Ok(())
}

/// The request string for `code`: the code itself, or packed GSM 7-bit
/// as upper-case hex.
pub fn encode_request(code: &str, packed_gsm7: bool) -> Result<String, UssdError> {
    check(code)?;
    if !packed_gsm7 {
        return Ok(code.to_owned());
    }
    // (every allowed character is in the default alphabet)
    let sept = gsm7_encode(code).ok_or(UssdError::BadChar('?'))?;
    Ok(pack7(&sept, 0).iter().map(|b| format!("{b:02X}")).collect())
}

/// The whole command: `AT+CUSD=1,"<request>",15`.
pub fn command(code: &str, mode: CusdMode) -> Result<String, UssdError> {
    let r = encode_request(code, mode == CusdMode::PackedGsm7)?;
    Ok(format!("AT+CUSD=1,\"{r}\",15"))
}

/// A `+CUSD:` answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cusd {
    pub status: u8,
    pub text: Option<String>,
    pub dcs: Option<u8>,
}

impl Cusd {
    /// What `<m>` means (27.007).
    pub fn meaning(&self) -> &'static str {
        match self.status {
            0 => "no further action required",
            1 => "further action required (the network waits for an answer)",
            2 => "ended by the network",
            3 => "another local client has answered",
            4 => "operation not supported",
            5 => "the network timed out",
            _ => "unknown status",
        }
    }
}

/// The alphabet a CBS/USSD data coding scheme names (23.038 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Alpha {
    Gsm7,
    Data8,
    Ucs2,
}

fn alphabet(dcs: u8) -> Alpha {
    let general = |d: u8| match d & 0x0C {
        0x04 => Alpha::Data8,
        0x08 => Alpha::Ucs2,
        _ => Alpha::Gsm7,
    };
    match dcs >> 4 {
        0x1 if dcs == 0x11 => Alpha::Ucs2,
        0x4..=0x7 | 0x9 => general(dcs),
        0xF if dcs & 0x04 != 0 => Alpha::Data8,
        _ => Alpha::Gsm7,
    }
}

fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || !s.len().is_multiple_of(2) || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// Packed GSM 7-bit in hex, when it decodes to readable text; None when
/// the string is better read as it is.
fn packed_text(s: &str) -> Option<String> {
    if s.len() < 4 {
        return None;
    }
    let b = hex_bytes(s)?;
    let mut count = b.len() * 8 / 7;
    // (7 spare bits at the end are a padding CR, or nothing)
    if b.len() * 8 % 7 == 0 && count > 0 {
        let sept = unpack7(&b, 0, count)?;
        if sept.last() == Some(&0x0D) {
            count -= 1;
        }
    }
    let sept = unpack7(&b, 0, count)?;
    let text = gsm7_decode(&sept);
    let text = text.trim_end_matches(['@', '\r']).to_owned();
    let total = text.chars().count();
    if total == 0 {
        return None;
    }
    let plain = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || " .,:;!?-+*#()/%'\"\n\r".contains(*c))
        .count();
    let controls = text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\r');
    (!controls && plain * 10 >= total * 8).then_some(text)
}

fn decode_string(s: &str, dcs: Option<u8>) -> String {
    match dcs.map(alphabet) {
        Some(Alpha::Ucs2) => match hex_bytes(s) {
            Some(b) => {
                let u: Vec<u16> = b
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes(*c))
                    .collect();
                let t = String::from_utf16_lossy(&u);
                // (0x11: the first character is the language)
                if dcs == Some(0x11) {
                    t.chars().skip(1).collect()
                } else {
                    t
                }
            }
            None => s.to_owned(),
        },
        Some(Alpha::Data8) => match hex_bytes(s) {
            Some(b) => b.iter().map(|&c| c as char).collect(),
            None => s.to_owned(),
        },
        _ => packed_text(s).unwrap_or_else(|| s.to_owned()),
    }
}

/// A `+CUSD: <m>[,<str>[,<dcs>]]` line.
pub fn parse_cusd(line: &str) -> Option<Cusd> {
    let rest = line.trim().strip_prefix("+CUSD:")?.trim();
    let mut fields: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    for c in rest.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                was_quoted = true;
            }
            ',' if !quoted => {
                fields.push(std::mem::take(&mut cur));
                was_quoted = false;
            }
            _ => cur.push(c),
        }
    }
    fields.push(if was_quoted {
        cur
    } else {
        cur.trim().to_owned()
    });
    let status: u8 = fields.first()?.trim().parse().ok()?;
    let dcs = fields.get(2).and_then(|d| d.trim().parse().ok());
    let text = fields
        .get(1)
        .filter(|s| !s.is_empty())
        .map(|s| decode_string(s, dcs));
    Some(Cusd { status, text, dcs })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(encode_request("*100#", true).unwrap(), "AA180C3602");
        assert_eq!(encode_request("*100#", false).unwrap(), "*100#");
        assert_eq!(
            command("*100#", CusdMode::Text).unwrap(),
            "AT+CUSD=1,\"*100#\",15"
        );
        assert_eq!(
            command("*100#", CusdMode::PackedGsm7).unwrap(),
            "AT+CUSD=1,\"AA180C3602\",15"
        );
        assert_eq!(encode_request("", false), Err(UssdError::Length));
        assert_eq!(
            encode_request(&"1".repeat(183), false),
            Err(UssdError::Length)
        );
        assert_eq!(encode_request("*1\"#", false), Err(UssdError::BadChar('"')));
        assert_eq!(
            encode_request("*1\r#", false),
            Err(UssdError::BadChar('\r'))
        );
        assert_eq!(encode_request("*1a#", true), Err(UssdError::BadChar('a')));
    }

    #[test]
    fn answers() {
        let c = parse_cusd("+CUSD: 0,\"Your balance is 5.00 EUR\",15").unwrap();
        assert_eq!(c.status, 0);
        assert_eq!(c.text.as_deref(), Some("Your balance is 5.00 EUR"));
        assert_eq!(c.dcs, Some(15));
        assert_eq!(c.meaning(), "no further action required");
        // packed GSM 7-bit in hex
        let hex: String = pack7(&gsm7_encode("Balance: 12.50").unwrap(), 0)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect();
        let c = parse_cusd(&format!("+CUSD: 1,\"{hex}\",15")).unwrap();
        assert_eq!(c.text.as_deref(), Some("Balance: 12.50"));
        assert_eq!(c.status, 1);
        // UCS2
        let c = parse_cusd("+CUSD: 2,\"004200E4006C\",72").unwrap();
        assert_eq!(c.text.as_deref(), Some("Bäl"));
        assert_eq!(c.meaning(), "ended by the network");
        // plain digits stay as they are
        let c = parse_cusd("+CUSD: 0,\"1234\",15").unwrap();
        assert_eq!(c.text.as_deref(), Some("1234"));
        // status only
        let c = parse_cusd("+CUSD: 4").unwrap();
        assert_eq!(c.text, None);
        assert_eq!(c.dcs, None);
        assert!(parse_cusd("+CSQ: 1,2").is_none());
        assert!(parse_cusd("+CUSD: x").is_none());
    }

    #[test]
    fn hostile_answers_never_panic() {
        for l in [
            "+CUSD:",
            "+CUSD: 0,\"",
            "+CUSD: 0,\"ABC\",72",
            "+CUSD: 0,\"ZZ\",68",
            "+CUSD: 300,\"x\",999",
            "+CUSD: 0,\"FFFFFFFF\",15",
            "+CUSD: 0,,15",
        ] {
            let _ = parse_cusd(l);
        }
    }
}
