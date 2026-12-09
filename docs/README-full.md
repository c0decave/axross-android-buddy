# axross-android-buddy - the full README

The short one, with pictures and a quickstart: [README](../README.md).

Full control of Android phones from the desktop, in Rust: files, apps,
Logcat, a shell and device info over ADB. With the axross companion app it
adds the screen, remote control, screen reading, the clipboard, messages and
more. It takes over the Android part of [axross](https://github.com/c0decave/axross),
written fresh, and goes further.

> **Status: 0.2.2**
> ([the release](https://github.com/c0decave/axross-android-buddy/releases/tag/v0.2.2),
> [CHANGELOG](../CHANGELOG.md), [RELEASING](RELEASING.md)). The ADB layer
> (USB and Wi-Fi), the device list (several phones at once), the screen
> and remote control (H.264 with Cisco's OpenH264, the ADB fast mode, the
> phone's sound), messenger apps, messages
> and contacts, the companion's tab, the file manager (phone to phone
> too), the network view, the Modem tab, certificates, apps, fastboot,
> Logcat, the shell and device info work. 0.2.2 needs the companion
> 0.4.1 (released; its APK and the ADB helpers - the phone audio's, the
> fast mode's, the screen-off one - are pinned from its signed
> `SHA256SUMS`; on a phone with it installed the helpers run from its
> APK). Still to come: the DNS observer app and
> the rest of the [phase plan](SPEC.md#7-phase-plan).

## What it does now

- **Several phones at once.** Each one is kept apart by its ADB transport,
  not by its serial alone, so two phones that report the same serial stay
  two phones. Labels are shortened to the shortest prefix that tells the
  serials apart. Each phone has a colour of its own while it is listed -
  a dot beside its name in the device list, the panes, the job rows and
  the questions - and a name: its model and a short hash of its serial
  (`Pixel 7 · #3fa2`), with its transport when two phones share a serial
  (the colour is never the only sign).
  - **Act on several phones** (0.2.0): with two or more connected, a box
    beside each phone in the list and **Act on N checked phone(s)…** open
    a view of their own: pick files on this computer, then **Install N
    APK(s) on each** (one app's base and splits, or apps one by one; an
    installed app is replaced), **Push N item(s) to each phone's folder**
    (with the conflict rule), **Screenshot each** (PNG files in the folder
    shown, named by each phone's hashed serial, 0600) or **Restart
    each…**. Every phone gets a row with its progress and result; one
    that fails fails alone. A restart and a push that overwrites are asked
    once: the question lists every phone with its serial and transport,
    reads each one's identity (yes is off until all are read) and each job
    checks it again right before. A phone whose serial another device has
    gets nothing that loses data (its row says why); a restart is allowed
    and checked by its transport. A phone not ready gets a row saying so.
- **Without a cable** (0.2.0): pairing by QR code or pairing code
  (Android 11+), known phones reconnected after a drop, `adb tcpip` for
  older phones - see [Wireless](#wireless).
- **Screen.** The phone's screen live, three ways:
  - **Through the axross companion** (0.4.1: protocol 2, revisions 3 to
    5, and `optins.show`): JPEG pictures, or **H.264** once you turned on
    Cisco's OpenH264 (below) - the companion's hardware encoder, up to 60
    pictures a second. A lost picture asks for a key frame at once. If
    H.264 does not decode on this computer (no decoder, three key frames
    in a row that fail, or no picture for 8 s), the view goes back to JPEG
    by itself and says so; the phone asks for its screen once more (one
    consent is one stream).
  - Where a companion offers the screen additions `screen.adapt`,
    `screen.clock` and `input.touch` (by capability; no released companion
    has them yet - companion 0.3.0's protocol revision 5 is the Modem
    tab's and the messages'), the stream adapts its bit rate and size to
    what the link and this computer manage, the phone-to-picture latency
    is measured, and a touch goes to the phone as it happens (down, the
    moves, up) instead of as a finished gesture.
  - **Fast mode over ADB…** - your explicit choice, asked for with a
    notice each time: a small helper (axross-adb-mirror, built from source
    in the companion's repository, pinned by SHA-256 and checked before
    every push and again on the phone) runs for the session in
    /data/local/tmp with ADB's shell rights, mirrors the display with
    MediaCodec's H.264 encoder at up to 60 pictures a second and injects
    input itself. Nothing is installed; the helper deletes itself. It
    needs no companion - and therefore **none of the companion's switches
    or Android's capture consent apply**, which the view says while it
    runs. It needs OpenH264; if H.264 does not decode here, the fast mode
    ends and says why. A protected screen (FLAG_SECURE) stays black, as
    with the companion. The helper comes with the companion 0.3.0
    release: until its SHA-256 is pinned in this program the fast mode
    is not available (and no release of the program is made).
  - **The helpers from the companion's APK.** The companion 0.4.0 and
    newer carries all three ADB helpers (the fast mode's and its views',
    the phone audio's, the screen-off one) in its APK. With it installed
    the buddy runs them from there and pushes nothing - only after
    checking the installed APK: its SHA-256 a known companion release
    (pinned or in a signed `SHA256SUMS`), 0.4.0 or newer, its signing
    certificate the pinned one, and the digest checked again in the very
    command that starts the helper. Otherwise the helper's pinned jar is
    pushed as before - mirroring needs nothing installed. The views say
    which: "helper: from companion 0.4.1" or "helper: pushed".
  - **Views of their own** (scrcpy-style), each started from its own
    notice in the Screen tab and shown in a window of its own; each is a
    session of the fast mode's helper, so the same holds: shell rights,
    the companion's switches do not apply (said before and while), the
    helper pinned, nothing installed, H.264 needed.
    - **📷 Camera…** (Android 12+): the back, front or an external camera
      at an automatic or chosen size, switched from its window; **⟳ Turn**
      turns the picture a quarter (it is the sensor's). While it runs the
      window says "● The phone's camera is on" and the Screen tab "●
      camera on"; on the phone Android shows its own camera indicator (the
      green dot) and its "Camera access" switch still applies. Closing the
      window turns the camera off. One camera at a time.
    - **🗗 App in its own window…** (Android 10+): one app - picked from
      the Apps tab's list or typed as its package - on a display of its
      own on the phone, with your taps, the wheel, keys and typing going
      to that display and nowhere else; Back, Home and Apps buttons act
      there. Several app windows at once (up to four views per phone),
      each with its own display. The display is made like the phone's
      screen or as a portrait, landscape or tablet one; it does not turn
      (an app that wants the other orientation is shown letterboxed).
      Closing the window removes the display and the app's task on it.
    - **Keyboard as a real keyboard (HID)** (in an app window and in the
      fast mode): your keyboard becomes a USB keyboard on the phone
      ("axross keyboard"), made through the phone's `/dev/uhid` by the
      helper - so it works over Wi-Fi too. The phone types with its own
      layout setting for it (**Keyboard layout on the phone…** opens it;
      set it once), every character and dead key included, and repeats a
      held key itself. **Gamepad (HID)**: this computer's first gamepad as
      "axross gamepad" (Linux: evdev; Windows: XInput; macOS: not yet).
      Where the phone's Android does not let the shell open `/dev/uhid`,
      the boxes are not offered.
    - Each view ends with its window, when the phone goes (its windows
      close and the Screen tab says why), and with the program.
  - **Screenshots over ADB** without the companion: raw `screencap` (no
    PNG made on the phone), two in flight, decoded here.
  - Every way, the pictures are decoded off the GUI thread straight into
    the texture's pixel layout, only the newest is shown, the texture is
    updated in place (only the rows that changed), and a picture that is
    the same as the one before costs no frame at all: the window paints
    when a picture comes and never polls. The last picture stays until a
    new one has decoded, so reconnects never blank the view. The line
    under the toolbar shows the codec, pictures a second, the bit rate,
    the decode time, the phone-to-picture latency (fast mode, screen.clock)
    and the input-to-picture time of your last tap.
  - **H.264 with Cisco's OpenH264…**: on that click only, after a notice
    with Cisco's licence, the program downloads Cisco's own OpenH264
    2.7.0 for this computer from ciscobinary.openh264.org - nothing else,
    https only - checks it against the SHA-256 built into the program and
    keeps it in its cache folder; it is loaded at run time (dlopen) and
    checked again before each load. The Screen tab's **H.264** switch
    turns its use off and on ("OpenH264 Video Codec provided by Cisco
    Systems, Inc."). Cisco's licence is in
    [OPENH264-BINARY-LICENSE.txt](OPENH264-BINARY-LICENSE.txt) and in every
    release archive. Without it, the view stays JPEG.
  - Click for a tap, hold for a long press, drag for a swipe, the wheel to
    scroll. Typing and keys go into the phone. Back, Home, Apps,
    Notifications, Power and volume are buttons.
  - Paste types the text into the focused field through the companion,
    with the same field check as typing; without the companion's text
    path it goes through the phone's clipboard and the paste key.
  - Save a picture. Record the view as an MJPEG AVI (at its real time: a
    still screen repeats its last picture), or record on the phone with
    `screenrecord`.
  - With the companion, each part needs its switch in the companion app on
    the phone, plus Android's consent for the screen. With the companion's
    "control" switch off, taps, keys and typing are refused - they never
    fall back to `adb shell input` by themselves. Only **Control over
    ADB…**, your own choice in the view (said in red while it is on),
    steers the phone through `adb shell input` with the switch off.
  - **Wake, Unlock…, Lock** (also on the Device info tab): the phone's
    screen turned on, unlocked or locked over ADB - see
    [Unlocking the phone](#unlocking-the-phone-from-the-computer).
- **Modem** ([the Modem tab](#the-modem-tab)). The phone's radio without
  root - operator, 2G to 5G, roaming, SIM state, registration, signal
  (RSRP, RSRQ, SINR, RSSI) with a history graph, the serving and neighbour
  cells - and, as root on a Pixel 6-8 (Tensor G1-G3), an AT terminal to its
  modem (`/dev/umts_router`; nothing is installed on the phone), or to a
  serial modem on this computer. The model and its modem are detected and
  the tab says what works on it and why. The research catalog of 1,269 modem
  commands with risk classes and evidence levels, profiles, SMS PDUs and
  USSD. Read-only commands run; sensitive answers stay hidden until you
  reveal them; anything that changes state asks for the phone's serial
  first and is journaled, destructive commands always. Research Mode (one
  session, never saved) unmasks and skips those questions except for
  destructive ones. Commands that write a device identity (IMEI, serial,
  MAC) are never sent, in any mode.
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
  - **On a slow phone (0.2.2):** no key is lost. Input waits in order
    behind the call before it (shown as "N key(s) wait here"; typed text
    that waits goes as one piece), and the view says "Typing is N s
    behind" while it is. A piece of a typing run that is bound to its
    field (the companion checks each piece against it) may wait up to
    5 s; everything else - the first piece after a tap, taps, keys, a
    swipe - is dropped after 1 s and said, never done late on whatever the
    screen shows by then; a dropped tap or piece holds the typing after it
    until you click into the view again, in the fast mode too. A touch as
    it happens (the fast mode) is checked against the window in front
    like a tap: on the companion's own screen nothing of the stroke is
    done; a stroke whose look is not fresh waits for one (on a worker),
    and a look that does not come is "not known" - nothing goes. The
    view's "input to picture" is told by stage: the wait, the look at the
    window in front, the call, the phone, decoding, showing.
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
  - **Phone audio here** (off by default): the phone's sound on this
    computer while the view runs - [Phone audio](#phone-audio).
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
  - **Why are messages missing?** (companion 0.3.0): a card says what
    the phone has ("On the phone: 5100 SMS, 250 MMS in 120
    conversations"), what is shown, and what can't be read and why -
    counts only, never a text or a number: Android's restricted views
    for an app that is not the default SMS app (since Android 6: only
    received and sent SMS, only downloaded MMS), Android 14's filter by
    SIM and profile (a work profile's SIM), a READ_SMS app-op set to
    "ignore", delivery reports, and conversations with nothing in
    Android's store. When Google Messages (or Samsung Messages) is the
    SMS app and such conversations exist, the card opens by itself:
    **RCS likely**. Messages whose thread id names no conversation (an
    app that wrote its own) are listed as conversations of their own.
  - **RCS chats**, two ways (`Show:` above the conversations):
    - **Chat copy (RCS, from notifications):** with the companion's
      switch "Keep a copy of new chat messages for the computer" on (off
      by default; "Show the switch on the phone" opens it there), the
      companion keeps what Google Messages' and Samsung Messages'
      notifications show - from then on, never older ones; at most 5,000
      messages and 30 days, encrypted on the phone, deleted when the
      switch goes off. Shown as conversations by their titles, read-only.
    - **Google Messages (root):** on a rooted phone, and only on this
      click and its question, Google Messages' own database (`bugle_db`
      and its log) is copied with `su` into a private folder on the phone,
      pulled, read here and deleted - on the phone and here, also when
      the read is stopped; a cut cable's leftover goes at the next
      connect or root read - and its RCS
      chats, SMS and MMS are shown together, each bubble marked `[chat]`,
      `[SMS]` or `[MMS]`, read-only; what was read is kept only in the
      encrypted local cache, while that is on (below).
      Google Messages' files are only read, never written. Attachments'
      files are not copied (named only).
  - **Contacts:** a name or a number opens the conversation with that
    number (compared as Android does: `+49 151 …` and `0151 …` are one),
    else starts a new message to it; a number several accounts added is
    listed once; a contact without a number says so. A group
    conversation's reply goes as one SMS to each member, never as a group
    MMS (the question says how many).
  - **Privacy mode** hides numbers, names and texts; while it is on, a
    strip says so ("Privacy mode is on: names, numbers and texts are
    hidden") with **Show them** to turn it off - in the Messages tab and
    above the Screen tab's notification mirror. It is one switch for
    the program: on (or off) for every phone at once, and kept in the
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
- **Companion tab.** Everything about the companion on this phone in one
  place (the Device info tab has a one-line summary with a link to it):
  - **Status:** installed or not; its version against the one this
    program needs ("older than needed" said); the build - a release whose
    SHA-256 is pinned, or an unknown build, used only once you accept it
    for this phone (until the program ends); the protocol revision and the
    capabilities from its `hello`; connected, or why not (not installed,
    not a known release, older, the handshake's error - the reason, never
    a bare "no companion"); the last error.
  - **Install, update, reinstall** from the APK beside the program or the
    pinned download from GitHub (checked against its SHA-256 before
    anything touches the phone), and **Uninstall…**, asked first with the
    phone's identity checked.
  - **Switches** (screen, remote control, the clipboard both ways, sharing
    files, the notification mirror, keeping the screen on), each on or
    off - live from the live view's session, else from the last test -
    with **Open the switch on the phone**: the companion opens at that
    switch and you tap it there; nothing is switched from the computer.
    Remote control stays off until you turn it on there (one tap).
  - **Android permissions** of the companion (READ_SMS, SEND_SMS,
    RECEIVE_SMS, READ_CONTACTS, READ_PHONE_STATE, POST_NOTIFICATIONS) as
    `dumpsys package` reads them, with **Grant over ADB** - on that click
    only - and, on Android 13 and later, the hint for "Allow restricted
    settings" (an install from this tab, over ADB, is not restricted).
  - **Services:** its accessibility service (needed for remote control),
    its notification listener, its battery-optimisation exemption and the
    default SMS app, each with **Open the settings page on the phone**
    (an `am start` of the right Settings screen for the phone's Android
    version: Accessibility; Notification access from 4.3; Battery
    optimisation from 6.0; Default apps from 7.0, Wireless & networks on
    4.4-6.0). You change them there.
  - **Diagnostics:** **Test the connection** (the companion started with
    a new token, the handshake, `hello` read, the session closed again),
    the sessions open (the live view's, the Messages tab's, the test's),
    and **Copy diagnostics**: versions, revision, capabilities, switches,
    permissions and services to the clipboard - no serial, number, name or
    other app.
  - Every read and action runs on a worker; the window never waits.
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
  - **phone to phone** (0.2.0): the left pane's header picks what it
    shows - this computer, or any other connected phone (opened for it
    if it was not). Then the two panes are two phones, and every way of
    copying and moving works between them as between this computer and a
    phone: F5/F6, the buttons (named after both phones), Ctrl+C/X/V, drag
    and drop, the right click, the conflict rules, progress, cancel and
    errors per file. The files are streamed: phone A's sync `RECV` feeds
    phone B's `SEND` through a bounded buffer of 1 MiB, nothing written on
    this computer; only a file whose stream to B broke while B is still
    there is sent again from a private spool file here (removed at once).
    Each copy is checked on both phones: B's size, and the SHA-256 of A's
    file and B's copy (`sha256sum`, toybox's, or the file read back)
    against the stream's own, while the job is at most 512 MiB and always
    for a renamed name. A move between phones is asked first, naming both
    phones; it removes from A only what B has whole and verified, with
    both phones checked again before. Names that are one name on B's
    storage get a number. A phone shown twice (USB and Wi-Fi at once) is
    one phone: a job between it and itself is refused. Sync, which
    compares this computer with the phone, is off while the left pane
    shows a phone;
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
  - a **".." row** at the top of each pane's list (on by default;
    Settings → File manager → "Show a .. row"): a double click or Enter on
    it goes up one folder, Home lands on it. It is never shown at a root
    (`/`, a drive), and it is no entry: never selected, copied, moved or
    deleted, and the sort, the filter and Ctrl+A leave it alone;
  - **hidden files** (names with a dot first) are off by default: the
    "Hidden files" box above the panes shows them, and is kept;
  - **jump to a name** (0.2.1): with a list focused, typing a name's first
    letters selects the first entry that starts with them and scrolls to
    it - "a", then "b" within a second: the first "ab…"; the same letter
    again and again: the next entries with it, round; after a second's
    pause a letter starts anew. Names compare without case and
    normalisation (`Ä` is `ä`, a precomposed `é` is a decomposed one),
    accents count (`a` does not jump to `ä`); folders and files in the
    sort's order, never the ".." row, only what the filter and the hidden
    files setting show. No name: the status line says so, nothing moves.
    Only keys without Ctrl, ⌘ or Alt are letters here: F2 to F8, Del,
    Enter, Backspace, the arrows and every Ctrl or Alt shortcut keep their
    meaning - so a character typed with AltGr on Windows (it is Ctrl+Alt
    there) or with Option on macOS (`@`, `{`, `|` on a German keyboard)
    does not jump; on Linux an AltGr character does. Screen readers hear the name jumped to (a polite live
    region). In every pane: this computer, the phone, another phone;
  - **the filter** takes `*` and `?` (`*.jpg`, `IMG_2026??*`); plain text
    means "contains", folded the same way. **Ctrl+F** (⌘F) puts the
    keyboard in the focused pane's filter, **Esc** there empties it and
    gives the keyboard back to the list;
  - **Search subfolders** (the magnifier beside the filter, or Enter in
    it, 0.2.1): the filter's names below the pane's folder, on a worker -
    the window never waits. On the phone one `find` (toybox, Android 6
    and later) with `-iname` (made wide enough where a name folds beyond
    ASCII; the exact match is made on what comes back), at most 16
    folders deep and 1,000 results ("1000 results (limit reached)"),
    started with `-H`, so a folder that is a link - `/sdcard` on every
    phone - is searched. `find` is asked loosely (bytes, ASCII case: the
    pattern's plain letters in their order) and every name it gives is
    matched again by the same matcher as the filter, so the phone and
    this computer find the same names (`ß` is "ss", `ﬁ` "fi", a soft
    hyphen is left out, `?` takes an accented letter);
    every argument single-quoted: a pattern or a name with quotes, `$()`,
    a newline or a leading `-` stays a name, never a command. A phone
    without `find` (Android 5 and older) is listed with `ls -R` instead
    (a name with a newline is lost there, and nothing it says can name a
    path outside the folder searched). A path too long for ADB's sync
    service is left out, and said, not the whole search.
    On this computer a walk with the same limits that never follows a
    symbolic link or a junction, and never walks a folder twice (a bind
    mount). Hidden files as the "Hidden files" box says. While it runs:
    how many it found, and **Cancel** (Esc). The results take the pane's
    place with a **Folder** column; **Enter** or a double click opens a
    result's folder with it selected. Results come only into a listing of
    the folder searched (a search started while another folder was still
    being listed waits for it). A drop on the results' free space does
    nothing - they are no folder; onto a folder's row it works. Copy,
    move, delete (asked first,
    the phone's identity checked, as always), rename, properties, the
    preview, drag and drop and **Install on Android** work on results as
    on a folder's rows, and after a job the search runs again. **Back to
    the folder**, Esc or Backspace close them. The log has counts only,
    never a name or the pattern;
  - **Tab** in a pane's path field completes a folder's name (one: its
    name and a `/`, and it is listed; several: what they share);
  - columns that sort (name, size, date, type), hidden files on or off, a
    breadcrumb, back, forward, up, refresh, a filter, a double click opens
    or previews, and the keyboard: arrows (Shift for a range), Home, End,
    Page Up/Down, Enter, Backspace, Alt+arrows, Ctrl+A, F2 rename, F7 new
    folder, Del/F8 delete, Ctrl+R refresh, Tab or Ctrl+Left/Right for the
    other side, Alt+Enter properties, Ctrl+Shift+C the path, Ctrl+I
    install, Ctrl+F the filter, Esc (a search's results closed, else the
    filter emptied), letters to jump to a name (F1 lists them all); the
    mouse's middle (third) button and its side "back" button go back to
    the folder before, its side "forward" button forward again - in the
    pane under the pointer, as in a browser (a new folder forgets the way
    forward), and in the "Install APK…" browser too. The
    side with the keyboard has a ▶, "(keyboard)" and a frame. Folders of 200,000 entries sort and filter within a frame;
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
    splits) are installed in one session; several apps' APKs each in its
    own (see "Several APKs at once" below).
  - The list with versions, uids, and system and disabled flags.
  - Install: drop an `.apk` on the window, or **Install APK…**: a browser
    of this computer's folders or the phone's, where one APK (or a base
    and its splits) is picked. One from this computer is streamed to
    `cmd package install`, with no copy left on the phone. The browser
    remembers its last folder on each side. Since 0.2.1 it has the file
    manager's quick search (the same code): jump to a name by typing its
    first letters, a filter with wildcards (Ctrl+F, Esc empties it),
    **Find APKs in subfolders** (`.apk`, `.apks` and `.xapk` below the
    folder, narrowed by the filter, with the same limits, worker and
    Cancel; `.apks`/`.xapk` bundles are found but not installed as such),
    a path field where a folder can be typed or pasted (Enter goes there,
    Tab completes a folder's name), and quick places: this computer's
    Downloads and home, the phone's Download, storage and
    `/data/local/tmp`, and **Recent** - the folders APKs were installed
    from lately (six per side, kept in the settings).
  - An app that is installed already (0.2.2): before anything is sent,
    the APK's package, version and signer are read (its manifest and its
    signing block - on the phone in place, with `dd`) and compared with
    the installed app (its version, the SHA-256 of its APKs, its
    signer). The same file: **Reinstall** or **Skip**. Another version
    or other files: a question with installed and new version, whether
    the signer differs, and plainly that uninstalling deletes the app's
    data; it offers **Update in place** where that keeps the data (same
    signer, not older; with "replace" on that goes without a question),
    **Uninstall old, then install** - for the phone's current user only,
    the installed APKs backed up to this computer first (on by default) -
    and, for an older version, "allow older version". Android's own
    refusal (`INSTALL_FAILED_UPDATE_INCOMPATIBLE`, `..._VERSION_DOWNGRADE`)
    asks the same question. A system app is never uninstalled, nor an app
    another user or a work profile also has (it says why). Several
    installs: one question per app, one after another, or **Skip all**.
    Before an uninstall the new APK is checked (its signature - unsigned,
    or v1-only for an app that targets API 30+ on Android 11+, is
    refused - an IDE's test build, an app that targets below API 23 on
    Android 14+, its minimum Android version and ABIs) and copied to the
    phone, each copy checked against the file checked; the backup is
    checked against the phone's SHA-256 - nothing is uninstalled if any of
    it fails. The install after the uninstall is made from those copies. The confirm takes a click only 0.7 s after the
    question shows (a double click never answers the next question).
    If the uninstall went through but the install then fails, it says so
    and where the backup is.
  - Force stop and APK export.
  - Clear data and uninstall, each asked first, with the identity check.
  - **Several apps at once.** The list picks several as the Files tab
    does: Ctrl-click (⌘ on a Mac) adds or removes one, Shift-click a
    range, Ctrl+A every app shown; the count shows ("3 apps selected").
    **Uninstall N apps…** reads the apps first, then asks once, naming
    the phone and every app (version, user or system app, and another
    user or work profile that keeps it); each app's data is deleted for
    the phone's current user only. System apps are listed apart and left
    out unless "Also uninstall the system app(s)" is ticked; apps whose
    details don't read, or that only another user has, are left out and
    said. "First back up each app's APK(s)" is on by default - each file
    checked against the phone's SHA-256, and an app whose backup fails is
    not uninstalled. The red confirm arms 0.7 s after the question shows
    and takes only a fresh press, so a double click never uninstalls
    twice. It runs as one job with a row per app; **Stop after this app**
    ends it before the next one; the summary says what was uninstalled,
    what failed and what was not done. With several phones connected only
    the current one is touched. One app's **Uninstall…** is the same - a
    batch of one: its question, the backup (on), a system app left out
    until ticked, the armed confirm.
  - **Several APKs at once:** Install APK… picks several (Ctrl/Shift-click)
    - single APKs, a base and its splits, and folders that hold one app's
    split APKs; a drop of several files or folders on the window and
    Files → Install on Android with several selected go the same way. Each
    APK's manifest says which app it belongs to - on the phone read in
    place with `dd`, at most 16 APKs - so a base and its splits go in one
    session and APKs of different apps go in separate ones - a folder's
    APKs too; two versions of one app given together are refused ("pick
    one"). APKs whose manifest does not read are grouped by their names
    only where one plain name has split-named ones (`split_*`,
    `config.*`) with it, else each goes alone; the summary says so. Each app is checked against the
    installed one as above (one question per app, **Skip all**), all in
    one job with a row per app, Stop, and a summary. The several-phones
    view installs the same way on each phone.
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
    image once, erase, format. Unlock and lock open their wizards (see
    [Boot and root](#boot-and-root)); a lock without the relock check is
    refused.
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
- **Health** (0.2.0), read through ADB as the shell user, no root, and
  only while the tab shows (one shell command per tick, every 2-5 s):
  - **Battery:** level, charger and charging state, temperature, voltage,
    current now and average, charge counter; the battery's health
    (full-charge against design capacity) and its cycle count where the
    phone lets them be read. What a phone keeps to root is said as not
    readable, never guessed. Where each value comes from shows on
    hover.
  - **Battery history** while connected: a sample every 10 s to 5 min,
    kept in memory (three days at most) and charted; saved per phone on
    this PC only when "Save on this PC" is ticked (a 0600 file named by a
    hash, deleted when unticked).
  - **Storage:** the volumes, Android's own breakdown and per-app sizes
    (`dumpsys diskstats`, Android 8+), the largest folders and files of a
    folder (a cancellable `du`/`find` scan), "Open in Files". Freeing
    caches is asked first: every app's (`pm trim-caches`) or, on Android
    14+, one app's (`pm clear --cache-only` - only where the phone's `pm
    help` has that option, since an older `pm clear` would clear all of
    the app's data).
  - **CPU, memory, processes:** load per core, frequencies,
    temperatures, memory, the processes by CPU or memory, with Force stop
    (asked) and Kill background processes.
  - **Signal:** each SIM's technology, dBm and bars with a history; the
    Modem tab goes further.

  What each Android version gives:

  | | Android 5-7 | Android 8-9 | Android 10-13 | Android 14+ |
  |---|---|---|---|---|
  | Battery basics (`dumpsys battery`) | yes | yes | yes | yes, plus charging state/policy |
  | Cycle count, capacities | sysfs if readable (rarely) | same | same; health HAL dump on 13+ | same, plus the battery broadcast's cycle count |
  | Learned capacity, level history | batterystats ("Read more") | same | same | same |
  | Temperatures | thermal zones if readable | same | thermal service | thermal service |
  | Processes | toolbox `top` | toybox `ps` | toybox `ps` | toybox `ps` |
  | Storage breakdown, per-app sizes | no | `dumpsys diskstats` | same | same |
  | One app's cache cleared | no | no | no | `pm clear --cache-only` |
  | Signal | old positional format | same | per technology | same |
- **Device info** (and **Root?**: whether `su` gives root).
  - The companion in one line (its version, connected or not, switches
    off, permissions missing) and a link to the Companion tab; **Wake,
    Unlock…, Lock**.
  - Model, Android version, patch level, fingerprint, boot state, battery,
    storage, memory, display and uptime.
  - A screenshot, which can be saved.
  - Restart into the system, the bootloader, recovery, fastbootd or
    sideload, asked first.

- **Backup** (0.2.0): three views.
  - **Media**: photos and videos to a folder on this computer, verified
    and incremental. The phone's DCIM, Pictures/Screenshots, Movies and
    the WhatsApp (Android 11+'s `Android/media/com.whatsapp/…` and the
    older `WhatsApp/Media`), WhatsApp Business, Signal and Telegram
    folders are looked for on each connect and listed with "not on this
    phone" where missing; any folder of the shared storage can be added
    (`/sdcard/…`; nothing outside it). Folders are resolved on the phone
    first: two names for one folder count once, and a folder inside
    another (Movies/Signal in Movies) is backed up with the outer one.
    Hidden files and folders (a dot first: thumbnails, the trash, files
    still being written) are left out.
    - On this computer: `<folder>/<model> <id>/<source>/<path on the
      phone>`, or `<source>/<year>/<year-month>/<name>` by the file's
      date (UTC).
    - A manifest per phone (`.buddy-backup/manifest.jsonl` in its folder,
      0600) keeps each file's phone path, size, time and SHA-256: a later
      run copies only files that are new, changed (copied beside the old
      copy: `IMG_1 (2).jpg`) or whose copy is gone from this computer.
      Nothing on this computer is deleted or overwritten; a file deleted
      on the phone stays. A file already in a copy's place (an earlier
      run's copy that was not verified yet, or one of yours) is hashed:
      the same file is taken, another one stays and the phone's goes
      beside it.
    - Verified: every copy is read back from the disk and its SHA-256
      compared with the phone's `sha256sum`; only then is it in the
      manifest. A copy that differs is removed and copied next run. The
      file manager's safety: a part file per copy (`.buddy-part-…`), put
      in place only while its name is free; names that are one name on
      this computer get a number.
    - **What would be copied** lists the plan without copying; **Back up
      now** shows progress, speed and time left, with **Cancel**. A run
      cut by an unplug (or a cancel, or the program closed) goes on from
      where it stopped next time (**Resume the backup**).
    - **Run when this phone connects** (off unless you turn it on): once
      each time the phone is connected and opened in the window.
    - The phone is only read (sync listings and reads, `sha256sum`,
      `readlink -f`, `stat`).
  - **Messages & contacts**: an export into
    `<folder>/<model> <id>/export-<date>-<time>/` (0700, files 0600)
    through the companion, every page of the conversations, messages and
    contacts: `sms-backup.xml` in the "SMS Backup & Restore" format (MMS
    with their parts and the attachments' data), `messages.csv`,
    `messages.html` (by conversation, pictures shown from the folder, no
    script), `contacts.vcf` (vCard 3.0 or 4.0), `contacts.csv`,
    `attachments/`, and `README.txt`. The XML and the vCards are read
    back and counted before the export is called done. What is not in
    it is listed (with companion 0.3.0's counts: SMS and MMS the phone
    has but gives no app but the default SMS app, other SIMs' messages
    on Android 14+, conversations that hold only RCS chats). RCS chats
    are not in Android's message store; the root read of Google Messages
    plugs in behind its own opt-in where the build has it.
    - **Restore SMS**: an "SMS Backup & Restore" XML (this program's or
      the app's) is read, counted, and - after you say yes here - given
      to the companion's restore. Android lets only the default SMS app
      write messages: the phone asks its user, the companion becomes the
      default SMS app with their yes, adds only the SMS not on the phone
      yet, and the tab says to make your messaging app the default again
      (Android lets no app hand the role back by itself). MMS are not
      restored. The SIM of each SMS is left to the phone.
    - **Contacts into the phone**: a .vcf goes to the phone's
      `Download/axross-share` and is opened in its Contacts app (a VIEW
      intent with the media store's URI); you confirm the import there.
      The file is removed again on a click, or once over an hour old at
      the next import or the phone's next connect.
  - **Call log**: read only - date, kind (incoming, outgoing, missed,
    rejected, blocked, voicemail, answered elsewhere; video), number,
    name, duration, SIM. Filters by kind and SIM, a search over numbers
    and names, the privacy mode's masking, and **Export CSV** (the list
    as filtered, 0600). Read through the companion's `calls.list`
    (companion 0.3.0; it needs READ_CALL_LOG - **Grant READ_CALL_LOG**
    grants it over ADB), else through the ADB shell's `content query
    --uri content://call_log/calls`, which Android allows the shell from
    Android 12 on. Where both are refused, the tab says what is missing.
    SIMs are numbered as the log names them; a phone account's id (often
    the SIM's ICCID) is never shown or kept.

Settings (the trust switch, privacy mode, previews, the conflict rule,
the PC folder, hidden files, the ".." row, the window's size) are kept
between runs, in the user's config folder.

**Quit:** the `…` menu beside the name → Quit, or Ctrl+Q (⌘Q on macOS) -
exactly those keys: Ctrl+Shift+Q and Ctrl+Alt+Q (also how "@" is typed on
a German keyboard under Windows) are not Quit. While a change runs that
quitting would cut off (a fastboot change, the system CA overlay, an app's
data restored, an installed app being replaced) it asks first, as the
window's close button does. On macOS the program has no app menu of its
own (winit's default one took ⌘Q and quit without asking): its About,
Services, Hide (⌘H), Hide Others (⌥⌘H), Show All and Quit items are not
there, and the Dock's Quit and logging out still end the program without
the question. **F1** (or **Keyboard** in the `…` menu)
lists the keys. Earlier fastboot changes are listed at start-up, and one
that never said how it ended is flagged.

## The local cache

buddy keeps each phone's messages (SMS, MMS and RCS - the chat copy and
Google Messages' root read), contacts and call log in a local SQLite
file of its own, so the Messages tab shows them at once and only what is
new is read from the phone. The design: [CACHE](CACHE.md).

- **Encrypted, the key in the keyring:** every row is sealed with
  ChaCha20-Poly1305 under the phone's own random key, which only the
  system's keyring holds - the Secret Service on Linux (GNOME Keyring,
  KWallet, KeePassXC), Credential Manager on Windows, the Keychain on
  macOS. Names, numbers, texts and dates are never in the file as they
  are. **No keyring (or a locked one), no cache:** the tab says why; a key
  is never written to disk.
- **Incremental:** a conversation is read again only when its date or
  its message count on the phone moved, and then only its newest page
  until a kept message; a count that does not add up (a delete further
  back) reads it whole. The open conversation's newest 50 messages are
  read again on every change, so a status or read change shows at once.
  The call log is read until a kept call, the chat copy until a kept id.
  Contacts are read whole (the phone gives no change marker) but shown
  from the cache at once.
- **Never stale as current:** a conversation whose read failed is marked
  ("1 conversation not synced"); a conversation missing from one listing
  goes only when a second lacks it too; a list read far shorter than the
  kept one is taken only when the next read agrees.
- **Marked:** "From cache, last synced …" while what is shown came from
  the cache, and "syncing 12 of 340 conversations" while a sync runs.
- **Privacy mode:** nothing is read from or written to the cache, and the
  keyring is not asked - for every phone and every running read, whatever
  page is shown. Settings then lists the cached phones by their file
  names only.
- **Settings → Privacy and messages → Local cache:** the switch (on by
  default), the phones with a cache, **Forget…** per phone (its cache and
  its key; not kept again until the phone connects anew), **Clear every
  phone's cache…** (filled again at the next sync while the cache is on),
  **Clear and turn the cache off…**, and **Full re-check** (read
  everything again - for an edit the quick sync does not see).
  Forgetting a Wi-Fi phone forgets its cache too.
- The files: `axross-android-buddy/cache/` in the user's local data
  folder, the folder 0700 and the files 0600 (Windows: owned by the user,
  a protected ACL for the user and SYSTEM only); one buddy window at a
  time uses a phone's cache. A damaged file, a tampered one, or one no
  key opens is deleted and the phone read again - a locked keyring never
  causes that. What the cache protects against, and what not: the threat
  model in [CACHE](CACHE.md).

## Wireless

Without a cable (0.2.0): **Connect over Wi-Fi…** at the foot of the phone
picker (Ctrl+P) and on **All phones**. The
phone and this computer must be on the same network. Everything goes
through the adb server - its pairing, its mDNS discovery, its connections:
the program itself puts nothing on the network, and all of it runs on
workers (the window never waits for a phone that does not answer).

- **QR code** (Android 11 and newer). On the phone: Settings → System →
  Developer options → **Wireless debugging** (switch it on) → **Pair device
  with QR code**, and scan the code the window shows. It holds
  `WIFI:T:ADB;S:<name>;P:<password>;;`: a service name and a password made
  on this computer by the system's random generator, good for one pairing
  (a new code is made after each try, and when the window is closed the
  code is gone). The phone then announces `_adb-tls-pairing._tcp` with that
  name; the program finds it through the adb server's mDNS
  (`host:mdns:services`) and pairs with the password.
- **Pairing code** (Android 11 and newer). On the phone: **Wireless
  debugging → Pair device with pairing code**; type the *IP address &
  port* and the six-digit code it shows (`host:pair:<code>:<ip:port>`).
  Pairing services the server's mDNS sees are offered as buttons. A wrong
  code, a pairing dialog that was closed or opened again (each time it
  shows a new port and code), no answer in time (45 s), an adb too old to
  pair (platform-tools 30 or newer) - each is said in words. Once paired,
  the server connects by itself (its mDNS), or the program looks the phone
  up and connects; without mDNS it asks for the *IP address & port* of the
  Wireless debugging screen itself (not the pairing dialog's).
- **Known phones.** Every phone connected over Wi-Fi is remembered (in
  `settings.json`) by its wireless-debugging ID (`adb-<serial>-<random>`)
  or, for `adb tcpip`, its own serial - never by its address alone, and
  never with a code or password. **Connect** finds it where it is now: by
  its ID in the server's mDNS (`_adb-tls-connect._tcp`), else at its last
  address - and whatever answers there must have the remembered serial,
  or it is disconnected again ("another phone answers at this address").
  **Disconnect** (also on the phone's row) is `host:disconnect:`;
  **Forget** removes it from the list. Phones on the network that the
  list does not have are shown too (they connect once paired).
- **Drops.** A known phone whose Wi-Fi connection drops is connected again
  while the window is open (unless its "Reconnect when it drops" is off),
  with the live view's pauses: 0.5 s growing to 15 s, from the start again
  only after a connection stayed up. After a new address (DHCP) it is found
  by its ID through mDNS. The selected phone is followed to its new
  connection as after a replug, and its identity (serial, build, android_id)
  decides whether the view state carries over. A **Disconnect** of yours is
  never undone by this.
- **Older phones (adb tcpip)** - Android 10 and older, or by choice: with
  the phone on USB and on the same Wi-Fi, **Switch to Wi-Fi** reads its
  Wi-Fi address (`ip -f inet addr show wlan0`, else `ip route`, else
  `dhcp.wlan0.ipaddress`), sends `tcpip:5555` and connects to it.
  **Careful:** the phone then takes ADB connections on port 5555 from the
  whole network until it restarts; any computer there can ask, and the
  phone asks "Allow USB debugging?" for one it does not know - allow only
  your own, and use it on networks you trust. **Back to USB** (`usb:`) ends
  it.
- **On All phones** each phone says **Wi-Fi** or **USB**; an opened
  Wi-Fi phone its signal (from `cmd wifi status` or `dumpsys wifi`, every
  30 s). The same phone over USB and Wi-Fi at once is two rows - each a
  connection of its own - marked "same phone as on USB / on Wi-Fi" (its
  serial in its ID, or read from it); two different phones with one serial
  stay the red "same serial twice".
- **Trust.** Pairing makes the phone trust this computer's ADB key (the
  key in `~/.android/adbkey`, the same one USB debugging's "Always allow"
  trusts): anyone with that key file can use the phone over Wi-Fi while
  Wireless debugging is on. The phone lists the computer under **Wireless
  debugging → Paired devices**; remove it there to undo. Wireless debugging
  switches itself off when the phone leaves the network it was turned on in.
- **Privacy.** Pairing codes and QR passwords are never logged and never
  saved; they are overwritten in memory once used. Addresses are hashed in
  the log like serials, and a line that still holds one has it replaced.
- **mDNS.** The adb server's own discovery; recent platform-tools run it by
  default (`adb mdns check` tells). If it is unavailable, update
  platform-tools (an older adb on Linux may need `ADB_MDNS_OPENSCREEN=1`
  set before its server starts), and see that `ADB_MDNS` is not `0`.
  Without it the QR code can't be used (the window says so) - the pairing
  code and a typed address work.

## Phone audio

The phone's sound plays on this computer while the live view runs, as
with scrcpy (Android 11 or newer). Tick **Phone audio here** in the live
view; it is off by default, off again at every start of the program, and
ends with the view, an unplug or the program.

- **How.** A small helper from the companion's release
  (`axross-adb-audio-<version>.jar`, beside the program in the release
  archive, or downloaded from the companion's GitHub release on a click)
  is pushed to the phone and started over ADB with the shell's rights -
  no app, no install, no consent dialog on the phone (ADB is the
  boundary: only a computer the phone allowed for USB debugging can do
  this). Its SHA-256 is pinned in this program and checked before every
  push and again on the phone; it deletes its jar as it starts and exits
  when the connection ends. Details: the companion's
  [docs/ADB-AUDIO.md](https://github.com/c0decave/axross-android-companion/blob/main/docs/ADB-AUDIO.md).
- **On the phone: keep playing or mute.**
  - *keep playing* (Android 13+, the default): the phone plays on and the
    sound is here too. Apps that refuse to be captured
    (`allowAudioPlaybackCapture="false"`, e.g. some streaming apps) stay
    on the phone only - Android enforces it.
  - *mute*: the phone is quiet while its sound plays here. Android then
    routes **all** of its sound here, also that of apps that ask not to be
    captured. Android 11 and 12 can only do this (the remote submix, the
    whole output); on Android 11 the phone must be unlocked when it
    starts (the shell's own screen comes to the front for a moment - only
    the app in front may record there).
  - Never calls (voice communication) and never the microphone.
- **The sound.** Raw PCM, 48 kHz stereo 16-bit (about 1.5 Mbit/s: fine
  over USB and Wi-Fi; nothing to decode, no codec library). A jitter
  buffer keeps 50 ms in hand, so the sound is about 60-80 ms behind the
  phone (the buffer, the output device's 10 ms and the phone's 21 ms
  capture blocks) - and behind the picture by about as much, steadily:
  the two clocks' drift (phone and sound card, a few hundred ppm) is
  absorbed by resampling up to 0.5 % faster or slower, inaudibly, so the
  delay never grows. Late sound is dropped rather than played late; a
  gap is silence, then the buffer fills again.
- **Output and volume.** Any of this computer's outputs (ALSA on Linux -
  PipeWire and PulseAudio through their ALSA plugins; CoreAudio on macOS;
  WASAPI on Windows), System default unless chosen; the choice and the
  volume (0-200 %) are kept. A chosen device that is unplugged stops the
  phone audio and says so - the sound never jumps to another device by
  itself.
- **Connection.** A dropped connection is tried again (5 times, pauses of
  0.5-8 s); the phone sending nothing for 3 s counts as dropped.
- **Privacy.** Nothing is recorded: there is no way to save the sound,
  and the view's recordings stay pictures only. The sound is never
  logged; the log says only that phone audio started or stopped and why.
- **Requirements.** Android 11 (keep playing: 13). Linux needs ALSA's
  `libasound.so.2` (on every desktop).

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

## Boot and root

> **Warning.** These wizards change how the phone starts. Unlocking and
> locking the bootloader **erase everything on the phone**. A wrong image,
> an image of another build, or a write cut in the middle can leave the
> phone **unable to start**. Locking a bootloader over software that is
> not the maker's verified build **can brick the phone for good**. Root
> lowers the phone's security: an app with root can read everything.
> Banking and payment apps may refuse to run on an unlocked phone.

The **Boot and root** tab of a phone lists the wizards. A wizard belongs to
one phone and follows it from Android into fastboot mode (it is then shown
above that phone's Fastboot view) and into sideload. Every step that
writes or erases asks first, through the same gates as the rest of the
program: gate B over ADB (the phone read again right before), the fastboot
question (product, serial, lock state, slot and USB port read again; the
image's file unchanged) with the **serial typed** for anything that erases
or weakens the phone, and for a plan (a factory image, a GSI) one typed
question that lists every step it will write. Nothing runs on the window's
thread.

- **Unlock the bootloader.** Reads "OEM unlocking" over ADB
  (`sys.oem_unlock_allowed`), says that everything is erased, offers the
  backup first (Apps → Back up, Files; the Backups feature hooks in here),
  restarts into the bootloader, asks the bootloader itself
  (`fastboot flashing get_unlock_ability`) and runs `fastboot flashing
  unlock` behind the typed serial. The phone then asks on its own screen:
  choose **Unlock the bootloader** with the volume keys and press power.
  Afterwards it shows the **orange** verified-boot warning at every start.
  If the bootloader answers `get_unlock_ability: 0` (OEM unlocking off,
  or forbidden by the carrier or maker), the wizard stops: nothing here
  gets around that.
- **Relock the bootloader (stock check).** Refuses to lock unless the
  phone runs the maker's unchanged, verified software: a `user` build with
  `release-keys`, `ro.debuggable` 0, dm-verity enforcing (a vbmeta flashed
  with `--disable-verity`/`--disable-verification` shows here), a vbmeta
  digest reported, and no trace of Magisk, KernelSU or APatch (their apps,
  `su` binaries, properties, mounts), and "OEM unlocking" still on. The
  **factory image** of the build the phone runs is needed (properties
  alone pass a custom OS built with release keys, or a patched boot image
  whose root app is gone): its device, its build and its **vbmeta digest**
  are compared with the phone's (`ro.boot.vbmeta.digest`, as `avbtool
  calculate_vbmeta_digest` computes it), and in fastbootd the current
  slot's boot images it carries (boot, init_boot, vendor_boot,
  vendor_kernel_boot, dtbo, recovery) are fetched and compared - one that
  can't be read refuses the lock too. A change made in the Fastboot pane
  after the check makes it stale. Anything not stock refuses the lock and
  says why. An expert override exists only behind the typed phrase
  "I accept the brick risk". The phone asks once more on its screen
  (volume keys, power), and erases everything.
- **Root with Magisk (Pixel first)** and **Root again after an update.**
  Reads the exact build (`ro.build.fingerprint`, `ro.build.id`), takes
  `init_boot.img` (Pixel 7 and newer) or `boot.img` out of the factory
  image of exactly that build - another device or build is refused, and
  its SHA-256 from Google's page is checked when given; an OTA package's
  `payload.bin` is not taken apart, so the factory image is needed.
  Installs the Magisk app from its GitHub release (an explicit click) or
  from a file you have - only when both its **SHA-256 is the pinned one**
  and it is **signed with Magisk's pinned certificate** (the APK's v2/v3
  signature verified). Copies the image to Download, opens Magisk ("Install
  → Select and Patch a File"), fetches the patched image - only one made
  after this copy, by the Magisk app (the phone's media store names its
  maker; any app can put a file into Download), and only when it is a
  Magisk patch of exactly that image (the same header and kernel, another
  ramdisk; on a legacy system-as-root phone with an uncompressed kernel,
  Magisk's `skip_initramfs` kernel patch too); its maker, time and
  SHA-256 are shown. Limits: Android 9 and older can't say which app
  made a Download file - there only the time and the comparison hold, and
  an app with storage access could plant a patch of the public factory
  image; check the file name against what Magisk printed. An init_boot
  image has no kernel, so the comparison there is the header (two builds
  of one patch month look alike) - the owner check (Android 13+, as every
  init_boot phone runs) is what binds it to Magisk. A legacy
  system-as-root phone with a compressed kernel (Pixel 3/3a) is refused:
  its patched kernel can't be checked here. The wizard then flashes it to the
  active slot (or both) behind the fastboot question. After an OTA: either Magisk's own "Install to Inactive Slot"
  before restarting, or the same steps with the new build's image.
  KernelSU and APatch are other routes; follow their own guides.
- **TWRP (start once).** Looks the phone's code name up in TWRP's official
  device list (taken from TWRP's website source) and says honestly when
  there is none - every Pixel from the Pixel 6 on has none. The image's
  SHA-256 (from twrp.me) is required; the OpenPGP `.asc` signature is
  **not** checked here (TWRP's key could not be pinned; check it with
  `gpg --verify` yourself). TWRP is started with `fastboot boot`, never
  flashed.
- **Install an OTA package (sideload).** Checks the package (its SHA-256
  when given; its `pre-device` against the phone), restarts into sideload,
  and sends it with adb's host protocol (the phone asks for blocks; the
  old protocol as a fallback), with progress and Stop. The phone checks
  the package's signature itself; an unplug or Stop in the middle installs
  nothing.
- **Flash a factory image.** Google's flash-all, step by step: reads the
  ZIP (bootloader, radio, `image-*.zip`, `android-info.txt`), refuses
  another product, a `require` line the phone does not meet, a ZIP whose
  parts disagree, a locked bootloader, and a bootloader that would go back
  (anti-rollback can leave the phone unable to start). Flashes the
  bootloader and the radio with restarts between, then `fastboot update`
  (the dynamic partitions through fastbootd). **The wipe is off** unless
  you choose it (needed to go back to an older build or from another
  system). Stop ends the plan between steps, never in a write; a plan
  journal records every step done, and **Resume** goes on from there.
- **GSI and Dynamic System Updates.** Starts a GSI archive next to the
  installed system through Android's DSU installer (nothing is wiped; a
  restart without it goes back), or flashes it to system in fastbootd on
  an unlocked bootloader - vbmeta with verity and verification off only
  when you tick it, the wipe only when you tick it.
- **Root extras** (rooted phones only): Magisk modules listed, turned on or
  off, removed at the next restart (asked first); an app's full backup -
  its APKs and its private data (`/data/data/<package>`, read with `su`
  while the app is stopped; personal: kept in a folder that is yours
  alone) - and putting the data back, behind the typed serial: only a
  backup of that app (its `meta.json`), only an archive whose every
  member stays inside the app's folder, extracted aside first and swapped
  in last; system apps are refused. The system CA store's overlay is the
  Certificates tab's.

Never built, on purpose: FRP bypass, carrier-unlock work-arounds,
anything that gets around `get_unlock_ability` 0, EDL or emergency
flashing, IMEI/serial/NV writes, modem FTM switching.

What needs a real phone to be sure: the screens of the phone's own
confirmations, the restarts' timing, `fastboot fetch` (allowed by few
production bootloaders), DSU on a given Android release. The tests run
every wizard against fake phones, a fake fastboot and fake factory
images.

## The companion app

The live view with input, messages, the clipboard and notifications need
the axross companion app (0.4.1) on the phone. When it is missing or older,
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

The **Companion tab** has the same install (and update, reinstall and
uninstall) for every phone, whether a tab needed it or not.

Either way the APK's SHA-256 must be the one pinned in the program before
anything touches the phone; it is installed with `pm install -r` (never a
downgrade). Then open **axross companion** on the phone and turn on what
you want under *Computer control* - *Share the screen with the computer*,
*Let the computer tap, swipe and type* (with "axross companion" turned on
in Settings → Accessibility; the app has a button for it) - and click
**Connect again** on the card.

**Companion updates** come from this computer - the companion has no
internet permission. **Companion tab → Companion updates → Check now** asks
the companion's GitHub releases; a newer release shows "Update available:
X → Y" with **Update**. It is installed only when its `SHA256SUMS` is
signed with the companion release key pinned in the program, its version
line names the release, the APK's SHA-256 is the signed one and its
signing certificate the companion's, over a companion signed with that
certificate and never as a downgrade (a companion signed otherwise must be
uninstalled on the phone first: the section says so). **Update** works
while the live view or Messages runs: the update restarts the companion,
and they connect again to the new one. The install of the companion this
program carries steps aside while a newer verified release is offered,
and never goes over a newer companion. With **Update the
companion automatically when a phone connects** (off unless you turn it
on) a verified release kept on this computer goes on without a click -
never while the live view or Messages runs: it waits until they stop. The
automatic check runs at most once a day, and only after your yes to update
checks ([SECURITY: companion updates](../SECURITY.md#companion-updates)).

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

## Unlocking the phone from the computer

The live view's toolbar and the Device info tab have **Wake**, **Unlock…**
and **Lock**:

- **Wake** turns the screen on (`input keyevent KEYCODE_WAKEUP`).
- **Lock** turns it off (`KEYCODE_SLEEP`); only if the screen is still on
  after it (`dumpsys power`) is the power key sent.
- **Unlock…** wakes the phone and reads its lock screen (`dumpsys window
  policy`: showing, secure; `dumpsys lock_settings`: PIN, password or
  pattern). A lock screen without a secret (swipe) goes at once (`wm
  dismiss-keyguard`; a swipe up before Android 8). For a PIN or a password
  a small dialog asks for it: it is typed with `input text` and Enter -
  plain ASCII only, anything else is refused. For a pattern the dialog has
  a 3×3 grid to draw on; it is sent as one gesture (`input motionevent`,
  Android 10 or later) at the place `uiautomator dump` reads for the
  phone's pattern view - when that place can't be read, nothing is drawn
  (never a guessed place). Fingerprint and face can't be given from a
  computer.

**Security.** This goes through `adb shell input`, not through the
companion: the lock screen is out of reach of the companion's
accessibility service, so its switches don't apply. It needs USB
debugging, and it is a strong capability: whoever can use this program
with the phone attached can type into its lock screen. What you type or
draw is held only for the one attempt - moved out of the dialog's field
(its undo history removed too), put into one command, then overwritten -
and is never logged, saved or shown (an error that echoes the command is
shown with it hidden). It does pass through the phone's shell as a command
line for that moment. An attempt is never repeated by itself; after **two
wrong tries** the program stops offering more for that phone (until it is
unlocked on the phone): Android counts the tries too - it locks the phone
out for a while after repeated wrong ones, and some phones are wiped after
a set number. There is no "remember the PIN": that would need the
system's keyring (a new dependency with its own review) and may come
later as an explicit opt-in.

## The Modem tab

The Modem tab shows what the phone's radio does, and - with root, on the
Pixels whose modem takes it - talks AT to the modem itself.

**Without root** (any phone): the SIMs, the operator (name and MCC-MNC),
the network type (2G to 5G, NSA said), roaming, the SIM's state, the
registration (in service, emergency only, ...), the signal (RSRP, RSRQ,
SINR, RSSI, the NR SS values) with a history graph, and the serving and
neighbour cells where Android lists them. They come from `dumpsys
telephony.registry`, the `gsm.*` properties and - when the companion is
used and offers it (companion protocol 2 revision 5) - its
`telephony.info`, which Android gives an app with READ_PHONE_STATE alone:
no identifier, and no cell identities (those need the location
permission, which the companion does not ask for). They are read every
2 seconds while the tab is shown, never otherwise.

**The AT terminal needs root** - Magisk, for example, or a userdebug build
whose adbd runs as root. Without it the tab says so and Connect stays off;
root support (Magisk) is on buddy's 0.4.0 roadmap. With root, buddy runs a
small relay of the phone's own shell (`su -c`, mksh and toybox `cat`) to
`/dev/umts_router` for one session: nothing is installed, and the relay
refuses when another program has the node open. Never `/dev/umts_ipc*`
(the RIL), `/dev/umts_dm0` (diagnostics) or `/dev/oem_ipc*`.

**The model decides.** buddy reads `ro.product.device` (the codename),
`ro.product.model`, `ro.soc.model` and `ro.board.platform` (the Tensor
generation) and `gsm.version.baseband` (the modem firmware: `g5123b-...`
is an Exynos 5123, `g5300q-...` an Exynos 5300, `g7250-...` a Qualcomm
Snapdragon 765G's modem). The baseband names the modem chip and wins where
it and the table differ (the tab says so). **Model and modem** in the tab
shows the model, SoC, modem, baseband, the AT transport and why:

- **Pixel 6 - 8 (Tensor G1 - G3)**: a Samsung Exynos (Shannon) modem; its
  text AT channel is `/dev/umts_router` (IPC_RAW on the BT_DUN channel),
  confirmed by the GS101 and Zuma device trees and the GS201 configuration;
  the catalog's commands come from these phones' firmware. Supported, as
  root.
- **Pixel 9 / 9a (Tensor G4)**: Exynos 5400 (the 9a an Exynos 5300) with
  the same driver family, so the channel is expected - but no G4 firmware
  was analysed: "unverified", tried only when you tick "try anyway".
- **Pixel 10 (Tensor G5)**: a MediaTek modem - no Shannon channel, and
  MediaTek's AT path was not researched: not supported.
- **Pixel 1 - 5a (Qualcomm)**: the modem speaks QMI to Android; there is
  no text AT node buddy uses on the phone: not supported there. A rooted
  phone in a USB modem configuration may show a serial modem on this
  computer, which **Serial modems (this computer)** talks to.
- **Pixel Tablet**: no cellular modem.

Android 10 to 17 (API 29 - 37). The table (`crates/buddy-modem/src/pixel.rs`
has the same; a test keeps them equal):

| Model | Codename | SoC | Modem | AT channel | Status |
|---|---|---|---|---|---|
| Pixel | `sailfish` | Qualcomm Snapdragon 821 (MSM8996) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel XL | `marlin` | Qualcomm Snapdragon 821 (MSM8996) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 2 | `walleye` | Qualcomm Snapdragon 835 (MSM8998) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 2 XL | `taimen` | Qualcomm Snapdragon 835 (MSM8998) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 3 | `blueline` | Qualcomm Snapdragon 845 (SDM845) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 3 XL | `crosshatch` | Qualcomm Snapdragon 845 (SDM845) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 3a | `sargo` | Qualcomm Snapdragon 670 (SDM670) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 3a XL | `bonito` | Qualcomm Snapdragon 670 (SDM670) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 4 | `flame` | Qualcomm Snapdragon 855 (SM8150) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 4 XL | `coral` | Qualcomm Snapdragon 855 (SM8150) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 4a | `sunfish` | Qualcomm Snapdragon 730G (SM7150) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 4a (5G) | `bramble` | Qualcomm Snapdragon 765G (SM7250) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 5 | `redfin` | Qualcomm Snapdragon 765G (SM7250) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 5a | `barbet` | Qualcomm Snapdragon 765G (SM7250) | Qualcomm (in the Snapdragon) | none | not supported |
| Pixel 6 | `oriole` | Google Tensor G1 (GS101) | Samsung Exynos 5123 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 6 Pro | `raven` | Google Tensor G1 (GS101) | Samsung Exynos 5123 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 6a | `bluejay` | Google Tensor G1 (GS101) | Samsung Exynos 5123 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 7 | `panther` | Google Tensor G2 (GS201) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 7 Pro | `cheetah` | Google Tensor G2 (GS201) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 7a | `lynx` | Google Tensor G2 (GS201) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel Fold | `felix` | Google Tensor G2 (GS201) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel Tablet | `tangorpro` | Google Tensor G2 (GS201) | none (no cellular modem) | none | not supported |
| Pixel 8 | `shiba` | Google Tensor G3 (Zuma) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 8 Pro | `husky` | Google Tensor G3 (Zuma) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 8a | `akita` | Google Tensor G3 (Zuma) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` | supported (root) |
| Pixel 9 | `tokay` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5400 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 9 Pro | `caiman` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5400 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 9 Pro XL | `komodo` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5400 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 9 Pro Fold | `comet` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5400 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 9a | `tegu` | Google Tensor G4 (Zuma Pro) | Samsung Exynos 5300 (Shannon) | `/dev/umts_router` expected | unverified: only when asked (root) |
| Pixel 10 | `frankel` | Google Tensor G5 | MediaTek T900 | none | not supported |
| Pixel 10 Pro | `blazer` | Google Tensor G5 | MediaTek T900 | none | not supported |
| Pixel 10 Pro XL | `mustang` | Google Tensor G5 | MediaTek T900 | none | not supported |
| Pixel 10 Pro Fold | `rango` | Google Tensor G5 | MediaTek T900 | none | not supported |

The model knowledge comes from the author's Pixel modem research
(pixel-at-tool's support matrix and transport analysis, its firmware audit
of the g5123b and g5300q builds, and lexipwn NG's device check - a fork of
Luxferre's Lexipwn).

**The gate.** Every command passes it, on the window's side and again on
the worker right before it is written:

- read-only commands run; sensitive ones (IMEI, IMSI, ICCID reads) run
  with the answer hidden until you press Reveal;
- active, dangerous and unknown commands ask first: the phone's serial is
  typed, the phone's identity is read when the question opens and checked
  again right before the command goes; each is written to the journal of
  modem changes (the command masked and how it ended, never the answer);
- destructive commands and every USSD code always ask, in Research Mode
  too; a destructive command is never part of a batch;
- **never sent, in any mode** (SECURITY.md, "The modem's hard limits"):
  commands that write an IMEI, MEID, serial number or MAC address; raw NV
  writes - `AT+GOOGSETNV` in every form; switching the modem's factory mode
  (`AT+GOOGSETFTM`'s set form). Writing the devinfo partition and switching
  boot modes are not offered at all; reading devinfo and exporting the
  report (TXT, JSON) is.

**Research Mode** is a switch of this session - never saved, off at every
start and for a phone that comes back - with a red banner: it unmasks and
skips the question for active, dangerous and unknown commands. Destructive
commands and USSD still ask; the never-sent list stays never sent.

**Privacy mode** (the Messages tab's switch) masks here too: IMEI, IMSI,
ICCID, phone numbers and cell ids (and area codes) on screen, in a copy
and in a masked export - Research Mode and Reveal do not lift it. Logs
never hold them, in any mode.

Also in the tab: the research catalog of 1,269 commands (search,
categories, risk and evidence levels, details, profiles), SMS PDUs
(encode, decode, send in PDU mode - asked first) and USSD.

## Themes and designs

The window's look (0.2.0) follows one rule: **amber is you, blue is the
phone**. The accent marks what you do and choose - the one main button of a
page, the page you are on, the row you picked, your own messages, the
focus ring; the cool colour marks what a phone reports - readings,
live state, unread counts, transfer progress. Everything else is graphite
(dark) or a cool paper (light) in three lightness steps with hairlines, no
shadows; status colours (ok, warn, bad) only for status, always with a
word and a glyph. Two faces: **Host Grotesk** for what a person reads,
**Atkinson Hyperlegible Mono** for what was measured (times, sizes,
serials) - both SIL OFL 1.1, bundled; Greek and Cyrillic fall back to
egui's Ubuntu-Light.

The window: a **sidebar** under the **phone switcher** (its name, how it is
connected, its battery; **Ctrl+P** or a click picks another, **Alt+1…9**
goes straight to one), the pages in sections - *Phone* (Screen, Messages,
Files, Apps, Backup), *Inspect* (Device info, Health, Network,
Certificates, Logcat), *Tools* (Shell, Modem/AT, Companion, Quick tools),
*Boot and root* - **All phones** (every phone, and actions on several at
once) and **Settings** (**Ctrl+,**). **Ctrl+K** is "go to, or do": type a
page, a phone or an action. **Ctrl+1…9** open Screen, Messages, Files,
Apps, Device info, Network, Certificates, Logcat and Shell; **F1** lists
every key. The window opens where you left off: the last phone at its
page (kept as a hash of its serial, never the serial); with several phones
and none of them the last one, on All phones.

**Settings → Appearance** (with a preview of every theme) changes the look
at once, no restart: **Follow system** (Graphite or Daylight as the system
is, switched live when it switches), **Graphite** (dark), **Daylight**
(light), **High contrast** (every text at least 7:1, WCAG AAA), and the
themes of 0.1 in the new system: **Dark**, **Light**, **Neon Dusk** (a
violet night, pink and cyan as the axross icons), **Slate** (calm
grey-blue) and **Paper** (warm light) - each with its own pair of "you"
and "phone" colours, far apart in hue. Next to the colours: the **scale**
(90–150 %), the **density** (comfortable or compact), the **corner
rounding** (0–12 pt) and **Reduce motion** (no animations; it follows the
system where the system says, until it is set here). All of it is kept in
the settings file; a value the program does not know falls back to Follow
system (or the default) and says so. **Ctrl+plus** and **Ctrl+minus**
change the scale, **Ctrl+0** puts it back to 100 %, and **Reset
appearance** (in Settings and in the `…` menu beside the name) puts
everything back; a window too small for a page at a large scale scrolls, so
no control is ever out of reach.

The colours that warn - destructive fastboot changes, root, the system CA,
"same serial twice" - are a clear red in every theme, and every pair that
is read reaches WCAG AA (4.5:1 for text, 3:1 for field edges and the focus
ring; 7:1 in High contrast); tests check them for each built-in theme.

### Custom themes

Put them in `themes.toml` next to the settings file (Linux
`~/.config/axross-android-buddy/themes.toml`, macOS `~/Library/Application
Support/axross-android-buddy/themes.toml`, Windows
`%APPDATA%\axross-android-buddy\themes.toml`). The file is read when the
program starts and by **Reload custom themes**:

```toml
[themes.harbour]          # the id: a-z, 0-9 and -, at most 32
name = "Harbour"          # shown in the menus (1-40 characters)
base = "graphite"         # graphite, daylight, high-contrast, dark, light, neon-dusk, slate or paper
# dark = true             # optional: egui's dark or light widgets (else the base's)

[themes.harbour.colors]   # any of the tokens below, as "#rrggbb"
bg = "#10202a"
raised = "#132631"
ink = "#e8f0f4"
accent = "#2f7fa8"
```

Every colour not given is the base theme's. The tokens: the frame and the
grounds `chrome`, `bg`, `raised`, `raised_2`, `sunken`, the hairlines
`rule`, `rule_strong`; text `ink`, `ink_2`, `muted`; you `accent`,
`accent_hover`, `accent_ink` (text on the accent), `accent_strong` (the
accent as text or a ring), `accent_soft` (the picked row, your messages);
the phone `cool`, `cool_soft`; status `ok`, `ok_soft`, `warn`, `warn_soft`,
`bad`, `bad_soft`, and the gate's button `bad_fill`, `bad_ink`; `focus`;
the initials avatars `avatar_0` … `avatar_7` and `avatar_ink`; the pairing
QR code `qr_paper`, `qr_ink`; `scrim` (behind dialogs).

**A themes.toml of 0.1 still loads.** Its token names are read as the
tokens that took over their jobs, and a notice names them: `window`,
`faint`, `widget`, `widget_active`, `bubble_in` → `raised`; `extreme`,
`code`, `shell_bg` → `sunken`; `widget_hover` → `raised_2`; `text`,
`text_strong`, `danger_text`, `bubble_text`, `row_file`, `shell_text`,
`shell_cmd`, `notice_text`, `alert_text` → `ink`; `text_weak`,
`log_verbose` → `muted`; `widget_stroke`, `view_frame` → `rule_strong`;
`accent_text` → `accent_ink`; `hyperlink`, `info`, `row_dir`, `log_debug`
→ `cool`; `error`, `danger`, `shell_err`, `log_error` → `bad`;
`danger_bg`, `alert_bg` → `bad_soft`; `notice_bg` → `cool_soft`;
`bubble_out` → `accent_soft`; `log_info` → `ok`; `log_warn` → `warn`;
`overlay_bg` → `scrim`; `overlay_text` → `accent`. `row_stripe` is read
and not used (tables have no stripes now). A new name written beside an
old one wins.

Every value is checked, and every problem is named in a notice at the top
of the window - one bad value never stops the rest: a value that is not
`#rrggbb`, or a name not known, is left out (the base's is used); a theme
whose text could not be read on its background is left out; a danger
colour, gate banner or gate button that is not a clear red readable on
its ground is replaced by the base's (the warnings must stay
unmistakable); a primary button whose label can't be read gets the base's;
pairs below WCAG AA are named. At most 32 themes, 256 KiB.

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

- **Connection log…** (the `…` menu) in the program: why each phone was lost
  (removed from the server's list, offline, another transport, the server
  restarted or another version of it), with the time; the phone's row on
  the left shows its last ones.
- `adb track-devices -l` (the server's own list, live), `which -a adb`,
  `adb version`, the adb server's log `/tmp/adb.$UID.log` (Linux), and
  `journalctl -f` (or `dmesg -w`) for the kernel's view of the USB device.

### How to send a log

Turn on **Debug log** (the `…` menu) (or start with `--debug`), let the problem
happen, then **Open the log folder** (the `…` menu) and attach `buddy.log` (and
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
- Linux: ALSA's `libasound.so.2` (the phone audio's output; on every
  desktop, PipeWire and PulseAudio included).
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
  and start `axross-android-buddy`. A desktop entry and its icon are
  beside it: copy the entry to `~/.local/share/applications/` (give its
  `Exec=` the program's full path) and `axross-android-buddy.png` to
  `~/.local/share/icons/hicolor/256x256/apps/` - the dock and Alt+Tab of
  Wayland take the icon from there. A phone shown as "no permissions" needs Android's udev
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
  (`/opt/homebrew/bin`, `/usr/local/bin`); Settings → Advanced names it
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
is checked (the answer is kept in the settings; **Check once a
day** in the `…` menu changes it). **Check for updates…** there checks by
hand at any time. A check asks `api.github.com` for the latest release and fetches its
`SHA256SUMS` and `SHA256SUMS.sig`: nothing is sent but the requests (no
identifier), through the proxy from the environment as for the companion's
download ([SECURITY](../SECURITY.md#updates)).

**Also offer pre-releases** (same menu, off by default) lets the check
read GitHub's list of releases instead of the latest one and offer the
highest version there - a preview or release candidate (`0.2.0-preview.2`,
`0.3.0-rc.1`) too, shown as "0.2.0-preview.2 (pre-release)"; drafts never.
Versions are ordered as semver orders them: a pre-release just below its
release, so a preview is offered the final release once it is out, with
the setting on or off. When the check runs is the consent above,
unchanged.

A release is offered only when it is newer than the running program (never
a downgrade), no pre-release (unless that setting is on), and its
`SHA256SUMS` is signed with a key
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
| `crates/buddy-cache` | The local cache ([CACHE](CACHE.md)): one SQLite file per phone, every row sealed with ChaCha20-Poly1305 under the phone's key, which only the OS keyring holds (Secret Service, Credential Manager, Keychain); the incremental sync of messages, contacts and the call log. |
| `crates/buddy-modem` | The modem: Pixel model detection (SoC, modem, baseband, the AT transport per model), the AT channel (a Pixel's `/dev/umts_router` through a shell relay as root; serial ports), one command at a time with its final codes, the embedded research catalog with the risk gate (identity writers never sent), masking, response parsers, `dumpsys telephony.registry`, SMS PDUs, USSD, a read-only devinfo report. |
| `crates/buddy-cert` | A minimal, fuzzed DER/X.509 reader for display, PEM, Android's CA file names; the phone's CA stores. |
| `crates/buddy-fastboot` | The platform's fastboot: argv only, a process group, journaled changes, image checks, the typed-serial rule, identity checks; a fake fastboot for the tests. |
| `crates/buddy-media` | The stream's pictures in the texture's layout: JPEG (zune-jpeg), H.264 through Cisco's OpenH264 loaded at run time (pinned), YUV, raw `screencap`, a bzip2 decompressor for Cisco's downloads, the MJPEG AVI writer. |
| `crates/buddy-rt` | The job runtime on std threads: hierarchical cancel, deadlines, the scheduler (classes, per-phone limits, an Interactive reserve) and its worker pool. |
| `crates/buddy-fake` | A fake adb server with fake phones and a fake companion, threaded, with hostile modes, for the tests. |
| `axross-android-buddy` | The program: egui shell, Hub, workers, panes. |

On crates.io the crates are `axross-buddy-<x>` (`crates/buddy-adb` is
`axross-buddy-adb`), each still `buddy_<x>` in Rust; `buddy-fake` is the
tests' only and is not published ([RELEASING](RELEASING.md#cratesio)).

## Documentation

- [CACHE](CACHE.md): the local cache - storage, keys, the sync, its
  lifecycle.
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
