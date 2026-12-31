# axross-android-buddy - the full README

The short one, with pictures and a quickstart: [README](../README.md). This page is the overview: the
most important points per area, each with a link to its topic file in `docs/`.

Full control of Android phones from the desktop, in Rust (egui): files, apps, Logcat, a shell and
device info over ADB; with the axross companion app also the screen, remote control, the
clipboard, messages and more. It takes over the Android part of
[axross](https://github.com/c0decave/axross), written fresh, and goes further.

> **Status: 0.5.0**
> ([the release](https://github.com/c0decave/axross-android-buddy/releases/tag/v0.5.0),
> [CHANGELOG](../CHANGELOG.md), [RELEASING](RELEASING.md)). Everything below works with the fakes of
> the tests; the network mode, the encrypted connection and Fetch APK have not been tried on a real
> phone or account yet. 0.5.0 needs the
> companion 0.4.1 (released; its APK and the three ADB helpers are pinned from its signed
> `SHA256SUMS`). Still to come: the DNS observer app and the rest of the
> [phase plan](SPEC.md#7-phase-plan).

## Contents

| Area | Sections | Details |
|---|---|---|
| Getting started | [Install](#install) · [Updates](#updates) · [The companion app](#the-companion-app) | [INSTALL](INSTALL.md), [COMPANION](COMPANION.md) |
| The phones | [Several phones](#several-phones) · [Wireless](#wireless) | [PHONES](PHONES.md) |
| Screen and control | [Screen](#screen) · [Messenger apps](#messenger-apps) · [Phone audio](#phone-audio) · [Phone screen off while mirroring](#phone-screen-off-while-mirroring) · [Unlocking the phone](#unlocking-the-phone-from-the-computer) | [SCREEN](SCREEN.md), [MESSENGERS](MESSENGERS.md) |
| Data | [Messages and contacts](#messages-and-contacts) · [Files](#files) · [Apps](#apps) · [Backup](#backup) | [MESSAGES](MESSAGES.md), [FILES](FILES.md), [APPS](APPS.md) |
| Inspect and tools | [Health](#health) · [Device info, Logcat, Network, Certificates, Shell](#device-info-logcat-network-certificates-shell) · [Companion tab](#companion-tab) · [Quick switches](#quick-switches) · [Bug report](#bug-report) · [The Modem tab](#the-modem-tab) | [TOOLS](TOOLS.md), [MODEM](MODEM.md) |
| Boot | [Fastboot](#fastboot) · [Boot and root](#boot-and-root) | [BOOT-AND-ROOT](BOOT-AND-ROOT.md) |
| The window | [Keys and settings](#keys-and-settings) · [Themes and designs](#themes-and-designs) · [The window never hangs](#the-rule-the-window-never-hangs) | [KEYS](KEYS.md), [SETTINGS](SETTINGS.md) |
| Help | [Privacy and security](#privacy-and-security) · [Troubleshooting](#troubleshooting) | [SECURITY](../SECURITY.md), [TROUBLESHOOTING](TROUBLESHOOTING.md) |
| Development | [Building](#building) · [The README's pictures](#the-readmes-pictures) · [The workspace](#the-workspace) · [Documentation](#documentation) · [Licence](#licence) | [BUILDING](BUILDING.md) |

## Install

| System | How |
|---|---|
| **Linux x86_64** (glibc 2.34+: RHEL/AlmaLinux 9, Ubuntu 22.04, Debian 12 and newer) | Unpack `axross-android-buddy-X.Y.Z-linux-x86_64.tar.gz`, start `axross-android-buddy`. |
| **macOS 11+** (Apple silicon and Intel) | Open the DMG, drag `axross-android-buddy.app` to Applications. |
| **Windows 10/11 x64** | Unpack the zip, start `axross-android-buddy.exe` (no Visual C++ runtime needed). |
| **crates.io** (Rust 1.99 or later and a C compiler, for `ring`) | `cargo install --locked axross-android-buddy` |

- **Needs:** Android platform-tools (`adb`, `fastboot`), USB debugging allowed on the phone, a GPU with
  Vulkan, Metal or DirectX 12; on Linux ALSA's `libasound.so.2`.
- **Check the release first:** its `SHA256SUMS` is signed by the maintainer
  ([RELEASING](RELEASING.md#checking-a-release-anyone)).
- **macOS:** not signed or notarised - the first start needs right click → Open.
- **No network** except the update check (after your yes) and downloads on your click.
- **From a terminal** the program leaves it; `--foreground` keeps it there.
- More - per-system notes, udev rules, command-line options: [INSTALL](INSTALL.md).

### Updates

- Only with your consent: at the first start it asks whether to check GitHub once a day.
- Offers only a newer version whose `SHA256SUMS` is signed with a key pinned in the program; never a
  downgrade; pre-releases only when asked.
- **Update** downloads, checks the SHA-256 and the new program's `--version`, then one rename puts it
  in place; **Restart now** starts it.
- Not updated by itself: distribution packages, `cargo install`, a folder you can't write, a
  quarantined macOS app.
- More: [INSTALL: updates](INSTALL.md#updates), [SECURITY](../SECURITY.md#updates).

## The companion app

The live view with input, messages, the clipboard and notifications need the axross companion app
(0.4.1) on the phone.

- **Install** from the APK beside the program, or a download from GitHub on your click; either way its
  SHA-256 must be the pinned one.
- **On the phone** every switch is off until you turn it on; the program never sets one. A refused
  action shows **Open the switch on the phone**.
- **Companion updates** come from this computer, only signed and verified releases, never a downgrade.
- More - the proxy, installing by hand, the Companion tab: [COMPANION](COMPANION.md).

## Several phones

- **The ADB server starts by itself** when none runs (`adb start-server` on the configured port, from
  platform-tools found in safe places or the path you choose; never touches another tool's server;
  off with Settings → Advanced or `--no-adb-autostart`) - see [PHONES](PHONES.md#the-adb-server).

- Each phone is kept apart by its ADB transport; two phones with one serial stay two (marked red).
- Each has a colour and a name: model plus a short hash of its serial (`Pixel 7 · #3fa2`).
- **Act on N checked phone(s)…** (0.2.0): install, push, screenshot or restart on several at once, a
  row per phone; what loses data is asked once and identities checked.
- More: [PHONES](PHONES.md).

## Wireless

- **Connect over Wi-Fi…** (Ctrl+P's picker, **All phones**): QR code or pairing code (Android 11+), or
  `adb tcpip` for older phones.
- Everything goes through the adb server; the program puts nothing on the network itself.
- Known phones are remembered by ID, reconnected after drops; your **Disconnect** is never undone.
- Pairing codes and passwords are never logged or saved.
- More: [PHONES: wireless](PHONES.md#wireless).
- **No shared Wi-Fi?** ADB through the phone's own network - Bluetooth tethering or its Wi-Fi hotspot -
  with the link in the phone's header and a slow-link mode: [PHONE-NETWORK](PHONE-NETWORK.md).

**What is and is not encrypted.** On Bluetooth tethering, a phone's hotspot and `adb tcpip` the connection is not encrypted.
Once the companion is paired (needs companion 0.5.0 or later), Messages and the Companion use their own sealed channel
(key pinned by comparing a number on both screens). Everything
else (Files, Shell, Apps, Backup, Logcat, Screen's fast mode, ...) goes over plain adb after you answer one question per
phone and session. Before that only the card's own reads cross, in the clear too (serial number, Android ID, model:
[the list](PHONE-NETWORK.md#which-channel-carries-a-page)). A cable, or Wireless debugging (designed to be encrypted;
buddy cannot confirm it), is the alternative. Or set up the [encrypted connection](PHONE-NETWORK.md#the-encrypted-connection), which carries every page through the companion (companion 0.5.0 or later). Neither has been tried on a real phone yet.

## Screen

- **Three ways, the fastest taken by itself:** the companion's H.264, then its JPEG, then **Fast mode
  over ADB…** (a pinned helper; used by itself only on a phone you allowed it for), and last
  screenshots over ADB (needs nothing; the only slow way). The status line says which one runs and
  its numbers - "live – companion H.264, 58 fps", "fast mode (ADB H.264), 60 fps", "screenshots
  (slow, 3 fps) – because the companion app is not installed" - with **Use fast mode** and
  **Install/Update the companion** one click away. [Details](SCREEN.md#three-ways-to-see-the-screen).
- **Views of their own:** the phone's camera, an app in its own window, keyboard and gamepad as HID
  devices.
- **Input:** click = tap, hold = long press, drag = swipe, wheel = scroll; keys and typing go to the
  phone.
- **Control:** taps and typing need the companion's control switch; only **Control over ADB…** (shown
  in red) steers the phone through `adb shell input` without it.
- More - H.264 and OpenH264, the helpers, save and record: [SCREEN](SCREEN.md).

## Messenger apps

- WhatsApp, Signal, Telegram, Threema, Element and the SMS app, used from the live view.
- **Typing** goes in as it is and stays bound to its field: if another field, app or chat shows,
  nothing more is typed and Enter is held.
- **Files into a chat** by drop; **the clipboard both ways** (a clip marked sensitive is never sent).
- **[Clipboard page](CLIPBOARD.md)**: both clipboards side by side, text and pictures, optional Live mode.
- **Protected screens** stay black; the view says why and never works around it.
- More - limits, Enter, slow phones, the notification mirror: [MESSENGERS](MESSENGERS.md).

## Phone audio

- The phone's sound here while the live view runs (Android 11+), as with scrcpy; off by default, off
  again at every start.
- A pinned helper started over ADB; no app, no install. Never calls, never the microphone.
- ~60-80 ms behind the phone; any output, volume 0-200 %.
- More: [SCREEN: phone audio](SCREEN.md#phone-audio), [SECURITY](../SECURITY.md#phone-audio).

## Phone screen off while mirroring

- **📴 Phone screen off** darkens the phone's panel while it is mirrored: not locked, not asleep.
- Back on when you stop the view, unplug or quit - and by the helper itself after a crash.
- More: [SCREEN: screen off](SCREEN.md#phone-screen-off-while-mirroring),
  [SECURITY](../SECURITY.md#the-phones-screen-off).

## Unlocking the phone from the computer

- **Wake**, **Unlock…** (swipe, PIN, password or pattern) and **Lock** in the live view and Device
  info.
- Through `adb shell input`, not the companion. The secret is held for one attempt, never logged or
  saved; after two wrong tries no more are offered.
- More: [SCREEN: unlocking](SCREEN.md#unlocking-the-phone-from-the-computer).

## Messages and contacts

- Through the companion: conversations, messages and contacts, read page by page.
- **Why are messages missing?** explains what Android does not let it read; RCS chats from
  notifications or (root) Google Messages, read-only.
- **Sending** asks first, is written to disk before it goes and is never sent twice.
- **Privacy mode** hides numbers, names and texts.
- **Local cache** (0.3.0): messages, contacts and the call log kept per phone in an encrypted SQLite
  file (the key only in the OS keyring), synced incrementally; never in privacy mode, one click
  clears it.
- More: [MESSAGES](MESSAGES.md), [CACHE](CACHE.md).

## Files

- Two panes - this computer and a phone, or **phone to phone** - with F5/F6, Ctrl+C/X/V, and drag and
  drop.
- **Moves are safe:** copied, verified by SHA-256, then the source removed.
- Jump to a name, a wildcard filter (Ctrl+F) and **search subfolders**.
- Names with spaces, quotes or newlines round-trip; big trees go on four lanes.
- **Edit files on the phone** (0.3.0) in hex, ASCII or UTF-8 text, and make new ones: every byte kept,
  a save checked by SHA-256 on the phone and renamed into place, a change on the phone asked about.
- More: [FILES](FILES.md), the keys: [KEYS](KEYS.md#files).

## Apps

- List, details with permission switches, disable, force stop, export, back up, clear, uninstall.
- **Install APK…** by drop or a browser; an app already installed is compared first (version, signer)
  and nothing is uninstalled unless the new APK checks out.
- Several apps or APKs at once, one job with a row per app.
- **Fetch APK…** takes an app straight from Google Play on this computer - **no phone needed**, nothing
  installed or tapped on one - with the pinned apkeep (installed after you confirm its SHA-256), a
  separate Google account (the token in the system keyring, never the password), APK signature checks
  and a signer pin per app. Free apps or apps the account owns. A connected phone only suggests the
  device profile. [Details and limits](APPS.md#fetch-apk), [design](FETCH_APK_PLAY.md).
- More: [APPS](APPS.md).

## Backup

- **Media:** photos and videos to a folder here, verified (SHA-256) and incremental; nothing here is
  deleted or overwritten.
- **Messages & contacts:** an export (SMS Backup & Restore XML, CSV, HTML, vCard), restore of SMS,
  contacts into the phone.
- **Call log** (read only) with filters and CSV export.
- More: [MESSAGES: backup](MESSAGES.md#backup).

## Health

- Battery, battery history, storage (with freeing caches), CPU, memory, processes, signal.
- Read as the shell user, no root, only while the tab shows; what is unreadable is said, never
  guessed.
- More: [TOOLS: health](TOOLS.md#health).

## Device info, Logcat, Network, Certificates, Shell

- **Device info** with restart into system, bootloader, recovery, fastbootd or sideload.
- **Logcat** in its binary format, 200,000 lines, filters in linear time.
- **Network** sockets with their apps, no lookups; **Certificates** of the CA stores.
- **Shell** (0.3.0): a real terminal (PTY) in tabs - `top`, `vi`, `su` work; its own emulator,
  scrollback and search, root and run-as shells only on your click; history opt-in.
- More: [TOOLS](TOOLS.md#device-info-logcat-network-certificates-shell), [SHELL](SHELL.md).

## Companion tab

- Everything about the companion on this phone: status, install and update, switches, Android
  permissions, services, diagnostics.
- More: [COMPANION: the Companion tab](COMPANION.md#the-companion-tab).

## Quick switches

- The **Tools** tab: dark theme, display and font size, screen timeout, animations, debug overlays,
  radios and more, each with the phone's value.
- Every change is read back; **Restore what buddy changed** puts back the originals.
- More: [TOOLS: quick switches](TOOLS.md#quick-switches), [SECURITY](../SECURITY.md#quick-switches).

## Bug report

- **🐞 Make a bug report** (Tools tab) saves the phone's `bugreportz` ZIP here, with progress and
  **Cancel**.
- It holds personal data: buddy never uploads it or logs its content.
- More: [TOOLS: bug report](TOOLS.md#bug-report), [SECURITY](../SECURITY.md#bug-reports).

## The Modem tab

- **Without root:** SIMs, operator, network type, signal with a history, cells.
- **The AT terminal** (root) on Pixels 6 to 8; Pixel 9 unverified; the model decides.
- **Why root:** Android has no API for raw AT commands and the modem's device node is protected by
  SELinux, so only `su` can open it. A phone without root gets one short card saying so, with the
  way there (Magisk, [BOOT-AND-ROOT](BOOT-AND-ROOT.md#magisk)) and a button to **Serial modems
  (this computer)**: a USB modem, or a phone's own USB modem mode (Samsung's, for example), needs
  no root on the phone.
- **Automatic connect:** with root (and a supported model) the AT channel opens by itself once
  when the tab is shown (setting "Connect the AT channel automatically when the phone has root",
  on by default; Magisk may ask on the phone). After a failure or Disconnect it waits for your
  click; it gives up after 60 s.
- **One transcript:** Run in the Catalog, "Run the category" and the profiles put each command and
  its answer into the AT terminal and its history, as if typed (masking unchanged), and switch
  to it. Entries without a ready invocation come in as an editable template with
  `<placeholders>` ("Template into the terminal"); a line with placeholders is never sent.
  Refused entries keep both buttons off, with the hard limit as the tooltip.
- **The gate:** sensitive answers hidden, risky commands asked; identity and NV writes are never sent.
- More - the Pixel table, Research Mode: [MODEM](MODEM.md),
  [SECURITY](../SECURITY.md#the-modems-hard-limits).

## Fastboot

- Phones in bootloader mode appear in the list; restart, slots, flash with image checks, erase,
  format.
- Every change asked; dangerous ones need the **serial typed**; the phone is read again right before;
  each change journaled.
- More: [BOOT-AND-ROOT: fastboot](BOOT-AND-ROOT.md#fastboot).

## Boot and root

> **Warning.** These wizards change how the phone starts. Unlocking and locking the bootloader
> **erase everything on the phone**. A wrong image, an image of another build, or a write cut in the
> middle can leave the phone **unable to start**. Locking a bootloader over software that is not the
> maker's verified build **can brick the phone for good**. Root lowers the phone's security: an app
> with root can read everything. Banking and payment apps may refuse to run on an unlocked phone.

- **Wizards:** unlock and relock the bootloader, root with Magisk, TWRP once, OTA sideload, factory
  image, GSI, root extras.
- Every step that writes or erases asks first; the phone is read again right before.
- Relock only over the maker's unchanged, verified software; Magisk only pinned and signed.
- Never built: FRP bypass, EDL, identity writes, anything around `get_unlock_ability` 0.
- More: [BOOT-AND-ROOT](BOOT-AND-ROOT.md), [SECURITY](../SECURITY.md#boot-and-root).

## Keys and settings

- **Ctrl+P** picks a phone, **Ctrl+K** goes to or does anything, **Ctrl+1…9** open pages, **F1**
  lists every key.
- **Ctrl+Q** (⌘Q) quits, asking first while a change runs.
- Settings (**Ctrl+,**) are kept between runs in the user's config folder.
- More: [KEYS](KEYS.md), [SETTINGS](SETTINGS.md#what-is-kept).

## Themes and designs

- **Amber is you, blue is the phone**; graphite or cool paper, no shadows.
- **Settings → Appearance:** Follow system, Graphite, Daylight, High contrast (7:1) and five more;
  scale, density, rounding, reduce motion.
- Custom themes in `themes.toml`, checked for contrast.
- More: [SETTINGS](SETTINGS.md#appearance).

## The rule: the window never hangs

- All ADB, file and network work runs on workers with deadlines and a cancel; the GUI thread only
  draws.
- Enforced by a CI check, a debug-build guard and time-budget tests against a hostile fake ADB server.
- More: [BUILDING](BUILDING.md#the-rule-the-window-never-hangs).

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

- **The phone keeps disconnecting:** try another USB cable or port first; then look for a second adb,
  programs that open the phone's USB connection, and USB autosuspend.
- **Connection log…** (the `…` menu) says why each phone was lost.
- **To send a log:** turn on **Debug log**, let it happen, **Open the log folder**.
- **A hang or a crash:** `crash.log` beside the log has every panic; `kill -USR1 <pid>` writes every
  thread's state there, and a window stalled for 5 s writes one by itself
  ([TROUBLESHOOTING](TROUBLESHOOTING.md#logs-and-crash-reports)).
- More - the commands to check, the log's paths: [TROUBLESHOOTING](TROUBLESHOOTING.md).

## Building

- `cargo build --release`, `cargo test --workspace` (the fake ADB server; no phone needed).
- More: [BUILDING](BUILDING.md).

### The README's pictures

- Made by the program's real window against the fake ADB server, with an invented demo phone:
  `cargo run --example screenshots`.
- More: [BUILDING: the pictures](BUILDING.md#the-readmes-pictures).

### The workspace

- The library crates under `crates/` and the program; on crates.io as `axross-buddy-<x>`.
- More: [BUILDING: the workspace](BUILDING.md#the-workspace).

## Documentation

| Topic | File |
|---|---|
| Install, updates, starting from a terminal | [INSTALL](INSTALL.md) |
| The companion app and its tab | [COMPANION](COMPANION.md) |
| Several phones, wireless | [PHONES](PHONES.md), [PHONE-NETWORK](PHONE-NETWORK.md) |
| Screen, phone audio, screen off, unlocking | [SCREEN](SCREEN.md) |
| Messenger apps | [MESSENGERS](MESSENGERS.md) |
| Messages, contacts, backup | [MESSAGES](MESSAGES.md) |
| Files / Apps | [FILES](FILES.md) / [APPS](APPS.md) |
| Health, Device info, Logcat, Network, Certificates, Shell, quick switches, bug report | [TOOLS](TOOLS.md), [SHELL](SHELL.md) |
| The Modem tab | [MODEM](MODEM.md) |
| Fastboot, boot and root | [BOOT-AND-ROOT](BOOT-AND-ROOT.md) |
| Keys / settings and themes | [KEYS](KEYS.md) / [SETTINGS](SETTINGS.md) |
| Troubleshooting | [TROUBLESHOOTING](TROUBLESHOOTING.md) |
| Building, the pictures, the workspace | [BUILDING](BUILDING.md) |
| What goes where - messenger apps, the clipboard, notifications, protected screens, the log, network access, the modem's hard limits, boot and root | [SECURITY](../SECURITY.md) |
| The local cache: storage, keys, the sync, its lifecycle | [CACHE](CACHE.md) |
| The architecture, the ADB layer, the companion protocol extension, the security model, freeze safety and the phase plan | [SPEC](SPEC.md) |
| How a release is made and checked | [RELEASING](RELEASING.md), [CHANGELOG](../CHANGELOG.md) |

## Licence

Apache-2.0, see [LICENSE](../LICENSE) (the licence text) and [NOTICE](../NOTICE) (the copyright
line). Third-party crates and their licences are listed per platform -
[Linux](../THIRD_PARTY_LICENSES.md), [Windows](../THIRD_PARTY_LICENSES-windows.md),
[macOS](../THIRD_PARTY_LICENSES-macos.md) (the same crates for Apple silicon and Intel) - made from
`Cargo.lock` by `scripts/third_party_licenses.py`, checked in CI.
