//! When two names are one name in a target folder (012-confirmation N1).
//!
//! Each kind of target compares names its own way:
//!
//! - **the phone's shared storage**: on Android 11+ casefolded ext4/f2fs
//!   under FUSE, whose kernel `utf8` casefold is NFD plus full case folding
//!   (`Straße` = `STRASSE`, `ﬁle` = `FILE`, NFC = NFD) and, before Linux
//!   6.12, skips default-ignorable code points; older phones' sdcardfs
//!   folds ASCII case only, which the same key covers;
//! - **macOS** (APFS, HFS+): normalisation-blind and case-blind (HFS+ also
//!   skips the ignorable code points);
//! - **Windows** (NTFS): an uppercase table per UTF-16 unit, no
//!   normalisation (`café` NFC and NFD are two names there, `ß` and `SS`
//!   too); Win32 drops trailing dots and spaces (`a.` is `a`);
//! - **case-sensitive** (Linux file systems, the phone's `/data`): bytes.
//!
//! The keys lean wide: a name that only might be one name with another gets
//! a number, or is hashed in a move ([`Fold::unsure`]) - a hash or a number
//! costs less than a file lost. NFD comes from `icu_normalizer` (in the lock
//! and in all three licence lists already, through url and idna); the case
//! fold is lower(upper(c)) per character until it holds, which is full
//! case folding for every character Rust's tables know (ß→ss, ẞ→ss,
//! ligatures ﬀ-ﬆ, final sigma, µ, ſ, Kelvin K, Ångström Å, Greek iota
//! subscripts, ...) and wider than it in a few places (Turkish dotless ı
//! meets i).

use std::ffi::OsStr;

use icu_normalizer::DecomposingNormalizerBorrowed;

/// How a target folder's file system compares names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fold {
    /// Byte for byte: Linux file systems, the phone's `/data`.
    Exact,
    /// The phone's shared storage (`/sdcard`, `/storage`, the `/mnt`
    /// views, `/data/media`): NFD, full case folding, ignorables skipped.
    Phone,
    /// macOS (APFS, HFS+): as the phone's storage.
    Mac,
    /// Windows (NTFS): upper case per character, no normalisation, trailing
    /// dots and spaces dropped.
    Windows,
}

impl From<bool> for Fold {
    /// `true`: the widest fold (the phone's storage); `false`: bytes.
    fn from(case_blind: bool) -> Fold {
        if case_blind { Fold::Phone } else { Fold::Exact }
    }
}

impl Fold {
    /// This computer's file systems (their default: case-blind on Windows
    /// and macOS).
    pub const LOCAL: Fold = if cfg!(windows) {
        Fold::Windows
    } else if cfg!(target_os = "macos") {
        Fold::Mac
    } else {
        Fold::Exact
    };

    /// The key two names share when they are one name here.
    pub fn key(self, name: &str) -> String {
        match self {
            Fold::Exact => name.to_owned(),
            Fold::Phone | Fold::Mac => folded(name),
            Fold::Windows => upcased(name),
        }
    }

    /// [`Fold::key`] of a phone name: a name that is not UTF-8 is folded in
    /// its ASCII letters only (and is [`Fold::unsure`]).
    pub fn key_bytes(self, name: &[u8]) -> Vec<u8> {
        if self == Fold::Exact {
            return name.to_vec();
        }
        match std::str::from_utf8(name) {
            Ok(s) => self.key(s).into_bytes(),
            Err(_) => name.to_ascii_lowercase(),
        }
    }

    /// [`Fold::key`] of a local name (one that is not Unicode: lossy, which
    /// only folds more).
    pub fn key_os(self, name: &OsStr) -> String {
        self.key(&name.to_string_lossy())
    }

    /// Whether the key may miss a name that is one name with this one here:
    /// a name that is not Unicode, on a target that folds. Such a name is
    /// treated as one that collided - a move hashes it.
    pub fn unsure(self, name: &[u8]) -> bool {
        self != Fold::Exact && std::str::from_utf8(name).is_err()
    }

    /// [`Fold::unsure`] of a local name.
    pub fn unsure_os(self, name: &OsStr) -> bool {
        self != Fold::Exact && name.to_str().is_none()
    }
}

/// NFD, ignorables out, full case fold, NFD again (a fold can give a
/// character that decomposes).
fn folded(name: &str) -> String {
    if name.bytes().all(|b| b.is_ascii()) {
        return name.to_ascii_lowercase();
    }
    let nfd = DecomposingNormalizerBorrowed::new_nfd();
    let mut out = String::with_capacity(name.len());
    for c in nfd.normalize(name).chars().filter(|&c| !ignorable(c)) {
        case_fold(c, &mut out);
    }
    nfd.normalize(&out).into_owned()
}

/// lower(upper(c)) until it holds (ẞ → ß → SS → ss takes two rounds).
fn case_fold(c: char, out: &mut String) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
        return;
    }
    let mut cur = c.to_string();
    for _ in 0..4 {
        let next: String = cur
            .chars()
            .flat_map(char::to_uppercase)
            .flat_map(char::to_lowercase)
            .collect();
        if next == cur {
            break;
        }
        cur = next;
    }
    out.push_str(&cur);
}

/// Unicode's Default_Ignorable_Code_Point (DerivedCoreProperties): skipped
/// by the kernel's casefold before Linux 6.12 and (in part) by HFS+.
fn ignorable(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFF8
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// NTFS: each character upper-cased where that gives one character (its
/// table is one-to-one: `ß` stays `ß`), trailing dots and spaces dropped.
fn upcased(name: &str) -> String {
    let trimmed = name.trim_end_matches(['.', ' ']);
    let name = if trimmed.is_empty() { name } else { trimmed };
    name.chars()
        .map(|c| {
            let mut up = c.to_uppercase();
            match (up.next(), up.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(f: Fold, a: &str, b: &str) -> bool {
        f.key(a) == f.key(b)
    }

    #[test]
    fn the_phone_and_macos_fold_case_fully_and_normalise() {
        for f in [Fold::Phone, Fold::Mac] {
            for (a, b) in [
                ("Straße.txt", "STRASSE.txt"),
                ("straße", "STRAẞE"),
                ("café.txt", "cafe\u{301}.txt"),
                ("CAFÉ", "cafe\u{301}"),
                ("ﬁle.txt", "FILE.txt"),
                ("ﬀ ﬂ ﬃ ﬄ ﬅ ﬆ", "FF FL FFI FFL ST ST"),
                ("ΣΟΦΟΣ", "σοφος"),
                ("µ", "μ"),
                ("ſ", "S"),
                ("\u{212A}elvin", "kelvin"),
                ("\u{212B}ngström", "ångström"),
                ("Å", "a\u{30A}"),
                ("ᾳ", "ΑΙ"),
                ("ŉ", "\u{2BC}N"),
                ("한글", "\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}"),
                ("a\u{200D}b", "AB"),
                ("README", "readme"),
            ] {
                assert!(same(f, a, b), "{f:?}: {a} / {b}");
            }
            assert!(!same(f, "a.txt", "b.txt"));
            assert!(!same(f, "cafe", "café"));
        }
    }

    #[test]
    fn windows_upcases_per_character_without_normalising() {
        let w = Fold::Windows;
        assert!(same(w, "README.md", "readme.MD"));
        assert!(same(w, "Ärger", "äRGER"));
        assert!(same(w, "name.", "NAME"));
        assert!(same(w, "name  ", "name"));
        // NTFS compares these as two names
        assert!(!same(w, "café", "cafe\u{301}"));
        assert!(!same(w, "Straße", "STRASSE"));
        assert!(!same(w, "ﬁle", "FILE"));
    }

    #[test]
    fn exact_is_bytes_and_unsure_is_a_name_that_is_not_unicode() {
        assert!(!same(Fold::Exact, "a", "A"));
        assert_eq!(Fold::Exact.key_bytes(b"\xffA"), b"\xffA");
        assert_eq!(Fold::Phone.key_bytes(b"\xffA"), b"\xffa");
        assert!(Fold::Phone.unsure(b"\xffA"));
        assert!(Fold::Windows.unsure(b"\xc3"));
        assert!(!Fold::Exact.unsure(b"\xffA"));
        assert!(!Fold::Phone.unsure("Straße".as_bytes()));
        assert_eq!(Fold::from(true), Fold::Phone);
        assert_eq!(Fold::from(false), Fold::Exact);
    }
}
