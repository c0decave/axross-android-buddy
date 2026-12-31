# axross-android-buddy — specification

Status: draft 2, 2026-11-30 (decisions D1-D9 taken, section 14). Repository (to be created): `c0decave/axross-android-buddy`.
Licence: Apache-2.0, as axross-amp. Language: Rust (edition 2024), GUI egui 0.37 on wgpu
through eframe, as axross-amp.

axross-android-buddy is a desktop program for Linux, Windows and macOS that controls Android
phones over ADB. It brings over the Android features of axross (the Device window, Boot & Unlock,
Messages) and goes further. It adds screen mirroring and remote control, screen reading,
clipboard sync, network and DNS insight, and a certificate store view. All of these run through
axross-android-companion, extended. The tool is written fresh in Rust and borrows only ideas from
axross (Python). Every lesson from the axross 0.15.186 Android and Messages reviews is a
requirement here (section 12).

---

## 1. Goals and non-goals

**Goals**
- Several phones at once. Each is keyed by its ADB transport, never by "the phone".
- The GUI never hangs and never flashes. This is a strict project rule (section 9).
- Every phone feature has a path through ADB alone, without the companion, where Android allows
  one. The companion adds speed and features that ADB cannot give: video, gestures through
  accessibility, the UI tree with focus, clipboard, SMS and contacts, CA lists, and DNS.
- Destructive actions go through one gate: a typed serial plus a fresh identity check.
- Personal data (messages, numbers, clipboard, screen text, DNS names) never goes into a log.

**Non-goals (v1)**
- No transport of our own over the network. The phone is reached only through the ADB server,
  or `adb connect` and wireless pairing run by that server. The companion never gets INTERNET
  (but see section 4.5).
- No shell-uid server in the scrcpy style (`app_process` with SurfaceControl and
  InputManager). The user chose the companion with explicit opt-ins on the phone. Section 14
  lists the shell-uid server as an alternative that was considered.
- The tool never turns on phone-side opt-ins over ADB. The shell could run
  `settings put secure enabled_accessibility_services …` or `appops set … PROJECT_MEDIA allow`.
  The tool **must not**, because that would bypass the phone user's consent (section 8.4).
- No root exploits. Root is used only where the phone already has `su` (section 4.6).

---

## 2. Architecture

```
┌──────────────────────── axross-android-buddy (one process) ─────────────────────────┐
│ GUI thread (eframe/egui on wgpu)                                                      │
│   reads immutable snapshots, sends Commands, never blocks (section 9)                 │
│        ▲ Events (crossbeam channel) + ctx.request_repaint()        │ Commands         │
│        │                                                           ▼                  │
│ ┌─────────────── Hub ────────────────┐  ┌──────────── per device: DeviceWorker ─────┐ │
│ │ track-devices thread (1 socket)    │  │ owns DeviceKey + generation               │ │
│ │ Device list, generations,          │─▶│ job lanes: control (short cmds),          │ │
│ │ duplicate-serial detection         │  │ transfer (N sync conns), stream threads   │ │
│ └────────────────────────────────────┘  │ (logcat, shell, screen, companion r/w)    │ │
│                                         └───────────────┬───────────────────────────┘ │
│ buddy-adb (wire)  buddy-device (ops)  buddy-companion (protocol 2 + rev 3)  buddy-media │
└─────────────────────────────────────────────────────────┼─────────────────────────────┘
                                                          │ TCP 127.0.0.1:5037, one socket per service
                                                 adb server (platform-tools)
                                                          │ USB / adb-wifi
                                         adbd on the phone (uid 2000, shell)
                    ┌────────────────────┬────────────────┼──────────────┬─────────────┐
                 sync:              shell,v2:/exec:   localabstract:axross-companion   reboot:
              file manager          everything else    companion (peer uid 2000/0)
```

### 2.1 Workspace

| crate | what | depends on |
|---|---|---|
| `buddy-adb` | The ADB server host protocol (smart sockets), shell v2, exec, sync v1/v2 (STAT/STA2/LIST/LIS2/RECV/SEND), forward-free `localabstract:` streams, reboot and track-devices. Deadlines and cancellation are built into every call. No policy. | std only (+ `log`) |
| `buddy-device` | Typed operations on one device bound to `DeviceKey`: files, packages, permissions, logcat (binary format), props and device info, screenshot, input fallback, root detection, identity. Quoting lives here. | buddy-adb, regex-lite |
| `buddy-companion` | Companion protocol client: frames, strict JSON envelope, mutual HMAC handshake, request/response multiplexing, events, APK pin check, start-with-token, screen, input with the field token, clipboard, the notification mirror. (The outbox is `buddy-messages`.) | buddy-adb, ring, serde_json, uuid |
| `buddy-media` (P1) | Stream decode: H.264 (openh264, bundled source), JPEG (zune-jpeg through image), YUV→RGBA, MP4 writer for recordings. | openh264, image |
| `buddy-fastboot` (P3) | Fastboot through the platform `fastboot` binary (argv only, process group, journal). | std |
| `buddy-messages` | The outbox and the send rules: written before a send, leased per send, "?" for uncertain sends, "not sent" only on proof. | buddy-adb, buddy-companion, ring, serde_json |
| `buddy-modem` | The modem (4.7): AT links (the phone's `/dev/umts_router` through a shell relay as root, serial ports by termios/Win32), framing, the embedded research catalog and the risk gate, masking, parsers, telephony facts without root, SMS PDUs, USSD, a read-only devinfo report. | buddy-adb, buddy-device, miniz_oxide, serde_json, libc, windows-sys |
| `buddy-cert` | A minimal DER/X.509 reader for display, PEM, Android's CA file names, the phone's CA stores. | buddy-adb, buddy-device, ring |
| `buddy-cache` | The local cache (docs/CACHE.md): one SQLite file per phone, every row sealed with ChaCha20-Poly1305 under the phone's key, which only the OS keyring holds; the incremental sync of messages, contacts and calls. | buddy-messages, rusqlite (SQLite compiled in), ring, zbus / windows-sys / core-foundation |
| `buddy-rt` | The job runtime on std threads: hierarchical cancel and scopes (from buddy-adb), deadlines, the scheduler (classes, per-phone limits, an Interactive reserve, idempotency keys) and its worker pool. | buddy-adb, crossbeam-channel |
| `buddy-term` | The shell's VT/xterm emulator (0.3.0, docs/SHELL.md): parser, screens, scrollback, selection, search, key/mouse/paste encoders. No I/O. | unicode-width |
| `axross-android-buddy` | The program: egui shell, Hub, DeviceWorkers, job runtime, settings, all panes. | everything above, eframe |
| `buddy-fake` (dev) | Fake adb server and fake phone: an in-process threaded TCP server that speaks the host protocol, with a virtual file system, packages, logcat, props and a fake companion. It has hostile modes. | buddy-adb types |

There is no async runtime. Each long-lived stream gets a thread, and short commands run on a
small pool. Blocking I/O always has deadlines (section 3.3). The reason is the same as in
axross: deadlines and cancellation are easiest to prove with plain threads, and the thread
count is small (about 10 threads per phone).

### 2.2 Device identity

- **DeviceKey** = `(serial, transport_id)` from `host:devices-l`, plus a `generation: u64` that
  the Hub bumps on any change: the device appears or disappears, its transport_id or state
  changes, or it goes between `device`, `recovery`, `sideload` and `bootloader`.
- Every service is opened with **`host:transport-id:<id>`**, never `host:transport:<serial>`.
  Two phones with the same serial therefore cannot be mixed up (A1:H1). Both rows are shown
  with a "duplicate serial" badge, and destructive actions are disabled on both.
- Placeholder serials (`0123456789ABCDEF`, `unknown`, an empty serial, …) are flagged and never
  key stored data. Per-phone stores (outbox, settings) are keyed by the companion store id, or
  by a SHA-256 of `android_id` plus the serial.
- **Identity snapshot** for gated actions: `{serial, transport_id, generation, ro.serialno,
  ro.product.device, ro.build.fingerprint, /proc/sys/kernel/random/boot_id}`. Fastboot uses
  `{serial, usb path, generation, product, serialno, is-userspace, unlocked, current-slot}`.
  The snapshot is taken **when the question opens** (read on a worker; yes stays off until it
  is there - review 1, L13), and scanning pauses while it is open. It is re-read on the worker
  right before execution, with the device-list check last. Any mismatch means nothing runs
  (section 8.5).
- Labels use the shortest serial prefix that is unique among the listed phones (or head…tail).
  The full serial is in the tooltip and in every dialog.

---

## 3. The ADB layer (`buddy-adb`)

### 3.1 Decision: our own wire implementation, through the adb server

Crates considered (checked on crates.io, 2026-11-30):
- `adb_client` 4.0.0 (updated 2026-11-16, pure Rust, server and USB paths) — maintained. Not
  chosen for v1, for three reasons. Its dependency tree (RSA, USB, mDNS, …) would all have to
  pass the supply-chain gate with reviewed baselines. Its timeout and cancellation model is not
  the one our freeze rule needs. And the parts we need from the host protocol are small (about
  1.5k lines).
- `mozdevice` 0.5.5 / `forensic-adb` 0.8.1 — Firefox-oriented. `forensic-adb` is on tokio.
  Neither binds by transport_id.

So `buddy-adb` speaks the **adb server's host protocol** itself. That is what axross does on its
preferred path. The direct-USB path (our own ADB-over-USB with RSA auth, through `nusb`) is a
later option (P8 / open decision D3). Until then the user needs Android platform-tools: the
adb server and `fastboot`.

### 3.2 Protocol facts the implementation relies on

- **Server address.** `127.0.0.1:5037`. `ANDROID_ADB_SERVER_PORT` and `ADB_SERVER_SOCKET=tcp:…`
  are honoured **only for loopback**; anything else is refused with a clear error. HTTP proxies
  are never used.
- **Request:** 4 hex digits (exact `[0-9A-Fa-f]{4}`) of length, then the text. The text is at
  most 1024 bytes for paths in sync and at most 64 KiB for host requests. **Answer:** `OKAY`,
  or `FAIL` + 4 hex + message. The message is cut to 300 characters and cleaned of control and
  bidi characters before it is shown.
- **Host services:** `host:version`, `host:devices-l`, `host:track-devices-l` (one long-lived
  socket, length-prefixed snapshots; axross only polled), `host-transport-id:<id>:features`,
  `host:connect:<addr>`, `host:disconnect:<addr>`, `host:pair:<code>:<addr>`,
  `host:mdns:check`, `host:mdns:services` (wireless debugging, 0.2.0: crates/buddy-adb/src/wifi.rs;
  the device services `tcpip:<port>` and `usb:` for `adb tcpip`).
- **Device services** after `host:transport-id:<id>` + OKAY:
  - `shell,v2,raw:<cmd>` — the shell protocol v2. Packets are `id:u8 | len:u32 LE | data`:
    0 stdin, 1 stdout, 2 stderr, 3 exit (1 byte), 4 close-stdin, 5 window-size. We get a real
    exit code and separate stderr with no echo marker. It is used when the device has the
    `shell_v2` feature (Android 7+).
  - `shell:<cmd>` (fallback for Android < 7): exit status through
    `; echo __BUDDY_RC_<128-bit hex>__ $?`, found by searching from the end.
  - `exec:<cmd>` — binary-clean stdout (for `screencap -p`, `logcat -B`, `tar`).
  - `sync:` — see below.
  - `localabstract:<name>` — the companion's socket, as a stream through the server.
    **No `adb forward`**, so no TCP port is ever opened on the PC (section 8.1).
  - `reboot:` / `reboot:bootloader|recovery|fastboot|sideload|sideload-auto-reboot` —
    the target comes from an enum.
- **Sync** (one `sync:` connection, sequential requests, pipelined where safe):
  - `STAT` (v1 `<3I` mode/size/mtime; mode 0 = ENOENT). With the `stat_v2` feature, `STA2` and
    `LST2` give `<IQQIIIIQqqq>` (error, dev, ino, mode, nlink, uid, gid, size64,
    atime, mtime, ctime).
  - `LIST`/`LIS2` (`DENT`/`DNT2` … `DONE`).
  - `RECV` → `DATA`(≤64 KiB)… `DONE`, or `FAIL`.
  - `SEND "<path>,<mode>"` → `DATA`… `DONE <mtime>` → `OKAY`/`FAIL`.
  - `QUIT`.
  - The 4-byte reply id is checked on **every** reply (A1:L4). Paths are at most 1024 bytes, and
    adbd's FAIL answers to STA2 and LST2 are handled.
  - `SND2`/`RCV2` with compression are P2 (we have no brotli, lz4 or zstd crate yet).
- **Paths are bytes.** Remote paths are `Vec<u8>`. They are shown with lossy UTF-8 and the
  control and bidi characters made visible. They are used as raw bytes. Names with newlines,
  spaces or invalid UTF-8 round-trip exactly, because the file manager lists **only through
  `LIS2`/`LIST`**. It never parses `ls` output (axross had to drop such names).

### 3.3 Deadlines, cancellation, isolation

- Every call takes a `Deadline` (wall-clock `Instant`) and a `Cancel` (an `Arc<AtomicBool>`).
  Sockets get `set_read_timeout`/`set_write_timeout` slices of at most 250 ms. The deadline and
  the cancel flag are checked **after every slice and every chunk**. A trickling peer (1 byte/s)
  therefore cannot stretch a 3 s command (A4:R4-L6).
- Defaults: connect to the server 2 s; host query 5 s; short command 15 s; `pm install`, `rm -r`
  and `mv` 3600 s; transfers have no overall limit but a **progress deadline** (60 s without a
  byte means failure); the companion handshake 10 s; companion requests 30 s.
- **One TCP connection per service**, as the adb server is built. A timeout or cancel closes that
  socket only. It can never take down another stream (A1:H4). Every parse error after the first
  header byte closes that socket and never re-synchronises (A1:M2).
- Bounded buffers everywhere. A shell answer is capped at 64 MiB, a FAIL text at 64 KiB, and
  track-devices snapshots at 256 lines × 1 KiB. Readers never block on a consumer: output goes
  through a bounded channel with drop-or-close policies chosen per stream (M1:H5).

### 3.4 Shell quoting (the security core)

- **Argv only.** `buddy-device` builds commands from `&[Arg]`. Each argument is single-quoted
  (`'` → `'\''`). Arguments with NUL are refused. CR, LF and other C0 controls are refused in
  commands, except where a byte path must pass through the shell. There a path goes in through
  `"$(printf '%b' '<octal-escaped>')"`, or better, is avoided. Paths starting with `-` get `./`
  or a preceding `--`.
- Fixed command tables: reboot targets, package flags and permission verbs are enums. Packages,
  permissions, property names and tags are checked against strict patterns (as axross
  `adb_device.py:121-160`).
- Output hygiene: every string from the phone goes through `clean_display()` before it is
  drawn. That removes C0/C1, bidi overrides and isolates, tag characters and lone surrogates,
  and caps the length. The raw bytes stay in the model.
- Property tests (our own seeded random loop; no proptest offline): a fake shell parser
  round-trips random byte strings through the quoting.

### 3.5 Fast file transfer

- **Pipelining**, as in axross: `stat_many`, `pull_many` and `push_many` send many sync requests
  back-to-back on one `sync:` connection. A FAIL ends the service, so the rest goes on a new
  connection.
- **Parallel lanes:** a transfer job uses up to N (default 4) `sync:` connections. Large files
  go one per lane; small files are batched per lane.
- **Tar fast path (P2)** for trees of many small files: `exec:tar -cf - -C <dir> -- <names>`
  streams to our own minimal ustar/pax reader (pull). Push uses `exec:tar -xf - -C <dir>`. It is
  used only when toybox tar is present and the names round-trip.
- **Sync mode** (P2): compare size + mtime (STA2), with an optional SHA-256 through the phone's
  `sha256sum` for "verify".
- **Atomic upload:** push to `.<name>.buddy-part-<hex>`, then `mv -f -- part final` behind a
  guard that refuses a directory in the target's place.
- **Commands with many paths** (renames, `mkdir -p`, `rm -rf`, `readlink -f`) are cut by
  bytes: 12 KiB per command, 3 KiB for an adbd before Android 7 (no `shell_v2`), which takes
  service names of 4096 bytes at most; a single longer command is refused before it is sent
  (review 1, H4/L11). Work that spans connections asks the server for the transport's serial
  before each one (`host-transport-id:N:get-serialno`): after a server restart an id may lead to
  another phone (M6). A transfer takes at most a million entries; a listing at most 32 MiB.
- **Local names:** Windows device names (`CON`, `aux.txt`, `COM1`, ...) get a `_`; names that
  are one name on this computer (mapped, or differing in case on Windows and macOS) get
  ` (2)`, ` (3)`; folder sync refuses such pairs (L5).
- Head reads for previews (`RECV`, stopped after N bytes).

---

## 4. Features and how each is built

The **ADB** column works with no companion. The **Companion** column needs the extended
companion (section 5).

### 4.1 Screen and remote control

| function | ADB only | Companion (rev 3) |
|---|---|---|
| Screenshot | `exec:screencap -p` (PNG checked: IHDR, ≤ 12 MiB) — **v1 skeleton** | a still from the stream |
| Live view | "slow mirror": a screencap loop at 1–3 fps | `screen.start`: MediaProjection → MediaCodec H.264 (or a JPEG fallback) on a dedicated session |
| Click / swipe / long press | `input tap/swipe` through a **kept shell** (one `shell,v2` reading lines; a random marker per command, as axross KeptShell) | `input.tap/swipe/long_press` → AccessibilityService `dispatchGesture` |
| Keys | `input keyevent <code>` (kept shell) | `input.global` for back, home, recents, notifications, quick settings, power dialog, lock, screenshot; other keys use ADB (accessibility cannot inject key events) |
| Typing / paste | `input text` (ASCII only, slow) | `input.focus` (a token bound to the field's node, app and conversation), then `input.text` with that token (ACTION_SET_TEXT, set or append) and `input.enter`; refused (`focus_changed`) once another field, app or chat is in front. Paste goes the same way; `clipboard.set` + the paste key only without the text path |
| Clipboard PC→phone | — | `clipboard.set` |
| Clipboard phone→PC | — | `clipboard.get` (revision 4, `clipboard_read` switch): the PC user asks; the buddy starts the companion's `ClipboardReadActivity` from the shell (only the app in front may read the clipboard); sensitive clips answer `sensitive`, never their content (5.6) |
| Recording | `screenrecord` (≤ 180 s, to /sdcard, then pull and delete) | the stream written to MP4 by our own muxer (no re-encode) |
| Read the screen | `exec:uiautomator dump /dev/tty` (XML, slow, fails on animations) | `ui.tree`: windows → nodes (class, text, description, hint, view id, bounds, flags); **password fields never give text** |

**Input on a slow phone (0.2.2).** Input keeps its order and is never lost on the way: what
the link's queue has no room for waits in the window (and is counted there); text that waits
is joined into one piece. Each piece is checked against the window in front (never the
companion's own screen; a look that does not come within its time is "not known" and nothing
goes) and against its age when it is about to be done: a piece of a typing run already bound to
its field (the companion checks it against that field) may be up to 5 s old, everything else -
the first piece after a tap, taps, keys, swipes, a HID key report with keys down - 1 s; older
is dropped and said, never done late. Part of the wait is the phone's, not the input's, and is
not counted as its age - at most 1.5 s of it in all: the link's own looks by `dumpsys` meanwhile
(up to 1.5 s each, a slow phone's), also where the companion's look failed and `dumpsys` was
asked instead; and the wait behind a touch held for its look (up to 2 s) - for the touch's own
stroke only where that look began after the touch was made, for what came behind it (typing,
keys, taps) only where that look was by `dumpsys`, and for each input only its own wait behind
the hold. So an input is sent at most 1 s + 1.5 s = 2.5 s after it was made; a piece of a typing
run already bound to its field through the companion at most 5 s + 1.5 s = 6.5 s (the companion
checks it against that field, so it lands nowhere else). The injection's own time on the phone
comes on top. Why `dumpsys` is credited: without it a phone whose look takes over about 1 s
loses the typing after every click - not because its look is fresher (it samples the window at
some unknown point while it runs). The exposure, plainly: on such a slow phone the first typing
after a click, and the click, can be done up to 2.5 s after they were made (before, up to 1 s),
possibly into an app that came to the front in between; the companion's own screen is refused
whenever the look saw it. The companion's `window.foreground` look is never counted as the
phone's: there the first typing after a click keeps its own 1 s. A dropped or refused piece, tap or key holds the typing
after it (its Enter too), with or without the companion and in the fast mode, until the user
acts on the view again. A touch as it happens (the fast mode, `input.touch`) is held until a
fresh look at the window in front says it may go. The view reports input to picture by stage.

Coordinates: the client keeps the stream's `(width, height, rotation)` from `screen.format`. It
maps a click on the scaled texture to display pixels. Input is sent in display pixels of the
current rotation.

### 4.2 File manager

- Two panes, PC | phone, each with its own path bar, list, history and bookmarks. Phone
  bookmarks are `/sdcard`, `/sdcard/Download`, `/sdcard/DCIM` and `/data/local/tmp`.
- **The PC pane lists on a worker too.** `read_dir` and `metadata` can hang on network mounts
  (section 9).
- Copy both ways with buttons, keys (F5 copy, F6 move, F7 mkdir, F8 delete, as in axross and
  commanders) and **drag and drop**:
  - between the panes inside the window, with egui's drag-and-drop payloads;
  - from the OS into the window, with `RawInput::dropped_files`, on Linux X11, Windows and
    macOS. winit 0.30 gives no position for such a drop, so the pane asks where the files
    go (the phone's folder or this computer's); under Wayland winit takes no drop from the
    desktop at all (the pane says so: use the PC pane, or X11).
  - Dragging out to the OS is not possible with winit 0.30. Document it and offer "Save to…"
    instead (open decision D7).
- A transfer queue: per-job progress, speed and ETA, cancel per job, a result report. The
  conflict rule is chosen in the toolbar (skip, overwrite, rename, newer only) and holds for the
  whole job; "overwrite" lasts the session only, each start is back at "skip".
- Previews on a worker:
  - images by sniffed magic only (jpeg, png, gif, webp, bmp; ≤ 12 MP, ≤ 32 MiB read);
  - text up to 256 KiB, with long lines cut for layout;
  - a hex view of the first 4 KiB;
  - APK: package and version from `pm` once installed, otherwise from the file name only (P2).
- Delete on the phone: a confirmation that names the phone, the count and the total size (gate
  class B, section 8.5). Never `rm -rf /`-like targets: the paths `/`, `/sdcard`, `/data` and
  `/system`, every storage root and its aliases (`/storage/self/primary`, `/mnt/sdcard`,
  `/storage/<sd card>`, `/data/media/0`, the mount views `/mnt/user/<n>/emulated/<n>`,
  `/mnt/runtime/*/emulated/<n>`, ...) are refused as delete roots - checked on the path as
  given, on the phone's own `readlink -f` of it (L6), and by identity (`stat -L -c %d:%i`
  against the storage's and the system's roots: 012-security L2). Every copy, move and delete
  goes through one resolve-and-guard step (`files::check_removable`, `files::resolve`; on this
  computer dev+inode, on Windows the canonical path).
- A phone listed without a usable serial (`(no serial number)`, a serial with spaces) is shown
  as such and never opened (L7).
- **The file editor (0.3.0, docs/FILES.md "Edit files")**: a phone's file in hex, ASCII and UTF-8
  views of one buffer (`src/editbuf.rs`: undo/redo, the hex and text forms, the search, the text
  codec that keeps invalid UTF-8 as marker characters, CRLF and a BOM byte for byte;
  `src/ui/editor.rs`: the views, painting visible rows only). The phone's side is
  `buddy_device::edit`: read whole up to 16 MiB (sync `RECV`), larger files read-only a page of
  1 MiB at a time (`dd` through `exec:`); a save compares size, time and the phone's SHA-256 with
  the version opened, writes `.<name>.buddy-edit-<hex>` beside the file (sync `SEND`, its mode),
  checks its size and SHA-256 on the phone, keeps owner and mode where allowed, looks at the file
  once more and renames with `mv -f` (one `rename(2)`); a new file is the same with `mv -n`. Root
  (`su -c`, a checked private copy in `/data/local/tmp` first) only on the user's explicit choice
  per file. Every job runs on a worker (`src/fileedit.rs`); a search runs on a snapshot (`Arc`).

### 4.3 Apps and system

- **Apps:** `pm list packages -U --show-versioncode -f [-3|-s|-d]`. The flags fall back on
  "unknown option". The list is joined with `-d` and `-s` for disabled and system badges. Details
  are parsed lazily from `dumpsys package <pkg>`, with a duplicate-section check because a
  versionName can imitate dumpsys lines.
  - Labels and icons come from the companion (`apps.list`, P3) because pm has no labels.
  - **Install:** a regular file opened with O_NOFOLLOW, the `PK\x03\x04` magic, ≤ 4 GiB, and a
    refusal if the file grows while sending. It is streamed with
    `exec:cmd package install -S <size> [-r] [-d] [-g] [-t]` on stdin, with no temp file on the
    phone. On older phones it is pushed to `/data/local/tmp/buddy-<hex>.apk`, then `pm install`,
    then `rm -f`. Split APKs and XAPK/APKS go through `install-create/-write/-commit` sessions
    (P3).
  - **Uninstall** (gate B), always `pm uninstall --user <current user>` (`am get-current-user`):
    other users and a work profile keep the app, and the question names them; for a system app
    the question explains that it can be undone with `cmd package install-existing --user <n>`
    (review 1, M8). An install with "allow older version" asks first (gate B). An install of
    an app that is installed already (0.2.2, `src/install_check.rs`) is compared first - the
    APK's manifest and signing block (read in place, on the phone with `dd`) against the
    installed app's version (dumpsys), APK SHA-256s (`sha256sum`) and signing block - and so is
    Android's refusal for that reason; what can't simply go on is asked (gate B): reinstall the
    same file, update in place, allow older, or uninstall (`--user <current user>`, the APKs
    backed up first unless unticked, the backup checked against the phone's SHA-256) and
    install. Before an uninstall the new APK's signature (read as the file is read: its end record,
    signing block and one 1 MiB chunk at a time; no v2/v3 block: a v1 signature, and then a
    targetSdk under 30 on Android 11+, or refused unsigned), testOnly (refused), a targetSdk
    under 23 on Android 14+ (refused), minSdk and ABIs are checked; the APKs are copied to a
    folder of their own under /data/local/tmp and each copy's SHA-256 there compared with the
    checked file; after the backup and the uninstall a new install is made from those copies
    (no session is kept across the uninstall) and they are removed. Never a system app's
    uninstall, never one another user has (users from `pm list users`), nor where the users
    don't read; the answer is carried out only once the installed app and the APK (where it
    read) are the same as when asked. Its confirm arms 0.7 s after the question shows, for a
    press that began after that (no double click answers two questions). Clear data
    (`pm clear`, gate B). Disable/enable (`pm disable-user`/`enable`). Force stop.
  - **Several apps** (`src/appbatch.rs`): the list picks several (Ctrl/Shift-click, Ctrl+A over
    the apps shown; what the search hides is no longer picked). **Uninstall of several** (gate
    B): the apps are read on a worker first (`am get-current-user` once, `dumpsys package`
    each), then one question names the phone and every app - version, user or system app, the
    other users or profiles that keep it; it says each app's data is deleted for the current
    user. System apps are listed apart, left out unless ticked; an app whose details don't
    read, or that the current user doesn't have, is left out and named. The backup of each
    app's APKs (on by default) is checked against the phone's SHA-256 before that app's
    uninstall; a failed backup leaves the app installed. The confirm arms as a held install's
    (0.7 s, a fresh press) and one such job runs per phone at a time. The job checks the
    phone's identity first, then does one app after another (`pm uninstall --user <n>`), a row
    per app; Stop ends it before the next app; the summary names what was uninstalled, failed
    or not done; a Stop that came while an app's backup ran leaves that app installed. Only
    the phone it was asked on. One app's Uninstall… is a batch of one (the same question,
    backup and armed confirm). The dwell holds for every input and for the question's own
    controls; once armed a pointer click counts for a press begun after arming, Enter or Space
    for a key pressed after arming (not a repeat), and an AccessKit click as it comes. **Install of several:** APKs, folders and a
    base with its splits from the browser, a drop or Files → Install on Android are split into
    apps on the worker (`ops::units`: on this computer by each APK's manifest package, a base
    and its splits one session, two bases of one app each their own; unreadable ones and a
    phone's read in place with `dd`, at most 16, else by name; a folder's APKs grouped the same way; two bases of one app refused as a whole ("pick one"); anything else is left and said; unread ones grouped by name only where one plain name has split-named ones with it, else alone), each app
    through the same check as one install (held ones asked one after another, Skip all), one
    job with a row per app, Stop, and a summary.
  - **Backup:** `pm path` → pull every split into `<pkg>-<versionCode>/` with a `meta.json`
    (versionCode, versionName, SHA-256 per file, installer). App data:
    `adb backup` is a no-op on modern Android, so it is not offered. With root, a tar of
    `/data/data/<pkg>` is offered with a warning (P3).
  - **Permissions:** runtime permissions with granted state and flags from dumpsys;
    `pm grant`/`pm revoke`, then read back. AppOps through `appops get/set` (P3).
- **Logcat:**
  - `exec:logcat -B [-T <n>] [-b main,system,crash,events]` gives the binary format
    (`logger_entry` v4: len, hdr_size, pid, tid, sec, nsec, lid, uid; payload prio, tag\0,
    msg\0). There is **no line parsing**, so embedded newlines cannot forge entries.
  - The buffer is a ring of 200k entries. Filters: level, buffer, tag, pid or package (uid
    through `pm list packages -U`), and text or **regex via `regex-lite`**, which runs in linear
    time and so is immune to ReDoS (A1:H3).
  - Search is debounced by 200 ms and runs on a worker over a snapshot. Results are indices.
  - Display: virtualized rows (`show_rows`). Long lines are cut for layout at 2,000 chars, with
    the full line in the detail pane. Text is cleaned of controls and bidi characters. Lines are
    added in batches with a per-frame budget (section 9).
  - Pause, clear, and save (from the model, never from the widget).
- **Device info:**
  - props from one `getprop` (parsed with an order check), or per key with random separators;
  - Android version and SDK, security patch, fingerprint, ABI;
  - battery from `dumpsys battery`;
  - storage from `df -k /data /storage/emulated/0`;
  - memory from `/proc/meminfo`;
  - display from `wm size` and `wm density`;
  - uptime;
  - verified boot and lock state (`ro.boot.verifiedbootstate`, `ro.boot.flash.locked`,
    `sys.oem_unlock_allowed`);
  - root (section 4.6);
  - the companion's version and state.
  - The IMEI is not read by default. It is shown on request, as axross does (P3).
- **Shell:**
  - v1 is a line console. Each command is its own `shell,v2,raw:` with separate stdout and
    stderr, an exit code, a cancel (closes the stream) and history. Output is cleaned of ANSI
    and capped.
  - P3 adds an interactive PTY (`shell,v2,pty:` with window-size packets) and a small VT
    emulator.
- **Reboots:** system, bootloader, recovery, fastbootd and sideload, through `reboot:` (gate C:
  confirm, naming the phone). A dropped connection right after counts as success.
- **Fastboot (P3):** the platform `fastboot`, found by an absolute path (setting, then PATH, then
  SDK folders; on Windows never the current directory). Argv only, always `-s <serial>`, run in
  its own process group with CREATE_NO_WINDOW on Windows. Output is capped and cleaned.
  - Commands: getvar, reboot targets, set_active, flash (slot a, b or all), boot, erase, format,
    `flashing (un)lock[_critical]`, `oem (un)lock`, and `adb sideload`.
  - Image checks: a regular file of at least 512 B; not a ZIP; a valid sparse header, and never
    a sparse image for a boot-type partition (boot, init_boot, vendor_boot, vendor_kernel_boot,
    recovery, dtbo, vbmeta*); not larger than the partition, whose size is the slot's on an A/B
    phone (`partition-size:<p>_<slot>`; an unknown size is a warning); the magic of every
    allow-listed partition (boot header, vendor boot header, DT table, AVB0, an ext4/EROFS/F2FS
    file system) as warnings (review 1, M7). A stamp (size, mtime_ns, inode, dev) is re-checked
    right before running.
  - Identity: every variable of the first read must be there again and equal (one missing is a
    change); serials that `fastboot -s` would take as `usb:`, `tcp:` or `udp:` targets are never
    used (review 1, L13). Locking the bootloader says that the phone erases all its data.
  - **Destructive runs** go through a watchdog wrapper with a journal (0600 files in a 0700
    folder; an end mark with a random token). Quitting during a flash asks, and the default is
    "Keep waiting". The journal is reported at the next start.
  - **Typed serial** for erase and format, every lock or unlock, flashing outside the
    allow-list, both slots, and image warnings (as axross).

### 4.4 Messages and contacts (companion protocol 2)

These are taken over from axross with its fixes built in from the start:
- threads, messages (cursor paging), search, contacts and photos, MMS parts (images decoded on a
  worker, sniffed formats only, pixel cap), mark read and delete (default SMS app), export and
  restore (paced by `window`/`backup.ack`).
- **Send:**
  1. A `client_ref` (UUID v4, made once at Send).
  2. The send is **written to the outbox first**: one file per send, atomic (temp, fsync,
     rename, dir fsync), 0600 in a 0700 folder. **A send not on disk does not go.**
  3. Then `sms.send`.
  - Per-recipient states: pending, sent, delivered, failed, unknown, unsent.
  - **"Not sent" only on proof:** an explicit error answer, zero bytes written, or `not_found`
    by `client_ref` with the same `store` and `dropped_through < next_id` of the session's
    `hello` (clock-free), seen twice at least 3 s apart. Everything else is "unknown", which
    keeps its text and a lasting notice.
  - Status events are matched by `client_ref`. Early events are buffered.
  - Every send path (new, reply, send again) goes through **one confirmation chokepoint**. There
    is no "send again" for MMS. Cancel is checked before the write, and closing the window
    cancels queued sends.
  - **Decided on disk (review 1, H2/H3/M9/M10):** every decision (check, send again, an event's
    write) is taken under the send's lease on the copy read from disk right then, never on one
    held in memory; a send with that `client_ref` on disk that is not proven "not sent" is
    never handed over again. The `client_ref` is made when the question opens, so the same yes
    twice is one send; Send stays off while one is being written. A send belongs to the
    companion send store it was made with: another phone never sends or checks it. One process
    serves an outbox (`owner.lock`); another window gets a view only. The outbox folder is keyed
    by the serial and `android_id`; sending is off for placeholder serials and while another
    device has the same serial. The not-found gap is measured on the monotonic clock in memory
    only. Done sends older than 30 days, old tombstones and orphaned lease files are tidied.
- One reconnect supervisor per phone. "Connected" is shown only while a reader runs.
- A privacy mode (global, persisted) masks numbers, names and text in the Messages tab and the
  live view's notification mirror (and makes the live view's text fields password fields),
  their tooltips and accessible names included. The device's model and serial elsewhere are
  not masked.

### 4.5 Network and DNS

Two sources, chosen for safety (decision D5 in section 14):

**A. Passive through ADB (P5, no companion, no phone-side change)**
- Connections: `/proc/net/{tcp,tcp6,udp,udp6}`, readable by the shell uid on current Android.
  Where it is not readable, `ss -tunap` / `netstat` (toybox) are fallbacks. Each row is mapped
  to a uid, then to packages (`pm list packages -U`). It is refreshed every 2 s while the pane is
  visible.
- Interfaces and routes (`ip addr`, `ip route`), active networks, VPN and Private DNS mode
  (`dumpsys connectivity`, `settings get global private_dns_mode` / `private_dns_specifier`),
  resolver statistics (`dumpsys dnsresolver`: servers and success counts, no names), and per-uid
  traffic (`dumpsys netstats` / `/proc/net/xt_qtaguid` where present).
- This shows **who talks to which IP:port**. It cannot show DNS names. Reverse DNS on the PC is
  off by default: looking up the phone's peers from the PC would leak them to the PC's resolver.

**B. DNS observer, opt-in on the phone (P5, separate APK recommended)**
- A `VpnService` that routes **only DNS**:
  - It sets a private virtual resolver address (for example `10.111.222.1`/32, and an IPv6 ULA)
    as the VPN's DNS server and adds a route only for that address.
  - All other traffic keeps the normal route. The VPN is **not** a default route, so it never
    carries, sees or blocks other traffic.
- Each query read from the TUN is parsed, logged into an in-memory ring (2,000 entries), and
  forwarded **from the phone** to the network's own DNS server (from `LinkProperties` of the
  underlying network) through a `protect()`ed UDP socket. The answer goes back into the TUN.
  Nothing is routed off the phone in any other way, and nothing is sent to the PC except over
  the ADB session.
- Events to the client: `net.dns.query {time, uid, package, qname, qtype, rcode, answers}`. The
  uid comes from `ConnectivityManager.getConnectionOwnerUid` (API 29+).
- **Why a separate APK** (`axross-android-companion-dns`): forwarding needs the `INTERNET`
  permission. The SMS companion's core guarantee is "no network permission", enforced by
  `check_manifest.py` and in CI. A second app keeps that guarantee intact. The alternative is
  one APK with INTERNET and the observer disabled until switched on (decision D5).
- **Privacy implications (go into the README and the opt-in screen):**
  - DNS names reveal browsing, apps and contacts' services. The log is in memory only (phone
    and PC), never written to disk unless the user saves it, and cleared when observing stops.
  - The phone user must accept Android's VPN consent dialog. Android then shows its key icon,
    and we show a persistent notification "DNS observer on — Stop".
  - Only one VPN can run, so starting the observer **replaces any VPN the user has** (corporate
    or privacy VPN). We warn before that and refuse when Always-on VPN is set.
  - Blind spots, stated in the UI: Private DNS (DoT) in strict mode, apps with their own DoH
    (Chrome, Firefox), and hard-coded resolvers bypass the observer. In "automatic" mode
    Android may use DoT to our virtual resolver, so we refuse port 853 and Android falls back.
  - Root alternative: `tcpdump` (if present) through `su` (P5, warning shown).

### 4.6 Certificate store

- **List** (companion `certs.list`, no permission needed): `KeyStore.getInstance("AndroidCAStore")`
  aliases `system:*` and `user:*`, as DER (blobs). Subject, issuer, validity and SHA-256 are
  parsed on the PC with our own minimal DER reader (no x509 crate yet), or `x509-parser` after a
  review. ADB-only fallback: `/system/etc/security/cacerts` and
  `/apex/com.android.conscrypt/cacerts` are readable by the shell. User certificates
  (`/data/misc/user/0/cacerts-added`) need root.
- **Add a user CA:**
  - Android 11+ refuses CA installs through `KeyChain.createInstallIntent`. So we push the PEM
    or DER to `/sdcard/Download/<name>.crt` and open Settings
    (`am start -a android.settings.SECURITY_SETTINGS`; the per-vendor deep link
    `com.android.settings/.security.InstallCaCertificateWarning` where it exists).
  - A guided panel tells the user the taps ("Encryption & credentials → Install a certificate
    → CA certificate").
  - On Android ≤ 10 the companion can fire `KeyChain.createInstallIntent()` with the bytes
    (`certs.install`), and the user confirms on the phone.
  - Afterwards the list is re-read and the result is shown.
- **Remove a user CA:** only the user can do it, in Settings → Trusted credentials → User. We
  open that screen (`com.android.settings.TRUSTED_CREDENTIALS_USER`) and highlight the
  fingerprint to look for.
- **System store (root only, offered only when root is detected):**
  - Root detection: `su -c id -u`, plus `id -u` of the adb
    shell (an `adbd` running as root on userdebug builds). It is shown in Device info.
  - Mode 1, **until reboot (default)**: a tmpfs copy of the cacerts folder plus the new cert
    (named `<subject_hash_old>.<n>`, the first free `n`: a CA with the same subject hash is
    never replaced, and a byte-identical one means nothing to do), bind-mounted over
    `/system/etc/security/cacerts`. On Android 14+ it is bind-mounted over
    `/apex/com.android.conscrypt/cacerts` in every relevant mount namespace (zygote,
    webview_zygote, their children and grandchildren through `nsenter`), the known technique,
    with SELinux contexts copied.
  - **Atomic (review 1, H1):** the complete new store is prepared in a staging tmpfs
    (`mode=755`) and checked - the file count, every file's checksum, every SELinux label
    (copied from the original with `chcon`; a failure stops it) - before anything is mounted
    over the store. The store is then switched by bind mounts; the store is read back after
    the switch, also in zygote's namespace. Any failure after the switch, or a signal, unmounts
    again, reads the original store back and reports it as checked; when that check fails the
    user is told the store may be changed and to restart the phone. A hangup (the program
    quits, the cable is pulled) does not stop the script. The script cleans up its work folder
    itself (never `rm -r`). Quitting the program while it runs asks first. The result names
    what is active: the file, the folders and their counts, the zygotes, and running apps
    rebound or missed.
  - Mode 2, persistent: not done by the tool. It gives instructions for a Magisk/KernelSU
    module.
  - **Warnings:** a system CA can intercept all TLS on the phone, it is effective for every app,
    and it disappears on reboot (mode 1). The phone's serial must be typed (gate A), and an
    identity check runs.

---

### 4.7 Modem and AT commands (`buddy-modem`, the Modem tab)

From the user's own research project (pixel-at-tool and its firmware analysis of the Pixel 6-8
Shannon modems):

- **Without root:** operator, technology (2G-5G NR, NSA), roaming, SIM state, signal (RSRP, RSRQ,
  SINR, RSSI, the NR SS values), serving and neighbour cells (cell id, TAC/LAC, PCI, EARFCN/
  NR-ARFCN, band) from `dumpsys telephony.registry` and `gsm.*` properties, and the companion's
  `telephony.info` (protocol 2 revision 5, TelephonyManager; no location permission, so no cell
  identities from there). Read every 2 s while the tab is shown; a signal history graph in the
  theme's tokens.
- **The AT channel on the phone:** `/dev/umts_router` only (IPC_RAW, EXYNOS_CH_ID_BT_DUN), as
  root. **Decision:** no prebuilt `atctl` is pushed (no reproducible build the supply-chain gate
  could check, and root code left on the phone); the phone runs a fixed relay of its own shell
  (mksh, toybox `cat`) over one `exec:` stream - it checks the node, refuses when another process
  has it open (one receive queue per channel), opens it once and copies both ways. Framing,
  final result codes, total and idle deadlines, one command at a time and unsolicited codes are
  `buddy_modem::frame` on the PC, by the research tool's rules. Never `/dev/umts_ipc*`,
  `/dev/umts_dm0`, `/dev/oem_ipc*`. The transport per model (`buddy_modem::pixel`, the table in
  docs/MODEM.md): the codename (`ro.product.device`) picks the row, `ro.soc.model` /
  `ro.board.platform` give the Tensor generation, and the baseband version
  (`gsm.version.baseband`: `g5123b-`, `g5300q-`, `g5400`, `g7250-`, ...) names the modem chip and
  wins over the row. Tensor G1-G3 with Exynos 5123/5300: supported (confirmed). Tensor G4
  (Exynos 5400; the 9a 5300): expected, "unverified", tried only when asked. Tensor G5
  (MediaTek), the Qualcomm Pixels (QMI) and the Pixel Tablet (no modem): not supported, each with
  its reason. Another phone with the node is "unverified". Android 10-17. Root is looked for
  without asking (`id -u`, `which su`; `su` itself runs only at Connect): without it the tab says
  the AT terminal needs root (Magisk) and the Radio view is what works.
- **Serial modems on this computer:** `/dev/ttyACM*`, `/dev/ttyUSB*`, `/dev/cu.*`, `COMn`, raw
  termios / Win32 (libc and windows-sys, already in the lock), exclusive; vendor presets
  (3GPP 27.007/27.005, Quectel, Sierra, Huawei, MediaTek, Google) - reads only.
- **The catalog:** the research tool's 1,269 commands embedded as a deterministic raw-deflate
  resource (`crates/buddy-modem/data/`), searched on a worker; risk classes, evidence levels
  A/B/C/D/T, arguments, firmware syntax, long descriptions, code references; the profiles
  overview, radio, hardware, privacy; a user's catalog file in the research tool's TSV format.
- **The gate:** read-only runs; sensitive runs with its answer hidden until revealed; active,
  dangerous and unknown need gate A (typed serial, identity re-checked on the worker) and are
  journaled; destructive always needs gate A. **Research Mode** is a switch of one session, never
  saved, with a banner: it unmasks and skips gate A for active, dangerous and unknown - never for
  destructive. **Not offered, in any mode:** commands that write a device identity (IMEI,
  IMEI-SHA/CPSHA, MEID, serial number, MAC), raw NV writes that can do the same, and switching the
  modem's factory mode; also no devinfo writes and no boot-mode switching (a read-only devinfo
  report and its TXT/JSON export are offered). Reading identities is fine.
- **Not offered, checked three times** (the GUI, the worker, `buddy_modem::frame` right before
  the write), on the line as the modem reads it: blanks outside quotes dropped, `;` commands and
  runs of basic commands with an extended one after them (`ATE0+GOOGSETNV=1`) split.
  `AT+GOOGSETNV` is refused in every form, `AT+GOOGSETFTM` in its set and exec forms.
- **Privacy:** IMEI, IMSI, ICCID, EID and the IMEI-SHA are masked on screen and in a copy unless
  revealed or in Research Mode; never in a log; the journal holds the command masked (phone
  numbers and cell ids too) and how it ended, never the answer; only an explicit export may hold
  them unmasked. Privacy mode masks identifiers, phone numbers and cell ids / area codes on
  screen, in a copy and in a masked export; Research Mode and Reveal do not lift it.
- SMS PDUs (encode, decode, AT+CMGS after the prompt) and USSD (always asks).

### 4.8 Phone audio (0.2.0)

The phone's sound on the PC during the live view, as scrcpy does it
(docs/SCREEN.md, "Phone audio"; the companion's docs/ADB-AUDIO.md).

- **The way (decided 2026-12-04).** A helper started over ADB with
  `app_process` as the shell (`axross-adb-audio`, built in the companion
  repository, released beside its APK, SHA-256 pinned in
  `src/audio/helper.rs`, checked before every push and on the phone).
  Considered and not taken: the companion capturing through
  MediaProjection + AudioPlaybackCapture - a consent dialog per stream,
  a new RECORD_AUDIO permission in the app, no way to mute the phone,
  Android 10+ only through the companion's foreground service; the
  helper needs no app, works without the companion, and on Android 13+
  keeps Android's rules for apps that refuse capture as well.
- **Capture:** Android 13+ playback capture (an audio policy's loopback
  mix; LOOP_BACK_RENDER keeps the phone playing and leaves out apps that
  opted out; LOOP_BACK mutes the phone and takes all); Android 11/12 the
  remote submix (mutes the phone, takes all; Android 11: the shell's
  activity in front while it starts). No calls, no microphone.
- **Transport:** raw PCM, 48 kHz stereo s16le (1.5 Mbit/s), over a random
  abstract socket the helper serves to uid 0/2000 only. No codec: no new
  native library, nothing to decode; Opus would save bandwidth that USB
  and Wi-Fi have.
- **PC:** a jitter buffer (`buddy_media::audio`, target 50 ms, at most 170
  ms - the oldest dropped), drift control by the smoothed fill level
  (resampling up to ±0.5 %), cubic resampling to the device's rate, a
  ramped volume; output through cpal (axross-amp's reviewed stack) on one
  worker thread that owns the stream. Video is shown as it comes: the
  audio's constant delay is the A/V offset and does not drift.
- **Behaviour:** off by default, never remembered as on; reconnects 5
  times; a missing or vanished output device stops it (never another
  device by itself); stopped with the view, an unplug or the program.
  Nothing recorded, nothing of the sound logged.

## 5. Companion protocol extension: protocol 2, revision 3

Everything below is an **addition old clients ignore**. The new frame kind is sent only on a
session that asked for a stream, so the version stays 2 and `revision` becomes 3 (companion
0.2.0). The handshake, token, peer check, limits and errors stay as in PROTOCOL.md sections 1–5.

**What the companion branch implements (P0, `protocol-2-rev-3-screen-input`, 0.2.0):** the
opt-ins `screen` and `control`, the screen stream (5.4, H.264 and JPEG) and input (5.5 without
`ui.tree`). `ui.tree` (with its opt-in `read`), the clipboard (5.6) and certificates (5.7) are
documented in its PROTOCOL.md as planned and come in revision 4; their capabilities are absent
until then, so a client must check `capabilities` and `optins`, never the revision alone.

### 5.1 Opt-ins (phone-side only)

- MainActivity gets a section **"Computer control"** with separate switches, all **off** by
  default:
  - `screen`: share the screen;
  - `control`: tap, swipe, type and global actions;
  - `read`: read the screen's text and UI tree;
  - `clipboard`: clipboard both ways.
- They are stored in the app's private SharedPreferences. **No protocol method, intent or
  extra can change them.** They can only be set by a tap in MainActivity, so only the phone's
  user can set them (the shell cannot write another app's prefs without root).
- Switching one off stops the feature at once: the projection stops, gestures are refused, and
  the clipboard listener detaches.
- On top of the app switches come the system's own consents:
  - **MediaProjection's dialog**, every time a projection starts (Android 14 requires a new
    consent for each projection).
  - **The AccessibilityService enabled by the user in Settings** (`control` and `read` need
    it). The client may open `android.settings.ACCESSIBILITY_SETTINGS` for the user but never
    writes `enabled_accessibility_services`.
- **A persistent notification while a feature is active:**
  - ScreenService's own foreground notification "Screen shared with the computer" with a
    **Stop** action;
  - while a session uses `control`, `read` or `clipboard`: the main service notification shows
    "Remote control on" / "Screen reading on" / "Clipboard sync on", with a **Turn off**
    action that turns the switch off;
  - the DNS observer's own notification (4.5 B).

### 5.2 `hello` additions

```json
"revision": 3,
"capabilities": [... , "screen", "screen.jpeg", "input", "ui.tree", "clipboard", "certs"],
"optins": {"screen": false, "control": false, "read": false, "clipboard": false},
"accessibility": {"enabled": false},
"display": {"width": 1080, "height": 2400, "density": 420, "rotation": 0}
```

`status` returns `optins`, `accessibility` and `display` too, read at the time of the answer.

### 5.3 New errors

| code | when | `data` |
|---|---|---|
| `opt_in_required` | the phone's switch for this feature is off | `optin` |
| `service_disabled` | the AccessibilityService is not enabled in Settings | `service` |
| `consent_required` | no MediaProjection consent yet (start ScreenCaptureActivity) | |
| `no_focus` | `input.text` with no focused editable node | |
| `gesture_failed` | Android cancelled the gesture | |
| `clipboard_unavailable` | Android refuses to read the clipboard now (10+ in the background) | |

### 5.4 Screen stream

- **Consent and start**, because a service cannot start an activity from the background:
  1. The client calls `screen.prepare {}` → `{"consent": "granted"|"needed"}`. With `needed`,
     the client runs
     `adb shell am start -n <pkg>/io.github.c0decave.axross.companion.ScreenCaptureActivity`.
     That activity is exported only to DUMP, as ShellStartActivity is. It refuses when the
     `screen` switch is off, showing the explanation and the switch. Otherwise it asks for
     `createScreenCaptureIntent()`. On OK it hands the result to `ScreenService` (a foreground
     service of type `mediaProjection`, not exported).
  2. The event `screen.state {"state": "ready"|"denied"|"stopped", "reason"}` goes to every
     authenticated session.
- **`screen.start`** `{codec: "h264"|"jpeg", max_size: 0|320..4096, bit_rate: 250000..32000000,
  max_fps: 1..60, quality: 10..95 (jpeg)}` → `{"stream": <id>}`:
  - The session that sends it **becomes the stream's session.** The client opens a dedicated
    connection for it (hello and auth as always), so that media never sits in front of other
    answers.
  - At most one stream at a time; a second gets `busy`.
  - The defaults are `h264`, `max_size` 1280, 4 Mbit/s and 30 fps.
- **`screen.stop`** `{}` (on either session); **`screen.keyframe`** `{}` asks for a sync frame.
  Closing the stream's session stops the projection too.
- **Frames:** kind `0x03` **MEDIA**, sent only on the stream's session:

```
MEDIA payload: | stream: u32 BE | type: u8 | flags: u8 | pts_us: u64 BE | data |
type 1 = codec config (H.264 SPS/PPS, Annex-B)    type 2 = H.264 access unit (Annex-B)
type 3 = JPEG image                                flags bit 0 = KEY (sync frame)
```

- The event `screen.format {stream, codec, width, height, rotation}` precedes the first config
  and every change. On rotation the encoder is restarted with the new size, and a new
  config and key frame follow.
- **Backpressure:** at most 6 media frames (or 8 MiB) queued per session. Beyond that, frames are
  dropped up to the next key frame, and a sync frame is requested from MediaCodec.
  `screen.stats {stream, sent, dropped, fps, kbps}` is sent every 2 s. The 60 s `slow_reader`
  rule stays.
- The client mirrors the same rule: the decoder thread keeps only the latest decoded frame for
  the GUI, and the GUI never queues frames.

### 5.5 Input and screen reading

Input needs `control` and the service; reading needs `read` and the service.

- `input.tap {point: [x, y]}`; `input.long_press {point: [x, y], duration_ms: 400..10000}`;
  `input.swipe {points: [[x,y], …] (2..64), duration_ms: 1..10000}` — display pixels of the
  current rotation, each point inside the display (`0 ≤ x < width`, checked by the companion
  against the display as it is then). Answered after the gesture completes, or with
  `gesture_failed`.
- `input.global {action: "back"|"home"|"recents"|"notifications"|"quick_settings"|"power_dialog"
  |"lock_screen"|"screenshot"}` (lock and screenshot need API 28+).
- `input.text {text (1..10000 UTF-16 units, no NUL), mode: "set"|"append"}` → the focused
  editable node gets ACTION_SET_TEXT. A password node may be **written**, never read.
- `ui.tree {max_nodes: 1..10000 (2000), max_depth: 1..64 (32)}` → `{windows: [{id, type,
  layer, title, package, root}], truncated: bool}`. A node is `{cls, text?, desc?, hint?,
  view_id?, bounds: [l,t,r,b], flags: [...], children: [...]}`, where the flags are among
  clickable, long_clickable, focusable, focused, checkable, checked, editable, password,
  scrollable, selected, enabled and visible. `text` and `hint` are **left out for password
  nodes**.
- Rate limit: 50 input requests per second per session. Beyond that, `rate_limited`.

### 5.6 Clipboard

The Clipboard page adds a second way, a helper run as the shell that reads, watches and writes text
without the companion's switches, and a companion method for pictures: [CLIPBOARD](CLIPBOARD.md).

As built (companion revisions 3 and 4; the companion's PROTOCOL.md,
sections 11 and 12, is the reference):

- `clipboard.set {text (1..100000 UTF-16 units)}`, at most 2 a second per session, behind the
  `clipboard` switch. Labelled "axross" and marked sensitive
  (`ClipDescription.EXTRA_IS_SENSITIVE`, API 33+) so the system preview does not show it. The
  buddy uses it only where the companion's text path is missing (an older companion): typing
  through the companion (`input.text` with the field token) never touches the clipboard, and a
  password field is only ever set by the companion.
- `clipboard.clear {}` (revision 4, `clipboard` switch): the buddy empties the clipboard after
  a paste that went through it.
- `clipboard.get {}` (revision 4, its own `clipboard_read` switch, off by default) →
  `{kind: "none"}`, `{kind: "sensitive"}` (a password manager's clip: its content is never
  sent), `{kind: "text", text}` or `{kind: "image", image: {blob, size, mime}}`. The **PC
  user** asks (**Phone clipboard → here** in the live view): Android 10+ lets only the app in
  front read the clipboard, so the buddy starts `ClipboardReadActivity` from the shell, which
  reads the clip once it has the focus and finishes. Pictures only from an app's `content://`
  provider (not the companion's own, SMS, MMS, contacts, call log), within 3 s and at most
  8 MiB, read off the main thread; never a URI as text. Each read is said on the phone by a
  notification with Turn off.
- No `clipboard.changed` event and no "Send clipboard to computer" action on the phone: not
  built.

### 5.7 Certificates (P6)

- `certs.list {store: "user"|"system"|"all"}` → `{certs: [{alias, store, der: {blob…}}]}`
  (blobs first, as section 2 of PROTOCOL.md).
- `certs.install {der blob, name}` (Android ≤ 10 only) → `KeyChain.createInstallIntent()` shown
  through a notification the user taps (background activity starts are refused). On 11+ it
  answers `not_implemented` with `data.reason = "settings_only"`.

### 5.8 Network observer (P5, separate APK if D5 = separate)

The same framing and handshake on its own socket name `axross-companion-dns`.
`net.dns.start {}`, `net.dns.stop {}`, `net.dns.recent {limit}`, and the `net.dns.query` event.

---

## 6. Screen decoding and the H.264 decision

- `openh264` 0.9.10 (updated 2026-11-10) with its **`source` feature**, the default. It compiles
  Cisco's OpenH264 C++ (BSD-2-Clause) through `cc`, with no system ffmpeg and no DLL to ship. It
  builds on Linux, Windows (MSVC) and macOS (universal). nasm is optional; without it the build
  is slower but still about 3 ms per 720p frame.
- Pure-Rust H.264 **decoders** are not production-ready. `h264-reader` 0.9 only parses the
  bitstream, which we use to split NAL units and read SPS dimensions. So openh264 it is (open
  decision D2).
- **Patents:** H.264 is patent-encumbered. Cisco's royalty coverage applies only to Cisco's
  prebuilt binaries fetched at run time (the crate's `libloading` mode), not to builds from
  source. Options:
  - (a) build from source (what most OSS mirrors do);
  - (b) download Cisco's binary at first use, checked by SHA-256 (covered, but a blob is fetched
    at run time);
  - (c) JPEG only.

  The JPEG path (5.4, type 3) always exists, so the program works whichever way D2 goes.

**Decided (2026-11-30):** v1 ships **JPEG frames only** (type 3). H.264 comes later as
**Cisco's prebuilt OpenH264 binary, downloaded only on the user's explicit request** (pinned
SHA-256 per platform, loaded with `libloading`; Cisco's licence covers the royalties for its
binary). The decoder is behind a trait so it can be added without touching the view:

```rust
pub trait FrameDecoder: Send {
    /// One MEDIA frame in, zero or one RGBA picture out; runs on the decoder thread.
    fn decode(&mut self, frame: &MediaFrame) -> Result<Option<RgbaImage>, DecodeError>;
    fn codec(&self) -> Codec;
}
```

The companion already implements both codecs (`screen.start {codec}`); the client asks for
`jpeg` until an H.264 decoder is present.

- Colour conversion YUV420→RGBA happens on the decoder thread. The GUI only calls
  `TextureHandle::set` with the latest frame, once per paint.
- **Recording:** H.264 access units go into MP4 (avc1, our own small ISO-BMFF writer:
  ftyp/moov/mdat with a fragmented-MP4 option so a crash keeps what was written). Files are 0600.

**Done (perf-stream, 2026-12):**

- H.264 through Cisco's OpenH264 **2.7.0** binary (`crates/buddy-media/src/openh264.rs`): the
  `.bz2` from `ciscobinary.openh264.org` on the user's click (after a notice with Cisco's
  licence, `docs/OPENH264-BINARY-LICENSE.txt`), its SHA-256 and the library's pinned per
  platform (`scripts/pin_openh264.py` writes them; a release build refuses to compile
  without them for its target), unpacked by our own bzip2 decoder, the library's SHA-256 and
  version checked again before every `dlopen` (libloading). Errors are not concealed
  (`ERROR_CON_DISABLE`): a damaged picture waits for the next key frame, which is asked for.
- The pipeline (`src/media.rs`, design 9.2): a queue of four that never waits (JPEG drops
  the oldest; H.264 drops to the next key frame, `MediaGate`), one decoder thread per stream
  that makes a picture of the newest frame only, pictures in egui's `Color32` layout
  (`buddy_media::Px`) so the decoded buffer becomes the texture's image without a copy, a
  `FrameSlot` that wakes the window once, the texture written in place (`set_partial`) and
  only in the rows that changed; an unchanged picture is not handed over. No polling repaint.
- Recording stays MJPEG AVI (the recorder encodes JPEG from H.264 pictures, at the stream's
  real time); MP4 is not done.
- H.264 that does not decode here (no decoder, `H264_GIVE_UP_KEYS` key frames in a row,
  nothing for `H264_GIVE_UP_AFTER` while frames come) is given up by the decoder
  (`Media::h264_broken`): the companion's view starts a JPEG stream instead (said; the phone
  asks for its screen again), the fast mode ends with the reason.
- The ADB fast mode: axross-android-companion's `docs/ADB-MIRROR.md` (branch screen-helper,
  companion 0.3.0). The helper's answer line is the first `READY`/`ERROR` line: adbd's
  `exec:` mixes its stderr in, so lines before it are passed over (at most 32 lines, 4 KiB),
  as for the audio helper. The companion's screen additions (`screen.adapt`, `screen.clock`,
  `input.touch`) are used by capability; their protocol revision is still to be numbered
  (revision 5 is taken by telephony.info and messages.stats).

---

### 6.1 Themes and designs

- **Palette tokens** (`src/theme.rs`): every colour the window uses is a named token of a
  `Palette` - surfaces, text, widgets, accent and links, states, the danger and gate colours,
  the live view's frame and overlay, the SMS bubbles, the file rows, the shell, the notice and
  alert bars, Logcat's levels. egui's `Visuals` are made from them. No other module writes a
  colour; `tests/theme_tokens.rs` fails when one does.
- **Built-in:** Follow system (Dark or Light, switched live through egui's theme preference
  when the system switches), Dark, Light, High contrast (WCAG AAA: 7:1 for every text pair),
  and three designs of our own: Neon Dusk, Slate, Paper. Every built-in theme reaches WCAG AA
  (4.5:1) for every text pair (`TEXT_PAIRS`), and its danger colour is a saturated red far from
  the accent's hue: the gate colours stay unmistakable (`tests/themes.rs`).
- **Design:** scale 90-150 % (egui's zoom), comfortable or compact spacing, corner rounding
  0-12 pt.
- **Where:** View menu and Settings (a preview card per theme painted in its own tokens); a
  choice applies on the next frame. Kept in `settings.json` (`theme`, `ui_scale`, `density`,
  `rounding`); a value of the wrong kind never resets the rest of the file; unknown values fall
  back to Follow system / the default with a notice.
- **Custom themes:** `themes.toml` beside the settings (README), read before the window opens
  and by "Reload" on a worker; every value checked, every problem named in the notice; an
  unreadable theme is left out, a danger colour that can be missed is replaced by the base's.
- **Freeze rule:** applying a theme builds two styles and two palettes in memory - no file, no
  wait; a test switches themes, scale and density 40 times in a row within the frame limits.
- **Pictures:** `tests/theme_snapshots.rs` renders the main screens in every built-in theme
  with egui_kittest and wgpu (CI: Mesa's lavapipe), checks the background is the theme's, and
  keeps the PNGs as a CI artifact.

## 7. Phase plan

| phase | content | exit criteria |
|---|---|---|
| **P0** (now) | the spec; workspace; `buddy-adb` (host protocol, devices-l, transport-id, shell v2 + v1 fallback, exec, sync STAT/STA2/LIST/LIS2/RECV/SEND, track-devices); `buddy-device` (files, packages, logcat binary, props, info, screenshot); app shell with device list, file manager MVP, apps, logcat, shell, info; fake ADB server tests; CI drafts; README, LICENSE, third-party list. Companion: rev 3 design + Java screen stream + input, on a branch | `cargo test` green on Linux; clippy clean; GUI time-budget test passes against a hostile fake |
| P1 | Screen & control: buddy-companion handshake + APK pin + start-with-token; buddy-media (openh264, JPEG); live view, input mapping, keys through the kept shell, clipboard, ui tree as text, recording; ADB fallbacks (slow mirror, `input`, uiautomator, screenrecord) | live view ≥ 25 fps at 720p on an emulator; input round trip < 100 ms; freeze tests with a flooding fake stream |
| P2 | File manager complete: D&D, previews, conflicts, parallel lanes, tar path, sync/verify, SND2/RCV2 if compression crates pass review, wireless pairing | 10k-file tree copy ≥ 3× faster than sequential |
| P3 | Apps & system complete: splits/XAPK, backup, appops, labels/icons via companion, PTY shell; fastboot panel with gates, journal, image checks; root detection | gate tests with a twin-device fake (A1/A2 scenarios) |
| P4 | Messages & contacts: the protocol 2 client, outbox, privacy mode | port of axross's send-safety test matrix incl. real SIGKILL tests |
| P5 | Network: ADB passive pane; DNS observer (APK per D5) | the observer verified to route only the /32; privacy text reviewed |
| P6 | Certificates: list, guided user install/remove, root system store (tmpfs mode) | tested on an emulator (API 30, 34, 35) and a rooted emulator |
| P7 | Packaging and release: AppImage, DMG (universal), Windows zip; signed SHA256SUMS + updater as amp; the supply-chain gate with a cargo baseline; complete independent review before the first release | the gates green; review with no High findings |
| P8 (opt.) | direct USB without an adb server (nusb + RSA auth), native fastboot over nusb | decision D3 |

---

## 8. Security model

### 8.1 Transport: only ADB

- The companion listens only on the abstract socket (unchanged). The buddy reaches it **only
  through the adb server's `localabstract:` stream service**. **No `adb forward`**, so the PC
  never has a listening TCP port that another local user could connect to.
- What remains is the adb server's own port 5037 on loopback: any process of the same PC user
  can drive an authorised phone through it. That is inherent to ADB and documented. The buddy
  never starts the server on a non-loopback address.

### 8.2 Peer check (companion side, unchanged)

`LocalSocket.getPeerCredentials()` runs before a byte is read: only uid 2000 (shell/adbd) and 0.
Media sessions are ordinary sessions, so the same check applies.

### 8.3 Token and mutual proof (unchanged, plus an APK pin)

- A 32-byte token from the buddy's CSPRNG, given at each service start through
  `am start-foreground-service … --es token` (DUMP-guarded). `hello` and `auth` are HMAC-SHA256
  over both nonces with direction labels, checked as 64-hex before a constant-time compare.
  Nothing is sent before the companion's proof checks out, and a wrong proof is reported as
  "something else answers on the companion's socket", with no reconnect loop.
- **APK pin:** before the first grant, start or token, the buddy runs `pm path` → `base.apk` →
  SHA-256 on the phone (or pulls and hashes it) and compares it with **pinned release APK
  digests**. It does not verify signatures itself (M2:N-H1). The check is repeated before a token
  when more than 30 s have passed or the path changed. The debug package is accepted only behind
  an explicit setting.
- **A development build (review 1, M3)** is used only when the user accepts **that one build**
  (its SHA-256 shown in full, with a warning) **for that phone, until the program ends**: never
  saved, never for another phone or another digest. Release step: a new companion release's
  digest goes into `PINNED` (`crates/buddy-companion/src/setup.rs`) before the buddy's release
  (0.2.0, revisions 3 and 4, is pinned: 2026-12-02; 0.2.1, with `optins.show`, is pinned and
  needed: 2026-12-03). **Release gate (review 2, N-M4):**
  `setup::NEEDED_RELEASE` names the release the live view needs; a build with
  `--features release` does not compile while it has no pin, `tests/release_gate.rs` fails with
  `BUDDY_RELEASE_GATE=1`, and CI's `release-gate` job blocks a tag. The tests' "any companion"
  switch (`BUDDY_COMPANION_UNPINNED`) works in debug builds only.
- The token lives in memory only (buddy and companion) and is never logged or shown.

### 8.4 Opt-ins

Section 5.1. The buddy's code has a **command allow-list** for `settings`, `appops`, `pm grant`
and `cmd` calls. A unit test (`tests/opt_ins.rs`) checks that no command touches
`enabled_accessibility_services`, `accessibility_enabled`, `PROJECT_MEDIA`, the VPN appop, or
the companion's own preferences, that `settings` is only read and `appops` never run.

When the phone's user said no - a switch off in the companion, Android's capture dialog
answered no - the live view stops and says so; it never falls back to ADB on its own. With
"control" off, nothing steers the phone - taps, typing, keys (Back, Home, Tab, arrows, Enter)
and the paste key alike - unless the user chooses "Control over ADB" on the computer, which the
window then says (review 2, N-M1). Mirroring
with ADB screenshots and tapping with `adb shell input` are the user's explicit choice on the
computer ("Mirror with ADB screenshots"), or what is left when no usable companion is there at
all (review 1, M2). The switches are consent shown on the phone, not a boundary against the ADB
host, which can tap them (companion `docs/SECURITY.md`).

### 8.5 Gates for actions

| class | examples | gate |
|---|---|---|
| A | fastboot erase, format, lock/unlock, flash outside the allow-list or both slots; system CA write (root); wipe data; sideload with warnings | dialog naming phone, item and consequence + **typed serial** (Enter never cancels; the field has focus) + identity re-check on the worker (2.2) |
| B | uninstall, clear data, delete phone files, install with downgrade, root tar of app data | dialog naming phone and item (Cancel is the default) + identity re-check |
| C | reboot, install, grant/revoke, companion start | a plain confirm, or none |

A read-only mode (setting) disables A and B everywhere and is checked on every action, not once.

### 8.6 Data on the PC

- Config and outbox are in the platform's config and data dirs (`dirs`), 0700 folders with 0600
  files, written atomically.
- Logs hold method names, error codes, sizes and durations only, never content, numbers,
  tokens, nonces, proofs or client_refs. A test runs every module with logging at TRACE and
  searches the output for planted secrets.
- Screenshots and recordings are saved only where the user says, 0600.

### 8.7 Supply chain

The same gate as amp: `security/supply-chain-cargo.toml`, a reviewed `cargo_baseline/` per
crate, crates at least 14 days old, RustSec and OSV, YARA. Actions are pinned by commit.
`Cargo.lock` is committed. The gate **blocks** CI (review 1): the baseline is axross-amp's
reviewed one for exactly the versions in this lock (every one of them was reviewed there); a
new crate or version fails until it is reviewed. `own` lists all thirteen workspace crates.
Licence lists are made and checked for each platform: `THIRD_PARTY_LICENSES.md` (Linux),
`-windows.md`, `-macos.md` (the same crates for Apple silicon and Intel).

---

## 9. Freeze safety: a strict project rule

**Rule:** the GUI thread renders, reads snapshots and sends commands. Nothing else.

1. **Forbidden on the GUI thread:**
   - any socket, ADB or companion call;
   - `std::fs` (including `metadata`, `read_dir`, `canonicalize`, settings save and fsync);
   - process spawn;
   - DNS;
   - image decode;
   - regex or search over more than one screen's worth of data;
   - locks that a worker can hold for more than O(1);
   - blocking `recv`, and `join`.

   It is enforced in three ways:
   - (a) code review;
   - (b) `scripts/check_gui_thread.py`, run in CI (with its `--self-test`), greps **every module
     of `src/`** for `std::fs::`, `TcpStream`, `Command::new`, `.recv()`, `.join()`, `read_to_`,
     `File::`, locks, ADB and device calls; closures handed to `.spawn(`, functions noted
     `// gui-worker: <why>` and the tests are left out (review 1, L10);
   - (c) a debug-build guard: worker-only APIs call `assert_not_gui_thread()`.
2. **Every worker call has a deadline and a cancel** (3.3). There are no unbounded waits
   anywhere.
   - What the GUI thread draws is bounded too (review 1): pictures are scaled on the worker to
     the GPU's `max_texture_side` and checked again before the upload, never a panic (M1); a
     shell line is shown up to 2000 characters, kept whole for copying (M14); a thread that
     cannot start is said in the window and nothing waits for it (L9).
3. **Results come in as events** over a crossbeam channel, with `ctx.request_repaint()`. The
   GUI drains at most a frame budget's worth per frame (4 ms of event handling); the rest waits
   for the next frame.
4. **Per-frame budgets:**
   - virtualized lists (`ScrollArea::show_rows`) for files, apps, logcat and messages;
   - text layout only for visible rows;
   - lines cut for layout (2,000 chars);
   - CJK, emoji and bidi-heavy lines are tested;
   - video: one texture upload per paint, the latest frame wins.
5. **Nothing flashes:**
   - no window before the first frame is ready (eframe's `visible` after the first paint);
   - the theme is resolved before the first frame;
   - rows are keyed, sorted stably and kept while a refresh runs; spinners show only after
     300 ms;
   - the live view keeps the last frame until a new key frame has decoded (no black frames);
   - no console window on Windows (`windows_subsystem = "windows"`);
   - child processes get CREATE_NO_WINDOW.
6. **Tests that fail on the old code** (memory rule): time-budget tests drive `App::update`
   (egui_kittest harness, no GPU) while the fake ADB server is hostile in each of these ways:
   - it never answers;
   - it trickles 1 byte/s;
   - it floods 100 MB of logcat;
   - it sends a 70 MB line;
   - it answers garbage;
   - 64 devices flap every 100 ms.

   The assertion: every frame stays under 50 ms and the UI stays responsive.
7. **Exit:** closing the window with a write job running asks first ("Keep waiting" is the
   default). A worker that does not stop within 2 s is left to the process exit. The GUI never
   waits for it.

---

## 10. Testing

- **buddy-fake:**
  - a threaded fake adb server with a fake phone model: a VFS with byte names, packages,
    props, a logcat source, a shell interpreter for the commands we send (an argv parser, not a
    real sh), and companion sessions from the companion repo's `protocol/fixtures`;
  - per-stream timing, independent per connection;
  - hostile modes as in 9.6, twin devices (the same serial), replug (a new transport_id) and a
    mode change;
  - the fakes must model what bit axross: duplicates, replugs, events before answers, and id
    reuse across restarts.
- Unit tests:
  - the wire codecs, with a captured byte-exact transcript;
  - quoting (random round trips);
  - the `devices-l` parser, the logcat binary parser, the dumpsys and pm parsers with imitation
    attacks;
  - the DER reader;
  - the H.264 NAL splitter.
- GUI tests with `egui_kittest` (without wgpu; a snapshot feature only for docs pictures).
- Two-process SIGKILL tests for the outbox (P4).
- Linux CI runs everything. macOS and Windows run lib, bin and integration tests without a GPU
  window.

---

## 11. Packaging and CI (as amp)

- `ci.yml`: the supply-chain gate first (the same pinned axross gate checkout as amp; it
  blocks); then a matrix of ubuntu-24.04, macos-15 and windows-2022 (pinned images, 60-minute
  timeouts) running fmt, clippy `-D warnings`, `scripts/check_gui_thread.py` (and its
  `--self-test`), tests (with test-failure annotations), the three licence lists' checks and a
  release build. Windows checks the PE subsystem.
- `release.yml` (P7): Linux built on an old glibc (AlmaLinux 9 container, glibc floor 2.34)
  plus an AppImage; macOS universal plus a DMG; a Windows zip; `THIRD_PARTY_LICENSES*.md` per
  target from `scripts/third_party_licenses.py --check`; SHA256SUMS signed with the release
  key (Ed25519 through ring); an updater as in amp.
- Runtime requirement: Android platform-tools (adb, fastboot). The program finds `adb` only to
  offer "Start the ADB server" (asked, never silent), by absolute path.

---

## 12. Lessons from the axross reviews (all binding)

These come from reviews android 1–5 and messages 1–6 (★ = rated High there).
- **Devices:**
  - ★ duplicate serials are two devices, keyed by transport_id;
  - ★ a generation counter per device, with the snapshot taken before the question;
  - reconnects bind to the same transport or fail;
  - placeholder serials;
  - unique-prefix labels.
- **Destructive actions:**
  - ★ quitting during a write asks;
  - an allow-list for "no typed serial needed";
  - stamps on images;
  - the journal with a random end mark;
  - TERM then KILL to the process group.
- **Freezes:**
  - ★ regex in linear time, debounced;
  - ★ decoding off the GUI thread;
  - ★ image bombs: sniffed formats and pixel caps;
  - ★ event bursts coalesced, with hash indexes;
  - no fsync or locks on the GUI thread;
  - layout of long lines;
  - "view == model".
- **ADB wire:**
  - ★ a stream timeout is not a link error;
  - no resync after a partial packet;
  - bounded stores;
  - wall-clock deadlines per chunk;
  - reply ids checked;
  - the kept shell turned off at once on a refusal.
- **Companion:**
  - ★ the APK digest is pinned, with no own signature parsing;
  - ★ mutual HMAC against socket squatting;
  - ★ one reconnect supervisor;
  - ★ the reader never blocks on the consumer;
  - strict hello types.
- **Sends:**
  - ★ Stop cancels queued sends;
  - ★ three outcomes, "not sent" only on proof;
  - ★ one confirmation chokepoint;
  - ★ match by client_ref;
  - the clock-free not_found;
  - ★ an uncertain send keeps its text;
  - outbox state rules (persist before clearing, leases, tombstones).
- **Persistence:** temp + fsync + rename + dir fsync, 0600/0700, `.corrupt`, a sweep of `.part`
  files.
- **Privacy:**
  - ★ cache keys globally unique (message id, part);
  - no content in logs at any level;
  - a global privacy mode on every text path;
  - bidi and controls stripped from reports.
- **Tests:** hostile fakes; independent stream timing; SIGKILL tests; and re-finding rows after
  pumping events.

---

## 13. Third-party code

All crates are under MIT, Apache-2.0, BSD, Zlib or ISC; this is checked by the third-party
script. openh264 (BSD-2) carries Cisco's licence text. egui's fonts (OFL, UFL) are listed as in
amp. No GPL code is linked. platform-tools are not shipped; the user installs them.

---

## 14. Decisions (taken 2026-11-30 by the lead, until the user says otherwise)

| # | decision |
|---|---|
| D1 | Revision 3 ships as companion **0.2.0** in the same APK; every new feature is off by default |
| D2 | v1: **JPEG frames only**. H.264 later through Cisco's prebuilt OpenH264, downloaded only on the user's explicit request; the decoder interface allows it (section 6) |
| D3 | Direct USB without an adb server: deferred to P8 |
| D4 | No shell-uid helper - changed for 0.2.0 by the user's roadmap: phone audio (4.8) runs one (`axross-adb-audio`, the companion's release asset, pinned), only on the user's explicit choice on the PC |
| D5 | The DNS observer is a **separate APK**; the companion keeps "no network" |
| D6 | Reverse DNS on the PC: off by default |
| D7 | Drag out to the OS: "Save to…" in v1 |
| D8 | static.crates.io / index.crates.io: asked of the user; until then the build uses the local crate cache only |
| D9 | The binary is `axross-android-buddy` |
