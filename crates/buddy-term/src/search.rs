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

/// The longest query looked for, in characters.
const MAX_QUERY: usize = 1024;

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

impl Term {
    /// The id of the last line (the screen's bottom row).
    fn last_line(&self) -> u64 {
        self.screen_top() + self.rows as u64 - 1
    }

    /// The soft-wrapped line beginning at `start`: its characters with
    /// their cells, and the id of the next line.
    fn logical(&self, start: u64, cs: bool) -> (Vec<(char, Point)>, u64) {
        let mut out = Vec::new();
        let mut id = start;
        while let Some(row) = self.line(id) {
            for (col, c) in row.cells().iter().enumerate() {
                if c.width != 0 {
                    let ch = if cs { c.ch } else { fold(c.ch) };
                    out.push((
                        ch,
                        Point {
                            line: id,
                            col: col.min(u16::MAX as usize) as u16,
                        },
                    ));
                }
            }
            id += 1;
            if !row.wrapped() {
                break;
            }
        }
        (out, id)
    }

    fn query(query: &str, cs: bool) -> Vec<char> {
        query
            .chars()
            .take(MAX_QUERY)
            .map(|c| if cs { c } else { fold(c) })
            .collect()
    }

    /// The matches in one soft-wrapped line.
    fn find(cells: &[(char, Point)], q: &[char]) -> Vec<Match> {
        if q.is_empty() || cells.len() < q.len() {
            return Vec::new();
        }
        (0..=cells.len() - q.len())
            .filter(|&i| {
                cells[i..i + q.len()]
                    .iter()
                    .map(|c| c.0)
                    .eq(q.iter().copied())
            })
            .map(|i| Match {
                start: cells[i].1,
                end: cells[i + q.len() - 1].1,
            })
            .collect()
    }

    /// The next match after `from` (before it when `backwards`; from the
    /// start or the end when None), going round once.
    pub fn search(
        &self,
        query: &str,
        case_sensitive: bool,
        from: Option<Point>,
        backwards: bool,
    ) -> Option<Match> {
        let q = Self::query(query, case_sensitive);
        if q.is_empty() {
            return None;
        }
        let (first, last) = (self.first, self.last_line());
        let at = from.map(|p| self.logical_start(p.line.clamp(first, last)));
        if !backwards {
            let start = at.unwrap_or(first);
            let mut id = start;
            while id <= last {
                let (cells, next) = self.logical(id, case_sensitive);
                if let Some(m) = Self::find(&cells, &q)
                    .into_iter()
                    .find(|m| from.is_none_or(|f| m.start > f))
                {
                    return Some(m);
                }
                id = next;
            }
            // round: from the top to where it began
            let mut id = first;
            while id <= start.min(last) {
                let (cells, next) = self.logical(id, case_sensitive);
                if let Some(m) = Self::find(&cells, &q).into_iter().next() {
                    return Some(m);
                }
                id = next;
            }
            return None;
        }
        let start = at.unwrap_or_else(|| self.logical_start(last));
        let mut id = start;
        loop {
            let (cells, _) = self.logical(id, case_sensitive);
            if let Some(m) = Self::find(&cells, &q)
                .into_iter()
                .rev()
                .find(|m| from.is_none_or(|f| m.start < f))
            {
                return Some(m);
            }
            if id <= first {
                break;
            }
            id = self.logical_start(id - 1);
        }
        // round: from the bottom back to where it began
        let mut id = self.logical_start(last);
        loop {
            let (cells, _) = self.logical(id, case_sensitive);
            if let Some(m) = Self::find(&cells, &q).pop() {
                return Some(m);
            }
            if id <= start || id <= first {
                return None;
            }
            id = self.logical_start(id - 1);
        }
    }

    /// The matches touching lines `lines` (the rows shown).
    pub fn matches_in(
        &self,
        query: &str,
        case_sensitive: bool,
        lines: std::ops::Range<u64>,
    ) -> Vec<Match> {
        let q = Self::query(query, case_sensitive);
        let last = self.last_line();
        if q.is_empty() || lines.start >= lines.end || lines.start > last {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut id = self.logical_start(lines.start.max(self.first));
        while id < lines.end && id <= last {
            let (cells, next) = self.logical(id, case_sensitive);
            out.extend(
                Self::find(&cells, &q)
                    .into_iter()
                    .filter(|m| m.end.line >= lines.start && m.start.line < lines.end),
            );
            id = next;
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
