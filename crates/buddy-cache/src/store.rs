//! One phone's file: SQLite (WAL, secure_delete, defensive), a `meta` table
//! and an `items` table of sealed rows (crate::crypto). Schema versions by
//! `user_version`, migrated one step at a time in a transaction; a file
//! that is not ours, damaged, or whose rows do not open is reported as such,
//! and the caller deletes it (it is a cache); one of a newer schema is left
//! alone (a newer buddy's).
//!
//! **Manifests:** each group of rows (a conversation's messages; a table's
//! rows that have no group) has a sealed manifest in `meta`: the SHA-256
//! of its row keys and of each row's blob. A row rolled back to an older
//! blob, deleted, or copied in is told on the next read of its group, and
//! the file is reported damaged. (A whole file put back to an older,
//! consistent state is not told: the phone is the truth, the next sync
//! repairs it - docs/CACHE.md.)

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::crypto::{Keys, Master, digest};

/// `PRAGMA application_id`: "BDC1".
pub const APP_ID: i64 = 0x4244_4331;
/// The schema this build writes.
pub const SCHEMA: i64 = 3;
/// What the `check` row holds (sealed).
const CHECK: &[u8] = b"axross-buddy-cache key check";
/// The vendored SQLite's source id (libsqlite3-sys 0.40.0, SQLite 3.54.1).
pub const SQLITE_SOURCE_ID: &str =
    "2026-10-16 14:45:20 555e07ef33f69a0957d24d8e555b702464a131d6f1607f4c3c1e4551e8e6ca76";

/// What a row is (the `tbl` column; part of every row's seal).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Tbl {
    Meta = 0,
    Thread = 1,
    Message = 2,
    Contact = 3,
    Call = 4,
    Chat = 5,
    BugleThread = 6,
    BugleMessage = 7,
    State = 9,
}

impl Tbl {
    const ALL: [Tbl; 8] = [
        Tbl::Thread,
        Tbl::Message,
        Tbl::Contact,
        Tbl::Call,
        Tbl::Chat,
        Tbl::BugleThread,
        Tbl::BugleMessage,
        Tbl::State,
    ];
}

/// Why a file can't be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// The key does not open it (lost, replaced): delete the file.
    WrongKey,
    /// Not ours, or damaged: delete the file.
    Corrupt(String),
    /// Made by a newer buddy (its schema): leave it, use no cache.
    Newer(i64),
    /// The file system refused (no space, no permission).
    Io(String),
}

/// What went wrong with a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// A row did not open (tampered, moved, rolled back, damaged) or the
    /// database said it is corrupt: the file is not to be trusted.
    Damaged(String),
    Io(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Damaged(s) => write!(f, "the cache is damaged: {s}"),
            StoreError::Io(s) => write!(f, "the cache can't be used: {s}"),
        }
    }
}

fn sql(e: rusqlite::Error) -> StoreError {
    match e.sqlite_error_code() {
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => {
            StoreError::Damaged(e.to_string())
        }
        _ => StoreError::Io(e.to_string()),
    }
}

fn open_err(e: rusqlite::Error) -> OpenError {
    match e.sqlite_error_code() {
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => {
            OpenError::Corrupt(e.to_string())
        }
        _ => OpenError::Io(e.to_string()),
    }
}

fn damaged(why: &str) -> StoreError {
    StoreError::Damaged(why.to_owned())
}

pub struct Store {
    conn: Connection,
    keys: Keys,
    pub path: PathBuf,
    /// Closed without a checkpoint (blocked: no I/O at all).
    quiet: bool,
}

/// The files of a database (itself, its log, its shared memory, a rollback
/// journal).
pub fn files(path: &Path) -> Vec<PathBuf> {
    let mut v = vec![path.to_path_buf()];
    for ext in ["-wal", "-shm", "-journal"] {
        let mut p = path.as_os_str().to_owned();
        p.push(ext);
        v.push(PathBuf::from(p));
    }
    v
}

/// The schema's SQL steps: `STEPS[n]` takes a file from version n to
/// n + 1 (2 -> 3 is the rows' new seal, in code: [`Store::reseal`]).
const STEPS: &[&str] = &[
    // 0 -> 1: the tables
    "CREATE TABLE meta (name TEXT PRIMARY KEY, blob BLOB NOT NULL);
     CREATE TABLE items (tbl INTEGER NOT NULL, grp BLOB NOT NULL, rk BLOB NOT NULL,
                         blob BLOB NOT NULL, PRIMARY KEY (tbl, rk)) WITHOUT ROWID;",
    // 1 -> 2: a conversation's messages found by their group key
    "CREATE INDEX items_grp ON items (tbl, grp);",
    // 2 -> 3: every row sealed again with its group bound (format 2), the
    // manifests made
    "",
];

/// What sqlite_master holds at each schema (type, name), sorted.
fn objects(version: i64) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    if version >= 1 {
        v.push(("index".into(), "sqlite_autoindex_meta_1".into()));
        v.push(("table".into(), "items".into()));
        v.push(("table".into(), "meta".into()));
    }
    if version >= 2 {
        v.push(("index".into(), "items_grp".into()));
    }
    v.sort();
    v
}

/// A file made at schema `version` (the tests' migrations).
#[doc(hidden)]
pub fn create_at(path: &Path, version: i64) -> Result<(), String> {
    let c = Connection::open(path).map_err(|e| e.to_string())?;
    c.pragma_update(None, "application_id", APP_ID)
        .map_err(|e| e.to_string())?;
    for (n, step) in STEPS.iter().enumerate().take(version as usize) {
        c.execute_batch(step).map_err(|e| e.to_string())?;
        c.pragma_update(None, "user_version", n as i64 + 1)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A file of 0.3.0's first format (schema 2, rows sealed as format 1):
/// the migration's tests. `rows`: (table, row key, group, JSON).
#[doc(hidden)]
pub fn create_v1(
    path: &Path,
    device: &str,
    master: &Master,
    rows: &[(Tbl, &str, Option<&str>, serde_json::Value)],
) -> Result<(), String> {
    create_at(path, 2)?;
    let k = Keys::new(master, device);
    let c = Connection::open(path).map_err(|e| e.to_string())?;
    let rk = k.hash("rk", Tbl::Meta as u8, "check");
    c.execute(
        "INSERT INTO meta (name, blob) VALUES ('check', ?1)",
        params![k.seal_v1(Tbl::Meta as u8, &rk, CHECK)],
    )
    .map_err(|e| e.to_string())?;
    for (tbl, natural, group, v) in rows {
        let rk = k.hash("rk", *tbl as u8, natural);
        let grp = group
            .map(|g| k.hash("grp", *tbl as u8, g).to_vec())
            .unwrap_or_default();
        let blob = k.seal_v1(*tbl as u8, &rk, &serde_json::to_vec(v).unwrap());
        c.execute(
            "INSERT INTO items (tbl, grp, rk, blob) VALUES (?1, ?2, ?3, ?4)",
            params![*tbl as u8, grp, &rk[..], blob],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl Store {
    /// The file at `path` (made 0600 when new) opened with `master`.
    pub fn open(path: &Path, device: &str, master: &Master) -> Result<Store, OpenError> {
        crate::fsperm::private_file(path).map_err(|e| OpenError::Io(e.to_string()))?;
        // (SQLite's NOFOLLOW refuses a link anywhere in the path - macOS's
        // /var -> /private/var, a linked home: the folder's own path is
        // resolved first; the folder and the file themselves were checked
        // above to be no links)
        let real = real_path(path).map_err(|e| OpenError::Io(e.to_string()))?;
        let conn = Connection::open_with_flags(
            &real,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(open_err)?;
        harden(&conn).map_err(open_err)?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(open_err)?;
        let keys = Keys::new(master, device);
        let mut s = Store {
            conn,
            keys,
            path: path.to_path_buf(),
            quiet: false,
        };
        s.setup()?;
        Ok(s)
    }

    fn setup(&mut self) -> Result<(), OpenError> {
        let c = &self.conn;
        let app: i64 = c
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(open_err)?;
        let version: i64 = c
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(open_err)?;
        let have: Vec<(String, String)> = {
            let mut st = c
                .prepare("SELECT type, name FROM sqlite_master ORDER BY type, name")
                .map_err(open_err)?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(open_err)?
                .collect::<Result<_, _>>()
                .map_err(open_err)?
        };
        if app == 0 && version == 0 && have.is_empty() {
            // (new)
        } else if app != APP_ID {
            return Err(OpenError::Corrupt("the file is not buddy's cache".into()));
        } else if version > SCHEMA {
            return Err(OpenError::Newer(version));
        } else if have != objects(version.min(2)) {
            // (a planted trigger or view, a missing table)
            return Err(OpenError::Corrupt(
                "the file holds other objects than buddy's cache".into(),
            ));
        }
        let mode: String = c
            .pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
            .map_err(open_err)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(OpenError::Io(format!("no WAL mode ({mode})")));
        }
        c.pragma_update(None, "secure_delete", "ON")
            .map_err(open_err)?;
        c.pragma_update(None, "synchronous", "NORMAL")
            .map_err(open_err)?;
        // (a log truncated after each checkpoint: what a delete left there
        // goes - Store::shred)
        c.pragma_update(None, "journal_size_limit", 0)
            .map_err(open_err)?;
        if !have.is_empty() {
            let ok: String = c
                .query_row("PRAGMA quick_check", [], |r| r.get(0))
                .map_err(open_err)?;
            if ok != "ok" {
                return Err(OpenError::Corrupt(format!("quick_check: {ok}")));
            }
        }
        // the key: the check row opens (as its format), or the file is
        // someone else's
        let rk = self.keys.hash("rk", Tbl::Meta as u8, "check");
        let check: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT blob FROM meta WHERE name = 'check'", [], |r| {
                r.get(0)
            })
            .optional()
            .or_else(|e| {
                // (a new file has no meta table yet)
                if have.is_empty() {
                    Ok(None)
                } else {
                    Err(open_err(e))
                }
            })?;
        let old_format = (1..3).contains(&version);
        match &check {
            Some(b) => {
                let p = if old_format {
                    self.keys.open_v1(Tbl::Meta as u8, &rk, b)
                } else {
                    self.keys.open(Tbl::Meta as u8, &rk, &[], b)
                };
                if !p.is_ok_and(|p| p.starts_with(CHECK)) {
                    return Err(OpenError::WrongKey);
                }
            }
            None => {
                let rows: i64 = if have.is_empty() {
                    0
                } else {
                    self.conn
                        .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
                        .map_err(open_err)?
                };
                if rows > 0 {
                    return Err(OpenError::Corrupt("rows without a key check".into()));
                }
            }
        }
        self.migrate(version)?;
        if check.is_none() {
            let b = self
                .keys
                .seal(Tbl::Meta as u8, &rk, &[], CHECK)
                .map_err(OpenError::Io)?;
            self.conn
                .execute(
                    "INSERT OR REPLACE INTO meta (name, blob) VALUES ('check', ?1)",
                    params![b],
                )
                .map_err(open_err)?;
        }
        Ok(())
    }

    fn migrate(&mut self, from: i64) -> Result<(), OpenError> {
        for v in from..SCHEMA {
            let tx = self.conn.transaction().map_err(open_err)?;
            if v == 0 {
                tx.pragma_update(None, "application_id", APP_ID)
                    .map_err(open_err)?;
            }
            tx.execute_batch(STEPS[v as usize]).map_err(open_err)?;
            if v == 2 {
                reseal(&self.keys, &tx).map_err(|e| match e {
                    StoreError::Damaged(w) => OpenError::Corrupt(w),
                    StoreError::Io(w) => OpenError::Io(w),
                })?;
            }
            tx.pragma_update(None, "user_version", v + 1)
                .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
        }
        Ok(())
    }

    /// The schema of the file (the tests).
    pub fn version(&self) -> i64 {
        self.conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap_or(-1)
    }

    fn rk(&self, tbl: Tbl, natural: &str) -> [u8; crate::crypto::KEY_LEN] {
        self.keys.hash("rk", tbl as u8, natural)
    }

    fn grp(&self, tbl: Tbl, group: Option<&str>) -> Vec<u8> {
        group
            .map(|g| self.keys.hash("grp", tbl as u8, g).to_vec())
            .unwrap_or_default()
    }

    fn seal<T: Serialize>(
        &self,
        tbl: Tbl,
        rk: &[u8],
        grp: &[u8],
        v: &T,
    ) -> Result<Vec<u8>, StoreError> {
        let plain = serde_json::to_vec(v).map_err(|e| StoreError::Io(e.to_string()))?;
        self.keys
            .seal(tbl as u8, rk, grp, &plain)
            .map_err(StoreError::Io)
    }

    fn unseal<T: DeserializeOwned>(
        &self,
        tbl: Tbl,
        rk: &[u8],
        grp: &[u8],
        b: &[u8],
    ) -> Result<T, StoreError> {
        let p = self
            .keys
            .open(tbl as u8, rk, grp, b)
            .map_err(|_| damaged("a row did not authenticate"))?;
        serde_json::from_slice(&p).map_err(|_| damaged("a row did not read as what it is"))
    }

    /// A group's rows (row key, blob), sorted by row key.
    fn raw_group(c: &Connection, tbl: Tbl, grp: &[u8]) -> Result<RawRows, StoreError> {
        let mut st = c
            .prepare("SELECT rk, blob FROM items WHERE tbl = ?1 AND grp = ?2 ORDER BY rk")
            .map_err(sql)?;
        st.query_map(params![tbl as u8, grp], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)
    }

    /// The groups of a table that have a manifest.
    fn manifested(c: &Connection, tbl: Tbl) -> Result<Vec<Vec<u8>>, StoreError> {
        let prefix = format!("m:{}:", tbl as u8);
        let mut st = c
            .prepare("SELECT name FROM meta WHERE substr(name, 1, length(?1)) = ?1")
            .map_err(sql)?;
        let names: Vec<String> = st
            .query_map(params![prefix], |r| r.get(0))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?;
        names
            .iter()
            .map(|n| unhex(&n[prefix.len()..]).ok_or_else(|| damaged("a manifest's name")))
            .collect()
    }

    /// The group's rows checked against its manifest.
    fn verified(&self, tbl: Tbl, grp: &[u8]) -> Result<RawRows, StoreError> {
        let rows = Self::raw_group(&self.conn, tbl, grp)?;
        let name = manifest_name(tbl, grp);
        let rk = self.keys.hash("rk", Tbl::Meta as u8, &name);
        let have: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT blob FROM meta WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        let want = match have {
            None if rows.is_empty() => return Ok(rows),
            None => return Err(damaged("rows without their manifest")),
            Some(b) => self
                .keys
                .open(Tbl::Meta as u8, &rk, &[], &b)
                .map_err(|_| damaged("a manifest did not authenticate"))?,
        };
        if !want.starts_with(hex(&manifest_of(&rows)).as_bytes()) {
            return Err(damaged(
                "a group's rows are not those written (rolled back, deleted or added)",
            ));
        }
        Ok(rows)
    }

    /// `f` in one transaction; the manifests of every group it touched
    /// written in it; a delete's traces truncated from the log after it.
    fn write<R>(
        &mut self,
        f: impl FnOnce(&Keys, &Transaction<'_>, &mut Touched) -> Result<R, StoreError>,
    ) -> Result<R, StoreError> {
        let keys = &self.keys;
        let tx = self.conn.transaction().map_err(sql)?;
        let mut touched = BTreeSet::new();
        let r = f(keys, &tx, &mut touched)?;
        let deleted = touched.iter().any(|(t, _)| *t == Tbl::Meta);
        for (tbl, grp) in touched.iter().filter(|(t, _)| *t != Tbl::Meta) {
            write_manifest(keys, &tx, *tbl, grp)?;
        }
        tx.commit().map_err(sql)?;
        if deleted {
            self.shred();
        }
        Ok(r)
    }

    /// What deletes left in the log goes: a checkpoint that truncates it.
    fn shred(&self) {
        let _ = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    }

    /// Rows written in one transaction (replacing rows of the same key).
    pub fn put_all<'a, T: Serialize + 'a>(
        &mut self,
        tbl: Tbl,
        rows: impl IntoIterator<Item = (String, Option<String>, &'a T)>,
    ) -> Result<usize, StoreError> {
        let rows: Vec<_> = rows.into_iter().collect();
        let n = rows.len();
        self.write(|keys, tx, touched| {
            for (natural, group, v) in &rows {
                insert(keys, tx, touched, tbl, natural, group.as_deref(), *v)?;
            }
            Ok(n)
        })
    }

    pub fn put<T: Serialize>(
        &mut self,
        tbl: Tbl,
        natural: &str,
        group: Option<&str>,
        v: &T,
    ) -> Result<(), StoreError> {
        self.put_all(tbl, [(natural.to_owned(), group.map(str::to_owned), v)])
            .map(|_| ())
    }

    pub fn get<T: DeserializeOwned>(
        &self,
        tbl: Tbl,
        natural: &str,
    ) -> Result<Option<T>, StoreError> {
        let rk = self.rk(tbl, natural);
        let grp: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT grp FROM items WHERE tbl = ?1 AND rk = ?2",
                params![tbl as u8, &rk[..]],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        let Some(grp) = grp else { return Ok(None) };
        let rows = self.verified(tbl, &grp)?;
        let (_, b) = rows
            .iter()
            .find(|(k, _)| k[..] == rk[..])
            .ok_or_else(|| damaged("a row went while read"))?;
        self.unseal(tbl, &rk, &grp, b).map(Some)
    }

    /// Every row of a table (every group's, each checked).
    pub fn all<T: DeserializeOwned>(&self, tbl: Tbl) -> Result<Vec<T>, StoreError> {
        let mut groups: BTreeSet<Vec<u8>> = {
            let mut st = self
                .conn
                .prepare("SELECT DISTINCT grp FROM items WHERE tbl = ?1")
                .map_err(sql)?;
            st.query_map(params![tbl as u8], |r| r.get(0))
                .map_err(sql)?
                .collect::<Result<_, _>>()
                .map_err(sql)?
        };
        // (a group whose rows were all deleted: its manifest tells)
        groups.extend(Self::manifested(&self.conn, tbl)?);
        let mut out = Vec::new();
        for g in groups {
            for (rk, b) in self.verified(tbl, &g)? {
                out.push(self.unseal(tbl, &rk, &g, &b)?);
            }
        }
        Ok(out)
    }

    /// The rows of one group (a conversation's messages), checked.
    pub fn group<T: DeserializeOwned>(&self, tbl: Tbl, group: &str) -> Result<Vec<T>, StoreError> {
        let g = self.grp(tbl, Some(group));
        self.verified(tbl, &g)?
            .iter()
            .map(|(rk, b)| self.unseal(tbl, rk, &g, b))
            .collect()
    }

    /// Rows deleted by their own keys, in one transaction.
    pub fn delete_all(
        &mut self,
        tbl: Tbl,
        naturals: impl IntoIterator<Item = String>,
    ) -> Result<usize, StoreError> {
        let rks: Vec<_> = naturals.into_iter().map(|n| self.rk(tbl, &n)).collect();
        self.write(|_, tx, touched| {
            let mut n = 0;
            for rk in &rks {
                let g: Option<Vec<u8>> = tx
                    .query_row(
                        "DELETE FROM items WHERE tbl = ?1 AND rk = ?2 RETURNING grp",
                        params![tbl as u8, &rk[..]],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(sql)?;
                if let Some(g) = g {
                    touched.insert((tbl, g));
                    n += 1;
                }
            }
            if n > 0 {
                touched.insert((Tbl::Meta, Vec::new()));
            }
            Ok(n)
        })
    }

    pub fn delete_group(&mut self, tbl: Tbl, group: &str) -> Result<usize, StoreError> {
        let grp = self.grp(tbl, Some(group));
        self.write(|_, tx, touched| {
            let n = tx
                .execute(
                    "DELETE FROM items WHERE tbl = ?1 AND grp = ?2",
                    params![tbl as u8, &grp],
                )
                .map_err(sql)?;
            touched.insert((tbl, grp.clone()));
            touched.insert((Tbl::Meta, Vec::new()));
            Ok(n)
        })
    }

    /// A table emptied and filled with `rows`, in one transaction.
    pub fn replace_all<'a, T: Serialize + 'a>(
        &mut self,
        tbl: Tbl,
        rows: impl IntoIterator<Item = (String, Option<String>, &'a T)>,
    ) -> Result<usize, StoreError> {
        let rows: Vec<_> = rows.into_iter().collect();
        let n = rows.len();
        self.write(|keys, tx, touched| {
            let olds: Vec<Vec<u8>> = {
                let mut st = tx
                    .prepare("SELECT DISTINCT grp FROM items WHERE tbl = ?1")
                    .map_err(sql)?;
                st.query_map(params![tbl as u8], |r| r.get(0))
                    .map_err(sql)?
                    .collect::<Result<_, _>>()
                    .map_err(sql)?
            };
            touched.extend(olds.into_iter().map(|g| (tbl, g)));
            tx.execute("DELETE FROM items WHERE tbl = ?1", params![tbl as u8])
                .map_err(sql)?;
            touched.insert((Tbl::Meta, Vec::new()));
            for (natural, group, v) in &rows {
                insert(keys, tx, touched, tbl, natural, group.as_deref(), *v)?;
            }
            Ok(n)
        })
    }

    /// A group emptied and filled with `rows` (all of the group), in one
    /// transaction.
    pub fn replace_group<'a, T: Serialize + 'a>(
        &mut self,
        tbl: Tbl,
        group: &str,
        rows: impl IntoIterator<Item = (String, &'a T)>,
    ) -> Result<usize, StoreError> {
        let rows: Vec<_> = rows.into_iter().collect();
        let n = rows.len();
        let grp = self.grp(tbl, Some(group));
        self.write(|keys, tx, touched| {
            let gone = tx
                .execute(
                    "DELETE FROM items WHERE tbl = ?1 AND grp = ?2",
                    params![tbl as u8, &grp],
                )
                .map_err(sql)?;
            touched.insert((tbl, grp.clone()));
            if gone > 0 {
                touched.insert((Tbl::Meta, Vec::new()));
            }
            for (natural, v) in &rows {
                insert(keys, tx, touched, tbl, natural, Some(group), *v)?;
            }
            Ok(n)
        })
    }

    /// How many rows a table has.
    pub fn count(&self, tbl: Tbl) -> Result<u64, StoreError> {
        self.conn
            .query_row(
                "SELECT count(*) FROM items WHERE tbl = ?1",
                params![tbl as u8],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n.max(0) as u64)
            .map_err(sql)
    }

    /// A `meta` value, sealed (the label).
    pub fn set_meta<T: Serialize>(&mut self, name: &str, v: &T) -> Result<(), StoreError> {
        let rk = self.rk(Tbl::Meta, name);
        let b = self.seal(Tbl::Meta, &rk, &[], v)?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO meta (name, blob) VALUES (?1, ?2)",
                params![name, b],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub fn meta<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, StoreError> {
        let rk = self.rk(Tbl::Meta, name);
        let b: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT blob FROM meta WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        b.map(|b| self.unseal(Tbl::Meta, &rk, &[], &b)).transpose()
    }

    /// The tests: a row's raw columns rewritten (a row moved elsewhere).
    #[doc(hidden)]
    pub fn raw(&self) -> &Connection {
        &self.conn
    }
}

impl Store {
    /// Closed without the checkpoint a close does (SQLite's own on the
    /// last connection, and buddy's truncation): what is on disk stays as
    /// it is - privacy mode came, or a list read a label.
    pub fn close_quietly(mut self) {
        self.quiet = true;
        let _ = self
            .conn
            .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true);
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // (closing: nothing left in the log)
        if !self.quiet {
            self.shred();
        }
    }
}

/// A group's raw rows: (row key, blob), sorted by row key.
type RawRows = Vec<(Vec<u8>, Vec<u8>)>;

/// The groups a transaction touched; (Meta, _): something was deleted.
type Touched = BTreeSet<(Tbl, Vec<u8>)>;

/// A row written in a transaction (its old group's manifest renewed too,
/// when it moves to another group).
fn insert<T: Serialize>(
    keys: &Keys,
    tx: &Transaction<'_>,
    touched: &mut Touched,
    tbl: Tbl,
    natural: &str,
    group: Option<&str>,
    v: &T,
) -> Result<(), StoreError> {
    let rk = keys.hash("rk", tbl as u8, natural);
    let grp = group
        .map(|g| keys.hash("grp", tbl as u8, g).to_vec())
        .unwrap_or_default();
    let old: Option<Vec<u8>> = tx
        .query_row(
            "SELECT grp FROM items WHERE tbl = ?1 AND rk = ?2",
            params![tbl as u8, &rk[..]],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    if let Some(o) = old
        && o != grp
    {
        touched.insert((tbl, o));
    }
    let plain = serde_json::to_vec(v).map_err(|e| StoreError::Io(e.to_string()))?;
    let blob = keys
        .seal(tbl as u8, &rk, &grp, &plain)
        .map_err(StoreError::Io)?;
    tx.prepare("INSERT OR REPLACE INTO items (tbl, grp, rk, blob) VALUES (?1, ?2, ?3, ?4)")
        .map_err(sql)?
        .execute(params![tbl as u8, &grp, &rk[..], blob])
        .map_err(sql)?;
    touched.insert((tbl, grp));
    Ok(())
}

/// The file's path with its folder's links resolved (Unix; Windows has
/// none of SQLite's NOFOLLOW checks).
fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(unix)]
    {
        if let (Some(dir), Some(name)) = (path.parent(), path.file_name()) {
            return Ok(std::fs::canonicalize(dir)?.join(name));
        }
    }
    Ok(path.to_path_buf())
}

/// SQLite's defences on: no schema trusted to run functions, no writable
/// schema, no extension loading (libsqlite3-sys compiles it in).
fn harden(c: &Connection) -> rusqlite::Result<()> {
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    // SAFETY: the connection's own handle, valid while `c` lives (used for
    // this one call); 0 turns both the C API's and SQL's
    // load_extension() off
    let rc = unsafe { rusqlite::ffi::sqlite3_enable_load_extension(c.handle(), 0) };
    if rc != rusqlite::ffi::SQLITE_OK {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rc),
            Some("load_extension could not be turned off".into()),
        ));
    }
    Ok(())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn manifest_name(tbl: Tbl, grp: &[u8]) -> String {
    format!("m:{}:{}", tbl as u8, hex(grp))
}

/// A group's digest: its row keys and their blobs' SHA-256, in row-key order.
fn manifest_of(rows: &[(Vec<u8>, Vec<u8>)]) -> [u8; 32] {
    let mut all = Vec::with_capacity(rows.len() * 48);
    for (rk, b) in rows {
        all.extend_from_slice(&(rk.len() as u32).to_be_bytes());
        all.extend_from_slice(rk);
        all.extend_from_slice(&digest(b));
    }
    digest(&all)
}

/// The group's manifest written (none for an empty group).
fn write_manifest(
    keys: &Keys,
    tx: &Transaction<'_>,
    tbl: Tbl,
    grp: &[u8],
) -> Result<(), StoreError> {
    let rows = Store::raw_group(tx, tbl, grp)?;
    let name = manifest_name(tbl, grp);
    if rows.is_empty() {
        tx.execute("DELETE FROM meta WHERE name = ?1", params![name])
            .map_err(sql)?;
        return Ok(());
    }
    let rk = keys.hash("rk", Tbl::Meta as u8, &name);
    let b = keys
        .seal(
            Tbl::Meta as u8,
            &rk,
            &[],
            hex(&manifest_of(&rows)).as_bytes(),
        )
        .map_err(StoreError::Io)?;
    tx.execute(
        "INSERT OR REPLACE INTO meta (name, blob) VALUES (?1, ?2)",
        params![name, b],
    )
    .map_err(sql)?;
    Ok(())
}

/// Schema 2 -> 3: every row of format 1 opened and sealed again as format
/// 2 (its group bound), the check row and the label too, the manifests
/// made. A row that does not open: the file is damaged.
fn reseal(keys: &Keys, tx: &Transaction<'_>) -> Result<(), StoreError> {
    type Row = (u8, Vec<u8>, Vec<u8>, Vec<u8>);
    let rows: Vec<Row> = {
        let mut st = tx
            .prepare("SELECT tbl, grp, rk, blob FROM items")
            .map_err(sql)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?
    };
    let mut groups = BTreeSet::new();
    for (tbl, grp, rk, blob) in rows {
        let p = keys
            .open_v1(tbl, &rk, &blob)
            .map_err(|_| damaged("a row of the old format did not authenticate"))?;
        let b = keys.seal(tbl, &rk, &grp, &p).map_err(StoreError::Io)?;
        tx.execute(
            "UPDATE items SET blob = ?1 WHERE tbl = ?2 AND rk = ?3",
            params![b, tbl, rk],
        )
        .map_err(sql)?;
        let t = Tbl::ALL
            .into_iter()
            .find(|t| *t as u8 == tbl)
            .ok_or_else(|| damaged("a row of no known table"))?;
        groups.insert((t, grp));
    }
    let metas: Vec<(String, Vec<u8>)> = {
        let mut st = tx.prepare("SELECT name, blob FROM meta").map_err(sql)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql)?
            .collect::<Result<_, _>>()
            .map_err(sql)?
    };
    for (name, blob) in metas {
        let rk = keys.hash("rk", Tbl::Meta as u8, &name);
        let p = keys
            .open_v1(Tbl::Meta as u8, &rk, &blob)
            .map_err(|_| damaged("a meta row of the old format did not authenticate"))?;
        let b = keys
            .seal(Tbl::Meta as u8, &rk, &[], &p)
            .map_err(StoreError::Io)?;
        tx.execute(
            "UPDATE meta SET blob = ?1 WHERE name = ?2",
            params![b, name],
        )
        .map_err(sql)?;
    }
    for (t, g) in groups {
        write_manifest(keys, tx, t, &g)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d =
            buddy_fake::scratch::shared(format!("buddy-cache-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        crate::fsperm::private_dir(&d).unwrap();
        d.join("x.db")
    }

    fn master() -> Master {
        Master::from_bytes(&[1u8; 32]).unwrap()
    }

    #[test]
    fn rows_round_trip_and_the_key_is_checked() {
        let p = tmp("rt");
        let m = master();
        let mut s = Store::open(&p, "dev", &m).unwrap();
        assert_eq!(s.version(), SCHEMA);
        s.put(Tbl::Contact, "1", None, &"Ada").unwrap();
        s.put_all(
            Tbl::Message,
            [
                ("sms:1".to_owned(), Some("t:5".to_owned()), &"a"),
                ("sms:2".to_owned(), Some("t:5".to_owned()), &"b"),
                ("sms:3".to_owned(), Some("t:6".to_owned()), &"c"),
            ],
        )
        .unwrap();
        let mut g: Vec<String> = s.group(Tbl::Message, "t:5").unwrap();
        g.sort();
        assert_eq!(g, ["a", "b"]);
        assert_eq!(
            s.get::<String>(Tbl::Contact, "1").unwrap().as_deref(),
            Some("Ada")
        );
        assert_eq!(s.count(Tbl::Message).unwrap(), 3);
        // a message moves to another conversation: both groups stay sound
        s.put(Tbl::Message, "sms:2", Some("t:6"), &"b").unwrap();
        let mut g6: Vec<String> = s.group(Tbl::Message, "t:6").unwrap();
        g6.sort();
        assert_eq!(g6, ["b", "c"]);
        assert_eq!(s.group::<String>(Tbl::Message, "t:5").unwrap(), ["a"]);
        s.delete_group(Tbl::Message, "t:5").unwrap();
        assert_eq!(s.count(Tbl::Message).unwrap(), 2);
        assert_eq!(s.all::<String>(Tbl::Message).unwrap().len(), 2);
        drop(s);
        // the same key opens it again; another does not
        assert!(Store::open(&p, "dev", &m).is_ok());
        let other = Master::from_bytes(&[2u8; 32]).unwrap();
        assert_eq!(
            Store::open(&p, "dev", &other).err(),
            Some(OpenError::WrongKey)
        );
        assert_eq!(Store::open(&p, "dev2", &m).err(), Some(OpenError::WrongKey));
    }

    /// A row moved into another table of the same shape (a message into
    /// Google Messages' messages) does not open there.
    #[test]
    fn a_row_moved_to_another_table_does_not_open() {
        let p = tmp("moved");
        let mut s = Store::open(&p, "dev", &master()).unwrap();
        s.put(Tbl::Message, "sms:1", None, &"secret").unwrap();
        s.raw()
            .execute_batch("UPDATE items SET tbl = 7 WHERE tbl = 2")
            .unwrap();
        assert!(matches!(
            s.all::<String>(Tbl::BugleMessage),
            Err(StoreError::Damaged(_))
        ));
    }

    /// A row rolled back to an older blob of itself, a row deleted, a row
    /// copied in, a whole group deleted: each told.
    #[test]
    fn rollback_deletion_and_insertion_are_told() {
        for how in ["rollback", "delete", "insert", "group"] {
            let p = tmp(&format!("roll-{how}"));
            let mut s = Store::open(&p, "dev", &master()).unwrap();
            s.put(Tbl::Contact, "1", None, &"OLD").unwrap();
            let old: Vec<u8> = s
                .raw()
                .query_row("SELECT blob FROM items WHERE tbl = 3", [], |r| r.get(0))
                .unwrap();
            s.put_all(
                Tbl::Contact,
                [
                    ("1".to_owned(), None, &"NEW"),
                    ("2".to_owned(), None, &"TWO"),
                ],
            )
            .unwrap();
            s.put(Tbl::Message, "sms:1", Some("t:1"), &"m").unwrap();
            match how {
                "rollback" => {
                    s.raw()
                        .execute(
                            "UPDATE items SET blob = ?1 WHERE tbl = 3 AND rk = (SELECT rk FROM items WHERE tbl = 3 AND blob != ?1 ORDER BY rk LIMIT 1)",
                            params![old],
                        )
                        .unwrap();
                    // (only the rolled-back row may have changed)
                }
                "delete" => {
                    s.raw()
                        .execute_batch(
                            "DELETE FROM items WHERE tbl = 3 AND rk = (SELECT rk FROM items WHERE tbl = 3 LIMIT 1)",
                        )
                        .unwrap();
                }
                "insert" => {
                    s.raw()
                        .execute_batch(
                            "INSERT INTO items SELECT tbl, grp, x'00112233445566778899aabbccddeeff', blob FROM items WHERE tbl = 3 LIMIT 1",
                        )
                        .unwrap();
                }
                _ => {
                    s.raw()
                        .execute_batch("DELETE FROM items WHERE tbl = 2")
                        .unwrap();
                }
            }
            let r = if how == "group" {
                s.group::<String>(Tbl::Message, "t:1").map(|_| ())
            } else {
                s.all::<String>(Tbl::Contact).map(|_| ())
            };
            assert!(matches!(r, Err(StoreError::Damaged(_))), "{how}: {r:?}");
            if how != "group" {
                let r = s.get::<String>(Tbl::Contact, "2");
                assert!(
                    matches!(r, Err(StoreError::Damaged(_))) || how == "delete",
                    "{how}: get {r:?}"
                );
            }
        }
    }

    /// The SQLite compiled in (its source id, not only its version: a
    /// system SQLite of the same version is told), with its defences on;
    /// load_extension refused as "not authorized" (not a missing file).
    #[test]
    fn sqlite_is_the_one_compiled_in_and_hardened() {
        assert_eq!(rusqlite::version(), "3.54.1");
        // SAFETY: a static NUL-terminated string of the library
        let id = unsafe { std::ffi::CStr::from_ptr(rusqlite::ffi::sqlite3_sourceid()) };
        assert_eq!(id.to_str().unwrap(), SQLITE_SOURCE_ID);
        let p = tmp("ext");
        let s = Store::open(&p, "dev", &master()).unwrap();
        let c = s.raw();
        let e = c
            .query_row("SELECT load_extension('/nonexistent/x')", [], |_| Ok(()))
            .unwrap_err()
            .to_string();
        assert!(e.contains("not authorized"), "{e}");
        assert!(c.db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE).unwrap());
        assert!(
            !c.db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA)
                .unwrap()
        );
        assert!(
            !c.db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER)
                .unwrap()
        );
        // (defensive: the schema can't be written)
        c.execute_batch("PRAGMA writable_schema = ON").unwrap();
        assert!(
            c.execute_batch("UPDATE sqlite_master SET sql = sql")
                .is_err(),
            "the schema is writable"
        );
    }

    /// C9 (l): a group whose rows were all deleted behind the cache's back
    /// is told by `all()` too (its manifest stays).
    #[test]
    fn all_tells_a_group_deleted_whole() {
        let p = tmp("allgroup");
        let mut s = Store::open(&p, "dev", &master()).unwrap();
        s.put(Tbl::Message, "sms:1", Some("t:5"), &"a").unwrap();
        s.put(Tbl::Message, "sms:2", Some("t:6"), &"b").unwrap();
        let g6: Vec<u8> = s
            .raw()
            .query_row(
                "SELECT grp FROM items WHERE tbl = 2 ORDER BY grp LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        s.raw()
            .execute("DELETE FROM items WHERE tbl = 2 AND grp = ?1", params![g6])
            .unwrap();
        assert!(matches!(
            s.all::<String>(Tbl::Message),
            Err(StoreError::Damaged(_))
        ));
    }

    /// A trigger planted in a file with a valid check row: not opened.
    #[test]
    fn other_objects_in_the_file_are_refused() {
        let p = tmp("trigger");
        drop(Store::open(&p, "dev", &master()).unwrap());
        let c = Connection::open(&p).unwrap();
        c.execute_batch("CREATE TRIGGER t AFTER INSERT ON items BEGIN DELETE FROM meta; END;")
            .unwrap();
        drop(c);
        assert!(matches!(
            Store::open(&p, "dev", &master()),
            Err(OpenError::Corrupt(_))
        ));
    }

    /// A folder reached through a link higher up (macOS's /var ->
    /// /private/var, a linked home) opens - SQLite's NOFOLLOW is kept for
    /// the file itself.
    #[cfg(unix)]
    #[test]
    fn a_linked_parent_folder_opens() {
        let p = tmp("linked");
        let real = p.parent().unwrap().to_path_buf();
        let link = buddy_fake::scratch::shared(format!(
            "{}-link",
            real.file_name().unwrap().to_string_lossy()
        ));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let s = Store::open(&link.join("cache").join("x.db"), "dev", &master());
        assert!(s.is_ok(), "{:?}", s.err());
    }

    /// Rows without a key check: not taken as ours.
    #[test]
    fn rows_without_a_check_are_corrupt() {
        let p = tmp("nocheck");
        drop(Store::open(&p, "dev", &master()).unwrap());
        let c = Connection::open(&p).unwrap();
        c.execute_batch("DELETE FROM meta WHERE name = 'check'; INSERT INTO items VALUES (3, x'', x'01', x'02');")
            .unwrap();
        drop(c);
        assert!(matches!(
            Store::open(&p, "dev", &master()),
            Err(OpenError::Corrupt(_))
        ));
    }

    /// A page of the items damaged: quick_check tells it at the open.
    #[test]
    fn quick_check_tells_a_damaged_page() {
        let p = tmp("pages");
        {
            let mut s = Store::open(&p, "dev", &master()).unwrap();
            let rows: Vec<(String, Option<String>, String)> = (0..400)
                .map(|i| (format!("{i}"), None, "x".repeat(300)))
                .collect();
            s.put_all(
                Tbl::Contact,
                rows.iter().map(|(a, b, c)| (a.clone(), b.clone(), c)),
            )
            .unwrap();
        }
        let mut b = std::fs::read(&p).unwrap();
        let pages = b.len() / 4096;
        assert!(pages > 10, "{pages}");
        // a leaf page in the middle: its cell pointers broken
        let at = (pages / 2) * 4096;
        for x in &mut b[at + 8..at + 40] {
            *x = 0xff;
        }
        std::fs::write(&p, &b).unwrap();
        match Store::open(&p, "dev", &master()) {
            Err(OpenError::Corrupt(w)) => {
                assert!(w.contains("quick_check") || w.contains("malformed"), "{w}")
            }
            other => panic!("{:?}", other.err()),
        }
    }

    #[test]
    fn not_ours_is_corrupt_and_newer_is_left_alone() {
        let p = tmp("foreign");
        let c = Connection::open(&p).unwrap();
        c.execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
            .unwrap();
        drop(c);
        let m = master();
        assert!(matches!(
            Store::open(&p, "d", &m),
            Err(OpenError::Corrupt(_))
        ));
        let p = tmp("newer");
        drop(Store::open(&p, "d", &m).unwrap());
        let c = Connection::open(&p).unwrap();
        c.pragma_update(None, "user_version", SCHEMA + 1).unwrap();
        drop(c);
        assert_eq!(
            Store::open(&p, "d", &m).err(),
            Some(OpenError::Newer(SCHEMA + 1))
        );
        let p = tmp("garbage");
        std::fs::write(&p, vec![0x5au8; 8192]).unwrap();
        assert!(
            matches!(Store::open(&p, "d", &m), Err(OpenError::Corrupt(_))),
            "{:?}",
            Store::open(&p, "d", &m).err()
        );
    }

    /// A deleted row's sealed bytes are in no file afterwards (the log is
    /// truncated after deletes).
    #[test]
    fn a_deleted_row_leaves_no_trace_in_the_log() {
        let p = tmp("wal");
        let mut s = Store::open(&p, "dev", &master()).unwrap();
        s.put(Tbl::Contact, "1", None, &"gone").unwrap();
        let blob: Vec<u8> = s
            .raw()
            .query_row("SELECT blob FROM items WHERE tbl = 3", [], |r| r.get(0))
            .unwrap();
        s.replace_all::<String>(Tbl::Contact, []).unwrap();
        for f in files(&p) {
            let b = std::fs::read(&f).unwrap_or_default();
            assert!(
                !b.windows(blob.len()).any(|w| w == blob.as_slice()),
                "{} still holds the deleted row",
                f.display()
            );
        }
    }
}
