//! A read-only SQLite file reader, by hand (the file format's table
//! B-trees, record format and write-ahead log), for a copy of a phone's
//! database - Google Messages' `bugle_db` and its `bugle_db-wal`.
//!
//! The files are untrusted: a phone that is not ours any more could have
//! made them. So every page is checked before it is used, every index is
//! read with `get`, a page is read at most once per scan (a cycle of
//! pages, or of overflow pages, ends there), the tree's depth and every
//! value kept are bounded, and a damaged page or cell is skipped and
//! counted, never a panic. Pages are read from the files when needed:
//! the database can be hundreds of megabytes. Nothing is ever written,
//! and no value is ever logged.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::{BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

/// The most bytes of one text value kept, the rest cut off: a message
/// is far shorter, a crafted value could be a gigabyte.
const TEXT_MAX: usize = 1 << 20;
/// The most text bytes kept of one row, later texts cut to what is
/// left: [`MAX_COLUMNS`] texts of [`TEXT_MAX`] would be 2 GiB.
const ROW_TEXT_MAX: usize = 16 << 20;
/// The deepest a table's tree may go: a real one has a handful of
/// levels; a page deeper than this is skipped.
const MAX_DEPTH: u32 = 64;
/// The most columns of a table, and values of a record, read (SQLite's
/// own default limit): more are dropped.
const MAX_COLUMNS: usize = 2000;
/// The most bytes of a record's header read: its length and
/// [`MAX_COLUMNS`] serial types, 9 bytes each at most.
const HEADER_MAX: u64 = 9 * (MAX_COLUMNS as u64 + 1);
/// The largest payload of a cell: SQLite's hard limit for a row; a
/// larger one is damage.
const PAYLOAD_MAX: u64 = i32::MAX as u64;
/// The most WAL frames read (4 GiB of 4 KiB pages): a longer log is used
/// up to its last commit within them.
const WAL_FRAMES_MAX: u64 = 1 << 20;
/// The most tables kept from the schema.
const MAX_TABLES: usize = 10_000;

/// A value of a record.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    /// a blob's length only (its bytes are never kept)
    Blob(usize),
}

impl Value {
    /// The integer, if this is one.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// The text, if this is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }
}

/// Why a database (or a table of it) cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn err<T>(why: &str) -> Result<T, Error> {
    Err(Error(why.to_string()))
}

/// Where pages come from: a file, or bytes in memory (the tests).
trait Source: Read + Seek + Send {}
impl<T: Read + Seek + Send> Source for T {}

/// The text encoding of the database (its header, offset 56).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Enc {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// A table of the schema.
struct Table {
    name: String,
    /// Its B-tree's root page; 0 for a virtual table.
    root: u32,
    without_rowid: bool,
    columns: Vec<Column>,
}

/// A column of a CREATE TABLE statement.
#[derive(Debug, PartialEq)]
struct Column {
    name: String,
    /// `INTEGER PRIMARY KEY`: the rowid (stored as NULL).
    rowid: bool,
    /// Its value is in the record (not a virtual generated column).
    stored: bool,
    /// Declared as exactly `INTEGER`.
    integer: bool,
    /// REAL affinity: an integer stored is a real (SQLite stores a real
    /// without a fraction as an integer, and reads it back so).
    real: bool,
}

/// A database file and its write-ahead log, opened read-only.
pub struct Db {
    pager: Pager,
    tables: Vec<Table>,
}

/// The pages: from the log's committed frames, else from the file.
struct Pager {
    db: Box<dyn Source>,
    db_len: u64,
    wal: Option<Box<dyn Source>>,
    /// A page's latest committed frame: the offset of its data in the log.
    index: HashMap<u32, u64>,
    page_size: usize,
    /// The page size less the bytes reserved at each page's end.
    usable: usize,
    pages: u32,
    enc: Enc,
    skipped: usize,
    /// Reads done (the tests bound the work with it).
    reads: usize,
}

/// A cell's payload, read in order: its part on the page, then its
/// overflow pages (each read when reached, a skipped one only for its
/// pointer to the next).
struct Payload<'a> {
    local: &'a [u8],
    local_at: usize,
    total: u64,
    pos: u64,
    over: Vec<u8>,
    over_at: usize,
    next: u32,
}

/// The committed state of a write-ahead log.
struct Wal {
    index: HashMap<u32, u64>,
    /// The database's size in pages at the last commit.
    pages: u32,
    page_size: usize,
}

/// What the database header says.
struct Header {
    page_size: usize,
    usable: usize,
    enc: Enc,
    /// The size in pages, when the header's own count is valid.
    pages: Option<u32>,
}

impl Db {
    /// Opens the database file `db` (and its write-ahead log `wal`, if
    /// given and present): committed WAL frames override the file's pages
    /// (latest committed frame per page wins; frames after the last valid
    /// commit frame, frames with a wrong salt or checksum - and everything
    /// after the first bad frame - are ignored, exactly as SQLite's
    /// recovery does). The page count is the last commit frame's "db size"
    /// when the WAL has a valid commit, else the header's / file size.
    pub fn open(db: &Path, wal: Option<&Path>) -> Result<Db, Error> {
        let f = File::open(db).map_err(|e| Error(format!("cannot open the database: {e}")))?;
        let len = f
            .metadata()
            .map_err(|e| Error(format!("cannot read the database: {e}")))?
            .len();
        let wal = match wal.map(File::open) {
            None => None,
            Some(Err(e)) if e.kind() == ErrorKind::NotFound => None,
            Some(Err(e)) => return Err(Error(format!("cannot open the write-ahead log: {e}"))),
            Some(Ok(w)) => {
                let l = w
                    .metadata()
                    .map_err(|e| Error(format!("cannot read the write-ahead log: {e}")))?
                    .len();
                Some((Box::new(w) as Box<dyn Source>, l))
            }
        };
        Db::from_sources(Box::new(f), len, wal)
    }

    fn from_sources(
        mut db: Box<dyn Source>,
        db_len: u64,
        wal: Option<(Box<dyn Source>, u64)>,
    ) -> Result<Db, Error> {
        let mut wal = wal.and_then(|(mut w, len)| read_wal(&mut *w, len).map(|l| (w, l)));
        let mut h = [0u8; 100];
        // the header from the log's page 1 when it has one; a log whose
        // page size is not the database's is not this database's
        let mut header = None;
        if let Some((w, l)) = wal.as_mut() {
            let read = match l.index.get(&1) {
                Some(&at) => read_at(&mut **w, at, &mut h),
                None => read_at(&mut *db, 0, &mut h),
            };
            header = read
                .and_then(|()| Header::parse(&h).ok())
                .filter(|x| x.page_size == l.page_size);
            if header.is_none() {
                wal = None;
            }
        }
        let header = match header {
            Some(x) => x,
            None => {
                if read_at(&mut *db, 0, &mut h).is_none() {
                    return err("not an SQLite database (too short)");
                }
                Header::parse(&h)?
            }
        };
        let (wal, index, pages) = match wal {
            Some((w, l)) => (Some(w), l.index, l.pages),
            None => {
                let in_file = (db_len / header.page_size as u64).min(u32::MAX as u64) as u32;
                (None, HashMap::new(), header.pages.unwrap_or(in_file))
            }
        };
        let pager = Pager {
            db,
            db_len,
            wal,
            index,
            page_size: header.page_size,
            usable: header.usable,
            pages,
            enc: header.enc,
            skipped: 0,
            reads: 0,
        };
        let mut d = Db {
            pager,
            tables: Vec::new(),
        };
        // the schema (sqlite_schema, page 1): type, name, tbl_name,
        // rootpage, sql - a table's statement parsed as it is read
        let tables = &mut d.tables;
        d.pager.walk(1, 5, &mut |_, v| {
            if v.first().and_then(Value::as_str) != Some("table") {
                return true;
            }
            let name = v.get(1).and_then(Value::as_str).unwrap_or("");
            let root = v.get(3).and_then(Value::as_i64).unwrap_or(0);
            let sql = v.get(4).and_then(Value::as_str).unwrap_or("");
            let internal = name
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("sqlite_"));
            if !internal && !tables.iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
                let (columns, without_rowid) = parse_create(sql);
                tables.push(Table {
                    name: name.to_string(),
                    root: u32::try_from(root).unwrap_or(0),
                    without_rowid,
                    columns,
                });
            }
            tables.len() < MAX_TABLES
        })?;
        Ok(d)
    }

    /// The tables (not indexes, not views, not sqlite_* internal ones),
    /// from sqlite_schema - those with a B-tree: a virtual table has none.
    pub fn tables(&self) -> Vec<String> {
        self.tables
            .iter()
            .filter(|t| t.root != 0)
            .map(|t| t.name.clone())
            .collect()
    }

    /// A table's column names in order (from its CREATE TABLE sql, which
    /// ALTER TABLE ADD COLUMN keeps up to date), None when there is no
    /// such table.
    pub fn columns(&self, table: &str) -> Option<Vec<String>> {
        let t = self.table(table)?;
        Some(t.columns.iter().map(|c| c.name.clone()).collect())
    }

    fn table(&self, name: &str) -> Option<&Table> {
        self.tables
            .iter()
            .find(|t| t.root != 0 && t.name.eq_ignore_ascii_case(name))
    }

    /// Every row of a rowid table in rowid order: f(rowid, values) with
    /// values aligned to columns(table) - the INTEGER PRIMARY KEY column
    /// gets the rowid, missing trailing values (rows written before an
    /// ALTER TABLE ADD COLUMN) are Value::Null, extra values are dropped.
    /// f returns false to stop. Errors for no such table / WITHOUT ROWID /
    /// a broken tree beyond repair (its root page); a damaged single page
    /// or cell is skipped (count it in skipped()).
    pub fn scan(
        &mut self,
        table: &str,
        f: &mut dyn FnMut(i64, &[Value]) -> bool,
    ) -> Result<(), Error> {
        let Db { pager, tables } = self;
        let Some(t) = tables
            .iter()
            .find(|t| t.root != 0 && t.name.eq_ignore_ascii_case(table))
        else {
            return err("no such table");
        };
        if t.without_rowid {
            return err("a WITHOUT ROWID table");
        }
        let cols = &t.columns;
        let want = cols.iter().filter(|c| c.stored).count();
        let mut row = Vec::with_capacity(cols.len());
        pager.walk(t.root, want, &mut |rowid, vals| {
            row.clear();
            let mut s = 0;
            for c in cols {
                let mut v = Value::Null;
                if c.stored {
                    if let Some(x) = vals.get_mut(s) {
                        v = std::mem::replace(x, Value::Null);
                    }
                    s += 1;
                }
                if c.rowid {
                    v = Value::Int(rowid);
                } else if c.real
                    && let Value::Int(i) = v
                {
                    v = Value::Real(i as f64);
                }
                row.push(v);
            }
            f(rowid, &row)
        })
    }

    /// How many pages the write-ahead log's committed frames override (0
    /// without one).
    pub fn wal_pages(&self) -> usize {
        self.pager.index.len()
    }

    /// How many damaged pages and cells were skipped so far.
    pub fn skipped(&self) -> usize {
        self.pager.skipped
    }
}

impl Header {
    fn parse(h: &[u8; 100]) -> Result<Header, Error> {
        if h.get(..16) != Some(b"SQLite format 3\0".as_slice()) {
            return err("not an SQLite database");
        }
        let page_size = match be16(h, 16) {
            Some(1) => 65536,
            Some(n) => n,
            None => 0,
        };
        if !(512..=65536).contains(&page_size) || !page_size.is_power_of_two() {
            return err("not an SQLite page size");
        }
        // (SQLite's own minimum of usable bytes a page: the cell size
        // arithmetic below relies on it)
        let reserved = h.get(20).copied().unwrap_or(0) as usize;
        let usable = page_size - reserved;
        if usable < 480 {
            return err("too many reserved bytes a page");
        }
        let enc = match be32(h, 56) {
            Some(0 | 1) => Enc::Utf8,
            Some(2) => Enc::Utf16Le,
            Some(3) => Enc::Utf16Be,
            _ => return err("an unknown text encoding"),
        };
        // (the header's page count holds when the change counter matches
        // the "version valid for" number)
        let pages = be32(h, 28).filter(|&n| n != 0 && h.get(24..28) == h.get(92..96));
        Ok(Header {
            page_size,
            usable,
            enc,
            pages,
        })
    }
}

/// The committed frames of a write-ahead log (`len` bytes long), as
/// SQLite's recovery finds them: the header's checksum and every frame's
/// salt and running checksum checked, reading stops at the first bad
/// frame, only frames up to the last commit frame count. None when no
/// transaction is committed in it.
fn read_wal(w: &mut dyn Source, len: u64) -> Option<Wal> {
    let mut h = [0u8; 32];
    read_at(w, 0, &mut h)?;
    let magic = be32(&h, 0)?;
    if magic & !1 != 0x377f_0682 || be32(&h, 4)? != 3_007_000 {
        return None;
    }
    // (the magic's last bit: checksums of big-endian words)
    let big = magic & 1 == 1;
    let page_size = be32(&h, 8)? as usize;
    if !(512..=65536).contains(&page_size) || !page_size.is_power_of_two() {
        return None;
    }
    let mut sum = checksum(big, h.get(..24)?, (0, 0));
    if sum != (be32(&h, 24)?, be32(&h, 28)?) {
        return None;
    }
    let salt = h.get(16..24)?;
    let frame = 24 + page_size;
    let mut r = BufReader::with_capacity(1 << 16, w);
    let mut buf = vec![0u8; frame];
    let (mut index, mut pending, mut pages) = (HashMap::new(), Vec::new(), 0u32);
    let mut at = 32u64;
    for _ in 0..WAL_FRAMES_MAX {
        if at.checked_add(frame as u64)? > len || r.read_exact(&mut buf).is_err() {
            break;
        }
        let page = be32(&buf, 0)?;
        let commit = be32(&buf, 4)?;
        if page == 0 || buf.get(8..16)? != salt {
            break;
        }
        sum = checksum(big, buf.get(..8)?, sum);
        sum = checksum(big, buf.get(24..)?, sum);
        if sum != (be32(&buf, 16)?, be32(&buf, 20)?) {
            break;
        }
        pending.push((page, at + 24));
        if commit != 0 {
            index.extend(pending.drain(..));
            pages = commit;
        }
        at += frame as u64;
    }
    // (a commit that made the database smaller: the pages past its end
    // are gone)
    index.retain(|&p, _| p <= pages);
    (pages > 0).then_some(Wal {
        index,
        pages,
        page_size,
    })
}

/// The WAL checksum of `b` (a multiple of 8 bytes), going on from `s`.
fn checksum(big: bool, b: &[u8], (mut s0, mut s1): (u32, u32)) -> (u32, u32) {
    let word = |w: [u8; 4]| {
        if big {
            u32::from_be_bytes(w)
        } else {
            u32::from_le_bytes(w)
        }
    };
    for &[a, b, c, d, e, f, g, h] in b.as_chunks::<8>().0 {
        s0 = s0.wrapping_add(word([a, b, c, d])).wrapping_add(s1);
        s1 = s1.wrapping_add(word([e, f, g, h])).wrapping_add(s0);
    }
    (s0, s1)
}

fn read_at(s: &mut dyn Source, at: u64, buf: &mut [u8]) -> Option<()> {
    s.seek(SeekFrom::Start(at)).ok()?;
    s.read_exact(buf).ok()
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    let x = b.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes(x.try_into().ok()?) as usize)
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    let x = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(x.try_into().ok()?))
}

/// An SQLite varint at `at`: its value and its length (1 to 9 bytes).
fn varint(b: &[u8], at: usize) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for i in 0..9 {
        let c = *b.get(at.checked_add(i)?)?;
        if i == 8 {
            return Some(((v << 8) | c as u64, 9));
        }
        v = (v << 7) | (c & 0x7f) as u64;
        if c & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

/// How many bytes of a payload of `total` bytes stay on a table leaf
/// page whose usable size is `u` (at least 480): the file format's rule.
fn local_size(total: u64, u: usize) -> usize {
    let u = u as u64;
    let x = u - 35;
    if total <= x {
        return total as usize;
    }
    let m = (u - 12) * 32 / 255 - 23;
    let k = m + (total - m) % (u - 4);
    (if k <= x { k } else { m }) as usize
}

/// A table B-tree page's layout: interior or leaf, its number of cells,
/// where its cell pointers start, where its header starts (100 on page
/// 1). None when it is no table B-tree page or its pointers do not fit.
fn node(p: &[u8], n: u32) -> Option<(bool, usize, usize, usize)> {
    let h = if n == 1 { 100 } else { 0 };
    let (interior, head) = match *p.get(h)? {
        0x05 => (true, 12),
        0x0d => (false, 8),
        _ => return None,
    };
    let cells = be16(p, h + 3)?;
    let ptrs = h + head;
    if ptrs + 2 * cells > p.len() {
        return None;
    }
    Some((interior, cells, ptrs, h))
}

impl Pager {
    /// Bytes of page `n` from `off` on: from its latest committed frame,
    /// else from the file. None for a page outside the database.
    fn read(&mut self, n: u32, off: usize, buf: &mut [u8]) -> Option<()> {
        if n == 0 || n > self.pages || off.checked_add(buf.len())? > self.page_size {
            return None;
        }
        if let Some(&at) = self.index.get(&n) {
            let w = self.wal.as_deref_mut()?;
            self.reads += 1;
            return read_at(w, at.checked_add(off as u64)?, buf);
        }
        let at = (n as u64 - 1) * self.page_size as u64 + off as u64;
        if at.checked_add(buf.len() as u64)? > self.db_len {
            return None;
        }
        self.reads += 1;
        read_at(&mut *self.db, at, buf)
    }

    /// Page `n`'s usable bytes.
    fn page(&mut self, n: u32) -> Option<Vec<u8>> {
        let mut b = vec![0u8; self.page_size];
        self.read(n, 0, &mut b)?;
        b.truncate(self.usable);
        Some(b)
    }

    /// The rows of the table B-tree at `root`, in rowid order: f(rowid,
    /// the record's first `want` values) - false stops. Each page is read
    /// once at most (`seen`, overflow pages too), [`MAX_DEPTH`] levels at
    /// most; a damaged page or cell is skipped and counted, a damaged
    /// root is an error.
    fn walk(
        &mut self,
        root: u32,
        want: usize,
        f: &mut dyn FnMut(i64, &mut [Value]) -> bool,
    ) -> Result<(), Error> {
        let mut seen = HashSet::from([root]);
        let mut stack = vec![(root, 0u32)];
        let mut vals = Vec::new();
        while let Some((n, depth)) = stack.pop() {
            let page = self.page(n);
            let Some((page, (interior, cells, ptrs, h))) =
                page.and_then(|p| node(&p, n).map(|x| (p, x)))
            else {
                if depth == 0 {
                    return err("the table's root page is damaged");
                }
                self.skipped += 1;
                continue;
            };
            if interior {
                if depth >= MAX_DEPTH {
                    self.skipped += 1;
                    continue;
                }
                // (each cell: its left child, then a key; the right-most
                // child is in the header)
                let mut kids = Vec::with_capacity(cells + 1);
                for c in 0..cells {
                    match be16(&page, ptrs + 2 * c).and_then(|at| be32(&page, at)) {
                        Some(k) => kids.push(k),
                        None => self.skipped += 1,
                    }
                }
                kids.extend(be32(&page, h + 8));
                for k in kids.into_iter().rev() {
                    if seen.insert(k) {
                        stack.push((k, depth + 1));
                    } else {
                        self.skipped += 1;
                    }
                }
                continue;
            }
            // (cells do not overlap: all of a page's cells together are
            // no bigger than the page - more is damage, and would make a
            // page of a few bytes cost a page's worth per cell)
            let mut budget = page.len();
            for c in 0..cells {
                let row = be16(&page, ptrs + 2 * c)
                    .and_then(|at| self.cell(&page, at, &mut budget, &mut seen, want, &mut vals));
                match row {
                    Some(rowid) => {
                        if !f(rowid, &mut vals) {
                            return Ok(());
                        }
                    }
                    None => self.skipped += 1,
                }
            }
        }
        Ok(())
    }

    /// The table leaf cell at `at`: its rowid, its record's values in
    /// `vals`. None when it is damaged.
    fn cell(
        &mut self,
        page: &[u8],
        at: usize,
        budget: &mut usize,
        seen: &mut HashSet<u32>,
        want: usize,
        vals: &mut Vec<Value>,
    ) -> Option<i64> {
        let (total, a) = varint(page, at)?;
        let (rowid, b) = varint(page, at + a)?;
        if total > PAYLOAD_MAX {
            return None;
        }
        let start = at + a + b;
        let local = local_size(total, self.usable);
        let end = start.checked_add(local)?;
        let body = page.get(start..end)?;
        let next = if (local as u64) < total {
            be32(page, end)?
        } else {
            0
        };
        *budget = budget.checked_sub(end - at)?;
        let mut p = Payload {
            local: body,
            local_at: 0,
            total,
            pos: 0,
            over: Vec::new(),
            over_at: 0,
            next,
        };
        self.record(&mut p, seen, want, vals)?;
        Some(rowid as i64)
    }

    /// Takes the next `n` bytes of the payload, the first `keep` of them
    /// appended to `out`. None past the payload's end or a broken chain.
    fn take(
        &mut self,
        p: &mut Payload,
        seen: &mut HashSet<u32>,
        mut n: u64,
        keep: usize,
        out: &mut Vec<u8>,
    ) -> Option<()> {
        if p.pos.checked_add(n)? > p.total {
            return None;
        }
        let mut keep = (keep as u64).min(n);
        while n > 0 {
            let in_local = p.local_at < p.local.len();
            let chunk = if in_local {
                p.local.get(p.local_at..)
            } else {
                p.over.get(p.over_at..)
            }
            .unwrap_or(&[]);
            if !chunk.is_empty() {
                let k = (chunk.len() as u64).min(n);
                let kk = keep.min(k);
                out.extend_from_slice(chunk.get(..kk as usize)?);
                if in_local {
                    p.local_at += k as usize;
                } else {
                    p.over_at += k as usize;
                }
                (n, keep, p.pos) = (n - k, keep - kk, p.pos + k);
                continue;
            }
            // the next overflow page: 4 bytes of pointer, then data
            if p.next == 0 || !seen.insert(p.next) {
                return None;
            }
            let cap = (self.usable - 4) as u64;
            if keep == 0 && n >= cap {
                let mut b = [0u8; 4];
                self.read(p.next, 0, &mut b)?;
                p.next = u32::from_be_bytes(b);
                (n, p.pos) = (n - cap, p.pos + cap);
                p.over.clear();
                p.over_at = 0;
            } else {
                let mut b = vec![0u8; self.usable];
                self.read(p.next, 0, &mut b)?;
                p.next = be32(&b, 0)?;
                b.drain(..4);
                b.truncate(cap.min(p.total - p.pos) as usize);
                p.over = b;
                p.over_at = 0;
            }
        }
        Some(())
    }

    /// A record's first `want` values (fewer when it has fewer). None
    /// when it is damaged: a header beyond the payload, serial type 10 or
    /// 11, values beyond the payload, a broken overflow chain.
    fn record(
        &mut self,
        p: &mut Payload,
        seen: &mut HashSet<u32>,
        want: usize,
        vals: &mut Vec<Value>,
    ) -> Option<()> {
        vals.clear();
        // the header's length, a varint read a byte at a time
        let mut hb = Vec::with_capacity(16);
        while hb.len() < 9 && hb.last().is_none_or(|&c| c & 0x80 != 0) {
            self.take(p, seen, 1, 1, &mut hb)?;
        }
        let (hlen, k) = varint(&hb, 0)?;
        if hlen < k as u64 || hlen > p.total {
            return None;
        }
        let kept = hlen.min(HEADER_MAX) as usize;
        self.take(p, seen, hlen - k as u64, kept - k, &mut hb)?;
        let mut types = Vec::new();
        let (mut at, mut body) = (k, 0u64);
        while at < hb.len() && types.len() < MAX_COLUMNS {
            let Some((t, l)) = varint(&hb, at) else {
                // (a varint cut by HEADER_MAX ends the types read)
                if hlen > HEADER_MAX {
                    break;
                }
                return None;
            };
            body = body.checked_add(value_len(t)?)?;
            types.push(t);
            at += l;
        }
        if hlen.checked_add(body)? > p.total {
            return None;
        }
        let mut buf = Vec::new();
        let (mut skip, mut text_left) = (0u64, ROW_TEXT_MAX);
        for &t in types.iter().take(want) {
            let len = value_len(t)?;
            let v = match t {
                0 => Value::Null,
                8 => Value::Int(0),
                9 => Value::Int(1),
                1..=7 => {
                    buf.clear();
                    self.take(p, seen, skip, 0, &mut buf)?;
                    self.take(p, seen, len, len as usize, &mut buf)?;
                    skip = 0;
                    if t == 7 {
                        Value::Real(f64::from_be_bytes(buf.as_slice().try_into().ok()?))
                    } else {
                        let mut v: i64 = if buf.first()? & 0x80 != 0 { -1 } else { 0 };
                        for &c in &buf {
                            v = (v << 8) | c as i64;
                        }
                        Value::Int(v)
                    }
                }
                t if t % 2 == 0 => {
                    skip += len;
                    Value::Blob(len as usize)
                }
                _ => {
                    let mut keep = (len as usize).min(TEXT_MAX).min(text_left);
                    if self.enc != Enc::Utf8 {
                        keep &= !1;
                    }
                    buf.clear();
                    self.take(p, seen, skip, 0, &mut buf)?;
                    self.take(p, seen, keep as u64, keep, &mut buf)?;
                    skip = len - keep as u64;
                    text_left -= keep;
                    Value::Text(text(&mut buf, self.enc, skip > 0))
                }
            };
            vals.push(v);
        }
        Some(())
    }
}

/// The bytes a value of serial type `t` takes; None for 10 and 11
/// (reserved: the record is damaged).
fn value_len(t: u64) -> Option<u64> {
    Some(match t {
        0 | 8 | 9 => 0,
        1..=4 => t,
        5 => 6,
        6 | 7 => 8,
        10 | 11 => return None,
        t => (t - 12) / 2,
    })
}

/// Text bytes in the database's encoding as a string (invalid sequences
/// replaced); `cut`: the value went on, so an incomplete last character
/// is dropped.
fn text(b: &mut Vec<u8>, enc: Enc, cut: bool) -> String {
    match enc {
        Enc::Utf8 => {
            if cut {
                // (back to the last character's first byte: drop it when
                // its sequence is longer than what is left)
                let mut i = b.len();
                while i > 0 && b.len() - i < 4 && b.get(i - 1).is_some_and(|&c| c & 0xc0 == 0x80) {
                    i -= 1;
                }
                if let Some(&lead) = i.checked_sub(1).and_then(|j| b.get(j)) {
                    let need = match lead {
                        0xc0..=0xdf => 2,
                        0xe0..=0xef => 3,
                        0xf0..=0xf7 => 4,
                        _ => 1,
                    };
                    if b.len() - (i - 1) < need {
                        b.truncate(i - 1);
                    }
                }
            }
            String::from_utf8_lossy(b).into_owned()
        }
        Enc::Utf16Le | Enc::Utf16Be => {
            let mut units: Vec<u16> = b
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&w| {
                    if enc == Enc::Utf16Le {
                        u16::from_le_bytes(w)
                    } else {
                        u16::from_be_bytes(w)
                    }
                })
                .collect();
            if cut && units.last().is_some_and(|u| (0xd800..0xdc00).contains(u)) {
                units.pop();
            }
            char::decode_utf16(units)
                .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
    }
}

/// A token of an SQL statement.
#[derive(Debug, PartialEq)]
enum Tok {
    Word(String),
    /// A quoted name: "x", `x`, [x].
    Name(String),
    /// A string literal: 'x'.
    Str(String),
    Open,
    Close,
    Comma,
    Other,
}

/// An SQL statement's tokens (comments dropped).
fn tokens(sql: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut it = sql.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            c if c.is_whitespace() => {}
            '(' => out.push(Tok::Open),
            ')' => out.push(Tok::Close),
            ',' => out.push(Tok::Comma),
            ';' => out.push(Tok::Other),
            '-' if it.peek() == Some(&'-') => {
                for d in it.by_ref() {
                    if d == '\n' {
                        break;
                    }
                }
            }
            '/' if it.peek() == Some(&'*') => {
                it.next();
                let mut prev = ' ';
                for d in it.by_ref() {
                    if prev == '*' && d == '/' {
                        break;
                    }
                    prev = d;
                }
            }
            '\'' | '"' | '`' | '[' => {
                // (a quote doubled inside is the quote; [..] has none)
                let end = if c == '[' { ']' } else { c };
                let mut s = String::new();
                while let Some(d) = it.next() {
                    if d == end {
                        if end != ']' && it.peek() == Some(&end) {
                            it.next();
                            s.push(end);
                            continue;
                        }
                        break;
                    }
                    s.push(d);
                }
                out.push(if c == '\'' { Tok::Str(s) } else { Tok::Name(s) });
            }
            _ => {
                let mut s = String::from(c);
                while let Some(&d) = it.peek() {
                    if d.is_whitespace() || "(),;'\"`[".contains(d) {
                        break;
                    }
                    s.push(d);
                    it.next();
                }
                out.push(Tok::Word(s));
            }
        }
    }
    out
}

fn is_kw(t: &Tok, k: &str) -> bool {
    matches!(t, Tok::Word(w) if w.eq_ignore_ascii_case(k))
}

/// The tokens of `part` outside parentheses.
fn top(part: &[Tok]) -> Vec<&Tok> {
    let mut depth = 0usize;
    let mut out = Vec::new();
    for t in part {
        match t {
            Tok::Open => depth += 1,
            Tok::Close => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(t),
            _ => {}
        }
    }
    out
}

/// A CREATE TABLE statement's columns (at most [`MAX_COLUMNS`]), and
/// whether it is WITHOUT ROWID (then no column is the rowid).
fn parse_create(sql: &str) -> (Vec<Column>, bool) {
    // the words a column's constraints start with (its type is before)
    const CONSTRAINTS: [&str; 11] = [
        "CONSTRAINT",
        "PRIMARY",
        "NOT",
        "NULL",
        "UNIQUE",
        "CHECK",
        "DEFAULT",
        "COLLATE",
        "REFERENCES",
        "GENERATED",
        "AS",
    ];
    let t = tokens(sql);
    let Some(open) = t.iter().position(|x| *x == Tok::Open) else {
        return (Vec::new(), false);
    };
    // the definitions: split at the commas inside the first parentheses
    let mut parts = Vec::new();
    let (mut depth, mut start, mut close) = (0usize, open + 1, None);
    for (i, x) in t.iter().enumerate().skip(open) {
        match x {
            Tok::Open => depth += 1,
            Tok::Close => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            Tok::Comma if depth == 1 => {
                parts.push(t.get(start..i).unwrap_or(&[]));
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(t.get(start..close.unwrap_or(t.len())).unwrap_or(&[]));
    let after = close.and_then(|c| t.get(c..)).unwrap_or(&[]);
    let without_rowid = after
        .windows(2)
        .any(|w| is_kw(&w[0], "WITHOUT") && is_kw(&w[1], "ROWID"));
    let mut cols: Vec<Column> = Vec::new();
    let mut table_pk = None;
    for part in parts {
        let words = top(part);
        let Some(&first) = words.first() else {
            continue;
        };
        let pk_at = words
            .windows(2)
            .position(|w| is_kw(w[0], "PRIMARY") && is_kw(w[1], "KEY"));
        if ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"]
            .iter()
            .any(|k| is_kw(first, k))
        {
            // PRIMARY KEY(one column): that column is the rowid when it
            // is declared INTEGER
            if pk_at.is_some() {
                let k = part.iter().position(|x| is_kw(x, "KEY")).unwrap_or(0);
                let inner = part.get(k + 1..).unwrap_or(&[]);
                if inner.first() == Some(&Tok::Open)
                    && let Some(end) = inner.iter().position(|x| *x == Tok::Close)
                    && !inner.get(..end).unwrap_or(&[]).contains(&Tok::Comma)
                    && let Some(Tok::Word(s) | Tok::Name(s) | Tok::Str(s)) = inner.get(1)
                {
                    table_pk = Some(s.clone());
                }
            }
            continue;
        }
        let name = match first {
            Tok::Word(s) | Tok::Name(s) | Tok::Str(s) => s.clone(),
            _ => continue,
        };
        let rest = words.get(1..).unwrap_or(&[]);
        let stop = rest
            .iter()
            .position(|x| CONSTRAINTS.iter().any(|k| is_kw(x, k)))
            .unwrap_or(rest.len());
        let ty = rest.get(..stop).unwrap_or(&[]);
        let integer = matches!(ty, [Tok::Word(w)] if w.eq_ignore_ascii_case("INTEGER"));
        // (the file format's affinity rules, in their order)
        let ty: String = ty
            .iter()
            .filter_map(|x| match x {
                Tok::Word(w) | Tok::Name(w) => Some(w.to_ascii_uppercase()),
                _ => None,
            })
            .collect();
        let real = !["INT", "CHAR", "CLOB", "TEXT", "BLOB"]
            .iter()
            .any(|k| ty.contains(k))
            && ["REAL", "FLOA", "DOUB"].iter().any(|k| ty.contains(k));
        // (INTEGER PRIMARY KEY DESC is no rowid: SQLite's quirk)
        let pk = pk_at.is_some_and(|i| !words.get(i + 2).is_some_and(|x| is_kw(x, "DESC")));
        let generated = rest.iter().any(|x| is_kw(x, "AS"));
        let stored = !generated || rest.iter().any(|x| is_kw(x, "STORED"));
        cols.push(Column {
            name,
            rowid: integer && pk,
            stored,
            integer,
            real,
        });
        if cols.len() >= MAX_COLUMNS {
            break;
        }
    }
    if let Some(pk) = table_pk
        && !cols.iter().any(|c| c.rowid)
        && let Some(c) = cols
            .iter_mut()
            .find(|c| c.integer && c.name.eq_ignore_ascii_case(&pk))
    {
        c.rowid = true;
    }
    if without_rowid {
        for c in &mut cols {
            c.rowid = false;
        }
    }
    (cols, without_rowid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::path::PathBuf;

    fn data(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data")
            .join(name)
    }

    fn rows(db: &mut Db, table: &str) -> Vec<(i64, Vec<Value>)> {
        let mut out = Vec::new();
        db.scan(table, &mut |id, v| {
            out.push((id, v.to_vec()));
            true
        })
        .unwrap();
        out
    }

    fn text(s: &str) -> Value {
        Value::Text(s.to_string())
    }

    /// A unique folder in the system's temp folder (removed by the test).
    fn temp(tag: &str) -> PathBuf {
        let d = buddy_fake::scratch::shared(format!("buddy-sqlite-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sqlite_tables_and_columns() {
        let db = Db::open(&data("sqlite_main.db"), None).unwrap();
        assert_eq!(
            db.tables(),
            ["big", "items", "edge", "odd table", "wr", "seq"]
        );
        assert_eq!(
            db.columns("ITEMS").unwrap(),
            ["id", "b", "txt", "i", "r", "extra"]
        );
        assert_eq!(db.columns("odd table").unwrap(), ["a,b", "c d", "e", "f"]);
        assert_eq!(db.columns("v_items"), None);
        assert_eq!(db.columns("items_i"), None);
        assert_eq!(db.columns("sqlite_sequence"), None);
        assert_eq!(db.columns("nope"), None);
        assert_eq!(db.wal_pages(), 0);
        assert_eq!(db.skipped(), 0);
    }

    #[test]
    fn sqlite_big_table_three_levels_and_freelist() {
        let path = data("sqlite_main.db");
        let bytes = std::fs::read(&path).unwrap();
        // (the fixture has free pages: the deleted range's)
        assert!(be32(&bytes, 36).unwrap() > 0);
        let mut db = Db::open(&path, None).unwrap();
        // the root is interior, and so is its first child
        let root = db.table("big").unwrap().root;
        let page = db.pager.page(root).unwrap();
        assert!(node(&page, root).unwrap().0);
        let first = be32(&page, be16(&page, 12).unwrap()).unwrap();
        let child = db.pager.page(first).unwrap();
        assert!(node(&child, first).unwrap().0);

        let got = rows(&mut db, "big");
        let want: Vec<i64> = (1..=2000)
            .filter(|i| !(601..=900).contains(i))
            .map(|i| (i << 50) + i)
            .collect();
        assert_eq!(got.iter().map(|r| r.0).collect::<Vec<_>>(), want);
        for (id, v) in &got {
            let i = id & 0xffff;
            assert_eq!(v, &[Value::Int(*id), Value::Int(i % 7)]);
        }
        assert_eq!(db.skipped(), 0);
        // stopping early
        let mut n = 0;
        db.scan("big", &mut |_, _| {
            n += 1;
            n < 10
        })
        .unwrap();
        assert_eq!(n, 10);
    }

    #[test]
    fn sqlite_values() {
        let mut db = Db::open(&data("sqlite_main.db"), None).unwrap();
        let got = rows(&mut db, "items");
        let mixed = "Grüße aus München 😀 中文字 ÄÖÜß";
        let long = "äöü😀中".repeat(300);
        let mut want = vec![
            (
                1,
                vec![
                    Value::Int(1),
                    Value::Null,
                    text("hello"),
                    Value::Int(0),
                    Value::Real(1.5),
                    Value::Null,
                ],
            ),
            (
                2,
                vec![
                    Value::Int(2),
                    Value::Blob(3),
                    text(mixed),
                    Value::Int(1),
                    Value::Real(-2.25),
                    Value::Null,
                ],
            ),
            (
                3,
                vec![
                    Value::Int(3),
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    Value::Null,
                ],
            ),
            (
                4,
                vec![
                    Value::Int(4),
                    Value::Blob(3072),
                    text("after blob"),
                    Value::Int(7),
                    Value::Real(0.0),
                    Value::Null,
                ],
            ),
            (
                5,
                vec![
                    Value::Int(5),
                    Value::Null,
                    text(&long),
                    Value::Int(2),
                    Value::Real(1e300),
                    Value::Null,
                ],
            ),
        ];
        let ints: [i64; 15] = [
            0,
            1,
            127,
            -128,
            32767,
            -32768,
            8388607,
            -8388608,
            2147483647,
            -2147483648,
            140737488355327,
            -140737488355328,
            i64::MAX,
            i64::MIN,
            -1,
        ];
        for (k, v) in ints.iter().enumerate() {
            let id = 10 + k as i64;
            want.push((
                id,
                vec![
                    Value::Int(id),
                    Value::Null,
                    text(&format!("int{k}")),
                    Value::Int(*v),
                    Value::Null,
                    Value::Null,
                ],
            ));
        }
        want.push((
            100,
            vec![
                Value::Int(100),
                Value::Null,
                text("new row"),
                Value::Int(3),
                Value::Null,
                text("added"),
            ],
        ));
        assert_eq!(got, want);

        let edge = rows(&mut db, "edge");
        assert_eq!(edge.len(), 3);
        assert_eq!(edge[0].1[1], text(&"a".repeat(473)));
        assert_eq!(edge[1].1[1], text(&"b".repeat(474)));
        assert_eq!(edge[2].1[1], text(&"c".repeat(2000)));
        // (the boundary: 477 bytes of payload on the page, 478 overflow)
        assert_eq!(local_size(477, 512), 477);
        assert_eq!(local_size(478, 512), 39);

        assert_eq!(
            rows(&mut db, "odd table"),
            [(
                1,
                vec![text("k"), text("cd"), Value::Real(2.5), Value::Null]
            )]
        );
        assert_eq!(
            rows(&mut db, "seq"),
            [
                (1, vec![Value::Int(1), text("one")]),
                (2, vec![Value::Int(2), text("two")])
            ]
        );
        assert_eq!(db.skipped(), 0);
    }

    #[test]
    fn sqlite_errors() {
        let mut db = Db::open(&data("sqlite_main.db"), None).unwrap();
        let mut f = |_: i64, _: &[Value]| true;
        assert!(db.scan("wr", &mut f).is_err());
        assert!(db.scan("nope", &mut f).is_err());
        assert!(db.scan("v_items", &mut f).is_err());
        assert!(Db::open(&data("make_sqlite_fixtures.py"), None).is_err());
        assert!(Db::open(&data("missing.db"), None).is_err());
    }

    #[test]
    fn sqlite_utf16() {
        for name in ["sqlite_utf16le.db", "sqlite_utf16be.db"] {
            let mut db = Db::open(&data(name), None).unwrap();
            assert_eq!(db.columns("t").unwrap(), ["id", "s"]);
            let got = rows(&mut db, "t");
            let want = [
                (1, vec![Value::Int(1), text("Grüße")]),
                (2, vec![Value::Int(2), text("😀 emoji")]),
                (3, vec![Value::Int(3), text("中文字")]),
                (4, vec![Value::Int(4), text(&"ab😀".repeat(200))]),
            ];
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn sqlite_text_cut() {
        let mut b = "aä😀".as_bytes().to_vec();
        b.truncate(5); // a, ä, and one byte of the emoji
        assert_eq!(super::text(&mut b, Enc::Utf8, true), "aä");
        let mut b = vec![0x3d, 0xd8]; // a lone high surrogate, cut
        assert_eq!(super::text(&mut b, Enc::Utf16Le, true), "");
    }

    #[test]
    fn sqlite_parse_create() {
        let names = |sql: &str| {
            let (c, w) = parse_create(sql);
            let n: Vec<_> = c
                .iter()
                .map(|c| (c.name.clone(), c.rowid, c.stored))
                .collect();
            (n, w)
        };
        let c = |n: &str, r: bool, s: bool| (n.to_string(), r, s);
        assert_eq!(
            names("CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT)"),
            (vec![c("a", true, true), c("b", false, true)], false)
        );
        assert_eq!(
            names("CREATE TABLE t(a INTEGER PRIMARY KEY DESC, b)"),
            (vec![c("a", false, true), c("b", false, true)], false)
        );
        assert_eq!(
            names("CREATE TABLE t(a INT PRIMARY KEY, b)"),
            (vec![c("a", false, true), c("b", false, true)], false)
        );
        assert_eq!(
            names("create table t(x, \"Y\" integer, primary key (y desc))"),
            (vec![c("x", false, true), c("Y", true, true)], false)
        );
        assert_eq!(
            names(
                "CREATE TABLE t(a, b AS (a + 1), c GENERATED ALWAYS AS (a) STORED, d DEFAULT (CAST(1 AS INT)))"
            ),
            (
                vec![
                    c("a", false, true),
                    c("b", false, false),
                    c("c", false, true),
                    c("d", false, true)
                ],
                false
            )
        );
        assert_eq!(
            names("CREATE TABLE t(k INTEGER PRIMARY KEY, v) WITHOUT ROWID"),
            (vec![c("k", false, true), c("v", false, true)], true)
        );
        assert_eq!(
            names("CREATE TABLE t(a /* x, y */, [b,c] -- z,\n, 'd' TEXT)")
                .0
                .len(),
            3
        );
        assert_eq!(names("garbage").0.len(), 0);
        assert_eq!(names("CREATE TABLE t(a, b").0.len(), 2);
    }

    /// The WAL fixture's frames: (page, commit size) each.
    fn frames(wal: &[u8], page_size: usize) -> Vec<(u32, u32)> {
        wal.get(32..)
            .unwrap()
            .chunks_exact(24 + page_size)
            .map(|f| (be32(f, 0).unwrap(), be32(f, 4).unwrap()))
            .collect()
    }

    fn base() -> Vec<(i64, Vec<Value>)> {
        (1..=20)
            .map(|i| (i, vec![Value::Int(i), text(&format!("base-{i}"))]))
            .collect()
    }

    fn after_first() -> Vec<(i64, Vec<Value>)> {
        let mut r: Vec<_> = base().into_iter().filter(|r| r.0 != 5).collect();
        r[2].1[1] = text("updated");
        r.extend((21..=25).map(|i| (i, vec![Value::Int(i), text(&format!("wal-{i}"))])));
        r
    }

    #[test]
    fn sqlite_wal() {
        let (dbp, walp) = (data("sqlite_wal.db"), data("sqlite_wal.db-wal"));
        // the database alone: the checkpointed state
        let mut db = Db::open(&dbp, None).unwrap();
        assert_eq!(db.tables(), ["t"]);
        assert_eq!(rows(&mut db, "t"), base());
        // a log that is not there is no log
        let mut db = Db::open(&dbp, Some(&data("sqlite_none.db-wal"))).unwrap();
        assert_eq!(rows(&mut db, "t"), base());
        assert_eq!(db.wal_pages(), 0);
        // with its log: both transactions
        let mut db = Db::open(&dbp, Some(&walp)).unwrap();
        assert!(db.wal_pages() > 0);
        assert_eq!(db.tables(), ["t", "w2"]);
        let mut want = after_first();
        want.push((100, vec![Value::Int(100), text(&"x".repeat(3000))]));
        assert_eq!(rows(&mut db, "t"), want);
        assert_eq!(
            rows(&mut db, "w2"),
            [(1, vec![Value::Int(1), text("only in the wal")])]
        );
        assert_eq!(db.skipped(), 0);
    }

    #[test]
    fn sqlite_wal_damaged() {
        let dbp = data("sqlite_wal.db");
        let wal = std::fs::read(data("sqlite_wal.db-wal")).unwrap();
        let ps = be32(&wal, 8).unwrap() as usize;
        let frame = 24 + ps;
        let fr = frames(&wal, ps);
        let commits: Vec<usize> = (0..fr.len()).filter(|&i| fr[i].1 != 0).collect();
        assert_eq!(commits.len(), 2, "two transactions in the fixture's log");
        let (first, last) = (commits[0], commits[1]);
        assert_eq!(last, fr.len() - 1);
        assert!(
            last - first >= 2,
            "the second transaction has several frames"
        );
        let dir = temp("wal");
        let check = |name: &str, bytes: &[u8], want: Vec<(i64, Vec<Value>)>| {
            let w = dir.join(name);
            std::fs::write(&w, bytes).unwrap();
            let mut db = Db::open(&dbp, Some(&w)).unwrap();
            assert_eq!(rows(&mut db, "t"), want, "{name}");
        };
        // a trailing frame (the last commit) with a wrong checksum
        let mut b = wal.clone();
        b[32 + last * frame + 24 + 100] ^= 0x55;
        check("checksum.db-wal", &b, after_first());
        // an uncommitted trailing transaction: cut after a non-commit frame
        assert_eq!(fr[first + 1].1, 0);
        check(
            "uncommitted.db-wal",
            &wal[..32 + (first + 2) * frame],
            after_first(),
        );
        // a wrong salt in the header (its checksum made right): no frame
        // matches it
        let mut b = wal.clone();
        b[16] ^= 1;
        let big = be32(&b, 0).unwrap() & 1 == 1;
        let (s0, s1) = checksum(big, &b[..24], (0, 0));
        b[24..28].copy_from_slice(&s0.to_be_bytes());
        b[28..32].copy_from_slice(&s1.to_be_bytes());
        check("salt.db-wal", &b, base());
        // a wrong salt in the first frame: everything after it ignored
        let mut b = wal.clone();
        b[32 + 8] ^= 1;
        check("frame-salt.db-wal", &b, base());
        // a header with a wrong checksum: no log
        let mut b = wal.clone();
        b[12] ^= 1;
        check("header.db-wal", &b, base());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_cycles_end() {
        let path = data("sqlite_main.db");
        let mut bytes = std::fs::read(&path).unwrap();
        let db = Db::open(&path, None).unwrap();
        let root = db.table("big").unwrap().root;
        let at = (root as usize - 1) * 512;
        // the root's right-most child is the root itself
        bytes[at + 8..at + 12].copy_from_slice(&root.to_be_bytes());
        let len = bytes.len() as u64;
        let mut db = Db::from_sources(Box::new(Cursor::new(bytes)), len, None).unwrap();
        let mut n = 0;
        db.scan("big", &mut |_, _| {
            n += 1;
            true
        })
        .unwrap();
        assert!(n > 0 && n < 1700);
        assert!(db.skipped() >= 1);
    }

    /// A small deterministic random number source (xorshift).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    fn mutate(r: &mut Rng, b: &mut Vec<u8>) {
        match r.below(4) {
            0 => b.truncate(r.below(b.len())),
            _ => {
                for _ in 0..1 + r.below(8) {
                    let i = r.below(b.len());
                    if let Some(c) = b.get_mut(i) {
                        *c ^= 1 << r.below(8);
                        if r.below(4) == 0 {
                            *c = r.next() as u8;
                        }
                    }
                }
            }
        }
    }

    /// Opens and scans every table: no panic, and each scan reads every
    /// page at most once.
    fn scan_all(db: &[u8], wal: Option<&[u8]>) {
        let w = wal.map(|w| {
            (
                Box::new(Cursor::new(w.to_vec())) as Box<dyn Source>,
                w.len() as u64,
            )
        });
        let Ok(mut d) = Db::from_sources(Box::new(Cursor::new(db.to_vec())), db.len() as u64, w)
        else {
            return;
        };
        let pages = db.len() / d.pager.page_size + d.pager.index.len() + 1;
        for t in d.tables() {
            let before = d.pager.reads;
            let mut n = 0usize;
            let _ = d.scan(&t, &mut |_, v| {
                n += v.len();
                true
            });
            assert!(
                d.pager.reads - before <= pages,
                "{} reads, {pages} pages",
                d.pager.reads - before
            );
        }
    }

    #[test]
    fn sqlite_mutations_never_panic() {
        let started = std::time::Instant::now();
        let mut r = Rng(0x9e37_79b9_7f4a_7c15);
        let wal = std::fs::read(data("sqlite_wal.db-wal")).unwrap();
        for name in [
            "sqlite_main.db",
            "sqlite_utf16le.db",
            "sqlite_utf16be.db",
            "sqlite_wal.db",
        ] {
            let orig = std::fs::read(data(name)).unwrap();
            let with_wal = name == "sqlite_wal.db";
            for _ in 0..2000 {
                let mut b = orig.clone();
                mutate(&mut r, &mut b);
                scan_all(&b, with_wal.then_some(wal.as_slice()));
                if with_wal {
                    // the log damaged instead (its checksums are checked,
                    // so most damage drops frames: damage both)
                    let mut w = wal.clone();
                    mutate(&mut r, &mut w);
                    scan_all(&orig, Some(&w));
                    scan_all(&b, Some(&w));
                }
            }
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(120));
    }
}
