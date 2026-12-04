//! A read-only report of a Tensor Pixel's `devinfo` partition, as
//! lexipwn's diagnostics `export txt|json` makes it: the board and boot
//! slot fields and the decoded PS and PSENV tags.
//!
//! Only reading is here, by design. Writing devinfo (its PS tags, the
//! IMEIs and MAC addresses in them), switching the boot mode and fixing
//! the IMEI-SHA (CPSHA) are deliberately not implemented: changing a
//! phone's identity is illegal in many countries and lets stolen phones
//! evade blacklists.
//!
//! The image: 8192 bytes starting with `DEVI`; the version at 4, the board
//! at 40, the boot slots at 48 and 52; PS tags from 128 to 4096 and PSENV
//! tags from 4096 to the end. A tag is a 12-byte header (`DIUS` or `DIFR`,
//! the length, the name's length, little-endian), the name with its NUL,
//! then the value; a `DIFR` tag without a name pads the section to its end.

use buddy_device::Cmd;
use serde_json::{Map, Value, json};

/// The size of the partition's image.
pub const IMAGE_SIZE: usize = 8192;
const PS_START: usize = 128;
const PS_END: usize = 4096;
const TAG_HEADER: usize = 12;

/// One tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// `DIUS` or `DIFR`.
    pub kind: String,
    pub name: String,
    pub raw: Vec<u8>,
}

impl Tag {
    /// The value for display: text, or hex with "hex" when it is not
    /// printable UTF-8 (lexipwn's `displayTagValue`).
    pub fn value(&self) -> (String, Option<&'static str>) {
        let end = self.raw.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        match std::str::from_utf8(&self.raw[..end]) {
            Ok(s)
                if s.chars()
                    .all(|c| c == ' ' || !(c.is_control() || c.is_whitespace())) =>
            {
                (s.to_owned(), None)
            }
            _ => (
                self.raw.iter().map(|b| format!("{b:02x}")).collect(),
                Some("hex"),
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Board {
    pub project: u16,
    pub stage: u8,
    pub revision_major: u8,
    pub revision_minor: u8,
    pub variant: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootSlot {
    pub retry_count: u8,
    pub flags: u8,
}

/// The decoded partition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub version: (u16, u16),
    pub board: Board,
    pub boot_slots: [BootSlot; 2],
    pub ps_tags: Vec<Tag>,
    pub psenv_tags: Vec<Tag>,
    /// Why PSENV could not be read whole (its readable tags are kept).
    pub psenv_error: Option<String>,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

/// The tags of `image[start..end]` (lexipwn's `parseTagSection`): the
/// tags read before an error are given with it.
fn section(image: &[u8], start: usize, end: usize) -> (Vec<Tag>, Result<(), String>) {
    let mut tags = Vec::new();
    let mut at = start;
    while at + TAG_HEADER <= end {
        let kind = &image[at..at + 4];
        let length = u32_at(image, at + 4);
        let name_len = u32_at(image, at + 8);
        let body = at + TAG_HEADER;
        if (kind != b"DIUS" && kind != b"DIFR") || name_len > length || length > end - body {
            return (tags, Err(format!("invalid PS tag at offset {at}")));
        }
        let tag_end = body + length;
        if name_len == 0 {
            if kind == b"DIFR" && tag_end == end {
                return (tags, Ok(()));
            }
            return (tags, Err(format!("invalid PS padding tag at offset {at}")));
        }
        let name = &image[body..body + name_len];
        if name.len() < 2 || name[name.len() - 1] != 0 || name[..name.len() - 1].contains(&0) {
            return (tags, Err(format!("invalid PS tag name at offset {at}")));
        }
        tags.push(Tag {
            kind: String::from_utf8_lossy(kind).into_owned(),
            name: String::from_utf8_lossy(&name[..name.len() - 1]).into_owned(),
            raw: image[body + name_len..tag_end].to_vec(),
        });
        at = tag_end;
    }
    (tags, Err("missing PS padding tag".into()))
}

/// Reads an image (lexipwn's `makeDevInfoReport`).
pub fn parse(image: &[u8]) -> Result<Report, String> {
    if image.len() != IMAGE_SIZE || &image[..4] != b"DEVI" {
        return Err("unrecognized devinfo image".into());
    }
    let (ps_tags, ps) = section(image, PS_START, PS_END);
    ps?;
    let mut r = Report {
        version: (u16_at(image, 4), u16_at(image, 6)),
        board: Board {
            project: u16_at(image, 40),
            stage: image[42],
            revision_major: image[43],
            revision_minor: image[44],
            variant: image[45],
        },
        boot_slots: [
            BootSlot {
                retry_count: image[48],
                flags: image[49],
            },
            BootSlot {
                retry_count: image[52],
                flags: image[53],
            },
        ],
        ps_tags,
        psenv_tags: Vec::new(),
        psenv_error: None,
    };
    if image[PS_END..].iter().any(|&b| b != 0) {
        let (tags, res) = section(image, PS_END, IMAGE_SIZE);
        r.psenv_tags = tags;
        r.psenv_error = res.err();
    }
    Ok(r)
}

/// Whether a tag's name says it holds an identity (IMEI, MAC, serials).
pub fn identity_tag(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "imei", "meid", "mac", "addr", "sn", "serial", "psn", "dsn", "wifi", "bt",
    ]
    .iter()
    .any(|w| n.contains(w))
}

/// A copy for the screen: identity-bearing values replaced by "(masked)".
pub fn masked(r: &Report) -> Report {
    let mask = |tags: &[Tag]| -> Vec<Tag> {
        tags.iter()
            .map(|t| Tag {
                raw: if identity_tag(&t.name) {
                    b"(masked)".to_vec()
                } else {
                    t.raw.clone()
                },
                ..t.clone()
            })
            .collect()
    };
    Report {
        ps_tags: mask(&r.ps_tags),
        psenv_tags: mask(&r.psenv_tags),
        ..r.clone()
    }
}

fn tags_json(tags: &[Tag]) -> Value {
    Value::Array(
        tags.iter()
            .map(|t| {
                let (value, enc) = t.value();
                let mut m = Map::new();
                m.insert("type".into(), json!(t.kind));
                m.insert("name".into(), json!(t.name));
                m.insert("value".into(), json!(value));
                if let Some(e) = enc {
                    m.insert("value_encoding".into(), json!(e));
                }
                Value::Object(m)
            })
            .collect(),
    )
}

/// lexipwn's JSON export (schema 1), indented.
pub fn to_json(r: &Report) -> String {
    let mut m = Map::new();
    m.insert("schema_version".into(), json!(1));
    m.insert(
        "devinfo_version".into(),
        json!({"major": r.version.0, "minor": r.version.1}),
    );
    m.insert(
        "board".into(),
        json!({
            "project": r.board.project,
            "stage": r.board.stage,
            "revision_major": r.board.revision_major,
            "revision_minor": r.board.revision_minor,
            "variant": r.board.variant,
        }),
    );
    m.insert(
        "boot_slots".into(),
        Value::Array(
            r.boot_slots
                .iter()
                .map(|s| json!({"retry_count": s.retry_count, "flags": s.flags}))
                .collect(),
        ),
    );
    m.insert("ps_tags".into(), tags_json(&r.ps_tags));
    m.insert("psenv_tags".into(), tags_json(&r.psenv_tags));
    if let Some(e) = &r.psenv_error {
        m.insert("psenv_error".into(), json!(e));
    }
    let mut s = serde_json::to_string_pretty(&Value::Object(m)).unwrap_or_default();
    s.push('\n');
    s
}

/// lexipwn's text export.
pub fn to_txt(r: &Report) -> String {
    let mut o = String::from("Lexipwn devinfo export (schema 1)\n\n");
    o.push_str(&format!(
        "Devinfo version\t{}.{}\n",
        r.version.0, r.version.1
    ));
    o.push_str(&format!("Board project\t0x{:04X}\n", r.board.project));
    o.push_str(&format!("Board stage\t0x{:02X}\n", r.board.stage));
    o.push_str(&format!(
        "Board revision\t{}.{}\n",
        r.board.revision_major, r.board.revision_minor
    ));
    o.push_str(&format!("Board variant\t0x{:02X}\n", r.board.variant));
    for (i, s) in r.boot_slots.iter().enumerate() {
        let slot = (b'A' + i as u8) as char;
        o.push_str(&format!(
            "Slot {slot} retry count\t{}\nSlot {slot} flags\t0x{:02X}\n",
            s.retry_count, s.flags
        ));
    }
    for (name, tags, err) in [
        ("PS tags", &r.ps_tags, None),
        ("PSENV tags", &r.psenv_tags, r.psenv_error.as_ref()),
    ] {
        o.push_str(&format!("\n[{name}]\n"));
        for t in tags.iter() {
            let (v, enc) = t.value();
            let v = match enc {
                Some(_) => format!("hex:{v}"),
                None => format!("{v:?}"),
            };
            o.push_str(&format!("{}\t{:?}\t{v}\n", t.kind, t.name));
        }
        if let Some(e) = err {
            o.push_str(&format!("Section could not be fully decoded: {e}\n"));
        }
    }
    o
}

/// The phone-side read (root): the first of the two by-name paths that
/// is a block device, 8192 bytes of it in base64. Nothing is written.
const READ_SCRIPT: &str = "for d in /dev/block/bootdevice/by-name/devinfo /dev/block/by-name/devinfo; do if [ -b \"$d\" ]; then dd if=\"$d\" bs=8192 count=1 2>/dev/null | base64; exit 0; fi; done; echo 'devinfo: no such block device' >&2; exit 2";

/// `su -c '<the read>'`: its stdout goes to [`decode_read`].
pub fn read_command() -> Cmd {
    Cmd::new("su").lit("-c").lit(READ_SCRIPT)
}

fn b64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Strict base64 (the standard alphabet; whitespace and line breaks are
/// skipped; `=` only at the end).
pub fn base64_decode(input: &[u8]) -> Result<Vec<u8>, String> {
    let s: Vec<u8> = input
        .iter()
        .copied()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if !s.len().is_multiple_of(4) {
        return Err("base64: not a multiple of 4 characters".into());
    }
    let pad = s.iter().rev().take_while(|&&c| c == b'=').count();
    if pad > 2 {
        return Err("base64: too much padding".into());
    }
    let body = &s[..s.len() - pad];
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &c in body {
        let v = b64_value(c).ok_or_else(|| format!("base64: unexpected character {c:#04x}"))?;
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1u32 << bits) - 1;
        }
    }
    if acc != 0 {
        return Err("base64: stray bits at the end".into());
    }
    Ok(out)
}

/// The read's stdout as the image: exactly 8192 bytes, or why not.
pub fn decode_read(stdout: &[u8]) -> Result<Vec<u8>, String> {
    if stdout.len() > 2 * IMAGE_SIZE {
        return Err("the read gave more than a devinfo image".into());
    }
    let b = base64_decode(stdout)?;
    if b.len() != IMAGE_SIZE {
        return Err(format!(
            "the read gave {} bytes, not the {IMAGE_SIZE} of a devinfo image",
            b.len()
        ));
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_tag(img: &mut [u8], at: usize, kind: &[u8; 4], name: &str, value: &[u8]) -> usize {
        let name_len = name.len() + 1;
        let length = name_len + value.len();
        img[at..at + 4].copy_from_slice(kind);
        img[at + 4..at + 8].copy_from_slice(&(length as u32).to_le_bytes());
        img[at + 8..at + 12].copy_from_slice(&(name_len as u32).to_le_bytes());
        let b = at + 12;
        img[b..b + name.len()].copy_from_slice(name.as_bytes());
        img[b + name_len..b + length].copy_from_slice(value);
        b + length
    }

    fn pad(img: &mut [u8], at: usize, end: usize) {
        img[at..at + 4].copy_from_slice(b"DIFR");
        let length = end - at - 12;
        img[at + 4..at + 8].copy_from_slice(&(length as u32).to_le_bytes());
    }

    fn image() -> Vec<u8> {
        let mut img = vec![0u8; IMAGE_SIZE];
        img[..4].copy_from_slice(b"DEVI");
        img[4..6].copy_from_slice(&3u16.to_le_bytes());
        img[6..8].copy_from_slice(&1u16.to_le_bytes());
        img[40..42].copy_from_slice(&0x1234u16.to_le_bytes());
        img[42] = 2;
        img[43] = 1;
        img[44] = 0;
        img[45] = 7;
        img[48] = 3;
        img[49] = 0x41;
        img[53] = 0x02;
        let at = put_tag(&mut img, PS_START, b"DIUS", "imei1", b"356938035643809\0\0");
        let at = put_tag(&mut img, at, b"DIUS", "sku", b"G1AZG");
        let at = put_tag(&mut img, at, b"DIFR", "blob", &[0x00, 0xff, 0x10]);
        pad(&mut img, at, PS_END);
        img
    }

    #[test]
    fn a_valid_image() {
        let r = parse(&image()).unwrap();
        assert_eq!(r.version, (3, 1));
        assert_eq!(r.board.project, 0x1234);
        assert_eq!(
            r.boot_slots[0],
            BootSlot {
                retry_count: 3,
                flags: 0x41
            }
        );
        assert_eq!(r.boot_slots[1].flags, 2);
        assert_eq!(r.ps_tags.len(), 3);
        assert_eq!(r.ps_tags[0].value(), ("356938035643809".into(), None));
        assert_eq!(r.ps_tags[2].value(), ("00ff10".into(), Some("hex")));
        assert!(r.psenv_tags.is_empty());
        assert_eq!(r.psenv_error, None);
        let j: Value = serde_json::from_str(&to_json(&r)).unwrap();
        assert_eq!(j["schema_version"], 1);
        assert_eq!(j["board"]["project"], 0x1234);
        assert_eq!(j["ps_tags"][2]["value_encoding"], "hex");
        assert!(j["ps_tags"][1].get("value_encoding").is_none());
        let t = to_txt(&r);
        assert!(t.contains("Board project\t0x1234"));
        assert!(t.contains("DIUS\t\"sku\"\t\"G1AZG\""));
        assert!(t.contains("DIFR\t\"blob\"\thex:00ff10"));
        assert!(t.contains("Slot B flags\t0x02"));
        // the screen's copy masks identities; the export is as given
        let m = masked(&r);
        assert_eq!(m.ps_tags[0].value().0, "(masked)");
        assert_eq!(m.ps_tags[1].value().0, "G1AZG");
        assert!(!to_txt(&m).contains("356938035643809"));
    }

    #[test]
    fn psenv_error_is_kept() {
        let mut img = image();
        let at = put_tag(&mut img, PS_END, b"DIUS", "country", b"DE");
        img[at..at + 4].copy_from_slice(b"XXXX");
        let r = parse(&img).unwrap();
        assert_eq!(r.psenv_tags.len(), 1);
        assert_eq!(r.psenv_tags[0].name, "country");
        assert!(r.psenv_error.as_deref().unwrap().contains("invalid PS tag"));
        assert!(to_txt(&r).contains("Section could not be fully decoded"));
        assert!(to_json(&r).contains("psenv_error"));
    }

    #[test]
    fn bad_images() {
        assert!(parse(&[0u8; 10]).is_err());
        let mut img = image();
        img[0] = b'X';
        assert!(parse(&img).is_err());
        // a length past the section
        let mut img = image();
        img[PS_START + 4..PS_START + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse(&img).is_err());
        // a name without its NUL
        let mut img = image();
        img[PS_START + 12 + 5] = b'x';
        assert!(parse(&img).is_err());
        // no padding tag: all zeros after the tags
        let mut img = vec![0u8; IMAGE_SIZE];
        img[..4].copy_from_slice(b"DEVI");
        put_tag(&mut img, PS_START, b"DIUS", "a", b"b");
        assert!(parse(&img).is_err());
        // hostile bytes never panic
        let mut x: u64 = 7;
        for _ in 0..200 {
            let mut img = image();
            for _ in 0..64 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let i = (x as usize) % IMAGE_SIZE;
                img[i] = (x >> 32) as u8;
            }
            let _ = parse(&img);
        }
    }

    #[test]
    fn base64() {
        assert_eq!(base64_decode(b"aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode(b"aGVs\nbG8h\n").unwrap(), b"hello!");
        assert_eq!(base64_decode(b"").unwrap(), b"");
        assert!(base64_decode(b"aGVsbG8").is_err());
        assert!(base64_decode(b"aG=sbG8=").is_err());
        assert!(base64_decode(b"a===").is_err());
        assert!(base64_decode(b"aGVsbG9=").is_err());
        assert!(base64_decode(b"aGVs*G8=").is_err());
        assert!(base64_decode("aGVsbGé=".as_bytes()).is_err());
        // the read's output, as toybox wraps it
        let img = image();
        let mut enc = String::new();
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        for c in img.chunks(3) {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() {
                    enc.push(A[(n >> (18 - 6 * i)) as usize & 63] as char);
                } else {
                    enc.push('=');
                }
            }
            if enc.len() % 77 == 76 {
                enc.push('\n');
            }
        }
        assert_eq!(decode_read(enc.as_bytes()).unwrap(), img);
        assert!(decode_read(b"aGVsbG8=").is_err());
        assert!(decode_read(&vec![b'A'; 3 * IMAGE_SIZE]).is_err());
    }

    #[test]
    fn the_read_only_reads() {
        let c = String::from_utf8_lossy(read_command().bytes()).into_owned();
        assert!(c.starts_with("su '-c' ") || c.starts_with("su -c "), "{c}");
        assert!(c.contains("dd if="));
        for w in ["of=", "setpsval", "bootmode", "cpsha", ">/dev/block"] {
            assert!(!c.to_ascii_lowercase().contains(w), "{w} in {c}");
        }
    }
}
