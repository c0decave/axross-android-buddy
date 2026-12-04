# Changelog

Every release of axross-android-buddy, newest first. A release's section
is its GitHub release's notes (`.github/workflows/release.yml` takes the
lines under `## X.Y.Z - DATE` up to the next `## `); the tag, `Cargo.toml`
and this file must name the same version ([RELEASING](docs/RELEASING.md)).

## Unreleased (0.2.0)

The live view, much faster: H.264 through Cisco's OpenH264, an ADB fast
mode, a pipeline that never polls and decodes only what is shown, touch as
it happens. Numbers from `cargo run --release --example bench_stream`
(the fakes, a 1080x2400 phone; before = 0.1.1, after = this release's
code, measured 2026-12-04):

| mode | pictures/s | phone to display (median) | tap to picture (median) | CPU per picture |
|---|---|---|---|---|
| screenshots over ADB | 2.5 -> 9.2 | 19 -> 10 ms | 449 -> 151 ms | 13.0 -> 11.0 ms |
| companion, JPEG | 20 -> 30 | 12 -> 10 ms | 50-101 -> 34 ms | 3.7 -> 2.0 ms |
| companion, H.264 | new: 58 | 10 ms | 33 ms | 2.4 ms |
| ADB fast mode | new: 60 | 11 ms | 34 ms | 2.5 ms |

The window paints once per picture (0.1.1: 44 frames a second for a
30-pictures stream; now one frame per picture shown) and not at all for a
stream on another tab (40 -> 0.2 frames a second). The GUI thread spends
0.13-0.19 ms a frame on the view. The H.264 rows decode with buddy-fake's
fixture decoder, not OpenH264; the fakes run in the same process, so CPU
includes them.

- **H.264 with Cisco's OpenH264…** (decision D2): on that click only,
  after a notice with Cisco's licence, Cisco's own OpenH264 2.7.0 for this
  computer from ciscobinary.openh264.org (https, that host only), its
  `.bz2` and the library pinned by SHA-256 per platform, unpacked by the
  program's own bzip2 decoder, loaded at run time and checked again before
  every load; a switch turns it off and on ("OpenH264 Video Codec provided
  by Cisco Systems, Inc."). The licence ships in every archive
  (OPENH264-BINARY-LICENSE.txt). The pins are written by
  `scripts/pin_openh264.py`; all six platforms' were checked again against
  the SHA-256 files Cisco publishes beside its binaries. A release build
  refuses to compile without them for its platform. The library is kept
  0600 in a 0700 folder, and one that is a link or that another user
  could change is not loaded.
- **JPEG stays the fallback:** without OpenH264, with its switch off, or
  when H.264 does not decode here (no decoder, three key frames in a row
  that fail, or no picture for 8 s while frames come) - then the view
  starts a JPEG stream by itself and says why (the phone asks for its
  screen once more: one consent is one stream).
- **Fast mode over ADB…** - an explicit choice with a notice each time:
  the companion's `axross-adb-mirror` helper, pinned by SHA-256, checked
  before every push and on the phone, run with `app_process` and shell
  rights for the session (it deletes itself; nothing is installed):
  MediaCodec H.264 at up to 60 pictures a second, input through the
  InputManager, touch streamed. The companion's switches do not apply,
  and the view says so while it runs. The release archives carry the
  helper; "Get the helper" downloads it from the companion's GitHub
  release (pinned). The helper's stderr lines, which adbd mixes in before
  its `READY`, are passed over (a helper that warned first no longer
  fails to start); a helper that refuses is said with its reason at once.
  H.264 that does not decode ends the fast mode with the reason; a
  protected screen stays black and is said, as with the companion. The
  helper comes with companion 0.3.0: until its SHA-256 is pinned here the
  fast mode is unavailable, and a release build is refused.
- **Views of their own (scrcpy-style, roadmap 13)** - each from its own
  notice in the Screen tab ("Views of their own: 📷 Camera… / 🗗 App in
  its own window…"), each a session of the fast mode's helper with shell
  rights (the companion's switches do not apply - said before it starts
  and in its window), each in a window of its own (a native window where
  the platform has them):
  - **Camera** (Android 12+, as scrcpy's `--video-source=camera`): the
    back, front or an external camera, its size automatic or chosen,
    encoded as H.264 on the phone; another camera or size from the
    window; a quarter turn for the sensor's orientation. The camera is
    said to be on in its window ("● The phone's camera is on") and in the
    Screen tab ("● camera on"); Android shows its own camera indicator
    on the phone, and its camera access switch still applies. It goes off
    when the window closes.
  - **App in its own window** (Android 10+, as scrcpy's `--new-display`
    with `--start-app`): the helper makes a display of its own on the
    phone (its flags per Android version: 10, 13 and 14 differ), starts
    the app there with `am start --display`, and input goes to that
    display (`InputEvent.setDisplayId`). Several windows, each its own
    display; closing one removes its display and the app's task on it.
    The app is picked from the Apps tab's list or typed (a package name is
    checked before it goes anywhere).
  - **Keyboard and gamepad as real HID devices** (as scrcpy's
    `--keyboard=uhid` / `--gamepad=uhid`), in an app window and in the
    fast mode's live view: the helper makes them through the phone's
    `/dev/uhid` (no USB access, works over Wi-Fi). The keyboard sends key
    positions with their modifiers - the phone types with its own layout
    setting for "axross keyboard" (a button opens that setting) and
    repeats a held key itself; a key held when the focus goes, or when it
    is turned off, is let go. The gamepad is this computer's first one,
    read without a new crate: evdev on Linux, XInput on Windows (macOS:
    not yet). AOA2 over USB was not chosen: it needs a USB crate and, on
    Windows, a WinUSB driver, and does not work over Wi-Fi.
  - Each view ends with its window, with the phone (unplugged, reopened:
    the windows close and say why) and with the program; at most four per
    phone, one camera at a time.
  - The helper's protocol grew by CAMERAS, SOURCE and HID packets and the
    CAMERA, HID_OPEN, HID_INPUT and HID_CLOSE messages (companion
    `docs/ADB-MIRROR.md`; the byte vectors are tested on both sides); it
    still needs companion 0.3.0's helper pinned before a release.
- **The pipeline** (design 9.2): a queue of four that never waits (JPEG
  drops the oldest; H.264 drops to the next key frame and asks for one),
  one decoder thread that makes a picture of the newest frame only,
  decoded straight into the texture's pixel layout (no conversion, no
  copy on the GUI thread), the texture written in place and only in the
  rows that changed, an unchanged picture not handed over at all, and no
  33 ms polling repaint: the window paints when a picture comes.
- **The companion's stream:** H.264 at up to 60 pictures a second with
  companion 0.2.0 and 0.2.1, once OpenH264 is there. Where a companion
  offers the screen additions (by capability - no released companion has
  them yet; companion 0.3.0's protocol revision 5 is the Modem tab's and
  the messages'), the bit rate and size adapt to dropped pictures,
  latency and decode time (`screen.adapt`), the phone-to-picture latency
  is measured (`screen.clock`), and touch goes as it happens
  (`input.touch`).
- **Screenshots over ADB** (no companion): raw `screencap` instead of PNG
  (nothing to compress on the phone), two in flight, decoded here; PNG
  only where the raw format is not one this program reads.
- **Input:** a drag's moves are merged when they wait; the status line
  shows the input-to-picture time of the last tap.
- **Recording** keeps the real time (a still screen repeats its picture)
  and records H.264 streams too (JPEG made by the recorder).
- **Benchmarks:** `examples/bench_stream.rs` (fps, latency, tap-to-photon,
  CPU, memory per mode) and `examples/bench_app.rs` (start-up, idle frames
  per tab, a 5000-entry listing, pull/push); buddy-fake has a bench screen,
  an H.264 test stream of its own (I_PCM + P_Skip, with a decoder for that
  subset) and the fast mode's helper.

## 0.1.2 - 2026-12-04

The file manager reworked: copy and move every way, drag and drop, a
right-click menu with "Install on Android", and an APK browser in the
Apps tab; one tap on the phone for a remote-control switch that is off.

- **Copy and move** inside this computer, inside the phone and across,
  with F5 / F6 to the other pane, Ctrl+C / Ctrl+X / Ctrl+V between panes
  and folders, or drag and drop. A move across the cable is asked first;
  each file is copied, verified (size, and SHA-256 on both sides while
  the job is at most 512 MiB), and only then is its source removed -
  only if the whole copy went without an error. Inside the phone a move
  is a rename on one file system, else the same verified copy. Nothing
  moves into itself; a root is never moved.
- **If it exists:** skip, overwrite, rename (keep both, "a (2).txt"), or
  if newer. Each job has its progress and cancel; an error of one file is
  listed with the file and the others go on.
- **Drag and drop** between the panes and onto folders: Ctrl copies,
  Shift moves; without them a drop inside a pane moves and one across
  copies. The target is outlined while a drop is held over it. Files from
  the desktop ask where they go - the phone's folder or this computer's -
  as winit 0.30 gives no position for them (X11, Windows, macOS); under
  Wayland winit takes no drop from the desktop (the pane says so).
  Dragging out to the desktop is not possible with winit 0.30.
- **A right click:** open/preview, copy, cut, paste, rename, delete, new
  folder, properties (size, permissions, time; a folder counted in the
  background), copy path, and **Install on Android** for APKs - a base and
  its splits selected together go in one session; with several phones a
  submenu picks the one. An APK on the phone is installed from its path,
  or from a copy in /data/local/tmp where the package manager can't read
  it.
- **Usability:** columns that sort (name, size, date, type), hidden files,
  a breadcrumb, back/forward/up, refresh, a filter, a double click opens
  or previews, the keyboard (arrows, Shift for ranges, Enter, Backspace,
  Alt+arrows, Ctrl+A, F2, F7, Del/F8, Ctrl+R), a status line with the
  selection's count and size. Rename and delete on this computer too
  (asked first).
- **Apps: Install APK…** opens a browser of this computer's folders or
  the phone's (buddy's own; no new crate), for one APK or a base and its
  splits. It remembers its last folder on each side.
- **One tap for a switch that is off:** when a tap, a swipe, typing, a
  paste, the clipboard, a share, the notification mirror or the screen
  itself is refused because its switch is off on the phone, the Screen tab
  shows one card ("Remote control is off on the phone") with **Open the
  switch on the phone**. It opens the companion app there at that switch,
  marked (`ShellStartActivity --es show_optin <switch>`, a companion with
  `optins.show`, 0.2.1); only the user's tap turns it on. Input works at
  once on the same connection; the live view refused for the screen switch
  goes on by itself. What was refused is never done later. An older
  companion: the card says which switch to turn on in the app.
- **The companion 0.2.1** (with `optins.show`, for the one tap above)
  is the one the program needs and ships: its APK is pinned by SHA-256
  (d66ccee8…8bd40f0); 0.2.0 stays pinned as an earlier release. A phone
  with 0.2.0 is offered the update on the Screen and Messages tabs.
- **Telegram's protected screens explained right:** a black live view in
  Telegram (or a fork such as Plus Messenger, Nekogram, exteraGram) names
  the three causes - *Settings → Privacy and Security → Passcode Lock →
  "Show App Content in Task Switcher"* off makes every screen protected
  (turn it on); channels and groups with "Restrict saving content", set
  by their admins; secret chats, always protected. (0.1.1 pointed to an
  "Allow Screen Capture" entry Telegram does not have.) Other apps keep
  the generic notice; FLAG_SECURE is still never worked around.

### Review 012 (five independent reviews of this release) and two reports from a real phone

The file manager:

- **One file under two names is one file:** paths are compared as the
  phone and this computer resolve them, and by identity (device and
  inode): a move into the folder a source is in already, under another
  name (`/sdcard/DCIM/Camera` into `/storage/emulated/0/DCIM`, a folder
  into a link to its own folder), is left - it copied the files onto
  themselves and then removed the only copy. A target folder that is a
  source folder under another name refuses the job before anything is
  copied. A storage root is never moved or deleted by any name, its mount
  views (`/mnt/user/0/emulated/0`, ...) and identity included. A link is
  moved as the link, never what it leads to.
- **A source that changed after its copy is kept:** a download or a
  recording still written is never removed after an older copy of it.
- **Names that are one name on the target** (the phone's storage,
  Windows and macOS ignore case) get a number, also across a job's
  sources: `README` and `readme` no longer overwrite each other; a move
  hashes them whatever its size. A rename that only changes case works.
- A stopped job says what it had done (copies made, sources removed); two
  jobs that meet never claim one name; parts have short names of their
  own (names of 231-255 bytes copy); a local file that can't be written
  fails alone, not as a connection error; a move that became a copy
  shows its progress; links left in a moved folder are counted.
- A stale selection never names a file of another folder (the listing
  keeps its folder; a failed listing clears its rows); a right click's
  menu acts on its entry by name. Folders of 200,000 entries sort and
  filter within a frame (the orders made on the worker).
- The keyboard: Tab switches the panes, the file keys stay alive after
  it, Alt+Enter, Ctrl+Shift+C and Ctrl+I reach Properties, the path and
  Install; the APK browser takes the keyboard; the pane with the
  keyboard is marked by more than a colour. Deletes have a row and
  Cancel; jobs show their speed and the time left; the 50 newest ended
  jobs are kept. "Overwrite" holds for a session. Windows: the drive's
  root in the breadcrumb, a Drives menu.
- Android 7.1 and older (no `stat_v2`): `/sdcard` and other linked
  folders list; files of 4 GiB and more are compared as such a phone
  gives their size. Android 6 and older (no `cmd`): APKs install from
  this computer. Several unrelated APKs install one by one.

The live view, messages and the companion:

- **Why the companion is not used** is said with everything that needs
  it ("the companion 0.2.1 on the phone is not a release this buddy knows
  - update buddy", "not installed", ...); a trusted companion without the
  screen stream keeps its session for the clipboard and the rest.
- **A permission the companion lacks** (`permission_denied`) is named
  with how to grant it on the phone (Android 13+: "Allow restricted
  settings" first for an app installed outside ADB), and **Grant over
  ADB** grants it on that click only; Android's hard restriction is said
  with the way out (install the companion from here).
- The computer never taps, types or presses keys on the companion's own
  switches. A declined view comes back by itself when the companion
  restarted. A protected screen is recognised with the status bar in the
  picture; the Telegram notice leads with what to do.

Privacy:

- An error that names a file is logged at trace level only, the path and
  the rest of its line replaced; other crates log at warn and above.
- Privacy mode covers the notification mirror and the live view's text
  fields. Screenshots and recordings are 0600 and named by the hashed
  serial. A phone recording is removed from the phone when the view
  ends; leftovers are removed at the next connect.
- A sent message's text and number are not kept in the outbox once the
  phone reported it sent. Without a home folder nothing goes into a
  shared /tmp folder; the log never follows a planted link; another
  phone's APKs are staged in a private folder. SECURITY.md lists what
  the settings file holds, and what Wi-Fi ADB and a foreign adb server
  mean.

Platforms and the release:

- At a UI scale other than 100 % the window keeps its size; a setting
  changed just before closing is kept. The window has an icon.
  `--help` and `--version` print on Windows; unknown options are refused.
  fastboot is found in Homebrew's folders and can be named in Settings;
  fastbootd's logical partitions take larger images. The README names
  this release and says how to install the desktop entry and the udev
  rules; a failed companion fetch fails the release.

What is not changed, and why, is listed in the fixes table of this
release's review round.

### Review "messages and messengers" (what a real phone showed: "only dots, and clicking does nothing")

- **The lists load by themselves:** at connect, after **Grant … over
  ADB** (no more "connect to the companion again" - there was no button
  for it), and on the new **Reload** (**Connect now** while not
  connected). Every permission the companion lacks is named at connect,
  each with its card and **Grant all**; the grant's answer is shown in
  the card, and the old "may not read the SMS" error goes once the
  conversations load.
- **Every page:** conversations past 500, contacts past 1,000 and
  messages past 500 were silently missing. They are read page by page on
  the worker (a click is served between pages) up to 5,000 / 10,000 /
  5,000 ("Load older messages"); past a cap the tab says "showing N of
  M". Reloads after new messages: one every 3 s at most.
- **Nothing is a silent blank:** "Loading…", "No conversations", and in
  a conversation without SMS/MMS why (RCS chats live in Google Messages,
  not in Android's SMS store); a request while not connected is
  answered; errors stay until their request works or are hidden.
- **Privacy mode says so:** a strip with **Show them** in the Messages
  tab and above the notification mirror; a conversation with no readable
  number is "(no number)", not dots alone.
- **Contacts:** the name acts too; a name or number opens that number's
  conversation (compared as Android does), else a new message; numbers
  listed once; a contact without a number says so. MMS pictures and
  files are named in the bubble; each message has its time.
- **Enter in messengers:** WhatsApp and Telegram ship with "Enter is
  send" off, and so does the live view now (Shift+Enter sends; a choice
  you saved is kept). With the companion, an Enter is never reported as
  sent when the phone can't say: a field that lost the focus after it is
  said as "did not send - press its send button", else once per app that
  the phone can't confirm it. A later companion's `sent` answer is read
  already.
- Molly, Element X and Threema Work are known messengers; Signal's help
  no longer says screen security is on by default.

### Confirmation review of the fix round

- **Names that are one name under Unicode folding** get a number too:
  the phone's storage (Android 11+: NFD plus full case folding) and macOS
  (normalisation-blind) take `Straße` and `STRASSE`, `café` written
  composed and decomposed, or `ﬁle` and `FILE` as one name; a big move
  removed one of them. Each target compares names its own way now - the
  phone and macOS by NFD and full case folding, Windows by NTFS's upper
  case without normalisation, Linux by bytes - and a name that is not
  Unicode is hashed in a move. NFD comes from `icu_normalizer`, already
  in the program through url (no new crate). A rename between such names
  works where the name finds the file itself.
- **A move onto something there whose identity can't be read is refused**
  with the reason ("can't say whether it is this file or folder under
  another name"): Android 5 without `stat -c`, or a Windows volume where
  the system resolves no path (some RAM disks, Dokan or WinFsp mounts).
  Copies go on - a file copied onto itself keeps its content.
- **No tap on the companion's own screen without its session either:** in
  ADB-input mode the window in front is read with `dumpsys window
  windows` (on the live view's thread, at most every 300 ms).
- **A case-only rename on the phone cut half-way** names the hidden file
  it left (`.buddy-rename-…`), and the folder's next listing gives it its
  new name; a new name taken meanwhile keeps the old one.
- An in-phone move into a folder that is a link (`/sdcard`) is a rename
  again; Android 5 installs without `cmd` no longer pass `-g`; the
  settings are written at the close in at most half a second; Windows
  offers a drive plugged in later; job rows never share an id across a
  replug.
- The README's pictures are made again from this release, and making them
  is a release step.

## 0.1.1 - 2026-12-02

The companion shipped with the program and offered for install, a log file
and a connection log, and fixes found while making the README's pictures
and in the first test on a real phone.

- **The companion with the program:** every release archive carries the
  companion APK the program needs (0.2.0, downloaded by its tag and checked
  against its pinned SHA-256 when the release is made). When a phone has
  none, or an older one, the Screen and Messages tabs offer **Install from
  this download**; without a bundled APK, **Download from GitHub and
  install** - the program's first and only network access, on that click
  only: https to GitHub's hosts only, a size cap and time-outs, nothing
  sent but the request; a proxy from `ALL_PROXY`, `HTTPS_PROXY` or
  `HTTP_PROXY` is used (it is asked only for a `CONNECT` to those hosts,
  TLS stays end to end; `NO_PROXY=*` turns it off, SOCKS is refused - see
  SECURITY.md). Either way the APK must match its pinned SHA-256 before
  anything touches the phone; one that does not is never installed, and
  the very bytes checked are streamed to the phone from memory. A build
  without the default `net` feature has no network code.
- **A log file:** `buddy.log` in the system's state or log folder (0600,
  five files of 5 MB): the adb server's version, the device list's start
  and end, each phone's state change (its serial hashed), the watchdog's
  probes, reconnects with their reason and pause, companion sessions, the
  live view's path (companion or screenshots) and rate, jobs and errors.
  Never message, notification or clipboard text, contact names, numbers
  or typed text; file paths only at trace level with `--log-paths` (a test
  plants such texts and checks the file). Levels: `--debug`,
  `--log-level`, `BUDDY_LOG`, **View → Debug log**; `--log-stderr`;
  **View → Open the log folder**.
- **The connection log** (**View → Connection log…**, memory only, and in
  each phone's tooltip): why a phone was lost or the server went, with the
  time - removed from the server's list (try another cable or port first),
  offline or unauthorized, another transport id, the device list ended, the
  watchdog, and a restarted server (another `host:version`, the transports
  numbered anew: "maybe by another adb").
- **The adb server's watchdog** waits longer before it calls a busy server
  gone (probes of 5 s, three misses) and counts any answer of the server -
  the screenshots of the live view, a transfer, the device list - as alive:
  a slow probe alone no longer drops the phones.
- A phone without the companion was checked to never lose its adb link
  (60 s of the live view's screenshots and the Messages tab retrying).
- **Troubleshooting** in the full README: a phone that keeps disconnecting
  (another cable or port first; two adb versions, MTP/gvfs, KDE Connect,
  ModemManager, USB autosuspend), what to check and how to send a log.

- **Apps:** the chosen app's part - its actions, version, permission
  switches, Disable and Back up - is as tall as its content and the list
  takes the rest; when there is not room for all, it scrolls on its own.
  Before, a fixed 70 points were left for it and most of it was cut off
  below the list.
- **Messages:** each conversation shows its name with the unread count,
  and a line of its last message below (cut to the width) - not only
  "Name…". In privacy mode the message's text stays hidden.
- **Symbols on every system:** the program brings its own symbol fonts
  (egui's emoji-icon-font, MIT, and Noto Emoji, OFL) and uses Hack's
  arrows in all text, so the live view's ⏺ ⏹ ⏸, the folder and file
  icons and the arrows no longer show as boxes on a Linux without Noto
  Symbols; the live view's Home button is now 🏠 (no font had ⌂). The
  fonts make the program about 0.7 MB larger (the companion's download,
  rustls included, about 1.8 MB more). THIRD_PARTY_LICENSES names the fonts it
  carries; CI checks all three lists on Linux, macOS and Windows.
- **Release archives:** the README, SECURITY.md and CHANGELOG.md in every
  archive (the Linux and macOS tarballs, the DMG - new there - and the
  Windows zip) link to the full README, the pictures and the SPEC on
  GitHub at the release's tag, instead of to files the archive does not
  hold; a link to nothing fails the packing.
- **Updates from GitHub, with consent:** **Help → Check for updates…**,
  and once a day at the start when the user said yes to the question at
  the first start (off until then). A new version is offered only when its
  `SHA256SUMS` is signed with the pinned release key, it is newer (never a
  downgrade) and no pre-release; the notice shows its release notes with
  Update, Later and Skip this version. Update fetches the archive, checks
  its signed SHA-256, runs the new program once and puts it in place with
  one rename (Windows: the old one renamed to `.old` first), the companion
  APK beside it too; Restart now. Packaged programs
  (`/etc/axross-android-buddy/no-update-check`, or built without the new
  default feature `updater`) and folders that cannot be written are
  updated by the package manager or from the release page.
- **Started from a terminal, the program leaves it** (Linux, the BSDs,
  macOS): the prompt comes back at once, and closing the terminal does not
  end it. A start that fails before the window opens (no display, no GPU)
  is still printed there, and the command ends with 1. `-f` /
  `--foreground`, `--log-stderr`, `--debug` and `BUDDY_FOREGROUND=1` keep
  it in the terminal; a start from a desktop entry or the Finder is as
  before, and Windows' GUI program needed nothing.
- **crates.io:** `cargo install --locked axross-android-buddy` builds the
  program from crates.io (Rust 1.99 or later). Its library crates are
  published beside it as `axross-buddy-<x>` (in Rust still `buddy_<x>`);
  the tests' fake phones stay unpublished. A cargo install is updated
  with cargo: the updater tells it (built from crates.io or git, or in
  cargo's `bin` folder) and does not replace it.
- **Review 8's fixes:**
  - **Privacy mode** now hides everything in the Messages tab: a picked
    conversation's or contact's number shows masked in **To:** (the real
    one is kept for the send; turn privacy mode off to change it), the
    text being typed is masked, contact names are hidden, and a number in
    a notice or an outbox note is masked. Before, the To: field and the
    Contacts view showed them in clear.
  - **The companion on two phones at once:** each install streams its own
    checked bytes from memory - no copy file that a second install could
    rewrite or remove (it failed both, or hung one for a minute) - each
    phone has its own "Installing…" and its own result, and each download
    writes its own part file (made new, 0600) in the user's cache folder,
    never in a shared temporary folder.
  - **The bundled APK** is read only as a regular file (no symlink
    followed, no FIFO or device - a FIFO under its name blocked the lookup
    for good, a link to `/dev/zero` would have filled the memory), at most
    64 MiB and within 20 s.
  - The proxy is documented (above, and in SECURITY.md).
- **Tests:** the flapping-link chaos test waits for the reconnects by
  count, not for 10 s (it failed once on a fully loaded machine); the
  settings test saves to a file of its own (another test's app saving to
  the shared one made it fail now and then).
- **Review 9's fixes** (the updater and leaving the terminal):
  - **Restart now** followed by **Keep waiting** at the question that
    closing a busy window asks takes the restart back: a later close no
    longer starts the program again.
  - **Your files beside the program stay:** an update replaces only the
    companion APK its release put there (other `axross-android-companion-*.apk`
    files are left alone), and the start removes a `<program>.old` on
    Windows only (where the update makes one) - on Linux and macOS it is
    yours, a backup copy, say.
  - **Slow links update:** the archive's download ends only when no data
    came for 30 s, or after a limit that grows with its size (about
    10 minutes for 15 MB), not after a fixed 2 minutes; at about 1 Mbit/s
    every update failed before. A failure still changes nothing.
  - **Windows:** the new program is written and run under an `.exe` name,
    a file a virus scanner holds for a moment is tried again, and CI's
    Windows runner runs the whole update, the running program renamed
    away included.
  - The detached program removes its marker (`BUDDY_DETACHED`) from its
    environment, so nothing it starts - adb, the browser, a terminal and
    a buddy started from that - inherits it.
  - **crates.io:** `cargo install` needs Rust 1.99 or later (it said
    1.100, the release builds' Rust; 1.99 builds it too).

## 0.1.0 - 2026-12-02

The first release: the Android part of axross, written fresh in Rust.

- **Phones:** several at once, kept apart by their ADB transport (two
  phones with one serial stay two); a device-list watchdog says a hung
  adb server instead of showing its old list.
- **Screen and control** with the axross companion (0.2.0, protocol 2
  revision 4): the live screen, taps, swipes, keys and typing, each behind
  its switch on the phone; `screencap` mirroring without it.
- **Messenger apps** (WhatsApp, Signal, Telegram, Threema, Element, SMS)
  from the live view: typing bound to the field and chat it began in
  (nothing is typed, no editing key goes, and Enter is held, once the
  phone shows another; a failed or dropped piece holds it too, and a
  piece goes whole or not at all; editing keys made by the companion
  after its check; text at the cursor; two chats with the
  same title in one reused view are a stated limit); files into a chat
  through the app's share screen; the clipboard both ways (clips marked
  sensitive are never read); the notification mirror
  (off by default; opening and quick replies need the control switch);
  keep the screen on (the phone's switch, off by default).
- **Messages and contacts** through the companion: every send asked
  first, written to disk before it goes, never sent twice.
- **Files:** two panes, sync protocol listings, four transfer lanes,
  resumable uploads, a one-way or two-way sync that never deletes,
  previews.
- **Apps:** details and runtime permissions, disable/enable, backup,
  install (split APKs too), force stop, export, clear data, uninstall.
- **Logcat** (binary format, 200,000 lines, linear-time filters),
  **network** (sockets with their apps, VPN, Private DNS),
  **certificates** (system and user stores; a user CA through Settings;
  with root a system CA until restart), **fastboot** (flash, boot, erase,
  slots, lock/unlock; every change asked, checked against the phone again
  and journaled), **shell**, **device info** and a screenshot.
- **Themes:** Follow system, Dark, Light, High contrast and three designs
  of our own, custom TOML themes, scale, density and rounding.
- **Robustness:** the GUI thread never blocks (a CI check); a job
  runtime with hierarchical cancel, deadlines and an Interactive reserve;
  chaos tests for cut and hung connections.
- **Releases:** Linux x86_64 (glibc 2.34 or later), macOS (universal, also
  as a DMG) and Windows x64, each with its licences; `SHA256SUMS` signed
  by the maintainer (`SHA256SUMS.sig`).
