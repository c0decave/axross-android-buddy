#!/usr/bin/env python3
"""Makes bugle_synthetic.db (+ bugle_synthetic.db-wal): a small, entirely
made-up database in the shape of Google Messages' bugle_db (AOSP
Messaging's schema plus a column rcs_message_id), for crates/buddy-messages'
bugle tests. No real names or numbers: 555 numbers, invented names.

    python3 -I make_bugle_fixture.py   (in this folder)

The base state is checkpointed into the .db; the last transaction (one RCS
message more, one SMS text changed) stays in the -wal, copied while the
connection is still open, so the reader must apply the log to see it.
"""
import os
import shutil
import sqlite3
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SCHEMA = """
CREATE TABLE conversations(_id INTEGER PRIMARY KEY AUTOINCREMENT, sms_thread_id INT DEFAULT(0),
  name TEXT, latest_message_id INT, snippet_text TEXT, sort_timestamp INT DEFAULT(0),
  participant_normalized_destination TEXT, participant_count INT DEFAULT(0));
CREATE TABLE participants(_id INTEGER PRIMARY KEY AUTOINCREMENT, sub_id INT DEFAULT(-2),
  sim_slot_id INT DEFAULT(-1), normalized_destination TEXT, send_destination TEXT,
  display_destination TEXT, full_name TEXT, first_name TEXT);
CREATE TABLE conversation_participants(_id INTEGER PRIMARY KEY AUTOINCREMENT,
  conversation_id INT, participant_id INT);
CREATE TABLE messages(_id INTEGER PRIMARY KEY AUTOINCREMENT, conversation_id INT, sender_id INT,
  sent_timestamp INT DEFAULT(0), received_timestamp INT DEFAULT(0), message_protocol INT DEFAULT(0),
  message_status INT DEFAULT(0), seen INT DEFAULT(0), read INT DEFAULT(0), sms_message_uri TEXT,
  self_id INT);
CREATE TABLE parts(_id INTEGER PRIMARY KEY AUTOINCREMENT, message_id INT, text TEXT, uri TEXT,
  content_type TEXT, width INT DEFAULT(-1), height INT DEFAULT(-1), timestamp INT,
  conversation_id INT NOT NULL);
CREATE INDEX index_messages_sort ON messages(conversation_id, message_status, received_timestamp);
"""
T = 1_764_150_000_000


def build(path):
    db = sqlite3.connect(path)
    db.execute("PRAGMA page_size=1024")
    db.execute("PRAGMA journal_mode=WAL")
    db.execute("PRAGMA wal_autocheckpoint=0")
    db.executescript(SCHEMA)
    # (a column a later version added: rows before it lack it)
    db.execute("ALTER TABLE messages ADD COLUMN rcs_message_id TEXT")
    p = [
        (1, 1, None, None, None, None),  # the phone's own user (a SIM)
        (2, -2, "+15555550101", "+1 555-555-0101", "Ada Example", "Ada"),
        (3, -2, "+15555550102", "+1 555-555-0102", "Bob Sample", "Bob"),
        (4, -2, "+15555550103", "+1 555-555-0103", None, None),
    ]
    db.executemany("INSERT INTO participants(_id, sub_id, normalized_destination, display_destination,"
                   " full_name, first_name) VALUES (?,?,?,?,?,?)", p)
    c = [
        (1, 11, None, "+15555550101", T + 9000),
        (2, 12, None, "+15555550102", T + 8000),
        (3, 0, "Trip \U0001F680", None, T + 7000),
    ]
    db.executemany("INSERT INTO conversations(_id, sms_thread_id, name, participant_normalized_destination,"
                   " sort_timestamp) VALUES (?,?,?,?,?)", c)
    db.executemany("INSERT INTO conversation_participants(conversation_id, participant_id) VALUES (?,?)",
                   [(1, 2), (1, 1), (2, 3), (3, 2), (3, 3), (3, 4)])
    # (id, conv, sender, received, protocol, status, uri, rcs id, texts, attachments)
    m = [
        (1, 1, 2, T + 1000, 0, 100, "content://sms/1", None, ["hello from SMS"], []),
        (2, 1, 1, T + 2000, 0, 1, "content://sms/2", None, ["answer by SMS"], []),
        (3, 1, 2, T + 3000, 0, 100, None, "rcs-3", ["now a chat üö 你好"], []),
        (4, 1, 1, T + 3500, 0, 3, None, None, ["a draft: never listed"], []),
        (5, 1, 2, T + 4000, 1, 100, "content://mms/5", None, ["a picture"], ["image/jpeg"]),
        (6, 2, 3, T + 5000, 3, 100, None, None, ["rcs only " + "long " * 400], []),
        (7, 2, 1, T + 5500, 3, 2, None, None, ["read receipts on"], []),
        (8, 3, 2, T + 6000, 3, 100, None, None, ["group hi"], []),
        (9, 3, 4, T + 6500, 3, 100, None, None, ["from a number without a name"], ["video/mp4"]),
        (10, 99, 2, T + 6600, 0, 100, "content://sms/99", None, ["of no conversation"], []),
    ]
    for (mid, conv, sender, ts, proto, status, uri, rcs, texts, att) in m:
        db.execute("INSERT INTO messages(_id, conversation_id, sender_id, received_timestamp, sent_timestamp,"
                   " message_protocol, message_status, sms_message_uri, rcs_message_id)"
                   " VALUES (?,?,?,?,?,?,?,?,?)", (mid, conv, sender, ts, ts - 10, proto, status, uri, rcs))
        for t in texts:
            db.execute("INSERT INTO parts(message_id, text, content_type, timestamp, conversation_id)"
                       " VALUES (?,?,?,?,?)", (mid, t, "text/plain", ts, conv))
        for a in att:
            db.execute("INSERT INTO parts(message_id, uri, content_type, timestamp, conversation_id)"
                       " VALUES (?,?,?,?,?)", (mid, "content://made.up/part", a, ts, conv))
    # many more messages in conversation 2: interior pages of the messages tree
    for i in range(400):
        mid = 1000 + i
        db.execute("INSERT INTO messages(_id, conversation_id, sender_id, received_timestamp,"
                   " message_protocol, message_status) VALUES (?,?,?,?,?,?)",
                   (mid, 2, 3 if i % 2 else 1, T - 1_000_000 + i, 3, 100 if i % 2 else 2))
        db.execute("INSERT INTO parts(message_id, text, content_type, timestamp, conversation_id)"
                   " VALUES (?,?,?,?,?)", (mid, "bulk %d" % i, "text/plain", T, 2))
    db.commit()
    db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    return db


def main():
    work = tempfile.mkdtemp()
    try:
        path = os.path.join(work, "bugle_db")
        db = build(path)
        # the last transaction stays in the log
        db.execute("INSERT INTO messages(_id, conversation_id, sender_id, received_timestamp,"
                   " message_protocol, message_status, rcs_message_id) VALUES (11, 3, 3, ?, 3, 100, 'rcs-11')",
                   (T + 7000,))
        db.execute("INSERT INTO parts(message_id, text, content_type, timestamp, conversation_id)"
                   " VALUES (11, 'only in the log', 'text/plain', ?, 3)", (T + 7000,))
        db.execute("UPDATE parts SET text = 'hello from SMS, edited in the log' WHERE message_id = 1")
        db.commit()
        shutil.copyfile(path, os.path.join(HERE, "bugle_synthetic.db"))
        shutil.copyfile(path + "-wal", os.path.join(HERE, "bugle_synthetic.db-wal"))
        db.close()
    finally:
        shutil.rmtree(work)


if __name__ == "__main__":
    main()
