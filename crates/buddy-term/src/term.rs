//! The terminal: the primary and the alternate screen, the scrollback, the
//! cursor and the modes, driven by the parser's actions.
//!
//! Lines have absolute ids: the first line ever is 0, and an id is never
//! given to another line - a row keeps its id from the screen into the
//! scrollback until it is trimmed, so a selection or a search match stays
//! on its text while output comes in.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar;

use crate::color::Color;
use crate::grid::{Attrs, Cell, Row};
use crate::parser::{Params, Parser, Perform};
use crate::selection::Sel;

/// Which mouse events the program asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MouseMode {
    #[default]
    Off,
    /// 9: presses only.
    X10,
    /// 1000: presses and releases.
    Click,
    /// 1002: and motion while a button is held.
    Drag,
    /// 1003: and any motion.
    Motion,
}

/// How mouse reports are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MouseEncoding {
    #[default]
    Default,
    /// 1005
    Utf8,
    /// 1006
    Sgr,
    /// 1015
    Urxvt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CursorStyle {
    #[default]
    Block,
    Underline,
    Bar,
}

/// The modes the program set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Modes {
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub bracketed_paste: bool,
    pub mouse: MouseMode,
    pub mouse_encoding: MouseEncoding,
    pub focus_events: bool,
    pub alt_screen: bool,
    /// 1007: the wheel sends arrows in the alternate screen (on by default).
    pub alternate_scroll: bool,
    pub cursor_visible: bool,
    pub cursor_style: CursorStyle,
    pub cursor_blink: bool,
    /// Set by DECSCUSR 1-6; false until the program sets a style (and
    /// after DECSCUSR 0): the GUI then uses the user's setting.
    pub cursor_style_set: bool,
    pub insert: bool,
    pub autowrap: bool,
    pub origin: bool,
    pub reverse_video: bool,
    /// LNM (20): a line feed is a new line, Enter sends CR LF.
    pub newline: bool,
}

impl Default for Modes {
    fn default() -> Modes {
        Modes {
            app_cursor: false,
            app_keypad: false,
            bracketed_paste: false,
            mouse: MouseMode::Off,
            mouse_encoding: MouseEncoding::Default,
            focus_events: false,
            alt_screen: false,
            alternate_scroll: true,
            cursor_visible: true,
            cursor_style: CursorStyle::Block,
            cursor_blink: false,
            cursor_style_set: false,
            insert: false,
            autowrap: true,
            origin: false,
            reverse_video: false,
            newline: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Charset {
    #[default]
    Ascii,
    /// DEC special graphics (line drawing).
    Graphics,
}

/// The colours and attributes new characters get.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pen {
    fg: Color,
    bg: Color,
    attrs: Attrs,
}

#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
    row: usize,
    col: usize,
    /// At the last column with a character written there: the next one
    /// wraps first (xterm's deferred wrap).
    wrap: bool,
    pen: Pen,
    charsets: [Charset; 2],
    /// G0 or G1 in use (SI/SO).
    gl: usize,
}

/// What DECSC saves.
#[derive(Clone, Copy, Debug)]
struct Saved {
    cur: Cursor,
    origin: bool,
}

/// DEC special graphics for 0x5f..=0x7e.
const GRAPHICS: [char; 32] = [
    ' ', '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺', '⎻', '─',
    '⎼', '⎽', '├', '┤', '┴', '┬', '│', '≤', '≥', 'π', '≠', '£', '·',
];

/// The most cells the scrollback holds, all rows together (16 bytes a
/// cell: 64 MiB): a long scrollback of full coloured rows is cut by this
/// before its line limit (review L3). The screens come on top (rows x cols
/// each, at most 1000 x 1000).
pub const MAX_HISTORY_CELLS: usize = 4 << 20;

/// The most answer bytes kept between two takes.
pub const MAX_RESPONSES: usize = 4096;

/// The longest window title kept, in characters.
pub const MAX_TITLE: usize = 80;

pub struct Term {
    pub(crate) rows: usize,
    pub(crate) cols: usize,
    pub(crate) primary: Vec<Row>,
    pub(crate) alt: Vec<Row>,
    pub(crate) scrollback: VecDeque<Row>,
    limit: usize,
    /// The id of the oldest line kept.
    pub(crate) first: u64,
    cur: Cursor,
    /// DECSC per screen (primary, alternate).
    saved: [Option<Saved>; 2],
    top: usize,
    bottom: usize,
    tabs: Vec<bool>,
    modes: Modes,
    title: String,
    responses: Vec<u8>,
    bell: bool,
    pub(crate) counter: u64,
    /// The view scrolled back by this many lines.
    pub(crate) offset: usize,
    parser: Parser,
    pub(crate) sel: Option<Sel>,
    last: Option<char>,
    /// A row let go, its cells reused for the next new one.
    spare: Option<Row>,
    /// The cells in the scrollback (its rows trimmed).
    history_cells: usize,
    /// Answers let go: [`MAX_RESPONSES`] waited already.
    responses_dropped: u64,
    /// The work done so far, in cells touched (rows moved count one each):
    /// what [`Term::advance_budget`] charges - an escape sequence of a few
    /// bytes can cost a whole screen (review H1).
    work: u64,
}

impl Term {
    /// The most scrollback lines.
    pub const MAX_SCROLLBACK: usize = 200_000;

    /// A terminal of `rows` × `cols` (each 1..=1000) keeping `scrollback`
    /// lines (at most [`Term::MAX_SCROLLBACK`]).
    pub fn new(rows: u16, cols: u16, scrollback: usize) -> Term {
        let rows = rows.clamp(1, 1000) as usize;
        let cols = cols.clamp(1, 1000) as usize;
        let mut t = Term {
            rows,
            cols,
            primary: Vec::new(),
            alt: Vec::new(),
            scrollback: VecDeque::new(),
            limit: scrollback.min(Self::MAX_SCROLLBACK),
            first: 0,
            cur: Cursor::default(),
            saved: [None, None],
            top: 0,
            bottom: rows - 1,
            tabs: Vec::new(),
            modes: Modes::default(),
            title: String::new(),
            responses: Vec::new(),
            bell: false,
            counter: 0,
            offset: 0,
            parser: Parser::default(),
            sel: None,
            last: None,
            spare: None,
            history_cells: 0,
            responses_dropped: 0,
            work: 0,
        };
        t.primary = t.blank_screen();
        t.alt = t.blank_screen();
        t.tabs = default_tabs(cols);
        t
    }

    fn blank_screen(&mut self) -> Vec<Row> {
        (0..self.rows)
            .map(|_| {
                let g = self.next_gen();
                Row::new(self.cols, Cell::default(), g)
            })
            .collect()
    }

    /// Feeds the program's output.
    pub fn advance(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut parser = std::mem::take(&mut self.parser);
        // (the same path as advance_budget's, every byte charged the same)
        parser.advance_until(self, bytes, &|_: &Term| false);
        self.parser = parser;
        self.counter += 1;
    }

    /// Feeds output until `max_work` cells of work were done (checked after
    /// every escape sequence, control and run of text - never more than one
    /// operation past it, and no operation costs more than about two
    /// screens); the bytes taken. The rest is fed by the next call, the
    /// parser's state kept in between.
    pub fn advance_budget(&mut self, bytes: &[u8], max_work: u64) -> usize {
        if bytes.is_empty() {
            return 0;
        }
        let stop = self.work.saturating_add(max_work.max(1));
        let mut parser = std::mem::take(&mut self.parser);
        let n = parser.advance_until(self, bytes, &|t: &Term| t.work >= stop);
        self.parser = parser;
        self.counter += 1;
        n
    }

    /// The work done so far (cells touched; [`Term::advance_budget`]).
    pub fn work(&self) -> u64 {
        self.work
    }

    /// The cells the scrollback holds now.
    pub fn history_cells(&self) -> usize {
        self.history_cells
    }

    pub fn rows(&self) -> u16 {
        self.rows as u16
    }

    pub fn cols(&self) -> u16 {
        self.cols as u16
    }

    pub fn modes(&self) -> &Modes {
        &self.modes
    }

    /// (row, col) on the screen, 0-based.
    pub fn cursor(&self) -> (u16, u16) {
        (self.cur.row as u16, self.cur.col.min(self.cols - 1) as u16)
    }

    /// The window title (OSC 0 or 2): no control characters, at most
    /// [`MAX_TITLE`] characters.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// What the terminal answers the program with (DA, DSR, DECRQM): to be
    /// written to its input.
    pub fn take_responses(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.responses)
    }

    /// A BEL came since the last call.
    pub fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.bell)
    }

    /// Goes up with every change of anything shown.
    pub fn r#gen(&self) -> u64 {
        self.counter
    }

    pub fn set_scrollback_limit(&mut self, n: usize) {
        self.limit = n.min(Self::MAX_SCROLLBACK);
        self.trim_history();
        self.counter += 1;
    }

    pub fn scrollback_limit(&self) -> usize {
        self.limit
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// The id of the oldest line kept.
    pub fn first_line(&self) -> u64 {
        self.first
    }

    /// The id of the screen's top row.
    pub fn screen_top(&self) -> u64 {
        self.first + self.scrollback.len() as u64
    }

    /// A line by id: the scrollback's, or the active screen's.
    pub fn line(&self, id: u64) -> Option<&Row> {
        let i = usize::try_from(id.checked_sub(self.first)?).ok()?;
        match self.scrollback.get(i) {
            Some(r) => Some(r),
            None => self.screen().get(i - self.scrollback.len()),
        }
    }

    /// Lines the view is scrolled back by.
    pub fn display_offset(&self) -> usize {
        self.offset
    }

    /// The id of the view's top row.
    pub fn view_top(&self) -> u64 {
        self.screen_top() - self.offset as u64
    }

    /// Scrolls the view: positive back into the history. Not in the
    /// alternate screen (it has none).
    pub fn scroll_view(&mut self, delta: isize) {
        if self.modes.alt_screen {
            return;
        }
        let n = (self.offset as isize)
            .saturating_add(delta)
            .clamp(0, self.scrollback.len() as isize) as usize;
        if n != self.offset {
            self.offset = n;
            self.counter += 1;
        }
    }

    pub fn scroll_view_to_bottom(&mut self) {
        if self.offset != 0 {
            self.offset = 0;
            self.counter += 1;
        }
    }

    pub fn scroll_view_to_top(&mut self) {
        if !self.modes.alt_screen {
            self.scroll_view(isize::MAX);
        }
    }

    /// The view's rows as text, trailing blank lines left out.
    pub fn screen_text(&self) -> String {
        let top = self.view_top();
        let mut lines: Vec<String> = (0..self.rows as u64)
            .map(|i| self.line(top + i).map(Row::text).unwrap_or_default())
            .collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    }

    /// The cursor's row as text.
    pub fn cursor_line_text(&self) -> String {
        self.screen()[self.cur.row].text()
    }

    /// RIS: everything back as it started (the scrollback is kept).
    pub fn reset(&mut self) {
        // (both screens' rows blanked in place, not allocated anew - and
        // charged: a flood of ESC c was free, review H5)
        self.work += 2 * (self.rows * self.cols) as u64;
        for i in 0..self.rows {
            let g = self.next_gen();
            for r in [&mut self.primary[i], &mut self.alt[i]] {
                r.cells.clear();
                r.cells.resize(self.cols, Cell::default());
                r.marks.clear();
                r.wrapped = false;
                r.generation = g;
            }
        }
        self.cur = Cursor::default();
        self.saved = [None, None];
        self.top = 0;
        self.bottom = self.rows - 1;
        self.tabs = default_tabs(self.cols);
        self.modes = Modes::default();
        self.title.clear();
        self.sel = None;
        self.offset = 0;
        self.last = None;
        self.counter += 1;
    }

    /// New size. No reflow: fewer rows push the top ones into the
    /// scrollback (the cursor's row stays on screen), more rows pull them
    /// back; the scroll region is reset.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        let rows = rows.clamp(1, 1000) as usize;
        let cols = cols.clamp(1, 1000) as usize;
        if rows == self.rows && cols == self.cols {
            return;
        }
        if cols != self.cols {
            for r in self.primary.iter_mut().chain(self.alt.iter_mut()) {
                r.set_width(cols);
            }
            let old = self.tabs.len();
            self.tabs.resize(cols, false);
            for (c, t) in self.tabs.iter_mut().enumerate().skip(old) {
                *t = c.is_multiple_of(8) && c > 0;
            }
            self.cols = cols;
        }
        if rows != self.rows {
            let alt_on = self.modes.alt_screen;
            // the primary screen, its cursor the live one or the saved one
            let mut prow = if alt_on {
                self.saved[0].map_or(0, |s| s.cur.row)
            } else {
                self.cur.row
            };
            if rows < self.rows {
                let push = (prow + 1).saturating_sub(rows);
                for _ in 0..push {
                    let r = self.primary.remove(0);
                    self.push_history(r);
                }
                self.primary.truncate(rows);
                prow -= push;
            } else {
                let pull = (rows - self.rows).min(self.scrollback.len());
                for _ in 0..pull {
                    if let Some(mut r) = self.scrollback.pop_back() {
                        self.history_cells -= r.cost_cells();
                        r.set_width(cols);
                        self.primary.insert(0, r);
                    }
                }
                prow += pull;
                while self.primary.len() < rows {
                    let g = self.next_gen();
                    self.primary.push(Row::new(cols, Cell::default(), g));
                }
            }
            // the alternate screen: its top rows let go for its cursor
            let mut arow = if alt_on {
                self.cur.row
            } else {
                self.saved[1].map_or(0, |s| s.cur.row)
            };
            if rows < self.rows {
                let drop = (arow + 1).saturating_sub(rows);
                self.alt.drain(..drop);
                self.alt.truncate(rows);
                arow -= drop;
            } else {
                while self.alt.len() < rows {
                    let g = self.next_gen();
                    self.alt.push(Row::new(cols, Cell::default(), g));
                }
            }
            let (live, other) = if alt_on { (arow, prow) } else { (prow, arow) };
            self.cur.row = live;
            if let Some(s) = &mut self.saved[usize::from(!alt_on)] {
                s.cur.row = other;
            }
            self.rows = rows;
        }
        self.top = 0;
        self.bottom = self.rows - 1;
        let (r, c) = (self.rows, self.cols);
        for cur in std::iter::once(&mut self.cur)
            .chain(self.saved.iter_mut().flatten().map(|s| &mut s.cur))
        {
            cur.row = cur.row.min(r - 1);
            if cur.col >= c - 1 {
                cur.wrap = cur.wrap && cur.col == c - 1;
                cur.col = c - 1;
            } else {
                cur.wrap = false;
            }
        }
        self.offset = self.offset.min(self.scrollback.len());
        for i in 0..self.rows {
            let g = self.next_gen();
            self.primary[i].generation = g;
            let g = self.next_gen();
            self.alt[i].generation = g;
        }
        self.check_sel();
        self.counter += 1;
    }

    // --- inner workings ---

    fn next_gen(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    pub(crate) fn screen(&self) -> &Vec<Row> {
        if self.modes.alt_screen {
            &self.alt
        } else {
            &self.primary
        }
    }

    fn screen_mut(&mut self) -> &mut Vec<Row> {
        if self.modes.alt_screen {
            &mut self.alt
        } else {
            &mut self.primary
        }
    }

    /// Row `r` of the screen changed.
    fn touch(&mut self, r: usize) {
        let g = self.next_gen();
        self.screen_mut()[r].generation = g;
    }

    fn blank(&self) -> Cell {
        Cell::blank(self.cur.pen.bg)
    }

    /// A blank row with the current background (recycled when one is
    /// spare).
    fn new_row(&mut self) -> Row {
        self.work += self.cols as u64;
        let blank = self.blank();
        let g = self.next_gen();
        match self.spare.take() {
            Some(mut r) => {
                r.cells.clear();
                r.cells.resize(self.cols, blank);
                r.marks.clear();
                r.wrapped = false;
                r.generation = g;
                r
            }
            None => Row::new(self.cols, blank, g),
        }
    }

    /// A row off the top of the primary screen into the scrollback.
    fn push_history(&mut self, mut row: Row) {
        row.trim();
        self.work += row.cells.len() as u64 + 1;
        if self.limit == 0 {
            self.first += 1;
            self.spare = Some(row);
        } else {
            self.history_cells += row.cost_cells();
            self.scrollback.push_back(row);
            if self.offset > 0 {
                self.offset += 1;
            }
            self.trim_history();
        }
        self.check_sel();
    }

    fn trim_history(&mut self) {
        while self.scrollback.len() > self.limit
            || (self.history_cells > MAX_HISTORY_CELLS && !self.scrollback.is_empty())
        {
            self.spare = self.scrollback.pop_front();
            if let Some(r) = &self.spare {
                self.history_cells -= r.cost_cells();
            }
            self.first += 1;
            self.work += 1;
        }
        self.offset = self.offset.min(self.scrollback.len());
        self.check_sel();
    }

    /// A selection whose lines are gone is let go.
    fn check_sel(&mut self) {
        if self.sel.as_ref().is_some_and(|s| s.start.line < self.first) {
            self.sel = None;
        }
    }

    /// The region's lines up by `n`: off the top into the scrollback when
    /// the region starts at the primary screen's top.
    ///
    /// One rotation of the region's rows (they move once, whatever `n`,
    /// review H1), then the `n` rows that came round replaced by blanks.
    fn scroll_up(&mut self, n: usize) {
        let (top, bottom) = (self.top, self.bottom);
        let n = n.min(bottom - top + 1);
        if n == 0 {
            return;
        }
        let history = !self.modes.alt_screen && top == 0;
        self.work += (bottom - top + 1) as u64;
        self.screen_mut()[top..=bottom].rotate_left(n);
        for i in bottom + 1 - n..=bottom {
            let new = self.new_row();
            let old = std::mem::replace(&mut self.screen_mut()[i], new);
            if history {
                self.push_history(old);
            } else {
                self.spare = Some(old);
            }
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let (top, bottom) = (self.top, self.bottom);
        self.shift_down(top, bottom, n);
    }

    /// Rows `at..=bottom` down by `n` (blanks in at `at`; the last ones let go).
    fn shift_down(&mut self, at: usize, bottom: usize, n: usize) {
        let n = n.min(bottom - at + 1);
        if n == 0 {
            return;
        }
        self.work += (bottom - at + 1) as u64;
        self.screen_mut()[at..=bottom].rotate_right(n);
        for i in at..at + n {
            let new = self.new_row();
            self.spare = Some(std::mem::replace(&mut self.screen_mut()[i], new));
        }
    }

    /// Rows `at..=bottom` up by `n` (blanks in at the bottom; the first
    /// ones let go).
    fn shift_up(&mut self, at: usize, bottom: usize, n: usize) {
        let n = n.min(bottom - at + 1);
        if n == 0 {
            return;
        }
        self.work += (bottom - at + 1) as u64;
        self.screen_mut()[at..=bottom].rotate_left(n);
        for i in bottom + 1 - n..=bottom {
            let new = self.new_row();
            self.spare = Some(std::mem::replace(&mut self.screen_mut()[i], new));
        }
    }

    /// IND / LF.
    fn index(&mut self) {
        self.cur.wrap = false;
        if self.cur.row == self.bottom {
            self.scroll_up(1);
        } else if self.cur.row + 1 < self.rows {
            self.cur.row += 1;
        }
    }

    /// RI.
    fn reverse_index(&mut self) {
        self.cur.wrap = false;
        if self.cur.row == self.top {
            self.scroll_down(1);
        } else if self.cur.row > 0 {
            self.cur.row -= 1;
        }
    }

    /// The deferred wrap: this row goes on in the next.
    fn wrap_line(&mut self) {
        let r = self.cur.row;
        self.screen_mut()[r].wrapped = true;
        self.touch(r);
        self.index();
        self.cur.col = 0;
    }

    /// A zero-width character onto the cell before the cursor.
    fn combine(&mut self, c: char) {
        let row = self.cur.row;
        let mut col = self.cur.col;
        if !self.cur.wrap {
            if col == 0 {
                return;
            }
            col -= 1;
        }
        let g = self.next_gen();
        let r = &mut self.screen_mut()[row];
        // (the row's marks are looked through: charged, review N2)
        let marks = r.marks.len() as u64;
        if r.cells[col].width == 0 && col > 0 {
            col -= 1;
        }
        r.add_mark(col, c);
        r.generation = g;
        self.work += marks + 1;
    }

    /// Row and column from 0, origin mode taken into account, clamped.
    fn goto(&mut self, row: usize, col: usize) {
        let (lo, hi) = if self.modes.origin {
            (self.top, self.bottom)
        } else {
            (0, self.rows - 1)
        };
        self.cur.row = lo.saturating_add(row).min(hi);
        self.cur.col = col.min(self.cols - 1);
        self.cur.wrap = false;
    }

    fn set_col(&mut self, col: usize) {
        self.cur.col = col.min(self.cols - 1);
        self.cur.wrap = false;
    }

    /// CHT: `n` tab stops on (at most a line's: one pass over the
    /// columns, charged - ESC[65535I looped 65535 times, review H5).
    fn tab_forward(&mut self, n: usize) {
        let mut left = n.min(self.cols);
        let mut col = self.cur.col;
        let mut c = col + 1;
        while left > 0 && c < self.cols {
            if self.tabs[c] {
                col = c;
                left -= 1;
            }
            c += 1;
        }
        if left > 0 {
            col = self.cols - 1;
        }
        self.work += (c - self.cur.col) as u64 + 1;
        self.cur.col = col;
        self.cur.wrap = false;
    }

    /// CBT: `n` tab stops back (one pass, charged).
    fn tab_back(&mut self, n: usize) {
        let mut left = n.min(self.cols);
        let start = self.cur.col;
        let mut col = start;
        let mut c = start;
        while left > 0 && c > 0 {
            c -= 1;
            if self.tabs[c] {
                col = c;
                left -= 1;
            }
        }
        if left > 0 {
            col = 0;
        }
        self.work += (start - c) as u64 + 1;
        self.cur.col = col;
        self.cur.wrap = false;
    }

    fn save_cursor(&mut self) {
        let i = usize::from(self.modes.alt_screen);
        self.saved[i] = Some(Saved {
            cur: self.cur,
            origin: self.modes.origin,
        });
    }

    fn restore_cursor(&mut self) {
        let i = usize::from(self.modes.alt_screen);
        match self.saved[i] {
            Some(s) => {
                self.cur = s.cur;
                self.modes.origin = s.origin;
                self.cur.row = self.cur.row.min(self.rows - 1);
                self.cur.col = self.cur.col.min(self.cols - 1);
            }
            None => {
                self.cur = Cursor::default();
                self.modes.origin = false;
            }
        }
    }

    /// To the alternate screen or back.
    fn set_alt(&mut self, on: bool) {
        if self.modes.alt_screen == on {
            return;
        }
        self.modes.alt_screen = on;
        self.sel = None;
        self.offset = 0;
        self.counter += 1;
    }

    fn clear_alt(&mut self) {
        self.work += (self.rows * self.cols) as u64;
        let blank = self.blank();
        for i in 0..self.rows {
            let g = self.next_gen();
            let r = &mut self.alt[i];
            r.fill(0, usize::MAX, blank);
            r.wrapped = false;
            r.generation = g;
        }
    }

    /// Rows `from..to` of the screen erased whole.
    fn erase_rows(&mut self, from: usize, to: usize) {
        self.work += (to.min(self.rows).saturating_sub(from) * self.cols) as u64;
        let blank = self.blank();
        for i in from..to.min(self.rows) {
            let g = self.next_gen();
            let r = &mut self.screen_mut()[i];
            r.fill(0, usize::MAX, blank);
            r.wrapped = false;
            r.generation = g;
        }
    }

    /// Part of the cursor's row erased.
    fn erase_in_row(&mut self, from: usize, to: usize, unwrap: bool) {
        self.work += (to.min(self.cols).saturating_sub(from) + 1) as u64;
        let blank = self.blank();
        let row = self.cur.row;
        let r = &mut self.screen_mut()[row];
        r.fill(from, to, blank);
        if unwrap {
            r.wrapped = false;
        }
        self.touch(row);
    }

    fn insert_lines(&mut self, n: usize) {
        let row = self.cur.row;
        if row < self.top || row > self.bottom {
            return;
        }
        let bottom = self.bottom;
        self.shift_down(row, bottom, n);
        self.cur.col = 0;
        self.cur.wrap = false;
    }

    fn delete_lines(&mut self, n: usize) {
        let row = self.cur.row;
        if row < self.top || row > self.bottom {
            return;
        }
        let bottom = self.bottom;
        self.shift_up(row, bottom, n);
        self.cur.col = 0;
        self.cur.wrap = false;
    }

    /// DECSTR: the soft reset.
    fn soft_reset(&mut self) {
        self.modes.insert = false;
        self.modes.origin = false;
        self.modes.autowrap = true;
        self.modes.cursor_visible = true;
        self.modes.app_cursor = false;
        self.modes.app_keypad = false;
        self.top = 0;
        self.bottom = self.rows - 1;
        self.cur.pen = Pen::default();
        self.cur.charsets = [Charset::Ascii; 2];
        self.cur.gl = 0;
        self.cur.wrap = false;
        self.saved = [None, None];
    }

    fn private_mode(&mut self, n: u16, on: bool) {
        let m = &mut self.modes;
        match n {
            1 => m.app_cursor = on,
            5 => m.reverse_video = on,
            6 => {
                m.origin = on;
                self.goto(0, 0);
            }
            7 => m.autowrap = on,
            9 | 1000 | 1002 | 1003 => {
                let mode = match n {
                    9 => MouseMode::X10,
                    1000 => MouseMode::Click,
                    1002 => MouseMode::Drag,
                    _ => MouseMode::Motion,
                };
                if on {
                    m.mouse = mode;
                } else if m.mouse == mode {
                    m.mouse = MouseMode::Off;
                }
            }
            1004 => m.focus_events = on,
            1005 | 1006 | 1015 => {
                let enc = match n {
                    1005 => MouseEncoding::Utf8,
                    1006 => MouseEncoding::Sgr,
                    _ => MouseEncoding::Urxvt,
                };
                if on {
                    m.mouse_encoding = enc;
                } else if m.mouse_encoding == enc {
                    m.mouse_encoding = MouseEncoding::Default;
                }
            }
            12 => m.cursor_blink = on,
            25 => m.cursor_visible = on,
            47 => self.set_alt(on),
            1047 => {
                if !on && self.modes.alt_screen {
                    self.clear_alt();
                }
                self.set_alt(on);
            }
            1048 => {
                if on {
                    self.save_cursor();
                } else {
                    self.restore_cursor();
                }
            }
            1049 => {
                if on {
                    if !self.modes.alt_screen {
                        self.save_cursor();
                        self.set_alt(true);
                        self.clear_alt();
                    }
                } else if self.modes.alt_screen {
                    self.set_alt(false);
                    self.restore_cursor();
                }
            }
            1007 => m.alternate_scroll = on,
            2004 => m.bracketed_paste = on,
            _ => {}
        }
    }

    /// DECRQM's answer for a private mode: 1 set, 2 reset, 0 not known.
    fn private_mode_state(&self, n: u16) -> u8 {
        let m = &self.modes;
        let on = match n {
            1 => m.app_cursor,
            5 => m.reverse_video,
            6 => m.origin,
            7 => m.autowrap,
            9 => m.mouse == MouseMode::X10,
            1000 => m.mouse == MouseMode::Click,
            1002 => m.mouse == MouseMode::Drag,
            1003 => m.mouse == MouseMode::Motion,
            1004 => m.focus_events,
            1005 => m.mouse_encoding == MouseEncoding::Utf8,
            1006 => m.mouse_encoding == MouseEncoding::Sgr,
            1015 => m.mouse_encoding == MouseEncoding::Urxvt,
            12 => m.cursor_blink,
            25 => m.cursor_visible,
            47 | 1047 | 1049 => m.alt_screen,
            1007 => m.alternate_scroll,
            2004 => m.bracketed_paste,
            _ => return 0,
        };
        if on { 1 } else { 2 }
    }

    fn sgr(&mut self, p: &Params) {
        let pen = &mut self.cur.pen;
        if p.is_empty() {
            *pen = Pen::default();
            return;
        }
        let mut i = 0;
        while i < p.len() {
            let g = p.group(i);
            let v = g.first().copied().unwrap_or(0);
            match v {
                0 => *pen = Pen::default(),
                1 => pen.attrs.insert(Attrs::BOLD),
                2 => pen.attrs.insert(Attrs::DIM),
                3 => pen.attrs.insert(Attrs::ITALIC),
                4 => {
                    pen.attrs.remove(Attrs::UNDERLINE);
                    pen.attrs.remove(Attrs::DOUBLE_UNDERLINE);
                    match g.get(1).copied() {
                        Some(0) => {}
                        Some(2) => pen.attrs.insert(Attrs::DOUBLE_UNDERLINE),
                        _ => pen.attrs.insert(Attrs::UNDERLINE),
                    }
                }
                5 | 6 => pen.attrs.insert(Attrs::BLINK),
                7 => pen.attrs.insert(Attrs::INVERSE),
                8 => pen.attrs.insert(Attrs::HIDDEN),
                9 => pen.attrs.insert(Attrs::STRIKE),
                21 => {
                    pen.attrs.remove(Attrs::UNDERLINE);
                    pen.attrs.insert(Attrs::DOUBLE_UNDERLINE);
                }
                22 => {
                    pen.attrs.remove(Attrs::BOLD);
                    pen.attrs.remove(Attrs::DIM);
                }
                23 => pen.attrs.remove(Attrs::ITALIC),
                24 => {
                    pen.attrs.remove(Attrs::UNDERLINE);
                    pen.attrs.remove(Attrs::DOUBLE_UNDERLINE);
                }
                25 => pen.attrs.remove(Attrs::BLINK),
                27 => pen.attrs.remove(Attrs::INVERSE),
                28 => pen.attrs.remove(Attrs::HIDDEN),
                29 => pen.attrs.remove(Attrs::STRIKE),
                30..=37 => pen.fg = Color::Indexed((v - 30) as u8),
                39 => pen.fg = Color::Default,
                40..=47 => pen.bg = Color::Indexed((v - 40) as u8),
                49 => pen.bg = Color::Default,
                90..=97 => pen.fg = Color::Indexed((v - 90 + 8) as u8),
                100..=107 => pen.bg = Color::Indexed((v - 100 + 8) as u8),
                38 | 48 | 58 => {
                    let (c, used) = extended_color(p, i);
                    i += used;
                    if let Some(c) = c {
                        match v {
                            38 => pen.fg = c,
                            48 => pen.bg = c,
                            // (the underline's own colour: not drawn)
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// An answer for the host; dropped (counted) when [`MAX_RESPONSES`]
    /// wait already - a flood of queries cannot grow memory (review M3).
    fn reply(&mut self, s: &str) {
        if self.responses.len() + s.len() > MAX_RESPONSES {
            self.responses_dropped += 1;
            return;
        }
        self.responses.extend_from_slice(s.as_bytes());
    }

    /// Answers the terminal let go so far (too many waited).
    pub fn responses_dropped(&self) -> u64 {
        self.responses_dropped
    }
}

/// An extended colour (38/48/58) starting at group `i`: the colour, and
/// how many further groups it used (the `;` form).
fn extended_color(p: &Params, i: usize) -> (Option<Color>, usize) {
    let g = p.group(i);
    if g.len() > 1 {
        // the colon form: 38:5:n, 38:2:r:g:b or 38:2:<colour space>:r:g:b
        let c = match g[1] {
            5 => g.get(2).map(|&n| Color::Indexed(n.min(255) as u8)),
            2 => {
                let rgb = if g.len() >= 6 { &g[3..6] } else { &g[2..] };
                (rgb.len() >= 3).then(|| rgb8(rgb[0], rgb[1], rgb[2]))
            }
            _ => None,
        };
        return (c, 0);
    }
    match p.get(i + 1) {
        5 if p.len() > i + 2 => (Some(Color::Indexed(p.get(i + 2).min(255) as u8)), 2),
        2 if p.len() > i + 4 => (Some(rgb8(p.get(i + 2), p.get(i + 3), p.get(i + 4))), 4),
        // (incomplete: the rest of the sequence is not read as colours)
        _ => (None, p.len()),
    }
}

fn rgb8(r: u16, g: u16, b: u16) -> Color {
    Color::Rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8)
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|c| c.is_multiple_of(8) && c > 0).collect()
}

/// The title as kept: no control characters, at most [`MAX_TITLE`].
fn clean_title(b: &[u8]) -> String {
    String::from_utf8_lossy(b)
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TITLE)
        .collect()
}

impl Perform for Term {
    fn charge(&mut self, n: u64) {
        self.work += n;
    }

    fn print(&mut self, mut c: char) {
        self.work += 1;
        if self.cur.charsets[self.cur.gl] == Charset::Graphics && ('\x5f'..='\x7e').contains(&c) {
            c = GRAPHICS[c as usize - 0x5f];
        }
        let Some(w) = c.width() else {
            return;
        };
        if w == 0 {
            self.combine(c);
            return;
        }
        let w = w.min(2);
        if w == 2 && self.cols < 2 {
            return;
        }
        if self.cur.wrap && self.modes.autowrap {
            self.wrap_line();
        }
        if w == 2 && self.cur.col + 1 >= self.cols {
            if self.modes.autowrap {
                self.wrap_line();
            } else {
                self.cur.col = self.cols - 2;
            }
        }
        let (row, col) = (self.cur.row, self.cur.col);
        let blank = self.blank();
        let pen = self.cur.pen;
        let insert = self.modes.insert;
        let g = self.next_gen();
        let cols = self.cols as u64;
        let r = &mut self.screen_mut()[row];
        // (insert mode moves the row's cells, and the row's marks are
        // looked through: both charged - review H5's audit)
        let cost = r.marks.len() as u64 + if insert { cols } else { 0 };
        if insert {
            r.insert_blanks(col, w, blank);
        }
        r.split_wide(col);
        if w == 2 {
            r.split_wide(col + 1);
        }
        let cell = Cell {
            ch: c,
            fg: pen.fg,
            bg: pen.bg,
            attrs: pen.attrs,
            width: w as u8,
        };
        r.cells[col] = cell;
        if w == 2 {
            r.cells[col + 1] = Cell {
                ch: ' ',
                width: 0,
                ..cell
            };
        }
        r.clear_marks(col, col + w);
        r.generation = g;
        self.cur.col += w;
        if self.cur.col >= self.cols {
            self.cur.col = self.cols - 1;
            self.cur.wrap = true;
        }
        self.last = Some(c);
        self.work += cost;
    }

    fn print_ascii(&mut self, s: &[u8]) {
        if self.modes.insert
            || !self.modes.autowrap
            || self.cur.charsets[self.cur.gl] != Charset::Ascii
        {
            for &b in s {
                self.print(b as char);
            }
            return;
        }
        self.work += s.len() as u64;
        let pen = self.cur.pen;
        let mut s = s;
        while !s.is_empty() {
            if self.cur.wrap {
                self.wrap_line();
            }
            let (row, col) = (self.cur.row, self.cur.col);
            let n = (self.cols - col).min(s.len());
            let g = self.next_gen();
            let r = &mut self.screen_mut()[row];
            let marks = r.marks.len() as u64;
            r.split_wide(col);
            r.split_wide(col + n - 1);
            for (cell, &b) in r.cells[col..col + n].iter_mut().zip(&s[..n]) {
                *cell = Cell {
                    ch: b as char,
                    fg: pen.fg,
                    bg: pen.bg,
                    attrs: pen.attrs,
                    width: 1,
                };
            }
            r.clear_marks(col, col + n);
            r.generation = g;
            self.cur.col += n;
            if self.cur.col >= self.cols {
                self.cur.col = self.cols - 1;
                self.cur.wrap = true;
            }
            self.last = Some(s[n - 1] as char);
            self.work += marks;
            s = &s[n..];
        }
    }

    fn execute(&mut self, b: u8) {
        self.work += 1;
        match b {
            0x07 => self.bell = true,
            0x08 => {
                self.cur.col = self.cur.col.saturating_sub(1);
                self.cur.wrap = false;
            }
            0x09 => self.tab_forward(1),
            0x0a..=0x0c => {
                self.index();
                if self.modes.newline {
                    self.cur.col = 0;
                }
            }
            0x0d => {
                self.cur.col = 0;
                self.cur.wrap = false;
            }
            0x0e => self.cur.gl = 1,
            0x0f => self.cur.gl = 0,
            _ => {}
        }
    }

    fn csi(&mut self, p: &Params, private: u8, inter: &[u8], fin: u8) {
        // (per parameter: SGR and the modes loop over them - review L-4)
        self.work += 1 + p.len() as u64;
        let n = |i: usize| p.or(i, 1) as usize;
        match (private, inter, fin) {
            (0, [], b'@') => {
                let (row, col, blank) = (self.cur.row, self.cur.col, self.blank());
                self.work += self.cols as u64;
                self.screen_mut()[row].insert_blanks(col, n(0), blank);
                self.cur.wrap = false;
                self.touch(row);
            }
            (0, [], b'A') => {
                let lim = if self.cur.row >= self.top {
                    self.top
                } else {
                    0
                };
                self.cur.row = self.cur.row.saturating_sub(n(0)).max(lim);
                self.cur.wrap = false;
            }
            (0, [], b'B') | (0, [], b'e') => {
                let lim = if self.cur.row <= self.bottom {
                    self.bottom
                } else {
                    self.rows - 1
                };
                self.cur.row = self.cur.row.saturating_add(n(0)).min(lim);
                self.cur.wrap = false;
            }
            (0, [], b'C') | (0, [], b'a') => {
                let c = self.cur.col.saturating_add(n(0));
                self.set_col(c);
            }
            (0, [], b'D') => {
                let c = self.cur.col.saturating_sub(n(0));
                self.set_col(c);
            }
            (0, [], b'E') => {
                let lim = if self.cur.row <= self.bottom {
                    self.bottom
                } else {
                    self.rows - 1
                };
                self.cur.row = self.cur.row.saturating_add(n(0)).min(lim);
                self.set_col(0);
            }
            (0, [], b'F') => {
                let lim = if self.cur.row >= self.top {
                    self.top
                } else {
                    0
                };
                self.cur.row = self.cur.row.saturating_sub(n(0)).max(lim);
                self.set_col(0);
            }
            (0, [], b'G') | (0, [], b'`') => self.set_col(n(0) - 1),
            (0, [], b'H') | (0, [], b'f') => self.goto(n(0) - 1, n(1) - 1),
            (0, [], b'I') => self.tab_forward(n(0)),
            (0 | b'?', [], b'J') => {
                let (row, col) = (self.cur.row, self.cur.col);
                match p.get(0) {
                    0 => {
                        self.erase_in_row(col, usize::MAX, true);
                        self.erase_rows(row + 1, self.rows);
                    }
                    1 => {
                        self.erase_rows(0, row);
                        self.erase_in_row(0, col + 1, false);
                    }
                    2 => {
                        self.erase_rows(0, self.rows);
                        self.sel = None;
                    }
                    3 => {
                        self.work += self.scrollback.len() as u64;
                        self.first += self.scrollback.len() as u64;
                        self.scrollback.clear();
                        self.history_cells = 0;
                        self.offset = 0;
                        self.sel = None;
                    }
                    _ => {}
                }
                self.cur.wrap = false;
            }
            (0 | b'?', [], b'K') => {
                let col = self.cur.col;
                match p.get(0) {
                    0 => self.erase_in_row(col, usize::MAX, true),
                    1 => self.erase_in_row(0, col + 1, false),
                    2 => self.erase_in_row(0, usize::MAX, true),
                    _ => {}
                }
                self.cur.wrap = false;
            }
            (0, [], b'L') => self.insert_lines(n(0)),
            (0, [], b'M') => self.delete_lines(n(0)),
            (0, [], b'P') => {
                let (row, col, blank) = (self.cur.row, self.cur.col, self.blank());
                self.work += self.cols as u64;
                self.screen_mut()[row].delete_cells(col, n(0), blank);
                self.cur.wrap = false;
                self.touch(row);
            }
            (0, [], b'S') => self.scroll_up(n(0)),
            (0, [], b'T') if p.len() <= 1 => self.scroll_down(n(0)),
            (0, [], b'X') => {
                let col = self.cur.col;
                self.erase_in_row(col, col.saturating_add(n(0)), false);
                self.cur.wrap = false;
            }
            (0, [], b'Z') => self.tab_back(n(0)),
            // REP: at most one line's worth (as ncurses uses it - within a
            // line): ESC[65535b costs a row, not a screen (review H1)
            (0, [], b'b') => {
                if let Some(c) = self.last {
                    for _ in 0..n(0).min(self.cols) {
                        self.print(c);
                    }
                }
            }
            (0, [], b'c') if p.get(0) == 0 => self.reply("\x1b[?62;22c"),
            // (DA2 as a current xterm: VT420, patch 380 - an old patch level makes
            // vim and tmux fall back to the X10 mouse encoding, review L4)
            (b'>', [], b'c') if p.get(0) == 0 => self.reply("\x1b[>41;380;0c"),
            (0, [], b'd') => {
                let col = self.cur.col;
                self.goto(n(0) - 1, col);
            }
            (0, [], b'g') => match p.get(0) {
                0 => {
                    let c = self.cur.col;
                    self.tabs[c] = false;
                }
                3 => {
                    self.work += self.cols as u64;
                    self.tabs.fill(false)
                }
                _ => {}
            },
            (0, [], b'h' | b'l') => {
                let on = fin == b'h';
                for i in 0..p.len() {
                    match p.get(i) {
                        4 => self.modes.insert = on,
                        20 => self.modes.newline = on,
                        _ => {}
                    }
                }
            }
            (b'?', [], b'h' | b'l') => {
                let on = fin == b'h';
                for i in 0..p.len() {
                    self.private_mode(p.get(i), on);
                }
            }
            (0, [], b'm') => self.sgr(p),
            (0, [], b'n') => match p.get(0) {
                5 => self.reply("\x1b[0n"),
                6 => {
                    let row = if self.modes.origin {
                        self.cur.row.saturating_sub(self.top)
                    } else {
                        self.cur.row
                    };
                    let s = format!("\x1b[{};{}R", row + 1, self.cur.col.min(self.cols - 1) + 1);
                    self.reply(&s);
                }
                _ => {}
            },
            (0, [], b'r') => {
                let top = p.or(0, 1) as usize - 1;
                let bottom = (p.or(1, self.rows as u16) as usize).min(self.rows) - 1;
                if top < bottom {
                    self.top = top;
                    self.bottom = bottom;
                    self.goto(0, 0);
                }
            }
            (0, [], b's') if p.is_empty() => self.save_cursor(),
            (0, [], b'u') if p.is_empty() => self.restore_cursor(),
            (0, [b' '], b'q') => {
                let v = p.get(0);
                let m = &mut self.modes;
                m.cursor_style_set = (1..=6).contains(&v);
                m.cursor_style = match v {
                    3 | 4 => CursorStyle::Underline,
                    5 | 6 => CursorStyle::Bar,
                    _ => CursorStyle::Block,
                };
                m.cursor_blink = matches!(v, 1 | 3 | 5);
            }
            (b'?', [b'$'], b'p') => {
                let m = p.get(0);
                let s = format!("\x1b[?{m};{}$y", self.private_mode_state(m));
                self.reply(&s);
            }
            (0, [b'$'], b'p') => {
                let m = p.get(0);
                let state = match m {
                    4 => 2 - u8::from(self.modes.insert),
                    20 => 2 - u8::from(self.modes.newline),
                    _ => 0,
                };
                let s = format!("\x1b[{m};{state}$y");
                self.reply(&s);
            }
            (0, [b'!'], b'p') => self.soft_reset(),
            // (window operations, title reports: never done, never answered)
            _ => {}
        }
    }

    fn esc(&mut self, inter: &[u8], fin: u8) {
        self.work += 1;
        match (inter, fin) {
            ([], b'7') => self.save_cursor(),
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => self.index(),
            ([], b'E') => {
                self.index();
                self.cur.col = 0;
            }
            ([], b'M') => self.reverse_index(),
            ([], b'H') => {
                let c = self.cur.col;
                self.tabs[c] = true;
            }
            ([], b'c') => self.reset(),
            ([], b'=') => self.modes.app_keypad = true,
            ([], b'>') => self.modes.app_keypad = false,
            ([b'(' | b')'], set) => {
                let i = usize::from(inter[0] == b')');
                self.cur.charsets[i] = if set == b'0' {
                    Charset::Graphics
                } else {
                    Charset::Ascii
                };
            }
            ([b'#'], b'8') => {
                self.work += (self.rows * self.cols) as u64;
                self.top = 0;
                self.bottom = self.rows - 1;
                for i in 0..self.rows {
                    let g = self.next_gen();
                    let r = &mut self.screen_mut()[i];
                    r.fill(
                        0,
                        usize::MAX,
                        Cell {
                            ch: 'E',
                            ..Cell::default()
                        },
                    );
                    r.wrapped = false;
                    r.generation = g;
                }
                self.goto(0, 0);
            }
            _ => {}
        }
    }

    fn osc(&mut self, data: &[u8]) {
        self.work += data.len() as u64 + 1;
        let (ps, rest) = match data.iter().position(|&b| b == b';') {
            Some(i) => (&data[..i], &data[i + 1..]),
            None => (data, &b""[..]),
        };
        // (0 and 2: the title. Everything else - colours, OSC 52's
        // clipboard - is never done and never answered)
        if ps == b"0" || ps == b"2" {
            self.title = clean_title(rest);
        }
    }
}
