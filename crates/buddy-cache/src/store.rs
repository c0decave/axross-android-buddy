//! One phone's file: SQLite (WAL, secure_delete), a `meta` table and an
//! `items` table of sealed rows (crate::crypto). Schema versions by
//! `user_version`, migrated one step at a time in a transaction; a file
//! that is not ours, of a newer schema, damaged, or whose rows do not open
//! is reported as such - the caller deletes it (it is a cache).

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::crypto::{Keys, Master};

/// `PRAGMA application_id`: "BDC1".
pub const APP_ID: i64 = 0x4244_4331;
/// The schema this build writes.
pub const SCHEMA: i64 = 2;
/// What the `check` row holds (sealed).
const CHECK: &[u8] = b"axross-buddy-cache key check";

/// What a row is (the `tbl` column; part of every row's seal).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Why a file can't be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// The key does not open it (lost, replaced): delete the file.
    WrongKey,
    /// Not ours, newer, or damaged: delete the file.
    Corrupt(String),
    /// The file system refused (no space, no permission).
    Io(String),
}

/// What went wrong with a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// A row did not open (tampered, moved, damaged) or the database said
    /// it is corrupt: the file is not to be trusted.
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

pub struct Store {
    conn: Connection,
    keys: Keys,
    pub path: PathBuf,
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

/// The schema's steps: `STEPS[n]` takes a file from version n to n + 1.
const STEPS: &[&str] = &[
    // 0 -> 1: the tables
    "CREATE TABLE meta (name TEXT PRIMARY KEY, blob BLOB NOT NULL);
     CREATE TABLE items (tbl INTEGER NOT NULL, grp BLOB NOT NULL, rk BLOB NOT NULL,
                         blob BLOB NOT NULL, PRIMARY KEY (tbl, rk)) WITHOUT ROWID;",
    // 1 -> 2: a conversation's messages found by their group key
    "CREATE INDEX items_grp ON items (tbl, grp);",
];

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

impl Store {
    /// The file at `path` (made 0600 when new) opened with `master`.
    pub fn open(path: &Path, device: &str, master: &Master) -> Result<Store, OpenError> {
        crate::fsperm::private_file(path).map_err(|e| OpenError::Io(e.to_string()))?;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(open_err)?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(open_err)?;
        let keys = Keys::new(master, device);
        let mut s = Store {
            conn,
            keys,
            path: path.to_path_buf(),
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
        let tables: i64 = c
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(open_err)?;
        if app == 0 && version == 0 && tables == 0 {
            // (new)
        } else if app != APP_ID {
            return Err(OpenError::Corrupt("the file is not buddy's cache".into()));
        } else if version > SCHEMA {
            return Err(OpenError::Corrupt(format!(
                "the file is of schema {version}, newer than this program's {SCHEMA}"
            )));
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
        if tables > 0 {
            let ok: String = c
                .query_row("PRAGMA quick_check", [], |r| r.get(0))
                .map_err(open_err)?;
            if ok != "ok" {
                return Err(OpenError::Corrupt(format!("quick_check: {ok}")));
            }
        }
        self.migrate(version)?;
        // the key: the check row opens, or the file is someone else's
        let rk = self.keys.hash("rk", Tbl::Meta as u8, "check");
        let have: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT blob FROM meta WHERE name = 'check'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(open_err)?;
        match have {
            Some(b) => match self.keys.open(Tbl::Meta as u8, &rk, &b) {
                Ok(p) if p.starts_with(CHECK) => Ok(()),
                _ => Err(OpenError::WrongKey),
            },
            None => {
                let rows: i64 = self
                    .conn
                    .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
                    .map_err(open_err)?;
                if rows > 0 {
                    return Err(OpenError::Corrupt("rows without a key check".into()));
                }
                let b = self
                    .keys
                    .seal(Tbl::Meta as u8, &rk, CHECK)
                    .map_err(OpenError::Io)?;
                self.conn
                    .execute(
                        "INSERT INTO meta (name, blob) VALUES ('check', ?1)",
                        params![b],
                    )
                    .map_err(open_err)?;
                Ok(())
            }
        }
    }

    fn migrate(&mut self, from: i64) -> Result<(), OpenError> {
        for v in from..SCHEMA {
            let tx = self.conn.transaction().map_err(open_err)?;
            if v == 0 {
                tx.pragma_update(None, "application_id", APP_ID)
                    .map_err(open_err)?;
            }
            tx.execute_batch(STEPS[v as usize]).map_err(open_err)?;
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

    fn seal<T: Serialize>(&self, tbl: Tbl, rk: &[u8], v: &T) -> Result<Vec<u8>, StoreError> {
        let plain = serde_json::to_vec(v).map_err(|e| StoreError::Io(e.to_string()))?;
        self.keys
            .seal(tbl as u8, rk, &plain)
            .map_err(StoreError::Io)
    }

    fn unseal<T: DeserializeOwned>(&self, tbl: Tbl, rk: &[u8], b: &[u8]) -> Result<T, StoreError> {
        let p = self
            .keys
            .open(tbl as u8, rk, b)
            .map_err(|_| StoreError::Damaged("a row did not authenticate".into()))?;
        serde_json::from_slice(&p)
            .map_err(|_| StoreError::Damaged("a row did not read as what it is".into()))
    }

    fn rk(&self, tbl: Tbl, natural: &str) -> [u8; crate::crypto::KEY_LEN] {
        self.keys.hash("rk", tbl as u8, natural)
    }

    fn grp(&self, tbl: Tbl, group: Option<&str>) -> Vec<u8> {
        group
            .map(|g| self.keys.hash("grp", tbl as u8, g).to_vec())
            .unwrap_or_default()
    }

    /// Rows written in one transaction (replacing rows of the same key).
    pub fn put_all<'a, T: Serialize + 'a>(
        &mut self,
        tbl: Tbl,
        rows: impl IntoIterator<Item = (String, Option<String>, &'a T)>,
    ) -> Result<usize, StoreError> {
        let mut sealed = Vec::new();
        for (natural, group, v) in rows {
            let rk = self.rk(tbl, &natural);
            let grp = self.grp(tbl, group.as_deref());
            let blob = self.seal(tbl, &rk, v)?;
            sealed.push((rk, grp, blob));
        }
        let tx = self.conn.transaction().map_err(sql)?;
        {
            let mut st = tx
                .prepare(
                    "INSERT OR REPLACE INTO items (tbl, grp, rk, blob) VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(sql)?;
            for (rk, grp, blob) in &sealed {
                st.execute(params![tbl as u8, grp, &rk[..], blob])
                    .map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)?;
        Ok(sealed.len())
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
        let b: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT blob FROM items WHERE tbl = ?1 AND rk = ?2",
                params![tbl as u8, &rk[..]],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        b.map(|b| self.unseal(tbl, &rk, &b)).transpose()
    }

    fn rows<T: DeserializeOwned>(
        &self,
        tbl: Tbl,
        group: Option<&str>,
    ) -> Result<Vec<T>, StoreError> {
        let raw: Vec<(Vec<u8>, Vec<u8>)> = match group {
            Some(g) => {
                let grp = self.grp(tbl, Some(g));
                let mut st = self
                    .conn
                    .prepare("SELECT rk, blob FROM items WHERE tbl = ?1 AND grp = ?2")
                    .map_err(sql)?;
                st.query_map(params![tbl as u8, grp], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(sql)?
                    .collect::<Result<_, _>>()
                    .map_err(sql)?
            }
            None => {
                let mut st = self
                    .conn
                    .prepare("SELECT rk, blob FROM items WHERE tbl = ?1")
                    .map_err(sql)?;
                st.query_map(params![tbl as u8], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(sql)?
                    .collect::<Result<_, _>>()
                    .map_err(sql)?
            }
        };
        raw.iter().map(|(rk, b)| self.unseal(tbl, rk, b)).collect()
    }

    /// Every row of a table.
    pub fn all<T: DeserializeOwned>(&self, tbl: Tbl) -> Result<Vec<T>, StoreError> {
        self.rows(tbl, None)
    }

    /// The rows of one group (a conversation's messages).
    pub fn group<T: DeserializeOwned>(&self, tbl: Tbl, group: &str) -> Result<Vec<T>, StoreError> {
        self.rows(tbl, Some(group))
    }

    /// Rows deleted by their own keys, in one transaction.
    pub fn delete_all(
        &mut self,
        tbl: Tbl,
        naturals: impl IntoIterator<Item = String>,
    ) -> Result<usize, StoreError> {
        let rks: Vec<_> = naturals.into_iter().map(|n| self.rk(tbl, &n)).collect();
        let tx = self.conn.transaction().map_err(sql)?;
        let mut n = 0;
        {
            let mut st = tx
                .prepare("DELETE FROM items WHERE tbl = ?1 AND rk = ?2")
                .map_err(sql)?;
            for rk in &rks {
                n += st.execute(params![tbl as u8, &rk[..]]).map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)?;
        Ok(n)
    }

    pub fn delete_group(&mut self, tbl: Tbl, group: &str) -> Result<usize, StoreError> {
        let grp = self.grp(tbl, Some(group));
        self.conn
            .execute(
                "DELETE FROM items WHERE tbl = ?1 AND grp = ?2",
                params![tbl as u8, grp],
            )
            .map_err(sql)
    }

    /// A table emptied and filled with `rows`, in one transaction.
    pub fn replace_all<'a, T: Serialize + 'a>(
        &mut self,
        tbl: Tbl,
        rows: impl IntoIterator<Item = (String, Option<String>, &'a T)>,
    ) -> Result<usize, StoreError> {
        let mut sealed = Vec::new();
        for (natural, group, v) in rows {
            let rk = self.rk(tbl, &natural);
            let grp = self.grp(tbl, group.as_deref());
            let blob = self.seal(tbl, &rk, v)?;
            sealed.push((rk, grp, blob));
        }
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute("DELETE FROM items WHERE tbl = ?1", params![tbl as u8])
            .map_err(sql)?;
        {
            let mut st = tx
                .prepare(
                    "INSERT OR REPLACE INTO items (tbl, grp, rk, blob) VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(sql)?;
            for (rk, grp, blob) in &sealed {
                st.execute(params![tbl as u8, grp, &rk[..], blob])
                    .map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)?;
        Ok(sealed.len())
    }

    /// A group emptied and filled with `rows` (all of the group), in one
    /// transaction.
    pub fn replace_group<'a, T: Serialize + 'a>(
        &mut self,
        tbl: Tbl,
        group: &str,
        rows: impl IntoIterator<Item = (String, &'a T)>,
    ) -> Result<usize, StoreError> {
        let grp = self.grp(tbl, Some(group));
        let mut sealed = Vec::new();
        for (natural, v) in rows {
            let rk = self.rk(tbl, &natural);
            let blob = self.seal(tbl, &rk, v)?;
            sealed.push((rk, blob));
        }
        let tx = self.conn.transaction().map_err(sql)?;
        tx.execute(
            "DELETE FROM items WHERE tbl = ?1 AND grp = ?2",
            params![tbl as u8, &grp],
        )
        .map_err(sql)?;
        {
            let mut st = tx
                .prepare(
                    "INSERT OR REPLACE INTO items (tbl, grp, rk, blob) VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(sql)?;
            for (rk, blob) in &sealed {
                st.execute(params![tbl as u8, &grp, &rk[..], blob])
                    .map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)?;
        Ok(sealed.len())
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
        let b = self.seal(Tbl::Meta, &rk, v)?;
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
        b.map(|b| self.unseal(Tbl::Meta, &rk, &b)).transpose()
    }

    /// The tests: a row's raw columns rewritten (a row moved elsewhere).
    #[doc(hidden)]
    pub fn raw(&self) -> &Connection {
        &self.conn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("buddy-cache-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        crate::fsperm::private_dir(&d).unwrap();
        d.join("x.db")
    }

    #[test]
    fn rows_round_trip_and_the_key_is_checked() {
        let p = tmp("rt");
        let m = Master::from_bytes(&[1u8; 32]).unwrap();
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
        s.delete_group(Tbl::Message, "t:5").unwrap();
        assert_eq!(s.count(Tbl::Message).unwrap(), 1);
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
    /// Google Messages' messages, the chat copy's) does not open there.
    #[test]
    fn a_row_moved_to_another_table_does_not_open() {
        let p = tmp("moved");
        let m = Master::from_bytes(&[1u8; 32]).unwrap();
        let mut s = Store::open(&p, "dev", &m).unwrap();
        s.put(Tbl::Message, "sms:1", None, &"secret").unwrap();
        s.raw()
            .execute_batch("UPDATE items SET tbl = 7 WHERE tbl = 2")
            .unwrap();
        assert!(matches!(
            s.all::<String>(Tbl::BugleMessage),
            Err(StoreError::Damaged(_))
        ));
    }

    /// The SQLite compiled in, never a system one (LIBSQLITE3_SYS_USE_PKG_CONFIG
    /// in a build's environment would link that instead: the gate review's
    /// note), and no extension can be loaded by SQL.
    #[test]
    fn sqlite_is_the_one_compiled_in() {
        assert_eq!(rusqlite::version(), "3.54.1");
        let p = tmp("ext");
        let m = Master::from_bytes(&[1u8; 32]).unwrap();
        let s = Store::open(&p, "dev", &m).unwrap();
        assert!(
            s.raw()
                .query_row("SELECT load_extension('/nonexistent/x')", [], |_| Ok(()))
                .is_err()
        );
    }

    #[test]
    fn not_ours_or_newer_is_corrupt() {
        let p = tmp("foreign");
        let c = Connection::open(&p).unwrap();
        c.execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
            .unwrap();
        drop(c);
        let m = Master::from_bytes(&[1u8; 32]).unwrap();
        assert!(matches!(
            Store::open(&p, "d", &m),
            Err(OpenError::Corrupt(_))
        ));
        let p = tmp("newer");
        drop(Store::open(&p, "d", &m).unwrap());
        let c = Connection::open(&p).unwrap();
        c.pragma_update(None, "user_version", SCHEMA + 1).unwrap();
        drop(c);
        assert!(matches!(
            Store::open(&p, "d", &m),
            Err(OpenError::Corrupt(_))
        ));
        let p = tmp("garbage");
        std::fs::write(&p, vec![0x5au8; 8192]).unwrap();
        assert!(
            matches!(Store::open(&p, "d", &m), Err(OpenError::Corrupt(_))),
            "{:?}",
            Store::open(&p, "d", &m).err()
        );
    }
}
