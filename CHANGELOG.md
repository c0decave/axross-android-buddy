# Changelog

Every release of axross-android-buddy, newest first. A release's section
is its GitHub release's notes (`.github/workflows/release.yml` takes the
lines under `## X.Y.Z - DATE` up to the next `## `); the tag, `Cargo.toml`
and this file must name the same version ([RELEASING](docs/RELEASING.md)).

## Unreleased

The live view, much faster: H.264 through Cisco's OpenH264, an ADB fast
mode, a pipeline that never polls and decodes only what is shown, touch as
it happens. Numbers from `cargo run --release --example bench_stream`
(the fakes, a 1080x2400 phone; before = 0.1.1, after = this):

| mode | pictures/s | phone to display (median) | tap to picture (median) | CPU per picture |
|---|---|---|---|---|
| screenshots over ADB | 2.5 -> 7.9 | 19 -> 11 ms | 449 -> 134 ms | 13.0 -> 13.8 ms |
| companion, JPEG | 20 -> 30 | 12 -> 10 ms | 50-101 -> 34 ms | 3.7 -> 2.0 ms |
| companion, H.264 | new: 60 | 10 ms | 34 ms | 2.3 ms |
| ADB fast mode | new: 60 | 10 ms | 50 ms | 2.3 ms |

The window paints once per picture (44 -> 30 frames a second for a
30-pictures stream) and not at all for a stream on another tab (40 -> 0.2
frames a second). The H.264 rows decode with buddy-fake's fixture decoder,
not OpenH264; the fakes run in the same process, so CPU includes them.

- **H.264 with Cisco's OpenH264…** (decision D2): on that click only,
  after a notice with Cisco's licence, Cisco's own OpenH264 2.7.0 for this
  computer from ciscobinary.openh264.org (https, that host only), its
  `.bz2` and the library pinned by SHA-256 per platform, unpacked by the
  program's own bzip2 decoder, loaded at run time and checked again before
  every load; a switch turns it off and on ("OpenH264 Video Codec provided
  by Cisco Systems, Inc."). The licence ships in every archive
  (OPENH264-BINARY-LICENSE.txt). JPEG stays the fallback. The pins are
  written by `scripts/pin_openh264.py` where Cisco's host is reachable; a
  release build refuses to compile without them for its platform.
- **Fast mode over ADB…** - an explicit choice with a notice each time:
  the companion's `axross-adb-mirror` helper, pinned by SHA-256, checked
  before every push and on the phone, run with `app_process` and shell
  rights for the session (it deletes itself; nothing is installed):
  MediaCodec H.264 at up to 60 pictures a second, input through the
  InputManager, touch streamed. The companion's switches do not apply,
  and the view says so while it runs. The release archives carry the
  helper; "Get the helper" downloads it from the companion's GitHub
  release (pinned).
- **The pipeline** (design 9.2): a queue of four that never waits (JPEG
  drops the oldest; H.264 drops to the next key frame and asks for one),
  one decoder thread that makes a picture of the newest frame only,
  decoded straight into the texture's pixel layout (no conversion, no
  copy on the GUI thread), the texture written in place and only in the
  rows that changed, an unchanged picture not handed over at all, and no
  33 ms polling repaint: the window paints when a picture comes.
- **The companion's stream** (revision 5, companion 0.3.0, used when it is
  there): H.264 at up to 60 pictures a second, the bit rate and size
  adapted to dropped pictures, latency and decode time (`screen.adapt`),
  the phone-to-picture latency measured (`screen.clock`), touch as it
  happens (`input.touch`). With companion 0.2.0 the view works as before
  (H.264 too, once OpenH264 is there).
- **Screenshots over ADB** (no companion): raw `screencap` instead of PNG
  (nothing to compress on the phone), two in flight, decoded here; PNG
  only where the raw format is not one this program reads.
- **Input:** a drag's moves are merged when they wait; the status line
  shows the input-to-picture time of the last tap.
- **Recording** keeps the real time (a still screen repeats its picture)
  and records H.264 streams too (JPEG made by the recorder).
- **Benchmarks:** `examples/bench_stream.rs` (fps, latency, tap-to-photon,
  CPU, memory per mode) and `examples/bench_app.rs` (start-up, idle frames
  per tab, a 5000-entry listing, pull/push); buddy-fake has a bench screen,
  an H.264 test stream of its own (I_PCM + P_Skip, with a decoder for that
  subset) and the fast mode's helper.

## 0.1.1 - 2026-12-02

The companion shipped with the program and offered for install, a log file
and a connection log, and fixes found while making the README's pictures
and in the first test on a real phone.

- **The companion with the program:** every release archive carries the
  companion APK the program needs (0.2.0, downloaded by its tag and checked
  against its pinned SHA-256 when the release is made). When a phone has
  none, or an older one, the Screen and Messages tabs offer **Install from
  this download**; without a bundled APK, **Download from GitHub and
  install** - the program's first and only network access, on that click
  only: https to GitHub's hosts only, a size cap and time-outs, nothing
  sent but the request. Either way the APK must match its pinned SHA-256
  before anything touches the phone; one that does not is never installed.
  A build without the default `net` feature has no network code.
- **A log file:** `buddy.log` in the system's state or log folder (0600,
  five files of 5 MB): the adb server's version, the device list's start
  and end, each phone's state change (its serial hashed), the watchdog's
  probes, reconnects with their reason and pause, companion sessions, the
  live view's path (companion or screenshots) and rate, jobs and errors.
  Never message, notification or clipboard text, contact names, numbers
  or typed text; file paths only at trace level with `--log-paths` (a test
  plants such texts and checks the file). Levels: `--debug`,
  `--log-level`, `BUDDY_LOG`, **View → Debug log**; `--log-stderr`;
  **View → Open the log folder**.
- **The connection log** (**View → Connection log…**, memory only, and in
  each phone's tooltip): why a phone was lost or the server went, with the
  time - removed from the server's list (try another cable or port first),
  offline or unauthorized, another transport id, the device list ended, the
  watchdog, and a restarted server (another `host:version`, the transports
  numbered anew: "maybe by another adb").
- **The adb server's watchdog** waits longer before it calls a busy server
  gone (probes of 5 s, three misses) and counts any answer of the server -
  the screenshots of the live view, a transfer, the device list - as alive:
  a slow probe alone no longer drops the phones.
- A phone without the companion was checked to never lose its adb link
  (60 s of the live view's screenshots and the Messages tab retrying).
- **Troubleshooting** in the full README: a phone that keeps disconnecting
  (another cable or port first; two adb versions, MTP/gvfs, KDE Connect,
  ModemManager, USB autosuspend), what to check and how to send a log.

- **Apps:** the chosen app's part - its actions, version, permission
  switches, Disable and Back up - is as tall as its content and the list
  takes the rest; when there is not room for all, it scrolls on its own.
  Before, a fixed 70 points were left for it and most of it was cut off
  below the list.
- **Messages:** each conversation shows its name with the unread count,
  and a line of its last message below (cut to the width) - not only
  "Name…". In privacy mode the message's text stays hidden.
- **Symbols on every system:** the program brings its own symbol fonts
  (egui's emoji-icon-font, MIT, and Noto Emoji, OFL) and uses Hack's
  arrows in all text, so the live view's ⏺ ⏹ ⏸, the folder and file
  icons and the arrows no longer show as boxes on a Linux without Noto
  Symbols; the live view's Home button is now 🏠 (no font had ⌂). The
  fonts make the program about 0.7 MB larger (the companion's download,
  rustls included, about 1.8 MB more). THIRD_PARTY_LICENSES names the fonts it
  carries; CI checks all three lists on Linux, macOS and Windows.
- **Release archives:** the README, SECURITY.md and CHANGELOG.md in every
  archive (the Linux and macOS tarballs, the DMG - new there - and the
  Windows zip) link to the full README, the pictures and the SPEC on
  GitHub at the release's tag, instead of to files the archive does not
  hold; a link to nothing fails the packing.
- **Tests:** the flapping-link chaos test waits for the reconnects by
  count, not for 10 s (it failed once on a fully loaded machine).

## 0.1.0 - 2026-12-02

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
