//! PEM: the certificates in a text (any number, other text between them
//! ignored), or the bytes as they are when they are DER already.

/// The largest certificate taken.
pub const MAX_CERT: usize = 64 * 1024;

fn b64(c: u8) -> Option<u8> {
    Some(match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    })
}

/// Base64 (whitespace skipped, `=` ends it); None when malformed.
pub fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut n) = (0u32, 0u32);
    for c in s.bytes() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if c == b'=' {
            break;
        }
        acc = (acc << 6) | b64(c)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
            acc &= (1 << n) - 1;
        }
        if out.len() > MAX_CERT {
            return None;
        }
    }
    Some(out)
}

pub fn encode(der: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in der.chunks(3) {
        let v = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(v >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                s.push('=');
            }
        }
    }
    let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in s.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).unwrap());
        out.push('\n');
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

/// The DER certificates in `data`: PEM blocks, or, when there is none and
/// `data` starts with a DER SEQUENCE, that SEQUENCE exactly (bytes after it
/// are not part of the certificate). A text that merely starts with `0`
/// (ASCII 0x30) is read as text.
pub fn certificates(data: &[u8]) -> Vec<Vec<u8>> {
    const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
    let head = &data[..data.len().min(16 * MAX_CERT)];
    let has_pem = head.windows(BEGIN.len()).any(|w| w == BEGIN);
    if !has_pem && data.first() == Some(&0x30) {
        return match crate::der::expect(&data[..data.len().min(MAX_CERT)], 0x30) {
            Ok((t, _)) => vec![t.raw.to_vec()],
            Err(_) => Vec::new(),
        };
    }
    let text = String::from_utf8_lossy(&data[..data.len().min(16 * MAX_CERT)]);
    let mut out = Vec::new();
    let mut rest: &str = &text;
    while let Some(start) = rest.find("-----BEGIN CERTIFICATE-----") {
        let after = &rest[start + 27..];
        let Some(end) = after.find("-----END CERTIFICATE-----") else {
            break;
        };
        if let Some(der) = base64(&after[..end]) {
            out.push(der);
        }
        rest = &after[end + 25..];
        if out.len() >= 256 {
            break;
        }
    }
    out
}
