# Messages, contacts, backup

Part of the [full README](README-full.md#messages-and-contacts).

## Contents

[Messages and contacts](#messages-and-contacts) · [RCS chats](#rcs-chats) · [Sending](#sending) ·
[Backup](#backup): [Media](#media) · [Messages & contacts export](#messages--contacts-export) ·
[Call log](#call-log)

## Messages and contacts

Through the companion; every read runs page by page on a worker.

- **Loading:** up to 5,000 conversations, 10,000 contacts and 5,000 messages per conversation ("Load
  older messages" at the top); beyond that the tab says how many of how many.
  - **Reload** (or **Connect now**) reads again, as does a permission granted with **Grant … over
    ADB** (each missing permission has a card; **Grant all**).
- **What shows:** every list says when it is loading or empty. MMS parts show as `[picture]` /
  `[attachment: name]`, times in UTC.
  - Only what Android lets a non-default SMS app read: no drafts, queued or failed messages.
  - Messages whose thread id names no conversation are listed on their own.
- **Why are messages missing?** (companion 0.3.0): a card with counts only (never texts or numbers):
  - what the phone has ("On the phone: 5100 SMS, 250 MMS in 120 conversations") and what is shown;
  - why the rest can't be read: restricted views for non-default SMS apps (since Android 6), Android
    14's filter by SIM and profile, a READ_SMS app-op set to "ignore", delivery reports,
    conversations with nothing in the store;
  - with Google or Samsung Messages as SMS app it opens itself: **RCS likely**.
- **Contacts:** a name or number opens its conversation (numbers compared as Android does: `+49 151 …`
  and `0151 …` are one) or starts a new message; a number from several accounts is listed once.
  - A group reply goes as one SMS per member, never a group MMS (the question says how many).
- **Privacy mode** hides numbers, names and texts, with a strip "Privacy mode is on: names, numbers
  and texts are hidden" and **Show them** (Messages tab and the notification mirror). One switch for
  every phone, kept.
- An error stays until the same request works or you hide it (×); a request while not connected is
  answered, never dropped.

### RCS chats

`Show:` above the conversations; read-only.

| Source | What |
|---|---|
| **Chat copy (RCS, from notifications)** | with the companion switch "Keep a copy of new chat messages for the computer" (off by default), it keeps what Google and Samsung Messages' notifications show - from then on, at most 5,000 messages and 30 days, encrypted on the phone, deleted when the switch goes off. Shown by title. |
| **Google Messages (root)** | only on that click and its question, `bugle_db` and its log are copied with `su` into a private folder on the phone, pulled, read and deleted (phone and here, also when stopped; a cut cable's leftover goes at the next connect). RCS, SMS and MMS together, marked `[chat]`, `[SMS]`, `[MMS]`, in memory until the program ends. Only read, never written; attachments named only. |

### Sending

- Every send asks first, one question for every path.
- Written to disk before it goes, kept until the phone says how it went; once sent or delivered its
  text and numbers are dropped (see SECURITY.md).
- A lost answer shows **?** and keeps the text until the phone is asked again; never sent twice (each
  send has its own `client_ref`).
- "Not sent" only with proof (an error answer, nothing written, or the phone's send store showing it
  was never accepted - no clock involved); only then "Send again", which asks.
- A process killed mid-send and two windows on one phone are tested.

## Backup

Three views (0.2.0).

### Media

Photos and videos to a folder here, verified and incremental.

- **Sources:** DCIM, Pictures/Screenshots, Movies, WhatsApp (`Android/media/com.whatsapp/…` and the
  older `WhatsApp/Media`), WhatsApp Business, Signal and Telegram, looked for on each connect ("not on
  this phone" where missing); any shared-storage folder can be added (`/sdcard/…` only).
  - Folders resolved on the phone first: two names for one folder count once, a folder inside another
    goes with the outer one. Hidden files and folders are left out.
- **Layout:** `<folder>/<model> <id>/<source>/<path on the phone>`, or
  `<source>/<year>/<year-month>/<name>` by the file's date (UTC).
- **Incremental:** a manifest per phone (`.buddy-backup/manifest.jsonl`, 0600) keeps path, size, time
  and SHA-256: a later run copies only new, changed (beside the old copy: `IMG_1 (2).jpg`) or missing
  files.
  - Nothing here is deleted or overwritten; a file deleted on the phone stays.
  - A file already in a copy's place is hashed: the same is taken, another one stays and the phone's
    goes beside it.
- **Verified:** every copy is read back and its SHA-256 compared with the phone's `sha256sum` before it
  enters the manifest; a mismatch is removed and copied next run. Part files (`.buddy-part-…`), put in
  place only while the name is free.
- **Runs:** **What would be copied** plans without copying; **Back up now** shows progress, speed,
  time left and **Cancel**. An interrupted run resumes (**Resume the backup**). **Run when this phone
  connects** (off by default): once per connect.
- The phone is only read (sync, `sha256sum`, `readlink -f`, `stat`).

### Messages & contacts export

An export through the companion into `<folder>/<model> <id>/export-<date>-<time>/` (0700, files 0600):

| File | What |
|---|---|
| `sms-backup.xml` | "SMS Backup & Restore" format, MMS with parts and data |
| `messages.csv`, `messages.html` | the HTML by conversation, no script |
| `contacts.vcf`, `contacts.csv` | vCard 3.0 or 4.0 |
| `attachments/`, `README.txt` | |

- The XML and vCards are read back and counted before it is done.
- What is not in it is listed (with companion 0.3.0's counts: SMS/MMS only the default SMS app gets,
  other SIMs' messages on Android 14+, RCS-only conversations).
- **Restore SMS:** an "SMS Backup & Restore" XML is read, counted and, after your yes, given to the
  companion.
  - Android lets only the default SMS app write: the phone asks, the companion becomes the default
    with that yes, adds only SMS not on the phone yet, and the tab says to make your messaging app the
    default again.
  - MMS are not restored; the SIM is left to the phone.
- **Contacts into the phone:** a .vcf goes to `Download/axross-share` and opens in the Contacts app
  (you confirm the import there); removed on a click, or when over an hour old at the next import or
  connect.

### Call log

Read only.

- Date, kind (incoming, outgoing, missed, rejected, blocked, voicemail, answered elsewhere; video),
  number, name, duration, SIM.
- Filters by kind and SIM, a search, privacy masking, **Export CSV** (as filtered, 0600).
- Read through the companion's `calls.list` (0.3.0; needs READ_CALL_LOG - **Grant READ_CALL_LOG**),
  else `content query --uri content://call_log/calls` (the shell may from Android 12).
- A phone account's id (often the ICCID) is never shown or kept.
