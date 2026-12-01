//! Previews of files, from the phone or this computer: the kind found by
//! the bytes (never by the name or a declared type - axross review
//! M2:N-H6), capped reads, text cleaned and cut, a hex view otherwise.
//! Pictures are decoded by the caller on a worker (buddy-media).

use std::fs;
use std::io::Read as _;
use std::path::Path;

use buddy_adb::sync::Sync;
use buddy_adb::{Cancel, Ctl, Result};

use crate::Device;
use crate::files::STALL;

/// The most bytes read for a picture.
pub const IMAGE_MAX: usize = 32 * 1024 * 1024;
/// The most bytes read for text.
pub const TEXT_MAX: usize = 256 * 1024;
/// The bytes shown as hex.
pub const HEX_MAX: usize = 4096;
/// Characters of a text line shown.
pub const LINE_MAX: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Jpeg,
    Png,
    Bmp,
    Text,
    Binary,
    Empty,
}

impl Kind {
    pub fn is_image(self) -> bool {
        matches!(self, Kind::Jpeg | Kind::Png | Kind::Bmp)
    }
}

/// The kind of a file by its first bytes.
pub fn sniff(head: &[u8]) -> Kind {
    if head.is_empty() {
        return Kind::Empty;
    }
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        return Kind::Jpeg;
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Kind::Png;
    }
    if head.starts_with(b"BM") && head.len() >= 26 {
        return Kind::Bmp;
    }
    let probe = &head[..head.len().min(8192)];
    if probe.contains(&0) {
        return Kind::Binary;
    }
    match std::str::from_utf8(probe) {
        Ok(_) => Kind::Text,
        // (a character cut at the end of the probe is fine)
        Err(e) if e.error_len().is_none() => Kind::Text,
        Err(_) => Kind::Binary,
    }
}

/// What a preview reads: the kind and the bytes (capped by kind).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub kind: Kind,
    pub bytes: Vec<u8>,
    /// The file is longer than what was read.
    pub cut: bool,
}

fn cap_for(kind: Kind) -> usize {
    match kind {
        k if k.is_image() => IMAGE_MAX,
        Kind::Text => TEXT_MAX,
        _ => HEX_MAX,
    }
}

/// A preview's bytes of a file on the phone (`size` from its listing).
pub fn read_phone(dev: &Device, path: &[u8], size: u64, cancel: &Cancel) -> Result<Sample> {
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let head = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?.recv_head(path, 4096)?;
    let kind = sniff(&head);
    let cap = cap_for(kind);
    let bytes = if (head.len() as u64) < size && head.len() < cap {
        if kind.is_image() && size > IMAGE_MAX as u64 {
            // (too large to show: said by the caller)
            head
        } else {
            Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?.recv_head(path, cap)?
        }
    } else {
        head
    };
    let cut = (bytes.len() as u64) < size;
    Ok(Sample { kind, bytes, cut })
}

/// A preview's bytes of a file on this computer.
pub fn read_pc(path: &Path) -> std::io::Result<Sample> {
    let mut f = fs::File::open(path)?;
    let size = f.metadata()?.len();
    let mut head = vec![0u8; 4096.min(size as usize)];
    f.read_exact(&mut head)?;
    let kind = sniff(&head);
    let cap = cap_for(kind) as u64;
    let mut bytes = head;
    if (bytes.len() as u64) < size && !(kind.is_image() && size > cap) {
        f.take(cap - bytes.len() as u64).read_to_end(&mut bytes)?;
    }
    let cut = (bytes.len() as u64) < size;
    Ok(Sample { kind, bytes, cut })
}

/// Text for display: cleaned, long lines cut.
pub fn text(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(s.len().min(TEXT_MAX + 1024));
    for line in s.split('\n') {
        out.push_str(&buddy_adb::text::clean_line(line, LINE_MAX));
        out.push('\n');
    }
    out
}

/// A hex dump: offset, 16 bytes, their printable characters.
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, row) in bytes[..bytes.len().min(HEX_MAX)].chunks(16).enumerate() {
        out.push_str(&format!("{:08x}  ", i * 16));
        for j in 0..16 {
            match row.get(j) {
                Some(b) => out.push_str(&format!("{b:02x} ")),
                None => out.push_str("   "),
            }
        }
        out.push(' ');
        out.extend(row.iter().map(|&b| {
            if (0x20..0x7f).contains(&b) {
                b as char
            } else {
                '.'
            }
        }));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_bytes() {
        assert_eq!(sniff(b""), Kind::Empty);
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0]), Kind::Jpeg);
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Kind::Png);
        assert_eq!(sniff("hällo\n".as_bytes()), Kind::Text);
        // a UTF-8 character cut at the probe's end
        assert_eq!(sniff(&"ä".as_bytes()[..1]), Kind::Text);
        assert_eq!(sniff(b"a\0b"), Kind::Binary);
        assert_eq!(sniff(&[0xff, 0xfe, 0x41]), Kind::Binary);
        // an SVG is text, not a picture (no renderer, no bomb)
        assert_eq!(sniff(b"<svg xmlns='...'>"), Kind::Text);
    }

    #[test]
    fn text_and_hex() {
        let t = text(format!("a\u{202e}b\n{}", "x".repeat(3000)).as_bytes());
        assert!(t.starts_with("a\u{fffd}b\n"));
        assert!(t.lines().nth(1).unwrap().chars().count() <= LINE_MAX + 1);
        let h = hex(b"ABC\x00");
        assert!(h.starts_with("00000000  41 42 43 00"));
        assert!(h.trim_end().ends_with("ABC."));
    }
}
