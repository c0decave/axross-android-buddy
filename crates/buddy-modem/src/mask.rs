//! Identifiers masked for the screen: IMEI, IMSI, ICCID and EID (runs of
//! 14 or more digits, an ICCID's trailing `F` included), IMEI-SHA digests
//! (64 hex digits: an IMEI is found from its hash in seconds), and the
//! numbers in call and message codes (`+CLIP:`, `+CMT:`, ...).
//!
//! What is masked is replaced on the way to the screen and to the
//! clipboard only; the answer itself is kept as it came, for Reveal, for
//! Research Mode and for an explicit export.

/// The character a masked digit is shown as.
pub const DOT: char = '•';

/// The least digits of a run taken for an identifier.
pub const MIN_RUN: usize = 14;

/// Codes that carry a caller's or a sender's number, or a message.
const PRIVATE: &[&str] = &[
    "+CLIP:", "+CRING:", "+CCWA:", "+COLP:", "+CNUM:", "+CMT:", "+CDS:", "+CMGR:", "+CMGL:",
    "+CBM:", "+CPBR:", "+CPBF:", "+CLCC:", "+CUSD:", "+CSCA:",
];

/// Whether the line carries a number or a message as a whole (masked
/// whole, its prefix shown).
pub fn private(line: &str) -> Option<&'static str> {
    let u = line.trim_start().to_ascii_uppercase();
    PRIVATE.iter().find(|p| u.starts_with(*p)).copied()
}

/// `line` with its identifiers masked.
pub fn line(line: &str) -> String {
    if let Some(p) = private(line) {
        return format!("{p} {} (masked)", DOT.to_string().repeat(6));
    }
    identifiers(line)
}

/// Whether `text` has anything [`line`] would mask.
pub fn has_identifiers(text: &str) -> bool {
    text.lines().any(|l| line(l) != l)
}

/// Runs of [`MIN_RUN`]+ digits (with an ICCID's trailing F) and 64-digit
/// hex runs masked; all but the last two digits of a run become [`DOT`].
pub fn identifiers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_hexdigit() && (i == 0 || !chars[i - 1].is_ascii_alphanumeric()) {
            // a word of hex digits: how long, and whether all are decimal
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_hexdigit() {
                j += 1;
            }
            let word = &chars[i..j];
            let bounded = j == chars.len() || !chars[j].is_ascii_alphanumeric();
            let decimal = word.iter().take_while(|c| c.is_ascii_digit()).count();
            let iccid_f = decimal + 1 == word.len() && matches!(word[decimal], 'F' | 'f');
            let digits = decimal == word.len() || iccid_f;
            if bounded && ((digits && decimal >= MIN_RUN) || word.len() == 64) {
                let keep = if word.len() == 64 { 0 } else { 2.min(decimal) };
                let hide = word.len() - keep - usize::from(iccid_f);
                for _ in 0..hide {
                    out.push(DOT);
                }
                out.extend(&word[hide..]);
                i = j;
                continue;
            }
            out.extend(word);
            i = j;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Codes that say where the phone is: a cell's id and its area code.
const LOCATION: &[&str] = &[
    "+CREG:",
    "+CGREG:",
    "+CEREG:",
    "+C5GREG:",
    "+QENG:",
    "+CPSI:",
    "+CCINFO:",
    "+CGED:",
    "^MONSC:",
    "^MONNC:",
    "+QCELL:",
    "+XCELLINFO:",
];

/// The registration codes: their quoted fields are the cell's area code
/// and id (the rest - the state, the technology - stays readable).
const REGISTRATION: &[&str] = &["+CREG:", "+CGREG:", "+CEREG:", "+C5GREG:"];

/// The least digits of a run taken for a phone number in privacy mode.
pub const MIN_NUMBER: usize = 7;

/// `line` as privacy mode shows it - and as a journal or a log may hold
/// it: [`line`]'s identifiers, cell ids and area codes, and every run of
/// [`MIN_NUMBER`]+ digits (a phone number) masked.
pub fn private_line(text: &str) -> String {
    let l = line(text);
    let u = l.trim_start().to_ascii_uppercase();
    let l = match LOCATION.iter().find(|p| u.starts_with(*p)) {
        Some(p) if REGISTRATION.contains(p) => quoted_masked(&l),
        Some(p) => format!("{p} {} (cell masked)", DOT.to_string().repeat(6)),
        None => l,
    };
    numbers(&l)
}

/// [`private_line`] for every line of `text`.
pub fn private_text(text: &str) -> String {
    text.split('\n')
        .map(private_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The quoted fields of a line masked (`"00C3"` is `"••••"`).
fn quoted_masked(l: &str) -> String {
    let mut out = String::with_capacity(l.len());
    let mut quoted = false;
    for c in l.chars() {
        if c == '"' {
            quoted = !quoted;
            out.push(c);
        } else if quoted {
            out.push(DOT);
        } else {
            out.push(c);
        }
    }
    out
}

/// Runs of [`MIN_NUMBER`]+ digits masked (all but the last two).
pub fn numbers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j - i >= MIN_NUMBER {
                for _ in i..j - 2 {
                    out.push(DOT);
                }
                out.extend(&chars[j - 2..j]);
            } else {
                out.extend(&chars[i..j]);
            }
            i = j;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// What an answer of a sensitive command is shown as until revealed.
pub fn hidden(lines: usize) -> String {
    format!(
        "{} sensitive answer: {lines} line(s) hidden - Reveal shows it",
        DOT.to_string().repeat(3)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imei_imsi_iccid_eid_and_digests() {
        // IMEI (15), IMEISV (16), IMSI (15), ICCID (19 + F, 20), EID (32)
        let dots = |n: usize| DOT.to_string().repeat(n);
        assert_eq!(identifiers("356938035643809"), format!("{}09", dots(13)));
        assert_eq!(
            identifiers("+CGSN: \"3569380356438091\""),
            format!("+CGSN: \"{}91\"", dots(14))
        );
        assert_eq!(identifiers("262011234567890"), format!("{}90", dots(13)));
        assert_eq!(
            identifiers("+ICCID: 8949020000012345678F"),
            format!("+ICCID: {}78F", dots(17))
        );
        assert_eq!(
            identifiers("89490200000123456789"),
            format!("{}89", dots(18))
        );
        let eid = "89049032123451234512345678901234";
        assert!(!identifiers(eid).contains("8904"));
        // the IMEI-SHA (the research docs' format: no space after the colon)
        let sha = format!("+GOOGGETIMEISHA:{}", "ab".repeat(32));
        assert_eq!(identifiers(&sha), format!("+GOOGGETIMEISHA:{}", dots(64)));
    }

    #[test]
    fn what_is_not_an_identifier_stays() {
        for t in [
            "+CSQ: 18,99",
            "+CREG: 2,1,\"00C3\",\"0000A1B2\",7",
            "+COPS: 0,2,\"26201\",7",
            "1234567890123",
            "g5300q-241205-250127-B-12973597",
            "abcdef12345678901234567",
            "OK",
        ] {
            assert_eq!(identifiers(t), t, "{t}");
        }
    }

    #[test]
    fn privacy_mode_masks_cells_and_numbers() {
        assert_eq!(
            private_line("+CREG: 2,1,\"00C3\",\"0000A1B2\",7"),
            "+CREG: 2,1,\"••••\",\"••••••••\",7"
        );
        assert_eq!(
            private_line("+CEREG: 1,\"1A2B\",\"01A2B3C4\",7"),
            "+CEREG: 1,\"••••\",\"••••••••\",7"
        );
        assert!(
            private_line("+QENG: \"servingcell\",\"NOCONN\",\"LTE\",\"FDD\",262,01,1A2B3C4,123")
                .ends_with("(cell masked)")
        );
        assert_eq!(
            private_line("AT+CMGS=\"+4915112345678\""),
            "AT+CMGS=\"+•••••••••••78\""
        );
        assert_eq!(private_line("ATD+4930123456;"), "ATD+••••••••56;");
        assert!(!private_line("+CNUM: \"\",\"+4917012345\",145").contains("4917"));
        assert!(!private_line("356938035643809").contains("3569"));
        // what is not private stays
        for t in [
            "+CSQ: 18,99",
            "+COPS: 0,2,\"26201\",7",
            "OK",
            "AT+CUSD=1,\"*100#\"",
        ] {
            assert_eq!(private_line(t), t);
        }
        assert_eq!(private_text("a\n+CREG: 0"), "a\n+CREG: 0");
    }

    #[test]
    fn calls_and_messages_are_masked_whole() {
        assert_eq!(
            line("+CLIP: \"+491701234567\",145"),
            "+CLIP: •••••• (masked)"
        );
        assert_eq!(line("+CMT: ,24"), "+CMT: •••••• (masked)");
        assert!(private("RING").is_none());
        assert!(has_identifiers("x\n356938035643809"));
        assert!(!has_identifiers("+CSQ: 1,2"));
    }
}
