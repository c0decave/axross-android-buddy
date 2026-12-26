# Troubleshooting

Part of the [full README](README-full.md#troubleshooting).

## Contents

[The phone keeps disconnecting](#the-phone-keeps-disconnecting) · [What to look at](#what-to-look-at) ·
[How to send a log](#how-to-send-a-log) · [Logs and crash reports](#logs-and-crash-reports) ·
[No shared Wi-Fi: Bluetooth tethering and the hotspot](#no-shared-wi-fi-bluetooth-tethering-and-the-hotspot)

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

## Logs and crash reports

- **`crash.log`** lies beside `buddy.log` (0600, moved to `crash.log.1` at 1 MB): a line for every
  start (version, process id, time, platform), every panic with its place and stack (never the
  panic's text), and the thread dumps below. Like the log it holds no message, notification or clipboard
  text, contact names, numbers, typed text or file contents; the home folder is written as `~`.
- **The window hangs?** Write every thread into `crash.log`; the program goes on. The window's
  thread comes with its stack, the others with their names, steps (`phases:`) and what they wait
  on. Only the window's thread is interrupted (macOS: every thread's stack, read while it is held
  for a moment).

  ```sh
  kill -USR1 <pid>        # Linux, macOS; pgrep -f axross-android-buddy lists the pids
  ```

  Windows (PowerShell; every thread by name, without stacks; the pid is in crash.log's start line):

  ```powershell
  [System.Threading.EventWaitHandle]::OpenExisting('Local\axross-android-buddy-diag-<pid>').Set()
  ```

- **Watchdog:** a frame that does not end for 5 s, or, after 5 quiet seconds, a frame asked for that
  does not come within 5 more, writes one such dump by itself and a warning to `buddy.log`, once per
  hang. `AXROSS_DIAG_STALL_SECS=N` changes the 5 s (`0`: off). A stopped program (Ctrl+Z, a
  debugger) is not a hang; watching ends when the window closes. A window at rest is asked for a
  frame less and less often (after 5, 10, 20, 40, then every 60 s), so an idle window costs next to
  nothing; on Linux a window thread that is not waiting for events is still asked at once. On macOS
  and Windows a hang *between two frames of a window at rest* can so be found up to a minute later;
  a hang inside a frame - the usual one - after 5 s everywhere.
- **Symbols:** release programs carry none, so a stack shows `axross-android-buddy+0x1a2b3c`. The
  offsets match a build of the same version with `CARGO_PROFILE_RELEASE_STRIP=false`;
  `addr2line -f -C -e <that build> 0x1a2b3c` (Linux) or `atos` (macOS) names the functions.
- Attach `crash.log` to a bug report about a hang or a crash.

## No shared Wi-Fi: Bluetooth tethering and the hotspot

*Connect over Wi-Fi… → No shared Wi-Fi?* ([PHONE-NETWORK](PHONE-NETWORK.md) has the steps per system).

1. **"No phone network found."** Join the phone's network first (Bluetooth: pair, then connect to its
   network - the interface is `bnep0` on Linux, "Bluetooth Network Connection" on Windows, "Bluetooth PAN"
   on macOS; hotspot: join its Wi-Fi), then **Detect phone network** again. A Bluetooth adapter with no
   address means the phone's Bluetooth tethering is off, or the network was not joined.
2. **"No route to …".** The computer is not (or no longer) on that network; the address would go through
   the ordinary network. Join it again and detect.
3. **"Nothing listens at that port … Wireless debugging is off."** The phone answered but not there:
   switch Wireless debugging on, and use the port **its screen shows now** (it changes each time; the
   pairing port is another). For an older phone, `adb tcpip` is gone after a restart.
4. **"Nothing answered."** A timeout: wrong address (Detect again), Wireless debugging off, a hotspot
   that keeps its devices apart (client isolation) or a phone whose Wireless debugging does not run while
   its hotspot is on or without a Wi-Fi network. Then use `adb tcpip` once over the cable (Older phones),
   or the phone's normal Wi-Fi. Over Bluetooth the link may just have dropped - it is slow, and a connect
   is tried twice.
5. **Slow.** Bluetooth tethering is about 1-3 Mbit/s: the live view starts small (*full quality anyway*
   overrides), large transfers ask first, every call is allowed three times as long. A hotspot is as fast
   as Wi-Fi.
6. **"Needs a USB cable."** Restarting into the bootloader, fastbootd, recovery or sideload, and
   fastboot itself, have no network: connect the phone by cable for those.
