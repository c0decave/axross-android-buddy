# axross-android-buddy - the full README

The short one, with pictures and a quickstart: [README](../README.md).

Full control of Android phones from the desktop, in Rust: files, apps,
Logcat, a shell and device info over ADB. With the axross companion app it
adds the screen, remote control, screen reading, the clipboard, messages and
more. It takes over the Android part of [axross](https://github.com/c0decave/axross),
written fresh, and goes further.

> **Status: 0.1.2**
> ([the release](https://github.com/c0decave/axross-android-buddy/releases/tag/v0.1.2),
> [CHANGELOG](../CHANGELOG.md), [RELEASING](RELEASING.md)). The ADB layer, the device list, the
> screen and remote control, messenger apps, messages and contacts, the
> file manager, the network view, certificates, apps, fastboot, Logcat,
> the shell and device info work. Still to come: the DNS observer app, H.264
> pictures and the rest of the [phase plan](SPEC.md#7-phase-plan).

## What it does now

- **Several phones at once.** Each one is kept apart by its ADB transport,
  not by its serial alone, so two phones that report the same serial stay
  two phones. Labels are shortened to the shortest prefix that tells the
  serials apart.
- **Screen.** The phone's screen live, through the axross companion
  (0.2.1: protocol 2, revisions 3 and 4, and `optins.show`):
  - JPEG pictures from the companion's screen stream, each one a whole
    picture, decoded off the GUI thread. The newest wins, and the last one
    stays until a new one has decoded, so reconnects never blank the view.
  - Click for a tap, hold for a long press, drag for a swipe, the wheel to
    scroll. Typing and keys go into the phone. Back, Home, Apps,
    Notifications, Power and volume are buttons.
  - Paste types the text into the focused field through the companion,
    with the same field check as typing; without the companion's text
    path it goes through the phone's clipboard and the paste key.
  - Save a picture. Record the view as an MJPEG AVI, or record on the phone
    with `screenrecord`.
  - Each part needs its switch in the companion app on the phone, plus
    Android's consent for the screen. With the companion's "control"
    switch off, taps, keys and typing are refused - they never fall back
    to `adb shell input` by themselves. Only **Control over ADB…**, your
    own choice in the view (said in red while it is on), steers the phone
    through `adb shell input` with the switch off.
  - Without the companion, the screen is mirrored slowly with `screencap`,
    and taps and typing go through `adb shell input`.
- **Messenger apps on the phone** (WhatsApp, Signal, Telegram, Threema,
  Element, the SMS app), used from the live view (companion revision 4;
  an older companion falls back where it can and says what needs it):
  - Typing goes into the focused field as it is - umlauts, emoji, CJK,
    right-to-left, line breaks - through accessibility, so no keyboard or
    autocorrect changes it. A typing run is bound to the field it began
    in (with companion revision 4): the companion checks every piece, its
    Enter, a paste and every editing key (Backspace, Delete, the arrows,
    Home/End - made by the companion itself, right after its check)
    against that field's node, app and conversation (the chat title above
    the field, without its "online"/"typing…" subtitle; the window's
    title). Text goes in at the cursor. A held-down key is one command
    with a count. If the phone shows another field, dialog, app or chat,
    nothing more is typed, no key goes, Enter is held, and the program
    says so - until you act on the view (a click, a swipe or a scroll, an
    app, Back/Home/Recents or Tab); an editing key never lets a held Enter
    go. A piece of text that fails - refused, an error, or dropped because
    the phone did not answer within a second - holds the run the same way,
    with or without the companion: the rest and its Enter don't go. Limits:
    two chats with the same title (two contacts named "Mama") shown in the
    same reused view can't be told apart, nor chats in an app that shows
    no title the companion can read - there the view says so when the
    typing begins; the title is found by its place on the screen, so a bar
    the companion doesn't recognise may be taken for it. Typed text is
    sent in short batches; no key repeat, nothing doubled. Without the
    companion's text path (no companion, or "control over ADB" chosen),
    plain ASCII goes as `adb shell input text` and every other character
    through the clipboard (cleared after the paste); a piece that can't go
    whole this way is refused whole - none of it is typed - and holds the
    run; there is no field check then. Password fields are only ever set by the companion, never typed
    as keys or pasted; Backspace there takes the last character off and
    sets the field again.
  - Enter is a new line and Shift+Enter sends, as the apps ship
    (WhatsApp's "Enter is send" and Telegram's "Send by Enter" are off by
    default); a checkbox per app turns it round, kept in the settings -
    turn on the app's own setting with it. With the companion, Enter
    presses the field's keyboard action, which some apps take as "done"
    (the keyboard closes, nothing is sent): when the field loses the
    focus after it, the view says the app did not send; otherwise it says
    once per app that the phone can't confirm the send - check the field
    and use the app's send button if the text is still there. Esc is
    Back, Ctrl+Shift+H Home, Ctrl+Shift+R Recents.
  - **Files and media into a chat:** drop files on the live view (or use
    **Send to app…**) and pick the app; the file goes into the phone's
    Download and the app's own share screen opens, where you pick the
    chat. Shared files are removed again after an hour or when the view
    stops.
  - **Clipboard both ways:** Paste sends text to the phone; **Phone
    clipboard → here** brings the phone's text into this computer's
    clipboard, or saves an image into the folder on the left. A clip the
    phone marks sensitive (Android 13's flag, set by password managers
    that use it) is never sent; a clip from an app that doesn't mark it
    is sent like any other.
  - **Protected screens:** Signal's screen security, Telegram's secret
    chats and WhatsApp's view-once media are black to every screen
    capture. The view says which app and how to turn it off there if the
    app allows it. For Telegram (and its forks) it names the three
    causes: *Settings → Privacy and Security → Passcode Lock → "Show App
    Content in Task Switcher"* off makes every screen protected (turn it
    on); channels and groups with "Restrict saving content", set by their
    admins; and secret chats, always protected. It never works around it.
    Taps and typing still work.
  - **Notification mirror** (off by default): the notifications of the
    apps ticked in the companion app - title and text only - shown while
    the view runs. Opening a chat or a quick reply acts as you on the
    phone, so it also needs the companion's remote-control switch; with it
    off the mirror only shows. Kept in memory only.
  - A row of the installed messengers to open; the wheel scrolls; a held
    click is a long press (reactions, menus), a right click too if
    chosen; the screen can be kept on while the view runs - only with the
    companion's "Keep the screen on" switch (off by default, asked again
    after a reconnect, let go at once when unticked) and the
    checkbox here; it ends with the connection, also after an unplug or a
    crash. Calls are answered or hung up with a
    tap; their audio stays on the phone.
  - Every part has its switch in the companion app on the phone. See
    [SECURITY](../SECURITY.md).
- **Messages and contacts**, through the companion:
  - **Conversations and contacts** load when the tab connects, page by
    page on the worker (the window never waits for them): up to 5,000
    conversations, 10,000 contacts and 5,000 messages of a conversation
    ("Load older messages" at its top); past that the tab says how many
    it shows of how many. **Reload** reads everything again (while not
    connected: **Connect now**), and so does a permission granted with
    **Grant … over ADB** - every permission the companion lacks has its
    card, named at connect, with **Grant all** when there are several.
  - Every list says when it is loading or empty. A conversation without
    SMS or MMS says why: on a phone with RCS ("Chat" messages in Google
    Messages) those chats are kept by the Messages app itself, not in
    Android's SMS store the companion reads - they can't be shown here.
    MMS pictures and files show as `[picture]` / `[attachment: name]`,
    each message with its time (UTC). The companion lists what Android
    lets a non-default SMS app read: drafts, queued and failed messages
    are not in it.
  - **Contacts:** a name or a number opens the conversation with that
    number (compared as Android does: `+49 151 …` and `0151 …` are one),
    else starts a new message to it; a number several accounts added is
    listed once; a contact without a number says so. A group
    conversation's reply goes as one SMS to each member, never as a group
    MMS (the question says how many).
  - **Privacy mode** hides numbers, names and texts; while it is on, a
    strip says so ("Privacy mode is on: names, numbers and texts are
    hidden") with **Show them** to turn it off - in the Messages tab and
    above the Screen tab's notification mirror. It is kept in the
    settings.
  - An error stays until the same request works or you hide it (×); a
    request while not connected is answered, never dropped.
  - Every send asks first, in one question for every path.
  - A send is written to disk before it goes, and kept until the phone
    says how it went; once it is sent or delivered, its text and numbers
    are no longer kept (see SECURITY.md). A send whose answer was lost shows **?** and keeps
    its text until the phone is asked again; it is never sent twice, as
    every send has its own name (`client_ref`).
  - "Not sent" only with proof: an error answer, nothing written, or the
    phone's send store showing it was never accepted (with no clock
    involved). Only then is "Send again" offered, and it asks.
  - A process killed mid-send and two windows on one phone are tested.
- **Files.** Two panes, this computer and the phone:
  - copy and move inside each side and across: the buttons, F5 (copy) and
    F6 (move) to the other pane, Ctrl+C / Ctrl+X / Ctrl+V between panes
    and folders, or drag and drop between the panes and onto folders
    (Ctrl copies, Shift moves; without them a drop inside a pane moves and
    one across copies). Files dropped from the desktop on the Files tab
    ask where they go - "the phone: <its folder>" or "this computer:
    <its folder>" - as winit 0.30 tells no position for a drag from the
    desktop (X11, Windows, macOS); under Wayland winit takes no drop from
    the desktop at all (use the PC pane and "Copy to phone", or start with
    `WAYLAND_DISPLAY=` for X11). Files dropped on a tab that takes none
    are said, never copied out of sight. Dragging out of the window to
    the desktop is not possible (winit 0.30 has no drag source): copy to
    the PC pane instead;
  - a move across the cable is asked first. Each file is copied and
    verified (its size, and its SHA-256 on both sides while the job is at
    most 512 MiB); only then is its source removed, and only if the whole
    copy went without an error - otherwise every source is kept. Inside
    the phone a move is a rename when it stays on one file system, else
    the same verified copy. Nothing moves into itself, and a root is
    never moved - by any name: paths are compared as the phone and this
    computer resolve them (links, `/sdcard` and `/storage/emulated/0`,
    the storage's mount views such as `/mnt/user/0/emulated/0`), and by
    identity (device and inode), so a move into the folder a source is in
    already, under another name, is left. A source still written to (its
    size or time changed since its copy) is kept, and said. A link is
    moved as the link, never what it leads to. A move or a copy that is
    stopped (a cancel, the cable) says what it had done by then;
  - names that are one name on the target - the phone's shared storage,
    Windows and macOS ignore case - get a number ("readme (2)"), also
    across the sources of one job: `README` and `readme` never overwrite
    each other. A rename that only changes case works there too;
  - a right click: open or preview, copy, cut, paste, rename, delete, new
    folder, properties (size, permissions, time; a folder's size counted
    in the background), copy the path - and **Install on Android** for
    APKs (several selected: one app's base and splits), on this phone or,
    with several connected, the one chosen. An APK on the phone is
    installed from its path, or from a copy in `/data/local/tmp` where the
    package manager can't read it;
  - columns that sort (name, size, date, type), hidden files on or off, a
    breadcrumb, back, forward, up, refresh, a filter, a double click opens
    or previews, and the keyboard: arrows (Shift for a range), Home, End,
    Page Up/Down, Enter, Backspace, Alt+arrows, Ctrl+A, F2 rename, F7 new
    folder, Del/F8 delete, Ctrl+R refresh, Tab or Ctrl+Left/Right for the
    other side, Alt+Enter properties, Ctrl+Shift+C the path, Ctrl+I
    install. The side with the keyboard has a ▶, "(keyboard)" and a
    frame. Folders of 200,000 entries sort and filter within a frame;
  - Ctrl+V pastes what was copied or cut in the program (files copied in
    the system's file manager are not seen: egui hands over no file
    clipboard - drag them onto the window instead);
  - each job has its progress, a cancel and its result; errors are listed
    per file, and the others go on. Deletes are jobs too. The 50 newest
    ended jobs are kept. A job of a phone that went away (or came back
    under another connection) is kept to its end; a copy on this computer
    alone goes on through a hiccup of the phone's connection;
  - new folder, rename and delete. A delete on the phone is asked first,
    names the phone, and checks it is still the same phone; a delete on
    this computer is asked too (it does not use the trash).
  - Names with spaces, quotes, newlines or invalid UTF-8 round-trip,
    because listings use ADB's sync protocol, never `ls`.
  - Uploads land under a temporary name and are renamed when complete.
  - Big trees go on four lanes, each with a connection of its own: about
    3.4 times faster than one with 2 ms per round trip. Folders are made
    in one command, renames batched, and modification times kept both
    ways.
  - If a file exists: skip, overwrite, rename (keep both: "a (2).txt"), or
    copy only if newer. "Overwrite" holds for the session only: each start
    is back at "skip". A folder moved onto a folder of that name is merged
    file by file.
  - **Sync** compares a folder of this computer with one on the phone by
    size and time, shows what it will copy (one way or both, newer wins),
    then copies. It never deletes.
  - **Preview** of the selected file: pictures (JPEG, PNG, BMP, known by
    their bytes, never by their name), text (its start, cleaned), or a hex
    view. The last preview stays until the next is ready.
- **Apps.**
  - Details of the selected app: its version, and its runtime permissions,
    each one a switch (granted or revoked, then read back). The dumpsys
    output is refused when a section shows up twice, because a version
    name can imitate dumpsys lines.
  - Disable or enable. Back up: the APKs with a `meta.json` (version,
    SHA-256 of each APK). Several APKs dropped together (a base and its
    splits) are installed in one session.
  - The list with versions, uids, and system and disabled flags.
  - Install: drop an `.apk` on the window, or **Install APK…**: a browser
    of this computer's folders or the phone's, where one APK (or a base
    and its splits) is picked. One from this computer is streamed to
    `cmd package install`, with no copy left on the phone. The browser
    remembers its last folder on each side.
  - Force stop and APK export.
  - Clear data and uninstall, each asked first, with the identity check.
- **Logcat.**
  - Follows the phone's log in its binary format, so a message cannot fake
    entries.
  - Keeps 200,000 lines.
  - Filters by level, tag, text, or a regular expression in linear time, so
    no pattern can freeze the window.
- **Network.** The phone's sockets (`/proc/net` over ADB) with the app
  each belongs to, the active network, VPN and Private DNS. Addresses are
  shown as they are: no names are looked up from this computer. The DNS
  observer (which shows the queries themselves) is a separate app,
  designed in [`android/dns-observer/SPEC.md`](../android/dns-observer/SPEC.md)
  and not built yet.
- **Certificates.**
  - The phone's system CA store, and with root the user store, with
    subject, issuer, validity, key and SHA-256.
  - Adding a user CA: copied to the phone's Download folder, Settings
    opened, and the user installs it there (Android 11+ allows it only
    there). Removing one: Trusted credentials opened.
  - With root, a CA into the system store until the next restart, behind
    the typed serial, strong warnings and the identity check.
- **Fastboot.** Phones in bootloader mode appear in the list, through the
  platform's `fastboot`, which is taken from an absolute path only (never
  the current folder).
  - Restart, active slot, flash (image checked: not a ZIP, a valid sparse
    header, not larger than the partition, boot/vbmeta headers), boot an
    image once, erase, format, lock and unlock.
  - Every change is asked first. Erase, format, lock/unlock, flashing
    outside the safe list, both slots, or an image with warnings need the
    phone's **serial typed**. Right before the run the phone is read again:
    the same product, serial, lock state and slot, the only phone with its
    serial, on the same USB port, the image file unchanged. Otherwise
    nothing runs.
  - Each change is journaled (its last line says how it ended, with a
    random token). Closing the window during a write asks first, "Keep
    waiting" being the default; a flash left running keeps its journal.
- **Shell.** Commands with stdout and stderr apart, the exit status, cancel
  and history.
- **Device info** (and **Root?**: whether `su` gives root).
  - Model, Android version, patch level, fingerprint, boot state, battery,
    storage, memory, display and uptime.
  - A screenshot, which can be saved.
  - Restart into the system, the bootloader, recovery, fastbootd or
    sideload, asked first.

Settings (the trust switch, privacy mode, previews, the conflict rule,
the PC folder, the window's size) are kept between runs, in the user's
config folder. Earlier fastboot changes are listed at start-up, and one
that never said how it ended is flagged.

## Phone screen off while mirroring

The phone's own display dark while its screen is mirrored here, as with
scrcpy's `--turn-screen-off`: the phone is not locked and does not sleep,
the view and control go on, only its panel is off - for a phone on the
desk, to save its battery and keep its screen from others' eyes.

- **📴 Phone screen off** in the live view's toolbar turns it off and on
  at any time, while the view shows the phone's screen (not while the
  phone asks for the capture's consent: that needs its screen). **Turn
  the phone's screen off when the view starts** (under the toolbar, off by
  default, kept in the settings) does it once the first picture comes.
- **It comes back on** when you untick the toggle, stop the view, the view
  fails, the phone is unplugged, or the program quits. When the program
  crashes or the cable goes, the phone does it itself: the helper turns
  the display on when its connection ends, and should the helper itself
  be killed, its guard (a second small process on the phone, in a session
  of its own) does. The phone's power button always works: pressed twice,
  Android lights the display - the toggle then goes off and says so.
- **How**, per Android version (the way scrcpy does it, through the
  platform's display power call as the shell): Android 8-9 the built-in
  display; Android 10-13 every physical display (a foldable's both);
  Android 14 and newer through the system server's DisplayControl.
  Android 15's `cmd display power-off` is not used: scrcpy found it
  unreliable, and nothing would turn the display back on after a crash.
- **The helper** is `axross-adb-display-<version>.jar`, a release asset of
  the axross companion (built reproducibly in its CI, its docs/ADB-DISPLAY.md).
  The program finds it beside itself (the release archives carry it) or
  downloads it from the companion's GitHub release with a click; it is
  checked against the SHA-256 pinned in this build before it is pushed,
  again on the phone before it runs, and it deletes itself from the phone
  as it starts. It needs no install, no permission and no companion
  switch. Until the companion release with the helper is out, the toggle
  says it is not available in this build.
- **Limits:** if the phone's system restarts, Android sets the display up
  anew (on). Some phones keep the touch screen active while the panel is
  off - a touch on the dark phone still reaches the app. Keep the screen
  on (the checkbox in the view) as well, or the phone's screen timeout
  locks it as usual.

## Quick switches

The **Tools** tab: the phone's switches you change most while testing or
demoing, each with the phone's value as read, and changed with a click.

| Switch | How (as the shell) | Note |
|---|---|---|
| Dark theme | `cmd uimode night yes/no` | Android 10+ |
| Display size | `wm density <dpi>` / `wm density reset` | Android's steps of the phone's own density, or a number |
| Font size | `settings put system font_scale` | 85-130 % |
| Screen timeout | `settings put system screen_off_timeout` | 15 s - 30 min |
| Animations | the three animation scales, 0 or 1 | |
| Stay awake while charging | `settings put global stay_on_while_plugged_in 7` | |
| Show taps, Pointer location | `settings put system show_touches` / `pointer_location` | |
| Show layout bounds, Debug GPU overdraw | `setprop debug.layout` / `debug.hwui.overdraw`, apps told to redraw | |
| Developer options | shown; **Open developer options** opens them on the phone | turning them off could end USB debugging: not offered |
| Wi-Fi | `cmd wifi set-wifi-enabled` (Android 11+), `svc wifi` before | not over wireless debugging (it would cut the connection) |
| Bluetooth | `cmd bluetooth_manager` (Android 13+), `svc bluetooth` before | Android 8+ |
| Mobile data | `svc data` | |
| Airplane mode | `cmd connectivity airplane-mode` | Android 11+ (older ones let only the system); not over wireless debugging |

- Every change is **read back**: a phone that does not let the shell
  change a switch (some makers lock the radios) is said as "not allowed
  from ADB on this phone", and the value shown stays the phone's. A switch
  this Android or this connection can't change is greyed, with why; the
  radios then get **Open on the phone**.
- **Restore what buddy changed** puts back every switch buddy changed on
  this phone, as it was before buddy's first change. The originals are
  kept in `switch-journal.json` beside the settings (0600), per phone (by
  its android_id, never its serial), so a restore works after a restart
  or a crash too; restored switches are forgotten. A change made on the
  phone in between is overwritten - the button's tip lists what it will
  touch.

## Bug report

The **Tools** tab: **🐞 Make a bug report** asks the phone for a full bug
report (`bugreportz -p`, what `adb bugreport` runs - Android 7 and newer)
and saves it as a ZIP on this computer.

- **Progress:** the phone's own gathering (one to several minutes), then
  the copy. **Cancel** ends it at once; a partial file is removed. Android
  may still finish the report in the background and keep it in its bug
  report folder, which only the shell and the system can read - with
  "delete the phone's copy" on, buddy deletes a finished one it knows of.
- **Where:** the folder you choose (the Files tab's by default, kept in
  the settings), as `bugreport-<phone>-<date and time>.zip` - the phone by
  its hashed serial, never the serial; a new name when one exists, never
  over a file. Written readable by you only (0600 on Linux and macOS) and
  renamed into place only when whole and checked (a ZIP, the phone's
  size).
- **Size:** estimated before you start, from the phone's earlier reports,
  else the usual 10-40 MB.
- **The phone's copy** is deleted once the ZIP is here (on by default).
- **Privacy:** a bug report holds personal data - the system and app logs
  (which may hold parts of messages, e-mail addresses, phone numbers),
  account names, recent locations, Wi-Fi networks, Bluetooth devices,
  installed apps. buddy never uploads it anywhere and never logs its
  content; share it only with people you trust. SECURITY.md, "Bug
  reports".

## The companion app

The live view with input, messages, the clipboard and notifications need
the axross companion app (0.2.1) on the phone. When it is missing or older,
the **Screen** and **Messages** tabs show a card:

- **Install from this download** - the APK beside the program (the
  release archives carry it: Linux and Windows next to the program, macOS
  inside the .app's `Contents/Resources`; a package may put it in
  `share/axross-android-buddy/`).
- **Download from GitHub and install** - only when there is no bundled APK,
  and only on that click: the companion's release by its tag, never
  "latest" (see [SECURITY: network access](../SECURITY.md#network-access)).
  A proxy from the environment is used: the first of `ALL_PROXY`,
  `HTTPS_PROXY`, `HTTP_PROXY` (or their lower-case forms) that is set;
  hosts in `NO_PROXY` go without it. The proxy is only asked for
  `CONNECT github.com:443` (and GitHub's download host after the
  redirect), every host checked against the program's list first, and TLS
  runs end to end through it, checked against the root certificates built
  into the program. SOCKS is not supported: the download is then refused.
  To go without the proxy, start the program with `NO_PROXY=*`
  ([SECURITY: a proxy](../SECURITY.md#a-proxy)).

Either way the APK's SHA-256 must be the one pinned in the program before
anything touches the phone; it is installed with `pm install -r` (never a
downgrade). Then open **axross companion** on the phone and turn on what
you want under *Computer control* - *Share the screen with the computer*,
*Let the computer tap, swipe and type* (with "axross companion" turned on
in Settings → Accessibility; the app has a button for it) - and click
**Connect again** on the card.

When a tap, a swipe, a key, typing, a paste, the clipboard, a share, the
notification mirror or the screen itself is refused because its switch is
off, the Screen tab shows one card - "Remote control is off on the phone"
(or the screen, the clipboard, ...) - with **Open the switch on the
phone**: the companion app opens on the phone scrolled to that switch,
marked (`am start ... ShellStartActivity --es show_optin <switch>`, a
companion with the capability `optins.show`). Only your tap on the phone
turns it on; the program never sets a switch. When the companion says it
is on, the card goes and input works at once, on the same connection; the
live view refused for the screen switch goes on by itself (Android still
asks before the screen is shared). What was refused is never done later
(no delayed taps): do it again. An older companion can't open its
switches: the card then says which one to turn on in the app.

## Themes and designs

**View → Theme** (or **View → Settings…**, with a preview of every theme)
changes the look at once, no restart: **Follow system** (dark or light as
the system is, switched live when it switches), **Dark**, **Light**, **High
contrast** (every text at least 7:1, WCAG AAA), and three designs of our
own: **Neon Dusk** (a violet night with a sunset's orange and pink),
**Slate** (calm grey-blue) and **Paper** (warm light). Next to the colours:
the **scale** (90–150 %), the **density** (comfortable or compact) and the
**corner rounding** (0–12 pt). All of it is kept in the settings file; a
value the program does not know falls back to Follow system (or the
default) and says so. **Ctrl+plus** and **Ctrl+minus** change the scale,
**Ctrl+0** puts it back to 100 %, and **View → Reset appearance** puts
everything back; a window too small for a tab at a large scale scrolls,
so no control is ever out of reach.

The colours that warn - destructive fastboot changes, root, the system CA,
"same serial twice" - are a clear red in every theme, and every text pair
reaches WCAG AA (4.5:1); tests check both for each built-in theme.

### Custom themes

Put them in `themes.toml` next to the settings file (Linux
`~/.config/axross-android-buddy/themes.toml`, macOS `~/Library/Application
Support/axross-android-buddy/themes.toml`, Windows
`%APPDATA%\axross-android-buddy\themes.toml`). The file is read when the
program starts and by **View → Reload custom themes**:

```toml
[themes.harbour]          # the id: a-z, 0-9 and -, at most 32
name = "Harbour"          # shown in the menus (1-40 characters)
base = "dark"             # dark, light, high-contrast, neon-dusk, slate or paper
# dark = true             # optional: egui's dark or light widgets (else the base's)

[themes.harbour.colors]   # any of the tokens below, as "#rrggbb"
bg = "#10202a"
window = "#132631"
text = "#e8f0f4"
accent = "#2f7fa8"
```

Every colour not given is the base theme's. The tokens: surfaces `bg`,
`window`, `extreme`, `faint`, `code`; text `text`, `text_weak`,
`text_strong`; widgets `widget`, `widget_hover`, `widget_active`,
`widget_stroke`; `accent`, `accent_text`, `hyperlink`; states `ok`, `warn`,
`error`, `info`, `muted`; danger `danger`, `danger_bg`, `danger_text`; the
live view `view_frame`, `overlay_bg`, `overlay_text`; SMS `bubble_in`,
`bubble_out`, `bubble_text`; files `row_dir`, `row_file`, `row_stripe`; the
shell `shell_bg`, `shell_text`, `shell_err`, `shell_cmd`; bars `notice_bg`,
`notice_text`, `alert_bg`, `alert_text`; Logcat `log_verbose`, `log_debug`,
`log_info`, `log_warn`, `log_error`.

Every value is checked, and every problem is named in a notice at the top
of the window - one bad value never stops the rest: a value that is not
`#rrggbb`, or a name not known, is left out (the base's is used); a theme
whose text could not be read on its background is left out; a `danger`
colour that is not a clear red readable on the background is replaced by
the base's (the warnings must stay unmistakable); pairs below WCAG AA are
named. At most 32 themes, 256 KiB.

## The rule: the window never hangs

All ADB, file and network work runs on worker threads with deadlines and a
cancel. The GUI thread only draws and reads state. This is enforced in three
ways:
- `scripts/check_gui_thread.py` in CI;
- a debug-build guard that panics when a frame reaches a blocking call;
- time-budget tests against a hostile fake ADB server that never answers,
  trickles a byte at a time, or floods the log.

See [SPEC section 9](SPEC.md#9-freeze-safety-a-strict-project-rule).

## Troubleshooting

### The phone keeps disconnecting

1. **Try another USB cable or port first.** A worn cable or a weak port is
   the usual cause: adb loses the phone for a moment while the kernel log
   (`dmesg`) can stay silent. A USB 2 port often helps; avoid hubs and
   front-panel ports.
2. **Two adb versions.** Android Studio, scrcpy or a distribution package
   may bring an adb of another version; each one stops the other's server
   ("adb server version (41) doesn't match this client (39); killing...").
   The connection log then says *the ADB server was restarted*. Use one adb:
   `which -a adb`, `adb version`.
3. **Programs that open the phone's USB connection:** MTP/gvfs (the file
   manager mounting the phone), KDE Connect, ModemManager (it probes
   USB serial devices; a udev rule `ENV{ID_MM_DEVICE_IGNORE}="1"` for the
   phone, or stop it), fwupd.
4. **USB power saving (autosuspend)** can drop an idle phone:
   `cat /sys/module/usbcore/parameters/autosuspend` (-1 is off), or the
   phone's `power/control` set to `on`.

What to look at while it happens:

- **View → Connection log…** in the program: why each phone was lost
  (removed from the server's list, offline, another transport, the server
  restarted or another version of it), with the time; the phone's row on
  the left shows its last ones.
- `adb track-devices -l` (the server's own list, live), `which -a adb`,
  `adb version`, the adb server's log `/tmp/adb.$UID.log` (Linux), and
  `journalctl -f` (or `dmesg -w`) for the kernel's view of the USB device.

### How to send a log

Turn on **View → Debug log** (or start with `--debug`), let the problem
happen, then **View → Open the log folder** and attach `buddy.log` (and
`buddy.log.1` if it rolled over). The log holds no message, notification or
clipboard text, contact names, phone numbers or typed text, serials are
hashed and file paths are left out ([SECURITY: the log](../SECURITY.md#the-log));
read it before you send it all the same.

The log: `buddy.log` in `$XDG_STATE_HOME/axross-android-buddy/` on Linux,
`~/Library/Logs/axross-android-buddy/` on macOS,
`%LOCALAPPDATA%\axross-android-buddy\logs\` on Windows; five files of at
most 5 MB, mode 0600. Levels: error, warn, info (the default), debug,
trace - `--log-level LEVEL`, `BUDDY_LOG=LEVEL`, `--debug`; `--log-stderr`
writes it to standard error too; `--log-paths` adds file paths at trace
level.

## Requirements

- Android **platform-tools** (the `adb` server, and `fastboot` for phones
  in bootloader mode, found at an absolute path only). The
  program talks to the adb server on `127.0.0.1:5037`. It honours
  `ADB_SERVER_SOCKET` / `ANDROID_ADB_SERVER_PORT`, but only on loopback.
- USB debugging on the phone, and this computer allowed on it.
- A GPU with Vulkan, Metal or DirectX 12 (egui on wgpu).
- No network: the program talks to the adb server on this computer only.
  The exceptions are the update check, once you allowed it or ask by hand
  ([Updates](#updates)), and the companion's download, on an explicit click
  ([SECURITY](../SECURITY.md#network-access)); offline, the APK in the
  release archive covers it.

## Install

Each release on GitHub has the program for Linux, macOS and Windows, each
packed with its licences, the README, SECURITY.md and CHANGELOG.md (their
links to the rest of the documentation go to GitHub, at the release's
tag), and a `SHA256SUMS` signed by the maintainer -
check them first: [RELEASING](RELEASING.md#checking-a-release-anyone).

- **Linux x86_64** (glibc 2.34 or later: RHEL/AlmaLinux 9, Ubuntu 22.04,
  Debian 12 and newer): unpack `axross-android-buddy-X.Y.Z-linux-x86_64.tar.gz`
  and start `axross-android-buddy`. A desktop entry is beside it: copy it
  to `~/.local/share/applications/` and give its `Exec=` the program's
  full path. A phone shown as "no permissions" needs Android's udev
  rules (`android-sdk-platform-tools-common` on Debian and Ubuntu,
  `android-tools` on Fedora, `android-udev` on Arch).
- **macOS 11 or later** (Apple silicon and Intel): open the DMG and drag
  `axross-android-buddy.app` to Applications. The app is **not signed or
  notarised**, so the first start is refused: open it once with a right
  click → Open, or allow it in System Settings → Privacy & Security →
  Open Anyway (or `xattr -d com.apple.quarantine
  /Applications/axross-android-buddy.app`). The bundle is not signed as
  a bundle (each binary carries only the linker's ad-hoc signature): on
  Apple silicon a quarantined copy may be called "damaged" instead -
  the `xattr` line above is the way then. fastboot is looked for on
  `PATH`, in the SDK's platform-tools and in Homebrew's folders
  (`/opt/homebrew/bin`, `/usr/local/bin`); View → Settings names it
  otherwise.
- **Windows 10/11 x64**: unpack the zip and start
  `axross-android-buddy.exe` (no Visual C++ runtime needed). SmartScreen
  may warn about an unknown publisher: More info → Run anyway.
  `--help` and `--version` print in the terminal it was started from.
- **From crates.io**, built on this computer (Rust 1.99 or later and a
  C compiler, for `ring`; the window's system libraries are loaded at
  run time, no development packages are needed):

  ```sh
  cargo install --locked axross-android-buddy
  ```

  The same program with the default features (`net`: the companion's
  download on a click; `updater`: the check for new versions); there is
  no companion APK beside it, so the companion comes from that download.
  Update it the same way (`cargo install --locked axross-android-buddy`
  again): the program tells a cargo install and does not replace itself,
  its update notice says to use cargo.
  `--features release` adds the release builds' compile-time check of the
  companion pin (checked before every publish anyway);
  `--no-default-features` builds it without any network access.

### Updates

The program updates itself from its GitHub releases - only with your
consent. At the first start a line at the top asks *Check GitHub for new
axross-android-buddy versions once a day?*; until you answer yes, nothing
is checked (the answer is kept in the settings; **Help → Check once a
day** changes it). **Help → Check for updates…** checks by hand at any
time. A check asks `api.github.com` for the latest release and fetches its
`SHA256SUMS` and `SHA256SUMS.sig`: nothing is sent but the requests (no
identifier), through the proxy from the environment as for the companion's
download ([SECURITY](../SECURITY.md#updates)).

A release is offered only when it is newer than the running program (never
a downgrade), no pre-release, and its `SHA256SUMS` is signed with a key
pinned in the program (`security/release-keys.txt`): an unsigned or wrongly
signed release is never shown. The notice names the version, shows the
release notes and offers **Update**, **Later** and **Skip this version**
(the daily check does not offer a skipped version again). **Update**
downloads the archive for this system beside the program, with a progress
bar and **Cancel**; its SHA-256 must be the signed one, the new program
must answer `--version` with its version, and only then one rename puts it
in place (Linux and macOS; Windows renames the running program to
`axross-android-buddy.exe.old` first and removes it at the next start - on
Linux and macOS a `.old` file is yours and is never touched). The
companion APK the release put beside the program is replaced by the new
archive's; any other companion APK there is yours and is left alone. A
slow link is fine: the download ends only when no data came for 30 s, or
after a limit that grows with the archive's size (about 10 minutes for
15 MB, room for a link of about 250 kbit/s). A failure or a cancel before
that rename leaves the program as it was. **Restart now** closes the
window and starts the new version with the same arguments (from a
terminal it leaves it again, as any start does); while a change runs the
close is asked first, and **Keep waiting** there takes the restart back.

Not updated by themselves: a program installed by a distribution's package
(the package installs `/etc/axross-android-buddy/no-update-check`, or
builds without the default feature `updater`) - the package manager
updates it; a program in a folder you cannot write (`/usr/bin`) or a
quarantined macOS app - the notice links the release page instead; a
program installed with `cargo install` (built from crates.io or git, or in
cargo's `bin` folder) - the notice says to update it with cargo; and a
build from source.

**macOS:** the system keeps the quarantine mark on an app copied from the
DMG even after you allowed it (right click → Open, or Open Anyway), so
such an app is usually **not** updated by itself - the notice links the
release page. Replace the app with the new release's from the DMG, or
remove the mark once (`xattr -d com.apple.quarantine
/Applications/axross-android-buddy.app`): it then updates itself.

### Starting from a terminal

Started from a terminal on Linux, the BSDs or macOS, the program leaves it:
it starts itself again in a session of its own (no terminal; standard
input, output and error on `/dev/null` - what it says is in its log), and
the shell's prompt comes back at once. Closing the terminal does not end
it. The first start waits up to 1.5 s for the window: a start that fails
before it opens (no display, no GPU) is printed on the terminal, and the
command ends with 1.

It stays in the terminal with `-f` / `--foreground`, with `--log-stderr`
or `--debug` (their output is wanted there), with `BUDDY_FOREGROUND=1`,
for `--help` and `--version`, and when it was not started from a terminal
at all (a desktop entry, the macOS Finder: nothing changes there). On
Windows the release program is a GUI program (no console window), which
cmd and PowerShell do not wait for: it needs nothing of this.

## Building

```sh
cargo build --release          # target/release/axross-android-buddy
cargo test --workspace         # the fake ADB server; no phone needed
python3 scripts/check_gui_thread.py
```

### The README's pictures

`docs/screenshots/*.png` are made by the program's real window, never by
hand and never from a real phone:

```sh
cargo run --example screenshots              # writes docs/screenshots/*.png
cargo run --example screenshots -- <folder>  # or somewhere else
```

[`examples/screenshots.rs`](../examples/screenshots.rs) runs the window
(egui_kittest on wgpu, 1400×900) against the fake ADB server with a demo
phone whose data is all invented - its photos and folders, apps, SMS and
contacts, sockets (documentation addresses), CAs, log and the home screen
it streams, drawn by the example. The PC side is a demo folder made for
the run (`~/Pictures` in the pictures); settings and state go to the
run's own folders. The text uses the program's own fonts and then the
system's fallback fonts, as the real window does; a character no font can
draw stops the run instead of becoming a box. It needs a GPU adapter (on
Linux without one, Mesa's lavapipe). Look at every picture before
committing one.

### The workspace


| crate | what |
|---|---|
| `crates/buddy-adb` | The adb server's host protocol: devices, transports by id, shell v2, exec, sync, `localabstract:` streams. Deadlines and cancel on every call. |
| `crates/buddy-device` | Typed operations on one device: files, packages, logcat, info, identity. Commands are built from quoted argv. |
| `crates/buddy-companion` | The companion's protocol 2 client (revisions 3 and 4): the mutual HMAC handshake, sessions whose reader never waits, the APK pin, screen, input, the field token, the clipboard, the notification mirror. |
| `crates/buddy-messages` | The outbox and the send rules: written before a send, leased per send, "?" for uncertain sends, "not sent" only on proof. |
| `crates/buddy-cert` | A minimal, fuzzed DER/X.509 reader for display, PEM, Android's CA file names; the phone's CA stores. |
| `crates/buddy-fastboot` | The platform's fastboot: argv only, a process group, journaled changes, image checks, the typed-serial rule, identity checks; a fake fastboot for the tests. |
| `crates/buddy-media` | Picture decoders behind one trait (JPEG; H.264 later), the MJPEG AVI writer. |
| `crates/buddy-rt` | The job runtime on std threads: hierarchical cancel, deadlines, the scheduler (classes, per-phone limits, an Interactive reserve) and its worker pool. |
| `crates/buddy-fake` | A fake adb server with fake phones and a fake companion, threaded, with hostile modes, for the tests. |
| `axross-android-buddy` | The program: egui shell, Hub, workers, panes. |

On crates.io the crates are `axross-buddy-<x>` (`crates/buddy-adb` is
`axross-buddy-adb`), each still `buddy_<x>` in Rust; `buddy-fake` is the
tests' only and is not published ([RELEASING](RELEASING.md#cratesio)).

## Documentation

- [SPEC](SPEC.md): the architecture, the ADB layer, the companion
  protocol extension, the security model, freeze safety and the phase plan.
- [SECURITY](../SECURITY.md): what goes where - messenger apps, the
  clipboard, notifications, protected screens.

## Licence

Apache-2.0, see [LICENSE](../LICENSE). Third-party crates and their licences
are listed per platform - [Linux](../THIRD_PARTY_LICENSES.md),
[Windows](../THIRD_PARTY_LICENSES-windows.md), [macOS](../THIRD_PARTY_LICENSES-macos.md)
(the same crates for Apple silicon and Intel) - made from `Cargo.lock` by
`scripts/third_party_licenses.py`, checked in CI.
