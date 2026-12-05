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

/// What a message's body line (the line after `+CMT:`, `+CBM:` and a
/// PDU-mode `+CDS:`) starts with as the session hands it on
/// ([`crate::frame::body_follows`]): masked whole, as its header is.
pub const BODY_MARK: &str = "\u{21b3} ";

/// Codes that carry a caller's or a sender's number, or a message.
const PRIVATE: &[&str] = &[
    "+CLIP:", "+CRING:", "+CCWA:", "+COLP:", "+CNUM:", "+CMT:", "+CDS:", "+CMGR:", "+CMGL:",
    "+CBM:", "+CPBR:", "+CPBF:", "+CLCC:", "+CUSD:", "+CSCA:", "\u{21b3}",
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
/// it: [`line`]'s identifiers, cell ids and area codes, every run of
/// [`MIN_NUMBER`]+ digits (a phone number, also written with blanks,
/// dashes, dots, slashes or brackets) masked, and the secret or personal
/// arguments of a command line ([`arguments`]: SIM PINs and PUKs, facility
/// passwords, phonebook entries, message addresses).
pub fn private_line(text: &str) -> String {
    let text = &arguments(text);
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

/// The characters a phone number is written with between its digits.
fn number_separator(c: char) -> bool {
    matches!(c, ' ' | '-' | '.' | '/' | '(' | ')')
}

/// Runs of [`MIN_NUMBER`]+ digits masked (all but the last two), also when
/// written with separators (`+1 555 000 9876`, `(555) 000-9876`: review
/// 0.2.0 privacy L3); the separators stay.
pub fn numbers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            // the run: digits, and separators between digits
            let mut j = i;
            let mut end = i;
            let mut digits = 0;
            while j < chars.len() {
                if chars[j].is_ascii_digit() {
                    digits += 1;
                    j += 1;
                    end = j;
                } else if number_separator(chars[j]) {
                    j += 1;
                } else {
                    break;
                }
            }
            if digits >= MIN_NUMBER {
                let mut left = digits;
                for &c in &chars[i..end] {
                    if c.is_ascii_digit() {
                        out.push(if left > 2 { DOT } else { c });
                        left -= 1;
                    } else {
                        out.push(c);
                    }
                }
            } else {
                out.extend(&chars[i..end]);
            }
            i = end;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// How a command's argument is masked in a journal or a masked export.
#[derive(Clone, Copy)]
enum Arg {
    /// A secret (a PIN, a PUK, a password): every character.
    Secret,
    /// A number or a name: a number's digits but the last two, a text's
    /// every character.
    Person,
}

/// Commands whose arguments are secrets or a person's data, and how each
/// argument (by position) is masked; past the list's end, its last kind.
const ARGUMENTS: &[(&str, &[Option<Arg>])] = &[
    ("+CPIN2", &[Some(Arg::Secret)]),
    ("+CPIN", &[Some(Arg::Secret)]),
    ("^CPIN", &[Some(Arg::Secret)]),
    // facility, old password, new password
    ("+CPWD", &[None, Some(Arg::Secret)]),
    // facility, mode, password, class
    ("+CLCK", &[None, None, Some(Arg::Secret), None]),
    // index, number, type, text
    ("+CPBW", &[None, Some(Arg::Person), None, Some(Arg::Person)]),
    // address (text mode) or length (PDU mode), type
    ("+CMGW", &[Some(Arg::Person), None]),
    ("+CMGS", &[Some(Arg::Person), None]),
];

fn mask_arg(arg: &str, how: Arg) -> String {
    let inner = arg.trim();
    let numeric = inner
        .trim_matches('"')
        .chars()
        .all(|c| c.is_ascii_digit() || c == '+' || number_separator(c));
    let digits = arg.chars().filter(char::is_ascii_digit).count();
    let mut left = digits;
    arg.chars()
        .map(|c| match (how, c) {
            (_, '"') => c,
            (_, c) if c.is_whitespace() && !numeric => c,
            (Arg::Person, c) if numeric && c.is_ascii_digit() => {
                left -= 1;
                if left >= 2 { DOT } else { c }
            }
            (Arg::Person, c) if numeric => c,
            _ => DOT,
        })
        .collect()
}

/// The secret and personal arguments of a command line masked (review
/// 0.2.0 security L1, privacy L3): `AT+CPIN="4711"`, `AT+CPWD="SC",
/// "4711","0815"`, `AT+CLCK="SC",0,"4711"`, `AT+CPBW=1,"+15550009876",
/// 145,"A Name"`, `AT+CMGW="+1 555 000 9876"` - in every command of the
/// line, its name in any case.
pub fn arguments(text: &str) -> String {
    let upper = text.to_ascii_uppercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'scan: while i < text.len() {
        for (name, kinds) in ARGUMENTS {
            if !upper[i..].starts_with(name) {
                continue;
            }
            let after = i + name.len();
            let rest = &text[after..];
            let gap = rest.len() - rest.trim_start().len();
            if !rest[gap..].starts_with('=') || rest[gap..].starts_with("=?") {
                continue;
            }
            let args_at = after + gap + 1;
            // the arguments: to the next unquoted `;` or the end
            let mut end = args_at;
            let mut quoted = false;
            for (k, c) in text[args_at..].char_indices() {
                if c == '"' {
                    quoted = !quoted;
                } else if c == ';' && !quoted {
                    end = args_at + k;
                    break;
                }
                end = args_at + k + c.len_utf8();
            }
            out.push_str(&text[i..args_at]);
            // split at unquoted commas
            let args = &text[args_at..end];
            let mut start = 0;
            let mut index = 0;
            let mut quoted = false;
            let mut pieces = Vec::new();
            for (k, c) in args.char_indices() {
                if c == '"' {
                    quoted = !quoted;
                } else if c == ',' && !quoted {
                    pieces.push(&args[start..k]);
                    start = k + 1;
                }
            }
            pieces.push(&args[start..]);
            for (n, piece) in pieces.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                let kind = kinds.get(index).or(kinds.last()).copied().flatten();
                match kind {
                    Some(how) => out.push_str(&mask_arg(piece, how)),
                    None => out.push_str(piece),
                }
                index += 1;
            }
            i = end;
            continue 'scan;
        }
        let c = text[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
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
