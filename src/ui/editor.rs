//! The file editor (0.3.0, docs/FILES.md "Edit files"): a phone's file in
//! three views of one buffer - **hex** (offset | hex | ASCII, 8, 16 or 32
//! bytes a row), **ASCII** (the bytes as characters, the others as dots)
//! and **UTF-8 text** - with overwrite and insert, a selection, copy and
//! paste as hex or as text, a search for bytes or text, go to an offset,
//! undo and redo, and a safe save (`buddy_device::edit`).
//!
//! - The model is `crate::editbuf`: the views show and change its bytes;
//!   the text view's codec keeps every byte (invalid UTF-8 as marked
//!   characters, CRLF and a BOM as they were).
//! - Everything slow runs on a worker (src/fileedit.rs): the read, a page
//!   of a large file, a search, the save. The GUI draws the rows it shows,
//!   no more: the hex and ASCII views paint their visible rows only, in
//!   windows of [`WINDOW`] bytes; the text view takes files up to
//!   [`TEXT_LIMIT`].
//! - A file above `edit::EDIT_LIMIT` (16 MiB) opens read-only, a page of
//!   1 MiB at a time.
//! - Nothing here logs; copies go to this computer's clipboard only on the
//!   user's Copy (as the file manager's own: SECURITY.md).

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use buddy_adb::Cancel;
use buddy_adb::text::show_bytes;
use buddy_device::Device;
use buddy_device::edit::{EditError, How, PAGE, Version};
use buddy_device::files;
use buddy_device::info::human_bytes;
use egui::{Key, Modifiers, RichText, Sense, TextStyle, Ui};

use super::kit;
use crate::editbuf::{self, Buffer, Eol, Needle, TextForm};
use crate::fileedit::{self, EditEv, SaveTo};
use crate::jobs::{DeviceKey, Jobs};

/// The text view takes files up to this size (a larger one: hex and ASCII):
/// egui lays the whole text out again on every key - 512 KiB stays within
/// the frame budget (tests/fileedit_gui.rs).
pub const TEXT_LIMIT: usize = 512 << 10;
/// The hex and ASCII views show a file in parts of this size (one scroll
/// area each; the cursor or "Next part" moves on).
pub const WINDOW: usize = 4 << 20;
/// A copy to the clipboard takes at most this many bytes.
pub const COPY_LIMIT: usize = 1 << 20;
/// A text with many bytes that are no UTF-8 (each one marked: a section of
/// its own to lay out) is shown in the text view up to this size only - a
/// Latin-1 text of [`TEXT_LIMIT`] took 60-130 ms a frame (review 2, M7).
pub const MARKED_TEXT_LIMIT: usize = 64 << 10;
/// "Many": more bytes that are no UTF-8 than this.
pub const MARKS_MANY: usize = 1000;
/// A tab's label shows at most this many characters of the name.
pub const TAB_CHARS: usize = 40;
/// The pages of a large file kept in memory.
const PAGES_KEPT: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Hex,
    Ascii,
    Text,
}

/// Which column of the hex view has the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Col {
    Hex,
    Ascii,
}

enum Load {
    Loading {
        since: Instant,
        done: u64,
        total: u64,
    },
    Ready,
    Failed(String),
}

/// A file above the edit limit: read a page at a time.
struct Paged {
    size: u64,
    pages: HashMap<u64, Vec<u8>>,
    order: VecDeque<u64>,
    asked: Option<u64>,
    /// A page that was not read, and why (another page is still asked for;
    /// "Try again" asks for this one again).
    failed: Option<(u64, String)>,
}

impl Paged {
    /// Whether page `page` is to be asked for now: none asked, and not the
    /// one that failed (that one waits for "Try again").
    fn wants(&self, page: u64) -> bool {
        self.asked.is_none() && self.failed.as_ref().is_none_or(|(f, _)| *f != page)
    }
}

struct Saving {
    since: Instant,
    done: u64,
    total: u64,
}

/// The file changed on the phone: what was opened, what is there now, what
/// the save would write.
pub struct Conflict {
    pub was: Option<Version>,
    pub now: Option<Version>,
    pub ours: String,
}

#[derive(Default)]
struct Find {
    open: bool,
    query: String,
    hex: bool,
    fold: bool,
    seq: u64,
    busy: Option<Instant>,
    focus: bool,
    forward: bool,
}

/// Whether the text view takes these bytes: up to [`TEXT_LIMIT`], and a
/// text with many bytes that are no UTF-8 up to [`MARKED_TEXT_LIMIT`].
pub fn text_ok_for(b: &[u8]) -> bool {
    if b.len() > TEXT_LIMIT {
        return false;
    }
    if b.len() <= MARKED_TEXT_LIMIT {
        return true;
    }
    let mut bad = 0;
    for c in b.utf8_chunks() {
        bad += c.invalid().len();
        if bad > MARKS_MANY {
            return false;
        }
    }
    true
}

/// What the pane is asked to do after the editor's frame.
#[derive(Debug, PartialEq, Eq)]
pub enum EditorOut {
    /// The phone's folder changed (a copy saved there): list it again.
    Refresh(Vec<u8>),
}

thread_local! {
    /// The last copy or cut as text in any editor (the window's thread
    /// only): the text put on the clipboard and the bytes it stands for -
    /// a paste of that text, in this editor or another file's, pastes
    /// these bytes (review 1 M3: the text is lossy, CRLF comes back as
    /// LF; a cut in one file pasted into another lost its bytes while the
    /// bytes were kept by the editor they were cut from).
    static CLIP: std::cell::RefCell<Option<(String, Vec<u8>)>> =
        const { std::cell::RefCell::new(None) };
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub struct Editor {
    pub id: u64,
    pub path: Vec<u8>,
    /// The file's name as shown.
    pub name: String,
    via_link: Option<Vec<u8>>,
    load: Load,
    /// The running job's cancel (the read, a save).
    cancel: Cancel,
    /// The page reads' own cancel (a reload stops them, never a save).
    page_cancel: Cancel,
    /// The number of the read running or done: a result of an older read
    /// (a page, the file) is dropped (review 1 L7, review 2 M5).
    load_gen: u64,
    find_cancel: Cancel,
    pub buf: Buffer,
    paged: Option<Paged>,
    mode: u32,
    version: Option<Version>,
    pub view: View,
    pub col: Col,
    pub cursor: usize,
    low: bool,
    /// Overwrite mode, a half-typed byte: what the byte was before
    /// (Backspace puts it back).
    half: Option<u8>,
    pub anchor: Option<usize>,
    pub insert: bool,
    pub width: usize,
    win: usize,
    scroll_to: Option<usize>,
    visible: (usize, usize),
    text: String,
    form: TextForm,
    text_of: Option<u64>,
    marks: usize,
    text_cursor_to: Option<(usize, usize)>,
    /// The text view's cursor (a character index) as egui's field last had it.
    text_cursor: Option<usize>,
    /// The other end of the text view's selection (a character index).
    text_anchor: Option<usize>,
    /// The last match found: where, how long, in which bytes (a search
    /// back from it starts before it - review 2 M3).
    found: Option<(usize, usize, u64)>,
    find: Find,
    goto: Option<String>,
    /// The go-to field takes the keyboard (Ctrl+G, the button: review 2 H3).
    goto_focus: bool,
    saving: Option<Saving>,
    pub conflict: Option<Conflict>,
    /// The shell user may not write there: why, and whether the phone has su.
    pub denied: Option<(String, bool)>,
    /// Root mode for this file: the user's explicit choice (asked).
    pub root: bool,
    ask_root: bool,
    pub ask_close: bool,
    ask_reload: bool,
    close_after_save: bool,
    /// Closed by the user while its save ran: hidden until the save ends -
    /// then removed, or (the save failed) shown again (review 1 M1).
    pub closing: bool,
    /// The save of a closing editor failed: the pane shows it again.
    reopened: bool,
    /// Done: the pane removes it.
    pub closed: bool,
    pub note: Option<(String, bool)>,
    focus_view: bool,
    out: Vec<EditorOut>,
}

impl Editor {
    /// An editor for the phone's file `path`, its read started.
    pub fn open(jobs: &Jobs, key: &DeviceKey, dev: &Device, path: Vec<u8>) -> Editor {
        let mut e = Editor::new(path);
        e.start_load(jobs, key, dev);
        e
    }

    fn new(path: Vec<u8>) -> Editor {
        let name = show_bytes(files::base_name(&path), 200);
        Editor {
            id: next_id(),
            path,
            name,
            via_link: None,
            load: Load::Ready,
            cancel: Cancel::new(),
            page_cancel: Cancel::new(),
            load_gen: 0,
            find_cancel: Cancel::new(),
            buf: Buffer::new(Vec::new()),
            paged: None,
            mode: 0o644,
            version: None,
            view: View::Hex,
            col: Col::Hex,
            cursor: 0,
            low: false,
            half: None,
            anchor: None,
            insert: false,
            width: 16,
            win: 0,
            scroll_to: None,
            visible: (0, 0),
            text: String::new(),
            form: TextForm {
                bom: false,
                eol: Eol::None,
            },
            text_of: None,
            marks: 0,
            text_cursor_to: None,
            text_cursor: None,
            text_anchor: None,
            found: None,
            find: Find {
                forward: true,
                ..Default::default()
            },
            goto: None,
            goto_focus: false,
            saving: None,
            conflict: None,
            denied: None,
            root: false,
            ask_root: false,
            ask_close: false,
            ask_reload: false,
            close_after_save: false,
            closing: false,
            reopened: false,
            closed: false,
            note: None,
            focus_view: false,
            out: Vec::new(),
        }
    }

    fn start_load(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        self.cancel.cancel();
        self.cancel = Cancel::new();
        self.page_cancel.cancel();
        self.page_cancel = Cancel::new();
        self.load_gen += 1;
        self.load = Load::Loading {
            since: Instant::now(),
            done: 0,
            total: 0,
        };
        fileedit::open(
            jobs,
            key.clone(),
            dev.clone(),
            self.id,
            self.load_gen,
            self.path.clone(),
            self.cancel.clone(),
        );
    }

    /// Whether the bytes differ from the file's on the phone.
    pub fn dirty(&self) -> bool {
        self.buf.dirty()
    }

    pub fn saving(&self) -> bool {
        self.saving.is_some()
    }

    pub fn ready(&self) -> bool {
        matches!(self.load, Load::Ready)
    }

    /// Read-only: a large file, or while it is read or saved.
    pub fn read_only(&self) -> bool {
        self.paged.is_some() || self.saving.is_some() || !self.ready()
    }

    pub fn large(&self) -> bool {
        self.paged.is_some()
    }

    /// The tab's label: the name (at most [`TAB_CHARS`] characters: the
    /// whole one is in the editor's header - review 2 L6), a dot when
    /// changed.
    pub fn label(&self) -> String {
        let mut name: String = self.name.chars().take(TAB_CHARS).collect();
        if name.len() < self.name.len() {
            name.push('…');
        }
        if self.dirty() {
            format!("{name} ●")
        } else {
            name
        }
    }

    /// Closing: asked first when the bytes are not saved.
    pub fn request_close(&mut self) {
        if self.dirty() || self.saving() {
            self.ask_close = true;
        } else {
            self.close_now();
        }
    }

    /// Closed: its jobs stopped (a save that runs is never cut: the
    /// editor stays, hidden, until it ends - review 1 M1).
    fn close_now(&mut self) {
        self.find_cancel.cancel();
        self.page_cancel.cancel();
        if self.saving() {
            self.closing = true;
        } else {
            self.cancel.cancel();
            self.closed = true;
        }
    }

    /// Its unsaved bytes dropped and the editor closed (the user's answer
    /// for a phone that is gone).
    pub fn drop_changes(&mut self) {
        self.find_cancel.cancel();
        self.page_cancel.cancel();
        self.cancel.cancel();
        self.closed = true;
    }

    /// The save of a closing editor failed: taken once - the pane shows
    /// the editor again.
    pub fn take_reopened(&mut self) -> bool {
        std::mem::take(&mut self.reopened)
    }

    /// Whether the phone's file `path` is the one open here (the path
    /// clicked, or the link it was opened through - review 2 L8).
    pub fn shows(&self, path: &[u8]) -> bool {
        self.path == path || self.via_link.as_deref() == Some(path)
    }

    /// Its bytes, to save on this computer (a phone that is gone).
    pub fn bytes_snapshot(&mut self) -> std::sync::Arc<Vec<u8>> {
        self.buf.snapshot()
    }

    /// The find bar, its field focused (Ctrl+F).
    pub fn open_find(&mut self) {
        self.find.open = true;
        self.find.focus = true;
    }

    /// What the pane is to do (taken).
    pub fn take_out(&mut self) -> Vec<EditorOut> {
        std::mem::take(&mut self.out)
    }

    /// A job's result.
    pub fn event(&mut self, ev: EditEv) {
        match ev {
            EditEv::Progress { done, total } => {
                if let Load::Loading {
                    done: d, total: t, ..
                } = &mut self.load
                {
                    (*d, *t) = (done, total);
                }
                if let Some(s) = &mut self.saving {
                    (s.done, s.total) = (done, total);
                }
            }
            EditEv::Opened { load, result } => {
                if load == self.load_gen && matches!(self.load, Load::Loading { .. }) {
                    self.opened(result);
                }
            }
            EditEv::Page { load, page, result } => {
                // (a page of an older read: dropped - review 1 L7, review 2 M5)
                if load != self.load_gen {
                    return;
                }
                let Some(p) = &mut self.paged else { return };
                if p.asked == Some(page) {
                    p.asked = None;
                }
                match result {
                    Ok(b) => {
                        p.pages.insert(page, b);
                        p.order.push_back(page);
                        while p.order.len() > PAGES_KEPT {
                            if let Some(old) = p.order.pop_front() {
                                p.pages.remove(&old);
                            }
                        }
                        if p.failed.as_ref().is_some_and(|(f, _)| *f == page) {
                            p.failed = None;
                        }
                    }
                    Err(EditError::Cancelled) => {}
                    Err(e) => p.failed = Some((page, e.to_string())),
                }
            }
            EditEv::SavedHere(r) => {
                self.note = Some(match r {
                    Ok(at) => (
                        format!(
                            "Your unsaved bytes are on this computer now: {} (the phone's file is unchanged).",
                            at.display()
                        ),
                        false,
                    ),
                    Err(e) => (format!("Not saved on this computer: {e}."), true),
                });
            }
            EditEv::Found { seq, at } => {
                if seq != self.find.seq {
                    return;
                }
                self.find.busy = None;
                match at {
                    Some((at, len)) => {
                        self.found = Some((at, len.max(1), self.buf.state()));
                        self.select(at, len.max(1));
                        self.note = Some((format!("Found at offset 0x{at:X} ({at})."), false));
                    }
                    None => {
                        self.note = Some((
                            if self.find.forward {
                                "Not found after the cursor.".into()
                            } else {
                                "Not found before the cursor.".into()
                            },
                            false,
                        ));
                    }
                }
            }
            EditEv::Saved {
                state,
                ours,
                copy,
                result,
            } => self.saved(state, ours, copy, result),
        }
    }

    fn opened(&mut self, r: Result<buddy_device::edit::Opened, EditError>) {
        // (the first read picks the view; a reload keeps the user's -
        // review 1 I3)
        let first = self.version.is_none();
        match r {
            Ok(o) => {
                // (its hard links, temporary files left beside it: said)
                if !o.notes.is_empty() {
                    let t: Vec<String> = o.notes.iter().map(|n| format!("Note: {n}.")).collect();
                    self.note = Some((t.join(" "), false));
                }
                self.path = o.path;
                self.name = show_bytes(files::base_name(&self.path), 200);
                self.via_link = o.via_link;
                self.mode = o.mode;
                self.version = Some(o.version.clone());
                match o.data {
                    Some(d) => {
                        // (text opens in the text view, anything else in hex)
                        let text = text_ok_for(&d) && editbuf::looks_like_text(&d);
                        let text_ok = text_ok_for(&d);
                        self.buf = Buffer::new(d);
                        self.paged = None;
                        self.text_of = None;
                        if self.view == View::Text && !text_ok {
                            self.view = View::Hex;
                        } else if text && first {
                            self.view = View::Text;
                        }
                    }
                    None => {
                        self.buf = Buffer::new(Vec::new());
                        self.paged = Some(Paged {
                            size: o.version.size,
                            pages: HashMap::new(),
                            order: VecDeque::new(),
                            asked: None,
                            failed: None,
                        });
                        if self.view == View::Text {
                            self.view = View::Hex;
                        }
                    }
                }
                // (a half-typed byte of the bytes before is gone with them:
                // the next digit starts a byte - review 1 H2)
                self.load = Load::Ready;
                self.cursor = self.cursor.min(self.max_cursor());
                self.anchor = None;
                self.low = false;
                self.half = None;
                self.text_cursor = None;
                self.text_anchor = None;
                self.win = 0;
                self.follow_cursor();
                self.focus_view = true;
            }
            Err(EditError::Cancelled) => self.closed = true,
            Err(e) => self.load = Load::Failed(e.to_string()),
        }
    }

    fn saved(
        &mut self,
        state: u64,
        ours: String,
        copy: bool,
        result: Result<buddy_device::edit::Saved, EditError>,
    ) {
        self.saving = None;
        let saved_ok = result.is_ok();
        match result {
            Ok(s) => {
                if copy {
                    self.out.push(EditorOut::Refresh(files::parent(&s.path)));
                    self.path = s.path.clone();
                    self.name = show_bytes(files::base_name(&self.path), 200);
                    self.via_link = None;
                    // (the copy is the shell user's file: root mode was
                    // chosen for the file it was made from)
                    self.root = false;
                }
                self.version = Some(s.version.clone());
                self.buf.mark_saved_state(state);
                self.conflict = None;
                self.denied = None;
                let mut t = if copy {
                    format!(
                        "Saved as a copy: {} - the editor now shows the copy.",
                        self.name
                    )
                } else {
                    "Saved.".to_owned()
                };
                if let Some(h) = &s.version.sha256 {
                    t.push_str(&format!(
                        " Checked on the phone: {} bytes, SHA-256 {}…",
                        s.version.size,
                        &h[..12.min(h.len())]
                    ));
                }
                for n in &s.notes {
                    t.push_str(&format!(" Note: {n}."));
                }
                self.note = Some((t, false));
                if (self.close_after_save || self.closing) && !self.dirty() {
                    self.closed = true;
                }
            }
            Err(EditError::Changed { now }) => {
                self.conflict = Some(Conflict {
                    was: self.version.clone(),
                    now,
                    ours,
                });
            }
            Err(EditError::Denied { why, su }) => {
                self.denied = Some((why, su));
                self.note = None;
            }
            Err(EditError::Exists) => {
                self.note = Some((
                    "Not saved: a file of that name exists already.".into(),
                    true,
                ));
            }
            Err(EditError::Cancelled) => {
                self.note = Some((
                    "Not saved: cancelled - the file on the phone is as it was.".into(),
                    false,
                ));
            }
            // (the file may well be the new version: not "not saved" -
            // review 1 L5)
            Err(EditError::Unsure(m)) => {
                self.note = Some((
                    format!(
                        "Saved or not - not known: {m}. Reload to see which version the phone has (your bytes stay here until then)."
                    ),
                    true,
                ));
            }
            Err(e) => {
                self.note = Some((format!("Not saved: {e}."), true));
            }
        }
        // ("Save and close" holds for the save it started: one that did
        // not go through - cancelled too - leaves the editor open, and a
        // later plain save does not close it)
        if !saved_ok {
            self.close_after_save = false;
        }
        // (closed while the save ran, and it did not save: shown again,
        // its bytes and the reason with it)
        if self.closing && !self.closed {
            self.closing = false;
            self.reopened = true;
            let why = match &self.note {
                Some((t, _)) if self.conflict.is_none() && self.denied.is_none() => t.clone(),
                _ => "see the question below.".to_owned(),
            };
            self.note = Some((
                format!("Not closed, the save did not end well: {why}"),
                true,
            ));
        }
    }

    /// Bytes in the file (a large file's whole size).
    pub fn len(&self) -> usize {
        match &self.paged {
            Some(p) => p.size as usize,
            None => self.buf.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The byte at `i` (None: a page not read yet, or past the end).
    fn byte(&self, i: usize) -> Option<u8> {
        match &self.paged {
            None => self.buf.bytes().get(i).copied(),
            Some(p) => {
                let page = i as u64 / PAGE;
                p.pages
                    .get(&page)
                    .and_then(|b| b.get(i - (page * PAGE) as usize).copied())
            }
        }
    }

    /// The selection: anchor to cursor, both bytes in it.
    pub fn selection(&self) -> Option<std::ops::Range<usize>> {
        let a = self.anchor?;
        let (lo, hi) = (a.min(self.cursor), a.max(self.cursor));
        let hi = (hi + 1).min(self.len());
        (lo < hi).then_some(lo..hi)
    }

    /// The highest cursor place: one past the end where bytes may be added.
    fn max_cursor(&self) -> usize {
        if self.read_only() {
            self.len().saturating_sub(1)
        } else {
            self.len()
        }
    }

    fn select(&mut self, at: usize, len: usize) {
        self.anchor = Some(at);
        self.cursor = (at + len - 1).min(self.max_cursor());
        self.low = false;
        self.follow_cursor();
        if self.view == View::Text {
            let ci = editbuf::char_index_of_byte(&self.text, self.form, at);
            let cj = editbuf::char_index_of_byte(&self.text, self.form, at + len);
            self.text_cursor_to = Some((ci, cj));
        }
        self.focus_view = true;
    }

    fn follow_cursor(&mut self) {
        if self.len() > WINDOW {
            let w = (self.cursor / WINDOW) * WINDOW;
            if w != self.win {
                self.win = w;
            }
        }
        self.scroll_to = Some(self.cursor);
    }

    fn window(&self) -> (usize, usize) {
        let len = self.len();
        if len <= WINDOW {
            (0, len)
        } else {
            (self.win, (self.win + WINDOW).min(len))
        }
    }

    // ---- edits --------------------------------------------------------------

    fn delete_selection(&mut self) -> bool {
        match self.selection() {
            Some(r) => {
                let start = r.start;
                self.buf.delete(r);
                self.cursor = start;
                self.anchor = None;
                self.low = false;
                self.half = None;
                true
            }
            None => false,
        }
    }

    fn type_hex(&mut self, d: u8) {
        // (a half-typed byte is one at the cursor - never past the end:
        // then the digit starts a byte, whatever `low` says - review 1 H2)
        let at = self.buf.bytes().get(self.cursor).copied();
        let low = self.low && at.is_some();
        if self.insert {
            if self.delete_selection() {
                self.buf.seal();
            }
            match (low, at) {
                (true, Some(b)) => {
                    self.buf.overwrite(self.cursor, &[(b & 0xf0) | d], true);
                    self.low = false;
                    self.cursor += 1;
                }
                _ => {
                    self.buf.insert(self.cursor, &[d << 4], true);
                    self.low = true;
                }
            }
            self.half = None;
        } else {
            self.anchor = None;
            match (low, at) {
                (_, None) => {
                    self.buf.insert(self.cursor, &[d << 4], true);
                    self.low = true;
                    self.half = None;
                }
                (false, Some(b)) => {
                    self.buf
                        .overwrite(self.cursor, &[(d << 4) | (b & 0x0f)], true);
                    self.low = true;
                    self.half = Some(b);
                }
                (true, Some(b)) => {
                    self.buf.overwrite(self.cursor, &[(b & 0xf0) | d], true);
                    self.low = false;
                    self.half = None;
                    self.cursor += 1;
                }
            }
        }
        self.follow_cursor();
    }

    /// The cursor put somewhere by a jump (a part, Select all): a
    /// half-typed byte is left as it is, the next digit starts a byte
    /// (review 1 L1, review 2 H1).
    fn jumped(&mut self) {
        self.low = false;
        self.half = None;
        self.buf.seal();
    }

    fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.len().saturating_sub(1);
        self.jumped();
    }

    fn type_byte(&mut self, b: u8) {
        if self.insert {
            self.delete_selection();
            self.buf.insert(self.cursor, &[b], true);
        } else {
            self.anchor = None;
            self.buf.overwrite(self.cursor, &[b], true);
        }
        self.cursor += 1;
        self.low = false;
        self.half = None;
        self.follow_cursor();
    }

    /// Bytes pasted: in insert mode in place of the selection, else over
    /// the bytes from the cursor (or the selection's start).
    pub fn paste_bytes(&mut self, b: &[u8]) {
        if b.is_empty() || self.read_only() {
            return;
        }
        if self.paste_too_big(b.len()) {
            return;
        }
        let at = if self.insert {
            self.delete_selection();
            self.buf.insert(self.cursor, b, false);
            self.cursor
        } else {
            let at = self.selection().map_or(self.cursor, |r| r.start);
            self.buf.overwrite(at, b, false);
            at
        };
        self.buf.seal();
        self.anchor = None;
        self.low = false;
        self.half = None;
        self.cursor = (at + b.len()).min(self.max_cursor());
        self.follow_cursor();
        self.note = Some((format!("Pasted {} bytes.", b.len()), false));
    }

    /// Whether a paste of `n` bytes would make the file larger than the
    /// editor takes (said: review 2 L5).
    fn paste_too_big(&mut self, n: usize) -> bool {
        let len = self.buf.len();
        let after = if self.insert {
            len - self.selection().map_or(0, |r| r.len()) + n
        } else {
            let at = self.selection().map_or(self.cursor, |r| r.start);
            len.max(at + n)
        };
        let max = buddy_device::edit::EDIT_LIMIT as usize;
        if after > max {
            self.note = Some((
                format!(
                    "Not pasted: the file would be {} - the editor takes files up to {}.",
                    human_bytes(after as u64),
                    human_bytes(max as u64)
                ),
                true,
            ));
            return true;
        }
        false
    }

    /// The selection (or the byte at the cursor) as hex or as text, at most
    /// [`COPY_LIMIT`] bytes.
    pub fn copy_text(&mut self, hex: bool) -> Option<String> {
        if self.large() {
            self.note = Some((
                "Copy works on files up to 16 MiB (this one is shown a page at a time).".into(),
                true,
            ));
            return None;
        }
        let r = self
            .selection()
            .unwrap_or(self.cursor..(self.cursor + 1).min(self.len()));
        if r.is_empty() {
            return None;
        }
        if r.len() > COPY_LIMIT {
            self.note = Some((
                format!(
                    "Not copied: at most {} at a time.",
                    human_bytes(COPY_LIMIT as u64)
                ),
                true,
            ));
            return None;
        }
        let b = &self.buf.bytes()[r];
        let n = b.len();
        if hex {
            self.note = Some((
                format!("Copied {n} bytes as hex to this computer's clipboard."),
                false,
            ));
            return Some(editbuf::hex_string(b, " "));
        }
        // (as text: bytes that are no UTF-8 can't be text - said; a paste
        // of this text here pastes the bytes themselves - review 1 M3)
        let t = String::from_utf8_lossy(b).into_owned();
        let lost = std::str::from_utf8(b).is_err();
        CLIP.with(|c| *c.borrow_mut() = Some((t.clone(), b.to_vec())));
        self.note = Some(if lost {
            (
                format!(
                    "Copied {n} bytes as text: the bytes that are no UTF-8 became U+FFFD in it (a paste in buddy's editor keeps them; elsewhere use Copy as hex)."
                ),
                true,
            )
        } else {
            (
                format!("Copied {n} bytes as text to this computer's clipboard."),
                false,
            )
        });
        Some(t)
    }

    fn undo(&mut self) {
        if self.read_only() {
            return;
        }
        if let Some(at) = self.buf.undo() {
            self.cursor = at.min(self.max_cursor());
            self.anchor = None;
            self.low = false;
            self.half = None;
            self.follow_cursor();
        }
    }

    fn redo(&mut self) {
        if self.read_only() {
            return;
        }
        if let Some(at) = self.buf.redo() {
            self.cursor = at.min(self.max_cursor());
            self.anchor = None;
            self.low = false;
            self.half = None;
            self.follow_cursor();
        }
    }

    /// Another view; the cursor carried along.
    pub fn set_view(&mut self, v: View) {
        if v == self.view {
            return;
        }
        if v == View::Text && !self.text_ok() {
            return;
        }
        if self.view == View::Text {
            // (the text cursor to a byte offset)
            if let Some(ci) = self.text_cursor_char() {
                self.cursor =
                    editbuf::byte_of_char_index(&self.text, self.form, ci).min(self.max_cursor());
                self.anchor = None;
            }
        }
        // (the bytes may be fewer than when the cursor was put: line ends
        // made LF, a BOM taken out in the text view)
        self.cursor = self.cursor.min(self.max_cursor());
        self.view = v;
        self.col = if v == View::Ascii {
            Col::Ascii
        } else {
            Col::Hex
        };
        self.low = false;
        self.half = None;
        if v == View::Text {
            self.sync_text();
            let ci = editbuf::char_index_of_byte(&self.text, self.form, self.cursor);
            self.text_cursor_to = Some((ci, ci));
        } else {
            self.follow_cursor();
        }
        self.focus_view = true;
        self.buf.seal();
    }

    /// Whether the text view can show the file.
    pub fn text_ok(&self) -> bool {
        self.paged.is_none() && text_ok_for(self.buf.bytes())
    }

    fn sync_text(&mut self) {
        if self.text_of != Some(self.buf.state()) {
            let (t, form, marks) = editbuf::decode(self.buf.bytes());
            self.text = t;
            self.form = form;
            self.marks = marks;
            self.text_of = Some(self.buf.state());
        }
    }

    fn text_id(&self) -> egui::Id {
        egui::Id::unique(("edit-text", self.id))
    }

    fn hex_id(&self) -> egui::Id {
        egui::Id::unique(("edit-hex", self.id))
    }

    fn text_cursor_char(&self) -> Option<usize> {
        self.text_cursor
    }

    // ---- jobs ---------------------------------------------------------------

    /// Saves to the file (`expect`: the version opened; None after the
    /// user chose to overwrite).
    pub fn save(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device, to: SaveTo) {
        if self.saving.is_some() || !self.ready() || self.large() {
            return;
        }
        self.cancel = Cancel::new();
        self.saving = Some(Saving {
            since: Instant::now(),
            done: 0,
            total: self.buf.len() as u64,
        });
        self.note = None;
        self.conflict = None;
        self.denied = None;
        self.buf.seal();
        let how = self.how_for(&to);
        fileedit::save(
            jobs,
            key.clone(),
            dev.clone(),
            self.id,
            self.path.clone(),
            self.buf.snapshot(),
            self.buf.state(),
            to,
            how,
            self.cancel.clone(),
        );
    }

    /// As whom a save writes: root mode writes the file itself only - a
    /// copy is the shell user's, never root's (review 1 L9).
    fn how_for(&self, to: &SaveTo) -> How {
        match (to, self.root) {
            (SaveTo::File { .. }, true) => How::Root,
            _ => How::Shell,
        }
    }

    /// Saves to the file, checked against the version opened (Ctrl+S).
    pub fn save_file(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let to = SaveTo::File {
            mode: self.mode,
            expect: self.version.clone(),
        };
        self.save(jobs, key, dev, to);
    }

    fn start_find(&mut self, jobs: &Jobs, key: &DeviceKey, forward: bool) {
        if self.large() {
            self.note = Some((
                "Search works on files up to 16 MiB (this one is shown a page at a time).".into(),
                true,
            ));
            return;
        }
        let needle = if self.find.hex {
            match editbuf::bytes_of_hex(&self.find.query) {
                Ok(b) => Needle::Bytes(b),
                Err(e) => {
                    self.note = Some((format!("Not searched: {e}."), true));
                    return;
                }
            }
        } else {
            Needle::Text {
                text: self.find.query.clone(),
                fold: self.find.fold,
            }
        };
        if needle.is_empty() {
            return;
        }
        // (the text view's selection, both ends: a search back starts
        // before a match found, not at its end - review 2 M3)
        if self.view == View::Text
            && let Some(ci) = self.text_cursor_char()
        {
            let mut b = editbuf::byte_of_char_index(&self.text, self.form, ci);
            let mut a = self.text_anchor.map_or(b, |ca| {
                editbuf::byte_of_char_index(&self.text, self.form, ca)
            });
            // (egui may give the selection of a match found back as its
            // end alone: the cursor at an end of the last match, the
            // bytes as they were - that match is the selection)
            if a == b
                && let Some((at, len, state)) = self.found
                && state == self.buf.state()
                && (b == at || b == at + len)
            {
                (a, b) = (at, at + len);
            }
            if a == b {
                self.cursor = b;
                self.anchor = None;
            } else {
                self.anchor = Some(a.min(b));
                self.cursor = a.max(b) - 1;
            }
        }
        let from = match (forward, self.selection()) {
            (true, Some(r)) => r.start + 1,
            (true, None) => self.cursor,
            (false, Some(r)) => r.start,
            (false, None) => self.cursor,
        };
        self.find_cancel.cancel();
        self.find_cancel = Cancel::new();
        self.find.seq += 1;
        self.find.busy = Some(Instant::now());
        self.find.forward = forward;
        fileedit::find(
            jobs,
            key.clone(),
            self.id,
            self.find.seq,
            self.buf.snapshot(),
            needle,
            from,
            forward,
            self.find_cancel.clone(),
        );
    }

    fn go_to(&mut self, s: &str) {
        match editbuf::offset_of_text(s) {
            Ok(o) if (o as usize) <= self.max_cursor() => {
                self.cursor = o as usize;
                self.anchor = None;
                self.jumped();
                self.follow_cursor();
                if self.view == View::Text {
                    let ci = editbuf::char_index_of_byte(&self.text, self.form, self.cursor);
                    self.text_cursor_to = Some((ci, ci));
                }
                self.goto = None;
                self.focus_view = true;
                self.note = Some((format!("At offset 0x{o:X} ({o})."), false));
            }
            Ok(o) => {
                self.note = Some((
                    format!("Offset 0x{o:X} is past the end ({} bytes).", self.len()),
                    true,
                ))
            }
            Err(e) => self.note = Some((format!("{e}."), true)),
        }
    }

    // ---- drawing ------------------------------------------------------------

    /// The editor's page: its bar, its notes and questions, the view.
    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let pal = crate::theme::palette(ui.ctx());
        // the keys of the whole editor (a question open: its own)
        let modal = ui.memory(|m| m.top_modal_layer().is_some());
        if !modal && self.ready() {
            self.editor_keys(ui, jobs, key, dev);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(kit::medium(&self.name));
            ui.label(
                RichText::new(show_bytes(&self.path, 300))
                    .monospace()
                    .small()
                    .color(pal.muted),
            );
            if let Some(l) = &self.via_link {
                ui.label(
                    RichText::new(format!("(through the link {})", show_bytes(l, 200)))
                        .small()
                        .color(pal.muted),
                );
            }
            if self.ready() {
                ui.label(
                    RichText::new(format!(
                        "{} ({} bytes)",
                        human_bytes(self.len() as u64),
                        self.len()
                    ))
                    .small(),
                );
            }
            if self.large() {
                kit::chip(
                    ui,
                    kit::Chip::Warn,
                    "read-only: larger than 16 MiB, read a page at a time",
                );
            }
            if self.root {
                kit::chip(ui, kit::Chip::Warn, "root mode (su) for this file");
            }
        });
        match &self.load {
            Load::Loading { since, done, total } => {
                let (since, done, total) = (*since, *done, *total);
                ui.horizontal(|ui| {
                    ui.label(format!("Reading {} from the phone…", self.name));
                    super::delayed_spinner(ui, Some(since));
                });
                let f = (total > 0).then(|| done as f32 / total as f32);
                kit::progress(
                    ui,
                    f,
                    &format!("{} of {}", human_bytes(done), human_bytes(total)),
                );
                if ui.button("Cancel").clicked() {
                    self.cancel.cancel();
                    self.closed = true;
                }
                return;
            }
            Load::Failed(e) => {
                let e = e.clone();
                super::error_label(ui, &format!("Not opened: {e}."));
                ui.horizontal(|ui| {
                    if ui.button("Try again").clicked() {
                        self.start_load(jobs, key, dev);
                    }
                    if ui.button("Close").clicked() {
                        self.closed = true;
                    }
                });
                return;
            }
            Load::Ready => {}
        }
        self.toolbar(ui, jobs, key, dev);
        if self.find.open {
            self.find_bar(ui, jobs, key);
        }
        if self.goto.is_some() {
            self.goto_bar(ui);
        }
        if let Some(s) = &self.saving {
            let (since, done, total) = (s.since, s.done, s.total);
            ui.horizontal(|ui| {
                ui.label("Saving to the phone… (the bytes take no edits until it is done)");
                super::delayed_spinner(ui, Some(since));
                if ui
                    .button("Cancel")
                    .on_hover_text(
                        "Stops the save before the file is replaced; the file stays as it was",
                    )
                    .clicked()
                {
                    self.cancel.cancel();
                }
            });
            let f = (total > 0).then(|| done as f32 / total as f32);
            kit::progress(
                ui,
                f,
                &format!("{} of {}", human_bytes(done), human_bytes(total)),
            );
        }
        if let Some((why, su)) = self.denied.clone() {
            let text = if su {
                format!(
                    "Not saved: {why}. Root mode can write it: only if you mean to change a file of the system."
                )
            } else {
                format!(
                    "Not saved: {why}. This phone has no su, so root mode is not possible here. Save a copy in a folder of yours instead."
                )
            };
            let acts: &[&str] = if su {
                &["Save as root (su)…", "Save as a copy"]
            } else {
                &["Save as a copy"]
            };
            match kit::banner(ui, kit::Banner::Bad, &text, acts, true) {
                Some(0) if su => self.ask_root = true,
                Some(usize::MAX) => self.denied = None,
                Some(_) => {
                    // (a copy beside it is refused too: in Download)
                    self.denied = None;
                    // (beside it is refused too: in the phone's Download)
                    self.root = false;
                    let to = SaveTo::Copy {
                        dir: Some(b"/sdcard/Download".to_vec()),
                    };
                    self.save(jobs, key, dev, to);
                }
                None => {}
            }
        }
        if let Some((t, bad)) = self.note.clone() {
            ui.horizontal_wrapped(|ui| {
                let c = if bad { pal.bad } else { pal.ink_2 };
                ui.label(RichText::new(t).color(c));
                if super::files::dismiss(ui).clicked() {
                    self.note = None;
                }
            });
        }
        if let Some(p) = &mut self.paged
            && let Some((page, f)) = p.failed.clone()
        {
            ui.horizontal_wrapped(|ui| {
                super::error_label(
                    ui,
                    &format!(
                        "The part at 0x{:X} was not read: {f}",
                        page.saturating_mul(PAGE)
                    ),
                );
                if ui.button("Try again").clicked() {
                    p.failed = None;
                }
            });
        }
        let status = self.status();
        let status_h = ui.text_style_height(&TextStyle::Small) + 8.0;
        let h = (ui.available_height() - status_h).max(120.0);
        ui.allocate_ui(egui::vec2(ui.available_width(), h), |ui| match self.view {
            View::Text => self.text_view(ui),
            View::Hex | View::Ascii => self.hex_view(ui, jobs, key, dev),
        });
        ui.label(RichText::new(status).small().monospace().color(pal.ink_2));
        self.dialogs(ui.ctx(), jobs, key, dev);
    }

    fn status(&self) -> String {
        let mut s = String::new();
        let len = self.len();
        if self.view == View::Text {
            s.push_str(&format!(
                "UTF-8 · {} · {}",
                self.form.eol.label(),
                if self.form.bom { "BOM" } else { "no BOM" }
            ));
            if self.marks > 0 {
                s.push_str(&format!(
                    " · {} byte(s) that are no UTF-8, shown marked and kept",
                    self.marks
                ));
            }
        } else {
            let c = self.cursor;
            s.push_str(&format!("Offset 0x{c:08X} ({c})"));
            match self.byte(c) {
                Some(b) => s.push_str(&format!(
                    " · byte 0x{b:02X} = {b} '{}'",
                    editbuf::ascii_char(b)
                )),
                None if c >= len => s.push_str(" · the end"),
                None => s.push_str(" · (being read)"),
            }
            if let Some(r) = self.selection() {
                s.push_str(&format!(
                    " · selected {} bytes (0x{:X}-0x{:X})",
                    r.len(),
                    r.start,
                    r.end - 1
                ));
            }
        }
        if !self.read_only() && self.view != View::Text {
            s.push_str(if self.insert {
                " · insert"
            } else {
                " · overwrite"
            });
        }
        if self.dirty() {
            s.push_str(" · changed, not saved");
        }
        s
    }

    fn toolbar(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        ui.horizontal_wrapped(|ui| {
            let can_save = self.dirty() && !self.read_only();
            if kit::primary_button_enabled(ui, can_save, "Save")
                .on_hover_text(super::files::shortcut("Ctrl+S"))
                .clicked()
            {
                self.save_file(jobs, key, dev);
            }
            if ui
                .add_enabled(
                    !self.read_only() && self.buf.can_undo(),
                    egui::Button::new("Undo"),
                )
                .on_hover_text(super::files::shortcut("Ctrl+Z"))
                .clicked()
            {
                self.undo_any();
            }
            if ui
                .add_enabled(
                    !self.read_only() && self.buf.can_redo(),
                    egui::Button::new("Redo"),
                )
                .on_hover_text(super::files::shortcut("Ctrl+Y"))
                .clicked()
            {
                self.redo_any();
            }
            ui.separator();
            let mut v = self.view;
            let text_ok = self.text_ok();
            kit::segmented(
                ui,
                "edit-view",
                &mut v,
                &[
                    (View::Hex, "Hex"),
                    (View::Ascii, "ASCII"),
                    (View::Text, "UTF-8 text"),
                ],
            );
            if v != self.view {
                if v == View::Text && !text_ok {
                    self.note = Some((
                        format!(
                            "The text view takes files up to {} (with many bytes that are no UTF-8: up to {}): use hex or ASCII.",
                            human_bytes(TEXT_LIMIT as u64),
                            human_bytes(MARKED_TEXT_LIMIT as u64)
                        ),
                        true,
                    ));
                } else {
                    self.set_view(v);
                }
            }
            if self.view != View::Text {
                ui.label("Bytes a row:");
                let mut w = self.width;
                kit::segmented(
                    ui,
                    "edit-width",
                    &mut w,
                    &[(8, "8"), (16, "16"), (32, "32")],
                );
                if w != self.width {
                    self.width = w;
                    self.scroll_to = Some(self.cursor);
                }
                if !self.read_only() {
                    let mut ins = self.insert;
                    kit::segmented(
                        ui,
                        "edit-mode",
                        &mut ins,
                        &[(false, "Overwrite"), (true, "Insert")],
                    );
                    if ins != self.insert {
                        self.insert = ins;
                        // (a half-typed byte is left as it is: the other
                        // mode's Backspace would take a whole byte out)
                        self.jumped();
                    }
                }
            }
            ui.separator();
            if ui
                .button("Find…")
                .on_hover_text(super::files::shortcut("Ctrl+F"))
                .clicked()
            {
                self.find.open = true;
                self.find.focus = true;
            }
            if ui
                .button("Go to offset…")
                .on_hover_text(super::files::shortcut("Ctrl+G"))
                .clicked()
            {
                self.open_goto();
            }
            if self.view != View::Text {
                if ui.button("Copy as hex").clicked()
                    && let Some(t) = self.copy_text(true)
                {
                    ui.ctx().copy_text(t);
                }
                if ui.button("Copy as text").clicked()
                    && let Some(t) = self.copy_text(false)
                {
                    ui.ctx().copy_text(t);
                }
            }
            ui.separator();
            if ui
                .add_enabled(self.saving.is_none(), egui::Button::new("Reload"))
                .on_hover_text("Read the file from the phone again")
                .clicked()
            {
                if self.dirty() {
                    self.ask_reload = true;
                } else {
                    self.start_load(jobs, key, dev);
                }
            }
            if ui.button("Close").clicked() {
                self.request_close();
            }
        });
        if self.view == View::Text && !self.read_only() {
            ui.horizontal_wrapped(|ui| {
                let mut bom = self.form.bom;
                if ui
                    .checkbox(&mut bom, "Byte order mark (BOM)")
                    .on_hover_text("The three bytes EF BB BF at the start that mark the file as UTF-8; kept as the file had it")
                    .changed()
                {
                    if bom {
                        self.buf.insert(0, b"\xEF\xBB\xBF", false);
                    } else {
                        self.buf.delete(0..3);
                    }
                    self.buf.seal();
                    self.sync_text();
                }
                if self.form.eol != Eol::None {
                    ui.label(format!("Line ends: {}", self.form.eol.label()));
                    for (to, name) in [(Eol::Lf, "Make them LF"), (Eol::Crlf, "Make them CRLF")] {
                        if self.form.eol != to && ui.button(name).clicked() {
                            let b = editbuf::convert_eol(self.buf.bytes(), to);
                            self.buf.set_all(&b, false);
                            self.buf.seal();
                            self.sync_text();
                        }
                    }
                }
            });
        }
    }

    fn undo_any(&mut self) {
        self.undo();
        if self.view == View::Text {
            self.sync_text();
            let ci = editbuf::char_index_of_byte(&self.text, self.form, self.cursor);
            self.text_cursor_to = Some((ci, ci));
        }
    }

    fn redo_any(&mut self) {
        self.redo();
        if self.view == View::Text {
            self.sync_text();
            let ci = editbuf::char_index_of_byte(&self.text, self.form, self.cursor);
            self.text_cursor_to = Some((ci, ci));
        }
    }

    /// The editor's keys: save, find, go to, undo and redo.
    fn editor_keys(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let k = |ui: &mut Ui, m: Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
        if k(ui, Modifiers::COMMAND, Key::S) && self.dirty() && !self.read_only() {
            self.save_file(jobs, key, dev);
        }
        if k(ui, Modifiers::COMMAND, Key::F) {
            self.open_find();
        }
        if k(ui, Modifiers::COMMAND, Key::G) {
            self.open_goto();
        }
        // (Shift+F3 first: F3's check ignores a Shift it does not name -
        // review 2 M2)
        if self.find.open && !self.find.query.is_empty() {
            if k(ui, Modifiers::SHIFT, Key::F3) {
                self.start_find(jobs, key, false);
            }
            if k(ui, Modifiers::NONE, Key::F3) {
                self.start_find(jobs, key, true);
            }
        }
        // (undo and redo: the views' - a field of the find or go-to bar
        // keeps its own)
        let focused = ui.memory(|m| m.focused());
        let in_view = focused.is_none_or(|f| f == self.hex_id() || f == self.text_id());
        if in_view {
            if k(ui, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                || k(ui, Modifiers::COMMAND, Key::Y)
            {
                self.redo_any();
            }
            if k(ui, Modifiers::COMMAND, Key::Z) {
                self.undo_any();
            }
        }
    }

    /// The go-to bar, its field taking the keyboard (review 2 H3: never the
    /// view's - an offset typed there went into the file).
    fn open_goto(&mut self) {
        self.goto = Some(String::new());
        self.goto_focus = true;
        self.focus_view = false;
    }

    fn find_bar(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey) {
        let mut go: Option<bool> = None;
        ui.horizontal_wrapped(|ui| {
            let l = ui.label("Find:");
            let r = ui
                .add(
                    egui::TextEdit::singleline(&mut self.find.query)
                        .id(egui::Id::unique(("edit-find", self.id)))
                        .hint_text(if self.find.hex { "4F 6B 0A" } else { "text" })
                        .desired_width(220.0),
                )
                .labelled_by(l.id);
            if std::mem::take(&mut self.find.focus) {
                r.request_focus();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let back = ui.input(|i| i.modifiers.shift);
                go = Some(!back);
            }
            let mut hex = self.find.hex;
            kit::segmented(
                ui,
                "edit-find-kind",
                &mut hex,
                &[(true, "Hex bytes"), (false, "Text")],
            );
            self.find.hex = hex;
            ui.add_enabled_ui(!self.find.hex, |ui| {
                ui.checkbox(&mut self.find.fold, "Any case");
            });
            if ui
                .button("◀ Previous")
                .on_hover_text(super::files::shortcut("Shift+F3"))
                .clicked()
            {
                go = Some(false);
            }
            if ui
                .button("Next ▶")
                .on_hover_text(super::files::shortcut("F3"))
                .clicked()
            {
                go = Some(true);
            }
            super::delayed_spinner(ui, self.find.busy);
            if super::files::dismiss(ui).clicked() {
                self.find.open = false;
                self.find_cancel.cancel();
                self.focus_view = true;
            }
        });
        if let Some(fwd) = go {
            self.start_find(jobs, key, fwd);
        }
    }

    fn goto_bar(&mut self, ui: &mut Ui) {
        let mut go = None;
        let mut close = false;
        if let Some(t) = &mut self.goto {
            ui.horizontal_wrapped(|ui| {
                let l = ui.label("Go to offset:");
                let id = egui::Id::unique(("edit-goto", self.id));
                let r = ui
                    .add(
                        egui::TextEdit::singleline(t)
                            .id(id)
                            .hint_text("hex, as 1F40 or 0x1F40; #8000 is decimal")
                            .desired_width(260.0),
                    )
                    .labelled_by(l.id);
                if std::mem::take(&mut self.goto_focus) {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if enter || ui.button("Go").clicked() {
                    go = Some(t.clone());
                }
                if super::files::dismiss(ui).clicked()
                    || (r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)))
                {
                    close = true;
                }
            });
        }
        if let Some(t) = go {
            self.go_to(&t);
        }
        if close {
            self.goto = None;
            self.focus_view = true;
        }
    }

    /// The UTF-8 text view: egui's text field on the decoded text; every
    /// change goes into the buffer as bytes.
    fn text_view(&mut self, ui: &mut Ui) {
        self.sync_text();
        let id = self.text_id();
        let pal = crate::theme::palette(ui.ctx());
        if let Some((a, b)) = self.text_cursor_to.take() {
            // (known at once: egui says the cursor only while the field
            // has the focus - a search from a button reads these)
            self.text_anchor = Some(a);
            self.text_cursor = Some(b);
            let mut st = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(a),
                egui::text::CCursor::new(b),
            )));
            st.store(ui.ctx(), id);
        }
        let marked = self.marks > 0 || self.form.eol == Eol::Mixed;
        let font = TextStyle::Monospace.resolve(ui.style());
        let (ink, warn, warn_soft) = (pal.ink, pal.warn, pal.warn_soft);
        let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
            let text = buf.as_str();
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = wrap;
            let plain = egui::TextFormat::simple(font.clone(), ink);
            let mark = egui::TextFormat {
                background: warn_soft,
                ..egui::TextFormat::simple(font.clone(), warn)
            };
            // (runs of plain text and of marked characters - bytes that are
            // no UTF-8, and a lone CR - one section each)
            let mut start = 0;
            let mut in_mark = false;
            for (i, c) in text.char_indices() {
                let m = editbuf::marker_byte(c).is_some() || c == '\r';
                if m != in_mark {
                    if i > start {
                        job.append(
                            &text[start..i],
                            0.0,
                            if in_mark { mark.clone() } else { plain.clone() },
                        );
                    }
                    start = i;
                    in_mark = m;
                }
            }
            job.append(&text[start..], 0.0, if in_mark { mark } else { plain });
            ui.ctx().fonts_mut(|f| f.layout_job(job))
        };
        let editable = !self.read_only();
        let l = ui.label(
            RichText::new(format!("Text of {} (UTF-8)", self.name))
                .small()
                .color(pal.muted),
        );
        let out = egui::ScrollArea::vertical()
            .id_salt(("edit-text-scroll", self.id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if editable {
                    let mut te = egui::TextEdit::multiline(&mut self.text)
                        .id(id)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(20)
                        .lock_focus(true);
                    if marked {
                        te = te.layouter(&mut layouter);
                    }
                    te.show(ui)
                } else {
                    // (selectable and copyable, never changed: being saved)
                    let mut shown = self.text.as_str();
                    let mut te = egui::TextEdit::multiline(&mut shown)
                        .id(id)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(20);
                    if marked {
                        te = te.layouter(&mut layouter);
                    }
                    te.show(ui)
                }
            });
        let r = (*out.inner.response).clone().labelled_by(l.id);
        if std::mem::take(&mut self.focus_view) {
            r.request_focus();
        }
        if let Some(c) = out.inner.cursor_range {
            self.text_cursor = Some(c.primary.index.0);
            self.text_anchor = Some(c.secondary.index.0);
        }
        if r.changed() && editable {
            let b = editbuf::encode(&self.text, self.form);
            self.buf.set_all(&b, true);
            self.text_of = Some(self.buf.state());
            self.marks = if editbuf::has_markers(&self.text) {
                self.text
                    .chars()
                    .filter(|c| editbuf::marker_byte(*c).is_some())
                    .count()
            } else {
                0
            };
        }
    }

    /// The hex and ASCII views: the visible rows painted, the keys and the
    /// pointer read by one widget.
    fn hex_view(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let pal = crate::theme::palette(ui.ctx());
        let font = TextStyle::Monospace.resolve(ui.style());
        let cw = ui.ctx().fonts_mut(|f| f.glyph_width(&font, '0')).max(1.0);
        let row_h = ui.text_style_height(&TextStyle::Monospace) + 3.0;
        let len = self.len();
        let width = self.width;
        let (w0, w1) = self.window();
        if len > WINDOW {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "Part 0x{w0:X}-0x{:X} of {} bytes",
                    w1.saturating_sub(1),
                    len
                ));
                if ui
                    .add_enabled(w0 > 0, egui::Button::new("◀ Previous part"))
                    .clicked()
                {
                    self.win = w0 - WINDOW;
                    self.cursor = self.win;
                    self.anchor = None;
                    self.jumped();
                    self.scroll_to = Some(self.cursor);
                }
                if ui
                    .add_enabled(w1 < len, egui::Button::new("Next part ▶"))
                    .clicked()
                {
                    self.win = w1;
                    self.cursor = self.win;
                    self.anchor = None;
                    self.jumped();
                    self.scroll_to = Some(self.cursor);
                }
            });
        }
        let (w0, w1) = self.window();
        let n = w1 - w0;
        let append_row = !self.read_only() && w1 == len && n.is_multiple_of(width);
        let rows = n.div_ceil(width) + usize::from(append_row);
        let digits = format!("{:X}", len.max(1)).len().max(8);
        let hex_x = (digits + 2) as f32 * cw;
        let cell = |k: usize| hex_x + (k * 3 + k / 8) as f32 * cw;
        let ascii_view = self.view == View::Ascii;
        let ascii_x = if ascii_view {
            hex_x
        } else {
            cell(width) + 2.0 * cw
        };
        let total_w = ascii_x + (width + 2) as f32 * cw;
        let id = self.hex_id();
        let focused = ui.memory(|m| m.has_focus(id));
        let mut scroll = egui::ScrollArea::both()
            .id_salt(("edit-hex-scroll", self.id))
            .auto_shrink([false, false]);
        if let Some(c) = self.scroll_to.take() {
            let row = c.saturating_sub(w0) / width;
            let (first, last) = self.visible;
            if row < first + 1 || row + 2 > last || last == 0 {
                let vis = last.saturating_sub(first).max(1);
                let top = if row < first + 1 {
                    row.saturating_sub(1)
                } else {
                    (row + 2).saturating_sub(vis)
                };
                scroll = scroll.vertical_scroll_offset(top as f32 * row_h);
            }
        }
        let sel = self.selection();
        let cursor = self.cursor;
        let col = self.col;
        let low = self.low;
        let mut missing: Option<u64> = None;
        let out = scroll
            .scroll_source(egui::scroll_area::ScrollSource {
                drag: egui::scroll_area::DragScroll::Never,
                ..egui::scroll_area::ScrollSource::ALL
            })
            .show_viewport(ui, |ui, vp| {
                ui.set_height(rows as f32 * row_h);
                ui.set_width(total_w);
                let origin = ui.max_rect().min;
                let first = ((vp.min.y / row_h).floor().max(0.0) as usize).min(rows);
                let last = ((vp.max.y / row_h).ceil().max(0.0) as usize).min(rows);
                let painter = ui.painter();
                for r in first..last {
                    let start = w0 + r * width;
                    let y = origin.y + r as f32 * row_h;
                    let end = (start + width).min(w1);
                    // selection and cursor first, the text over them
                    for i in start..=end.min(start + width - 1) {
                        let k = i - start;
                        let in_sel = sel.as_ref().is_some_and(|s| s.contains(&i));
                        let is_cur = i == cursor;
                        if !(in_sel || is_cur) || (i >= len && !is_cur) {
                            continue;
                        }
                        let mut boxes = Vec::new();
                        if !ascii_view {
                            let x = origin.x + cell(k);
                            boxes.push((
                                egui::Rect::from_min_size(
                                    egui::pos2(x - 1.0, y),
                                    egui::vec2(2.0 * cw + 2.0, row_h),
                                ),
                                col == Col::Hex,
                            ));
                        }
                        let x = origin.x + ascii_x + k as f32 * cw;
                        boxes.push((
                            egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(cw, row_h)),
                            col == Col::Ascii,
                        ));
                        for (b, active) in boxes {
                            if in_sel {
                                painter.rect_filled(b, 2.0, pal.accent_soft);
                            }
                            if is_cur {
                                let c = if focused && active {
                                    pal.focus
                                } else {
                                    pal.muted
                                };
                                let b = if active && col == Col::Hex && low && !ascii_view {
                                    // (the low nibble: the cursor on the second digit)
                                    egui::Rect::from_min_size(
                                        b.min + egui::vec2(cw, 0.0),
                                        egui::vec2(cw + 2.0, row_h),
                                    )
                                } else {
                                    b
                                };
                                painter.rect_stroke(
                                    b,
                                    2.0,
                                    egui::Stroke::new(if active { 2.0 } else { 1.0 }, c),
                                    egui::StrokeKind::Inside,
                                );
                            }
                        }
                    }
                    painter.text(
                        egui::pos2(origin.x, y + 1.0),
                        egui::Align2::LEFT_TOP,
                        format!("{start:0digits$X}"),
                        font.clone(),
                        pal.muted,
                    );
                    let mut hex = String::with_capacity(width * 3 + 4);
                    let mut asc = String::with_capacity(width);
                    for i in start..end {
                        let k = i - start;
                        if k > 0 {
                            hex.push(' ');
                            if k.is_multiple_of(8) {
                                hex.push(' ');
                            }
                        }
                        match self.byte(i) {
                            Some(b) => {
                                hex.push_str(&editbuf::hex_string(&[b], ""));
                                asc.push(editbuf::ascii_char(b));
                            }
                            None => {
                                hex.push_str("··");
                                asc.push('·');
                                if let Some(p) = &self.paged {
                                    let page = i as u64 / PAGE;
                                    if !p.pages.contains_key(&page) && missing.is_none() {
                                        missing = Some(page);
                                    }
                                }
                            }
                        }
                    }
                    if !ascii_view {
                        painter.text(
                            egui::pos2(origin.x + hex_x, y + 1.0),
                            egui::Align2::LEFT_TOP,
                            hex,
                            font.clone(),
                            pal.ink,
                        );
                    }
                    painter.text(
                        egui::pos2(origin.x + ascii_x, y + 1.0),
                        egui::Align2::LEFT_TOP,
                        asc,
                        font.clone(),
                        if ascii_view { pal.ink } else { pal.ink_2 },
                    );
                }
                (origin, first, last)
            });
        let (origin, first, last) = out.inner;
        self.visible = (first, last);
        // the pointer: a byte by its place
        let resp = ui.interact(out.inner_rect, id, Sense::click_and_drag());
        let label = match self.view {
            View::Ascii => format!("ASCII view of {}", self.name),
            _ => format!("Hex view of {}", self.name),
        };
        let value = self.status();
        resp.widget_info(|| {
            let mut w = egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, &label);
            w.current_text_value = Some(value.clone());
            w
        });
        let maxc = self.max_cursor();
        let at_pointer = |pos: egui::Pos2| -> (usize, Col) {
            let row = ((pos.y - origin.y) / row_h).floor().max(0.0) as usize;
            let x = pos.x - origin.x;
            let (k, c) = if !ascii_view && x < ascii_x - cw {
                let k = (0..width)
                    .rev()
                    .find(|&k| x >= cell(k) - cw * 0.5)
                    .unwrap_or(0);
                (k, Col::Hex)
            } else {
                (
                    ((x - ascii_x) / cw).floor().clamp(0.0, (width - 1) as f32) as usize,
                    Col::Ascii,
                )
            };
            let i = (w0 + row * width + k).min(maxc).max(w0.min(maxc));
            (i, if ascii_view { Col::Ascii } else { c })
        };
        // (a drag starts where the button went down, not where egui saw
        // it become a drag a few points on - review 2 L3)
        let pressed_at = if resp.drag_started() {
            ui.input(|i| i.pointer.press_origin())
                .or(resp.interact_pointer_pos())
        } else {
            resp.interact_pointer_pos()
        };
        if (resp.drag_started() || resp.clicked())
            && let Some(p) = pressed_at
        {
            let (i, c) = at_pointer(p);
            let shift = ui.input(|i| i.modifiers.shift);
            if shift {
                self.anchor = self.anchor.or(Some(self.cursor));
            } else {
                self.anchor = None;
            }
            self.cursor = i;
            self.col = c;
            self.jumped();
            resp.request_focus();
            if resp.drag_started()
                && let Some(now) = resp.interact_pointer_pos()
            {
                let (j, _) = at_pointer(now);
                if j != i {
                    self.anchor = self.anchor.or(Some(i));
                    self.cursor = j;
                }
            }
        } else if resp.dragged()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let (i, _) = at_pointer(p);
            if i != self.cursor {
                self.anchor = self.anchor.or(Some(self.cursor));
                self.cursor = i;
            }
        }
        resp.context_menu(|ui| {
            if ui.button("Copy as hex").clicked() {
                if let Some(t) = self.copy_text(true) {
                    ui.ctx().copy_text(t);
                }
                ui.close();
            }
            if ui.button("Copy as text").clicked() {
                if let Some(t) = self.copy_text(false) {
                    ui.ctx().copy_text(t);
                }
                ui.close();
            }
            ui.label(
                RichText::new("Paste (Ctrl+V): hex in the hex column, text in the ASCII column")
                    .small(),
            );
            if ui.button("Select all").clicked() {
                self.select_all();
                ui.close();
            }
        });
        // (after the menu: its sensing of the right click is this widget
        // again, which on a click elsewhere - the view's button - gives up
        // a focus asked for before it)
        if std::mem::take(&mut self.focus_view) {
            resp.request_focus();
        }
        if resp.has_focus() {
            super::keys_lock::keep_keys(ui, id);
            let page_rows = last.saturating_sub(first).max(2) - 1;
            // (Esc with nothing selected gives the keyboard back: no trap -
            // review 2 L1)
            if self.hex_keys(ui, page_rows) {
                resp.surrender_focus();
            }
        }
        // a page of a large file not read yet: asked for (one at a time;
        // one that failed is asked again only on "Try again" - another
        // one still is: review 2 M5)
        if let (Some(page), Some(p)) = (missing, &mut self.paged)
            && p.wants(page)
        {
            p.asked = Some(page);
            fileedit::page(
                jobs,
                key.clone(),
                dev.clone(),
                self.id,
                self.load_gen,
                self.path.clone(),
                p.size,
                page,
                self.page_cancel.clone(),
            );
        }
    }

    /// The hex and ASCII views' keys while they have the focus; true: Esc
    /// with nothing selected (the view gives the keyboard up).
    fn hex_keys(&mut self, ui: &mut Ui, page_rows: usize) -> bool {
        let mut leave = false;
        let events = ui.input(|i| i.events.clone());
        let (mut copy, mut cut) = (false, false);
        let mut paste: Option<String> = None;
        for e in events {
            match e {
                egui::Event::Copy => copy = true,
                egui::Event::Cut => cut = true,
                egui::Event::Paste(t) => paste = Some(t),
                egui::Event::Text(t) => {
                    if self.read_only() {
                        continue;
                    }
                    for c in t.chars() {
                        self.typed(c);
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers: m,
                    ..
                } => {
                    if m.command_only() {
                        match key {
                            Key::C => copy = true,
                            Key::X => cut = true,
                            Key::A => self.select_all(),
                            Key::Home => self.move_to(0, false),
                            Key::End => self.move_to(self.max_cursor(), false),
                            _ => {}
                        }
                        continue;
                    }
                    if (m.command || m.alt) && !(m.command && m.shift) {
                        continue;
                    }
                    let shift = m.shift;
                    let w = self.width;
                    let c = self.cursor;
                    match key {
                        Key::ArrowLeft => self.move_to(c.saturating_sub(1), shift),
                        Key::ArrowRight => self.move_to(c + 1, shift),
                        Key::ArrowUp => self.move_to(c.saturating_sub(w), shift),
                        Key::ArrowDown if c + w <= self.max_cursor() => self.move_to(c + w, shift),
                        Key::PageUp => self.move_to(c.saturating_sub(w * page_rows), shift),
                        Key::PageDown => self.move_to(c + w * page_rows, shift),
                        Key::Home if m.command => self.move_to(0, shift),
                        Key::End if m.command => self.move_to(self.max_cursor(), shift),
                        Key::Home => self.move_to(c - c % w, shift),
                        Key::End => self.move_to(c - c % w + w - 1, shift),
                        Key::Tab if self.view == View::Hex => {
                            self.col = if self.col == Col::Hex {
                                Col::Ascii
                            } else {
                                Col::Hex
                            };
                            self.low = false;
                        }
                        Key::Insert if !self.read_only() => {
                            self.insert = !self.insert;
                            self.jumped();
                        }
                        Key::Backspace if !self.read_only() => self.backspace(),
                        Key::Delete if !self.read_only() => self.delete_pressed(),
                        Key::Escape if self.anchor.is_some() => self.anchor = None,
                        Key::Escape => leave = true,
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        let hex = self.col == Col::Hex && self.view == View::Hex;
        if copy && let Some(t) = self.copy_text(hex) {
            ui.ctx().copy_text(t);
        }
        if cut && !self.read_only() {
            if !self.insert {
                self.note = Some((
                    "Cut removes bytes: switch to insert mode (the Insert key) first.".into(),
                    true,
                ));
            } else if let Some(t) = self.copy_text(hex) {
                ui.ctx().copy_text(t);
                self.delete_selection();
            }
        }
        if let Some(t) = paste {
            self.paste_text(&t, hex);
        }
        leave
    }

    /// A paste from the clipboard: hex in the hex column, text in the
    /// ASCII column - or what was copied here as text, as its own bytes.
    pub fn paste_text(&mut self, t: &str, hex: bool) {
        if self.read_only() {
            return;
        }
        // (a paste of what was copied here as text: its own bytes -
        // the clipboard's text lost the ones that are no UTF-8, and a
        // CRLF came back as LF: review 1 M3)
        let mine = CLIP.with(|c| {
            c.borrow()
                .as_ref()
                .filter(|(c, _)| *c == t || c.replace("\r\n", "\n") == t)
                .map(|(_, b)| b.clone())
        });
        if let Some(b) = mine {
            self.paste_bytes(&b);
        } else if hex {
            // (two digits a byte at the least: a text too long is
            // refused before it is read - review 2 L5)
            if self.paste_too_big(t.len() / 3) {
                return;
            }
            match editbuf::bytes_of_hex(t) {
                Ok(b) => self.paste_bytes(&b),
                Err(e) => {
                    self.note = Some((
                        format!("Not pasted: {e} - text goes into the ASCII column (Tab)."),
                        true,
                    ))
                }
            }
        } else {
            self.paste_bytes(t.as_bytes());
        }
    }

    fn move_to(&mut self, to: usize, extend: bool) {
        if extend {
            self.anchor = self.anchor.or(Some(self.cursor));
        } else {
            self.anchor = None;
        }
        self.cursor = to.min(self.max_cursor());
        self.jumped();
        self.follow_cursor();
    }

    fn typed(&mut self, c: char) {
        let hex = self.col == Col::Hex && self.view == View::Hex;
        if hex {
            match editbuf::hex_digit(c).filter(|_| c.is_ascii_hexdigit()) {
                Some(d) => self.type_hex(d),
                None if c == ' ' => {}
                None => {
                    self.note = Some((
                        format!(
                            "\"{c}\" is no hex digit (0-9, A-F): Tab goes to the ASCII column."
                        ),
                        true,
                    ))
                }
            }
        } else {
            match editbuf::ascii_byte(c) {
                Some(b) => self.type_byte(b),
                None => {
                    self.note = Some((
                        "The ASCII column takes printable ASCII only; other bytes in the hex column, other text in the UTF-8 view.".into(),
                        true,
                    ))
                }
            }
        }
    }

    fn backspace(&mut self) {
        if !self.insert {
            // (a half-typed byte: what it was, back - review 2 M4)
            if self.low
                && let Some(b) = self.half.take()
                && self.cursor < self.buf.len()
            {
                self.buf.overwrite(self.cursor, &[b], true);
                self.low = false;
                self.buf.seal();
                return;
            }
            // (a half-typed byte added at the end - there was none before:
            // taken out again)
            if self.low && self.half.is_none() && self.cursor + 1 == self.buf.len() {
                self.buf.delete(self.cursor..self.cursor + 1);
                self.low = false;
                self.follow_cursor();
                return;
            }
            self.move_to(self.cursor.saturating_sub(1), false);
            return;
        }
        if self.delete_selection() {
            return;
        }
        if self.low {
            // (the half-typed byte is taken out again: it was inserted with
            // its first digit - review 1 M2, review 2 M4)
            self.low = false;
            if self.cursor < self.buf.len() {
                self.buf.delete(self.cursor..self.cursor + 1);
            }
            self.follow_cursor();
            return;
        }
        if self.cursor > 0 {
            self.buf.delete(self.cursor - 1..self.cursor);
            self.cursor -= 1;
            self.follow_cursor();
        }
    }

    fn delete_pressed(&mut self) {
        if !self.insert {
            self.note = Some((
                "Delete removes bytes in insert mode only (the Insert key switches).".into(),
                false,
            ));
            return;
        }
        if !self.delete_selection() && self.cursor < self.buf.len() {
            self.buf.delete(self.cursor..self.cursor + 1);
        }
        self.low = false;
        self.follow_cursor();
    }

    /// The editor's questions: a conflict, a close or reload with unsaved
    /// bytes, root mode.
    fn dialogs(&mut self, ctx: &egui::Context, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if let Some(c) = &self.conflict {
            let hash = |v: &Option<Version>| match v {
                Some(Version {
                    size,
                    mtime,
                    sha256,
                }) => format!(
                    "{size} bytes, changed {} UTC, SHA-256 {}",
                    super::filelist::when(*mtime),
                    sha256.as_deref().unwrap_or("(not known)")
                ),
                None => "gone (no file of this name)".into(),
            };
            let (was, now, ours) = (hash(&c.was), hash(&c.now), c.ours.clone());
            let mut pick = None;
            let m = egui::Modal::new(egui::Id::unique(("edit-conflict", self.id))).show(ctx, |ui| {
                ui.heading("The file changed on the phone");
                ui.label(format!(
                    "{} is no longer the version you opened: something else wrote it meanwhile. Saving now would replace that.",
                    self.name
                ));
                egui::Grid::new(("edit-conflict-grid", self.id))
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Opened:");
                        ui.label(RichText::new(was).monospace().small());
                        ui.end_row();
                        ui.label("On the phone now:");
                        ui.label(RichText::new(now).monospace().small());
                        ui.end_row();
                        ui.label("Yours, to save:");
                        ui.label(RichText::new(format!("SHA-256 {ours}")).monospace().small());
                        ui.end_row();
                    });
                ui.horizontal_wrapped(|ui| {
                    let cancel = ui.button("Cancel");
                    if ui.memory(|m| m.focused().is_none()) {
                        cancel.request_focus();
                    }
                    if cancel.clicked() {
                        pick = Some(0);
                    }
                    if ui
                        .button("Reload the phone's version")
                        .on_hover_text("Your changes are dropped")
                        .clicked()
                    {
                        pick = Some(1);
                    }
                    if ui
                        .button("Save mine as a copy")
                        .on_hover_text("Beside it, as \"name (edited).ext\"; the phone's version stays")
                        .clicked()
                    {
                        pick = Some(2);
                    }
                    if kit::danger_button(ui, true, "Overwrite the phone's version").clicked() {
                        pick = Some(3);
                    }
                });
            });
            // (Esc, a click beside it: Cancel - review 2 L2)
            if pick.is_none() && m.should_close() {
                pick = Some(0);
            }
            if pick.is_some() {
                self.focus_view = true;
            }
            match pick {
                Some(0) => {
                    self.conflict = None;
                    self.note = Some(("Not saved: the file changed on the phone.".into(), true));
                }
                Some(1) => {
                    self.conflict = None;
                    self.start_load(jobs, key, dev);
                }
                Some(2) => {
                    self.conflict = None;
                    self.save(jobs, key, dev, SaveTo::Copy { dir: None });
                }
                Some(3) => {
                    self.conflict = None;
                    let to = SaveTo::File {
                        mode: self.mode,
                        expect: None,
                    };
                    self.save(jobs, key, dev, to);
                }
                _ => {}
            }
        }
        if self.ask_root {
            let mut pick = None;
            let m = egui::Modal::new(egui::Id::unique(("edit-root", self.id))).show(ctx, |ui| {
                ui.heading("Save as root?");
                ui.label(format!(
                    "Root mode writes {} as root (su) - the phone may ask you to allow it. A wrong change to a file of the system can stop the phone from starting. The saved file keeps the file's owner, permissions and SELinux label; a program (an executable file) is never saved as root - its file capabilities can't be kept. Root mode holds for this file until its editor closes; copies are saved as the shell user.",
                    show_bytes(&self.path, 300)
                ));
                ui.horizontal(|ui| {
                    let cancel = ui.button("Cancel");
                    if ui.memory(|m| m.focused().is_none()) {
                        cancel.request_focus();
                    }
                    if cancel.clicked() {
                        pick = Some(false);
                    }
                    if kit::danger_button(ui, true, "Save as root").clicked() {
                        pick = Some(true);
                    }
                });
            });
            if pick.is_none() && m.should_close() {
                pick = Some(false);
            }
            if pick.is_some() {
                self.focus_view = true;
            }
            match pick {
                Some(true) => {
                    self.ask_root = false;
                    self.root = true;
                    self.denied = None;
                    self.save_file(jobs, key, dev);
                }
                Some(false) => self.ask_root = false,
                None => {}
            }
        }
        if self.ask_close || self.ask_reload {
            let reload = self.ask_reload;
            let mut pick = None;
            let m = egui::Modal::new(egui::Id::unique(("edit-close", self.id))).show(ctx, |ui| {
                ui.heading(format!("{} has unsaved changes", self.name));
                ui.label(if self.saving() {
                    "It is being saved now: wait for the save, or close it - the editor closes when the save is done; a save that fails brings it back with your bytes."
                } else if reload {
                    "Reading it again from the phone drops them."
                } else {
                    "Closing drops them."
                });
                ui.horizontal(|ui| {
                    let cancel = ui.button("Cancel");
                    if ui.memory(|m| m.focused().is_none()) {
                        cancel.request_focus();
                    }
                    if cancel.clicked() {
                        pick = Some(0);
                    }
                    if !self.saving()
                        && !reload
                        && kit::primary_button(ui, "Save and close").clicked()
                    {
                        pick = Some(1);
                    }
                    let drop = if reload {
                        "Drop them and reload"
                    } else if self.saving() {
                        "Close"
                    } else {
                        "Drop them and close"
                    };
                    if kit::danger_button(ui, true, drop).clicked() {
                        pick = Some(2);
                    }
                });
            });
            if pick.is_none() && m.should_close() {
                pick = Some(0);
            }
            if pick.is_some() {
                self.focus_view = true;
            }
            match pick {
                Some(0) => {
                    self.ask_close = false;
                    self.ask_reload = false;
                }
                Some(1) => {
                    self.ask_close = false;
                    self.close_after_save = true;
                    self.save_file(jobs, key, dev);
                }
                Some(2) if reload => {
                    self.ask_reload = false;
                    self.start_load(jobs, key, dev);
                }
                Some(2) => {
                    self.ask_close = false;
                    // (a save that runs goes on to its end: never cut - the
                    // editor waits for it, hidden)
                    self.close_now();
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use buddy_device::edit::Opened;

    fn ok(data: Option<Vec<u8>>, size: u64) -> Result<Opened, EditError> {
        Ok(Opened {
            path: b"/sdcard/Download/f.bin".to_vec(),
            via_link: None,
            mode: 0o644,
            version: Version {
                size,
                mtime: 1,
                sha256: None,
            },
            data,
            notes: Vec::new(),
        })
    }

    /// An editor of `data`, read (as the job would).
    fn editor(data: &[u8]) -> Editor {
        let mut e = Editor::new(b"/sdcard/Download/f.bin".to_vec());
        e.reload_for_test();
        e.event(EditEv::Opened {
            load: e.load_gen,
            result: ok(Some(data.to_vec()), data.len() as u64),
        });
        assert!(e.ready());
        e
    }

    impl Editor {
        fn reload_for_test(&mut self) {
            self.load_gen += 1;
            self.load = Load::Loading {
                since: Instant::now(),
                done: 0,
                total: 0,
            };
        }
    }

    #[test]
    fn a_reload_after_a_half_typed_byte_starts_a_byte() {
        // (review 1 H2, review 2 H1: was an index out of bounds - a panic
        // of the GUI thread)
        let mut e = editor(b"\x00\x01\x02\x03");
        e.insert = true;
        e.cursor = 4;
        e.type_hex(4);
        assert_eq!(e.buf.bytes(), b"\x00\x01\x02\x03\x40");
        e.reload_for_test();
        e.event(EditEv::Opened {
            load: e.load_gen,
            result: ok(Some(b"\x00\x01\x02\x03".to_vec()), 4),
        });
        assert_eq!(e.cursor, 4);
        e.type_hex(1);
        assert_eq!(e.buf.bytes(), b"\x00\x01\x02\x03\x10");
        // (overwrite, mid-file: the next digit is the high one)
        let mut e = editor(b"\x00\x11\x22");
        e.cursor = 1;
        e.type_hex(4);
        e.reload_for_test();
        e.event(EditEv::Opened {
            load: e.load_gen,
            result: ok(Some(b"\x00\x11\x22".to_vec()), 3),
        });
        e.type_hex(7);
        assert_eq!(e.buf.bytes(), b"\x00\x71\x22");
    }

    #[test]
    fn a_jump_leaves_no_half_typed_byte() {
        // (review 1 L1, review 2 H1: Select all, a part)
        let mut e = editor(b"\x00\x11\x22\x33");
        e.type_hex(4);
        e.select_all();
        assert!(!e.low);
        e.type_hex(5);
        assert_eq!(e.buf.bytes(), b"\x40\x11\x22\x53");
    }

    #[test]
    fn backspace_takes_a_half_byte_out_or_puts_it_back() {
        // (review 1 M2, review 2 M4)
        let mut e = editor(b"hello\n");
        e.insert = true;
        e.type_hex(4);
        e.backspace();
        assert_eq!(e.buf.bytes(), b"hello\n");
        e.type_hex(4);
        e.type_hex(1);
        assert_eq!(e.buf.bytes(), b"Ahello\n");
        let mut e = editor(b"\x11\x22");
        e.type_hex(0xA);
        assert_eq!(e.buf.bytes(), b"\xA1\x22");
        e.backspace();
        assert_eq!(e.buf.bytes(), b"\x11\x22");
        assert_eq!(e.cursor, 0);
        assert!(!e.low);
    }

    #[test]
    fn a_page_of_an_older_read_is_dropped_and_a_failed_one_asked_again() {
        // (review 1 L7, review 2 M5)
        let big = buddy_device::edit::EDIT_LIMIT + 3 * PAGE;
        let mut e = Editor::new(b"/sdcard/big.img".to_vec());
        e.reload_for_test();
        e.event(EditEv::Opened {
            load: e.load_gen,
            result: ok(None, big),
        });
        let old = e.load_gen;
        e.reload_for_test();
        e.event(EditEv::Opened {
            load: e.load_gen,
            result: ok(None, big),
        });
        e.event(EditEv::Page {
            load: old,
            page: 0,
            result: Ok(vec![0xEE; PAGE as usize]),
        });
        e.event(EditEv::Page {
            load: old,
            page: 1,
            result: Err(EditError::Cancelled),
        });
        let p = e.paged.as_ref().unwrap();
        assert!(p.pages.is_empty() && p.failed.is_none());
        assert_eq!(e.byte(0), None);
        e.paged.as_mut().unwrap().asked = Some(2);
        e.event(EditEv::Page {
            load: e.load_gen,
            page: 2,
            result: Err(EditError::Failed("timed out".into())),
        });
        let p = e.paged.as_ref().unwrap();
        assert!(!p.wants(2), "the failed page waits for Try again");
        assert!(p.wants(3), "another page is still read");
        e.paged.as_mut().unwrap().failed = None; // Try again
        assert!(e.paged.as_ref().unwrap().wants(2));
        // (an older read's Opened: dropped too)
        e.event(EditEv::Opened {
            load: old,
            result: Err(EditError::Cancelled),
        });
        assert!(!e.closed);
    }

    #[test]
    fn a_save_that_fails_after_close_brings_the_editor_back() {
        // (review 1 M1, review 2 M1)
        let mut e = editor(b"abc");
        e.type_byte(b'x');
        e.saving = Some(Saving {
            since: Instant::now(),
            done: 0,
            total: 3,
        });
        e.close_now();
        assert!(e.closing && !e.closed, "it waits for the save, hidden");
        e.event(EditEv::Saved {
            state: e.buf.state(),
            ours: "00".into(),
            copy: false,
            result: Err(EditError::Changed { now: None }),
        });
        assert!(!e.closing && !e.closed);
        assert!(e.take_reopened());
        assert!(e.conflict.is_some() && e.dirty());
        // and a save that ends well closes it
        e.conflict = None;
        e.saving = Some(Saving {
            since: Instant::now(),
            done: 0,
            total: 3,
        });
        e.close_now();
        e.event(EditEv::Saved {
            state: e.buf.state(),
            ours: "00".into(),
            copy: false,
            result: Ok(buddy_device::edit::Saved {
                path: e.path.clone(),
                version: Version {
                    size: 3,
                    mtime: 2,
                    sha256: None,
                },
                notes: Vec::new(),
            }),
        });
        assert!(e.closed);
    }

    #[test]
    fn unsure_is_said_as_not_known_not_as_not_saved() {
        // (review 1 L5)
        let mut e = editor(b"abc");
        e.event(EditEv::Saved {
            state: e.buf.state(),
            ours: String::new(),
            copy: false,
            result: Err(EditError::Unsure("the connection went".into())),
        });
        let (t, _) = e.note.clone().unwrap();
        assert!(t.starts_with("Saved or not - not known"), "{t}");
        assert!(t.contains("Reload"));
    }

    #[test]
    fn copies_are_saved_as_the_shell_user_in_root_mode() {
        // (review 1 L9)
        let mut e = editor(b"abc");
        e.root = true;
        let file = SaveTo::File {
            mode: 0o644,
            expect: None,
        };
        assert_eq!(e.how_for(&file), How::Root);
        assert_eq!(e.how_for(&SaveTo::Copy { dir: None }), How::Shell);
    }

    #[test]
    fn small_state_slips_a_copy_ends_root_mode_a_cancelled_save_and_close_a_half_byte_at_the_end() {
        // (root mode was chosen for the file, not for the copy the editor
        // shows after "Save mine as a copy")
        let mut e = editor(b"abc");
        e.root = true;
        e.event(EditEv::Saved {
            state: e.buf.state(),
            ours: String::new(),
            copy: true,
            result: Ok(buddy_device::edit::Saved {
                path: b"/sdcard/Download/f (edited).bin".to_vec(),
                version: Version {
                    size: 3,
                    mtime: 2,
                    sha256: None,
                },
                notes: Vec::new(),
            }),
        });
        assert!(!e.root);
        let to = SaveTo::File {
            mode: 0o644,
            expect: None,
        };
        assert_eq!(e.how_for(&to), How::Shell);
        // ("Save and close", the save cancelled: a later save closes nothing)
        let mut e = editor(b"abc");
        e.cursor = 0;
        e.type_hex(4);
        e.close_after_save = true;
        e.saving = Some(Saving {
            since: Instant::now(),
            done: 0,
            total: 3,
        });
        e.event(EditEv::Saved {
            state: e.buf.state(),
            ours: String::new(),
            copy: false,
            result: Err(EditError::Cancelled),
        });
        assert!(!e.close_after_save && !e.closed && e.dirty());
        // (overwrite mode, a half byte typed past the end: Backspace takes
        // it out again)
        let mut e = editor(b"\x11");
        e.cursor = 1;
        e.type_hex(0xA);
        assert_eq!(e.buf.bytes(), b"\x11\xA0");
        e.backspace();
        assert_eq!(e.buf.bytes(), b"\x11");
        assert_eq!(e.cursor, 1);
        // (line ends made LF in the text view: fewer bytes than where the
        // hex view's cursor was)
        let mut e = editor(b"a\r\nb\r\n");
        e.cursor = 6;
        e.view = View::Text;
        let b = editbuf::convert_eol(e.buf.bytes(), Eol::Lf);
        e.buf.set_all(&b, false);
        e.set_view(View::Hex);
        assert!(e.cursor <= e.len(), "{} of {}", e.cursor, e.len());
    }

    #[test]
    fn a_copy_as_text_pastes_its_own_bytes_here() {
        // (review 1 M3: lossy text, CRLF back as LF)
        let mut e = editor(b"\xFF\x00\x0D\x0A\x80");
        e.insert = true;
        e.col = Col::Ascii;
        e.select_all();
        let t = e.copy_text(false).unwrap();
        assert!(
            e.note
                .as_ref()
                .is_some_and(|(n, bad)| *bad && n.contains("U+FFFD"))
        );
        e.cursor = e.len();
        e.anchor = None;
        // (what the clipboard gives back: CRLF as LF)
        e.paste_text(&t.replace("\r\n", "\n"), false);
        assert_eq!(e.buf.bytes(), b"\xFF\x00\x0D\x0A\x80\xFF\x00\x0D\x0A\x80");
        // another text: as its UTF-8
        e.paste_text("ok", false);
        assert!(e.buf.bytes().ends_with(b"ok"));
        // (cut in one file, pasted into another: the same bytes there -
        // the other editor got the lossy text, EF BF BD for FF and 80)
        let mut other = editor(b"");
        other.insert = true;
        other.col = Col::Ascii;
        other.paste_text(&t.replace("\r\n", "\n"), false);
        assert_eq!(other.buf.bytes(), b"\xFF\x00\x0D\x0A\x80");
    }

    #[test]
    fn a_paste_past_the_limit_is_refused() {
        // (review 2 L5)
        let mut e = editor(b"abc");
        e.insert = true;
        let big = vec![b'a'; buddy_device::edit::EDIT_LIMIT as usize];
        e.paste_bytes(&big);
        assert_eq!(e.buf.bytes(), b"abc");
        assert!(
            e.note
                .as_ref()
                .is_some_and(|(n, bad)| *bad && n.starts_with("Not pasted"))
        );
        let hex = "00 ".repeat(buddy_device::edit::EDIT_LIMIT as usize);
        e.paste_text(&hex, true);
        assert_eq!(e.buf.bytes(), b"abc");
    }

    #[test]
    fn a_tab_label_is_cut() {
        // (review 2 L6)
        let mut e = Editor::new(format!("/sdcard/{}.txt", "n".repeat(200)).into_bytes());
        e.name = show_bytes(files::base_name(&e.path), 200);
        assert_eq!(e.label().chars().count(), TAB_CHARS + 1);
        assert!(e.label().ends_with('…'));
        let e = Editor::new(b"/sdcard/a.txt".to_vec());
        assert_eq!(e.label(), "a.txt");
    }

    #[test]
    fn a_marked_text_is_shown_as_text_up_to_its_own_limit() {
        // (review 2 M7: a Latin-1 text of 512 KiB missed the frame budget)
        let latin = b"Gr\xfc\xdfe aus K\xf6ln\n".repeat(8 << 10);
        assert!(latin.len() > MARKED_TEXT_LIMIT);
        assert!(!text_ok_for(&latin));
        assert!(text_ok_for(&latin[..MARKED_TEXT_LIMIT]));
        let utf8 = "Grüße aus Köln\n".repeat(25 << 10);
        assert!(utf8.len() <= TEXT_LIMIT);
        assert!(text_ok_for(utf8.as_bytes()));
    }
}
