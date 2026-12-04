#!/usr/bin/env python3
"""Makes the SQLite fixtures of src/sqlite.rs's tests, next to this file.

Synthetic content only. Run: python3 -I make_sqlite_fixtures.py
(the WAL's salts are random: the WAL fixture differs at every run; the
tests read the frames' layout from the files, never fixed offsets).
"""

import pathlib
import shutil
import sqlite3
import tempfile

HERE = pathlib.Path(__file__).resolve().parent

# 512-byte pages: usable 512, so a payload of at most 477 bytes stays on
# its page (X = U - 35); a larger one keeps M = 39 or K bytes locally.
PAGE = 512
X = PAGE - 35

INTS = [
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
    9223372036854775807,
    -9223372036854775808,
    -1,
]

MIXED = "Grüße aus München 😀 中文字 ÄÖÜß"
LONG_MIXED = "äöü😀中" * 300  # 3900 bytes of UTF-8: several overflow pages


def fresh(path):
    for s in ("", "-wal", "-shm", "-journal"):
        q = pathlib.Path(str(path) + s)
        if q.exists():
            q.unlink()
    return path


def connect(path):
    c = sqlite3.connect(path, isolation_level=None)
    c.execute(f"PRAGMA page_size={PAGE}")
    c.execute("PRAGMA auto_vacuum=NONE")
    return c


def main_db():
    p = fresh(HERE / "sqlite_main.db")
    c = connect(p)
    c.execute("PRAGMA journal_mode=DELETE")
    c.execute("BEGIN")
    # big: 2000 rows with rowids of 8-byte varints (interior cells of 12
    # bytes), so the tree has three levels on 512-byte pages
    c.execute("CREATE TABLE big(id INTEGER PRIMARY KEY, n INTEGER)")
    c.executemany(
        "INSERT INTO big VALUES (?, ?)", [((i << 50) + i, i % 7) for i in range(1, 2001)]
    )
    c.execute(
        "CREATE TABLE items(id INTEGER PRIMARY KEY, b BLOB, txt TEXT, i INTEGER, r REAL)"
    )
    rows = [
        (1, None, "hello", 0, 1.5),
        (2, b"\x00\x01\x02", MIXED, 1, -2.25),
        (3, None, None, None, None),
        (4, bytes(range(256)) * 12, "after blob", 7, 0.0),
        (5, None, LONG_MIXED, 2, 1e300),
    ]
    rows += [(10 + k, None, f"int{k}", v, None) for k, v in enumerate(INTS)]
    c.executemany("INSERT INTO items VALUES (?, ?, ?, ?, ?)", rows)
    c.execute("ALTER TABLE items ADD COLUMN extra TEXT")
    c.execute("INSERT INTO items VALUES (100, NULL, 'new row', 3, NULL, 'added')")
    # edge: payloads of exactly X bytes (on the page) and X + 1 (overflow):
    # a record of [header length, NULL, text type of 2 bytes] + text
    c.execute("CREATE TABLE edge(id INTEGER PRIMARY KEY, t TEXT)")
    c.execute("INSERT INTO edge VALUES (1, ?)", ("a" * (X - 4),))
    c.execute("INSERT INTO edge VALUES (2, ?)", ("b" * (X - 3),))
    c.execute("INSERT INTO edge VALUES (3, ?)", ("c" * 2000,))
    c.execute(
        'CREATE TABLE "odd table"("a,b" TEXT DEFAULT \'x,(y\' NOT NULL, [c d] '
        "VARCHAR(10, 2), `e` REAL CHECK (e > CAST(0 AS REAL)), f, -- note, g\n"
        "PRIMARY KEY(\"a,b\"))"
    )
    c.execute("INSERT INTO \"odd table\" VALUES ('k', 'cd', 2.5, NULL)")
    c.execute("CREATE TABLE wr(k TEXT PRIMARY KEY, v INTEGER) WITHOUT ROWID")
    c.executemany("INSERT INTO wr VALUES (?, ?)", [(f"k{i}", i) for i in range(5)])
    c.execute("CREATE TABLE seq(id INTEGER PRIMARY KEY AUTOINCREMENT, v TEXT)")
    c.execute("INSERT INTO seq(v) VALUES ('one'), ('two')")
    c.execute("CREATE INDEX items_i ON items(i)")
    c.execute("CREATE VIEW v_items AS SELECT id FROM items")
    c.execute("COMMIT")
    # a deleted range: its pages go to the freelist, their old cells stay
    c.execute("DELETE FROM big WHERE id >= (601 << 50) AND id <= (900 << 50) + 900")
    free = c.execute("PRAGMA freelist_count").fetchone()[0]
    assert free > 0, free
    assert c.execute("SELECT count(*) FROM big").fetchone()[0] == 1700
    c.close()


def utf16_db(name, encoding):
    p = fresh(HERE / name)
    c = connect(p)
    c.execute(f"PRAGMA encoding='{encoding}'")
    c.execute("PRAGMA journal_mode=DELETE")
    c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, s TEXT)")
    c.executemany(
        "INSERT INTO t VALUES (?, ?)",
        [(1, "Grüße"), (2, "😀 emoji"), (3, "中文字"), (4, "ab😀" * 200)],
    )
    c.close()


def wal_db():
    with tempfile.TemporaryDirectory() as d:
        p = pathlib.Path(d) / "w.db"
        c = connect(p)
        c.execute("PRAGMA journal_mode=WAL")
        c.execute("PRAGMA wal_autocheckpoint=0")
        c.execute("BEGIN")
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT)")
        c.executemany("INSERT INTO t VALUES (?, ?)", [(i, f"base-{i}") for i in range(1, 21)])
        c.execute("COMMIT")
        c.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        # transaction 1: inserts, an update, a delete, a new table
        c.execute("BEGIN")
        c.executemany("INSERT INTO t VALUES (?, ?)", [(i, f"wal-{i}") for i in range(21, 26)])
        c.execute("UPDATE t SET v = 'updated' WHERE id = 3")
        c.execute("DELETE FROM t WHERE id = 5")
        c.execute("CREATE TABLE w2(id INTEGER PRIMARY KEY, v TEXT)")
        c.execute("INSERT INTO w2 VALUES (1, 'only in the wal')")
        c.execute("COMMIT")
        # transaction 2: a long text, several frames (its overflow pages)
        c.execute("BEGIN")
        c.execute("INSERT INTO t VALUES (100, ?)", ("x" * 3000,))
        c.execute("COMMIT")
        # (copied while the connection is open: nothing checkpointed)
        shutil.copyfile(p, fresh(HERE / "sqlite_wal.db"))
        shutil.copyfile(str(p) + "-wal", HERE / "sqlite_wal.db-wal")
        c.close()


if __name__ == "__main__":
    main_db()
    utf16_db("sqlite_utf16le.db", "UTF-16le")
    utf16_db("sqlite_utf16be.db", "UTF-16be")
    wal_db()
    for f in sorted(HERE.glob("sqlite_*")):
        print(f.name, f.stat().st_size)
