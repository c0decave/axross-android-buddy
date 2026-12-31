//! axross-adb-clipboard, faked (axross-android-companion's
//! docs/ADB-CLIPBOARD.md): `CLASSPATH=<jar> app_process /
//! ...clipboard.Main version=<v> cleanup=<jar>` over the phone's clipboard
//! in [`FakeClip`].

use std::io;
use std::time::Duration;

use crate::Slot;
use crate::phone::{Node, normalize};
use crate::shell::Sink;

pub const MAIN: &str = "io.github.c0decave.axross.clipboard.Main";
/// The fake jar (what the tests pin).
pub const JAR: &[u8] = b"PK\x03\x04 the fake axross-adb-clipboard helper (classes.dex)";

#[derive(Clone, Debug, Default, PartialEq)]
pub enum FakeContent {
    #[default]
    None,
    Text(String),
    Image(String, Vec<u8>),
    Files,
    TooBig(&'static str),
}

/// The phone's clipboard as the helper sees it.
#[derive(Clone, Debug, Default)]
pub struct FakeClip {
    pub content: FakeContent,
    pub sensitive: bool,
    /// The clip's timestamp, counted up by each change.
    pub stamp: u64,
    /// A helper is telling changes now (`watch on`, not ended since).
    pub watching: bool,
    /// Helpers started, running now, and `get`s answered.
    pub starts: u32,
    pub running: u32,
    /// "start" and "end" of each helper, as they happened.
    pub life: Vec<&'static str>,
    /// The helper takes this long to leave after `quit`.
    pub quit_after: Duration,
    /// Copied on the phone while the next `get` is being answered (told
    /// before the answer, as a running watch does).
    pub copy_during_get: Option<FakeContent>,
    pub gets: u32,
    /// Texts set, each with whether it was marked secret.
    pub sets: Vec<(String, bool)>,
    /// The helper ends at the next command (the cable, a crash).
    pub die: bool,
    /// The helper does not start: what it says instead.
    pub refuses: Option<String>,
    /// A line of garbage and then a length far over the limit, for a get.
    pub hostile: bool,
}

impl FakeClip {
    /// The phone's user copies something.
    pub fn put(&mut self, content: FakeContent) {
        self.content = content;
        self.sensitive = false;
        self.stamp += 1;
    }

    fn answer(&self, reveal: Option<u64>) -> Vec<u8> {
        let s = self.stamp;
        if self.hostile {
            return format!("@C CLIP {s} text - 99999999999\n").into_bytes();
        }
        if self.sensitive && reveal != Some(s) {
            return format!("@C CLIP {s} sensitive\n").into_bytes();
        }
        let (head, body): (String, &[u8]) = match &self.content {
            FakeContent::None => ("none".into(), b""),
            FakeContent::Text(t) => (format!("text - {}", t.len()), t.as_bytes()),
            FakeContent::Image(m, b) => (format!("image {m} {}", b.len()), b),
            FakeContent::Files => ("other files".into(), b""),
            FakeContent::TooBig(w) => (format!("toobig {w}"), b""),
        };
        let mut out = format!("@C CLIP {s} {head}\n").into_bytes();
        out.extend_from_slice(body);
        out
    }
}

pub(crate) fn app_process(
    slot: &Slot,
    jar: &str,
    args: &[&str],
    sink: &mut dyn Sink,
) -> io::Result<i32> {
    let ph = &slot.phone;
    {
        let mut p = ph.lock().unwrap();
        let code = match p.files.get(&normalize(jar.as_bytes())) {
            Some(Node::File { data, .. }) => crate::companion::helper_code(data, JAR),
            _ => None,
        };
        if let Some(c) = args.iter().find_map(|a| a.strip_prefix("cleanup=")) {
            p.files.remove(&normalize(c.as_bytes()));
        }
        if code.is_none() {
            drop(p);
            sink.out(b"Error: Could not find or load main class\n")?;
            return Ok(1);
        }
        p.helper_runs.push((MAIN.to_owned(), jar.to_owned()));
        if let Some(why) = p.clip.refuses.clone() {
            drop(p);
            sink.out(format!("@C ERROR {why}\n").as_bytes())?;
            return Ok(1);
        }
        p.clip.starts += 1;
        p.clip.running += 1;
        p.clip.life.push("start");
    }
    let r = lines(slot, sink);
    {
        let mut p = ph.lock().unwrap();
        p.clip.running -= 1;
        p.clip.life.push("end");
        p.clip.watching = false;
    }
    r
}

fn lines(slot: &Slot, sink: &mut dyn Sink) -> io::Result<i32> {
    let ph = &slot.phone;
    sink.out(b"@C READY 1 34\n")?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut watching = false;
    let mut told = 0;
    loop {
        {
            let p = ph.lock().unwrap();
            if watching && p.clip.stamp != told {
                told = p.clip.stamp;
                drop(p);
                sink.out(b"@C EVENT changed\n")?;
            }
        }
        match sink.input_some(&mut chunk, Duration::from_millis(20))? {
            None => {
                if ph.lock().unwrap().clip.die {
                    return Ok(1);
                }
                continue;
            }
            Some(0) => {
                // (leaving takes as long when the stream just ends)
                let wait = ph.lock().unwrap().clip.quit_after;
                std::thread::sleep(wait);
                return Ok(0);
            }
            Some(n) => buf.extend_from_slice(&chunk[..n]),
        }
        while let Some(at) = buf.iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&buf[..at]).into_owned();
            let w: Vec<&str> = line.split(' ').collect();
            if ph.lock().unwrap().clip.die {
                return Ok(1);
            }
            match w.as_slice() {
                ["get"] | ["get", "reveal", _] => {
                    let reveal = w.get(2).and_then(|s| s.parse().ok());
                    let mut p = ph.lock().unwrap();
                    p.clip.gets += 1;
                    let a = p.clip.answer(reveal);
                    if let Some(next) = p.clip.copy_during_get.take() {
                        p.clip.put(next);
                        if watching {
                            told = p.clip.stamp;
                            drop(p);
                            sink.out(b"@C EVENT changed\n")?;
                        } else {
                            drop(p);
                        }
                    } else {
                        drop(p);
                    }
                    sink.out(&a)?;
                }
                [c @ ("settext" | "settext-secret"), n] => {
                    let n: usize = n.parse().unwrap_or(0);
                    while buf.len() < at + 1 + n {
                        match sink.input_some(&mut chunk, Duration::from_millis(20))? {
                            Some(0) => return Ok(1),
                            Some(k) => buf.extend_from_slice(&chunk[..k]),
                            None => {}
                        }
                    }
                    let text = String::from_utf8_lossy(&buf[at + 1..at + 1 + n]).into_owned();
                    buf.drain(at + 1..at + 1 + n);
                    let secret = *c == "settext-secret";
                    let mut p = ph.lock().unwrap();
                    p.clip.sets.push((text.clone(), secret));
                    p.clip.put(FakeContent::Text(text));
                    p.clip.sensitive = secret;
                    drop(p);
                    sink.out(b"@C OK set\n")?;
                }
                ["watch", on] => {
                    watching = *on == "on";
                    ph.lock().unwrap().clip.watching = watching;
                    told = ph.lock().unwrap().clip.stamp;
                    sink.out(b"@C OK watch\n")?;
                }
                ["quit"] => {
                    let wait = ph.lock().unwrap().clip.quit_after;
                    std::thread::sleep(wait);
                    sink.out(b"@C BYE\n")?;
                    return Ok(0);
                }
                _ => return Ok(1),
            }
            buf.drain(..=at);
        }
    }
}
