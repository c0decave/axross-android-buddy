//! A small XML reader for the exports: strict, to check what this program
//! wrote (well-formed XML 1.0: one root, every tag closed in order, every
//! attribute quoted and once, entities known, only characters XML
//! allows), and lenient, to read an "SMS Backup & Restore" file for a
//! restore (that app writes characters outside the BMP as two numeric
//! references, one per UTF-16 half - joined again here). No DTDs, no
//! external entities: nothing is ever fetched or expanded beyond the five
//! predefined entities and numeric references.

/// One element's start (or an empty element), with its attributes in
/// order, decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    /// The path of open elements above it (their names).
    pub depth: usize,
    pub parent: Option<String>,
}

impl Element {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
}

/// Whether a character may stand in an XML 1.0 document.
pub fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn name_char(c: char, first: bool) -> bool {
    c.is_alphabetic()
        || c == '_'
        || c == ':'
        || (!first && (c.is_numeric() || c == '-' || c == '.'))
}

/// Decodes the entities of a text or an attribute value. `lenient`: a
/// pair of numeric references that are the two UTF-16 halves of one
/// character is taken as that character (SMS Backup & Restore writes
/// emoji so).
fn decode(s: &str, lenient: bool) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    let mut high: Option<u32> = None;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        if i > 0 && high.is_some() {
            return Err("half a character (a lone UTF-16 surrogate reference)".into());
        }
        rest = &rest[i + 1..];
        let end = rest.find(';').ok_or("an entity without its ';'")?;
        let ent = &rest[..end];
        rest = &rest[end + 1..];
        let c: u32 = match ent {
            "amp" => '&' as u32,
            "lt" => '<' as u32,
            "gt" => '>' as u32,
            "quot" => '"' as u32,
            "apos" => '\'' as u32,
            e if e.starts_with("#x") => {
                u32::from_str_radix(&e[2..], 16).map_err(|_| format!("a bad reference &{e};"))?
            }
            e if e.starts_with('#') => e[1..]
                .parse::<u32>()
                .map_err(|_| format!("a bad reference &{e};"))?,
            e => return Err(format!("an unknown entity &{e};")),
        };
        if (0xD800..0xDC00).contains(&c) && lenient {
            if high.replace(c).is_some() {
                return Err("half a character (a lone UTF-16 surrogate reference)".into());
            }
            continue;
        }
        let c = if (0xDC00..0xE000).contains(&c) && lenient {
            let h = high
                .take()
                .ok_or("half a character (a lone UTF-16 surrogate)")?;
            0x10000 + ((h - 0xD800) << 10) + (c - 0xDC00)
        } else {
            if high.is_some() {
                return Err("half a character (a lone UTF-16 surrogate reference)".into());
            }
            c
        };
        let ch = char::from_u32(c).ok_or(format!("a reference to no character ({c})"))?;
        if !xml_char(ch) && !lenient {
            return Err(format!(
                "a reference to a character XML refuses (U+{c:04X})"
            ));
        }
        out.push(ch);
    }
    if high.is_some() {
        return Err("half a character (a lone UTF-16 surrogate reference)".into());
    }
    out.push_str(rest);
    Ok(out)
}

/// Reads a document: each element's start, in order. Err says what is not
/// well-formed (and where, as a byte offset).
pub fn elements(doc: &str, lenient: bool) -> Result<Vec<Element>, String> {
    let mut out = Vec::new();
    each_element(doc, lenient, &mut |e| {
        out.push(e);
        Ok(())
    })?;
    Ok(out)
}

/// As [`elements`], each element handed to `f` as it is read (a large
/// file is never held twice).
pub fn each_element(
    doc: &str,
    lenient: bool,
    f: &mut dyn FnMut(Element) -> Result<(), String>,
) -> Result<(), String> {
    let at = |i: usize, w: &str| format!("not well-formed XML at byte {i}: {w}");
    if let Some((i, c)) = doc.char_indices().find(|(_, c)| !xml_char(*c)) {
        return Err(at(
            i,
            &format!("a character XML refuses (U+{:04X})", c as u32),
        ));
    }
    let b = doc.as_bytes();
    let mut i = 0;
    let mut stack: Vec<String> = Vec::new();
    let mut root_seen = false;
    // (a declaration only first)
    if doc.starts_with("<?xml") {
        let end = doc
            .find("?>")
            .ok_or_else(|| at(0, "the declaration is not closed"))?;
        i = end + 2;
    }
    while i < b.len() {
        if b[i] != b'<' {
            let next = doc[i..].find('<').map_or(b.len(), |n| i + n);
            let text = &doc[i..next];
            if stack.is_empty() && !text.trim().is_empty() {
                return Err(at(i, "text outside the root element"));
            }
            if text.contains('>') && text.contains("]]>") {
                return Err(at(i, "']]>' in text"));
            }
            decode(text, lenient).map_err(|w| at(i, &w))?;
            i = next;
            continue;
        }
        let rest = &doc[i..];
        if rest.starts_with("<!--") {
            let end = rest
                .find("-->")
                .ok_or_else(|| at(i, "a comment is not closed"))?;
            if rest[4..end].contains("--") {
                return Err(at(i, "'--' in a comment"));
            }
            i += end + 3;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            if stack.is_empty() {
                return Err(at(i, "CDATA outside the root element"));
            }
            let end = rest
                .find("]]>")
                .ok_or_else(|| at(i, "CDATA is not closed"))?;
            i += end + 3;
            continue;
        }
        if rest.starts_with("<!") {
            return Err(at(i, "a DOCTYPE or declaration (not taken)"));
        }
        if rest.starts_with("<?") {
            let end = rest
                .find("?>")
                .ok_or_else(|| at(i, "an instruction is not closed"))?;
            i += end + 2;
            continue;
        }
        if let Some(r) = rest.strip_prefix("</") {
            let end = r
                .find('>')
                .ok_or_else(|| at(i, "an end tag is not closed"))?;
            let name = r[..end].trim_end();
            match stack.pop() {
                Some(open) if open == name => {}
                Some(open) => return Err(at(i, &format!("</{name}> closes <{open}>"))),
                None => return Err(at(i, &format!("</{name}> closes nothing"))),
            }
            i += 2 + end + 1;
            continue;
        }
        // a start tag
        let mut j = i + 1;
        let name_start = j;
        let mut first = true;
        while j < b.len() {
            let c = doc[j..].chars().next().unwrap_or(' ');
            if !name_char(c, first) {
                break;
            }
            first = false;
            j += c.len_utf8();
        }
        let name = &doc[name_start..j];
        if name.is_empty() {
            return Err(at(i, "a '<' that starts no tag"));
        }
        if stack.is_empty() && root_seen {
            return Err(at(i, "a second root element"));
        }
        let mut attrs: Vec<(String, String)> = Vec::new();
        let empty;
        loop {
            let ws = doc[j..].len() - doc[j..].trim_start().len();
            j += ws;
            if j >= b.len() {
                return Err(at(i, "a tag is not closed"));
            }
            if doc[j..].starts_with("/>") {
                empty = true;
                j += 2;
                break;
            }
            if b[j] == b'>' {
                empty = false;
                j += 1;
                break;
            }
            if ws == 0 {
                return Err(at(j, "attributes must be apart"));
            }
            let a0 = j;
            let mut first = true;
            while j < b.len() {
                let c = doc[j..].chars().next().unwrap_or(' ');
                if !name_char(c, first) {
                    break;
                }
                first = false;
                j += c.len_utf8();
            }
            let an = &doc[a0..j];
            if an.is_empty() {
                return Err(at(j, "an attribute without a name"));
            }
            let t = doc[j..].trim_start();
            j = b.len() - t.len();
            if !t.starts_with('=') {
                return Err(at(j, &format!("the attribute {an} has no value")));
            }
            j += 1;
            let t = doc[j..].trim_start();
            j = b.len() - t.len();
            let q = match t.chars().next() {
                Some(q @ ('"' | '\'')) => q,
                _ => return Err(at(j, &format!("the attribute {an} is not quoted"))),
            };
            let vend = doc[j + 1..]
                .find(q)
                .ok_or_else(|| at(j, &format!("the attribute {an} is not closed")))?;
            let raw = &doc[j + 1..j + 1 + vend];
            if raw.contains('<') {
                return Err(at(j, &format!("'<' in the attribute {an}")));
            }
            let v = decode(raw, lenient).map_err(|w| at(j, &w))?;
            if attrs.iter().any(|(n, _)| n == an) {
                return Err(at(a0, &format!("the attribute {an} twice")));
            }
            attrs.push((an.to_owned(), v));
            j += 1 + vend + 1;
        }
        root_seen = true;
        f(Element {
            name: name.to_owned(),
            attrs,
            depth: stack.len(),
            parent: stack.last().cloned(),
        })?;
        if !empty {
            stack.push(name.to_owned());
        }
        i = j;
    }
    if let Some(open) = stack.pop() {
        return Err(at(b.len(), &format!("<{open}> is not closed")));
    }
    if !root_seen {
        return Err(at(0, "no root element"));
    }
    Ok(())
}

/// A value for an attribute between double quotes: the five specials as
/// entities, tab, line feed and carriage return as references (so they
/// survive), characters XML refuses left out.
pub fn attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c if xml_char(c) => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_formed_documents_pass() {
        let d = "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>\n<!-- x -->\n<a x=\"1\" y='&amp;&#10;&#x1F600;'><b/><c>t &lt; u</c></a>\n";
        let e = elements(d, false).unwrap();
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].get("y"), Some("&\n😀"));
        assert_eq!(e[1].parent.as_deref(), Some("a"));
    }

    #[test]
    fn broken_documents_are_named() {
        for bad in [
            "<a><b></a></b>",
            "<a x=1/>",
            "<a x=\"1\" x=\"2\"/>",
            "<a>&foo;</a>",
            "<a/><b/>",
            "<a",
            "<a x=\"<\"/>",
            "<a>\u{1}</a>",
            "<!DOCTYPE a [<!ENTITY e SYSTEM \"file:///etc/passwd\">]><a>&e;</a>",
            "<a x=\"&#55357;\"/>",
            "text<a/>",
            "",
        ] {
            assert!(elements(bad, false).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn surrogate_pairs_only_when_lenient() {
        let d = "<a b=\"&#55357;&#56832;\"/>";
        assert!(elements(d, false).is_err());
        assert_eq!(elements(d, true).unwrap()[0].get("b"), Some("😀"));
        assert!(elements("<a b=\"&#55357;x\"/>", true).is_err());
    }

    #[test]
    fn attributes_survive() {
        let s = "a\"b'c<d>&e\nf\tg\u{0}h😀";
        let d = format!("<a v=\"{}\"/>", attr(s));
        assert_eq!(
            elements(&d, false).unwrap()[0].get("v"),
            Some("a\"b'c<d>&e\nf\tgh😀")
        );
    }
}
