# Inspect and tools

Part of the [full README](README-full.md#health). The Companion tab: [COMPANION](COMPANION.md#the-companion-tab);
the Modem tab: [MODEM](MODEM.md).

## Contents

[Health](#health) · [Device info, Logcat, Network, Certificates, Shell](#device-info-logcat-network-certificates-shell) ·
[Quick switches](#quick-switches) · [Bug report](#bug-report)

## Health

Read through ADB as the shell user, no root, only while the tab shows (one command per tick, every
2-5 s). What a phone keeps to root is said as not readable, never guessed; hover shows each value's
source.

| Part | What |
|---|---|
| Battery | level, charger and state, temperature, voltage, current now and average, charge counter; health (full-charge vs design capacity) and cycle count where readable |
| Battery history | a sample every 10 s to 5 min, in memory (three days at most), charted; saved per phone only with "Save on this PC" (a 0600 file named by a hash, deleted when unticked) |
| Storage | volumes, Android's breakdown and per-app sizes (`dumpsys diskstats`, Android 8+), the largest folders and files (a cancellable `du`/`find` scan), "Open in Files" |
| CPU, memory, processes | load per core, frequencies, temperatures, memory, processes by CPU or memory, Force stop (asked), Kill background processes |
| Signal | each SIM's technology, dBm and bars with a history (the Modem tab goes further) |

Freeing caches is asked: every app's (`pm trim-caches`) or one app's on Android 14+ (`pm clear
--cache-only`, only where `pm help` lists it - an older `pm clear` would clear all data).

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

| Tab | What |
|---|---|
| **Device info** | model, Android version, patch level, fingerprint, boot state, battery, storage, memory, display, uptime; **Root?** (whether `su` gives root); the companion in one line with a link to its tab; **Wake, Unlock…, Lock**; a screenshot to save; restart into system, bootloader, recovery, fastbootd or sideload (asked) |
| **Logcat** | follows the log in its binary format (a message cannot fake entries), keeps 200,000 lines, filters by level, tag, text or a regular expression in linear time (no pattern can freeze the window) |
| **Network** | the phone's sockets (`/proc/net` over ADB) with their apps, the active network, VPN and Private DNS. Addresses shown as they are: no lookups from this computer. |
| **Certificates** | the system CA store, and with root the user store (subject, issuer, validity, key, SHA-256) |
| **Shell** | a real terminal since 0.3.0 ([SHELL](SHELL.md)), below; **Run command** keeps the one-shot mode: stdout and stderr apart, the exit status, cancel |

### The shell (0.3.0)

- **Terminals in tabs**, several per phone and several phones at once, each named by its phone, with
  a split view. Interactive PTY sessions: `top`, `vi`, `less`, `su` and ncurses programs work.
- **Protocol:** shell protocol v2 with window-size packets and the exit status; on a phone without
  v2 the legacy `shell:` (said in the tab).
- **Emulator:** its own (crate `buddy-term`, no extra crate): xterm-256color and truecolor, the
  alternate screen, scroll regions, wide and combining characters, mouse reporting (Shift goes
  around it), bracketed paste, the window title. Phone output can never read the clipboard or make
  the terminal answer with its title.
- **Keys and scrolling:** every key (both cursor modes, function keys, Ctrl, Alt); a large
  scrollback with search (Ctrl+Shift+F), selection by word and line, copy.
- **Root shell (su):** offered only when root is found, opened only on your click (also after a
  reconnect), marked red. **App shell (run-as)** for a debuggable app, from the Apps tab.
- **Pastes** with a line break or a control character ask first, every line shown whole.
- **Dropping a file** copies it to /sdcard/Download and types its path (no Enter).
- **Recording** to a file is opt-in and marked "● REC"; **per-phone history** only if you turn it
  on, never in privacy mode; snippets can be saved.
- **Display:** fonts, sizes, colour schemes (the window's themes), cursor style - default or per tab.

- **The DNS observer** (the queries themselves) is a separate app, designed in
  [`android/dns-observer/SPEC.md`](../android/dns-observer/SPEC.md), not built yet.
- **Adding a user CA:** copied to Download, Settings opened, you install it there (Android 11+ allows
  only that); removing: Trusted credentials opened.
- **With root,** a CA into the system store until the next restart, behind the typed serial, strong
  warnings and the identity check.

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

- **Every change is read back:** a switch the phone does not let the shell change shows "not allowed
  from ADB on this phone" and keeps the phone's value. One this Android or connection can't change is
  greyed with why; radios then get **Open on the phone**.
- **Restore what buddy changed** puts back every switch as it was before buddy's first change.
  - The originals are in `switch-journal.json` beside the settings (0600), per phone by android_id
    (never the serial), so a restore works after a restart or crash; restored switches are forgotten.
  - A change made on the phone in between is overwritten (the button's tip lists what it touches).

## Bug report

The **Tools** tab: **🐞 Make a bug report** runs `bugreportz -p` (what `adb bugreport` runs, Android
7+) and saves a ZIP here. [SECURITY](../SECURITY.md#bug-reports).

- **Progress:** the phone's gathering (one to several minutes), then the copy. **Cancel** ends it at
  once and removes a partial file; Android may still finish in the background - with "delete the
  phone's copy" on, buddy deletes a finished one it knows of.
- **Where:** the chosen folder (the Files tab's by default, kept) as
  `bugreport-<phone>-<date and time>.zip` (the hashed serial; a new name rather than over a file), 0600
  on Linux and macOS, renamed into place only when whole and checked (a ZIP, the phone's size).
- **Size:** estimated from the phone's earlier reports, else the usual 10-40 MB.
- **The phone's copy** is deleted once the ZIP is here (on by default).
- **Privacy:** a bug report holds personal data (system and app logs, account names, recent locations,
  Wi-Fi networks, Bluetooth devices, installed apps). buddy never uploads it and never logs its
  content; share it only with people you trust.
