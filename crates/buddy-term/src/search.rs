//! Search in the scrollback and the screen: plain text, with or without
//! case, over soft-wrapped lines joined.

use crate::selection::Point;
use crate::term::Term;

/// A match: its first and last cell (inclusive).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: Point,
    pub end: Point,
}

/// The longest query looked for, in characters (a longer one is cut).
pub const MAX_QUERY: usize = 256;

/// A character as compared without case (one character always).
fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// A query ready to look for: its characters (folded without case) and
/// its KMP failure table - one pass over a row, whatever the query.
#[derive(Clone, Debug)]
pub struct Query {
    q: Vec<char>,
    fail: Vec<usize>,
    cs: bool,
}

impl Query {
    pub fn new(query: &str, case_sensitive: bool) -> Query {
        let q: Vec<char> = query
            .chars()
            .take(MAX_QUERY)
            .map(|c| if case_sensitive { c } else { fold(c) })
            .collect();
        let mut fail = vec![0usize; q.len()];
        let mut k = 0;
        for i in 1..q.len() {
            while k > 0 && q[i] != q[k] {
                k = fail[k - 1];
            }
            if q[i] == q[k] {
                k += 1;
            }
            fail[i] = k;
        }
        Query {
            q,
            fail,
            cs: case_sensitive,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }

    pub fn len(&self) -> usize {
        self.q.len()
    }
}

/// What a step of a search found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Found(Match),
    /// No match anywhere (the search is over).
    NotFound,
    /// Not done yet: step again.
    More,
}

/// A search going on over several steps (the GUI does a few rows a
/// frame): where it is, and what it looks for.
#[derive(Clone, Debug)]
pub struct Searcher {
    query: Query,
    from: Option<Point>,
    backwards: bool,
    /// The next line to look at.
    line: u64,
    /// 0: from `from` towards the end (or the start); 1: round from the
    /// other end back to `from`.
    phase: u8,
    /// The line where the round ends (where it began).
    stop: u64,
    done: bool,
}

impl Searcher {
    pub fn is_done(&self) -> bool {
        self.done
    }
}

impl Term {
    /// The id of the last line (the screen's bottom row).
    fn last_line(&self) -> u64 {
        self.screen_top() + self.rows as u64 - 1
    }

    /// Row `id`'s characters with their cells, and (where the row goes on
    /// in the next) up to `more` characters after it, following soft
    /// wraps: a match may begin in this row and end in a later one. Never
    /// more than one row and `more` cells: a line that is never broken
    /// (base64, minified code) costs no more than any other.
    fn window(&self, id: u64, more: usize, cs: bool) -> Vec<(char, Point)> {
        let mut out = Vec::new();
        let Some(row) = self.line(id) else {
            return out;
        };
        let push = |out: &mut Vec<(char, Point)>, line: u64, col: usize, ch: char| {
            out.push((
                if cs { ch } else { fold(ch) },
                Point {
                    line,
                    col: col.min(u16::MAX as usize) as u16,
                },
            ));
        };
        for (col, c) in row.cells().iter().enumerate() {
            if c.width != 0 {
                push(&mut out, id, col, c.ch);
            }
        }
        if row.wrapped() && more > 0 {
            // (a trimmed row going on in the next: its missing cells are
            // blanks of the line)
            for col in row.cells().len()..self.cols {
                push(&mut out, id, col, ' ');
            }
        }
        // (a soft-wrapped row: its blanks at the end are part of the line)
        let mut extra = 0;
        let mut next = id;
        let mut wrapped = row.wrapped();
        while wrapped && extra < more {
            next += 1;
            let Some(r) = self.line(next) else {
                break;
            };
            for (col, c) in r.cells().iter().enumerate() {
                if extra >= more {
                    break;
                }
                if c.width != 0 {
                    push(&mut out, next, col, c.ch);
                    extra += 1;
                }
            }
            if r.cells().len() < self.cols && extra < more && r.wrapped() {
                // (a trimmed row: its missing cells are blanks)
                for col in r.cells().len()..self.cols {
                    if extra >= more {
                        break;
                    }
                    push(&mut out, next, col, ' ');
                    extra += 1;
                }
            }
            wrapped = r.wrapped();
        }
        out
    }

    /// The matches that begin in row `id` (KMP over the row's window).
    fn row_matches(&self, id: u64, q: &Query) -> Vec<Match> {
        let n = q.q.len();
        if n == 0 {
            return Vec::new();
        }
        let w = self.window(id, n - 1, q.cs);
        let mut out = Vec::new();
        let mut k = 0;
        for (i, (c, _)) in w.iter().enumerate() {
            while k > 0 && *c != q.q[k] {
                k = q.fail[k - 1];
            }
            if *c == q.q[k] {
                k += 1;
            }
            if k == n {
                let s = w[i + 1 - n].1;
                if s.line == id {
                    out.push(Match {
                        start: s,
                        end: w[i].1,
                    });
                }
                k = q.fail[k - 1];
            }
        }
        out
    }

    /// A search, to be run in steps ([`Term::search_step`]): the next
    /// match after `from` (before it when `backwards`; from the start or
    /// the end when None), going round once.
    pub fn searcher(
        &self,
        query: &str,
        case_sensitive: bool,
        from: Option<Point>,
        backwards: bool,
    ) -> Searcher {
        let query = Query::new(query, case_sensitive);
        let (first, last) = (self.first, self.last_line());
        let at = from.map(|p| p.line.clamp(first, last));
        let line = match (at, backwards) {
            (Some(a), _) => a,
            (None, false) => first,
            (None, true) => last,
        };
        Searcher {
            done: query.is_empty(),
            query,
            from,
            backwards,
            line,
            phase: 0,
            stop: line,
        }
    }

    /// Looks at up to `max_rows` rows; what it found, or More.
    pub fn search_step(&self, s: &mut Searcher, max_rows: usize) -> Step {
        if s.done {
            return Step::NotFound;
        }
        let (first, last) = (self.first, self.last_line());
        for _ in 0..max_rows.max(1) {
            // (lines trimmed since the last step: from the oldest kept)
            if s.line < first {
                if s.backwards && s.phase == 0 {
                    s.phase = 1;
                    s.line = last;
                    continue;
                }
                s.line = first;
            }
            let ms = self.row_matches(s.line, &s.query);
            let hit = match (s.backwards, s.phase) {
                (false, 0) => ms.into_iter().find(|m| s.from.is_none_or(|f| m.start > f)),
                (true, 0) => ms
                    .into_iter()
                    .rev()
                    .find(|m| s.from.is_none_or(|f| m.start < f)),
                (false, _) => ms.into_iter().next(),
                (true, _) => ms.into_iter().next_back(),
            };
            if let Some(m) = hit {
                s.done = true;
                return Step::Found(m);
            }
            // the next row, or the round, or the end
            match (s.backwards, s.phase) {
                (false, 0) if s.line < last => s.line += 1,
                (false, 0) => {
                    s.phase = 1;
                    s.line = first;
                }
                (false, _) if s.line < s.stop.min(last) => s.line += 1,
                (true, 0) if s.line > first => s.line -= 1,
                (true, 0) => {
                    s.phase = 1;
                    s.line = last;
                }
                (true, _) if s.line > s.stop.max(first) => s.line -= 1,
                _ => {
                    s.done = true;
                    return Step::NotFound;
                }
            }
        }
        Step::More
    }

    /// The whole search at once (the tests; the GUI steps it).
    pub fn search(
        &self,
        query: &str,
        case_sensitive: bool,
        from: Option<Point>,
        backwards: bool,
    ) -> Option<Match> {
        let mut s = self.searcher(query, case_sensitive, from, backwards);
        loop {
            match self.search_step(&mut s, 4096) {
                Step::Found(m) => return Some(m),
                Step::NotFound => return None,
                Step::More => {}
            }
        }
    }

    /// The matches touching lines `lines` (the rows shown): only those
    /// rows are looked at, and the few before them a match could begin in.
    pub fn matches_in(
        &self,
        query: &str,
        case_sensitive: bool,
        lines: std::ops::Range<u64>,
    ) -> Vec<Match> {
        let q = Query::new(query, case_sensitive);
        let last = self.last_line();
        if q.is_empty() || lines.start >= lines.end || lines.start > last {
            return Vec::new();
        }
        // (a match is at most q.len() cells: it begins at most that many
        // rows before the view)
        let back = (q.len() / self.cols.max(1)) as u64 + 1;
        let mut out = Vec::new();
        let from = lines.start.saturating_sub(back).max(self.first);
        for id in from..lines.end.min(last + 1) {
            out.extend(
                self.row_matches(id, &q)
                    .into_iter()
                    .filter(|m| m.end.line >= lines.start && m.start.line < lines.end),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: u64, col: u16) -> Point {
        Point { line, col }
    }

    fn term() -> Term {
        let mut t = Term::new(3, 10, 100);
        t.advance(b"one Foo\r\ntwo\r\nfoo three\r\nfour fOO");
        t
    }

    #[test]
    fn forwards_backwards_and_round() {
        let t = term();
        let m = t.search("foo", false, None, false).unwrap();
        assert_eq!(m.start, p(0, 4));
        assert_eq!(m.end, p(0, 6));
        let m2 = t.search("foo", false, Some(m.start), false).unwrap();
        assert_eq!(m2.start, p(2, 0));
        let m3 = t.search("foo", false, Some(m2.start), false).unwrap();
        assert_eq!(m3.start, p(3, 5));
        // round to the first
        let m4 = t.search("foo", false, Some(m3.start), false).unwrap();
        assert_eq!(m4.start, p(0, 4));
        // backwards
        let b = t.search("foo", false, None, true).unwrap();
        assert_eq!(b.start, p(3, 5));
        let b2 = t.search("foo", false, Some(b.start), true).unwrap();
        assert_eq!(b2.start, p(2, 0));
        let b3 = t.search("foo", false, Some(p(0, 4)), true).unwrap();
        assert_eq!(b3.start, p(3, 5));
    }

    #[test]
    fn case_sensitive() {
        let t = term();
        assert_eq!(t.search("Foo", true, None, false).unwrap().start, p(0, 4));
        assert_eq!(
            t.search("Foo", true, Some(p(0, 4)), false).unwrap().start,
            p(0, 4)
        );
        assert!(t.search("FOO", true, None, false).is_none());
        assert!(t.search("", false, None, false).is_none());
    }

    #[test]
    fn across_a_soft_wrap() {
        let mut t = Term::new(3, 5, 0);
        t.advance(b"xxxabcdefg");
        let m = t.search("bcd", false, None, false).unwrap();
        assert_eq!(m.start, p(0, 4));
        assert_eq!(m.end, p(1, 1));
        assert_eq!(t.matches_in("bcd", false, 1..2).len(), 1);
        assert_eq!(t.matches_in("bcd", false, 2..3).len(), 0);
        assert_eq!(t.search("bcd", false, None, true).unwrap().start, p(0, 4));
    }

    #[test]
    fn matches_in_the_view() {
        let t = term();
        let all = t.matches_in("foo", false, t.first_line()..t.screen_top() + 3);
        assert_eq!(all.len(), 3);
        let some = t.matches_in("foo", false, 2..3);
        assert_eq!(some.len(), 1);
    }
}
