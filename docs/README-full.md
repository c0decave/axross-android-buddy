# axross-android-buddy - the full README

The short one, with pictures and a quickstart: [README](../README.md).

Full control of Android phones from the desktop, in Rust (egui): files, apps, Logcat, a shell and
device info over ADB; with the axross companion app also the screen, remote control, the
clipboard, messages and more. It takes over the Android part of
[axross](https://github.com/c0decave/axross), written fresh, and goes further.

> **Status: 0.2.2**
> ([the release](https://github.com/c0decave/axross-android-buddy/releases/tag/v0.2.2),
> [CHANGELOG](../CHANGELOG.md), [RELEASING](RELEASING.md)). Everything below works. 0.2.2 needs the
> companion 0.4.1 (released; its APK and the three ADB helpers are pinned from its signed
> `SHA256SUMS`). Still to come: the DNS observer app and the rest of the
> [phase plan](SPEC.md#7-phase-plan).

## Contents

- Getting started: [Requirements](#requirements) · [Install](#install) · [Updates](#updates) ·
  [Starting from a terminal](#starting-from-a-terminal) · [The companion app](#the-companion-app)
- The phones: [Several phones](#several-phones) · [Wireless](#wireless)
- Screen and control: [Screen](#screen) · [Messenger apps](#messenger-apps) ·
  [Phone audio](#phone-audio) · [Phone screen off while mirroring](#phone-screen-off-while-mirroring) ·
  [Unlocking the phone](#unlocking-the-phone-from-the-computer)
- Data: [Messages and contacts](#messages-and-contacts) · [Files](#files) · [Apps](#apps) ·
  [Backup](#backup)
- Inspect and tools: [Health](#health) · [Device info, Logcat, Network, Certificates, Shell](#device-info-logcat-network-certificates-shell) ·
  [Companion tab](#companion-tab) · [Quick switches](#quick-switches) · [Bug report](#bug-report) ·
  [The Modem tab](#the-modem-tab)
- Boot: [Fastboot](#fastboot) · [Boot and root](#boot-and-root)
- The window: [Keys and settings](#keys-and-settings) · [Themes and designs](#themes-and-designs) ·
  [The rule: the window never hangs](#the-rule-the-window-never-hangs)
- Help: [Privacy and security](#privacy-and-security) · [Troubleshooting](#troubleshooting)
- Development: [Building](#building) · [The README's pictures](#the-readmes-pictures) ·
  [The workspace](#the-workspace) · [Documentation](#documentation) · [Licence](#licence)

## Requirements

- Android **platform-tools**: the `adb` server, and `fastboot` for phones in bootloader mode (taken
  from an absolute path only). The program talks to the adb server on `127.0.0.1:5037`; it honours
  `ADB_SERVER_SOCKET` / `ANDROID_ADB_SERVER_PORT`, but only on loopback.
- USB debugging on the phone, and this computer allowed on it.
- A GPU with Vulkan, Metal or DirectX 12 (egui on wgpu).
- Linux: ALSA's `libasound.so.2` (phone audio's output; on every desktop, PipeWire and PulseAudio
  included).
- No network: only the adb server on this computer. Exceptions: the [update check](#updates) (once
  you allowed it, or by hand) and the companion's download (on an explicit click,
  [SECURITY](../SECURITY.md#network-access)); offline, the APK in the release archive covers it.

## Install

Each GitHub release has the program for Linux, macOS and Windows, packed with its licences, the
README, SECURITY.md and CHANGELOG.md (their links point to GitHub at the release's tag), and a
`SHA256SUMS` signed by the maintainer - check it first:
[RELEASING](RELEASING.md#checking-a-release-anyone).

| System | How |
|---|---|
| **Linux x86_64** (glibc 2.34+: RHEL/AlmaLinux 9, Ubuntu 22.04, Debian 12 and newer) | Unpack `axross-android-buddy-X.Y.Z-linux-x86_64.tar.gz`, start `axross-android-buddy`. |
| **macOS 11+** (Apple silicon and Intel) | Open the DMG, drag `axross-android-buddy.app` to Applications. |
| **Windows 10/11 x64** | Unpack the zip, start `axross-android-buddy.exe` (no Visual C++ runtime needed). |
| **crates.io** (Rust 1.99 or later and a C compiler, for `ring`) | `cargo install --locked axross-android-buddy` |

- **Linux:** a desktop entry and its icon are beside the program. Copy the entry to
  `~/.local/share/applications/` (give its `Exec=` the program's full path) and
  `axross-android-buddy.png` to `~/.local/share/icons/hicolor/256x256/apps/` (Wayland's dock and
  Alt+Tab take the icon from there). A phone shown as "no permissions" needs Android's udev rules:
  `android-sdk-platform-tools-common` (Debian, Ubuntu), `android-tools` (Fedora), `android-udev`
  (Arch).
- **macOS:** the app is **not signed or notarised**, so the first start is refused: right click →
  Open, or System Settings → Privacy & Security → Open Anyway, or
  `xattr -d com.apple.quarantine /Applications/axross-android-buddy.app`. Each binary carries only
  the linker's ad-hoc signature: on Apple silicon a quarantined copy may be called "damaged" - the
  `xattr` line is the way then. fastboot is looked for on `PATH`, in the SDK's platform-tools and in
  Homebrew's folders (`/opt/homebrew/bin`, `/usr/local/bin`); Settings → Advanced names it otherwise.
- **Windows:** SmartScreen may warn about an unknown publisher: More info → Run anyway. `--help`
  and `--version` print in the terminal it was started from.
- **crates.io:** the window's system libraries are loaded at run time; no development packages are
  needed. The default features are `net` (the companion's download on a click) and `updater` (the
  check for new versions); there is no companion APK beside it, so the companion comes from that
  download. Update with the same command (the program tells a cargo install and does not replace
  itself). `--features release` adds the release builds' compile-time check of the companion pin;
  `--no-default-features` builds it without any network access.

### Updates

The program updates itself from its GitHub releases - only with your consent.

- **Consent:** at the first start a line asks *Check GitHub for new axross-android-buddy versions
  once a day?*; until you say yes nothing is checked (kept in the settings; **Check once a day** in
  the `…` menu changes it). **Check for updates…** there checks by hand.
- **What is sent:** requests to `api.github.com` for the latest release, its `SHA256SUMS` and
  `SHA256SUMS.sig` - no identifier; through the environment's proxy as for the companion's download
  ([SECURITY](../SECURITY.md#updates)).
- **Pre-releases:** **Also offer pre-releases** (off by default) reads GitHub's list of releases and
  offers the highest version, previews and release candidates too (`0.2.0-preview.2`,
  `0.3.0-rc.1`, shown "(pre-release)"); drafts never. Semver order: a preview is offered its final
  release once it is out.
- **What is offered:** only a newer version (never a downgrade) whose `SHA256SUMS` is signed with a
  key pinned in the program (`security/release-keys.txt`). The notice shows the release notes and
  offers **Update**, **Later** and **Skip this version** (the daily check skips it from then on).
- **Update:** downloads this system's archive beside the program (progress, **Cancel**); its SHA-256
  must be the signed one and the new program must answer `--version` with its version; then one
  rename puts it in place. Windows first renames the running program to
  `axross-android-buddy.exe.old` and removes it at the next start (on Linux and macOS a `.old` file is
  yours and never touched). The companion APK the release put beside the program is replaced; any
  other APK there is left alone. A slow link is fine: the download ends only after 30 s without
  data, or a limit that grows with the size (about 10 minutes for 15 MB, ~250 kbit/s). A failure or
  cancel before the rename leaves the program as it was.
- **Restart now** starts the new version with the same arguments; while a change runs the close is
  asked first, and **Keep waiting** takes the restart back.
- **Not updated by itself:** a distribution package (it installs
  `/etc/axross-android-buddy/no-update-check`, or builds without the `updater` feature) - the
  package manager updates it; a program in a folder you cannot write (`/usr/bin`) or a quarantined
  macOS app - the notice links the release page; a `cargo install` (crates.io, git, or cargo's
  `bin` folder) - the notice says to use cargo; a build from source.
- **macOS:** the quarantine mark stays on an app copied from the DMG even after you allowed it, so
  it usually is **not** updated by itself. Replace the app from the new DMG, or remove the mark once
  (`xattr -d com.apple.quarantine /Applications/axross-android-buddy.app`).

### Starting from a terminal

- Started from a terminal on Linux, the BSDs or macOS, the program leaves it: it starts itself again
  in a session of its own (standard input, output and error on `/dev/null`; what it says is in its
  log) and the prompt comes back at once. Closing the terminal does not end it.
- The first start waits up to 1.5 s for the window: a failure before it opens (no display, no GPU)
  is printed, and the command ends with 1.
- It stays in the terminal with `-f` / `--foreground`, `--log-stderr` or `--debug`, with
  `BUDDY_FOREGROUND=1`, for `--help` and `--version`, and when not started from a terminal (a desktop
  entry, the Finder).
- On Windows the release program is a GUI program (no console window), which cmd and PowerShell do
  not wait for.

| Option | Meaning |
|---|---|
| `-f`, `--foreground` | stay in the terminal (`BUDDY_FOREGROUND=1` too) |
| `--debug` | log at debug level (stays in the terminal) |
| `--log-level LEVEL` | error, warn, info (default), debug or trace (`BUDDY_LOG=LEVEL` too) |
| `--log-stderr` | the log on standard error too (stays in the terminal) |
| `--log-paths` | file paths in the log (at trace level only) |
| `-h`, `--help` / `-V`, `--version` | help (with the log's path) / version |

## The companion app

The live view with input, messages, the clipboard and notifications need the axross companion app
(0.4.1) on the phone. When it is missing or older, the **Screen** and **Messages** tabs show a card;
the **Companion tab** has the same install, update, reinstall and uninstall for every phone.

- **Install from this download:** the APK beside the program (Linux and Windows next to it, macOS
  inside the .app's `Contents/Resources`; a package may put it in `share/axross-android-buddy/`).
- **Download from GitHub and install:** only without a bundled APK, only on that click: the
  companion's release by its tag, never "latest"
  ([SECURITY: network access](../SECURITY.md#network-access)).
  - Proxy: the first of `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` (or lower case) that is set; hosts
    in `NO_PROXY` go without it. The proxy is only asked for `CONNECT github.com:443` (and GitHub's
    download host after the redirect), every host checked against the program's list first; TLS runs
    end to end through it, checked against the root certificates built into the program. SOCKS is
    not supported: the download is then refused. Without the proxy: start with `NO_PROXY=*`
    ([SECURITY: a proxy](../SECURITY.md#a-proxy)).
- Either way the APK's SHA-256 must be the pinned one before anything touches the phone; it goes in
  with `pm install -r` (never a downgrade).
- **By hand:** the companion release's `SHA256SUMS` and `SHA256SUMS.sig` (checked by its repository's
  script), then the APK:

  ```sh
  python3 axross-android-companion/scripts/sign_release.py verify SHA256SUMS
  sha256sum -c --ignore-missing SHA256SUMS
  adb install -r axross-android-companion-0.4.1.apk
  ```
- **Then on the phone:** open **axross companion**, under *Computer control* turn on *Share the
  screen with the computer* and *Let the computer tap, swipe and type* (plus "axross companion" in
  Settings → Accessibility; the app has a button), then **Connect again** on the card. Every switch
  is off until you turn it on.
- **A switch that is off:** a refused tap, key, typing, paste, clipboard, share, notification mirror
  or screen shows one card ("Remote control is off on the phone") with **Open the switch on the
  phone** - the companion opens at that switch, marked (`am start ... ShellStartActivity --es
  show_optin <switch>`, capability `optins.show`). Only your tap there turns it on; the program never
  sets a switch. Input then works at once on the same connection, and a view refused for the screen
  goes on by itself (Android still asks before sharing). What was refused is never done later. An
  older companion: the card names the switch to turn on.
- **Companion updates** come from this computer (the companion has no internet permission):
  **Companion tab → Companion updates → Check now** asks the companion's GitHub releases; "Update
  available: X → Y" with **Update**.
  - Installed only when its `SHA256SUMS` is signed with the companion key pinned in the program, its
    version line names the release, the APK's SHA-256 is the signed one and its certificate the
    companion's - over a companion signed with that certificate, never as a downgrade (one signed
    otherwise must be uninstalled first; the section says so).
  - Works while the live view or Messages runs: they reconnect to the new companion. The bundled
    install steps aside while a newer verified release is offered, and never goes over a newer
    companion.
  - **Update the companion automatically when a phone connects** (off by default): a verified
    release kept here goes on without a click, never while the live view or Messages runs. At most
    once a day, only after your yes to update checks
    ([SECURITY: companion updates](../SECURITY.md#companion-updates)).

## Several phones

- Each phone is kept apart by its ADB transport, not its serial alone: two phones reporting one
  serial stay two (marked red, "same serial twice"). Labels are the shortest prefix that tells
  serials apart.
- Each phone has a colour (a dot in the device list, panes, job rows and questions; never the only
  sign) and a name: model plus a short hash of its serial (`Pixel 7 · #3fa2`), with its transport
  when two share a serial.
- **Act on several phones** (0.2.0): with two or more connected, tick them and **Act on N checked
  phone(s)…**:
  - **Install N APK(s) on each** (one app's base and splits, or apps one by one; an installed app is
    replaced), **Push N item(s) to each phone's folder** (with the conflict rule), **Screenshot each**
    (PNGs named by each phone's hashed serial, 0600), **Restart each…**.
  - Every phone gets a row with progress and result; one that fails fails alone. A phone not ready
    gets a row saying so.
  - A restart or an overwriting push is asked once: the question lists every phone with serial and
    transport, reads each identity (yes is off until all are read), and each job checks it again
    right before. A phone whose serial another device has gets nothing that loses data; a restart is
    allowed, checked by its transport.

## Wireless

**Connect over Wi-Fi…** at the foot of the phone picker (Ctrl+P) and on **All phones** (0.2.0). Phone
and computer on the same network. Everything goes through the adb server (its pairing, mDNS and
connections): the program puts nothing on the network itself, and all of it runs on workers.

- **QR code** (Android 11+): on the phone Developer options → **Wireless debugging** → **Pair device
  with QR code**, scan the window's code. It holds `WIFI:T:ADB;S:<name>;P:<password>;;`, made by the
  system's random generator for one pairing (new after each try, gone when the window closes). The
  phone announces `_adb-tls-pairing._tcp`; the program finds it via the server's mDNS
  (`host:mdns:services`) and pairs.
- **Pairing code** (Android 11+): **Wireless debugging → Pair device with pairing code**; type the
  *IP address & port* and the six-digit code (`host:pair:<code>:<ip:port>`). Services seen by mDNS
  are offered as buttons. Errors are said in words: wrong code, dialog closed or reopened (new port
  and code each time), no answer in 45 s, adb too old (platform-tools 30+ needed). Once paired the
  server connects (mDNS), or the program looks the phone up; without mDNS it asks for the *IP
  address & port* of the Wireless debugging screen (not the pairing dialog's).
- **Known phones** are remembered in `settings.json` by wireless-debugging ID
  (`adb-<serial>-<random>`) or, for `adb tcpip`, by serial - never by address alone, never with a
  code or password. **Connect** finds it by ID via mDNS (`_adb-tls-connect._tcp`), else at its last
  address, where it must have the remembered serial ("another phone answers at this address").
  **Disconnect** (`host:disconnect:`), **Forget**. Unknown phones on the network are listed too.
- **Drops:** a known phone is reconnected while the window is open (unless its "Reconnect when it
  drops" is off): pauses from 0.5 s growing to 15 s. A new address (DHCP) is found by ID via mDNS;
  the selected phone is followed, and its identity (serial, build, android_id) decides whether the
  view state carries over. Your **Disconnect** is never undone.
- **Older phones (`adb tcpip`)**, Android 10 and older or by choice: on USB and the same Wi-Fi,
  **Switch to Wi-Fi** reads the address (`ip -f inet addr show wlan0`, else `ip route`, else
  `dhcp.wlan0.ipaddress`), sends `tcpip:5555` and connects. **Careful:** the phone then takes ADB
  connections on port 5555 from the whole network until it restarts - allow only your own computer,
  use trusted networks. **Back to USB** (`usb:`) ends it.
- **All phones** shows **Wi-Fi** or **USB** per row, and an opened Wi-Fi phone's signal (`cmd wifi
  status` or `dumpsys wifi`, every 30 s). One phone over USB and Wi-Fi at once is two rows marked
  "same phone as on USB / on Wi-Fi".
- **Trust:** pairing makes the phone trust this computer's ADB key (`~/.android/adbkey`, the same as
  USB's "Always allow"): anyone with that file can use the phone over Wi-Fi while Wireless debugging
  is on. Undo under **Wireless debugging → Paired devices**. Wireless debugging switches itself off
  when the phone leaves that network.
- **Privacy:** pairing codes and QR passwords are never logged or saved, and are overwritten in
  memory once used. Addresses are hashed in the log like serials.
- **mDNS:** the adb server's own (`adb mdns check` tells). If missing, update platform-tools (an older
  Linux adb may need `ADB_MDNS_OPENSCREEN=1` before its server starts) and check `ADB_MDNS` is not
  `0`. Without it the QR code can't be used; the pairing code and a typed address work.

## Screen

The phone's screen live, three ways:

| Way | What | Needs |
|---|---|---|
| **Through the companion** (0.4.1: protocol 2, revisions 3 to 5, `optins.show`) | JPEG, or **H.264** from the phone's hardware encoder, up to 60 pictures a second | companion switches + Android's capture consent |
| **Fast mode over ADB…** | a pinned helper (axross-adb-mirror) with ADB's shell rights, MediaCodec H.264 up to 60 pictures a second, injects input itself | your explicit choice each time; OpenH264 |
| **Screenshots over ADB** | raw `screencap` (no PNG made on the phone), two in flight, decoded here | nothing |

- **H.264:** a lost picture asks for a key frame at once. If H.264 does not decode here (no decoder,
  three failed key frames in a row, or no picture for 8 s) the view goes back to JPEG by itself and
  says so; the phone asks for its screen once more (one consent is one stream).
- **Screen additions** `screen.adapt`, `screen.clock`, `input.touch` (by capability; no released
  companion has them yet): bit rate and size adapt to the link, phone-to-picture latency is measured,
  and a touch goes as it happens (down, moves, up).
- **Fast mode** (asked with a notice each time; [SECURITY](../SECURITY.md#the-adb-fast-mode)):
  the helper is built from source in the companion's repository, pinned by SHA-256 and checked
  before every push and again on the phone; it runs for the session in /data/local/tmp and deletes
  itself; nothing is installed. It needs no companion - so **none of the companion's switches or
  Android's capture consent apply**, which the view says while it runs. If H.264 does not decode, it
  ends and says why.
- **Helpers from the companion's APK:** companion 0.4.0+ carries all three ADB helpers (fast mode and
  its views, phone audio, screen off). With it installed they run from there and nothing is pushed -
  only after checking the installed APK: its SHA-256 a known release (pinned or in a signed
  `SHA256SUMS`), 0.4.0 or newer, the pinned signing certificate, and the digest checked again in the
  command that starts the helper. Otherwise the pinned jar is pushed. The views say which ("helper:
  from companion 0.4.1" or "helper: pushed"); [SECURITY](../SECURITY.md#helpers-run-from-the-companions-apk).
- **Views of their own** (scrcpy-style, each from its own notice, in its own window; each a session
  of the fast mode's helper, so the same rules apply;
  [SECURITY](../SECURITY.md#views-of-their-own-the-camera-app-windows-hid-devices)):
  - **📷 Camera…** (Android 12+): back, front or external camera, automatic or chosen size,
    switched from its window; **⟳ Turn** turns the picture a quarter. While on: "● The phone's camera
    is on" here, Android's green dot on the phone, its "Camera access" switch still applies. One
    camera at a time; closing the window turns it off.
  - **🗗 App in its own window…** (Android 10+): one app (from the Apps list or typed) on a display
    of its own; taps, wheel, keys and typing go there only; Back, Home and Apps act there. Up to four
    views per phone. The display is like the phone's screen or portrait, landscape or tablet; it does
    not turn (letterboxed). Closing removes the display and the app's task on it.
  - **Keyboard as a real keyboard (HID)** (app windows and fast mode): your keyboard becomes "axross
    keyboard" through the phone's `/dev/uhid` - works over Wi-Fi too. The phone uses its own layout
    for it (**Keyboard layout on the phone…**, set once), dead keys included, and repeats held keys.
    **Gamepad (HID)**: the first gamepad as "axross gamepad" (Linux evdev, Windows XInput; macOS not
    yet). Not offered where the shell can't open `/dev/uhid`.
  - Each view ends with its window, when the phone goes, and with the program.
- **Drawing:** decoded off the GUI thread into the texture's layout, only the newest shown, only
  changed rows updated, an unchanged picture costs no frame; the window never polls. The last
  picture stays until a new one decoded (reconnects never blank). A status line shows codec,
  pictures a second, bit rate, decode time, phone-to-picture latency (fast mode, `screen.clock`) and
  input-to-picture time.
- **H.264 with Cisco's OpenH264…:** on that click, after a notice with Cisco's licence, Cisco's own
  OpenH264 2.7.0 is downloaded from ciscobinary.openh264.org (https only), checked against the
  built-in SHA-256, kept in the cache folder, loaded at run time (dlopen) and checked before each
  load. The **H.264** switch turns its use off and on ("OpenH264 Video Codec provided by Cisco
  Systems, Inc."). Licence: [OPENH264-BINARY-LICENSE.txt](OPENH264-BINARY-LICENSE.txt), also in every
  release archive. Without it the view stays JPEG.
- **Input:** click = tap, hold = long press, drag = swipe, wheel = scroll; typing and keys go to the
  phone. Back, Home, Apps, Notifications, Power and volume are buttons. Paste types into the focused
  field through the companion (same field check as typing); without its text path it goes through
  the phone's clipboard and the paste key.
- **Save and record:** save a picture; record the view as MJPEG AVI (real time: a still screen
  repeats its last picture), or on the phone with `screenrecord`.
- **Switches:** with the companion, each part needs its switch plus Android's consent for the
  screen. With "control" off, taps, keys and typing are refused - they never fall back to `adb shell
  input` by themselves. Only **Control over ADB…**, your choice (shown in red while on), steers the
  phone through `adb shell input` with the switch off.
- A protected screen (FLAG_SECURE) stays black every way. **Wake, Unlock…, Lock:** see
  [Unlocking the phone](#unlocking-the-phone-from-the-computer).

## Messenger apps

WhatsApp, Signal, Telegram, Threema, Element and the SMS app, used from the live view (companion
revision 4; an older companion falls back where it can and says what needs it). Each part has its
switch in the companion app; see [SECURITY](../SECURITY.md#text-goes-only-where-the-typing-began).

- **Typing** goes in as it is - umlauts, emoji, CJK, right-to-left, line breaks - through
  accessibility, so no keyboard or autocorrect changes it. Text goes in at the cursor; a held key is
  one command with a count; typed text is sent in short batches (no key repeat, nothing doubled).
- **Bound to its field:** the companion checks every piece, its Enter, a paste and every editing key
  (Backspace, Delete, arrows, Home/End - made by the companion right after its check) against the
  field's node, app and conversation (the chat title above the field without its subtitle; the
  window's title). If the phone shows another field, dialog, app or chat, nothing more is typed, no
  key goes, Enter is held, and the program says so - until you act on the view (a click, swipe,
  scroll, an app, Back/Home/Recents or Tab). An editing key never lets a held Enter go.
- **Failures hold the run:** a piece that is refused, errors or is dropped (no answer within a
  second) holds the run the same way, with or without the companion: the rest and its Enter don't
  go.
- **Limits:** two chats with the same title (two contacts named "Mama") in the same reused view can't
  be told apart, nor chats in an app that shows no readable title (the view says so when typing
  begins); the title is found by its place on the screen, so an unknown bar may be taken for it.
- **Without the companion's text path** (no companion, or "control over ADB"): plain ASCII goes as
  `adb shell input text`, other characters through the clipboard (cleared after the paste); a piece
  that can't go whole is refused whole and holds the run; there is no field check then.
- **Password fields** are only ever set by the companion, never typed as keys or pasted; Backspace
  there takes the last character off and sets the field again.
- **On a slow phone (0.2.2)** no key is lost: input waits in order behind the call before it ("N
  key(s) wait here"; waiting text goes as one piece; "Typing is N s behind"). A bound typing piece
  may wait up to 5 s; everything else (the first piece after a tap, taps, keys, swipes) is dropped
  after 1 s and said, never done late; a dropped tap or piece holds the typing until you click into
  the view again (fast mode too). A touch as it happens (fast mode) is checked against the window in
  front like a tap: on the companion's own screen nothing goes; a stale look waits for a fresh one,
  and none is "not known" - nothing goes. "Input to picture" is shown by stage: wait, look, call,
  phone, decoding, showing.
- **Enter** is a new line and Shift+Enter sends, as the apps ship (WhatsApp's "Enter is send" and
  Telegram's "Send by Enter" are off by default); a checkbox per app turns it round (turn on the
  app's own setting with it). With the companion, Enter presses the field's keyboard action, which
  some apps take as "done": if the field loses focus after it, the view says the app did not send;
  otherwise it says once per app that the send can't be confirmed. Esc is Back, Ctrl+Shift+H Home,
  Ctrl+Shift+R Recents.
- **Files and media into a chat:** drop files on the live view (or **Send to app…**), pick the app:
  the file goes into the phone's Download and the app's share screen opens. Shared files are removed
  after an hour or when the view stops.
- **Clipboard both ways:** Paste sends text; **Phone clipboard → here** brings the phone's text here,
  or saves an image into the folder on the left. A clip the phone marks sensitive (Android 13's flag,
  set by password managers that use it) is never sent; an unmarked clip is sent like any other.
- **Protected screens:** Signal's screen security, Telegram's secret chats and WhatsApp's view-once
  media are black to every capture; the view names the app and how to turn it off where the app
  allows. For Telegram (and forks) it names three causes: *Settings → Privacy and Security →
  Passcode Lock → "Show App Content in Task Switcher"* off (turn it on); channels and groups with
  "Restrict saving content"; secret chats (always). It never works around it; taps and typing still
  work.
- **Notification mirror** (off by default): title and text of the apps ticked in the companion,
  shown while the view runs, kept in memory only. Opening a chat or a quick reply acts as you, so it
  also needs the remote-control switch; without it the mirror only shows.
- **More:** a row of installed messengers to open; a held click is a long press (reactions, menus),
  a right click too if chosen; calls answered or hung up with a tap (audio stays on the phone).
- **Keep the screen on** while the view runs: only with the companion's "Keep the screen on" switch
  (off by default, asked again after a reconnect, let go at once when unticked) and the checkbox
  here; it ends with the connection, also after an unplug or a crash.
- **Phone audio here** (off by default): see [Phone audio](#phone-audio).

## Phone audio

The phone's sound on this computer while the live view runs, as with scrcpy (Android 11+). Tick
**Phone audio here**; off by default, off again at every start, ends with the view, an unplug or the
program. [SECURITY](../SECURITY.md#phone-audio).

- **How:** a helper from the companion's release (`axross-adb-audio-<version>.jar`, in the release
  archive or downloaded on a click, or run from the companion's APK) is pushed and started over ADB
  with the shell's rights - no app, no install, no consent dialog (ADB is the boundary). Its SHA-256
  is pinned and checked before every push and on the phone; it deletes its jar as it starts and
  exits when the connection ends. Details: the companion's
  [docs/ADB-AUDIO.md](https://github.com/c0decave/axross-android-companion/blob/main/docs/ADB-AUDIO.md).
- **On the phone:**
  - *keep playing* (Android 13+, the default): the phone plays on, the sound is here too. Apps that
    refuse capture (`allowAudioPlaybackCapture="false"`) stay on the phone only.
  - *mute*: the phone is quiet; Android routes **all** its sound here, also apps that ask not to be
    captured. Android 11 and 12 can only do this (the remote submix); on Android 11 the phone must
    be unlocked when it starts (the shell's screen comes to the front for a moment).
  - Never calls (voice communication), never the microphone.
- **Sound:** raw PCM, 48 kHz stereo 16-bit (~1.5 Mbit/s, no codec). A jitter buffer keeps 50 ms, so
  the sound is ~60-80 ms behind the phone (buffer, the output's 10 ms, the phone's 21 ms capture
  blocks), steadily: clock drift (a few hundred ppm) is absorbed by resampling up to 0.5 %. Late
  sound is dropped; a gap is silence.
- **Output and volume:** any output (ALSA on Linux - PipeWire and PulseAudio via their ALSA plugins;
  CoreAudio; WASAPI), System default unless chosen; choice and volume (0-200 %) are kept. An
  unplugged chosen device stops phone audio and says so - it never jumps to another device.
- **Connection:** retried 5 times (pauses 0.5-8 s); 3 s of silence from the phone counts as dropped.
- **Privacy:** nothing is recorded or saved (recordings stay pictures only); the sound is never
  logged, only that it started or stopped and why.
- **Requirements:** Android 11 (keep playing: 13); Linux `libasound.so.2`.

## Phone screen off while mirroring

The phone's panel dark while it is mirrored here, as scrcpy's `--turn-screen-off`: not locked, not
asleep, view and control go on. [SECURITY](../SECURITY.md#the-phones-screen-off).

- **📴 Phone screen off** in the toolbar toggles it while the view shows the screen (not during the
  capture consent). **Turn the phone's screen off when the view starts** (off by default, kept) does
  it at the first picture.
- **Back on** when you untick it, stop the view, the view fails, the phone is unplugged or the program
  quits. After a crash or a cut cable the helper turns it on itself when its connection ends; if the
  helper is killed, its guard (a second process in its own session) does. The power button pressed
  twice lights it too - the toggle then goes off and says so.
- **How** (scrcpy's way, the display power call as the shell): Android 8-9 the built-in display;
  10-13 every physical display (a foldable's both); 14+ via the system server's DisplayControl.
  Android 15's `cmd display power-off` is not used (unreliable; nothing would turn it on after a
  crash).
- **Helper:** `axross-adb-display-<version>.jar`, a companion release asset (built reproducibly in
  its CI, its docs/ADB-DISPLAY.md), beside the program or downloaded on a click (or from the
  companion's APK); checked against the pinned SHA-256 before the push and on the phone, deletes
  itself as it starts. No install, no permission, no companion switch.
- **Limits:** a system restart sets the display up anew (on). Some phones keep the touch screen live
  while the panel is off. Keep the screen on as well, or the screen timeout locks the phone.

## Unlocking the phone from the computer

The live view's toolbar and the Device info tab have **Wake**, **Unlock…** and **Lock**:

- **Wake:** `input keyevent KEYCODE_WAKEUP`. **Lock:** `KEYCODE_SLEEP`; the power key only if the
  screen is still on after it (`dumpsys power`).
- **Unlock…** wakes the phone and reads its lock screen (`dumpsys window policy`, `dumpsys
  lock_settings`). No secret (swipe): `wm dismiss-keyguard` (a swipe up before Android 8). PIN or
  password: typed in a small dialog, sent with `input text` and Enter - plain ASCII only. Pattern:
  drawn on a 3×3 grid, sent as one gesture (`input motionevent`, Android 10+) where `uiautomator
  dump` places the pattern view - never a guessed place. Fingerprint and face can't be given.
- **Security:** this goes through `adb shell input`, not the companion (its switches don't apply).
  Whoever can use this program with the phone attached can type into its lock screen. The secret is
  held for one attempt only (moved out of the dialog, undo history removed, overwritten after), never
  logged, saved or shown; it does pass through the phone's shell as a command line for that moment.
  Never repeated by itself; after **two wrong tries** no more are offered for that phone (Android
  locks out or may wipe after repeated wrong tries). No "remember the PIN".

## Messages and contacts

Through the companion; every read runs page by page on a worker.

- **Loading:** up to 5,000 conversations, 10,000 contacts and 5,000 messages per conversation ("Load
  older messages" at the top); beyond that the tab says how many of how many. **Reload** (or
  **Connect now**) reads again, as does a permission granted with **Grant … over ADB** (each missing
  permission has a card; **Grant all**).
- **What shows:** every list says when it is loading or empty. MMS parts show as `[picture]` /
  `[attachment: name]`, times in UTC. Only what Android lets a non-default SMS app read: no drafts,
  queued or failed messages. Messages whose thread id names no conversation are listed on their own.
- **Why are messages missing?** (companion 0.3.0): a card with counts only (never texts or numbers) -
  what the phone has ("On the phone: 5100 SMS, 250 MMS in 120 conversations"), what is shown, and
  why the rest can't be read: restricted views for non-default SMS apps (since Android 6), Android
  14's filter by SIM and profile, a READ_SMS app-op set to "ignore", delivery reports, conversations
  with nothing in the store. With Google or Samsung Messages as SMS app it opens itself: **RCS
  likely**.
- **RCS chats** (`Show:` above the conversations), read-only:
  - **Chat copy (RCS, from notifications):** with the companion switch "Keep a copy of new chat
    messages for the computer" (off by default), it keeps what Google and Samsung Messages'
    notifications show - from then on, at most 5,000 messages and 30 days, encrypted on the phone,
    deleted when the switch goes off. Shown by title.
  - **Google Messages (root):** only on that click and its question, `bugle_db` and its log are
    copied with `su` into a private folder on the phone, pulled, read and deleted (phone and here,
    also when stopped; a cut cable's leftover goes at the next connect). RCS, SMS and MMS together,
    marked `[chat]`, `[SMS]`, `[MMS]`, in memory until the program ends. Only read, never written;
    attachments named only.
- **Contacts:** a name or number opens its conversation (numbers compared as Android does: `+49 151
  …` and `0151 …` are one) or starts a new message; a number from several accounts is listed once.
  A group reply goes as one SMS per member, never a group MMS (the question says how many).
- **Privacy mode** hides numbers, names and texts, with a strip "Privacy mode is on: names, numbers
  and texts are hidden" and **Show them** (Messages tab and the notification mirror). One switch for
  every phone, kept.
- **Sending:**
  - every send asks first, one question for every path;
  - written to disk before it goes, kept until the phone says how it went; once sent or delivered its
    text and numbers are dropped (see SECURITY.md);
  - a lost answer shows **?** and keeps the text until the phone is asked again; never sent twice
    (each send has its own `client_ref`);
  - "Not sent" only with proof (an error answer, nothing written, or the phone's send store showing it
    was never accepted - no clock involved); only then "Send again", which asks;
  - a process killed mid-send and two windows on one phone are tested.
- An error stays until the same request works or you hide it (×); a request while not connected is
  answered, never dropped.

## Files

Two panes: this computer and the phone - or **phone to phone** (0.2.0).

- **Copy and move:** buttons, F5 (copy) / F6 (move) to the other pane, Ctrl+C / Ctrl+X / Ctrl+V, or
  drag and drop between panes and onto folders (Ctrl copies, Shift moves; plain: inside a pane moves,
  across copies).
- **Drops from the desktop** ask where they go ("the phone: <folder>" or "this computer: <folder>"):
  winit 0.30 tells no drop position (X11, Windows, macOS); under Wayland it takes no drop at all (use
  the PC pane and "Copy to phone", or start with `WAYLAND_DISPLAY=` for X11). A drop on a tab that
  takes none is said. Dragging out to the desktop is not possible (no drag source in winit 0.30).
  Ctrl+V pastes only what was copied in the program (egui hands over no file clipboard).
- **Phone to phone:** the left pane's header picks this computer or any connected phone; then every
  way of copying works between two phones (F5/F6, buttons named after both phones, Ctrl+C/X/V, drag
  and drop, conflict rules, progress, cancel, errors per file).
  - Streamed: phone A's sync `RECV` feeds B's `SEND` through a 1 MiB buffer, nothing written here;
    only a broken stream to a still-present B is resent from a private spool file (removed at once).
  - Checked on both phones: B's size, and the SHA-256 of A's file and B's copy (`sha256sum`,
    toybox's, or read back) against the stream's, for jobs up to 512 MiB and always for a renamed name.
  - A move between phones is asked first, names both, and removes from A only what B has whole and
    verified. One phone shown twice (USB and Wi-Fi) can't copy to itself. Sync is off while the
    left pane shows a phone.
- **Moves are safe:** a move across the cable is asked first; each file is copied and verified (size,
  and SHA-256 on both sides up to 512 MiB); sources are removed only if the whole copy went without
  error. On the phone a move is a rename on one file system, else the same verified copy.
  - Nothing moves into itself and a root is never moved, by any name: paths are compared as resolved
    (links, `/sdcard` and `/storage/emulated/0`, mount views like `/mnt/user/0/emulated/0`) and by
    device and inode.
  - A source still being written (size or time changed) is kept and said; a link moves as the link;
    a stopped job says what it had done.
- **Names:** names that are one name on the target (the phone's shared storage, Windows and macOS
  ignore case) get a number ("readme (2)"), also within one job: `README` and `readme` never
  overwrite each other. A case-only rename works.
- **If a file exists:** skip, overwrite, rename (keep both: "a (2).txt"), or copy only if newer.
  "Overwrite" holds for the session only (each start is back at "skip"). A folder onto a folder of its
  name is merged file by file.
- **Right click:** open or preview, copy, cut, paste, rename, delete, new folder, properties (a
  folder's size counted in the background), copy the path, **Install on Android** for APKs (several:
  one app's base and splits; on the chosen phone). An APK on the phone is installed from its path,
  or via a copy in `/data/local/tmp`.
- **Lists:** a **".." row** at the top (Settings → File manager → "Show a .. row", on by default;
  never at a root, never selected, copied or deleted); **Hidden files** (dot names) off by default,
  kept; sortable columns (name, size, date, type), breadcrumb, back/forward/up, refresh. Folders of
  200,000 entries sort and filter within a frame.
- **Jump to a name** (0.2.1): typing a name's first letters selects it ("a", then "b" within a
  second: the first "ab…"; the same letter again: the next one; a pause starts anew). Case and
  normalisation fold (`Ä` is `ä`, a precomposed `é` is a decomposed one), accents count (`a` does not jump to `ä`). Only keys without Ctrl,
  ⌘ or Alt are letters, so AltGr on Windows (Ctrl+Alt) and Option on macOS don't jump; on Linux an
  AltGr character does. Screen readers hear the name (a polite live region).
- **Filter** with `*` and `?` (`*.jpg`, `IMG_2026??*`); plain text means "contains". **Ctrl+F** (⌘F)
  focuses it, **Esc** empties it.
- **Search subfolders** (the magnifier or Enter in the filter, 0.2.1), on a worker:
  - Phone: one `find` (toybox, Android 6+) with `-iname`, at most 16 folders deep and 1,000 results
    ("1000 results (limit reached)"), with `-H` so a linked folder like `/sdcard` is searched. Every
    name is matched again by the filter's matcher, so phone and computer find the same names (`ß` is
    "ss", `ﬁ` "fi", a soft hyphen is left out, `?` takes an accented letter). Every argument single-quoted: quotes, `$()`, newlines or a leading `-` stay a
    name. Android 5 and older: `ls -R` (a name with a newline is lost). A path too long for ADB's sync
    is left out and said.
  - Computer: the same limits, never following a symbolic link or junction, never a folder twice.
  - While it runs: a count and **Cancel** (Esc). Results replace the list with a **Folder** column;
    **Enter** opens a result's folder with it selected. Copy, move, delete, rename, properties,
    preview, drag and drop and **Install on Android** work on results; after a job the search runs
    again. **Back to the folder**, Esc or Backspace close them. The log has counts only.
- **Tab** in the path field completes a folder's name.
- **Jobs:** progress, cancel and a result each; errors listed per file while the others go on;
  deletes are jobs too; the 50 newest ended jobs are kept. A job of a phone that went away is kept to
  its end; a copy on this computer alone goes on through a connection hiccup.
- **Deletes:** on the phone asked first, naming the phone and checking it is the same phone; on this
  computer asked too (no trash).
- **Robust:** names with spaces, quotes, newlines or invalid UTF-8 round-trip (ADB's sync protocol,
  never `ls`); uploads land under a temporary name, renamed when complete; big trees go on four lanes
  with a connection each (~3.4 times faster than one at 2 ms per round trip); folders made in one
  command, renames batched, modification times kept both ways.
- **Sync** compares a computer folder with a phone folder by size and time, shows the plan (one way or
  both, newer wins), then copies. It never deletes.
- **Preview:** pictures (JPEG, PNG, BMP, known by their bytes), text (its start, cleaned) or hex; the
  last preview stays until the next is ready.
- **Keys:** arrows (Shift for a range), Home, End, Page Up/Down, Enter, Backspace, Alt+arrows,
  Ctrl+A, F2 rename, F7 new folder, Del/F8 delete, Ctrl+R refresh, Tab or Ctrl+Left/Right for the
  other side, Alt+Enter properties, Ctrl+Shift+C the path, Ctrl+I install, Ctrl+F the filter, Esc,
  letters to jump (F1 lists them all). The mouse's middle and side "back" buttons go back, its
  "forward" button forward, in the pane under the pointer (and in the "Install APK…" browser). The
  side with the keyboard has a ▶, "(keyboard)" and a frame.

## Apps

- **List** with versions, uids, system and disabled flags. **Details:** version and runtime
  permissions, each a switch (granted or revoked, then read back). dumpsys output with a section shown
  twice is refused (a version name could imitate dumpsys lines).
- **Actions:** disable/enable, force stop, APK export, back up (the APKs with a `meta.json`: version,
  SHA-256 of each APK), clear data and uninstall (asked, identity checked).
- **Install APK…:** drop an `.apk` on the window, or a browser of this computer's or the phone's
  folders; one from this computer is streamed to `cmd package install` (no copy left on the phone).
  The browser remembers its folder per side and, since 0.2.1, has the file manager's quick search:
  jump to a name, a wildcard filter (Ctrl+F, Esc), **Find APKs in subfolders** (`.apk`, `.apks`,
  `.xapk`; bundles found but not installed as such), a path field (Enter, Tab completes) and quick
  places (Downloads, home, the phone's Download, storage, `/data/local/tmp`, **Recent**: six folders
  per side, kept).
- **An app already installed (0.2.2):** before anything is sent, the APK's package, version and
  signer (manifest and signing block; on the phone read in place with `dd`) are compared with the
  installed app.
  - The same file: **Reinstall** or **Skip**.
  - Otherwise a question with both versions, whether the signer differs, and that uninstalling
    deletes the app's data: **Update in place** where it keeps the data (same signer, not older; with
    "replace" on, without a question), **Uninstall old, then install** (current user only; the
    installed APKs backed up here first, on by default), "allow older version" for a downgrade.
    Android's own refusal (`INSTALL_FAILED_UPDATE_INCOMPATIBLE`, `..._VERSION_DOWNGRADE`) asks the
    same.
  - Before an uninstall the new APK is checked (signature: unsigned, or v1-only for an app targeting
    API 30+ on Android 11+, refused; an IDE test build; targeting below API 23 on Android 14+; minimum
    Android version; ABIs) and copied to the phone, each copy checked; the backup is checked against
    the phone's SHA-256. Any failure: nothing is uninstalled. If the install after the uninstall
    fails, it says so and where the backup is.
  - A system app is never uninstalled, nor one another user or a work profile has. The confirm takes
    a click only 0.7 s after the question shows. Several installs: one question per app, or **Skip
    all**.
- **Several apps at once:** Ctrl-click (⌘), Shift-click, Ctrl+A ("3 apps selected"). **Uninstall N
  apps…** reads them, asks once naming the phone and every app (version, user or system, other users
  or work profile); data deleted for the current user only. System apps are left out unless "Also
  uninstall the system app(s)" is ticked; unreadable apps are left out and said. "First back up each
  app's APK(s)" is on (checked against the phone's SHA-256; a failed backup skips that app). The red
  confirm arms after 0.7 s and takes only a fresh press. One job with a row per app, **Stop after this
  app**, a summary. Only the current phone is touched. One app's **Uninstall…** is a batch of one.
- **Several APKs at once** (Install APK…, a drop, or Files → Install on Android): each APK's manifest
  says its app (on the phone read with `dd`, at most 16 APKs), so a base and its splits go in one
  session and different apps in separate ones; two versions of one app are refused ("pick one").
  Unreadable manifests are grouped by name only where one plain name has `split_*` / `config.*`
  ones, else alone. Each app checked as above, one job, Stop, a summary. **All phones** installs the
  same way on each phone.

## Backup

Three views (0.2.0).

- **Media:** photos and videos to a folder here, verified and incremental.
  - Sources: DCIM, Pictures/Screenshots, Movies, WhatsApp (`Android/media/com.whatsapp/…` and the
    older `WhatsApp/Media`), WhatsApp Business, Signal and Telegram, looked for on each connect ("not
    on this phone" where missing); any shared-storage folder can be added (`/sdcard/…` only).
    Folders resolved on the phone first: two names for one folder count once, a folder inside
    another goes with the outer one. Hidden files and folders are left out.
  - Layout: `<folder>/<model> <id>/<source>/<path on the phone>`, or `<source>/<year>/<year-month>/<name>`
    by the file's date (UTC).
  - A manifest per phone (`.buddy-backup/manifest.jsonl`, 0600) keeps path, size, time and SHA-256: a
    later run copies only new, changed (beside the old copy: `IMG_1 (2).jpg`) or missing files.
    Nothing here is deleted or overwritten; a file deleted on the phone stays. A file already in a
    copy's place is hashed: the same is taken, another one stays and the phone's goes beside it.
  - Verified: every copy is read back and its SHA-256 compared with the phone's `sha256sum` before it
    enters the manifest; a mismatch is removed and copied next run. Part files (`.buddy-part-…`),
    put in place only while the name is free.
  - **What would be copied** plans without copying; **Back up now** shows progress, speed, time left
    and **Cancel**. An interrupted run resumes (**Resume the backup**). **Run when this phone
    connects** (off by default): once per connect.
  - The phone is only read (sync, `sha256sum`, `readlink -f`, `stat`).
- **Messages & contacts:** an export through the companion into
  `<folder>/<model> <id>/export-<date>-<time>/` (0700, files 0600): `sms-backup.xml` ("SMS Backup &
  Restore" format, MMS with parts and data), `messages.csv`, `messages.html` (by conversation, no
  script), `contacts.vcf` (vCard 3.0 or 4.0), `contacts.csv`, `attachments/`, `README.txt`. The XML
  and vCards are read back and counted before it is done. What is not in it is listed (with companion
  0.3.0's counts: SMS/MMS only the default SMS app gets, other SIMs' messages on Android 14+,
  RCS-only conversations).
  - **Restore SMS:** an "SMS Backup & Restore" XML is read, counted and, after your yes, given to the
    companion. Android lets only the default SMS app write: the phone asks, the companion becomes the
    default with that yes, adds only SMS not on the phone yet, and the tab says to make your messaging
    app the default again. MMS are not restored; the SIM is left to the phone.
  - **Contacts into the phone:** a .vcf goes to `Download/axross-share` and opens in the Contacts app
    (you confirm the import there); removed on a click, or when over an hour old at the next import or
    connect.
- **Call log** (read only): date, kind (incoming, outgoing, missed, rejected, blocked, voicemail,
  answered elsewhere; video), number, name, duration, SIM. Filters by kind and SIM, a search, privacy
  masking, **Export CSV** (as filtered, 0600). Read through the companion's `calls.list` (0.3.0; needs
  READ_CALL_LOG - **Grant READ_CALL_LOG**), else `content query --uri content://call_log/calls` (the
  shell may from Android 12). A phone account's id (often the ICCID) is never shown or kept.

## Health

Read through ADB as the shell user, no root, only while the tab shows (one command per tick, every
2-5 s). What a phone keeps to root is said as not readable, never guessed; hover shows each value's
source.

- **Battery:** level, charger and state, temperature, voltage, current now and average, charge
  counter; health (full-charge vs design capacity) and cycle count where readable.
- **Battery history:** a sample every 10 s to 5 min, in memory (three days at most), charted; saved per
  phone only with "Save on this PC" (a 0600 file named by a hash, deleted when unticked).
- **Storage:** volumes, Android's breakdown and per-app sizes (`dumpsys diskstats`, Android 8+), the
  largest folders and files (a cancellable `du`/`find` scan), "Open in Files". Freeing caches is
  asked: every app's (`pm trim-caches`) or one app's on Android 14+ (`pm clear --cache-only`, only
  where `pm help` lists it - an older `pm clear` would clear all data).
- **CPU, memory, processes:** load per core, frequencies, temperatures, memory, processes by CPU or
  memory, Force stop (asked), Kill background processes.
- **Signal:** each SIM's technology, dBm and bars with a history (the Modem tab goes further).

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

## Device info, Logcat, Network, Certificates, Shell

- **Device info:** model, Android version, patch level, fingerprint, boot state, battery, storage,
  memory, display, uptime; **Root?** (whether `su` gives root); the companion in one line with a link
  to its tab; **Wake, Unlock…, Lock**; a screenshot to save; restart into system, bootloader,
  recovery, fastbootd or sideload (asked).
- **Logcat:** follows the log in its binary format (a message cannot fake entries), keeps 200,000
  lines, filters by level, tag, text or a regular expression in linear time (no pattern can freeze the
  window).
- **Network:** the phone's sockets (`/proc/net` over ADB) with their apps, the active network, VPN and
  Private DNS. Addresses shown as they are: no lookups from this computer. The DNS observer (the
  queries themselves) is a separate app, designed in
  [`android/dns-observer/SPEC.md`](../android/dns-observer/SPEC.md), not built yet.
- **Certificates:** the system CA store, and with root the user store (subject, issuer, validity,
  key, SHA-256). Adding a user CA: copied to Download, Settings opened, you install it there (Android
  11+ allows only that); removing: Trusted credentials opened. With root, a CA into the system store
  until the next restart, behind the typed serial, strong warnings and the identity check.
- **Shell:** commands with stdout and stderr apart, the exit status, cancel and history.

## Companion tab

Everything about the companion on this phone (Device info has a one-line summary). Every read and
action runs on a worker.

- **Status:** installed or not; its version against the needed one; the build (a pinned release, or
  an unknown build used only once you accept it for this phone, until the program ends); protocol
  revision and capabilities from its `hello`; connected, or why not - never a bare "no companion";
  the last error.
- **Install, update, reinstall** from the bundled APK or the pinned GitHub download (SHA-256 checked
  first); **Uninstall…** asked, identity checked.
- **Switches** (screen, remote control, clipboard both ways, sharing files, notification mirror, keep
  the screen on), live from the view's session or the last test, each with **Open the switch on the
  phone**; nothing is switched from the computer.
- **Android permissions** (READ_SMS, SEND_SMS, RECEIVE_SMS, READ_CONTACTS, READ_PHONE_STATE,
  POST_NOTIFICATIONS) as `dumpsys package` reads them, with **Grant over ADB** (on that click) and,
  on Android 13+, the "Allow restricted settings" hint (an install from this tab is not restricted).
- **Services:** accessibility service (for remote control), notification listener,
  battery-optimisation exemption, default SMS app - each with **Open the settings page on the phone**
  (Accessibility; Notification access from 4.3; Battery optimisation from 6.0; Default apps from 7.0,
  Wireless & networks on 4.4-6.0).
- **Diagnostics:** **Test the connection** (start with a new token, handshake, `hello`, close), the
  open sessions, **Copy diagnostics** (versions, revision, capabilities, switches, permissions,
  services - no serial, number, name or other app).

## Quick switches

The **Tools** tab: the switches you change most while testing or demoing, each with the phone's value,
changed with a click. [SECURITY](../SECURITY.md#quick-switches).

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

- Every change is **read back**: a switch the phone does not let the shell change shows "not allowed
  from ADB on this phone" and keeps the phone's value. One this Android or connection can't change is
  greyed with why; radios then get **Open on the phone**.
- **Restore what buddy changed** puts back every switch as it was before buddy's first change. The
  originals are in `switch-journal.json` beside the settings (0600), per phone by android_id (never
  the serial), so a restore works after a restart or crash; restored switches are forgotten. A change
  made on the phone in between is overwritten (the button's tip lists what it touches).

## Bug report

The **Tools** tab: **🐞 Make a bug report** runs `bugreportz -p` (what `adb bugreport` runs, Android 7+)
and saves a ZIP here. [SECURITY](../SECURITY.md#bug-reports).

- **Progress:** the phone's gathering (one to several minutes), then the copy. **Cancel** ends it at
  once and removes a partial file; Android may still finish in the background - with "delete the
  phone's copy" on, buddy deletes a finished one it knows of.
- **Where:** the chosen folder (the Files tab's by default, kept) as
  `bugreport-<phone>-<date and time>.zip` (the hashed serial; a new name rather than over a file),
  0600 on Linux and macOS, renamed into place only when whole and checked (a ZIP, the phone's size).
- **Size:** estimated from the phone's earlier reports, else the usual 10-40 MB.
- **The phone's copy** is deleted once the ZIP is here (on by default).
- **Privacy:** a bug report holds personal data (system and app logs, account names, recent locations,
  Wi-Fi networks, Bluetooth devices, installed apps). buddy never uploads it and never logs its
  content; share it only with people you trust.

## The Modem tab

What the phone's radio does, and - with root, on Pixels whose modem takes it - AT to the modem.
[SECURITY: the modem's hard limits](../SECURITY.md#the-modems-hard-limits).

- **Without root** (any phone): SIMs, operator (name, MCC-MNC), network type (2G to 5G, NSA said),
  roaming, SIM state, registration, signal (RSRP, RSRQ, SINR, RSSI, NR SS values) with a history graph,
  serving and neighbour cells where Android lists them. From `dumpsys telephony.registry`, the `gsm.*`
  properties and the companion's `telephony.info` (protocol 2 revision 5; READ_PHONE_STATE only: no
  identifier, no cell identities). Read every 2 s while the tab shows, never otherwise.
- **The AT terminal needs root** (Magisk, for example - see [Boot and root](#boot-and-root) - or a
  userdebug build whose adbd runs as root). Without it Connect stays off. With root, buddy relays the
  phone's own shell (`su -c`, mksh and toybox `cat`) to `/dev/umts_router` for one session: nothing
  installed; refused when another program has the node open. Never `/dev/umts_ipc*` (the RIL),
  `/dev/umts_dm0` (diagnostics) or `/dev/oem_ipc*`. **Serial modems (this computer)** talks to a
  serial modem here.
- **The model decides:** `ro.product.device`, `ro.product.model`, `ro.soc.model`,
  `ro.board.platform` and `gsm.version.baseband` (`g5123b-...` Exynos 5123, `g5300q-...` Exynos
  5300, `g7250-...` the Snapdragon 765G's modem). The baseband wins where it and the table differ
  (the tab says so). **Model and modem** shows model, SoC, modem, baseband, the AT transport and why.
  - **Pixel 6 - 8 (Tensor G1 - G3):** Samsung Exynos (Shannon); text AT on `/dev/umts_router`
    (IPC_RAW on BT_DUN), confirmed by the GS101 and Zuma device trees and the GS201 configuration.
    Supported, as root.
  - **Pixel 9 / 9a (Tensor G4):** Exynos 5400 (9a: 5300), same driver family, no G4 firmware
    analysed: "unverified", only with "try anyway".
  - **Pixel 10 (Tensor G5):** MediaTek modem, not researched: not supported.
  - **Pixel 1 - 5a (Qualcomm):** QMI, no text AT node on the phone; a rooted phone in a USB modem
    configuration may show a serial modem on this computer.
  - **Pixel Tablet:** no cellular modem.

Android 10 to 17 (API 29 - 37). The table (`crates/buddy-modem/src/pixel.rs` has the same; a test keeps
them equal):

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

The model knowledge comes from the author's Pixel modem research (pixel-at-tool's support matrix and
transport analysis, its firmware audit of the g5123b and g5300q builds, and lexipwn NG's device check -
a fork of Luxferre's Lexipwn).

- **The gate** (on the window's side and again on the worker right before the write):
  - read-only commands run; sensitive ones (IMEI, IMSI, ICCID reads) with the answer hidden until
    **Reveal**;
  - active, dangerous and unknown commands ask: the serial typed, the identity read when the question
    opens and checked again before the command goes; each journaled (command masked, how it ended,
    never the answer);
  - destructive commands and every USSD code always ask, in Research Mode too; a destructive command
    is never part of a batch;
  - **never sent, in any mode:** commands that write an IMEI, MEID, serial number or MAC address; raw
    NV writes (`AT+GOOGSETNV` in every form); the modem's factory mode (`AT+GOOGSETFTM`'s set form).
    Writing devinfo and switching boot modes are not offered; reading devinfo and exporting the
    report (TXT, JSON) is.
- **Research Mode:** a switch of this session (never saved, off at every start and for a returning
  phone) with a red banner: unmasks and skips the question for active, dangerous and unknown commands.
  Destructive commands and USSD still ask; the never-sent list stays.
- **Privacy mode** masks IMEI, IMSI, ICCID, phone numbers and cell ids (and area codes) on screen, in
  copies and masked exports - Reveal and Research Mode do not lift it. Logs never hold them.
- **Also:** the research catalog of 1,269 commands (search, categories, risk and evidence levels,
  details, profiles), SMS PDUs (encode, decode, send in PDU mode - asked) and USSD.

## Fastboot

Phones in bootloader mode appear in the list, through the platform's `fastboot` (taken from an
absolute path only, never the current folder).

- Restart, active slot, flash (image checked: not a ZIP, a valid sparse header, not larger than the
  partition, boot/vbmeta headers), boot an image once, erase, format. Unlock and lock open their
  wizards ([Boot and root](#boot-and-root)); a lock without the relock check is refused.
- Every change is asked. Erase, format, lock/unlock, flashing outside the safe list, both slots, or an
  image with warnings need the phone's **serial typed**. Right before the run the phone is read again
  (same product, serial, lock state, slot, the only phone with its serial, same USB port, image file
  unchanged); otherwise nothing runs.
- Each change is journaled (its last line says how it ended, with a random token); earlier changes are
  listed at start-up, one that never ended is flagged. Closing the window during a write asks first
  ("Keep waiting" is the default); a flash left running keeps its journal.

## Boot and root

> **Warning.** These wizards change how the phone starts. Unlocking and locking the bootloader
> **erase everything on the phone**. A wrong image, an image of another build, or a write cut in the
> middle can leave the phone **unable to start**. Locking a bootloader over software that is not the
> maker's verified build **can brick the phone for good**. Root lowers the phone's security: an app
> with root can read everything. Banking and payment apps may refuse to run on an unlocked phone.

The **Boot and root** tab lists the wizards. A wizard belongs to one phone and follows it into fastboot
mode and sideload. Every step that writes or erases asks first, through the program's gates: gate B
over ADB (the phone read again right before), the fastboot question (product, serial, lock state,
slot, USB port, image file unchanged) with the **serial typed** for anything that erases or weakens
the phone, and for a plan (factory image, GSI) one typed question listing every step. Nothing runs on
the window's thread. Pins and hard limits: [SECURITY: boot and root](../SECURITY.md#boot-and-root).

| Wizard | What it does | Guards |
|---|---|---|
| **Unlock the bootloader** | reads "OEM unlocking" (`sys.oem_unlock_allowed`), offers a backup first, restarts into the bootloader, asks `fastboot flashing get_unlock_ability`, runs `fastboot flashing unlock`; you confirm on the phone (volume keys, power); then the **orange** boot warning at every start | typed serial; stops at `get_unlock_ability: 0` - nothing gets around that |
| **Relock the bootloader (stock check)** | locks only over the maker's unchanged, verified software | see below; the phone asks again and erases everything |
| **Root with Magisk (Pixel first)**, **Root again after an update** | takes `init_boot.img` (Pixel 7+) or `boot.img` from the factory image of exactly the running build, installs Magisk, has it patch the image, flashes the patch | see below |
| **TWRP (start once)** | looks the code name up in TWRP's official device list (every Pixel from the 6 on has none) and starts TWRP with `fastboot boot`, never flashed | SHA-256 from twrp.me required; the `.asc` signature is **not** checked here (`gpg --verify` it yourself) |
| **Install an OTA package (sideload)** | checks the package (SHA-256 if given; `pre-device` against the phone), restarts into sideload, sends it with adb's host protocol (old protocol as fallback), progress and Stop | the phone checks the signature; an unplug or Stop installs nothing |
| **Flash a factory image** | Google's flash-all step by step: reads the ZIP (bootloader, radio, `image-*.zip`, `android-info.txt`), flashes bootloader and radio with restarts, then `fastboot update` (dynamic partitions through fastbootd) | refuses another product, an unmet `require`, parts that disagree, a locked bootloader, a bootloader going back (anti-rollback). **The wipe is off** unless chosen. Stop only between steps; a plan journal and **Resume** |
| **GSI and Dynamic System Updates** | a GSI beside the installed system via Android's DSU installer (nothing wiped; a restart without it goes back), or flashed to system in fastbootd on an unlocked bootloader | vbmeta with verity/verification off and the wipe only when ticked |
| **Root extras** (rooted phones) | Magisk modules listed, on/off, removed at next restart; an app's full backup (APKs and `/data/data/<package>` via `su`, app stopped, kept in a folder only you can read) and restore | asked; restore behind the typed serial, only that app's backup (`meta.json`), only archive members inside the app's folder, extracted aside, swapped in last; system apps refused |

- **Relock check:** a `user` build with `release-keys`, `ro.debuggable` 0, dm-verity enforcing (a
  vbmeta flashed with `--disable-verity`/`--disable-verification` shows), a vbmeta digest reported,
  no trace of Magisk, KernelSU or APatch (apps, `su` binaries, properties, mounts), "OEM unlocking"
  still on. The **factory image** of the running build is needed: its device, build and **vbmeta
  digest** are compared with the phone's (`ro.boot.vbmeta.digest`, as `avbtool
  calculate_vbmeta_digest` computes it), and in fastbootd the current slot's boot images (boot,
  init_boot, vendor_boot, vendor_kernel_boot, dtbo, recovery) are fetched and compared - an
  unreadable one refuses the lock. A change in the Fastboot pane after the check makes it stale. An
  expert override exists only behind the typed phrase "I accept the brick risk".
- **Magisk:** the exact build (`ro.build.fingerprint`, `ro.build.id`) must match the factory image
  (another device or build refused; Google's SHA-256 checked when given; an OTA's `payload.bin` is not
  taken apart). The Magisk app (GitHub release on a click, or your file) is installed only when its
  **SHA-256 is the pinned one** and it is **signed with Magisk's pinned certificate** (v2/v3 verified).
  The image is copied to Download, Magisk opens ("Install → Select and Patch a File"), and the patched
  image is taken only if made after the copy by the Magisk app (the media store names its maker) and
  only if it is a Magisk patch of exactly that image (same header and kernel, another ramdisk; on a
  legacy system-as-root phone with an uncompressed kernel, Magisk's `skip_initramfs` patch too);
  maker, time and SHA-256 are shown. Flashed to the active slot (or both) behind the fastboot question.
  - Limits: Android 9 and older can't name a Download file's maker (check the file name against
    Magisk's output); an init_boot image has no kernel, so there the header is compared and the owner
    check (Android 13+) binds it to Magisk; a legacy system-as-root phone with a compressed kernel
    (Pixel 3/3a) is refused.
  - After an OTA: Magisk's own "Install to Inactive Slot" before restarting, or the same steps with the
    new build's image. KernelSU and APatch: follow their own guides.
- **Never built, on purpose:** FRP bypass, carrier-unlock work-arounds, anything that gets around
  `get_unlock_ability` 0, EDL or emergency flashing, IMEI/serial/NV writes, modem FTM switching.
- **Tested against fakes:** every wizard runs against fake phones, a fake fastboot and fake factory
  images. A real phone is needed to be sure of its own confirmation screens, restart timing,
  `fastboot fetch` (allowed by few production bootloaders) and DSU on a given release.

## Keys and settings

- **Navigation:** the **phone switcher** atop the sidebar (name, connection, battery; **Ctrl+P** or a
  click picks another, **Alt+1…9** jumps to one). Pages in sections: *Phone* (Screen, Messages,
  Files, Apps, Backup), *Inspect* (Device info, Health, Network, Certificates, Logcat), *Tools*
  (Shell, Modem/AT, Companion, Quick tools), *Boot and root*; plus **All phones** and **Settings**
  (**Ctrl+,**).
- **Ctrl+K** is "go to, or do": a page, a phone or an action. **Ctrl+1…9** open Screen, Messages,
  Files, Apps, Device info, Network, Certificates, Logcat and Shell. **F1** (or **Keyboard** in the
  `…` menu) lists every key.
- The window opens where you left off: the last phone at its page (kept as a hash of its serial);
  with several phones and none of them the last one, on All phones.
- **Quit:** the `…` menu → Quit, or exactly Ctrl+Q (⌘Q on macOS) - not Ctrl+Shift+Q or Ctrl+Alt+Q
  (how "@" is typed on a German keyboard under Windows). While a change runs that quitting would cut
  (a fastboot change, the system CA overlay, an app's data restored, an installed app being replaced)
  it asks first, as the close button does. On macOS the program has no app menu of its own (winit's
  took ⌘Q without asking): no About, Services, Hide (⌘H), Hide Others (⌥⌘H), Show All or Quit items;
  the Dock's Quit and logging out still end it without the question.
- **Settings** (the trust switch, privacy mode, previews, the conflict rule, the PC folder, hidden
  files, the ".." row, the window's size, the appearance) are kept between runs in the user's config
  folder.

## Themes and designs

One rule (0.2.0): **amber is you, blue is the phone**. The accent marks what you do and choose (the main
button, the current page, the picked row, your messages, the focus ring); the cool colour marks what a
phone reports (readings, live state, unread counts, progress). Everything else is graphite (dark) or
cool paper (light) in three steps with hairlines, no shadows; status colours (ok, warn, bad) only for
status, always with a word and a glyph. Faces: **Host Grotesk** for reading, **Atkinson Hyperlegible
Mono** for measurements (both SIL OFL 1.1, bundled; Greek and Cyrillic fall back to egui's
Ubuntu-Light).

- **Settings → Appearance** (a preview each) changes the look at once: **Follow system** (Graphite or
  Daylight, switched live), **Graphite**, **Daylight**, **High contrast** (every text at least 7:1,
  WCAG AAA), and 0.1's themes in the new system: **Dark**, **Light**, **Neon Dusk** (violet night,
  pink and cyan), **Slate** (calm grey-blue), **Paper** (warm light) - each with its own "you" and
  "phone" colours.
- Also: **scale** (90–150 %), **density** (comfortable or compact), **corner rounding** (0–12 pt),
  **Reduce motion** (follows the system until set here). **Ctrl+plus** / **Ctrl+minus** scale,
  **Ctrl+0** back to 100 %, **Reset appearance** (Settings and the `…` menu). An unknown value falls
  back to the default and says so; a page too big at a large scale scrolls.
- Warning colours (destructive fastboot changes, root, the system CA, "same serial twice") are a clear
  red in every theme; every read pair reaches WCAG AA (4.5:1 text, 3:1 field edges and focus ring;
  7:1 in High contrast), tested for each built-in theme.

### Custom themes

In `themes.toml` next to the settings file (Linux `~/.config/axross-android-buddy/themes.toml`, macOS
`~/Library/Application Support/axross-android-buddy/themes.toml`, Windows
`%APPDATA%\axross-android-buddy\themes.toml`), read at start and by **Reload custom themes**:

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

Colours not given are the base theme's. Tokens:

| Group | Tokens |
|---|---|
| frame and grounds | `chrome`, `bg`, `raised`, `raised_2`, `sunken`; hairlines `rule`, `rule_strong` |
| text | `ink`, `ink_2`, `muted` |
| you | `accent`, `accent_hover`, `accent_ink` (text on the accent), `accent_strong` (the accent as text or a ring), `accent_soft` (the picked row, your messages) |
| the phone | `cool`, `cool_soft` |
| status | `ok`, `ok_soft`, `warn`, `warn_soft`, `bad`, `bad_soft`; the gate's button `bad_fill`, `bad_ink`; `focus` |
| other | avatars `avatar_0` … `avatar_7`, `avatar_ink`; the pairing QR `qr_paper`, `qr_ink`; `scrim` (behind dialogs) |

- **A themes.toml of 0.1 still loads**; old names map to new ones, named in a notice (a new name beside
  an old one wins): `window`, `faint`, `widget`, `widget_active`, `bubble_in` → `raised`; `extreme`,
  `code`, `shell_bg` → `sunken`; `widget_hover` → `raised_2`; `text`, `text_strong`, `danger_text`,
  `bubble_text`, `row_file`, `shell_text`, `shell_cmd`, `notice_text`, `alert_text` → `ink`;
  `text_weak`, `log_verbose` → `muted`; `widget_stroke`, `view_frame` → `rule_strong`; `accent_text` →
  `accent_ink`; `hyperlink`, `info`, `row_dir`, `log_debug` → `cool`; `error`, `danger`, `shell_err`,
  `log_error` → `bad`; `danger_bg`, `alert_bg` → `bad_soft`; `notice_bg` → `cool_soft`; `bubble_out` →
  `accent_soft`; `log_info` → `ok`; `log_warn` → `warn`; `overlay_bg` → `scrim`; `overlay_text` →
  `accent`. `row_stripe` is read and not used.
- **Checked:** every problem is named in a notice; one bad value never stops the rest. Not `#rrggbb`
  or an unknown name: left out (the base's used). Unreadable text on its background: the theme is left
  out. A danger colour, gate banner or gate button that is not a clear readable red: the base's. An
  unreadable primary button label: the base's. Pairs below WCAG AA are named. At most 32 themes, 256
  KiB.

## The rule: the window never hangs

All ADB, file and network work runs on worker threads with deadlines and a cancel; the GUI thread only
draws and reads state. Enforced three ways:

- `scripts/check_gui_thread.py` in CI;
- a debug-build guard that panics when a frame reaches a blocking call;
- time-budget tests against a hostile fake ADB server that never answers, trickles a byte at a time,
  or floods the log.

See [SPEC section 9](SPEC.md#9-freeze-safety-a-strict-project-rule).

## Privacy and security

The details are in [SECURITY.md](../SECURITY.md); in short:

- **The phone's user decides:** every companion feature has its own switch on the phone, off until
  turned on; the program never switches one.
- **Never kept or logged:** message, notification and clipboard texts, contact names, phone numbers,
  typed text, codes and passwords; serials and addresses are hashed in the log.
- **Network:** none, except the update check (after your yes) and downloads on your click (companion,
  helpers, OpenH264, Magisk) - each pinned by SHA-256 or a signature.
- **Gates:** anything that loses data or changes the phone asks first, re-reads the phone's identity
  right before, and for the dangerous ones wants the serial typed.
- **Your explicit choice:** Control over ADB… (shown in red), the fast mode and its views run outside
  the companion's switches, and the view says so.

## Troubleshooting

### The phone keeps disconnecting

1. **Try another USB cable or port first.** A worn cable or weak port is the usual cause: adb loses
   the phone for a moment while the kernel log (`dmesg`) can stay silent. A USB 2 port often helps;
   avoid hubs and front-panel ports.
2. **Two adb versions.** Android Studio, scrcpy or a distribution package may bring another adb; each
   stops the other's server ("adb server version (41) doesn't match this client (39); killing...").
   The connection log then says *the ADB server was restarted*. Use one adb: `which -a adb`,
   `adb version`.
3. **Programs that open the phone's USB connection:** MTP/gvfs (the file manager mounting the phone),
   KDE Connect, ModemManager (probes USB serial devices; a udev rule `ENV{ID_MM_DEVICE_IGNORE}="1"`
   for the phone, or stop it), fwupd.
4. **USB power saving (autosuspend)** can drop an idle phone:
   `cat /sys/module/usbcore/parameters/autosuspend` (-1 is off), or the phone's `power/control` set to
   `on`.

What to look at while it happens:

- **Connection log…** (the `…` menu): why each phone was lost (removed from the server's list, offline,
  another transport, the server restarted or another version of it), with the time; the phone's row
  shows its last ones.
- `adb track-devices -l` (the server's list, live), `which -a adb`, `adb version`, the adb server's log
  `/tmp/adb.$UID.log` (Linux), and `journalctl -f` (or `dmesg -w`) for the kernel's view.

### How to send a log

Turn on **Debug log** (the `…` menu) or start with `--debug`, let the problem happen, then **Open the
log folder** (the `…` menu) and attach `buddy.log` (and `buddy.log.1` if it rolled over). The log holds
no message, notification or clipboard text, contact names, phone numbers or typed text; serials are
hashed and file paths left out ([SECURITY: the log](../SECURITY.md#the-log)) - read it before you send
it all the same.

| | |
|---|---|
| Linux | `$XDG_STATE_HOME/axross-android-buddy/buddy.log` |
| macOS | `~/Library/Logs/axross-android-buddy/buddy.log` |
| Windows | `%LOCALAPPDATA%\axross-android-buddy\logs\buddy.log` |

Five files of at most 5 MB, mode 0600. Levels: error, warn, info (default), debug, trace -
`--log-level LEVEL`, `BUDDY_LOG=LEVEL`, `--debug`; `--log-stderr` also to standard error;
`--log-paths` adds file paths at trace level.

## Building

```sh
cargo build --release          # target/release/axross-android-buddy
cargo test --workspace         # the fake ADB server; no phone needed
python3 scripts/check_gui_thread.py
```

### The README's pictures

`docs/screenshots/*.png` are made by the program's real window, never by hand and never from a real
phone:

```sh
cargo run --example screenshots              # writes docs/screenshots/*.png
cargo run --example screenshots -- <folder>  # or somewhere else
```

- [`examples/screenshots.rs`](../examples/screenshots.rs) runs the window (egui_kittest on wgpu,
  1400×900) against the fake ADB server with a demo phone whose data is all invented (photos, folders,
  apps, SMS, contacts, sockets with documentation addresses, CAs, log, the streamed home screen).
- The PC side is a demo folder made for the run (`~/Pictures` in the pictures); settings and state go
  to the run's own folders.
- The program's fonts, then the system's fallbacks; a character no font can draw stops the run.
- Needs a GPU adapter (on Linux without one, Mesa's lavapipe). Look at every picture before
  committing it.

### The workspace

| crate | what |
|---|---|
| `crates/buddy-adb` | The adb server's host protocol: devices, transports by id, shell v2, exec, sync, `localabstract:` streams. Deadlines and cancel on every call. |
| `crates/buddy-device` | Typed operations on one device: files, packages, logcat, info, identity. Commands are built from quoted argv. |
| `crates/buddy-companion` | The companion's protocol 2 client (revisions 3 and 4): the mutual HMAC handshake, sessions whose reader never waits, the APK pin, screen, input, the field token, the clipboard, the notification mirror. |
| `crates/buddy-messages` | The outbox and the send rules: written before a send, leased per send, "?" for uncertain sends, "not sent" only on proof. |
| `crates/buddy-modem` | The modem: Pixel model detection (SoC, modem, baseband, the AT transport per model), the AT channel (a Pixel's `/dev/umts_router` through a shell relay as root; serial ports), one command at a time with its final codes, the embedded research catalog with the risk gate (identity writers never sent), masking, response parsers, `dumpsys telephony.registry`, SMS PDUs, USSD, a read-only devinfo report. |
| `crates/buddy-cert` | A minimal, fuzzed DER/X.509 reader for display, PEM, Android's CA file names; the phone's CA stores. |
| `crates/buddy-fastboot` | The platform's fastboot: argv only, a process group, journaled changes, image checks, the typed-serial rule, identity checks; a fake fastboot for the tests. |
| `crates/buddy-media` | The stream's pictures in the texture's layout: JPEG (zune-jpeg), H.264 through Cisco's OpenH264 loaded at run time (pinned), YUV, raw `screencap`, a bzip2 decompressor for Cisco's downloads, the MJPEG AVI writer. |
| `crates/buddy-rt` | The job runtime on std threads: hierarchical cancel, deadlines, the scheduler (classes, per-phone limits, an Interactive reserve) and its worker pool. |
| `crates/buddy-fake` | A fake adb server with fake phones and a fake companion, threaded, with hostile modes, for the tests. |
| `axross-android-buddy` | The program: egui shell, Hub, workers, panes. |

On crates.io the crates are `axross-buddy-<x>` (`crates/buddy-adb` is `axross-buddy-adb`), each still
`buddy_<x>` in Rust; `buddy-fake` is the tests' only and is not published
([RELEASING](RELEASING.md#cratesio)).

## Documentation

- [SECURITY](../SECURITY.md): what goes where - messenger apps, the clipboard, notifications, protected
  screens, the log, network access, the modem's hard limits, boot and root.
- [SPEC](SPEC.md): the architecture, the ADB layer, the companion protocol extension, the security
  model, freeze safety and the phase plan.
- [RELEASING](RELEASING.md): how a release is made and checked. [CHANGELOG](../CHANGELOG.md).

## Licence

Apache-2.0, see [LICENSE](../LICENSE). Third-party crates and their licences are listed per platform -
[Linux](../THIRD_PARTY_LICENSES.md), [Windows](../THIRD_PARTY_LICENSES-windows.md),
[macOS](../THIRD_PARTY_LICENSES-macos.md) (the same crates for Apple silicon and Intel) - made from
`Cargo.lock` by `scripts/third_party_licenses.py`, checked in CI.
