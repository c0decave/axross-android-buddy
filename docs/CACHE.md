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

**Threat model.** The cache protects the data against offline access to
the file: a backup, a copied or stolen disk without the login secret,
another user of the computer. It does not protect against malware running
as the same user: any process of the user can ask the Secret Service or
Credential Manager for the key (the macOS Keychain's per-app access list
is the strongest of the three), and with GNOME auto-login and an empty
keyring password the key is effectively on disk. Rolling the whole file,
or a whole conversation together with its manifest, back to an older,
consistent copy of the same file is not told (the phone is the truth; the
next sync repairs it - for a conversation its count check reads it whole).
The migration from 0.3.0's first files (format 1) trusts their grouping
once: it was not authenticated before.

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
PRAGMA application_id = 0x42444331 ('BDC1'); PRAGMA user_version = 3
```

- `tbl`: what the row is - 1 conversation (with its sync state), 2
  message, 3 contact, 4 call, 5 chat-copy message, 6 Google Messages
  conversation, 7 Google Messages message, 9 sync state of a source.
- `rk` (row key): HMAC-SHA256(index key, device id ‖ tbl ‖ the row's own
  key, e.g. `sms:123`) cut to 16 bytes. `grp`: the same of the
  conversation a message is in (empty for others) - the one lookup buddy
  needs, "the messages of conversation N", without the conversation's id
  in the file.
- `blob` = `02` ‖ nonce (12 random bytes) ‖ ChaCha20-Poly1305(plaintext),
  associated data `"axross-buddy-cache v2" ‖ format ‖ device id ‖ tbl ‖ rk
  ‖ grp` (each length-prefixed). A row copied to another row key, another
  table, another conversation or another phone's file fails
  authentication. Format 1 (no group bound; 0.3.0's first files) is read
  once, by the migration to schema 3, and sealed again.
- **Manifests:** each manifest group - a conversation's messages, one of
  64 buckets of conversation rows (by id), or a table's rows without a
  group (contacts, calls, ...) - has a sealed `meta` row `m:<tbl>:<grp>`
  holding the SHA-256 of its row keys and of each row's blob, written in
  the same transaction. A row rolled back to an older blob of itself, a
  row deleted, copied in or moved to another group is told at the next
  read of its group: the file is reported damaged and deleted. What a
  manifest can't tell: a **whole group** put back to an older state of
  itself (its rows and its manifest together), or deleted with its
  manifest - one conversation's messages, or one bucket of conversation
  rows, as they were or gone; the next sync reads them again from the
  phone. Reading or writing a conversation row checks its bucket, not the
  whole table: a first sync of thousands of conversations stays linear. A
  window re-read writes only the messages that changed.
- The plaintext is the row as JSON (buddy's own model types: serde),
  padded with spaces to a multiple of 64 bytes (a body's length is not
  told to the byte).
- `meta`: `check` (a known text sealed under the key: a wrong or lost key
  is told from a damaged file), `label` (the phone's model and serial for
  the Settings list - sealed too), the manifests.
- The cached types read fields added later as their defaults
  (`#[serde(default)]`): an upgrade that adds a field never wipes a cache.

Phone numbers, names, texts, dates, ids of the phone's rows: none in the
clear. What the file tells: how many rows of each kind, how many messages
each (unnamed) conversation has, and sizes in steps of 64 bytes.

**File and folder.** `<data>/axross-android-buddy/cache/<device id>.db`
(`<data>`: `BUDDY_STATE_DIR`, else the user's local data folder, as the
outbox), beside a lock file `<device id>.lock`.

- Unix: the folder 0700, checked with lstat to be a folder (never a link)
  owned by this user; the database created 0600 (`O_NOFOLLOW`) before
  SQLite opens it with `SQLITE_OPEN_NOFOLLOW`; SQLite gives its `-wal` and
  `-shm` files the database's mode; an existing file of a looser mode is
  made 0600.
- Windows: the folder's owner is set to this user (the process token's
  SID - an elevated start would otherwise make it the Administrators
  group's) and its DACL to this user and SYSTEM, protected (nothing
  inherited). A folder whose owner can't be set is refused with a message.
- **One process per phone:** the lock file is held (`File::try_lock`)
  while the file is open; another window gets no cache for that phone
  while it is held. That window tries again after 1 s, then 2, 4, ... up
  to every 30 s - only the lock (the phone's id is read once, the keyring
  is asked only once the lock is taken), logged once, never in privacy
  mode - and fills the cache once it opens.
  A handle whose file was deleted or replaced by another process (device
  and inode compared) goes stale.
- **SQLite hardened:** `SQLITE_DBCONFIG_DEFENSIVE` on, `TRUSTED_SCHEMA`,
  triggers and views off, extension loading off (libsqlite3-sys compiles
  it in; SQL's `load_extension()` answers "not authorized"); the file
  must hold exactly buddy's tables and indexes (a planted trigger or view:
  refused). The SQLite linked is checked by its source id in the tests.
- **Deletes:** `secure_delete` overwrites deleted rows in the database
  file; after every delete the log is checkpointed and truncated
  (`wal_checkpoint(TRUNCATE)`, `journal_size_limit = 0`), and on close.
  What the file system keeps of freed blocks is out of reach: the real
  deletion is Clear and Forget, which delete the key first.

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
| macOS | Keychain | `SecItemCopyMatching` / `SecItemAdd` / `SecItemDelete` (own FFI over core-foundation, in the lock), generic password, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` where the keychain takes it |

From the key, HKDF-SHA256 (salt `axross-buddy-cache v1`) derives the
ChaCha20-Poly1305 key (`enc`) and the HMAC key for row keys (`idx`).

- **No keyring** (no Secret Service on the bus, no D-Bus, the call times
  out after 5 s, an OS without one) or a **locked** one: the cache is OFF
  and the Messages tab and Settings say why. There is never a key on disk.
  After such a failure the keyring is asked again only on the user's
  Reload, never at each connect.
- **Secret Service:** items carry `xdg:schema`
  `io.github.c0decave.AxrossAndroidBuddy.CacheKey`. A search that finds
  nothing while any collection is locked is "locked", never "no key"
  (KeePassXC and KWallet hide a locked database's items). Several items
  for one phone (one left in another collection): each is tried against
  the file's check row; the one that opens it is used.
- **macOS:** the item is stored with
  `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`. Without the
  data-protection keychain (it needs an entitlement this program lacks)
  the item lives in the file-based login keychain, where that attribute
  is not guaranteed to be enforced; what holds is the login keychain's own
  protection - this Mac's, locked with the login, never synced to iCloud,
  with a per-app access list. A keychain that refuses the attribute
  (`errSecParam`) gets the item without it: that is logged as a warning
  and said in Settings → Local cache ("the login keychain did not take the
  this-device-only attribute") - for the run in which the key was stored;
  the attribute is not read back from an existing item, so a later run
  does not say it again (the item stays as it was stored).
- **Key lost** (the keyring was reset, the entry deleted) or **another
  key**: no key opens the file → a new key is made and **stored first**;
  only once the keyring took it is the old file deleted and the phone read
  again. A keyring that refuses the new key leaves the file as it is - no
  wipe, no wipe loop.
- The keyring is only ever called on workers.

## 3. Sync

What the companion offers (protocol 2 revision 5) and how each list is
kept up to date:

| List | Phone side | Incremental rule | Deletes and edits |
|---|---|---|---|
| Conversations | `threads.list` (paged, newest first; `date`, `message_count`) | read whole every time (one call per 250); each conversation's fingerprint `(date, message_count)` compared with the cached one; only rows that changed are written | a conversation missing from a complete listing is marked, and deleted with its messages only when a **later** complete listing at least 30 s after lacks it too (a conversation skipped while the pages moved); a listing of **half** the kept conversations **or less** is first read as a partial one (nothing marked) until a listing of the same length 30 s or more later agrees; a listing of **none** while conversations are kept is never taken as a delete (a permission taken away, another profile, a companion fault) - only the user's Full re-check does |
| Messages | `messages.list` (cursor, newest first: date, kind, id) | only conversations whose fingerprint changed; pages read newest first **until one reaches a message already cached** | count check: phone's count change ≠ new messages read → the conversation is read again whole and replaced; in the pages read, cached messages missing are deleted and the others overwritten (status edits of recent messages) |
| Contacts | `contacts.list` (offset, by name; no change marker) | shown from the cache at once; read again whole (one call per 500) and replaced | replace - a read of **half or less** (of the last confirmed length: a list shrinking read after read is not halved again and again) only when a read of the same length 30 s or more after the first agrees; a read of **none** only on the user's Full re-check. Held back, the kept contacts are shown and the strip says "kept from the cache: contacts: the phone listed N of M kept" |
| Call log | `calls.list` (offset, newest first; `total`) | pages until one reaches a cached call (same id and date); above the cap (100 000) the newest are kept and it stays incremental | `total` ≠ last total + new → read whole; a whole read that is not `total` long changes nothing; a whole read far shorter than kept (the contacts' rule, the shell's read too) is held back on the program's reads - the kept calls shown with "kept from the cache: the phone listed N calls of M kept" - and taken on the user's **Read again** |
| RCS: chat copy | `chats.list` (ids rising, newest first, `before`) | pages until an id at or below the newest cached (cap 5000, as the tab) | `kept` ≠ last kept + new → read whole and replace (the contacts' guards; held back, the strip says so) |
| RCS: Google Messages (root) | the user's "Read Google Messages" click: a copy of `bugle_db` | the copy is whole by nature; its conversations and messages replace the cached ones | replace - every read here is the user's own click, so it is taken as it is, even far shorter than the kept one (the click is the confirmation) |

The Messages tab shows the cached lists at once ("From cache · last
synced …"), connects, then syncs: the conversation list, then the open
conversation, then every other conversation whose fingerprint changed
(one at a time between clicks; the tab shows "Syncing 12 of 340"). A first
sync of a phone reads every conversation whole once; later ones only
what changed. A conversation opened is served from the cache when it is
complete and its fingerprint is the phone's - no `messages.list` at all.

Reconciliation runs on every conversation listing (at connect, on
Reload, after the phone's `messages.changed`). On every change and Reload
the **open conversation's newest page (50) is read again** whatever its
fingerprint: a status, read or delivery change moves neither date nor
count. A conversation whose read fails stays marked: the strip says "N
conversations not synced", "last synced" keeps its time, and opening it
reads it from the phone. **Full re-check** (Settings → Local cache) reads
everything again and replaces it. Known limit: an edit deep in an old
conversation that moves neither date nor count is seen at the next full
re-check.

## 4. Lifecycle

- **Privacy mode on, or the switch off:** every privacy switch (Settings,
  the palette and its shortcut, the Messages tab's) blocks the cache **at
  the instant it is switched** (`App::set_privacy`, `Cache::block`,
  lock-free); the frame's drawing begins and ends with the same check, and
  every frame sets it again. The cache itself then refuses every read,
  write and keyring call, closes the open files at their next use -
  without the closing checkpoint, so nothing on disk changes - and opens
  nothing - whatever tab is shown, for every phone's worker and for the
  call-log and RCS jobs already running. An open that waits for the
  keyring (a Keychain dialog, a slow D-Bus) checks the block again when
  the keyring answers, before a key is stored, before a file is made or
  migrated and before the label is written: nothing is created once
  privacy mode is on, and the keyring is not called again once the block
  is seen - not even to take out a key it was storing as the switch came
  (that key, stored before the switch, opens no file: no file is made
  with it; the next open outside privacy mode uses it).
  Settings lists the phones by their file names only (hashes, sizes): no
  label is decrypted, no keyring asked. Clear and Forget, explicit acts,
  still delete (keys and files) - and nothing is made again meanwhile.
- **The switch "Keep an encrypted local cache"** (Settings, on by default).
- **Clear every phone's cache:** behind a confirmation that says it is
  filled again at the next sync while the cache is on; **Clear and turn
  the cache off** stops that. Order: the key out of the keyring first
  (what is left of the file is unreadable from then on), then the database
  and its `-wal`, `-shm`, `-journal` and lock.
- **Forget a phone:** Settings → Local cache lists the cached phones;
  Forget deletes its cache and its key, and the phone's cache is not made
  again this run - even while it stays connected - until the phone or its
  companion connects anew (a new Messages worker: "Connect to the
  companion", a reinstall) or the switch is turned on again. Forgetting a Wi-Fi phone (Connect
  over Wi-Fi → Forget) forgets its cache by its cache id (noted when its
  cache was opened) - never by a serial, which twins may share.
- **Schema:** `user_version`; migrations run in a transaction, one step
  each (1 → 2 adds the group index, 2 → 3 seals every row again with its
  group bound and writes the manifests). A foreign `application_id`,
  other objects in the file, a failing `PRAGMA quick_check`, SQLite's
  NOTADB or CORRUPT, a row or manifest that fails: the file is deleted and
  the phone read again (it is a cache); the key stays. A file of a
  **newer** schema (a newer buddy's) is left alone: no cache for that
  phone in this build.

## 5. Concurrency

- Nothing of the cache runs on the GUI thread: the Messages worker, the
  call-log job and a settings job call it (`scripts/check_gui_thread.py`
  flags `buddy_cache::` calls and the keyring's calls outside workers).
- One `Cache` per process holds each phone's open database behind a mutex
  (one connection, one writer) and its lock file (one process). Clear and
  Forget close the connection under the same mutex before deleting; a
  worker that held the phone's handle opens again only through the
  `Cache`, never with a stale key.

## 6. What is never done

- No key on disk, ever; no fallback when the keyring is missing.
- Nothing of a cached row is logged (counts and the reasons for wipes only).
- The cache is never read or written in privacy mode.
