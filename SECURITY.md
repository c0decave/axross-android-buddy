# Security and privacy: messenger apps

axross-android-buddy can drive messenger apps (WhatsApp, Signal,
Telegram, Threema, Element, the SMS app) on a phone connected over ADB,
through the axross companion (protocol 2, revision 4). This page says
what it reads, what it keeps, and what it never does. The architecture
and the general security model are in [docs/SPEC.md](docs/SPEC.md); the
companion's side is in its own docs/SECURITY.md.

## The phone's user decides

Every part is behind a switch in the companion app on the phone, off
until the user turns it on there - the program never taps a switch:

| Switch | Gates |
|---|---|
| control | taps, typing, keys (also through `adb shell input`: the switch is read again before keys), opening apps, opening and answering mirrored notifications |
| clipboard | setting the phone's clipboard (paste) |
| clipboard_read | reading the phone's clipboard |
| share | sharing files into apps |
| notifications | seeing the notification mirror, only for the apps ticked there, with notification access given in Settings (acting on one needs control too) |
| keep_awake | keeping the screen on while the computer controls the phone (a wake lock for the session) |

A switch is the user's consent, shown on the phone; it is not a boundary
against a computer the user allowed ADB to (ADB itself is that). When
something is refused because a switch is off, the program offers **Open
the switch on the phone**: the companion app opens at that switch (the
shell's `am start ... --es show_optin <switch>`, which the companion takes
from the shell only and which changes nothing); the user's tap there turns
it on. What was refused is not done later - the user does it again.

## What is never kept or logged

- Typed text, message text, notification titles and texts, clipboard
  contents: never written to a log, a crash report or the settings file.
  Errors shown name what failed, not what was in it.
- The program's log file (`buddy.log`, see [the log](#the-log)) never
  holds message, notification or clipboard text, contact names, phone
  numbers or typed text; serials are hashed; file paths only at trace
  level with `--log-paths` (an error that names a file - an APK refused,
  a file that could not be copied - is written at trace level, the path
  and the rest of its line replaced unless `--log-paths`); other crates'
  lines (egui, ureq, rustls) only at warn and above. A test plants such
  texts, at trace level, and checks every file the program writes.
- The settings file (`settings.json`, 0600) holds: the window's size, the
  theme and the design, the PC folder of the Files tab and of the APK
  browser, the last phone folder the APK browser took an APK from (as
  text), the conflict choice (never "overwrite": that is for a session),
  whether hidden files and the preview are shown, privacy mode, per
  messenger app whether Enter sends, right click as long press, keep the
  screen on, the fastboot program's path, the update check's answer,
  whether it offers pre-releases, and its dates, the companion update's switch and the date of its last check,
  the sound's output device (its id as the system names it - it can
  carry a person's name, "Ada's headphones"; never written to the log),
  volume and "keep playing", the bug report's folder and whether the
  phone's copy is deleted, screen-off, the H.264 switch (OpenH264), the
  "up" row and the APK browser's PC folder, the folders APKs were
  installed from lately (the APK browser's "Recent", at most six on this
  computer and six on the phone - they tell which APKs were installed
  and from where; "Clear recent folders" in that menu forgets them, and
  in privacy mode none are kept or shown) - and, for every phone
  connected over Wi-Fi before (wireless debugging), its **serial** in
  clear, its wireless-debugging GUID (`adb-<serial>-<random>`), its
  model, its **last network address** (`ip:port`: the hint for connecting
  again where the computer has no mDNS, and for "Connect" in the Wi-Fi
  dialog), and whether it reconnects. "Forget" in the Wi-Fi dialog
  removes a phone's entry. The log hashes serials and replaces addresses;
  the settings file keeps them, readable by the user alone. No message,
  number, name, clipboard or typed text, no pairing code or password.
- Google Messages' database (the Messages tab's "Google Messages
  (root)", only on that click and its question, only on a rooted phone):
  `su` copies `bugle_db` and its `-wal` into
  `/data/local/tmp/axross-rcs-<16 random hex>` (umask 077, then given to
  the shell user for `adb pull`; Google Messages' own files are only
  read with `cp`), the copy is pulled into a 0700 folder in this
  computer's temporary folder, the phone's copy is deleted (as the shell
  user, else with `su`), the copy here is read and deleted - also when
  anything fails. What was read stays in memory until the program ends:
  never written, never logged. The reader treats the file as hostile
  (bounded, no `unsafe`, fuzzed).
- The chat copy (`chats.list`) is read from the companion only while its
  switch is on; it is shown, never written here.
- The outbox (`outbox/<phone>/<send>.json`, 0600 in a 0700 folder under
  the state folder) holds a send's text and numbers while it is not done
  - written before it goes, so a send is never lost or sent twice. Once
  the phone reports it sent or delivered, the file keeps only its states
  (the text emptied, the numbers masked); a send not sent, failed or
  uncertain keeps its text (it is shown, and may be sent again). Done
  sends are forgotten 30 days after they were done, sends the phone never
  reported on after 90 days.
- Screenshots, recordings and the phone's clipboard images are saved
  only into the folder the user chose, 0600, named by the phone's hashed
  serial (`screen-phone-1a2b3c4d.png`), never the serial itself. A
  recording made on the phone (`/data/local/tmp/buddy-rec-*.mp4`) is
  pulled and removed when it ends or the view stops; one a cut cable
  left is removed at the next connect (with staged installs,
  `.buddy-install-*`, and the private copies of a root read below).
- A root read's copy on the phone - Google Messages' database
  (`axross-rcs-<16 hex>`) or an app's data (`buddy-data-<16 hex>`) - is
  made under umask 077 in a folder of an unguessable name, given to the
  shell user only to be pulled, and deleted right after, also when the
  read is stopped or the program quits (the clean-up is not cancelled
  with its job). One a cut cable or a crash left is removed at the
  phone's next connect, or with root at the next root read. An app's
  data backup here is the user's alone (0700 folder, 0600 `data.tar`);
  a restore of it checks that the backup is of the app named and that
  every member of its archive stays inside the app's folder (no hard
  links at all, no member through or over a link), and sends
  it straight from the backup, never through the shared temporary
  folder.
- Without a home folder (a service account, a sandbox), the log, the
  settings, the outbox and the fastboot journals go into a folder of
  this run's own (a new random name, 0700) - never a shared
  `/tmp/axross-android-buddy` another user could make first; the log is
  never written through a link planted where it goes. Another phone's
  APKs, on their way to an install, wait in the program's cache folder
  (a new 0700 folder), never in the shared temporary folder.
- The fastboot journals (one per change: the serial and the image's
  path, 0600 in a 0700 folder) of changes that ended are removed after
  30 days.
- The notification mirror is off by default, held in memory while the
  live view runs, cleared when it is turned off or the view stops.
- Privacy mode (the Messages tab's switch, kept) masks numbers, names
  and texts in the Messages tab and the live view's notification mirror,
  and makes the live view's text fields password fields.
- **Backups and exports hold personal data.** The media backup's folder
  (`<folder>/<phone>`, 0700) holds the phone's photos and videos and a
  manifest of their phone paths and SHA-256 (0600). An export's folder
  (0700, every file 0600) holds messages, numbers, contact names and MMS
  attachments, with a README saying so; the call log's CSV (0600) holds
  numbers and names. On Linux and macOS no other user of the computer
  can read them; on Windows they inherit the folder's access rules.
  Anything that copies the folder elsewhere (a cloud sync of the home
  folder, a backup tool) copies personal data: keep them out of synced
  folders, and delete an export when it is no longer needed. Privacy
  mode masks the call log's numbers and names on screen; an export is
  always whole.
- The phone's own data stay where they are: the media backup only reads
  (it never deletes, moves or changes a file on the phone); the export
  and the call log only read through the companion or the shell. The
  backup's log lines are counts only, never a file's name or path; the
  export's and the call log's are counts only.
- The phone account ids of the call log (on many phones the SIM's ICCID)
  are never shown, kept or exported: SIMs are numbered.
- A restore writes SMS into the phone's message store only after a yes
  here and the phone's user's yes on the phone; the companion holds the
  default SMS role only because the user gave it, and the tab says to
  give it back; a restore that stops part way is ended on the companion
  all the same (it then asks for the role to go back). A vCard handed to
  the phone's Contacts app waits in its `Download/axross-share` folder
  (readable by apps with storage access) until removed - on a click, or
  once it is over an hour old at the next import or the next connect of
  the phone; a program that is not run again leaves it there.

- **The Clipboard page** holds clips in memory only and reads nothing
  before it is opened; live is off until switched on. A clip marked
  sensitive (by the phone, or by the program that copied it here) is not
  shown by itself and never sent by live; a password without a mark is a
  clip like any other. Details: [CLIPBOARD](docs/CLIPBOARD.md).

- **Copy path** and Ctrl+C in the file manager put full paths on this
  computer's clipboard, as the user asked; clipboard managers and cloud
  clipboard sync may keep them.
- **The file editor** (0.3.0) never writes a file's bytes or text to the
  log, the settings or a crash report (its jobs are logged by name
  only). Its copies (Copy as hex, Copy as text, Ctrl+C) go to this
  computer's clipboard only when the user copies, at most 1 MiB. It
  writes as ADB's shell user; root (`su`) only when the user chose root
  mode for that file and said yes once more - `su` is looked for with
  `which`, never run to find out. A save goes through a hidden temporary
  file checked by SHA-256 on the phone and renamed over the file: never a
  cut file. It never opens, saves or makes a file - root or not - in the
  phone's identity and radio calibration places (`/efs`, `/persist`,
  `/nvdata`, `/nvcfg`, `/protect_f`/`_s`, `/data/nvram`,
  `/data/vendor/radio`, `/factory`, their `/mnt/vendor/` places) nor in
  `/dev`, `/proc`, `/sys`, `/d`, checked by the path as the phone
  resolves it (in root mode as root resolves it: a link the shell user
  can't follow is followed there, and a path nobody resolves is not
  written); a program is never saved as root. Unsaved bytes of a
  phone that went away are kept in memory only, and written to this
  computer only when the user picks **Save on this computer**.
- The phone's clipboard is read only when the user clicks **Phone
  clipboard → here** (the phone shows a notification for each read): text
  goes into this computer's clipboard, an image into the folder the user
  chose. A clip the phone marks sensitive (`EXTRA_IS_SENSITIVE`, Android
  13's flag, which password managers that use it set) is never sent; a
  clip from an app that does not mark it is sent like any other. This computer's clipboard history or cloud sync may keep
  what is copied there.

## Text goes only where the typing began

With companion revision 4, a typing run is bound to the field focused
when it begins: the companion gives a token for that field and keeps its
node (window and source node), its app and a hash of the conversation
around it (the chat title above the field without its subtitle, the
window's and pane's titles, the field's view-id path and window - never
sent). Every piece of the run, its Enter (the field's own IME action) and
a paste (sent as typing) go with that token; the companion refuses them
unless the focused field is that same node in the same app and
conversation. An editing key (Backspace, Delete, the arrows, Home/End)
never ends the run, and is checked the same way. The gap between the
check and the key, per path:

- **Companion with `input.key`** (0.2.0): the companion makes the edit
  itself right after its check, in one call - no ADB call lies between
  them; what remains is the companion's own step from its check to its
  edit on the phone.
- **Companion with only `input.check`:** checked, then the key goes as
  `adb shell input keyevent` - the gap is one `adb shell input` call,
  tens of milliseconds (Android 12+) to several hundred (Android 8-11);
  a key in that gap lands in whatever field has the focus then (an edit
  in another chat's draft; the next piece is refused).
- **Companion without `input.check`:** the key goes unchecked by ADB and
  the run is held at once.

After a refusal - or a piece that failed in any way (an error, nothing
done) or was dropped because the phone did not answer in time - the rest
of the run is dropped and Enter is held until the user acts on the view
again (a click, a swipe or scroll, an app, Back/Home/Recents, Tab), and
the program says so; no key lets it go. Without the companion a piece
that can't go whole by `adb shell input` is refused whole and holds the
run the same way. What is guaranteed is exactly this check. Two chats
with the same title shown in the same reused view can't be told apart,
nor chats whose app shows no title the companion can read (the view says
so when such a run begins); the title is found by its place, and a bar
or header the companion doesn't recognise as no title may be taken for
it. Text is never typed late either (input carries an expiry: the chaos
review's BUG-15). Without the companion's field check (an older
companion, or "control over ADB" chosen) there is no such guarantee. Password fields are never read, never
typed as keys and never pasted: the companion sets them whole.

## Protected screens (FLAG_SECURE)

Apps that protect a screen - Signal's screen security (on by default),
Telegram's secret chats, WhatsApp's view-once media - show black to every
screen capture. The program detects the black picture, asks the
companion which app is in front, and explains it with what the user can
do in that app's own settings. It never works around it: no root, no
Xposed, no secure-surface tricks, no reading of protected content
through accessibility. Taps and typing still work.

## Files shared into apps

A file goes into the phone's `Download/axross-share` folder (the media
store indexes it, so it is readable there by apps with media access while
it is there), then the app's own share screen is opened with ACTION_SEND
for the user in front, the file's content URI and a read grant; the user
picks the chat there. Shared files are removed after an hour, when the
live view stops, and at the next connect (after an unplug or a crash).
Names are reduced to letters, digits, `.`, `-` and `_`.

## The screen stays on

Only when both the checkbox in the live view and the companion's "Keep
the screen on while the computer controls it" switch (off by default) are
on: the companion holds a wake lock for that connection, renewed while the
view runs and released when the connection ends - an unplug or a crash of
the program included - or after 10 minutes without renewal. No system
setting is changed.

## The modem's hard limits

The Modem tab (docs/MODEM.md) talks AT to a
Pixel's modem as root. Some commands are **never sent, in any mode** -
Research Mode included, a user's catalog file cannot lift it, and no
setting turns it off:

- no IMEI, MEID, serial number or MAC address is ever written (`AT+SNWRITE`,
  `AT+EGMR=1,...`, `AT^PHYNUM`, `AT^CIMEI`, the IMEI-SHA/CPSHA writers, any
  identity-named set form);
- no raw NV write: `AT+GOOGSETNV` is refused in every form (set, exec,
  read and test), wherever it stands in a line; the other vendors' raw NV
  writers (`AT^NVWR`, `AT$QCNV`, ...) as well;
- no factory or boot mode switch: `AT+GOOGSETFTM`'s set and exec forms
  (its read form may run); the devinfo partition is only read (its report
  and a TXT/JSON export are offered), never written, and boot modes are
  never switched.

The automatic connect (Modem tab; on by default, once per phone, only with root and a supported
model) only opens the channel: it sends no command, and every command still passes the gate and
these limits. Run, "Run the category" and profiles use the same path as typing.

A line is checked command by command after the modem's own reading of it
(blanks outside quotes dropped, `;`-separated commands, and runs like
`ATE0+GOOGSETNV=...` split), on the window's side, again on the worker,
and once more right before a byte is written to the channel. Reading
identities (`AT+CGSN`, `AT+GOOGGETIMEISHA`) is fine; their answers are
masked until revealed.

Research Mode is per session and never saved: off at every start and for
a phone that comes back. Destructive commands and USSD codes always ask
(the phone's serial typed, its identity checked again right before the
command goes). A command that changes state is journaled with
identifiers, phone numbers and cell ids masked - never its answer. The
log never holds an IMEI, IMSI, ICCID, a phone number or a cell id; with
privacy mode on, the tab masks them on screen too.

## The phone's screen off

The live view's "Phone screen off" (off by default, docs/SCREEN.md)
runs `axross-adb-display`, a small helper from the companion's release,
with `app_process` as the shell - from the installed companion's APK
where that is a trusted release, else as its jar (see "Helpers run from
the companion's APK" below). A jar is checked against the SHA-256 pinned
in the program before it is pushed and again on the phone (`sha256sum`)
before it runs, deletes its jar as it starts (the program deletes it again
at the end), opens no socket and no file, and takes commands only on the
stdin of the ADB connection that started it. It changes the display's
power, nothing else - which the shell can do anyway. It turns the display
back on when that connection ends (a quit, a crash, the cable), and a
guard process does if the helper itself dies.

## Helpers run from the companion's APK

Since 0.2.2 the three ADB helpers (the phone audio's, the fast mode's
and its views', the screen-off one) are run, where they can be, from the
installed companion's APK instead of a pushed jar
(`CLASSPATH=<its base.apk> app_process / ...Main`, as the shell - the
companion app itself never runs them and declares nothing for them).
That runs the APK's code with the shell's rights, so it is taken only
when all of these hold (src/helper_source.rs):

- `pm path` names one plain `base.apk` of PackageManager's own shape (a
  path the start command single-quotes);
- that file's SHA-256 (on the phone) is a known companion release's - a
  digest pinned in the program, or listed in a release's `SHA256SUMS`
  whose signature verifies with the pinned companion release key - of
  0.4.0 or newer, and not older than the helper's jar this build pins
  (per helper: an older companion's helper is never run once a pin moved
  on for a fix);
- the APK's signing certificate, read back from the phone once per
  digest, is the pinned one (`setup::CERT_SHA256`);
- the digest is not on the deny-list (`helper_source::DENIED_APKS`) - a
  denied release's helpers are run neither from its APK nor as its jar;
- the start command checks the digest again in the same shell command,
  right before `exec app_process`: an APK replaced or moved since the
  check runs nothing (the screen-off helper checks it once more itself
  before its guard starts).

Otherwise - no companion, an older one, any check failing, a helper that
refuses its arguments or speaks another protocol - the helper's pinned
jar is pushed, as before. The window says which way: "helper: from
companion X.Y.Z" or "helper: pushed".

## Quick switches

The Tools tab changes system settings the shell may change (`settings`,
`cmd uimode`, `wm density`, `setprop debug.*`, `svc`, `cmd wifi`,
`cmd bluetooth_manager`, `cmd connectivity`). Commands are built from
fixed words; the only value from the window that reaches the shell is a
number, checked first. The values before buddy's first change are kept
per phone in `switch-journal.json` beside the settings, 0600 - the phone
by its android_id, never its serial; no other data.

## Bug reports

A bug report holds personal data: the phone's system and app logs (which
may hold parts of messages, e-mail addresses, phone numbers), the accounts'
names, recent locations, Wi-Fi networks, Bluetooth devices, installed apps
and processes. The window says so before the button.

- It goes only into the folder chosen in the window, readable by your
  user only (0600 on Linux and macOS; created under a hidden part name and
  renamed when whole). It is **never uploaded** anywhere: the program has
  no code that sends it, and no network access besides the companion's and
  updates' downloads (below).
- Its name carries the phone's hashed serial, not the serial. Its content
  and path on the phone are never logged.
- The phone's own copy (in its bug report folder, readable only by the
  shell and the system) is deleted after the copy by default. A cancelled
  report may still be finished by Android and kept there.
- Only a ZIP from the phone's bug report folder is pulled or deleted; any
  other path the phone names is refused.

## The log

`buddy.log` in the log folder - Linux `$XDG_STATE_HOME/axross-android-buddy/`
(`~/.local/state/axross-android-buddy/`), macOS
`~/Library/Logs/axross-android-buddy/`, Windows
`%LOCALAPPDATA%\axross-android-buddy\logs\` - readable by your user only
(0600), at most five files of 5 MB. It says what happened to connections,
the companion sessions and the jobs (labels only), never what was in them
(see above). **Open the log folder** (the `…` menu) opens it; **Debug log** there,
`--debug`, `--log-level LEVEL` or `BUDDY_LOG=LEVEL` add detail.

`crash.log` beside it (0600, at most two files of 1 MB) holds a line per
start (version, process id, time, platform - no user or host name), each
panic's place and stack but never its text, and the thread dumps of
`kill -USR1 <pid>` and of the GUI-stall watchdog: thread names, the
program's own step names and code addresses - nothing of a phone's, no
typed text, no file contents; the home folder is written as `~`.

## Phone audio

- Off by default, never remembered as on, only while the live view runs;
  the user's tick on this computer starts it. The phone's user is not
  asked on the phone: the helper (`axross-adb-audio`) runs with the
  shell's rights over ADB, as scrcpy's server does - USB debugging, which
  the phone's user allowed for this computer, is the boundary.
- With *keep playing* (Android 13+) Android leaves out apps that refuse
  capture. With *mute*, and always on Android 11 and 12, Android routes
  all of the phone's sound to this computer, those apps' too: the view
  says so at the choice. Never calls, never the microphone.
- The helper is pinned by SHA-256 in this program, checked before every
  push and again on the phone (`sha256sum`) before it runs; it deletes
  its jar at its start, takes only a client with the shell's or root's
  uid on a random abstract socket, and exits when the connection ends.
- Nothing is recorded or kept: the sound passes through a buffer of a
  few hundred milliseconds in memory. Nothing of it is logged; the output
  device's name is not logged either (it can carry a person's name).
- Over Wi-Fi with legacy `adb tcpip`, the sound crosses the network
  unencrypted like everything else (see below); the sound has no
  encrypted path other than a cable.

## The ADB connection

- **The encrypted connection** (a relay through the companion, [how it works](docs/PHONE-NETWORK.md#the-encrypted-connection)):
  adb runs inside the companion's sealed channel to the phone whose key you paired. Only the program's supervisor can
  mark such a device as sealed; it does so after the phone proved the key and the device behind it named the same
  serial number. It needs the phone's own **adb relay** switch, and Stop on the phone holds until you start it again.
  A lost relay never turns into a plaintext connection by itself. Port 5555, where it is used, stays reachable on the
  phone's networks, guarded by adb's own key prompt.

- The adb server must listen on this computer (loopback). If your own
  server is not running, another local user could start one on
  127.0.0.1:5037 first, and the program cannot tell whose server answers:
  file transfers and shell output would go through it. The companion's
  sessions stay safe (the token proves both sides). On a shared computer,
  start your adb server before the program. When none answers, the
  program starts one itself (docs/PHONES.md): `adb start-server` on the
  same loopback port, only when nothing listens, never `kill-server`,
  never a server of another tool restarted. The adb program is taken
  only from the chosen path or the absolute `PATH` entries, the SDK, the
  Homebrew and the usual home folders - never the current folder - and
  run by path, not by a shell, with the one argument `start-server`, the
  port as its only environment change, stdio on null and a 10 s deadline.
  `--no-adb-autostart` or the setting turns it off.
- **What kind of connection it is.** The adb server does not say: a
  wireless-debugging phone it connected itself is listed as
  `adb-<serial>-<random>._adb-tls-connect._tcp`, but `adb connect
  ip:port` lists `ip:port` whether the port is wireless debugging's
  (designed to be encrypted, upgraded inside the transport, invisible in
  the list) or `adb tcpip`'s (plaintext). Anything of a network's shape
  (`:port`, a host name, an address with a zone) is a network transport,
  never a cable - decided by the shape, not by whether it parses as an
  address - and unless something proves otherwise it is **plaintext**
  (src/linksec.rs). The program never calls an adb transport encrypted: it
  says "adb connection, encryption not confirmed" or "not encrypted".
  A plaintext connection shows "not encrypted" in every
  phone's header and list, and each tab that carries private data (the
  screen, typing and the PIN, Messages, Files, backup, installs, the shell)
  asks once per phone and session before it opens; the card offers to pair
  the companion's key first, because that is the one encrypted and
  verified connection on such a link.
- **What TLS does and does not give.** Wireless debugging is designed to
  encrypt, and the phone checks this computer's certificate (pinned at
  pairing); buddy cannot confirm that a given adb connection used it. The
  adb server does not pin the phone's: even a TLS transport would not prove
  to this computer that the other end is its phone (docs/PHONES.md; this could
  not be re-checked against platform-tools where this was written - the
  documentation and the adb source are the evidence). A serial number is
  public and the hash of an Android ID is something any host that ever
  had a session with the phone knows: they are a consistency check
  against a look-alike, **not an authentication**, and a relay on the
  path (an ARP spoof on a hotspot, a rogue router) passes them. A
  transport that has not passed even that - a typed address, a first
  contact - is shown "not verified" and never changes, or is taken for, a
  remembered phone.
- **The companion's own key** is the authentication that works on any
  transport. The phone's companion holds an ECDSA key in the Android
  Keystore; this program holds one per installation. At a pairing a
  six-digit number is shown on both screens and confirmed on both, and
  each side pins the other's public key. The number cannot be made equal by
  something between the two (review net-2 R1): this program **commits**
  to its nonce (a hash of it, its key and the session's two handshake
  nonces) before it learns the phone's, and reveals it only after the phone
  answered; the phone checks the reveal against the commitment before it
  shows anything, and the number is a hash of the whole transcript. A
  relay therefore has to fix everything it contributes to each side's
  number before it can know that side's - a one-in-a-million chance a try,
  and a pairing that is begun and walked away from, or cancelled before a
  number is shown, counts as a failure: three in a row lock the phone's
  door for ten minutes. Every later session
  runs an authenticated ECDH exchange signed by both keys over the whole
  transcript - including a hash of the phone's `hello` as it was sent - and
  everything after it is AES-256-GCM sealed (docs/COMPANION.md,
  "Authenticated channel"). The companion's token alone
  proves nothing on a plaintext connection - `am startservice --es token`
  crosses it in the clear - which is why the older sentence "the
  companion's protocol authenticates" was wrong for `adb tcpip`: without a
  pinned key it authenticates the token, not the phone.
  **What the pin does and does not refuse, exactly:** a session on a
  transport that this program believes is a phone it holds a pin for - by
  that phone's wireless-debugging name, by its remembered address, or by the
  serial it claims, the first of them that has a pin - is asked for the
  exchange *whatever the phone's hello says it offers*, is checked against
  the pinned key, and is refused when the phone does not answer it, answers
  with another key, or when the hello was changed on the way (it is part of
  what both sides sign). If this program's own key cannot be read, that
  phone is refused too, never talked to in the clear. A transport that is
  *not* believed to be a pinned phone - a new address nobody remembers,
  where a relay also edited the serial - is talked to as any companion is
  and stays "not verified": it reaches no private tab until the user says
  it is theirs (the "Is this your phone?" card). The phone, once paired,
  serves only sealed sessions. What none of this protects: ADB itself
  (files, the shell, installs, the PIN dialog's `input`), and the helper jars
  of the fast mode and the views, which keep their own sockets - they stay
  readable on a plaintext connection.
  Every page that still runs over adb on a network connection carries the
  mark "Over adb (encryption not confirmed)", also after the companion proved
  its key, because that key secures the companion's channel and not adb
  (docs/PHONE-NETWORK.md, "Which channel carries a page"; the plan to carry
  them over the sealed channel is there too).
- **Which signal says "TLS", and what it does not say** (review net-2 R2;
  the AOSP sources are in docs/PHONE-NETWORK.md). The adb server's list
  carries no transport type: `host:devices-l` has the serial, state,
  product, model, device and transport id, and nothing else. This program
  marks a transport as Wireless-debugging-like when its serial is the
  server's own mDNS-instance form, or when the server's mDNS lists the
  address as a connect service **and** this program's own probe of the
  address got the TLS upgrade (`STLS`) rather than the `AUTH` a plaintext
  port answers with. That is a mark, not a proof of encryption (round 7):
  anyone on the network can announce a name, the adb server reports no TLS
  state and never insists on it, and its TLS client accepts any
  certificate the phone shows (its certificate-verify callback is a bare
  `return 1`, platform-tools `transport.cpp`) - so even where TLS is used
  (it is designed to be) the traffic is hidden from a listener but goes to whoever answered. Over such a transport the
  private tabs ask "Is this your phone?" first, unless this program
  verified the phone (a known phone's checks) or the companion proved its
  pinned key on it.
- Over a Bluetooth network the phone's link-layer address (its Bluetooth
  address, shown by the neighbour table) is kept and held to; on any
  network the gateway's, the Wi-Fi's name and the prefix are kept as
  hashes, and a remembered address is tried by itself only there.
  Wireless debugging with pairing (Android 11+) is designed to use TLS
  (buddy cannot confirm it); USB never leaves the cable.
- An APK installed from the phone's shared storage is checked by its
  size, then read by Android's installer: an app with storage access
  could swap the file in between. Android's signature rules limit what a
  swapped APK can be (an update must be signed as the installed app);
  install from a folder only other apps can't write when that matters.
- The computer never taps, types or presses keys on the companion's own
  screen (its switches): those are turned on by the phone's user, on the
  phone. Over raw `adb shell input` this is no boundary against the ADB
  host itself (the companion's docs/SECURITY.md says so).
- **Unlock…** types a PIN or password into the phone's lock screen, or
  draws its pattern, over `adb shell input` - outside the companion and
  its switches, as the lock screen is out of the companion's reach. It is
  a strong capability of the ADB host. What you enter is held for the one
  attempt only (moved out of the dialog's field, its undo history
  removed, overwritten after), never logged, saved or shown; for that
  moment it is a command line in the phone's shell. Nothing is tried
  again by itself, and after two wrong tries the program stops offering
  more for that phone: Android's lockout, and on some phones a wipe after
  a set number of failures, count these tries too. There is no "remember
  the PIN" (it would need the system's keyring; maybe later, as an
  explicit opt-in).

## Network access

The program talks to the adb server on this computer and to nothing on the
network - with these exceptions: the update check, only once you allowed it
([Updates](#updates)), and, each on an explicit click only, the OpenH264
download and the fast mode's helper (below), the Fetch APK tool download
([Fetch APK](#fetch-apk-google-play)), the Magisk wizard's
**Download from GitHub and install** ([Boot and root](#boot-and-root)) and
**Download from
GitHub and install** on the companion card fetches the companion APK from
its GitHub release by its tag
(`https://github.com/c0decave/axross-android-companion/releases/download/v0.5.0/axross-android-companion-0.5.0.apk`).
It goes to github.com and GitHub's download hosts
(`objects.githubusercontent.com`, `release-assets.githubusercontent.com`)
only, over https (redirects elsewhere are not followed), sends nothing but
the request, stops at 64 MB and after its time-outs, and the APK's SHA-256
must be the one pinned in the program before it touches the phone - one
that is not is never installed, and there is no "install anyway". The
checked bytes are kept in memory and streamed to the phone from there (no
file in between); a copy is kept in the user's cache folder (0600, never in
a shared temporary folder). Offline, the APK in the release archive beside
the program covers it; a build without the default `net` feature has no
network code at all.

### Fetch APK (Google Play)

Fetch APK ([design](docs/FETCH_APK_PLAY.md)) adds, on explicit clicks only: the download of
apkeep 1.1.0 from its GitHub release (the same allow-listed hosts, https, the SHA-256 pinned in the
program, shown before the click; nothing is run that is not the pinned file), and the program's own
talk to Google Play - which is apkeep's, not buddy's: buddy has no Google Play code. apkeep runs
from the bytes that were hashed (a sealed in-memory copy on Linux, a private 0700 copy elsewhere),
with a minimal environment and a private HOME, in its own process group, with a time limit; the
Google token sits in the system keyring only and reaches apkeep through standard input, except for the
few seconds of the one-time cookie's exchange, when apkeep's own interface requires it on its command
line (visible to other users of the computer; the page says whether there are any). Every APK it writes
is verified (v2/v3 signature, package, one signer, signer pinned per package) and deleted if anything
fails. It breaks Google Play's terms of service: the page says so and asks once. A build without the
`net` feature cannot download the tool.

Wireless debugging (**Connect over Wi-Fi…**) adds no network access of
the program's own: pairing, mDNS discovery and connections are the adb
server's (`host:pair`, `host:mdns:*`, `host:connect`), asked on loopback.
Pairing makes the phone trust this computer's ADB key; pairing codes and
QR passwords are never logged or saved. `adb tcpip` (for old phones, on a
click, with a warning) leaves the phone listening for ADB on the network
until it restarts - the phone still asks before it trusts another computer.

**H.264 with Cisco's OpenH264…** (the Screen tab), after a notice with
Cisco's licence and its own click, downloads Cisco's OpenH264 2.7.0 for
this computer from `https://ciscobinary.openh264.org/` - that host only,
https only, at most 16 MB - checks the `.bz2` and the library in it
against the SHA-256 pinned in the program (the six platforms' pins were
compared with the SHA-256 files Cisco publishes beside its binaries),
keeps the library in the cache folder (0600, in a 0700 folder on Unix),
and checks it again before every load; a library file that is a link, or
that another user could change (its file or folder writable by group or
others, or not the user's own), is not loaded. It decodes the live view's
pictures only; if it fails on a stream, the view goes back to JPEG.
**Get the helper** in the fast mode's notice downloads the fast mode's
helper from the companion's GitHub release (the GitHub rules
above, its own pinned SHA-256).

### Updates

The update check (src/update.rs) is off until the user says yes to the
question at the first start, or asks by hand (**Check for updates…** in the
`…` menu); then at most once a day, at the start, in the background. It
asks `api.github.com/repos/c0decave/axross-android-buddy/releases/latest`
and fetches the release's `SHA256SUMS.sig` and `SHA256SUMS`: only these
hosts and GitHub's download hosts above, over https, redirects followed
one by one to those hosts only, every answer bounded (an archive at most
256 MB), time-outs on every step (the archive: no data for 30 s, or a
limit that grows with its size). Nothing is sent but the requests: no
identifier, no settings, nothing about the phones. The proxy rules below
apply as they do to the companion's download.

A release is offered only when its `SHA256SUMS` is signed (Ed25519) with a
key pinned in the program (`security/release-keys.txt`, compiled in; a
weak key - one of the eight small-order points with either encoding of
its sign, or any non-canonical encoding, for which anyone could forge a
signature - is never used, and with no other key nothing verifies: 0.2.1,
axross-shared release-spec R6, the same for companion updates), it is
strictly newer than the running program (semver's order: a pre-release
just below its release) and no draft - and no pre-release unless the user
turned on "Also offer pre-releases" (then the list of releases,
`releases?per_page=30`, is read and its highest version taken, checked
exactly as a release is). Its
archive's SHA-256 must be the signed one before anything is unpacked; the
new program must run (`--version`) before one rename puts it in place - a
failure leaves the old program as it was. Packaged programs
(`/etc/axross-android-buddy/no-update-check`, or a build without the
feature `updater`) never update themselves.

### Companion updates

The companion app has no internet permission and never updates itself:
this program delivers its updates (src/companion_update.rs). **Check now**
(the Companion tab, "Companion updates") asks
`api.github.com/repos/c0decave/axross-android-companion/releases`, and so
does an automatic check at most once a day - only once you said yes to
update checks. The same hosts, https, redirect, size, time-out and proxy
rules as above; nothing is sent but the requests.

Besides the companion APKs whose SHA-256 is pinned in the program
(`crates/buddy-companion/src/setup.rs`, still trusted as they are), a newer
companion release is installed only when all of these hold: its
`SHA256SUMS` is signed (Ed25519, `SHA256SUMS.sig`) with the companion
release key pinned in the program (`security/companion-keys.txt`, compiled
in; a release build does not compile without it); the version line of
`SHA256SUMS` (`# axross-android-companion X.Y.Z`) names that release; the
APK's SHA-256 is the signed one; the APK's v2/v3 signing certificate is
the pinned one (`setup::CERT_SHA256`, its signature and content digests
checked); it is newer than the companion on the phone (never a downgrade:
`pm install -r`, no `-d`); and the companion on the phone is signed with
the pinned certificate too - otherwise the window says it must be
uninstalled on the phone first, and nothing is done. A verified release is
kept in the cache folder (0700, files 0600) and its signature and files
are checked again before every use. The helpers' jars listed in the
signed `SHA256SUMS` of the companion release on a phone are trusted for
that phone. A release whose signed `SHA256SUMS` the check verified is
known from then on - before anything of it is downloaded - but by its sums
only: a phone with its APK is trusted (the live view, Messages, its
helpers) only once that APK's signing certificate, read back from the
phone, is the pinned one too. Both keys, always: the release key alone
never makes an APK of another certificate a release (0.2.2 confirmation
review, C-3). A release on the program's deny-list is never offered, nor
trusted on a phone. The automatic update is off until it is turned on; it takes a
kept, verified release only, and never while the live view or Messages
uses the companion (it waits until they stop).

### A proxy

The download uses a proxy set in the environment, as many corporate
networks need:

- **Which variables:** the first of `ALL_PROXY`, `all_proxy`,
  `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`, `http_proxy` that holds a
  proxy address is used (an address that cannot be read is skipped). Note
  that `HTTP_PROXY` is used for this https download too. Hosts named in
  `NO_PROXY` / `no_proxy` (comma-separated: a name, `.example.com` or
  `*.example.com`, or `*` for all) go without it. Windows' system proxy
  setting is not read: only the variables.
- **What the proxy sees:** an `http://` or `https://` proxy is asked for a
  tunnel, `CONNECT github.com:443` - and, after GitHub's redirect, one to
  its download host. Every host is checked against the list above before
  the request, so the proxy is never asked for any other host. TLS to
  GitHub runs end to end through the tunnel and is checked against the
  root certificates compiled into the program (Mozilla's, webpki-roots),
  not the system's: a proxy that intercepts TLS with a certificate of its
  own makes the download fail, and the pinned SHA-256 protects the APK
  anyway. The proxy learns the host names and how much data passed, not
  the paths asked for or the APK. A user name and password in the proxy's
  address (`http://user:pass@proxy:3128`) are sent to the proxy (Basic) -
  in clear text to an `http://` proxy.
- **SOCKS** (`socks5://`, `socks4://` …) is not supported by this build:
  with a SOCKS proxy set, the download is refused rather than made around
  it.
- **To turn it off:** start the program with `NO_PROXY=*` (for example
  `NO_PROXY=* axross-android-buddy`), or without the proxy variables.

## The ADB fast mode

**Fast mode over ADB…** is your explicit choice, with a notice each time:
the companion's `axross-adb-mirror` helper (pinned SHA-256, checked before
every push and again with `sha256sum` on the phone) runs for the session
in `/data/local/tmp` with ADB's shell rights. It reads the screen and
injects input without the companion: **the companion's switches and
Android's screen-capture consent do not apply**, and the phone shows no
notice - the view says so while it runs. It listens on an abstract socket
with a random name and takes only a peer with the shell's (or root's)
uid; it deletes its jar once started, the program removes it again at the
end, and nothing is installed or logged.

- **Explicit opt-in, never a fallback:** the fast mode starts only from
  its notice's own button, each time; it is not remembered, and no failure
  of the companion or of H.264 starts it.
- **Shell rights:** the helper can do what `adb shell` can - read the
  screen, inject any input - so it bypasses the companion's phone-side
  switches and consents. Use it only on your own phone; the companion's
  model (the phone's user decides) does not hold while it runs.
- **What it still keeps:** it creates its virtual display without the
  "secure" flag, so protected windows (FLAG_SECURE) stay black - the view
  says so as with the companion, never works around it.
- **The helper's pin:** the program refuses a helper whose SHA-256 is not
  the one compiled in; until the companion 0.3.0 release that carries it
  is out, no SHA-256 is pinned and the fast mode is unavailable (a
  release build of the program refuses to compile). Debug builds and the
  tests use a fake helper with a test pin (`BUDDY_MIRROR_TEST_PIN`, read
  in debug builds only).
- **Never input done late:** a helper silent for 2 s is asked (PING); at
  3.5 s without an answer the picture is stale ("no answer from the
  phone"), input is dropped and said, and after 15 s the session is made
  again. With companion 0.3.1's helper every input also carries a
  deadline in the helper's own clock (1.5 s ahead): input the helper reads
  later - held in a dropped link - is not done (a release still is; a HID
  device's report becomes "nothing pressed").
- **Its output:** only its answer line (`READY`/`ERROR`) is read from its
  stdout; its stderr "what failed" lines, which adbd mixes in, are passed
  over and never logged.

## Boot and root

The Boot and root wizards (src/ui/bootroot.rs, src/bootroot.rs) change how
a phone starts; their rules:

- **Hard limits, never built:** FRP bypass; carrier-unlock work-arounds;
  anything that gets around a bootloader that answers
  `get_unlock_ability: 0`; EDL or other emergency flashing; IMEI, serial
  number or NV writes; modem FTM switching. Only the maker's official
  routes (`fastboot flashing unlock|lock`, `fastboot update`, sideload,
  DSU) are used.
- **The gates:** every step that writes or erases is asked first - over
  ADB through gate B (the phone's identity read again on the worker right
  before), in fastboot mode through the fastboot question (product,
  serial, lock state, slot and USB port read again, the image's stamp
  compared) with the serial typed for anything that erases or weakens the
  phone, and a plan (factory image, GSI) through one typed question that
  lists every step; before each step of a plan the phone is read again
  (product, serial number, bootloader or fastbootd, still unlocked).
  Every fastboot change is journaled, and a plan's journal records each
  step done, so a stop, an unplug or a quit leaves a record.
- **Relocking:** `fastboot flashing lock` runs only after the relock check
  passed: a user build with release keys, not debuggable, dm-verity
  enforcing, a vbmeta digest reported, "OEM unlocking" still allowed (a
  lock that leaves the phone unable to start can then be undone), no
  Magisk, KernelSU or APatch traces (apps, `su` binaries, properties,
  mounts); and - needed, since properties alone pass a custom OS built
  with release keys or a patched boot image whose root app is gone - the
  factory image of the build the phone runs: its device, build and
  vbmeta digest equal to the phone's, and in fastbootd every boot image
  it carries that `fastboot fetch` may read (boot, init_boot,
  vendor_boot, vendor_kernel_boot, dtbo, recovery) equal to the phone's;
  one that can't be read refuses the lock. A change the Fastboot pane
  runs after the check (anything but a restart) makes the check stale:
  it is run again. A lock asked any other way (the fastboot pane's own
  button, a stale question) is refused and opens the check. The only way past a failed check is an
  expert override behind the typed phrase "I accept the brick risk",
  which says what it risks.
- **The patched image Magisk made** is taken only when it is newer than
  this run's copy, its media-store owner is the Magisk app (Android 10+;
  the answer is read only when every row is well-formed, one row per
  name), and it is a Magisk patch of the stock image (same header,
  kernel - or Magisk's `skip_initramfs` hex-patch of an uncompressed
  legacy kernel - and other sections; another ramdisk). Residual limits:
  on Android 9 and older there is no owner to read; for an init_boot image
  (no kernel) the comparison is the header, so the owner check carries it.
- **Magisk is pinned twice:** each release taken has its APK's SHA-256
  pinned (`MAGISK_PINS` in src/bootroot.rs):
  - v31.1: `89cefac0a318afa39fb3880c45c87b036c05bc1ebf02a7a715b7f8d7c26ac6e7`
  - v30.7: `e0d32d2123532860f97123d927b1bb86c4e08e6fd8a48bfc6b5bee0afae9ebd5`

  and the APK's
  signature (APK Signature Scheme v2/v3, verified in Rust:
  crates/buddy-cert/src/apk.rs - the signer's key equal to its
  certificate's, the signature over the signed data, the chunked content
  digests) must name the certificate pinned as `MAGISK_CERT_SHA256`
  (`b4cb83b4dad99f997dbe872f013aa16c14eec41d167021f371f7e1330f273ee6`,
  CN=John Wu). An APK picked from a file is checked the same way; one
  that is not both is never installed, and there is no "install anyway".
  The pins were taken from GitHub's own asset digests and the certificate
  read from both releases (2026-12-04); only stable releases at least 14
  days old are pinned. The download is the companion's: github.com and
  its download hosts only, https, a size cap, time-outs, the proxy rules
  below.
- **TWRP:** the image's SHA-256 (from twrp.me) is required before
  `fastboot boot`; TWRP's OpenPGP signature is **not** verified - its
  public key (dl.twrp.me) could not be fetched and pinned when this was
  built, and a key fetched at run time would prove nothing. Use
  `gpg --verify` yourself. TWRP is never flashed by this program.
- **What the user gives:** factory images, OTA packages and GSIs are
  checked against the SHA-256 the user gives (from the maker's page) when
  one is given; archives are read with size and CRC-32 checks, names that
  leave their folder refused. Images taken out go to a private folder
  (0700) in the program's state folder and are removed when the wizard
  closes.
- **Root extras:** an app's data is read and written only with `su`, which
  the phone asks about; putting data back replaces the app's data and
  needs the typed serial.

## Views of their own: the camera, app windows, HID devices

The camera view, the app windows and the HID keyboard and gamepad are
**sessions of the fast mode's helper** (above): the same pinned helper,
pushed and checked the same way, with **ADB's shell rights**, so the
companion's switches and consents do not apply to them either.

- **Explicit, each time.** Each starts only from its own notice's button
  in the Screen tab (the HID boxes from their own tick); none is
  remembered or started by anything else. The notice says that it runs
  with shell rights and that the companion's switches do not apply; the
  window says it again while it runs.
- **The camera.** The helper opens a camera through Camera2 under the
  shell's identity (`com.android.shell`) - Android 12 and later only. The
  phone shows **Android's own camera indicator** (the green dot, and the
  camera in its privacy dashboard) while it is open, and the phone's
  "Camera access" switch still applies (off: the camera is refused or its
  picture stays black). On the computer, the camera's window and the
  Screen tab say "camera on" while it runs. The camera closes when its
  window closes, when the phone goes, when the program ends - and when
  the helper's connection ends for any reason (the helper exits). The
  picture is shown, never stored (a recording is only ever the live
  view's, on your click) and never logged.
- **App windows.** The helper makes a display of its own on the phone
  (never a "secure" one: protected windows stay black there too) and
  starts the app you chose on it with `am start --display`; the app's
  package is checked here and in the helper (letters, digits, `_` and
  dots only) before it goes anywhere, and never passes through a shell
  as text. Input from the window goes only to that display. Closing the
  window removes the display and the app's task on it.
- **HID devices.** The helper makes a keyboard and a gamepad through the
  phone's `/dev/uhid` with report descriptors of its own (the computer
  only names the kind). They exist only while the session runs: closing
  the box, the window or the connection removes them (the kernel removes
  a UHID device when its file is closed, also when the helper dies). Keys
  are sent as they are pressed and let go - never logged, never kept; a
  key held when the focus goes is let go. A HID keyboard types into
  whatever has the focus on the phone, like a USB keyboard would - the
  lock screen included.
- **No USB access.** AOA2 HID over USB (scrcpy's `--keyboard=aoa`) was
  not built: it needs direct USB access beside adb (a new USB crate, a
  WinUSB driver on Windows); UHID through the helper needs neither.
- **The gamepad** is read from this computer's own input devices (Linux:
  the first `/dev/input/event*` with gamepad buttons; Windows: XInput),
  only while its box is ticked; nothing else of this computer's input is
  read.

