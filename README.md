# axross-android-buddy

Full control of Android phones from the desktop, in Rust: files, apps,
Logcat, a shell and device info over ADB. With the axross companion app it
adds the screen, remote control, screen reading, the clipboard, messages and
more. It takes over the Android part of [axross](https://github.com/c0decave/axross),
written fresh, and goes further.

> **Status: P0 (skeleton).** The ADB layer, the device list, the file
> manager, apps, Logcat, the shell and device info work. Screen and remote
> control, messages, network and certificates follow in phases P1-P6
> ([SPEC](docs/SPEC.md#7-phase-plan)). Nothing is released yet.

## What it does now

- **Several phones at once.** Each one is kept apart by its ADB transport,
  not by its serial alone, so two phones that report the same serial stay
  two phones. Labels are shortened to the shortest prefix that tells the
  serials apart.
- **Files.** Two panes, this computer and the phone:
  - copy both ways with the buttons, F5, or by dragging rows between the
    panes; files dropped from the desktop go to the phone's folder;
  - new folder, rename and delete. A delete is asked first, names the
    phone, and checks it is still the same phone.
  - Names with spaces, quotes, newlines or invalid UTF-8 round-trip,
    because listings use ADB's sync protocol, never `ls`.
  - Uploads land under a temporary name and are renamed when complete.
- **Apps.**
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
- **Shell.** Commands with stdout and stderr apart, the exit status, cancel
  and history.
- **Device info.**
  - Model, Android version, patch level, fingerprint, boot state, battery,
    storage, memory, display and uptime.
  - A screenshot, which can be saved.
  - Restart into the system, the bootloader, recovery, fastbootd or
    sideload, asked first.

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
| `crates/buddy-fake` | A fake adb server with fake phones, threaded, with hostile modes, for the tests. |
| `axross-android-buddy` | The program: egui shell, Hub, workers, panes. |

## Documentation

- [SPEC](docs/SPEC.md): the architecture, the ADB layer, the companion
  protocol extension, the security model, freeze safety and the phase plan.

## Licence

Apache-2.0, see [LICENSE](LICENSE). Third-party crates and their licences
are listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md), made from
`Cargo.lock` by `scripts/third_party_licenses.py`.
