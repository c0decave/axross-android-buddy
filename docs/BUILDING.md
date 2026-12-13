# Building

Part of the [full README](README-full.md#building). Releases: [RELEASING](RELEASING.md); the design:
[SPEC](SPEC.md).

## Contents

[Build and test](#build-and-test) · [The rule: the window never hangs](#the-rule-the-window-never-hangs) ·
[The README's pictures](#the-readmes-pictures) · [The workspace](#the-workspace)

## Build and test

```sh
cargo build --release          # target/release/axross-android-buddy
cargo test --workspace         # the fake ADB server; no phone needed
python3 scripts/check_gui_thread.py
```

For distributions (build features without the self-update, what to install
where, the offline test command): [PACKAGING.md](../PACKAGING.md).

## The rule: the window never hangs

All ADB, file and network work runs on worker threads with deadlines and a cancel; the GUI thread only
draws and reads state. Enforced three ways:

- `scripts/check_gui_thread.py` in CI;
- a debug-build guard that panics when a frame reaches a blocking call;
- time-budget tests against a hostile fake ADB server that never answers, trickles a byte at a time,
  or floods the log.

See [SPEC section 9](SPEC.md#9-freeze-safety-a-strict-project-rule).

## The README's pictures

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

## The workspace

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
| `crates/buddy-term` | The shell's VT/xterm emulator (0.3.0), without I/O: the parser, the primary and alternate screens, a scrollback of stable line ids, selection, search, and the key, mouse and paste encoders. Only unicode-width. |
| `crates/buddy-fake` | A fake adb server with fake phones and a fake companion, threaded, with hostile modes, for the tests. |
| `axross-android-buddy` | The program: egui shell, Hub, workers, panes. |

On crates.io the crates are `axross-buddy-<x>` (`crates/buddy-adb` is `axross-buddy-adb`), each still
`buddy_<x>` in Rust; `buddy-fake` is the tests' only and is not published
([RELEASING](RELEASING.md#cratesio)).
