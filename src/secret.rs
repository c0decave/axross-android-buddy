//! A phone's PIN, password or pattern for one unlock attempt: never
//! printed (its Debug says `<hidden>`, it has no Display), never cloned,
//! overwritten when dropped. Never logged or saved - held only for the one
//! attempt, then gone (the idea of the wireless branch's pairing `Secret`).

use std::fmt;

pub struct Secret(String);

impl Secret {
    pub fn new(s: String) -> Secret {
        Secret(s)
    }

    /// The secret itself: for the one command that types it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// `text` with the secret replaced (an answer or an error that echoed
    /// the command).
    pub fn redact(&self, text: &str) -> String {
        if self.0.is_empty() {
            text.to_owned()
        } else {
            text.replace(&self.0, "<hidden>")
        }
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<hidden>)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// A string's bytes overwritten, then emptied (best effort: copies the
/// allocator or the text field made earlier are not reached).
pub fn wipe(s: &mut String) {
    let mut b = std::mem::take(s).into_bytes();
    b.iter_mut().for_each(|c| *c = 0);
    std::hint::black_box(&b);
}

/// The same for bytes.
pub fn wipe_bytes(b: &mut Vec<u8>) {
    b.iter_mut().for_each(|c| *c = 0);
    std::hint::black_box(&*b);
    b.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_printed_and_redacted() {
        let s = Secret::new("4711".into());
        assert_eq!(format!("{s:?}"), "Secret(<hidden>)");
        assert_eq!(
            s.redact("input text 4711: refused"),
            "input text <hidden>: refused"
        );
        assert_eq!(s.expose(), "4711");
        let mut t = String::from("1234");
        wipe(&mut t);
        assert!(t.is_empty());
    }
}
