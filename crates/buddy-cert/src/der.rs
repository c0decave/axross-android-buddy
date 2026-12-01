//! DER: tag, length, value - definite lengths only, at most four length
//! bytes, every length checked against what is there.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub value: &'a [u8],
    /// The whole element (tag and length included).
    pub raw: &'a [u8],
}

pub type Result<T> = std::result::Result<T, String>;

/// The element at the start of `b`, and what follows it.
pub fn read(b: &[u8]) -> Result<(Tlv<'_>, &[u8])> {
    if b.len() < 2 {
        return Err("truncated".into());
    }
    let tag = b[0];
    if tag & 0x1f == 0x1f {
        return Err("multi-byte tags are not used here".into());
    }
    let (len, head) = match b[1] {
        l if l < 0x80 => (l as usize, 2),
        0x80 => return Err("indefinite length (not DER)".into()),
        l => {
            let n = (l & 0x7f) as usize;
            if n > 4 || b.len() < 2 + n {
                return Err("a bad length".into());
            }
            let mut v = 0usize;
            for &x in &b[2..2 + n] {
                v = (v << 8) | x as usize;
            }
            (v, 2 + n)
        }
    };
    let end = head.checked_add(len).ok_or("a bad length")?;
    if end > b.len() {
        return Err("a length past the end".into());
    }
    Ok((
        Tlv {
            tag,
            value: &b[head..end],
            raw: &b[..end],
        },
        &b[end..],
    ))
}

/// The element, which must have `tag`.
pub fn expect(b: &[u8], tag: u8) -> Result<(Tlv<'_>, &[u8])> {
    let (t, rest) = read(b)?;
    if t.tag != tag {
        return Err(format!("expected tag {tag:#04x}, found {:#04x}", t.tag));
    }
    Ok((t, rest))
}

/// The elements of a SEQUENCE's or SET's value (at most `max`).
pub fn items(mut b: &[u8], max: usize) -> Result<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        if out.len() >= max {
            return Err("too many elements".into());
        }
        let (t, rest) = read(b)?;
        out.push(t);
        b = rest;
    }
    Ok(out)
}

/// An OBJECT IDENTIFIER's value as dotted text.
pub fn oid(v: &[u8]) -> Result<String> {
    if v.is_empty() || v.len() > 64 {
        return Err("a bad object identifier".into());
    }
    let mut parts: Vec<u64> = Vec::new();
    let mut acc: u64 = 0;
    for (i, &b) in v.iter().enumerate() {
        if acc > (u64::MAX >> 7) {
            return Err("an object identifier too large".into());
        }
        acc = (acc << 7) | (b & 0x7f) as u64;
        if b & 0x80 == 0 {
            if parts.is_empty() {
                let first = (acc / 40).min(2);
                parts.push(first);
                parts.push(acc - first * 40);
            } else {
                parts.push(acc);
            }
            acc = 0;
        } else if i + 1 == v.len() {
            return Err("an object identifier cut short".into());
        }
    }
    Ok(parts
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join("."))
}
