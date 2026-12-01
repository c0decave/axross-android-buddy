//! Commands from argv: each argument single-quoted, words checked.
//!
//! - [`Cmd::arg`] takes a word we chose or checked (no control characters);
//! - [`Cmd::path`] takes any byte path but NUL (single quotes keep even a
//!   newline literal), with `--` before paths left to the caller's command
//!   (`rm -rf -- <path>`);
//! - the patterns ([`is_package`], [`is_permission`], ...) gate everything
//!   that names a thing on the phone.

use buddy_adb::{AdbError, Result, shell::quote};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd(Vec<u8>);

impl Cmd {
    /// A program by its fixed name (`pm`, `getprop`, ...).
    pub fn new(program: &str) -> Cmd {
        debug_assert!(
            program
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-./".contains(&c))
        );
        Cmd(program.as_bytes().to_vec())
    }

    /// A word (an option, a checked name): refused with a control character.
    pub fn arg(mut self, a: &str) -> Result<Cmd> {
        if a.chars().any(|c| c.is_control()) {
            return Err(AdbError::Refused("a control character in a command".into()));
        }
        self.0.push(b' ');
        self.0.extend_from_slice(&quote(a.as_bytes()));
        Ok(self)
    }

    /// A word we wrote ourselves (no check needed: a literal).
    pub fn lit(mut self, a: &'static str) -> Cmd {
        debug_assert!(!a.chars().any(|c| c.is_control()));
        self.0.push(b' ');
        self.0.extend_from_slice(&quote(a.as_bytes()));
        self
    }

    /// A path on the phone: any bytes but NUL.
    pub fn path(mut self, p: &[u8]) -> Result<Cmd> {
        buddy_adb::sync::check_path(p)?;
        self.0.push(b' ');
        self.0.extend_from_slice(&quote(p));
        Ok(self)
    }

    /// `;` and the next command.
    pub fn then(mut self, next: Cmd) -> Cmd {
        self.0.extend_from_slice(b"; ");
        self.0.extend_from_slice(&next.0);
        self
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// How long the command is.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many bytes `path(p)` adds.
    pub fn path_cost(p: &[u8]) -> usize {
        1 + quote(p).len()
    }
}

/// Commands joined with `;` into as few commands as fit in `budget` bytes
/// each (one alone may be longer: it goes by itself).
pub fn joined(parts: Vec<Cmd>, budget: usize) -> Vec<Cmd> {
    let mut out: Vec<Cmd> = Vec::new();
    for p in parts {
        match out.last_mut() {
            Some(c) if c.len() + 2 + p.len() <= budget => {
                let last = std::mem::replace(c, Cmd(Vec::new()));
                *c = last.then(p);
            }
            _ => out.push(p),
        }
    }
    out
}

/// `head` with as many of `paths` as fit in `budget` bytes per command.
pub fn with_paths(head: &Cmd, paths: &[Vec<u8>], budget: usize) -> Result<Vec<Cmd>> {
    let mut out = Vec::new();
    let mut c = head.clone();
    let mut n = 0;
    for p in paths {
        if n > 0 && c.len() + Cmd::path_cost(p) > budget {
            out.push(std::mem::replace(&mut c, head.clone()));
            n = 0;
        }
        c = c.path(p)?;
        n += 1;
    }
    if n > 0 {
        out.push(c);
    }
    Ok(out)
}

/// An Android package name: `[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z0-9_]+)+`,
/// at most 255 characters.
pub fn is_package(s: &str) -> bool {
    if s.is_empty() || s.len() > 255 || !s.as_bytes()[0].is_ascii_alphabetic() {
        return false;
    }
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
}

/// A permission name (`android.permission.CAMERA`, vendor ones alike).
pub fn is_permission(s: &str) -> bool {
    is_package(s)
}

/// A property name: `[A-Za-z0-9_.\-:@]{1,128}`.
pub fn is_property(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-:@".contains(&c))
}

pub fn package(s: &str) -> Result<&str> {
    if is_package(s) {
        Ok(s)
    } else {
        Err(AdbError::Refused("not a package name".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn building() {
        let c = Cmd::new("rm")
            .lit("-rf")
            .lit("--")
            .path(b"/sdcard/a b'c\nd")
            .unwrap();
        assert_eq!(c.bytes(), b"rm '-rf' '--' '/sdcard/a b'\\''c\nd'");
        assert!(Cmd::new("pm").arg("a\nb").is_err());
        assert!(Cmd::new("ls").path(b"a\0b").is_err());
    }

    #[test]
    fn names() {
        assert!(is_package("org.example.notes"));
        assert!(is_package("com.android.settings"));
        assert!(!is_package("notes"));
        assert!(!is_package("org.example;rm"));
        assert!(!is_package(".x.y"));
        assert!(!is_package("org..x"));
        assert!(is_property("ro.build.version.sdk"));
        assert!(!is_property("ro.x y"));
    }

    /// Random byte strings through the quoting and back through a POSIX
    /// single-quote reader: always the same bytes (a seeded loop: no
    /// proptest offline).
    #[test]
    fn quoting_round_trips() {
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..5000 {
            let len = (next() % 40) as usize;
            let s: Vec<u8> = (0..len)
                .map(|_| match next() % 8 {
                    0 => b'\'',
                    1 => b'\n',
                    2 => b'\\',
                    3 => b'"',
                    4 => b'$',
                    _ => (next() % 255 + 1) as u8,
                })
                .collect();
            let q = quote(&s);
            assert_eq!(unquote(&q), s);
        }
    }

    /// A POSIX shell's reading of a word made of single-quoted parts and
    /// backslash escapes.
    fn unquote(q: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < q.len() {
            match q[i] {
                b'\'' => {
                    i += 1;
                    while q[i] != b'\'' {
                        out.push(q[i]);
                        i += 1;
                    }
                }
                b'\\' => {
                    i += 1;
                    out.push(q[i]);
                }
                c => panic!("unquoted byte {c}"),
            }
            i += 1;
        }
        out
    }
}
