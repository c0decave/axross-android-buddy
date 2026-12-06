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
        if !self.glob {
            // (the first match decides nearly always: one pass, as a
            // plain `contains` - the frame budget of 100,000 names)
            let n = self.folded.len();
            return match key.find(self.folded.as_str()) {
                None => false,
                Some(at) if ends_whole(key, at + n) => true,
                Some(_) => key
                    .match_indices(self.folded.as_str())
                    .any(|(at, m)| ends_whole(key, at + m.len())),
            };
        }
        let k: Vec<char> = key.chars().collect();
        glob(&self.chars, &k)
    }

    /// Whether a name matches.
    pub fn matches(&self, name: &[u8]) -> bool {
        self.is_empty() || self.matches_key(&fold_name(name))
    }

    /// The pattern for the phone's `find -iname` (toybox: fnmatch, ASCII
    /// case only): at least every name this pattern matches - a run of
    /// anything but plain ASCII (a letter that folds or decomposes, `[`,
    /// `\`, a control character) becomes `*`; the exact match is made
    /// here ([`NamePattern::matches`]) on what comes back.
    pub fn find_arg(&self) -> String {
        let src = if self.glob {
            self.text.clone()
        } else {
            format!("*{}*", self.text)
        };
        let mut out = String::with_capacity(src.len());
        for c in src.chars() {
            let plain = c.is_ascii_graphic() && !matches!(c, '[' | ']' | '\\') || c == ' ';
            let c = if plain { c } else { '*' };
            if !(c == '*' && out.ends_with('*')) {
                out.push(c);
            }
        }
        if out.is_empty() { "*".into() } else { out }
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

/// `*` and `?` over characters, iteratively (a star's last place is
/// tried again: linear for one star, never exponential).
fn glob(p: &[char], k: &[char]) -> bool {
    let (mut pi, mut ki) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ki < k.len() {
        if pi < p.len() && p[pi] == '?' {
            pi += 1;
            ki += 1;
            while ki < k.len() && combining(k[ki]) {
                ki += 1;
            }
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ki));
            pi += 1;
        } else if pi < p.len()
            && p[pi] == k[ki]
            // (a letter's accent is the pattern's too, or no match)
            && (k.get(ki + 1).is_none_or(|&c| !combining(c))
                || p.get(pi + 1).is_some_and(|&c| combining(c)))
        {
            pi += 1;
            ki += 1;
        } else if let Some((sp, sk)) = star {
            pi = sp + 1;
            ki = sk + 1;
            star = Some((sp, sk + 1));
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
        assert_eq!(NamePattern::new("photo").find_arg(), "*photo*");
        assert_eq!(NamePattern::new("*.apk").find_arg(), "*.apk");
        assert_eq!(NamePattern::new("ärger").find_arg(), "*rger*");
        assert_eq!(NamePattern::new("a[1]\\").find_arg(), "*a*1*");
        assert_eq!(NamePattern::new("x\ny").find_arg(), "*x*y*");
        assert_eq!(NamePattern::new("-rf").find_arg(), "*-rf*");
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
}
