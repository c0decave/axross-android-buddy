# Changelog

Every release of axross-android-buddy, newest first. A release's section
is its GitHub release's notes (`.github/workflows/release.yml` takes the
lines under `## X.Y.Z - DATE` up to the next `## `); the tag, `Cargo.toml`
and this file must name the same version ([RELEASING](docs/RELEASING.md)).

## 0.1.0 - unreleased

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
