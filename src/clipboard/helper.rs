//! axross-adb-clipboard (axross-android-companion's docs/ADB-CLIPBOARD.md):
//! the helper that reads, watches and sets the phone's clipboard as the
//! shell, with no app coming to the front. Its pin, and the lines it speaks.
//!
//! It is a release asset of the companion, checked like the other helpers
//! (crate::helper_source). Unlike them it is not required of a release
//! build: without it the page reads through the companion.

use std::io;

use super::{Content, MAX_IMAGE, MAX_TEXT};

/// The companion's version that ships the helper. No release carries it
/// yet: set this and [`PINNED`] with the one that does.
pub const CLIPBOARD_RELEASE: &str = "0.6.0";

/// Released helpers (the companion release's SHA256SUMS), newest first.
pub const PINNED: &[(&str, &str)] = &[];

/// Whether `version` is in [`PINNED`] (for the release build's gate).
pub const fn pinned(version: &str) -> bool {
    let mut i = 0;
    while i < PINNED.len() {
        let (a, b) = (PINNED[i].0.as_bytes(), version.as_bytes());
        let mut k = 0;
        while k < a.len() && a.len() == b.len() && a[k] == b[k] {
            k += 1;
        }
        if a.len() == b.len() && k == a.len() {
            return true;
        }
        i += 1;
    }
    false
}

pub const MAIN_CLASS: &str = "io.github.c0decave.axross.clipboard.Main";
/// The largest jar taken.
pub const MAX_JAR: u64 = 1 << 20;
/// The oldest Android the helper runs on (8.0).
pub const MIN_SDK: u32 = 26;

pub const HELPER: crate::helper_source::Helper = crate::helper_source::Helper {
    kind: "clipboard",
    release: CLIPBOARD_RELEASE,
    verify,
};

pub fn jar_name(version: &str) -> String {
    format!("axross-adb-clipboard-{version}.jar")
}

/// The pin of this build: the released one, or in a debug build the
/// tests' (and a tester's) `BUDDY_CLIPBOARD_TEST_PIN`.
pub fn pin() -> Option<[u8; 32]> {
    let test = cfg!(debug_assertions)
        .then(|| std::env::var("BUDDY_CLIPBOARD_TEST_PIN").ok())
        .flatten();
    test.and_then(|h| buddy_companion::setup::digest_bytes(&h))
        .or_else(|| {
            PINNED
                .iter()
                .find(|(v, _)| *v == CLIPBOARD_RELEASE)
                .and_then(|(_, h)| buddy_companion::setup::digest_bytes(h))
        })
}

pub fn verify(jar: &[u8]) -> Result<(), String> {
    if crate::companion_update::jar_trusted("clipboard", jar) {
        return Ok(());
    }
    let want = pin().ok_or("the clipboard helper is not pinned in this build yet")?;
    if crate::companion_get::sha256(jar) == want {
        Ok(())
    } else {
        Err("the clipboard helper is not the pinned build: not used".into())
    }
}

/// The helper beside the program (or `BUDDY_CLIPBOARD_JAR`), checked.
// gui-worker: the clipboard worker
pub fn find_jar() -> Result<Vec<u8>, String> {
    if pin().is_none() {
        return Err("no released companion carries the clipboard helper yet".into());
    }
    let mut places: Vec<std::path::PathBuf> = std::env::var_os("BUDDY_CLIPBOARD_JAR")
        .map(Into::into)
        .into_iter()
        .collect();
    places.extend(
        crate::companion_get::bundle_dirs()
            .into_iter()
            .chain(crate::companion_get::cache_dir())
            .map(|d| d.join(jar_name(CLIPBOARD_RELEASE))),
    );
    for p in places {
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        if meta.is_file()
            && meta.len() <= MAX_JAR
            && let Ok(b) = std::fs::read(&p)
            && verify(&b).is_ok()
        {
            return Ok(b);
        }
    }
    Err(format!(
        "the clipboard helper ({}) is not beside the program",
        jar_name(CLIPBOARD_RELEASE)
    ))
}

/// What the helper says.
#[derive(PartialEq, Eq)]
pub enum Line {
    Ready(u32),
    /// Why it did not start.
    Refused(String),
    Clip(u64, Answer),
    /// `OK set` / `OK watch`.
    Ok,
    Error(String),
    Changed,
    Bye,
}

#[derive(PartialEq, Eq)]
pub enum Answer {
    None,
    Sensitive,
    Text(Vec<u8>, String),
    Image(Vec<u8>),
    Other(String),
    TooBig(String),
    Unreadable,
}

impl Answer {
    /// What the page shows for it (a picture is decoded: on a worker).
    pub fn content(self) -> Content {
        match self {
            Answer::None => Content::Empty,
            Answer::Sensitive => Content::Sensitive,
            Answer::Text(bytes, also) => {
                let also = also
                    .split(',')
                    .filter_map(|a| match a {
                        "html" => Some("HTML"),
                        "uri" => Some("an address"),
                        "more" => Some("further items"),
                        _ => None,
                    })
                    .collect();
                match String::from_utf8(bytes) {
                    Ok(t) => Content::Text {
                        text: t.into(),
                        also,
                        truncated: false,
                    },
                    Err(e) => Content::Text {
                        text: String::from_utf8_lossy(e.as_bytes()).into_owned().into(),
                        also,
                        truncated: false,
                    },
                }
            }
            Answer::Image(bytes) => match super::picture(bytes) {
                Ok(p) => Content::Image(p),
                Err(e) => Content::Refused(e),
            },
            Answer::Other(w) => Content::Named(match w.as_str() {
                "files" => "a file",
                "uri" => "an address",
                "intent" => "an app's intent",
                _ => "an address into data that is not opened",
            }),
            Answer::TooBig(w) if w == "image" => Content::Refused(super::TOO_BIG_IMAGE.into()),
            Answer::TooBig(_) => Content::Refused(super::TOO_BIG_TEXT.into()),
            Answer::Unreadable => Content::Refused(
                "the app that holds it did not give it (try copying it again)".into(),
            ),
        }
    }
}

/// The longest header line read.
const MAX_LINE: usize = 200;
/// The most other lines (the platform's) passed over before giving up.
const MAX_NOISE: usize = 200;

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_owned())
}

// gui-worker: the clipboard helper's reader
fn raw_line(r: &mut impl io::Read) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    loop {
        if r.read(&mut b)? == 0 {
            return Ok((!line.is_empty()).then(|| String::from_utf8_lossy(&line).into_owned()));
        }
        if b[0] == b'\n' {
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
        if line.len() < MAX_LINE {
            line.push(b[0]);
        }
    }
}

// gui-worker: the clipboard helper's reader
fn payload(r: &mut impl io::Read, len: &str, max: usize) -> io::Result<Vec<u8>> {
    let n: usize = len.parse().map_err(|_| bad("a length"))?;
    // (checked before anything is allocated)
    if n > max {
        return Err(bad("a length over the limit"));
    }
    let mut v = vec![0u8; n];
    r.read_exact(&mut v)?;
    Ok(v)
}

fn clean(w: &str) -> String {
    w.chars().filter(|c| !c.is_control()).take(60).collect()
}

/// The helper's next line (None: it ended). Lines that are not its own are
/// passed over; a length over the limit ends the stream.
// gui-worker: the clipboard helper's reader
pub fn read_line(r: &mut impl io::Read) -> io::Result<Option<Line>> {
    for _ in 0..MAX_NOISE {
        let Some(line) = raw_line(r)? else {
            return Ok(None);
        };
        let Some(line) = line.trim_end().strip_prefix("@C ") else {
            continue;
        };
        let w: Vec<&str> = line.split(' ').collect();
        return Ok(Some(match w.as_slice() {
            ["READY", "1", sdk] => Line::Ready(sdk.parse().map_err(|_| bad("the version"))?),
            ["ERROR", "set", class] => Line::Error(clean(class)),
            ["ERROR", rest @ ..] => Line::Refused(clean(&rest.join(" "))),
            ["OK", ..] => Line::Ok,
            ["EVENT", "changed"] => Line::Changed,
            ["BYE"] => Line::Bye,
            ["CLIP", stamp, rest @ ..] => {
                let stamp = stamp.parse().map_err(|_| bad("a stamp"))?;
                Line::Clip(
                    stamp,
                    match rest {
                        ["none"] => Answer::None,
                        ["sensitive"] => Answer::Sensitive,
                        ["text", also, len] => {
                            Answer::Text(payload(r, len, MAX_TEXT)?, clean(also))
                        }
                        ["image", _, len] => Answer::Image(payload(r, len, MAX_IMAGE)?),
                        ["other", what] => Answer::Other(clean(what)),
                        ["toobig", what] => Answer::TooBig(clean(what)),
                        ["unreadable"] => Answer::Unreadable,
                        _ => return Err(bad("an answer not understood")),
                    },
                )
            }
            _ => return Err(bad("a line not understood")),
        }));
    }
    Err(bad("no line of the helper's"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(bytes: &[u8]) -> Vec<Line> {
        let mut r = bytes;
        std::iter::from_fn(|| read_line(&mut r).unwrap()).collect()
    }

    #[test]
    fn the_lines_of_the_document() {
        let got = lines(
            b"WARNING: linker: noise\n@C READY 1 34\n@C CLIP 7 text html,more 3\nabc\
              @C CLIP 0 image image/png 2\n\x89P@C CLIP 8 sensitive\n@C EVENT changed\n\
              @C CLIP 9 other files\n@C CLIP 9 toobig image\n@C OK set\n@C ERROR set X\n@C BYE\n",
        );
        assert_eq!(got.len(), 10);
        assert!(got[0] == Line::Ready(34));
        assert!(got[1] == Line::Clip(7, Answer::Text(b"abc".to_vec(), "html,more".into())));
        assert!(got[2] == Line::Clip(0, Answer::Image(b"\x89P".to_vec())));
        assert!(got[3] == Line::Clip(8, Answer::Sensitive));
        assert!(got[4] == Line::Changed);
    }

    #[test]
    fn a_length_over_the_limit_or_a_strange_line_ends_it() {
        for bad in [
            &b"@C CLIP 1 text - 1048577\n"[..],
            b"@C CLIP 1 image image/png 999999999999\n",
            b"@C CLIP x none\n",
            b"@C WHAT\n",
            b"@C CLIP 1 text - 5\nab",
        ] {
            let mut r = bad;
            assert!(read_line(&mut r).is_err(), "{}", bad.len());
        }
        let noise = b"x\n".repeat(MAX_NOISE + 1);
        assert!(read_line(&mut &noise[..]).is_err());
    }

    #[test]
    fn an_unpinned_helper_is_refused() {
        if std::env::var_os("BUDDY_CLIPBOARD_TEST_PIN").is_none() {
            assert!(verify(b"anything").is_err());
        }
    }
}
