//! Selection: by character, word or line, kept in line ids.

use crate::grid::Row;
use crate::term::Term;

/// A cell by line id and column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Point {
    pub line: u64,
    pub col: u16,
}

/// What a selection grows by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SelKind {
    /// Character by character (a drag).
    #[default]
    Simple,
    /// Whole words (a double click).
    Word,
    /// Whole lines, soft wraps followed (a triple click).
    Line,
}

/// The selection: where it began and where it is now, and the cells it
/// covers (start ≤ end, end inclusive), worked out when it changes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sel {
    anchor: Point,
    head: Point,
    kind: SelKind,
    pub(crate) start: Point,
    pub(crate) end: Point,
}

/// The most rows a soft-wrapped line is followed for (a line selection).
pub const MAX_LOGICAL: u64 = 4096;

/// Characters that belong to a word besides letters and digits (paths,
/// addresses, options).
const WORD_EXTRA: &str = "_-./~+@%:#=";

/// 0 blank, 1 word, 2 other.
fn class(c: char) -> u8 {
    if c == ' ' || c == '\t' {
        0
    } else if c.is_alphanumeric() || WORD_EXTRA.contains(c) {
        1
    } else {
        2
    }
}

/// The class of column `col` (a spacer is its wide character's; past
/// the row's cells, blank).
fn class_at(row: &Row, col: usize) -> u8 {
    let cells = row.cells();
    let mut col = col;
    if cells.get(col).is_some_and(|c| c.width == 0) && col > 0 {
        col -= 1;
    }
    cells.get(col).map_or(0, |c| class(c.ch))
}

impl Term {
    /// A selection begins at `p`.
    pub fn select_start(&mut self, p: Point, kind: SelKind) {
        self.sel = Some(Sel {
            anchor: p,
            head: p,
            kind,
            start: p,
            end: p,
        });
        self.sel_range();
    }

    /// The selection's moving end to `p`.
    pub fn select_update(&mut self, p: Point) {
        if let Some(s) = &mut self.sel {
            s.head = p;
            self.sel_range();
        }
    }

    pub fn select_clear(&mut self) {
        if self.sel.take().is_some() {
            self.counter += 1;
        }
    }

    /// Everything: the scrollback and the screen.
    pub fn select_all(&mut self) {
        let last = self.screen_top() + self.rows as u64 - 1;
        let first = Point {
            line: self.first,
            col: 0,
        };
        let end = Point {
            line: last,
            col: (self.cols - 1) as u16,
        };
        self.sel = Some(Sel {
            anchor: first,
            head: end,
            kind: SelKind::Simple,
            start: first,
            end,
        });
        self.counter += 1;
    }

    /// The selected cells: start, end (inclusive), and the kind.
    pub fn selection(&self) -> Option<(Point, Point, SelKind)> {
        self.sel.map(|s| (s.start, s.end, s.kind))
    }

    pub fn is_selected(&self, line: u64, col: u16) -> bool {
        let p = Point { line, col };
        self.sel.is_some_and(|s| s.start <= p && p <= s.end)
    }

    /// The selected text: soft-wrapped rows joined, others with '\n', the
    /// trailing blanks of each row left out.
    pub fn selection_text(&self) -> Option<String> {
        let s = self.sel?;
        let mut out = String::new();
        for id in s.start.line..=s.end.line {
            let Some(row) = self.line(id) else {
                continue;
            };
            let from = if id == s.start.line {
                s.start.col as usize
            } else {
                0
            };
            let to = if id == s.end.line {
                s.end.col as usize + 1
            } else {
                usize::MAX
            };
            let len = row.cells().len();
            let mut seg = String::new();
            for c in from..to.min(len) {
                row.push_cell_text(c, &mut seg);
            }
            if !(row.wrapped() && id != s.end.line) && to >= len {
                seg.truncate(seg.trim_end_matches(' ').len());
            }
            out.push_str(&seg);
            if id != s.end.line && !row.wrapped() {
                out.push('\n');
            }
        }
        Some(out)
    }

    /// The first line of the soft-wrapped line `id` is part of.
    /// (at most [`MAX_LOGICAL`] rows back: a line never broken is taken
    /// in pieces - review H2)
    pub(crate) fn logical_start(&self, mut id: u64) -> u64 {
        let stop = id.saturating_sub(MAX_LOGICAL);
        while id > self.first && id > stop && self.line(id - 1).is_some_and(Row::wrapped) {
            id -= 1;
        }
        id
    }

    /// The last line of the soft-wrapped line `id` is part of (at most
    /// [`MAX_LOGICAL`] rows on).
    pub(crate) fn logical_end(&self, mut id: u64) -> u64 {
        let stop = id.saturating_add(MAX_LOGICAL);
        while id < stop && self.line(id).is_some_and(Row::wrapped) && self.line(id + 1).is_some() {
            id += 1;
        }
        id
    }

    /// The selected text from line `from` on, at most `max_lines` lines of
    /// it appended to `out`: the next line to go on from, None when done
    /// (a large selection's copy is made over several frames).
    pub fn selection_text_part(
        &self,
        from: u64,
        max_lines: usize,
        out: &mut String,
    ) -> Option<u64> {
        let s = self.sel?;
        let from = from.max(s.start.line);
        let end = s
            .end
            .line
            .min(from.saturating_add(max_lines.max(1) as u64 - 1));
        for id in from..=end {
            let Some(row) = self.line(id) else {
                continue;
            };
            let a = if id == s.start.line {
                s.start.col as usize
            } else {
                0
            };
            let b = if id == s.end.line {
                s.end.col as usize + 1
            } else {
                usize::MAX
            };
            let len = row.cells().len();
            let at = out.len();
            for c in a..b.min(len) {
                row.push_cell_text(c, out);
            }
            if !(row.wrapped() && id != s.end.line) && b >= len {
                let keep = at + out[at..].trim_end_matches(' ').len();
                out.truncate(keep);
            }
            if id != s.end.line && !row.wrapped() {
                out.push('\n');
            }
        }
        (end < s.end.line).then_some(end + 1)
    }

    /// The selection's line count.
    pub fn selection_lines(&self) -> u64 {
        self.sel.map_or(0, |s| s.end.line - s.start.line + 1)
    }

    fn sel_range(&mut self) {
        let Some(s) = self.sel else {
            return;
        };
        let (mut a, mut b) = if s.anchor <= s.head {
            (s.anchor, s.head)
        } else {
            (s.head, s.anchor)
        };
        match s.kind {
            SelKind::Simple => {
                // (a start on a wide character's spacer takes the character)
                if let Some(r) = self.line(a.line)
                    && r.cells().get(a.col as usize).is_some_and(|c| c.width == 0)
                    && a.col > 0
                {
                    a.col -= 1;
                }
            }
            SelKind::Word => {
                if let Some(r) = self.line(a.line) {
                    let mut c = a.col as usize;
                    let k = class_at(r, c);
                    while c > 0 && class_at(r, c - 1) == k {
                        c -= 1;
                    }
                    a.col = c as u16;
                }
                if let Some(r) = self.line(b.line) {
                    let mut c = b.col as usize;
                    let k = class_at(r, c);
                    let len = r.cells().len().max(self.cols);
                    while c + 1 < len && class_at(r, c + 1) == k {
                        c += 1;
                    }
                    b.col = c as u16;
                }
            }
            SelKind::Line => {
                a = Point {
                    line: self.logical_start(a.line),
                    col: 0,
                };
                let end = self.logical_end(b.line);
                let len = self.line(end).map_or(0, |r| r.cells().len());
                b = Point {
                    line: end,
                    col: (len.max(self.cols) - 1) as u16,
                };
            }
        }
        if let Some(s) = &mut self.sel {
            s.start = a;
            s.end = b;
        }
        self.counter += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: u64, col: u16) -> Point {
        Point { line, col }
    }

    #[test]
    fn simple_selection_and_text() {
        let mut t = Term::new(3, 10, 100);
        t.advance(b"hello   \r\nworld");
        t.select_start(p(0, 1), SelKind::Simple);
        t.select_update(p(1, 2));
        assert_eq!(t.selection_text().unwrap(), "ello\nwor");
        assert!(t.is_selected(0, 9) && t.is_selected(1, 0) && !t.is_selected(1, 3));
        // backwards drag
        t.select_start(p(1, 2), SelKind::Simple);
        t.select_update(p(0, 1));
        assert_eq!(t.selection_text().unwrap(), "ello\nwor");
        t.select_clear();
        assert!(t.selection().is_none());
    }

    #[test]
    fn word_selection_stops_at_punctuation() {
        let mut t = Term::new(2, 40, 0);
        t.advance(b"ls (/sdcard/Download) foo,bar");
        t.select_start(p(0, 8), SelKind::Word);
        assert_eq!(t.selection_text().unwrap(), "/sdcard/Download");
        t.select_start(p(0, 23), SelKind::Word);
        assert_eq!(t.selection_text().unwrap(), "foo");
        // a drag of words
        t.select_start(p(0, 0), SelKind::Word);
        t.select_update(p(0, 8));
        assert_eq!(t.selection_text().unwrap(), "ls (/sdcard/Download");
    }

    #[test]
    fn line_selection_follows_soft_wraps() {
        let mut t = Term::new(4, 5, 0);
        t.advance(b"abcdefgh\r\nxy");
        t.select_start(p(1, 1), SelKind::Line);
        assert_eq!(t.selection_text().unwrap(), "abcdefgh");
        t.select_start(p(0, 2), SelKind::Simple);
        t.select_update(p(2, 0));
        assert_eq!(t.selection_text().unwrap(), "cdefgh\nx");
    }

    #[test]
    fn wide_characters_select_whole() {
        let mut t = Term::new(2, 10, 0);
        t.advance("a日本b".as_bytes());
        t.select_start(p(0, 2), SelKind::Simple);
        t.select_update(p(0, 3));
        assert_eq!(t.selection_text().unwrap(), "日本");
        t.select_start(p(0, 2), SelKind::Word);
        assert_eq!(t.selection_text().unwrap(), "a日本b");
    }

    #[test]
    fn select_all_and_trim_clear() {
        let mut t = Term::new(2, 5, 2);
        t.advance(b"1\r\n2\r\n3\r\n4");
        t.select_all();
        assert_eq!(t.selection_text().unwrap(), "1\n2\n3\n4");
        t.select_start(p(0, 0), SelKind::Simple);
        // two more lines: line 0 is trimmed, the selection goes with it
        t.advance(b"\r\n5\r\n6");
        assert!(t.selection().is_none());
    }

    #[test]
    fn alt_screen_switch_clears_it() {
        let mut t = Term::new(2, 5, 2);
        t.advance(b"x");
        t.select_start(p(0, 0), SelKind::Simple);
        t.advance(b"\x1b[?1049h");
        assert!(t.selection().is_none());
    }
}
