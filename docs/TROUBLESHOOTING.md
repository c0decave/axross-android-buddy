# Troubleshooting

Part of the [full README](README-full.md#troubleshooting).

## Contents

[The phone keeps disconnecting](#the-phone-keeps-disconnecting) · [What to look at](#what-to-look-at) ·
[How to send a log](#how-to-send-a-log)

## The phone keeps disconnecting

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

## What to look at

While it happens:

- **Connection log…** (the `…` menu): why each phone was lost (removed from the server's list, offline,
  another transport, the server restarted or another version of it), with the time; the phone's row
  shows its last ones.
- `adb track-devices -l` (the server's list, live), `which -a adb`, `adb version`.
- The adb server's log `/tmp/adb.$UID.log` (Linux).
- `journalctl -f` (or `dmesg -w`) for the kernel's view.

## How to send a log

1. Turn on **Debug log** (the `…` menu) or start with `--debug`.
2. Let the problem happen.
3. **Open the log folder** (the `…` menu) and attach `buddy.log` (and `buddy.log.1` if it rolled over).

The log holds no message, notification or clipboard text, contact names, phone numbers or typed text;
serials are hashed and file paths left out ([SECURITY: the log](../SECURITY.md#the-log)) - read it
before you send it all the same.

| | |
|---|---|
| Linux | `$XDG_STATE_HOME/axross-android-buddy/buddy.log` |
| macOS | `~/Library/Logs/axross-android-buddy/buddy.log` |
| Windows | `%LOCALAPPDATA%\axross-android-buddy\logs\buddy.log` |

- Five files of at most 5 MB, mode 0600.
- Levels: error, warn, info (default), debug, trace - `--log-level LEVEL`, `BUDDY_LOG=LEVEL`,
  `--debug`; `--log-stderr` also to standard error; `--log-paths` adds file paths at trace level.
