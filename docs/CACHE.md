# The local cache (0.3.0)

buddy keeps its own SQLite database per phone, so the Messages tab, the
contacts and the call log show at once and only what is new is read from
the phone. The user's decisions (2026-12-09):

- **Protection:** encrypted; the key in the OS keyring, one key per phone.
  No keyring → **no cache at all**. Privacy mode → no cache. One click
  deletes everything.
- **Contents:** messages (SMS, MMS, RCS), contacts, the call log. Sync is
  incremental: only what is new since the last sync is read.
- **Retention:** until the user deletes it, per phone. Forgetting a phone
  deletes its cache and its key. The cache can be cleared at any time.

Code: `crates/buddy-cache` (published as `axross-buddy-cache`), used by
`src/messages.rs` (the Messages worker), `src/calllog.rs` (the call log)
and the Settings page (Privacy and messages → Local cache).

## 1. Storage

**SQLite through rusqlite 0.43 with SQLite 3.54.1 compiled in**
(`features = ["bundled"]`, no default features). The C file is built by
`cc` with the platform's compiler (MSVC on Windows, clang on macOS, the
zig wrapper here); no system SQLite, no OpenSSL. SQLCipher was not taken:
it needs OpenSSL (or a vendored libcrypto) and its own build on three
systems, for what app-level encryption already gives.

New crates (each reviewed for the gate, `security/cargo_baseline/`):
`rusqlite`, `libsqlite3-sys`, `fallible-iterator`,
`fallible-streaming-iterator` and the build-time `vcpkg` (never used:
`bundled` builds the C file; it is an unconditional build dependency of
libsqlite3-sys). Everything else (ring, serde, zbus, windows-sys,
core-foundation, cc, pkg-config, smallvec, bitflags) is in the lock already.

**App-level encryption of whole rows.** Nothing of a row is stored in the
clear but two keyed hashes and a table number:

```
meta (name TEXT PRIMARY KEY, blob BLOB NOT NULL)
items(tbl INTEGER NOT NULL, grp BLOB NOT NULL, rk BLOB NOT NULL, blob BLOB NOT NULL,
      PRIMARY KEY (tbl, rk)) WITHOUT ROWID
CREATE INDEX items_grp ON items (tbl, grp)            -- schema 2
PRAGMA application_id = 0x42444331 ('BDC1'); PRAGMA user_version = 2
```

- `tbl`: what the row is - 1 conversation (with its sync state), 2
  message, 3 contact, 4 call, 5 chat-copy message, 6 Google Messages
  conversation, 7 Google Messages message, 9 sync state of a source.
- `rk` (row key): HMAC-SHA256(index key, device id ‖ tbl ‖ the row's own
  key, e.g. `sms:123`) cut to 16 bytes. `grp`: the same of the
  conversation a message is in (empty for others) - the one lookup buddy
  needs, "the messages of conversation N", without the conversation's id
  in the file.
- `blob` = `01` ‖ nonce (12 random bytes) ‖ ChaCha20-Poly1305(plaintext),
  associated data `"axross-buddy-cache v1" ‖ device id ‖ tbl ‖ rk`. A row
  copied to another row key, another table or another phone's file fails
  authentication.
- The plaintext is the row as JSON (buddy's own model types: serde),
  padded with spaces to a multiple of 64 bytes (a body's length is not
  told to the byte).
- `meta`: `check` (a known text sealed under the key: a wrong or lost key
  is told from a damaged file), `label` (the phone's model and serial for
  the Settings list - sealed too).

Phone numbers, names, texts, dates, ids of the phone's rows: none in the
clear. What the file tells: how many rows of each kind, how many messages
each (unnamed) conversation has, and sizes in steps of 64 bytes.

**File and folder.** `<data>/axross-android-buddy/cache/<device id>.db`
(`<data>`: `BUDDY_STATE_DIR`, else the user's local data folder, as the
outbox). The folder 0700, the database created 0600 before SQLite opens
it; SQLite gives its `-wal` and `-shm` files the database's mode. On
Windows the folder gets a protected DACL: full control for its owner
(`OW`) and SYSTEM only, nothing inherited. `PRAGMA secure_delete = ON`:
a deleted row's bytes are overwritten.

**Device id.** `SHA-256("axross-buddy-cache\n" ‖ ro.serialno ‖ "\n" ‖
android_id)`, the first 16 bytes in hex: the phone's own serial and its
android_id, as the outbox keys it - never the ADB serial (over Wi-Fi an
address) and never the serial alone (placeholder serials, twins).

## 2. Keys

One random 256-bit key per phone (`ring::rand::SystemRandom`), in the OS
keyring under service `axross-android-buddy`, account `cache-<device id>`:

| OS | Keyring | How |
|---|---|---|
| Linux | Secret Service (GNOME Keyring, KWallet ≥ 5.97, KeePassXC) | D-Bus through zbus (in the lock already: accesskit); session `plain` (the bus is the user's own), item in the `default` collection with attributes `application=axross-android-buddy`, `kind=cache-key`, `device=<id>` |
| Windows | Credential Manager | `CredReadW` / `CredWriteW` / `CredDeleteW` (windows-sys, in the lock), generic credential `axross-android-buddy/cache-<id>`, persisted per user |
| macOS | Keychain | `SecItemCopyMatching` / `SecItemAdd` / `SecItemDelete` (own FFI over core-foundation, in the lock), generic password, accessible when unlocked, this device only |

From the key, HKDF-SHA256 (salt `axross-buddy-cache v1`) derives the
ChaCha20-Poly1305 key (`enc`) and the HMAC key for row keys (`idx`).

- **No keyring** (no Secret Service on the bus, no D-Bus, the call times
  out after 5 s, an OS without one) or a **locked** one: the cache is OFF
  and the Messages tab and Settings say why. There is never a key on disk.
- **Key lost** (the keyring was reset, the entry deleted) or **another
  key**: the `check` row fails → the file is deleted, a new key made, and
  the next sync reads everything again.
- The keyring is only ever called on workers.

## 3. Sync

What the companion offers (protocol 2 revision 5) and how each list is
kept up to date:

| List | Phone side | Incremental rule | Deletes and edits |
|---|---|---|---|
| Conversations | `threads.list` (paged, newest first; `date`, `message_count`) | read whole every time (one call per 250); each conversation's fingerprint `(date, message_count)` compared with the cached one | a conversation missing from a complete listing is deleted with its messages |
| Messages | `messages.list` (cursor, newest first: date, kind, id) | only conversations whose fingerprint changed; pages read newest first **until one reaches a message already cached** | count check: phone's count change ≠ new messages read → the conversation is read again whole and replaced; in the pages read, cached messages missing are deleted and the others overwritten (status edits of recent messages) |
| Contacts | `contacts.list` (offset, by name; no change marker) | shown from the cache at once; read again whole (one call per 500) and replaced | replace |
| Call log | `calls.list` (offset, newest first; `total`) | pages until one reaches a cached call (same id and date) | `total` ≠ cached + new → read whole and replace |
| RCS: chat copy | `chats.list` (ids rising, newest first, `before`) | pages until an id at or below the newest cached | `kept` ≠ cached count → read whole and replace |
| RCS: Google Messages (root) | the user's "Read Google Messages" click: a copy of `bugle_db` | the copy is whole by nature; its conversations and messages replace the cached ones | replace |

The Messages tab shows the cached lists at once ("From cache · last
synced …"), connects, then syncs: the conversation list, then the open
conversation, then every other conversation whose fingerprint changed
(one at a time between clicks; the tab shows "Syncing 12 of 340"). A first
sync of a phone reads every conversation whole once; later ones only
what changed. A conversation opened is served from the cache when it is
complete and its fingerprint is the phone's - no `messages.list` at all.

Reconciliation runs on every conversation listing (at connect, on
Reload, after the phone's `messages.changed`). **Full re-check** (Settings
→ Local cache, or the tab's menu) reads everything again and replaces it.
Known limit: an edit that changes neither a conversation's date nor its
count (a status of an old message) is seen at the next full re-check.

## 4. Lifecycle

- **Privacy mode on:** no reads, no writes; the worker drops its handle.
  Settings and the privacy strip offer to clear the caches.
- **The switch "Keep an encrypted local cache"** (Settings, on by default):
  off → no cache, the same offer.
- **Clear:** per phone, or all phones; each behind a confirmation. Order:
  the key out of the keyring first (what is left of the file is unreadable
  from then on), then the database and its `-wal`, `-shm`, `-journal`.
- **Forget a phone:** Settings → Local cache lists the cached phones (model
  and serial, decrypted on a worker); Forget deletes its cache and its key.
  Forgetting a Wi-Fi phone (Connect over Wi-Fi → Forget) forgets its cache
  too.
- **Schema:** `user_version`; migrations run in a transaction, one step
  each (1 → 2 adds the group index). A file of a newer schema, a foreign
  `application_id`, a failing `PRAGMA quick_check`, SQLite's NOTADB or
  CORRUPT, or a row that fails authentication: the file is deleted and the
  phone read again (it is a cache). The key stays unless it is the cause.

## 5. Concurrency

- Nothing of the cache runs on the GUI thread: the Messages worker, the
  call-log job and a settings job call it (`scripts/check_gui_thread.py`
  flags `buddy_cache::` calls and the keyring's calls outside workers).
- One `Cache` per process holds each phone's open database behind a mutex
  (one connection, one writer); WAL mode, `busy_timeout` 5 s for a second
  process. Clear and Forget close the connection under the same mutex
  before deleting; a worker that held the phone's handle opens again (and
  makes a new key) only through the `Cache`, never with a stale key.

## 6. What is never done

- No key on disk, ever; no fallback when the keyring is missing.
- Nothing of a cached row is logged (counts and the reasons for wipes only).
- The cache is never read or written in privacy mode.
