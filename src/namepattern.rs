//! A name as the file manager's filter, quick search and type-ahead
//! compare it (0.2.1): folded as the phone's shared storage folds names
//! (`buddy_device::fold::Fold::Phone`: NFD, full case folding, the
//! ignorable code points left out), so `ä` / `Ä` / `a\u{308}` and `É` /
//! `é` are one, and `Straße` is `STRASSE`.
//!
//! A pattern is plain text ("contains") or, with `*` or `?` in it, a
//! wildcard pattern over the whole name: `*` any run of characters, `?`
//! one character (with the accents that follow it: an `ä` written as `a`
//! and a combining diaeresis is one character). Nothing else is special -
//! `[`, `\` and quotes are plain characters.
//!
//! Accents count: `a` never matches the `a` of an `ä` (a match never ends
//! between a letter and its accent), as the phone's `find -iname` - which
//! the quick search runs there - does not either.

use buddy_device::fold::Fold;

/// A name folded for comparing (the keys made once per listing).
pub fn fold_name(name: &[u8]) -> String {
    match std::str::from_utf8(name) {
        Ok(s) => Fold::Phone.key(s),
        Err(_) => Fold::Phone.key(&String::from_utf8_lossy(name)),
    }
}

/// [`fold_name`] of text typed.
pub fn fold_text(text: &str) -> String {
    Fold::Phone.key(text)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamePattern {
    /// As typed (trimmed).
    text: String,
    folded: String,
    /// The folded pattern's characters (wildcards only).
    chars: Vec<char>,
    glob: bool,
    /// The common wildcard shapes, matched without the general walk (the
    /// filter's frame budget over 100,000 names: review 0.2.1 L4).
    shape: Shape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    /// `*text*` (or plain text): contains.
    Contains(String),
    /// `*text`: ends with.
    Suffix(String),
    /// `text*`: starts with (a whole character at its end).
    Prefix(String),
    /// `text`: the whole name.
    Exact(String),
    /// `a*b*c` (no `?`): a start, middles found in turn, an end - one
    /// pass, never a walk back (the leftmost match of each is the one).
    Parts(String, Vec<String>, String),
    /// With `?`: the same, each part matched a character at a time (`?`
    /// one character and its accents) - a start, middles, an end.
    Segs(Seg, Vec<Seg>, Seg, bool),
}

/// A part of a wildcard pattern between its `*`s: its characters (`?` any
/// one) and the literal text it starts with (made once: found with one
/// search, never a walk over every place).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seg {
    chars: Vec<char>,
    /// The same as bytes for a name of plain ASCII (`?` is one byte
    /// there): None when it has a character no such name has.
    bytes: Option<Vec<u8>>,
    /// Its literal runs as (offset, bytes), for the ASCII compare.
    chunks: Vec<(usize, Vec<u8>)>,
    /// Its first literal run, and how many `?` come before it.
    anchor: String,
    before: usize,
}

impl Seg {
    fn new(chars: Vec<char>) -> Seg {
        let before = chars.iter().take_while(|&&c| c == '?').count();
        let anchor = chars[before..].iter().take_while(|&&c| c != '?').collect();
        let bytes: Option<Vec<u8>> = chars
            .iter()
            .all(char::is_ascii)
            .then(|| chars.iter().map(|&c| c as u8).collect());
        let mut chunks: Vec<(usize, Vec<u8>)> = Vec::new();
        if let Some(b) = &bytes {
            let mut i = 0;
            while i < b.len() {
                if b[i] == b'?' {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < b.len() && b[i] != b'?' {
                    i += 1;
                }
                chunks.push((start, b[start..i].to_vec()));
            }
        }
        Seg {
            chars,
            bytes,
            chunks,
            anchor,
            before,
        }
    }
}

/// The shape of a folded wildcard pattern.
fn shape_of(p: &str) -> Shape {
    if p.contains('?') {
        let mut parts: Vec<Vec<char>> = p.split('*').map(|x| x.chars().collect()).collect();
        let starred = parts.len() > 1;
        let last = if starred {
            parts.pop().unwrap_or_default()
        } else {
            Vec::new()
        };
        let first = parts.remove(0);
        parts.retain(|m| !m.is_empty());
        return Shape::Segs(
            Seg::new(first),
            parts.into_iter().map(Seg::new).collect(),
            Seg::new(last),
            starred,
        );
    }
    let lead = p.starts_with('*');
    let trail = p.len() > 1 && p.ends_with('*') || (p == "*");
    let inner = p.trim_matches('*');
    if inner.contains('*') {
        let mut parts: Vec<String> = p.split('*').map(str::to_owned).collect();
        let last = parts.pop().unwrap_or_default();
        let first = if parts.is_empty() {
            String::new()
        } else {
            parts.remove(0)
        };
        parts.retain(|m| !m.is_empty());
        return Shape::Parts(first, parts, last);
    }
    let t = inner.to_owned();
    match (lead, trail) {
        (true, true) => Shape::Contains(t),
        (true, false) => Shape::Suffix(t),
        (false, true) => Shape::Prefix(t),
        (false, false) => Shape::Exact(t),
    }
}

/// A combining mark: it belongs to the character before it.
fn combining(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

impl NamePattern {
    pub fn new(text: &str) -> NamePattern {
        let text = text.trim().to_owned();
        let folded = fold_text(&text);
        let glob = folded.contains(['*', '?']);
        NamePattern {
            chars: if glob {
                folded.chars().collect()
            } else {
                Vec::new()
            },
            shape: if glob {
                shape_of(&folded)
            } else {
                Shape::Contains(folded.clone())
            },
            text,
            folded,
            glob,
        }
    }

    /// Nothing typed: every name matches.
    pub fn is_empty(&self) -> bool {
        self.folded.is_empty()
    }

    /// The pattern as typed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether it has wildcards (else it means "contains").
    pub fn is_glob(&self) -> bool {
        self.glob
    }

    /// Whether a name's folded key ([`fold_name`]) matches.
    pub fn matches_key(&self, key: &str) -> bool {
        if self.folded.is_empty() {
            return true;
        }
        match &self.shape {
            // (the first match decides nearly always: one pass, as a
            // plain `contains` - the frame budget of 100,000 names)
            Shape::Contains(t) => match key.find(t.as_str()) {
                None => false,
                Some(at) if ends_whole(key, at + t.len()) => true,
                Some(_) => key
                    .match_indices(t.as_str())
                    .any(|(at, m)| ends_whole(key, at + m.len())),
            },
            Shape::Suffix(t) => key.ends_with(t.as_str()),
            Shape::Prefix(t) => starts_with_whole(key, t),
            Shape::Exact(t) => key == t,
            Shape::Parts(first, mids, last) => parts_match(key, first, mids, last),
            // (a name of plain ASCII - nearly all: bytes, no accents)
            Shape::Segs(first, mids, last, starred) if key.is_ascii() => {
                segs_match_ascii(key, first, mids, last, *starred)
            }
            Shape::Segs(first, mids, last, starred) => segs_match(key, first, mids, last, *starred),
        }
    }

    /// Whether a name matches.
    pub fn matches(&self, name: &[u8]) -> bool {
        self.is_empty() || self.matches_key(&fold_name(name))
    }

    /// The pattern for the phone's `find -iname` (toybox: bionic's
    /// fnmatch - bytes, ASCII case only): at least every name this pattern
    /// matches (review 0.2.1 L2). The pattern's plain ASCII characters in
    /// their order, with `*` around and between each (an ignorable code
    /// point - a soft hyphen - may stand anywhere in a name and is left
    /// out by the fold); `?` and every character a name's non-ASCII
    /// character can fold or decompose to ([`FROM_FOLDS`]: `ß` is "ss",
    /// `ﬁ` "fi", the Kelvin sign "k"...), anything else not plain ASCII,
    /// `[`, `]` and `\` become `*`. The exact match is made here
    /// ([`NamePattern::matches`]) on every name that comes back.
    pub fn find_arg(&self) -> String {
        let mut out = String::from("*");
        for c in self.text.chars() {
            let plain = (c.is_ascii_graphic() || c == ' ')
                && !matches!(c, '[' | ']' | '\\' | '*' | '?')
                && !FROM_FOLDS.contains(c.to_ascii_lowercase());
            if plain {
                out.push(c);
                out.push('*');
            }
        }
        out
    }
}

/// Whether a match that ends at byte `at` of `key` ends a whole
/// character (no accent of it follows).
pub fn ends_whole(key: &str, at: usize) -> bool {
    key[at..].chars().next().is_none_or(|c| !combining(c))
}

/// Whether `key` starts with `prefix` (both folded), a whole character
/// at its end (the type-ahead).
pub fn starts_with_whole(key: &str, prefix: &str) -> bool {
    key.starts_with(prefix) && ends_whole(key, prefix.len())
}

/// The ASCII characters (lower case) a non-ASCII character's fold can
/// give whole - not as the base of an accent: what the phone's byte-wise
/// `-iname` can't see in a name the fold matches (the test
/// `from_folds_is_complete` derives it from all of Unicode).
pub const FROM_FOLDS: &str = ";`afiklnst";

/// [`Shape::Parts`]: `first` at the start (a whole character at its
/// end), each of `mids` in turn after it (its first match that ends a
/// whole character), `last` at the end after them.
fn parts_match(k: &str, first: &str, mids: &[String], last: &str) -> bool {
    if !first.is_empty() && !starts_with_whole(k, first) {
        return false;
    }
    let mut pos = first.len();
    for m in mids {
        let Some(end) = k[pos..]
            .match_indices(m.as_str())
            .map(|(at, x)| pos + at + x.len())
            .find(|&end| ends_whole(k, end))
        else {
            return false;
        };
        pos = end;
    }
    k.len() >= pos + last.len() && k.ends_with(last) && k.is_char_boundary(k.len() - last.len())
}

/// A part of a pattern (`?` any one character with its accents) at byte
/// `pos` of `k`: where it ends (a whole character), or None.
fn seg_at(k: &str, pos: usize, seg: &[char]) -> Option<usize> {
    let at = |i: usize| k.get(i..).and_then(|r| r.chars().next());
    let mut i = pos;
    for (j, &c) in seg.iter().enumerate() {
        let kc = at(i)?;
        i += kc.len_utf8();
        if c == '?' {
            while let Some(m) = at(i).filter(|&m| combining(m)) {
                i += m.len_utf8();
            }
        } else if c != kc
            || (at(i).is_some_and(combining) && !seg.get(j + 1).is_some_and(|&n| combining(n)))
        {
            return None;
        }
    }
    Some(i)
}

/// `n` characters (each with its accents) back from byte `i` of `k`.
fn back(k: &str, mut i: usize, n: usize) -> Option<usize> {
    for _ in 0..n {
        loop {
            let c = k.get(..i)?.chars().next_back()?;
            i -= c.len_utf8();
            if !combining(c) {
                break;
            }
        }
    }
    Some(i)
}

/// The first place at or after `from` where `seg` matches, and its end
/// (`to_end`: the end of `k` only): found by its literal run, the `?`s
/// before it stepped back over - never a try at every place, but for a
/// part of `?`s alone.
fn find_seg(k: &str, from: usize, seg: &Seg, to_end: bool) -> Option<usize> {
    let ok = |s: usize| seg_at(k, s, &seg.chars).filter(|&e| !to_end || e == k.len());
    if seg.anchor.is_empty() {
        let mut s = from;
        loop {
            if let Some(e) = ok(s) {
                return Some(e);
            }
            s += k.get(s..)?.chars().next()?.len_utf8();
        }
    }
    let mut s = from;
    while let Some(i) = k.get(s..).and_then(|r| r.find(seg.anchor.as_str())) {
        if let Some(start) = back(k, s + i, seg.before).filter(|&st| st >= from)
            && let Some(e) = ok(start)
        {
            return Some(e);
        }
        s += i + 1;
        while !k.is_char_boundary(s) {
            s += 1;
        }
    }
    None
}

/// Where a part that ends at the end of `k` starts (each `?` one
/// character with its accents, a literal its character), or None.
fn seg_back(k: &str, seg: &[char]) -> Option<usize> {
    let mut i = k.len();
    for &c in seg.iter().rev() {
        if c == '?' {
            i = back(k, i, 1)?;
        } else {
            let kc = k.get(..i)?.chars().next_back()?;
            if kc != c {
                return None;
            }
            i -= kc.len_utf8();
        }
    }
    Some(i)
}

/// [`Shape::Segs`]: `first` at the start, each of `mids` (its leftmost
/// place) after it, `last` at the end - or, with no `*` (`starred`
/// false), `first` the whole name.
fn segs_match(k: &str, first: &Seg, mids: &[Seg], last: &Seg, starred: bool) -> bool {
    let Some(mut pos) = seg_at(k, 0, &first.chars) else {
        return false;
    };
    if !starred {
        return pos == k.len();
    }
    for m in mids {
        let Some(end) = find_seg(k, pos, m, false) else {
            return false;
        };
        pos = end;
    }
    // (the end part: stepped back from the end, then checked forward)
    last.chars.is_empty()
        || seg_back(k, &last.chars)
            .is_some_and(|st| st >= pos && seg_at(k, st, &last.chars) == Some(k.len()))
}

/// [`segs_match`] for a name of plain ASCII: a byte a character.
fn segs_match_ascii(ks: &str, first: &Seg, mids: &[Seg], last: &Seg, starred: bool) -> bool {
    let k = ks.as_bytes();
    let (Some(f), Some(l)) = (&first.bytes, &last.bytes) else {
        return false;
    };
    if !chunks_at(k, first, f.len(), 0) {
        return false;
    }
    if !starred {
        return f.len() == k.len();
    }
    let mut pos = f.len();
    for m in mids {
        let Some(mb) = &m.bytes else { return false };
        let mut found = None;
        let mut s = pos;
        while s + mb.len() <= k.len() {
            // (the literal run found by std's search, the ?s before it
            // stepped back over)
            let at = if m.anchor.is_empty() {
                s
            } else {
                // (ASCII: every byte a character's start)
                match ks[s + m.before..].find(m.anchor.as_str()) {
                    Some(i) => s + i,
                    None => break,
                }
            };
            if chunks_at(k, m, mb.len(), at) {
                found = Some(at + mb.len());
                break;
            }
            s = at + 1;
        }
        let Some(end) = found else { return false };
        pos = end;
    }
    k.len() >= pos + l.len() && chunks_at(k, last, l.len(), k.len() - l.len())
}

/// A part of `len` bytes at byte `at` of an ASCII name: its literal runs
/// compared as slices (memcmp), the `?`s between them taken as they are.
fn chunks_at(k: &[u8], seg: &Seg, len: usize, at: usize) -> bool {
    if k.len() < at + len {
        return false;
    }
    for (o, c) in &seg.chunks {
        if k[at + o..at + o + c.len()] != c[..] {
            return false;
        }
    }
    true
}

/// `*` and `?` over the characters of `k`, iteratively (a star's last
/// place is tried again): the reference the shapes are tested against.
#[cfg(test)]
fn glob(p: &[char], k: &str) -> bool {
    let at = |i: usize| k[i..].chars().next();
    let (mut pi, mut ki) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while let Some(kc) = at(ki) {
        let kl = kc.len_utf8();
        if pi < p.len() && p[pi] == '?' {
            pi += 1;
            ki += kl;
            while let Some(c) = at(ki).filter(|&c| combining(c)) {
                ki += c.len_utf8();
            }
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ki));
            pi += 1;
        } else if pi < p.len()
            && p[pi] == kc
            // (a letter's accent is the pattern's too, or no match)
            && (at(ki + kl).is_none_or(|c| !combining(c))
                || p.get(pi + 1).is_some_and(|&c| combining(c)))
        {
            pi += 1;
            ki += kl;
        } else if let Some((sp, sk)) = star {
            let next = sk + at(sk).map_or(1, char::len_utf8);
            pi = sp + 1;
            ki = next;
            star = Some((sp, next));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, name: &str) -> bool {
        NamePattern::new(p).matches(name.as_bytes())
    }

    #[test]
    fn contains_and_wildcards() {
        assert!(m("", "x"));
        assert!(m("PHOTO", "my-photo.jpg"));
        assert!(!m("photos", "my-photo.jpg"));
        assert!(m("*.apk", "Base.APK"));
        assert!(!m("*.apk", "base.apk.part"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "abbc"));
        assert!(m("*a*b*c*", "xxaxxbxxcxx"));
        assert!(m("**", ""));
        assert!(m("IMG_*_2026*", "img_0001_20260101.jpg"));
        // nothing else is special
        assert!(m("[1]", "track[1].mp3"));
        assert!(!m("[1]", "track1.mp3"));
        assert!(m("a\\b", "a\\b"));
        assert!(m("'$(x)'", "it's '$(x)'.txt"));
    }

    #[test]
    fn unicode_folds() {
        assert!(m("ä", "ÄRGER.txt"));
        assert!(m("ärger", "A\u{308}rger"));
        assert!(m("strasse", "Straße.pdf"));
        assert!(m("é*", "Été.png"));
        // a "?" takes a letter with its accent
        assert!(m("?rger*", "ärger.txt"));
        assert!(m("caf?", "cafe\u{301}"));
        assert!(!m("ä", "a.txt"));
        // accents count: an "a" is not the "a" of an "ä"
        assert!(!m("a", "ärger"));
        assert!(!m("*a*", "ärger"));
        assert!(m("*a*", "ärger-a"));
        assert!(starts_with_whole(
            &fold_name("Äpfel".as_bytes()),
            &fold_text("ä")
        ));
        assert!(!starts_with_whole(
            &fold_name("Äpfel".as_bytes()),
            &fold_text("a")
        ));
        assert!(starts_with_whole(
            &fold_name("Apfel".as_bytes()),
            &fold_text("A")
        ));
    }

    #[test]
    fn the_find_argument_matches_at_least_as_much() {
        // (the plain ASCII characters in their order, * around and between;
        // what a fold can give - s, t, f, i, l, k, n, a... - left to *)
        assert_eq!(NamePattern::new("photo").find_arg(), "*p*h*o*o*");
        assert_eq!(NamePattern::new("*.apk").find_arg(), "*.*p*");
        assert_eq!(NamePattern::new("ärger").find_arg(), "*r*g*e*r*");
        assert_eq!(NamePattern::new("[1]\\").find_arg(), "*1*");
        assert_eq!(NamePattern::new("x\ny").find_arg(), "*x*y*");
        assert_eq!(NamePattern::new("-rf").find_arg(), "*-*r*");
        assert_eq!(NamePattern::new("").find_arg(), "*");
        assert!(!NamePattern::new("a\nb").find_arg().contains('\n'));
    }

    #[test]
    fn a_hundred_thousand_names_in_a_blink() {
        let keys: Vec<String> = (0..100_000)
            .map(|i| fold_name(format!("IMG_{i:06}_Ärger.jpg").as_bytes()))
            .collect();
        for p in ["ärger", "*_0999??_*.JPG"] {
            let p = NamePattern::new(p);
            let t = std::time::Instant::now();
            let n = keys.iter().filter(|k| p.matches_key(k)).count();
            assert!(n > 0);
            assert!(
                t.elapsed() < std::time::Duration::from_millis(500),
                "{:?}",
                t.elapsed()
            );
        }
    }

    /// FROM_FOLDS is what all of Unicode folds to (see its text).
    #[test]
    fn from_folds_is_complete() {
        let mut set = std::collections::BTreeSet::new();
        for u in 0x80u32..=0x10FFFF {
            let Some(c) = char::from_u32(u) else { continue };
            let f: Vec<char> = fold_text(&c.to_string()).chars().collect();
            for (i, &x) in f.iter().enumerate() {
                if x.is_ascii() && !f.get(i + 1).is_some_and(|&n| combining(n)) {
                    set.insert(x.to_ascii_lowercase());
                }
            }
        }
        let got: String = set.into_iter().collect();
        assert_eq!(FROM_FOLDS, got);
    }

    /// Review 0.2.1 L2: what the local match takes, the phone's byte-wise,
    /// ASCII-case fnmatch of find_arg takes too.
    #[test]
    fn the_phone_finds_at_least_what_the_filter_shows() {
        fn fnmatch(p: &[u8], n: &[u8]) -> bool {
            let (mut pi, mut ni) = (0, 0);
            let mut star: Option<(usize, usize)> = None;
            while ni < n.len() {
                if pi < p.len() && (p[pi] == b'?' || p[pi].eq_ignore_ascii_case(&n[ni])) {
                    pi += 1;
                    ni += 1;
                } else if pi < p.len() && p[pi] == b'*' {
                    star = Some((pi, ni));
                    pi += 1;
                } else if let Some((sp, sn)) = star {
                    pi = sp + 1;
                    ni = sn + 1;
                    star = Some((sp, sn + 1));
                } else {
                    return false;
                }
            }
            p[pi..].iter().all(|&c| c == b'*')
        }
        for (pat, name) in [
            ("strasse", "Straße.pdf"),
            ("file", "\u{fb01}le.txt"),
            ("caf?", "café"),
            ("foo", "fo\u{ad}o.txt"),
            ("kelvin", "\u{212a}elvin.txt"),
            ("*.jpg", "IMG_1.JPG"),
            ("ärger", "A\u{308}rger.txt"),
            ("photo", "my-photo.jpg"),
            ("a?c*", "abc.txt"),
            ("$(x)", "it's $(x).jpg"),
        ] {
            let p = NamePattern::new(pat);
            assert!(p.matches(name.as_bytes()), "{pat} ~ {name}");
            assert!(
                fnmatch(p.find_arg().as_bytes(), name.as_bytes()),
                "{pat}: {} misses {name:?}",
                p.find_arg()
            );
        }
    }

    /// Review 0.2.1 L4: the wildcard filter of 100,000 names - the common
    /// shapes without the general walk, the walk without a copy.
    #[test]
    fn the_wildcard_filter_of_100k_names_is_fast() {
        let keys: Vec<String> = (0..100_000)
            .map(|i| fold_name(format!("IMG_{i:06}_holiday_photo_from_the_trip.jpg").as_bytes()))
            .collect();
        for p in [
            "img_00*_*0?.*g",
            "*?.jpg",
            "????",
            "*.jpg",
            "*.png",
            "img_0*",
            "img_0*_*trip*.jpg",
            "*a*b*c*d*e*",
            "im",
        ] {
            let p = NamePattern::new(p);
            // (the thread's CPU time, the least of three runs: a busy machine's
            // waits are not the pattern's own cost)
            let took = (0..3)
                .map(|_| {
                    let t = crate::test_clock::thread_cpu();
                    std::hint::black_box(keys.iter().filter(|k| p.matches_key(k)).count());
                    crate::test_clock::thread_cpu().saturating_sub(t)
                })
                .min()
                .unwrap();
            // (wall time of a debug build on a shared machine: the frame's
            // CPU budget is tests/gui.rs's)
            assert!(
                took < std::time::Duration::from_millis(150),
                "{}: {took:?}",
                p.text()
            );
        }
    }

    /// The shapes match what the general walk matches.
    #[test]
    fn the_shapes_agree_with_the_walk() {
        let names = [
            "IMG_0001_trip.jpg",
            "img_2.JPG",
            "a.jpg.txt",
            "ärger.jpg",
            "a\u{308}rger",
            "abcabc",
            "x",
            "",
            "Straße.pdf",
            "jpg",
            ".jpg",
        ];
        let pats = [
            "?",
            "??",
            "?*",
            "*?",
            "a?c*",
            "*?rger*",
            "img_?0*_*trip*.?pg",
            "?bc*a?c",
            "*.j?g",
            "caf?",
            "*?.*",
            "*.jpg",
            "img*",
            "*trip*",
            "img_0*_*trip*.jpg",
            "*a*b*c*",
            "a*c",
            "*",
            "**",
            "x",
            "*ä*",
            "ä*",
            "a*",
            "*ss*",
            "*.*",
            "j*g",
            "*abc",
            "abc*abc",
        ];
        for p in pats {
            // (plain text means "contains": the walk of *text*)
            let np = NamePattern::new(p);
            let walk_p: Vec<char> = if np.is_glob() {
                np.chars.clone()
            } else {
                format!("*{}*", fold_text(p)).chars().collect()
            };
            for n in names {
                let key = fold_name(n.as_bytes());
                let walk = glob(&walk_p, &key);
                assert_eq!(np.matches_key(&key), walk, "{p} ~ {n:?}");
            }
        }
    }
}
