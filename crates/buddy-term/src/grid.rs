//! Cells and rows: what the screens and the scrollback are made of.

use crate::color::Color;

/// A cell's attributes (SGR), as bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Attrs(pub u16);

impl Attrs {
    pub const BOLD: Attrs = Attrs(1);
    pub const DIM: Attrs = Attrs(1 << 1);
    pub const ITALIC: Attrs = Attrs(1 << 2);
    pub const UNDERLINE: Attrs = Attrs(1 << 3);
    pub const DOUBLE_UNDERLINE: Attrs = Attrs(1 << 4);
    pub const BLINK: Attrs = Attrs(1 << 5);
    pub const INVERSE: Attrs = Attrs(1 << 6);
    pub const HIDDEN: Attrs = Attrs(1 << 7);
    pub const STRIKE: Attrs = Attrs(1 << 8);

    /// Every bit of `o` is set.
    pub fn contains(self, o: Attrs) -> bool {
        self.0 & o.0 == o.0
    }

    pub fn insert(&mut self, o: Attrs) {
        self.0 |= o.0;
    }

    pub fn remove(&mut self, o: Attrs) {
        self.0 &= !o.0;
    }
}

/// One character cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub attrs: Attrs,
    /// 1 normal, 2 the left half of a wide character, 0 the spacer right
    /// half.
    pub width: u8,
}

impl Default for Cell {
    fn default() -> Cell {
        Cell {
            ch: ' ',
            fg: Color::Default,
            bg: Color::Default,
            attrs: Attrs::default(),
            width: 1,
        }
    }
}

impl Cell {
    /// A blank with background `bg` (erases keep the current background).
    pub(crate) fn blank(bg: Color) -> Cell {
        Cell {
            bg,
            ..Cell::default()
        }
    }
}

/// The most bytes of combining marks one cell keeps.
const MAX_MARKS: usize = 32;

/// One line of cells, the combining marks beside them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub(crate) cells: Vec<Cell>,
    /// Combining marks by column (few: a side table, not in [`Cell`]).
    pub(crate) marks: Vec<(u16, String)>,
    pub(crate) wrapped: bool,
    pub(crate) generation: u64,
}

impl Row {
    pub(crate) fn new(cols: usize, blank: Cell, generation: u64) -> Row {
        Row {
            cells: vec![blank; cols],
            marks: Vec::new(),
            wrapped: false,
            generation,
        }
    }

    /// The cells. A scrollback row may be shorter than the screen (its
    /// trailing blanks trimmed: a missing cell is `Cell::default()`) or,
    /// after the window narrowed, longer (draw only up to the width).
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// This row goes on in the next one (an autowrap, not a newline).
    pub fn wrapped(&self) -> bool {
        self.wrapped
    }

    /// Changes whenever the row's content does (a term-wide counter).
    pub fn r#gen(&self) -> u64 {
        self.generation
    }

    /// The text of the cell at `col`: its character and its combining
    /// marks (nothing for the spacer half of a wide character).
    pub fn push_cell_text(&self, col: usize, out: &mut String) {
        let Some(c) = self.cells.get(col) else {
            out.push(' ');
            return;
        };
        if c.width == 0 {
            return;
        }
        out.push(c.ch);
        if let Some((_, m)) = self.marks.iter().find(|(k, _)| *k as usize == col) {
            out.push_str(m);
        }
    }

    /// The row's text, spacers left out and trailing blanks trimmed.
    pub fn text(&self) -> String {
        let mut s = String::with_capacity(self.cells.len());
        for col in 0..self.cells.len() {
            self.push_cell_text(col, &mut s);
        }
        s.truncate(s.trim_end_matches(' ').len());
        s
    }

    /// A combining mark onto the cell at `col`.
    pub(crate) fn add_mark(&mut self, col: usize, c: char) {
        if let Some((_, m)) = self.marks.iter_mut().find(|(k, _)| *k as usize == col) {
            if m.len() + c.len_utf8() <= MAX_MARKS {
                m.push(c);
            }
        } else {
            self.marks.push((col as u16, c.to_string()));
        }
    }

    /// The marks of columns `from..to` removed.
    pub(crate) fn clear_marks(&mut self, from: usize, to: usize) {
        if !self.marks.is_empty() {
            self.marks
                .retain(|(k, _)| (*k as usize) < from || (*k as usize) >= to);
        }
    }

    /// Before the cell at `col` is overwritten: a wide character it is
    /// half of loses its other half (a blank keeps its background).
    pub(crate) fn split_wide(&mut self, col: usize) {
        let Some(c) = self.cells.get(col) else {
            return;
        };
        match c.width {
            0 if col > 0 => {
                let o = &mut self.cells[col - 1];
                *o = Cell::blank(o.bg);
            }
            2 if col + 1 < self.cells.len() => {
                let o = &mut self.cells[col + 1];
                *o = Cell::blank(o.bg);
            }
            _ => {}
        }
    }

    /// Columns `from..to` (clamped) set to `blank`.
    pub(crate) fn fill(&mut self, from: usize, to: usize, blank: Cell) {
        let to = to.min(self.cells.len());
        if from >= to {
            return;
        }
        self.split_wide(from);
        self.split_wide(to - 1);
        self.cells[from..to].fill(blank);
        self.clear_marks(from, to);
    }

    /// `n` blanks in at `col`, the cells after it moved right (those past
    /// the end let go).
    pub(crate) fn insert_blanks(&mut self, col: usize, n: usize, blank: Cell) {
        let len = self.cells.len();
        if col >= len {
            return;
        }
        let n = n.min(len - col);
        // on a wide character's right half: the character is broken, both
        // halves blanks (never a lone spacer moved on); on its left half
        // it moves whole, its spacer with it (review M4)
        if self.cells[col].width == 0 {
            if col > 0 {
                let o = &mut self.cells[col - 1];
                *o = Cell::blank(o.bg);
            }
            let o = &mut self.cells[col];
            *o = Cell::blank(o.bg);
        }
        self.cells[col..].rotate_right(n);
        self.cells[col..col + n].fill(blank);
        // (a wide character cut at the end; a spacer pushed past it is gone)
        if self.cells[len - 1].width == 2 {
            self.cells[len - 1] = Cell::blank(self.cells[len - 1].bg);
        }
        self.marks.retain_mut(|(k, _)| {
            let c = *k as usize;
            if c >= col {
                *k = (c + n) as u16;
                c + n < len
            } else {
                true
            }
        });
    }

    /// `n` cells out at `col`, the cells after it moved left, blanks at
    /// the end.
    pub(crate) fn delete_cells(&mut self, col: usize, n: usize, blank: Cell) {
        let len = self.cells.len();
        if col >= len {
            return;
        }
        let n = n.min(len - col);
        self.split_wide(col);
        self.split_wide(col + n - 1);
        self.cells[col..].rotate_left(n);
        self.cells[len - n..].fill(blank);
        if self.cells[col].width == 0 {
            self.cells[col] = Cell::blank(self.cells[col].bg);
        }
        self.marks.retain_mut(|(k, _)| {
            let c = *k as usize;
            if c >= col + n {
                *k = (c - n) as u16;
                true
            } else {
                c < col
            }
        });
    }

    /// Exactly `cols` cells: cut (a wide character cut in half becomes a
    /// blank) or padded with default blanks.
    pub(crate) fn set_width(&mut self, cols: usize) {
        if self.cells.len() > cols {
            self.cells.truncate(cols);
            if let Some(last) = self.cells.last_mut()
                && last.width == 2
            {
                *last = Cell::blank(last.bg);
            }
            self.clear_marks(cols, usize::MAX);
        } else {
            self.cells.resize(cols, Cell::default());
        }
    }

    /// What the row costs in the scrollback's cell budget: its cells, and
    /// each combining mark's tuple and text (16 bytes a cell; review N2).
    pub fn cost_cells(&self) -> usize {
        self.cells.len()
            + self
                .marks
                .iter()
                .map(|(_, m)| 3 + m.len() / 16)
                .sum::<usize>()
    }

    /// Every wide character has its spacer right after it and every spacer
    /// a wide character right before it (the tests' invariant).
    pub fn wide_pairs_ok(&self) -> bool {
        let c = &self.cells;
        (0..c.len()).all(|i| match c[i].width {
            2 => c.get(i + 1).is_some_and(|x| x.width == 0),
            0 => i > 0 && c[i - 1].width == 2,
            _ => true,
        })
    }

    /// Trailing default blanks cut (a row going into the scrollback).
    pub(crate) fn trim(&mut self) {
        let keep = self
            .cells
            .iter()
            .rposition(|c| *c != Cell::default())
            .map_or(0, |i| i + 1);
        self.cells.truncate(keep);
        if self.cells.capacity() > keep + 32 {
            self.cells.shrink_to_fit();
        }
        self.clear_marks(keep, usize::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_is_small() {
        assert!(std::mem::size_of::<Cell>() <= 16);
    }

    #[test]
    fn attrs() {
        let mut a = Attrs::default();
        a.insert(Attrs::BOLD);
        a.insert(Attrs::STRIKE);
        assert!(a.contains(Attrs::BOLD) && a.contains(Attrs::STRIKE));
        a.remove(Attrs::BOLD);
        assert!(!a.contains(Attrs::BOLD));
    }

    #[test]
    fn insert_and_delete_move_marks() {
        let mut r = Row::new(5, Cell::default(), 0);
        for (i, c) in "abcde".chars().enumerate() {
            r.cells[i].ch = c;
        }
        r.add_mark(1, '\u{301}');
        r.insert_blanks(0, 2, Cell::default());
        assert_eq!(r.text(), "  ab\u{301}c");
        r.delete_cells(0, 3, Cell::default());
        assert_eq!(r.text(), "b\u{301}c");
        r.delete_cells(0, 1, Cell::default());
        assert_eq!(r.text(), "c");
    }

    #[test]
    fn trim_and_width() {
        let mut r = Row::new(10, Cell::default(), 0);
        r.cells[2].ch = 'x';
        r.trim();
        assert_eq!(r.cells().len(), 3);
        r.set_width(6);
        assert_eq!(r.cells().len(), 6);
        r.cells[4].width = 2;
        r.cells[5].width = 0;
        r.set_width(5);
        assert_eq!(r.cells()[4].width, 1);
    }
}
