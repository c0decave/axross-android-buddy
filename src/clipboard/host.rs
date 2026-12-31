//! This computer's clipboard (arboard), on one worker thread that lives as
//! long as the program: on X11 and on Wayland the program that set a clip
//! serves it, so the handle that set it stays open. Every read, write and
//! decode happens there; the window only sends requests and takes events.

use super::concealed::Mark;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

use super::{Clip, Content, Key, MAX_TEXT, Picture};

/// What a clipboard of this computer holds.
#[derive(Clone, PartialEq, Eq)]
pub enum HostContent {
    Empty,
    Text(String),
    Image(buddy_media::Rgba),
    /// Something else (files, say): named only.
    Other,
}

/// This computer's clipboard. The tests have a fake one.
pub trait HostClipboard: Send {
    fn get(&mut self) -> Result<HostContent, String>;
    /// The program that put the clip there marked it as a secret.
    fn mark(&mut self) -> Mark;
    /// `secret`: ask history managers not to keep it.
    fn set_text(&mut self, text: &str, secret: bool) -> Result<(), String>;
    fn set_image(&mut self, picture: &buddy_media::Rgba, secret: bool) -> Result<(), String>;
}

/// The system's clipboard.
#[derive(Default)]
pub struct System(Option<arboard::Clipboard>);

impl System {
    fn open(&mut self) -> Result<&mut arboard::Clipboard, String> {
        if self.0.is_none() {
            self.0 = Some(arboard::Clipboard::new().map_err(say)?);
        }
        self.0.as_mut().ok_or_else(|| "no clipboard".into())
    }
}

fn say(e: arboard::Error) -> String {
    // (the errors name no content)
    format!("this computer's clipboard: {e}")
}

impl HostClipboard for System {
    fn mark(&mut self) -> Mark {
        super::concealed::mark()
    }

    fn get(&mut self) -> Result<HostContent, String> {
        let c = self.open()?;
        match c.get_text() {
            Ok(t) if !t.is_empty() => return Ok(HostContent::Text(t)),
            Ok(_) | Err(arboard::Error::ContentNotAvailable) => {}
            Err(arboard::Error::ConversionFailure) => return Ok(HostContent::Other),
            Err(e) => return Err(say(e)),
        }
        match c.get_image() {
            Ok(i) => Ok(HostContent::Image(buddy_media::Rgba {
                width: u32::try_from(i.width).unwrap_or(0),
                height: u32::try_from(i.height).unwrap_or(0),
                pixels: i.bytes.into_owned(),
            })),
            Err(arboard::Error::ContentNotAvailable) => Ok(HostContent::Empty),
            Err(arboard::Error::ConversionFailure) => Ok(HostContent::Other),
            Err(e) => Err(say(e)),
        }
    }

    fn set_text(&mut self, text: &str, secret: bool) -> Result<(), String> {
        let set = self.open()?.set();
        let set = if secret { exclude(set) } else { set };
        set.text(text).map_err(say)
    }

    fn set_image(&mut self, p: &buddy_media::Rgba, secret: bool) -> Result<(), String> {
        let set = self.open()?.set();
        let set = if secret { exclude(set) } else { set };
        set.image(arboard::ImageData {
            width: p.width as usize,
            height: p.height as usize,
            bytes: p.pixels.as_slice().into(),
        })
        .map_err(say)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn exclude(set: arboard::Set<'_>) -> arboard::Set<'_> {
    use arboard::SetExtLinux;
    set.exclude_from_history()
}

#[cfg(windows)]
fn exclude(set: arboard::Set<'_>) -> arboard::Set<'_> {
    use arboard::SetExtWindows;
    set.exclude_from_history().exclude_from_cloud()
}

#[cfg(target_os = "macos")]
fn exclude(set: arboard::Set<'_>) -> arboard::Set<'_> {
    use arboard::SetExtApple;
    set.exclude_from_history()
}

/// A clipboard in memory, for the tests (shared: the test reads and writes
/// it as another program would).
#[derive(Clone)]
pub struct Fake(pub Arc<Mutex<FakeState>>);

pub struct FakeState {
    pub content: HostContent,
    /// The content is marked as a password manager marks one.
    pub marked: bool,
    /// The system can't be asked for the mark.
    pub mark_unreadable: bool,
    /// Setting fails.
    pub broken: bool,
    /// Reads so far.
    pub reads: u32,
    pub sets: u32,
    pub secret_sets: u32,
}

impl Default for Fake {
    fn default() -> Self {
        Fake(Arc::new(Mutex::new(FakeState {
            content: HostContent::Empty,
            marked: false,
            mark_unreadable: false,
            broken: false,
            reads: 0,
            sets: 0,
            secret_sets: 0,
        })))
    }
}

impl Fake {
    pub fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()) // gui-ok: the tests' fake, a short lock
    }
}

impl HostClipboard for Fake {
    fn mark(&mut self) -> Mark {
        let s = self.state();
        match (s.marked, s.mark_unreadable) {
            (true, _) => Mark::Secret,
            (false, true) => Mark::Unreadable,
            _ => Mark::Absent,
        }
    }

    fn get(&mut self) -> Result<HostContent, String> {
        let mut s = self.state();
        s.reads += 1;
        Ok(s.content.clone())
    }

    fn set_text(&mut self, text: &str, secret: bool) -> Result<(), String> {
        let mut s = self.state();
        if s.broken {
            return Err("this computer's clipboard: broken".into());
        }
        s.sets += 1;
        s.secret_sets += u32::from(secret);
        s.content = HostContent::Text(text.to_owned());
        s.marked = secret;
        Ok(())
    }

    fn set_image(&mut self, p: &buddy_media::Rgba, secret: bool) -> Result<(), String> {
        let mut s = self.state();
        s.sets += 1;
        s.secret_sets += u32::from(secret);
        s.content = HostContent::Image(p.clone());
        s.marked = secret;
        Ok(())
    }
}

/// Where a picture to send comes from.
pub enum HostCmd {
    Read,
    /// Put on the clipboard; the answer is what it reads back as. The last:
    /// the phone whose Screen page asked, to be told how it went.
    Set(Content, bool, Option<String>),
    /// Read once a second and tell of changes.
    Watch(bool),
    /// A picture file chosen or dropped: read, checked, handed back.
    Open(std::path::PathBuf),
}

pub enum HostEvent {
    Clip(Result<Clip, String>),
    /// A change seen while watching.
    Changed(Clip),
    /// Set: what the clipboard now reads as, to be remembered as ours;
    /// whether it was a secret; who asked.
    Set(Result<Vec<Key>, String>, bool, Option<String>),
    Opened(Result<Picture, String>),
}

/// The worker's handle; dropping it ends the worker.
pub struct HostHandle {
    cmds: Sender<HostCmd>,
    pub events: Receiver<HostEvent>,
}

impl HostHandle {
    pub fn send(&self, c: HostCmd) {
        let _ = self.cmds.send(c);
    }
}

const EVERY: Duration = Duration::from_secs(1);

pub fn start(jobs: &crate::jobs::Jobs, mut clipboard: Box<dyn HostClipboard>) -> HostHandle {
    let (cmds, rx) = crossbeam_channel::unbounded();
    let (tx, events) = crossbeam_channel::unbounded();
    jobs.spawn("clipboard of this computer", move |jobs| {
        let tell = |e: HostEvent| {
            let _ = tx.send(e);
            jobs.repaint();
        };
        let mut watching = false;
        let mut last: Option<Key> = None;
        loop {
            let cmd = match rx.recv_timeout(EVERY) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            match cmd {
                Some(HostCmd::Read) => tell(HostEvent::Clip(read(clipboard.as_mut()))),
                Some(HostCmd::Set(content, secret, asker)) => {
                    let r = set(clipboard.as_mut(), &content, secret);
                    // (what was set is not a change to tell of)
                    if let Ok(keys) = &r {
                        last = keys.last().copied();
                    }
                    tell(HostEvent::Set(r, secret, asker));
                }
                Some(HostCmd::Watch(on)) => {
                    watching = on;
                    if on {
                        // (what is there now is not new)
                        last = look(clipboard.as_mut()).ok().and_then(|s| s.key);
                    }
                }
                Some(HostCmd::Open(path)) => tell(HostEvent::Opened(open(&path))),
                None => {}
            }
            // (the raw content is told apart first: a picture is encoded
            // again only when it is another one)
            if watching
                && rx.is_empty()
                && let Ok(seen) = look(clipboard.as_mut())
                && let Some(k) = seen.key
                && last != Some(k)
            {
                last = Some(k);
                tell(HostEvent::Changed(clip_of(seen)));
            }
        }
    });
    HostHandle { cmds, events }
}

/// What is on the clipboard, not yet made into a clip: cheap to compare.
struct Seen {
    content: HostContent,
    /// What the program that put it there marked it as.
    mark: Mark,
    key: Option<Key>,
}

fn look(c: &mut dyn HostClipboard) -> Result<Seen, String> {
    // (the mark asked before and after: another program may copy between)
    let before = c.mark();
    let content = c.get()?;
    let mark = c.mark().worst(before);
    let key = match &content {
        HostContent::Text(t) => Some(super::text_key(t)),
        HostContent::Image(p) => Some(super::pixels_key(p)),
        _ => None,
    };
    Ok(Seen { content, mark, key })
}

fn clip_of(seen: Seen) -> Clip {
    let content = match seen.content {
        HostContent::Empty => Content::Empty,
        HostContent::Text(t) if t.len() > MAX_TEXT => Content::Refused(super::TOO_BIG_TEXT.into()),
        HostContent::Text(t) => Content::text(t),
        HostContent::Image(p) => match super::picture_of(p) {
            Ok(p) => Content::Image(p),
            Err(e) => Content::Refused(e),
        },
        HostContent::Other => Content::Named("something that is neither text nor a picture"),
    };
    let mut clip = Clip::new(content, 0);
    clip.secret = seen.mark == Mark::Secret;
    clip.unsure = seen.mark == Mark::Unreadable;
    clip
}

fn read(c: &mut dyn HostClipboard) -> Result<Clip, String> {
    look(c).map(clip_of)
}

/// Set and read back: the keys of what was set and of what is there now (a
/// platform may change line ends or the alpha channel).
fn set(c: &mut dyn HostClipboard, content: &Content, secret: bool) -> Result<Vec<Key>, String> {
    match content {
        Content::Text { text, .. } => c.set_text(text, secret)?,
        Content::Image(p) => c.set_image(&p.pixels()?, secret)?,
        _ => return Err("there is nothing to copy".into()),
    }
    let mut keys: Vec<Key> = content.key().into_iter().collect();
    keys.extend(read(c).ok().and_then(|c| c.content.key()));
    Ok(keys)
}

/// A picture file the user chose: within the limits, checked.
// gui-worker: the host clipboard's thread
fn open(path: &std::path::Path) -> Result<Picture, String> {
    use std::io::Read;
    let meta = std::fs::metadata(path).map_err(|e| format!("the file: {e}"))?;
    if !meta.is_file() {
        return Err("that is not a file".into());
    }
    let f = std::fs::File::open(path).map_err(|e| format!("the file: {e}"))?;
    let mut bytes = Vec::new();
    f.take(super::MAX_IMAGE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the file: {e}"))?;
    super::picture(bytes)
}
