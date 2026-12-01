# axross-android-buddy

Full control of Android phones from the desktop, in Rust: files, apps,
Logcat, a shell and device info over ADB. With the axross companion app it
adds the screen, remote control, screen reading, the clipboard, messages and
more. It takes over the Android part of [axross](https://github.com/c0decave/axross),
written fresh, and goes further.

> **Status: P6.** The ADB layer, the device list, the screen and remote
> control, messages and contacts, the file manager, the network view,
> certificates, apps, fastboot, Logcat, the shell and device info work.
> Messages, network and certificates follow in later phases
> ([SPEC](docs/SPEC.md#7-phase-plan)). Nothing is released yet.

## What it does now

- **Several phones at once.** Each one is kept apart by its ADB transport,
  not by its serial alone, so two phones that report the same serial stay
  two phones. Labels are shortened to the shortest prefix that tells the
  serials apart.
- **Screen.** The phone's screen live, through the axross companion
  (revision 3, 0.2.0):
  - JPEG pictures from the companion's screen stream, each one a whole
    picture, decoded off the GUI thread. The newest wins, and the last one
    stays until a new one has decoded, so reconnects never blank the view.
  - Click for a tap, hold for a long press, drag for a swipe, the wheel to
    scroll. Typing and keys go into the phone. Back, Home, Apps,
    Notifications, Power and volume are buttons.
  - Paste puts the text into the phone's clipboard and pastes it.
  - Save a picture. Record the view as an MJPEG AVI, or record on the phone
    with `screenrecord`.
  - Each part needs its switch in the companion app on the phone, plus
    Android's consent for the screen. Taps and typing fall back to
    `adb shell input` when a switch is off.
  - Without the companion, the screen is mirrored slowly with `screencap`.
- **Messages and contacts**, through the companion:
  - Conversations, contacts (a number starts a message) and a privacy
    mode that hides numbers and texts.
  - Every send asks first, in one question for every path.
  - A send is written to disk before it goes, and kept until the phone
    says how it went. A send whose answer was lost shows **?** and keeps
    its text until the phone is asked again; it is never sent twice, as
    every send has its own name (`client_ref`).
  - "Not sent" only with proof: an error answer, nothing written, or the
    phone's send store showing it was never accepted (with no clock
    involved). Only then is "Send again" offered, and it asks.
  - A process killed mid-send and two windows on one phone are tested.
- **Files.** Two panes, this computer and the phone:
  - copy both ways with the buttons, F5, or by dragging rows between the
    panes; files dropped from the desktop go to the phone's folder;
  - new folder, rename and delete. A delete is asked first, names the
    phone, and checks it is still the same phone.
  - Names with spaces, quotes, newlines or invalid UTF-8 round-trip,
    because listings use ADB's sync protocol, never `ls`.
  - Uploads land under a temporary name and are renamed when complete.
  - Big trees go on four lanes, each with a connection of its own: about
    3.4 times faster than one with 2 ms per round trip. Folders are made
    in one command, renames batched, and modification times kept both
    ways.
  - If a file exists: skip, overwrite, or copy only if newer.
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
  - Install: drop an `.apk` on the window. It is streamed to
    `cmd package install`, with no copy left on the phone.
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
  designed in [`android/dns-observer/SPEC.md`](android/dns-observer/SPEC.md)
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

## The rule: the window never hangs

All ADB, file and network work runs on worker threads with deadlines and a
cancel. The GUI thread only draws and reads state. This is enforced in three
ways:
- `scripts/check_gui_thread.py` in CI;
- a debug-build guard that panics when a frame reaches a blocking call;
- time-budget tests against a hostile fake ADB server that never answers,
  trickles a byte at a time, or floods the log.

See [SPEC section 9](docs/SPEC.md#9-freeze-safety-a-strict-project-rule).

## Requirements

- Android **platform-tools** (the `adb` server; `fastboot` later). The
  program talks to the adb server on `127.0.0.1:5037`. It honours
  `ADB_SERVER_SOCKET` / `ANDROID_ADB_SERVER_PORT`, but only on loopback.
- USB debugging on the phone, and this computer allowed on it.
- A GPU with Vulkan, Metal or DirectX 12 (egui on wgpu).

## Building

```sh
cargo build --release          # target/release/axross-android-buddy
cargo test --workspace         # the fake ADB server; no phone needed
python3 scripts/check_gui_thread.py
```

The workspace:

| crate | what |
|---|---|
| `crates/buddy-adb` | The adb server's host protocol: devices, transports by id, shell v2, exec, sync, `localabstract:` streams. Deadlines and cancel on every call. |
| `crates/buddy-device` | Typed operations on one device: files, packages, logcat, info, identity. Commands are built from quoted argv. |
| `crates/buddy-companion` | The companion's protocol 2 (revision 3) client: the mutual HMAC handshake, sessions whose reader never waits, the APK pin, screen and input. |
| `crates/buddy-messages` | The outbox and the send rules: written before a send, leased per send, "?" for uncertain sends, "not sent" only on proof. |
| `crates/buddy-cert` | A minimal, fuzzed DER/X.509 reader for display, PEM, Android's CA file names; the phone's CA stores. |
| `crates/buddy-fastboot` | The platform's fastboot: argv only, a process group, journaled changes, image checks, the typed-serial rule, identity checks; a fake fastboot for the tests. |
| `crates/buddy-media` | Picture decoders behind one trait (JPEG; H.264 later), the MJPEG AVI writer. |
| `crates/buddy-fake` | A fake adb server with fake phones and a fake companion, threaded, with hostile modes, for the tests. |
| `axross-android-buddy` | The program: egui shell, Hub, workers, panes. |

## Documentation

- [SPEC](docs/SPEC.md): the architecture, the ADB layer, the companion
  protocol extension, the security model, freeze safety and the phase plan.

## Licence

Apache-2.0, see [LICENSE](LICENSE). Third-party crates and their licences
are listed per platform - [Linux](THIRD_PARTY_LICENSES.md),
[Windows](THIRD_PARTY_LICENSES-windows.md), [macOS](THIRD_PARTY_LICENSES-macos.md)
(the same crates for Apple silicon and Intel) - made from `Cargo.lock` by
`scripts/third_party_licenses.py`, checked in CI.
