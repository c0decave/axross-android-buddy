//! The export formats, written by hand (no crate): the "SMS Backup &
//! Restore" XML, CSV (RFC 4180, cells that a spreadsheet would take as a
//! formula defused), a readable HTML page (no script, nothing loaded from
//! anywhere but the export's own folder), vCard 3.0 and 4.0 - and a vCard
//! reader, so an export is read back and counted before it is called
//! done.

use std::io::{self, Write};

use super::xml::attr;
use super::{ExContact, ExMessage, MsgKind};

// --- base64 -------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

// --- SMS Backup & Restore -------------------------------------------------------

/// Android's SMS `type` for a box name.
pub fn sms_type(folder: &str) -> u8 {
    match folder {
        "inbox" => 1,
        "sent" => 2,
        "draft" => 3,
        "outbox" => 4,
        "failed" => 5,
        "queued" => 6,
        _ => 0,
    }
}

/// The box name for Android's SMS `type`.
pub fn sms_folder(t: u8) -> Option<&'static str> {
    Some(match t {
        1 => "inbox",
        2 => "sent",
        3 => "draft",
        4 => "outbox",
        5 => "failed",
        6 => "queued",
        _ => return None,
    })
}

/// Android's MMS `msg_box` for a box name (Telephony.BaseMmsColumns: a
/// queued MMS waits in the outbox, a failed one has its own box - review
/// 0.2.0 correctness I6).
pub fn mms_box(folder: &str) -> u8 {
    match folder {
        "inbox" => 1,
        "sent" => 2,
        "draft" => 3,
        "outbox" | "queued" => 4,
        "failed" => 5,
        _ => 1,
    }
}

/// The PDU address type of a role (PduHeaders FROM, TO, CC, BCC).
fn addr_type(role: &str) -> u32 {
    match role {
        "from" => 137,
        "cc" => 130,
        "bcc" => 129,
        _ => 151,
    }
}

fn b(v: bool) -> u8 {
    u8::from(v)
}

fn or_null(s: &str) -> String {
    if s.is_empty() { "null".into() } else { attr(s) }
}

/// The document's head: `<smses count=…>`.
pub fn sbr_head(w: &mut dyn Write, count: usize, backup_date_ms: u64) -> io::Result<()> {
    write!(
        w,
        "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>\n\
         <!-- Written by axross-android-buddy: personal data (messages, numbers, names). Keep it private. -->\n\
         <smses count=\"{count}\" backup_set=\"axross-buddy-{backup_date_ms}\" backup_date=\"{backup_date_ms}\" type=\"full\">\n"
    )
}

pub fn sbr_tail(w: &mut dyn Write) -> io::Result<()> {
    w.write_all(b"</smses>\n")
}

/// One message as SMS Backup & Restore writes it. `name`: the contact's
/// name for its address ("(Unknown)" when none); `data`: an MMS part's
/// bytes by its index in `m.parts` (None: not put in the file).
pub fn sbr_message(
    w: &mut dyn Write,
    m: &ExMessage,
    name: &str,
    data: &mut dyn FnMut(usize) -> Option<Vec<u8>>,
) -> io::Result<()> {
    let readable = crate::backup::utc_text((m.date / 1000) as i64);
    let name = if name.is_empty() { "(Unknown)" } else { name };
    match m.kind {
        MsgKind::Sms => writeln!(
            w,
            "  <sms protocol=\"0\" address=\"{}\" date=\"{}\" type=\"{}\" subject=\"null\" body=\"{}\" toa=\"null\" sc_toa=\"null\" service_center=\"null\" read=\"{}\" status=\"{}\" locked=\"{}\" date_sent=\"{}\" sub_id=\"{}\" readable_date=\"{}\" contact_name=\"{}\" />",
            attr(&m.address),
            m.date,
            sms_type(&m.folder),
            attr(&m.body),
            b(m.read),
            match m.status.as_str() {
                "complete" => 0,
                "pending" => 32,
                "failed" => 64,
                _ => -1,
            },
            b(m.locked),
            m.date_sent,
            m.sub_id,
            attr(&readable),
            attr(name),
        ),
        MsgKind::Mms => {
            let addresses: Vec<&str> = m.addrs.iter().map(|(a, _)| a.as_str()).collect();
            let sent = matches!(m.folder.as_str(), "sent" | "outbox" | "queued" | "failed");
            writeln!(
                w,
                "  <mms date=\"{}\" ct_t=\"application/vnd.wap.multipart.related\" msg_box=\"{}\" rr=\"null\" sub=\"{}\" read_status=\"null\" seen=\"{}\" m_id=\"null\" sub_cs=\"null\" resp_st=\"null\" retr_st=\"null\" d_tm=\"null\" text_only=\"{}\" exp=\"null\" locked=\"{}\" st=\"null\" retr_txt_cs=\"null\" ct_cls=\"null\" read=\"{}\" m_type=\"{}\" date_sent=\"{}\" sub_id=\"{}\" ct_l=\"null\" tr_id=\"null\" m_size=\"null\" v=\"18\" address=\"{}\" readable_date=\"{}\" contact_name=\"{}\">",
                m.date,
                mms_box(&m.folder),
                m.subject.as_deref().map_or_else(|| "null".into(), attr),
                b(m.seen),
                b(m.parts.is_empty()),
                b(m.locked),
                b(m.read),
                m.m_type.unwrap_or(if sent { 128 } else { 132 }),
                m.date_sent / 1000,
                m.sub_id,
                attr(&addresses.join("~")),
                attr(&readable),
                attr(name),
            )?;
            w.write_all(b"    <parts>\n")?;
            let mut seq = 0;
            if !m.body.is_empty() {
                writeln!(
                    w,
                    "      <part seq=\"{seq}\" ct=\"text/plain\" name=\"null\" chset=\"106\" cd=\"null\" fn=\"null\" cid=\"&lt;text{seq}&gt;\" cl=\"text{seq}.txt\" ctt_s=\"null\" ctt_t=\"null\" text=\"{}\" />",
                    attr(&m.body)
                )?;
                seq += 1;
            }
            for (k, p) in m.parts.iter().enumerate() {
                let cl = if p.name.is_empty() {
                    format!("part{}", p.part_id)
                } else {
                    p.name.clone()
                };
                write!(
                    w,
                    "      <part seq=\"{seq}\" ct=\"{}\" name=\"{}\" chset=\"null\" cd=\"null\" fn=\"null\" cid=\"&lt;{}&gt;\" cl=\"{}\" ctt_s=\"null\" ctt_t=\"null\" text=\"null\"",
                    or_null(&p.mime),
                    or_null(&p.name),
                    attr(&cl),
                    attr(&cl),
                )?;
                if let Some(d) = data(k) {
                    write!(w, " data=\"{}\"", base64(&d))?;
                }
                w.write_all(b" />\n")?;
                seq += 1;
            }
            w.write_all(b"    </parts>\n    <addrs>\n")?;
            for (a, role) in &m.addrs {
                writeln!(
                    w,
                    "      <addr address=\"{}\" type=\"{}\" charset=\"106\" />",
                    attr(a),
                    addr_type(role)
                )?;
            }
            w.write_all(b"    </addrs>\n  </mms>\n")
        }
    }
}

// --- CSV ----------------------------------------------------------------------------

/// One CSV cell (RFC 4180): quoted when it holds a comma, a quote or a
/// line break; a cell a spreadsheet would run as a formula (`=`, `@`, a
/// tab or a carriage return first, or `+` / `-` not followed by a phone
/// number) gets a `'` in front.
pub fn csv_cell(s: &str) -> String {
    let numberish = |t: &str| {
        !t.is_empty()
            && t.chars()
                .all(|c| c.is_ascii_digit() || " ()-./".contains(c))
    };
    let risky = match s.chars().next() {
        Some('=' | '@' | '\t' | '\r') => true,
        Some('+' | '-') => !numberish(&s[1..]),
        _ => false,
    };
    let s = if risky { format!("'{s}") } else { s.to_owned() };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

pub fn csv_row(w: &mut dyn Write, cells: &[&str]) -> io::Result<()> {
    let line: Vec<String> = cells.iter().map(|c| csv_cell(c)).collect();
    w.write_all(line.join(",").as_bytes())?;
    w.write_all(b"\r\n")
}

// --- HTML ----------------------------------------------------------------------------

/// Text for HTML: the specials as entities, the controls (but line breaks)
/// and direction overrides left out.
pub fn html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' => out.push_str("<br>"),
            c if buddy_adb::text::is_hidden(c) || c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A relative link in the export's folder: each part percent-encoded.
pub fn href(rel: &str) -> String {
    let mut out = String::new();
    for b in rel.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub const HTML_HEAD: &str = "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src 'self' data: file:; media-src 'self' file:; style-src 'unsafe-inline'\">\n\
<meta name=\"referrer\" content=\"no-referrer\">\n<title>Messages</title>\n<style>\n\
body{font:15px/1.45 system-ui,sans-serif;margin:0 auto;max-width:56rem;padding:1rem;background:#fafafa;color:#1c1c1c}\n\
.notice{border:1px solid #c80;background:#fff6e0;padding:.6rem .8rem;border-radius:6px}\n\
h2{margin-top:2rem;border-bottom:1px solid #ccc;padding-bottom:.3rem}\n\
.m{max-width:75%;margin:.35rem 0;padding:.45rem .7rem;border-radius:12px;background:#e8e8ee;white-space:normal;overflow-wrap:anywhere}\n\
.out{margin-left:auto;background:#d4ecff}\n.meta{font-size:12px;color:#555}\nimg{max-width:100%;max-height:20rem;display:block;margin-top:.3rem}\n\
@media (prefers-color-scheme: dark){body{background:#151515;color:#e6e6e6}.m{background:#2a2a30}.out{background:#1d3a52}.meta{color:#aaa}.notice{background:#3a2c10;border-color:#a70}}\n\
</style></head><body>\n";

// --- vCard -------------------------------------------------------------------------------

/// A text value escaped for vCard (backslash, comma, semicolon, line breaks).
fn vtext(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A content line folded at 75 octets (a continuation starts with a
/// space), never inside a character; CRLF after.
fn vline(w: &mut dyn Write, line: &str) -> io::Result<()> {
    let mut start = 0;
    let mut first = true;
    while start < line.len() {
        let room = if first { 75 } else { 74 };
        let mut end = (start + room).min(line.len());
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        if !first {
            w.write_all(b" ")?;
        }
        w.write_all(&line.as_bytes()[start..end])?;
        w.write_all(b"\r\n")?;
        start = end;
        first = false;
    }
    if line.is_empty() {
        w.write_all(b"\r\n")?;
    }
    Ok(())
}

/// A type as a vCard TYPE parameter (3.0 upper case, 4.0 lower case); a
/// custom label as `X-<label>` (Android's importer takes it as the label).
fn tel_types(kind: &str, label: &str, v4: bool) -> String {
    let t = match kind {
        "mobile" => "CELL",
        "home" => "HOME",
        "work" => "WORK",
        "main" => "VOICE",
        "fax_work" => "WORK,FAX",
        "fax_home" => "HOME,FAX",
        "pager" | "work_pager" => "PAGER",
        "custom" if !label.is_empty() => {
            let l: String = label
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .take(30)
                .collect();
            if l.is_empty() {
                "VOICE"
            } else {
                return format!("X-{l}");
            }
        }
        _ => "VOICE",
    };
    if v4 { t.to_ascii_lowercase() } else { t.into() }
}

/// The contacts as vCards (3.0 or 4.0).
pub fn vcards(w: &mut dyn Write, contacts: &[ExContact], v4: bool) -> io::Result<()> {
    for c in contacts {
        vline(w, "BEGIN:VCARD")?;
        vline(w, if v4 { "VERSION:4.0" } else { "VERSION:3.0" })?;
        let name = if c.name.is_empty() {
            c.numbers
                .first()
                .map(|n| n.number.clone())
                .unwrap_or_default()
        } else {
            c.name.clone()
        };
        vline(w, &format!("FN:{}", vtext(&name)))?;
        vline(w, &format!("N:;{};;;", vtext(&c.name)))?;
        for n in &c.numbers {
            let t = tel_types(&n.kind, &n.label, v4);
            vline(w, &format!("TEL;TYPE={t}:{}", vtext(&n.number)))?;
        }
        if c.starred {
            vline(w, "CATEGORIES:starred")?;
        }
        vline(w, "END:VCARD")?;
    }
    Ok(())
}

/// One vCard as read back: its version, name and numbers (with types).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Card {
    pub version: String,
    pub name: String,
    pub tels: Vec<(String, String)>,
    pub starred: bool,
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut esc = false;
    for c in s.chars() {
        if esc {
            out.push(match c {
                'n' | 'N' => '\n',
                c => c,
            });
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else {
            out.push(c);
        }
    }
    out
}

/// vCards read (lines unfolded, values unescaped): what an export holds.
/// Err on a card that is not closed, or a line outside a card.
pub fn read_vcards(text: &str) -> Result<Vec<Card>, String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(cont) = raw.strip_prefix([' ', '\t']) {
            match lines.last_mut() {
                Some(l) => l.push_str(cont),
                None => return Err("a continuation line first".into()),
            }
        } else if !raw.is_empty() {
            lines.push(raw.to_owned());
        }
    }
    let mut out = Vec::new();
    let mut cur: Option<Card> = None;
    for l in lines {
        let (head, value) = l
            .split_once(':')
            .ok_or(format!("a line without ':' ({l})"))?;
        let mut params = head.split(';');
        let prop = params.next().unwrap_or("").to_ascii_uppercase();
        match (prop.as_str(), cur.as_mut()) {
            ("BEGIN", None) if value.eq_ignore_ascii_case("VCARD") => cur = Some(Card::default()),
            ("END", Some(_)) if value.eq_ignore_ascii_case("VCARD") => {
                let c = cur.take().unwrap_or_default();
                if c.version.is_empty() {
                    return Err("a card without VERSION".into());
                }
                out.push(c);
            }
            ("VERSION", Some(c)) => c.version = value.to_owned(),
            ("FN", Some(c)) => c.name = unescape(value),
            ("TEL", Some(c)) => {
                let t = params
                    .filter_map(|p| p.split_once('='))
                    .filter(|(k, _)| k.eq_ignore_ascii_case("TYPE"))
                    .map(|(_, v)| v.to_ascii_uppercase())
                    .collect::<Vec<_>>()
                    .join(",");
                c.tels.push((unescape(value), t));
            }
            ("CATEGORIES", Some(c)) => c.starred = value.split(',').any(|v| v == "starred"),
            (_, Some(_)) => {}
            (p, None) => return Err(format!("{p} outside a card")),
        }
    }
    if cur.is_some() {
        return Err("the last card is not closed".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mms_boxes_as_android_numbers_them() {
        // (review 0.2.0 correctness I6: a failed or queued MMS is no inbox
        // message)
        assert_eq!(
            ["inbox", "sent", "draft", "outbox", "queued", "failed"].map(mms_box),
            [1, 2, 3, 4, 4, 5]
        );
    }

    #[test]
    fn base64_matches_the_decoder() {
        assert_eq!(base64(b""), "");
        for d in [
            &b"f"[..],
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0, 255, 128, 7],
        ] {
            let e = base64(d);
            assert_eq!(crate::update::base64_decode(&e).as_deref(), Some(d), "{e}");
        }
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn csv_cells() {
        assert_eq!(csv_cell("plain"), "plain");
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_cell("say \"hi\"\nok"), "\"say \"\"hi\"\"\nok\"");
        assert_eq!(csv_cell("=1+1"), "'=1+1");
        assert_eq!(csv_cell("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(csv_cell("+15555215554"), "+15555215554");
        assert_eq!(csv_cell("+1 (555) 521-5554"), "+1 (555) 521-5554");
        assert_eq!(csv_cell("-cmd|' /C calc'!A0"), "'-cmd|' /C calc'!A0");
        assert_eq!(csv_cell("+HYPERLINK(1)"), "'+HYPERLINK(1)");
    }

    #[test]
    fn html_is_escaped() {
        assert_eq!(
            html("<script>a&b\"</script>\n\u{202E}x"),
            "&lt;script&gt;a&amp;b&quot;&lt;/script&gt;<br>x"
        );
        assert_eq!(
            href("attachments/12-a b#.jpg"),
            "attachments/12-a%20b%23.jpg"
        );
    }

    #[test]
    fn vcard_lines_fold_and_unfold() {
        let long = "Ä".repeat(100);
        let mut v = Vec::new();
        vline(&mut v, &format!("FN:{long}")).unwrap();
        let t = String::from_utf8(v).unwrap();
        assert!(t.split("\r\n").all(|l| l.len() <= 75), "{t}");
        let cards =
            read_vcards(&format!("BEGIN:VCARD\r\nVERSION:3.0\r\n{t}END:VCARD\r\n")).unwrap();
        assert_eq!(cards[0].name, long);
    }
}
