//! The file editor's model (0.3.0, docs/FILES.md "Edit files"): one buffer
//! of bytes that the three views - hex, ASCII and UTF-8 text - show and
//! change, with undo and redo, the hex and text forms of bytes, the search,
//! and the text view's codec.
//!
//! Nothing here touches the phone, a file or a lock: the GUI owns a
//! [`Buffer`]; a save or a search takes its bytes as a [`Buffer::snapshot`]
//! (an `Arc`, no copy) to a worker. A change while a worker holds the
//! snapshot copies the bytes once (`Arc::make_mut`).
//!
//! The text view's codec keeps every byte: invalid UTF-8 shows as marker
//! characters (one per byte, [`MARKER_BASE`]) that are written back as the
//! byte they stand for, CRLF line ends are kept when every line has one, and
//! a byte order mark is kept (or removed, when the user says so). A file
//! opened and saved unchanged in the text view is the same file, byte for
//! byte (tests below).
//!
//! Privacy: nothing here logs; the editor's bytes never reach the log
//! (docs/FILES.md, SECURITY.md "What is never kept or logged").

use std::sync::Arc;

/// The undo history keeps at most this many bytes of old and new content
/// (the oldest steps go first).
pub const UNDO_BYTES: usize = 64 << 20;
/// At most this many steps.
pub const UNDO_STEPS: usize = 10_000;

/// One change: at `at`, `old` was replaced by `new`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Edit {
    at: usize,
    old: Vec<u8>,
    new: Vec<u8>,
    /// The buffer's state before and after (for "changed since saved").
    before: u64,
    after: u64,
}

impl Edit {
    fn cost(&self) -> usize {
        self.old.len() + self.new.len() + 64
    }
}

/// The bytes being edited, their undo and redo, and whether they differ
/// from what was opened or last saved.
#[derive(Clone, Debug)]
pub struct Buffer {
    data: Arc<Vec<u8>>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    undo_bytes: usize,
    /// The state now, and the state the file on the phone has.
    state: u64,
    saved: u64,
    next_state: u64,
    /// The last step may take the next typed byte into it (typing is one
    /// step until the cursor moves or another kind of change comes).
    open: bool,
}

impl Buffer {
    pub fn new(data: Vec<u8>) -> Buffer {
        Buffer {
            data: Arc::new(data),
            undo: Vec::new(),
            redo: Vec::new(),
            undo_bytes: 0,
            state: 0,
            saved: 0,
            next_state: 1,
            open: false,
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The bytes as they are now, for a worker (no copy).
    pub fn snapshot(&self) -> Arc<Vec<u8>> {
        self.data.clone()
    }

    /// Whether the bytes differ from the file's as opened or last saved
    /// (an edit undone is no change).
    pub fn dirty(&self) -> bool {
        self.state != self.saved
    }

    /// An id of the bytes as they are now (a save remembers which bytes it
    /// wrote: [`Buffer::mark_saved_state`]).
    pub fn state(&self) -> u64 {
        self.state
    }

    /// The file now holds the bytes as they are.
    pub fn mark_saved(&mut self) {
        self.saved = self.state;
        self.open = false;
    }

    /// The file now holds the bytes of state `s` (a save that began before
    /// the last edits: they still count as unsaved).
    pub fn mark_saved_state(&mut self, s: u64) {
        self.saved = s;
        self.open = false;
    }

    /// The next change is a step of its own (the cursor moved).
    pub fn seal(&mut self) {
        self.open = false;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Replaces `len` bytes at `at` with `new` (clamped to the buffer).
    /// `typing`: a typed byte that may join the last step. Returns whether
    /// anything changed.
    pub fn replace(&mut self, at: usize, len: usize, new: &[u8], typing: bool) -> bool {
        let at = at.min(self.data.len());
        let end = at.saturating_add(len).min(self.data.len());
        if self.data[at..end] == *new {
            return false;
        }
        let old = self.data[at..end].to_vec();
        let data = Arc::make_mut(&mut self.data);
        data.splice(at..end, new.iter().copied());
        self.redo.clear();
        let before = self.state;
        self.state = self.next_state;
        self.next_state += 1;
        // (a typed byte changed again inside the last typed run - the
        // second hex digit of a byte: the same step)
        if typing
            && self.open
            && new.len() == old.len()
            && let Some(last) = self.undo.last_mut()
            && last.after == before
            && at >= last.at
            && end <= last.at + last.new.len()
        {
            let k = at - last.at;
            last.new[k..k + new.len()].copy_from_slice(new);
            last.after = self.state;
            self.open = true;
            return true;
        }
        // (typing at the end of the last typed run: one step)
        if typing
            && self.open
            && let Some(last) = self.undo.last_mut()
            && last.at + last.new.len() == at
            && last.after == before
            && last.cost() < 4096
        {
            last.old.extend_from_slice(&old);
            last.new.extend_from_slice(new);
            last.after = self.state;
            self.undo_bytes += old.len() + new.len();
        } else {
            let e = Edit {
                at,
                old,
                new: new.to_vec(),
                before,
                after: self.state,
            };
            self.undo_bytes += e.cost();
            self.undo.push(e);
        }
        self.open = typing;
        self.trim_undo();
        true
    }

    /// Bytes put in at `at` (insert mode).
    pub fn insert(&mut self, at: usize, new: &[u8], typing: bool) -> bool {
        self.replace(at, 0, new, typing)
    }

    /// Bytes written over those at `at` (overwrite mode); past the end
    /// they are added.
    pub fn overwrite(&mut self, at: usize, new: &[u8], typing: bool) -> bool {
        self.replace(at, new.len(), new, typing)
    }

    /// The bytes of `range` removed.
    pub fn delete(&mut self, range: std::ops::Range<usize>) -> bool {
        let len = range.end.saturating_sub(range.start);
        self.replace(range.start, len, &[], false)
    }

    /// All bytes replaced by `new` as one step, kept small: only the part
    /// that differs is the step (the text view's edits). `typing`: a few
    /// bytes typed join the last typed step.
    pub fn set_all(&mut self, new: &[u8], typing: bool) -> bool {
        let (at, old_len, mid) = diff(&self.data, new);
        let small = old_len == 0 && mid.len() <= 4;
        self.replace(at, old_len, mid, typing && small)
    }

    /// The last step taken back: where its change was (for the cursor).
    pub fn undo(&mut self) -> Option<usize> {
        let e = self.undo.pop()?;
        let data = Arc::make_mut(&mut self.data);
        data.splice(e.at..e.at + e.new.len(), e.old.iter().copied());
        self.state = e.before;
        self.undo_bytes = self.undo_bytes.saturating_sub(e.cost());
        let at = e.at + e.old.len();
        self.redo.push(e);
        self.open = false;
        Some(at)
    }

    /// The last step taken back done again.
    pub fn redo(&mut self) -> Option<usize> {
        let e = self.redo.pop()?;
        let data = Arc::make_mut(&mut self.data);
        data.splice(e.at..e.at + e.old.len(), e.new.iter().copied());
        self.state = e.after;
        self.undo_bytes += e.cost();
        let at = e.at + e.new.len();
        self.undo.push(e);
        self.open = false;
        self.trim_undo();
        Some(at)
    }

    fn trim_undo(&mut self) {
        while (self.undo_bytes > UNDO_BYTES || self.undo.len() > UNDO_STEPS) && self.undo.len() > 1
        {
            let e = self.undo.remove(0);
            self.undo_bytes = self.undo_bytes.saturating_sub(e.cost());
        }
    }
}

/// Where `a` and `b` differ: (start, length in `a`, the part of `b`) -
/// their common start and end left out.
pub fn diff<'b>(a: &[u8], b: &'b [u8]) -> (usize, usize, &'b [u8]) {
    // (in blocks first: a slice compare is a memcmp - the text view diffs
    // its whole text on every key)
    const BLOCK: usize = 4096;
    let n = a.len().min(b.len());
    let mut pre = 0;
    while pre + BLOCK <= n && a[pre..pre + BLOCK] == b[pre..pre + BLOCK] {
        pre += BLOCK;
    }
    while pre < n && a[pre] == b[pre] {
        pre += 1;
    }
    let max_suf = n - pre;
    let mut suf = 0;
    while suf + BLOCK <= max_suf
        && a[a.len() - suf - BLOCK..a.len() - suf] == b[b.len() - suf - BLOCK..b.len() - suf]
    {
        suf += BLOCK;
    }
    while suf < max_suf && a[a.len() - suf - 1] == b[b.len() - suf - 1] {
        suf += 1;
    }
    (pre, a.len() - pre - suf, &b[pre..b.len() - suf])
}

// ---- hex ------------------------------------------------------------------

/// Bytes as hex pairs: `4F 6B 0A` (`sep` between them).
pub fn hex_string(b: &[u8], sep: &str) -> String {
    let mut s = String::with_capacity(b.len() * (2 + sep.len()));
    for (k, x) in b.iter().enumerate() {
        if k > 0 {
            s.push_str(sep);
        }
        s.push(HEX[usize::from(x >> 4)] as char);
        s.push(HEX[usize::from(x & 15)] as char);
    }
    s
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// The value of a hex digit.
pub fn hex_digit(c: char) -> Option<u8> {
    c.to_digit(16).map(|d| d as u8)
}

/// Hex text typed or pasted as bytes: pairs of digits, with spaces, tabs,
/// newlines, `,`, `:` or `-` between them, each pair may start with `0x`
/// or `\x` ("4f 6B", "0x4F,0x6B", "4f:6b", "\x4f\x6b"). An odd count of
/// digits or another character is an error that says where.
pub fn bytes_of_hex(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut high: Option<u8> = None;
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        // (a prefix starts a byte: never between its two digits)
        if high.is_none()
            && (c == '0' || c == '\\')
            && matches!(cs.get(i + 1), Some('x' | 'X'))
            && cs.get(i + 2).is_some_and(|d| d.is_ascii_hexdigit())
        {
            i += 2;
            continue;
        }
        if let Some(d) = c.is_ascii_hexdigit().then(|| hex_digit(c)).flatten() {
            match high.take() {
                Some(h) => out.push(h << 4 | d),
                None => high = Some(d),
            }
        } else if c.is_whitespace() || matches!(c, ',' | ':' | '-') {
            if high.is_some() {
                return Err(format!("a lone hex digit before character {}", i + 1));
            }
        } else {
            return Err(format!("\"{c}\" (character {}) is not a hex digit", i + 1));
        }
        i += 1;
    }
    if high.is_some() {
        return Err("an odd number of hex digits: every byte is two".into());
    }
    Ok(out)
}

/// An offset typed by the user: hex by default (`1F40`, `0x1F40`, `1f40h`),
/// decimal with a `#` (`#8000`). No `d` suffix: `1d` is the hex 0x1D, not
/// the decimal 1 (review 1 L11).
pub fn offset_of_text(s: &str) -> Result<u64, String> {
    let t = s.trim().replace(['_', ' '], "");
    if t.is_empty() {
        return Err("an offset is needed".into());
    }
    let (digits, radix) = if let Some(d) = t.strip_prefix('#') {
        (d.to_owned(), 10)
    } else if let Some(d) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        (d.to_owned(), 16)
    } else if let Some(d) = t.strip_suffix(['h', 'H']) {
        (d.to_owned(), 16)
    } else {
        (t.clone(), 16)
    };
    u64::from_str_radix(&digits, radix).map_err(|_| {
        format!(
            "\"{}\" is not a {} offset",
            s.trim(),
            if radix == 16 { "hex" } else { "decimal" }
        )
    })
}

/// A byte as the ASCII column and view show it: printable ASCII as itself,
/// anything else as a dot.
pub fn ascii_char(b: u8) -> char {
    if (0x20..0x7f).contains(&b) {
        b as char
    } else {
        '.'
    }
}

/// Whether a typed character can be a byte in the ASCII view (printable
/// ASCII, the only bytes it shows as themselves).
pub fn ascii_byte(c: char) -> Option<u8> {
    (c.is_ascii() && (' '..='~').contains(&c)).then_some(c as u8)
}

// ---- search ---------------------------------------------------------------

/// What a search looks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Needle {
    /// These bytes exactly (the hex form: [`bytes_of_hex`]).
    Bytes(Vec<u8>),
    /// Text as UTF-8; `fold`: letters in any case (ASCII letters byte by
    /// byte - so also in bytes that are no valid UTF-8 - other letters by
    /// their lower case).
    Text { text: String, fold: bool },
}

impl Needle {
    pub fn is_empty(&self) -> bool {
        match self {
            Needle::Bytes(b) => b.is_empty(),
            Needle::Text { text, .. } => text.is_empty(),
        }
    }
}

/// How often a search checks whether it is to stop.
const STOP_EVERY: usize = 1 << 16;

/// The first match of `n` at or after `from` (`forward`), or the last one
/// that starts before `from` (backward): (offset, length). None when there
/// is none or `stop()` said so. It runs on a worker for a large buffer.
pub fn find(
    hay: &[u8],
    n: &Needle,
    from: usize,
    forward: bool,
    stop: &dyn Fn() -> bool,
) -> Option<(usize, usize)> {
    if n.is_empty() {
        return None;
    }
    let matcher: Box<dyn Fn(usize) -> Option<usize>> = match n {
        Needle::Bytes(b) => {
            let b = b.clone();
            Box::new(move |i| hay[i..].starts_with(&b).then_some(b.len()))
        }
        Needle::Text { text, fold: false } => {
            let b = text.as_bytes().to_vec();
            Box::new(move |i| hay[i..].starts_with(&b).then_some(b.len()))
        }
        Needle::Text { text, fold: true } if text.is_ascii() => {
            let b = text.as_bytes().to_vec();
            Box::new(move |i| {
                (hay.len() - i >= b.len() && hay[i..i + b.len()].eq_ignore_ascii_case(&b))
                    .then_some(b.len())
            })
        }
        Needle::Text { text, fold: true } => {
            let lower: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
            Box::new(move |i| folded_at(hay, i, &lower))
        }
    };
    let start = from.min(hay.len());
    if forward {
        for i in start..hay.len() {
            if (i - start) % STOP_EVERY == STOP_EVERY - 1 && stop() {
                return None;
            }
            if let Some(len) = matcher(i) {
                return Some((i, len));
            }
        }
    } else {
        for (k, i) in (0..start).rev().enumerate() {
            if k % STOP_EVERY == STOP_EVERY - 1 && stop() {
                return None;
            }
            if let Some(len) = matcher(i) {
                return Some((i, len));
            }
        }
    }
    None
}

/// Whether the text at `i` is `lower` in any case: the length it takes.
fn folded_at(hay: &[u8], i: usize, lower: &[char]) -> Option<usize> {
    let mut want = lower.iter();
    let mut pending: Vec<char> = Vec::new();
    let mut at = i;
    loop {
        // (the needle's chars matched so far by the hay's lowered chars)
        while let Some(c) = pending.first().copied() {
            match want.next() {
                Some(w) if *w == c => {
                    pending.remove(0);
                }
                Some(_) => return None,
                // (the hay's char lowered to more than the needle has left)
                None => return None,
            }
        }
        if want.as_slice().is_empty() {
            return Some(at - i);
        }
        let (c, len) = char_at(hay, at)?;
        pending.extend(c.to_lowercase());
        at += len;
    }
}

/// The UTF-8 character that starts at `i` and its length.
fn char_at(b: &[u8], i: usize) -> Option<(char, usize)> {
    let first = *b.get(i)?;
    let len = match first {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let s = std::str::from_utf8(b.get(i..i + len)?).ok()?;
    s.chars().next().map(|c| (c, len))
}

// ---- the text view's codec -------------------------------------------------

/// Marker characters stand for single bytes the text view can't show as
/// text: U+10FF80 + (byte - 0x80) for each byte 0x80..=0xFF (supplementary
/// private use; drawn as a marked box). Invalid UTF-8 is only ever bytes
/// of 0x80 and above.
pub const MARKER_BASE: u32 = 0x10_FF00;

/// The character standing for byte `b` (0x80 and above).
pub fn marker(b: u8) -> char {
    char::from_u32(MARKER_BASE + u32::from(b)).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// The byte a marker character stands for.
pub fn marker_byte(c: char) -> Option<u8> {
    let v = c as u32;
    (MARKER_BASE + 0x80..=MARKER_BASE + 0xff)
        .contains(&v)
        .then(|| (v - MARKER_BASE) as u8)
}

/// How a file's lines end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eol {
    /// No line end at all.
    None,
    Lf,
    /// Every line end is CR LF: the text view shows LF, a save writes CR LF.
    Crlf,
    /// Both (or a lone CR): kept exactly as they are, CRs shown.
    Mixed,
}

impl Eol {
    pub fn label(self) -> &'static str {
        match self {
            Eol::None => "no line ends",
            Eol::Lf => "LF",
            Eol::Crlf => "CRLF",
            Eol::Mixed => "mixed line ends (kept as they are)",
        }
    }
}

/// What the text view keeps besides the text: the byte order mark and the
/// line ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextForm {
    pub bom: bool,
    pub eol: Eol,
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// How `b`'s lines end.
pub fn eol_of(b: &[u8]) -> Eol {
    // (no CR at all - the most of files: a memchr, not a walk)
    if !b.contains(&b'\r') {
        return if b.contains(&b'\n') {
            Eol::Lf
        } else {
            Eol::None
        };
    }
    let (mut crlf, mut lf, mut cr) = (0usize, 0usize, 0usize);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\r' if b.get(i + 1) == Some(&b'\n') => {
                crlf += 1;
                i += 1;
            }
            b'\r' => cr += 1,
            b'\n' => lf += 1,
            _ => {}
        }
        i += 1;
    }
    match (crlf, lf, cr) {
        (0, 0, 0) => Eol::None,
        (0, _, 0) => Eol::Lf,
        (_, 0, 0) => Eol::Crlf,
        _ => Eol::Mixed,
    }
}

/// The text view's text of `b`, and what it keeps besides; the third
/// value counts the bytes shown as markers.
pub fn decode(b: &[u8]) -> (String, TextForm, usize) {
    let (bom, body) = match b.strip_prefix(BOM) {
        Some(rest) => (true, rest),
        None => (false, b),
    };
    let eol = eol_of(body);
    // (valid UTF-8 without a marker's lead byte: the text as it is)
    if !body.contains(&MARKER_LEAD)
        && let Ok(t) = std::str::from_utf8(body)
    {
        let s = if eol == Eol::Crlf {
            t.replace("\r\n", "\n")
        } else {
            t.to_owned()
        };
        return (s, TextForm { bom, eol }, 0);
    }
    let mut s = String::with_capacity(body.len());
    let mut marks = 0;
    for chunk in body.utf8_chunks() {
        for c in chunk.valid().chars() {
            if marker_byte(c).is_some() {
                // (a marker's own character in the file: its bytes as
                // markers, so it is written back as it was)
                let mut buf = [0u8; 4];
                for x in c.encode_utf8(&mut buf).bytes() {
                    s.push(marker(x));
                    marks += 1;
                }
            } else {
                s.push(c);
            }
        }
        for &x in chunk.invalid() {
            s.push(marker(x));
            marks += 1;
        }
    }
    if eol == Eol::Crlf {
        s = s.replace("\r\n", "\n");
    }
    (s, TextForm { bom, eol }, marks)
}

/// The first byte of every marker character (U+10FF80..U+10FFFF is
/// F4 8F BE/BF xx in UTF-8).
const MARKER_LEAD: u8 = 0xF4;

/// Whether a text holds a marker character (a memchr first).
pub fn has_markers(s: &str) -> bool {
    s.as_bytes().contains(&MARKER_LEAD) && s.chars().any(|c| marker_byte(c).is_some())
}

/// The bytes of the text view's text.
pub fn encode(s: &str, form: TextForm) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 3);
    if form.bom {
        out.extend_from_slice(BOM);
    }
    // (no marker: the text's own bytes, CRLF put back at once)
    if !s.as_bytes().contains(&MARKER_LEAD) {
        if form.eol == Eol::Crlf {
            out.extend_from_slice(s.replace('\n', "\r\n").as_bytes());
        } else {
            out.extend_from_slice(s.as_bytes());
        }
        return out;
    }
    let mut buf = [0u8; 4];
    for c in s.chars() {
        if let Some(x) = marker_byte(c) {
            out.push(x);
        } else if c == '\n' && form.eol == Eol::Crlf {
            out.extend_from_slice(b"\r\n");
        } else {
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    out
}

/// `b` with every line end made `to` (LF or CRLF; a lone CR is left).
pub fn convert_eol(b: &[u8], to: Eol) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() + b.len() / 32);
    let mut i = 0;
    while i < b.len() {
        let crlf = b[i] == b'\r' && b.get(i + 1) == Some(&b'\n');
        if b[i] == b'\n' || crlf {
            if to == Eol::Crlf {
                out.push(b'\r');
            }
            out.push(b'\n');
            i += if crlf { 2 } else { 1 };
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// The text's character at byte offset `at` of its encoding (the cursor
/// carried from the hex view to the text view).
pub fn char_index_of_byte(s: &str, form: TextForm, at: usize) -> usize {
    let mut pos = if form.bom { BOM.len() } else { 0 };
    for (k, c) in s.chars().enumerate() {
        if pos >= at {
            return k;
        }
        pos += encoded_len(c, form);
    }
    s.chars().count()
}

/// The byte offset of the text's character `ci` in its encoding.
pub fn byte_of_char_index(s: &str, form: TextForm, ci: usize) -> usize {
    let start = if form.bom { BOM.len() } else { 0 };
    start
        + s.chars()
            .take(ci)
            .map(|c| encoded_len(c, form))
            .sum::<usize>()
}

fn encoded_len(c: char, form: TextForm) -> usize {
    if marker_byte(c).is_some() {
        1
    } else if c == '\n' && form.eol == Eol::Crlf {
        2
    } else {
        c.len_utf8()
    }
}

/// Whether bytes look like text worth opening in the text view first
/// (valid UTF-8 for the most part, no NUL).
pub fn looks_like_text(b: &[u8]) -> bool {
    let head = &b[..b.len().min(64 * 1024)];
    if head.contains(&0) {
        return false;
    }
    let bad: usize = head.utf8_chunks().map(|c| c.invalid().len()).sum();
    // (a cut character at the end of the head is no sign)
    bad <= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> bool {
        false
    }

    #[test]
    fn insert_overwrite_delete_undo_redo() {
        let mut b = Buffer::new(b"hello".to_vec());
        assert!(!b.dirty());
        assert!(b.insert(5, b" world", false));
        assert_eq!(b.bytes(), b"hello world");
        assert!(b.dirty());
        assert!(b.overwrite(0, b"J", false));
        assert_eq!(b.bytes(), b"Jello world");
        // (overwrite past the end adds)
        assert!(b.overwrite(10, b"DXY", false));
        assert_eq!(b.bytes(), b"Jello worlDXY");
        assert!(b.delete(5..11));
        assert_eq!(b.bytes(), b"JelloXY");
        assert_eq!(b.undo(), Some(11));
        assert_eq!(b.bytes(), b"Jello worlDXY");
        b.undo();
        b.undo();
        assert_eq!(b.bytes(), b"hello world");
        b.undo();
        assert_eq!(b.bytes(), b"hello");
        assert!(!b.dirty(), "all undone is the file as opened");
        assert_eq!(b.undo(), None);
        b.redo();
        b.redo();
        assert_eq!(b.bytes(), b"Jello world");
        assert!(b.dirty());
        // (a new change ends the redo)
        b.insert(0, b"!", false);
        assert!(!b.can_redo());
        // (no change is no step)
        assert!(!b.overwrite(0, b"!", false));
    }

    #[test]
    fn typing_is_one_step_until_sealed() {
        let mut b = Buffer::new(Vec::new());
        for (k, c) in b"abc".iter().enumerate() {
            b.insert(k, &[*c], true);
        }
        b.seal();
        b.insert(3, b"d", true);
        assert_eq!(b.bytes(), b"abcd");
        b.undo();
        assert_eq!(b.bytes(), b"abc");
        b.undo();
        assert_eq!(b.bytes(), b"");
        // (overwrite typing joins too)
        let mut b = Buffer::new(b"0000".to_vec());
        b.overwrite(0, b"1", true);
        b.overwrite(1, b"2", true);
        b.undo();
        assert_eq!(b.bytes(), b"0000");
    }

    #[test]
    fn a_byte_typed_as_two_hex_digits_is_one_step() {
        let mut b = Buffer::new(b"xy".to_vec());
        // insert mode: the high digit puts a byte in, the low one changes it
        b.insert(2, &[0x20], true);
        b.overwrite(2, &[0x21], true);
        b.insert(3, &[0x40], true);
        b.overwrite(3, &[0x41], true);
        assert_eq!(b.bytes(), b"xy!A");
        b.undo();
        assert_eq!(b.bytes(), b"xy");
        assert!(!b.dirty());
        b.redo();
        assert_eq!(b.bytes(), b"xy!A");
        // overwrite mode: both digits of each byte, one run
        let mut b = Buffer::new(b"0000".to_vec());
        b.overwrite(0, &[0x40], true);
        b.overwrite(0, &[0x41], true);
        b.overwrite(1, &[0x40], true);
        b.overwrite(1, &[0x42], true);
        assert_eq!(b.bytes(), b"AB00");
        b.undo();
        assert_eq!(b.bytes(), b"0000");
    }

    #[test]
    fn saved_state_and_a_save_that_began_earlier() {
        let mut b = Buffer::new(b"x".to_vec());
        b.insert(1, b"y", false);
        let s = b.state();
        b.insert(2, b"z", false);
        b.mark_saved_state(s);
        assert!(b.dirty(), "the edit after the save's snapshot is unsaved");
        b.undo();
        assert!(!b.dirty(), "back at the saved bytes");
        b.mark_saved();
        b.redo();
        assert!(b.dirty());
    }

    #[test]
    fn a_snapshot_is_not_changed_by_later_edits() {
        let mut b = Buffer::new(b"abc".to_vec());
        let snap = b.snapshot();
        b.overwrite(0, b"X", false);
        assert_eq!(snap.as_slice(), b"abc");
        assert_eq!(b.bytes(), b"Xbc");
    }

    #[test]
    fn the_undo_history_is_bounded() {
        let mut b = Buffer::new(Vec::new());
        for k in 0..UNDO_STEPS + 50 {
            b.insert(k, b"a", false);
        }
        assert!(b.undo.len() <= UNDO_STEPS);
        let mut b = Buffer::new(vec![0; 3 << 20]);
        for k in 0..40u8 {
            b.set_all(&vec![k + 1; 3 << 20], false);
        }
        assert!(b.undo_bytes <= UNDO_BYTES + (7 << 20));
        assert!(b.can_undo());
    }

    #[test]
    fn set_all_keeps_the_step_small() {
        let mut b = Buffer::new(b"the quick brown fox".to_vec());
        b.set_all(b"the quick red fox", false);
        assert_eq!(b.undo.last().unwrap().at, 10);
        assert_eq!(b.undo.last().unwrap().old, b"brown");
        assert_eq!(b.undo.last().unwrap().new, b"red");
        assert_eq!(diff(b"aaa", b"aaaa"), (3, 0, &b"a"[..]));
        assert_eq!(diff(b"abc", b"abc"), (3, 0, &b""[..]));
        assert_eq!(diff(b"", b"x"), (0, 0, &b"x"[..]));
        assert_eq!(diff(b"xay", b"xy"), (1, 1, &b""[..]));
    }

    #[test]
    fn the_diff_of_large_buffers_rebuilds_them() {
        let mut x: u64 = 7;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..200 {
            let n = 1 + (rnd() % 20_000) as usize;
            // (few distinct bytes: long runs that look alike at both ends)
            let a: Vec<u8> = (0..n).map(|_| (rnd() % 3) as u8).collect();
            let at = (rnd() as usize) % (n + 1);
            let cut = ((rnd() as usize) % 9000).min(n - at);
            let add: Vec<u8> = (0..(rnd() % 9000)).map(|_| (rnd() % 3) as u8).collect();
            let mut b = a.clone();
            b.splice(at..at + cut, add.iter().copied());
            let (p, len, mid) = diff(&a, &b);
            let mut r = a.clone();
            r.splice(p..p + len, mid.iter().copied());
            assert_eq!(r, b);
            assert!(len <= cut.max(1) + 2 * 4096 || mid.len() <= add.len());
        }
    }

    #[test]
    fn hex_format_and_parse() {
        assert_eq!(hex_string(&[0x4f, 0x6b, 0x0a, 0], " "), "4F 6B 0A 00");
        assert_eq!(hex_string(&[], " "), "");
        for s in [
            "4f 6B",
            "0x4F,0x6B",
            "4f:6b",
            "\\x4f\\x6b",
            "4F6B",
            "4f-6b\n",
        ] {
            assert_eq!(bytes_of_hex(s), Ok(vec![0x4f, 0x6b]), "{s}");
        }
        assert_eq!(bytes_of_hex(""), Ok(vec![]));
        // (a 0 before x as a digit pair: "00" then "x"? no - "0x00" is one byte)
        assert_eq!(bytes_of_hex("0x00 00"), Ok(vec![0, 0]));
        assert!(bytes_of_hex("4").unwrap_err().contains("odd"));
        assert!(bytes_of_hex("4 f").is_err());
        assert!(bytes_of_hex("zz").unwrap_err().contains("\"z\""));
        // round trip of every byte
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(bytes_of_hex(&hex_string(&all, " ")), Ok(all.clone()));
        assert_eq!(bytes_of_hex(&hex_string(&all, "")), Ok(all));
    }

    #[test]
    fn offsets() {
        assert_eq!(offset_of_text("1F40"), Ok(0x1f40));
        assert_eq!(offset_of_text(" 0x10 "), Ok(16));
        assert_eq!(offset_of_text("10h"), Ok(16));
        assert_eq!(offset_of_text("#100"), Ok(100));
        // (hex, as every offset without "#": review 1 L11)
        assert_eq!(offset_of_text("1d"), Ok(0x1d));
        assert_eq!(offset_of_text("3D"), Ok(0x3d));
        assert_eq!(offset_of_text("100d"), Ok(0x100d));
        // (a hex number that ends in d is hex: "ad")
        assert_eq!(offset_of_text("ad"), Ok(0xad));
        assert!(offset_of_text("").is_err());
        assert!(offset_of_text("xyz").is_err());
    }

    #[test]
    fn ascii_column() {
        assert_eq!(ascii_char(b'A'), 'A');
        assert_eq!(ascii_char(b' '), ' ');
        assert_eq!(ascii_char(0), '.');
        assert_eq!(ascii_char(0x7f), '.');
        assert_eq!(ascii_char(0xe4), '.');
        assert_eq!(ascii_byte('~'), Some(b'~'));
        assert_eq!(ascii_byte('ä'), None);
        assert_eq!(ascii_byte('\n'), None);
    }

    #[test]
    fn search_bytes_text_and_case() {
        let hay = b"abc\x00\xffABC abc \xc3\x84rger \xe4rger";
        let n = Needle::Bytes(vec![0, 0xff]);
        assert_eq!(find(hay, &n, 0, true, &never), Some((3, 2)));
        assert_eq!(find(hay, &n, 4, true, &never), None);
        let t = |s: &str, fold| Needle::Text {
            text: s.into(),
            fold,
        };
        assert_eq!(find(hay, &t("abc", false), 1, true, &never), Some((9, 3)));
        assert_eq!(find(hay, &t("abc", true), 1, true, &never), Some((5, 3)));
        // backward: the last one that starts before `from`
        assert_eq!(find(hay, &t("abc", false), 9, false, &never), Some((0, 3)));
        assert_eq!(find(hay, &t("abc", true), 9, false, &never), Some((5, 3)));
        // a non-ASCII needle, in any case ("ärger" finds "Ärger"); the
        // invalid byte \xe4 (Latin-1 ä) is no "ä"
        assert_eq!(find(hay, &t("ärger", true), 0, true, &never), Some((13, 6)));
        assert_eq!(find(hay, &t("ärger", false), 0, true, &never), None);
        assert_eq!(find(hay, &t("", true), 0, true, &never), None);
        // a stop is honoured
        let big = vec![b'a'; 1 << 20];
        assert_eq!(find(&big, &t("b", false), 0, true, &|| true), None);
    }

    fn round_trip(b: &[u8]) {
        let (s, form, _) = decode(b);
        assert_eq!(encode(&s, form), b, "{:?}", String::from_utf8_lossy(b));
    }

    #[test]
    fn invalid_utf8_round_trips_byte_exact() {
        round_trip(b"plain");
        round_trip(b"");
        round_trip(b"caf\xc3\xa9 \xff\xfe broken \xc3 end \xe2\x82");
        round_trip(b"\x80\x81\x82 lone continuation bytes");
        round_trip(b"overlong \xc0\xaf and surrogate \xed\xa0\x80");
        // a marker's own character in the file is kept too
        let m = "x\u{10FF80}y\u{10FFFF}".as_bytes().to_vec();
        round_trip(&m);
        let (s, _, marks) = decode(&m);
        assert_eq!(marks, 8);
        assert_eq!(s.chars().count(), 10);
        // every byte value, and random bytes
        let all: Vec<u8> = (0..=255).collect();
        round_trip(&all);
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..300 {
            let n = (x % 64) as usize;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                v.push(x as u8);
            }
            round_trip(&v);
        }
    }

    #[test]
    fn invalid_bytes_show_as_markers_and_an_edit_elsewhere_keeps_them() {
        let b = b"a\xffb";
        let (s, form, marks) = decode(b);
        assert_eq!(marks, 1);
        assert_eq!(s.chars().nth(1).and_then(marker_byte), Some(0xff));
        // the user types after "b"
        let edited = format!("{s}c");
        assert_eq!(encode(&edited, form), b"a\xffbc");
        // the user deletes the marker: the byte goes
        let gone: String = s.chars().filter(|c| marker_byte(*c).is_none()).collect();
        assert_eq!(encode(&gone, form), b"ab");
    }

    #[test]
    fn line_ends_are_kept() {
        assert_eq!(eol_of(b"a\nb\n"), Eol::Lf);
        assert_eq!(eol_of(b"a\r\nb\r\n"), Eol::Crlf);
        assert_eq!(eol_of(b"a\r\nb\n"), Eol::Mixed);
        assert_eq!(eol_of(b"a\rb"), Eol::Mixed);
        assert_eq!(eol_of(b"a\r\r\n"), Eol::Mixed);
        assert_eq!(eol_of(b"ab"), Eol::None);
        let (s, form, _) = decode(b"one\r\ntwo\r\n");
        assert_eq!(s, "one\ntwo\n");
        assert_eq!(form.eol, Eol::Crlf);
        // a line added in the view gets CRLF too
        assert_eq!(
            encode("one\ntwo\nthree\n", form),
            b"one\r\ntwo\r\nthree\r\n"
        );
        for b in [
            &b"one\r\ntwo\r\n"[..],
            b"mixed\r\nlf\n",
            b"cr\ronly",
            b"\r\r\n\n",
            b"x\r\n\xff\r\n",
        ] {
            round_trip(b);
        }
    }

    #[test]
    fn line_ends_converted() {
        assert_eq!(convert_eol(b"a\nb\r\nc\rd", Eol::Crlf), b"a\r\nb\r\nc\rd");
        assert_eq!(convert_eol(b"a\nb\r\nc\rd", Eol::Lf), b"a\nb\nc\rd");
        assert_eq!(eol_of(&convert_eol(b"x\ny\r\n", Eol::Crlf)), Eol::Crlf);
        assert_eq!(convert_eol(b"\xff\n", Eol::Crlf), b"\xff\r\n");
    }

    #[test]
    fn typing_in_the_text_view_is_one_step() {
        let mut b = Buffer::new(b"ab".to_vec());
        b.set_all(b"abc", true);
        b.set_all(b"abcd", true);
        b.undo();
        assert_eq!(b.bytes(), b"ab");
    }

    #[test]
    fn a_bom_is_kept_or_removed() {
        let b = b"\xEF\xBB\xBFhello\r\n";
        let (s, form, _) = decode(b);
        assert_eq!(s, "hello\n");
        assert!(form.bom);
        assert_eq!(encode(&s, form), b);
        let mut no = form;
        no.bom = false;
        assert_eq!(encode(&s, no), b"hello\r\n");
        // a BOM alone
        round_trip(b"\xEF\xBB\xBF");
        // a BOM in the middle is text
        round_trip(b"a\xEF\xBB\xBFb");
    }

    #[test]
    fn cursor_positions_map_between_views() {
        let (s, form, _) = decode(b"\xEF\xBB\xBFa\r\n\xffb");
        // s = "a\n<ff>b"; bytes: BOM(3) a(1) CRLF(2) ff(1) b(1)
        assert_eq!(byte_of_char_index(&s, form, 0), 3);
        assert_eq!(byte_of_char_index(&s, form, 2), 6);
        assert_eq!(byte_of_char_index(&s, form, 3), 7);
        assert_eq!(char_index_of_byte(&s, form, 6), 2);
        assert_eq!(char_index_of_byte(&s, form, 0), 0);
        assert_eq!(char_index_of_byte(&s, form, 100), 4);
    }

    #[test]
    fn text_or_binary() {
        assert!(looks_like_text(b"hello\nworld"));
        assert!(looks_like_text("grüße".as_bytes()));
        assert!(!looks_like_text(b"\x7fELF\x00\x01"));
        assert!(!looks_like_text(b"\xff\xfe\xfd\xfc\xfb"));
    }
}
