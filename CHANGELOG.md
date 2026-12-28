# Changelog

Every release of axross-android-buddy, newest first. A release's section
is its GitHub release's notes (`.github/workflows/release.yml` takes the
lines under `## X.Y.Z - DATE` up to the next `## `); the tag, `Cargo.toml`
and this file must name the same version ([RELEASING](docs/RELEASING.md)).

## Unreleased

### Network mode, review round 10 (nothing private crosses before the answer, held at the lowest layer)

- **The answer comes first, for real (R10-1):** opening a phone's session listed `/sdcard`, read the Fetch APK leftovers
  and the backup state and ran the old-copy sweep before the card was answered. The adb layer itself
  (`buddy_adb::gate`, asked by `Adb::open`) now refuses every service to a network phone whose question is open except
  a short allow-list the card and the companion need (who the phone is, model and Android version, a speed test, the
  companion's own package and its sealed channel, going back to the cable); the list, with a reason for each item, is
  in docs/PHONE-NETWORK.md. Everything else waits and starts at the answer. The earlier "nothing is sent to it" was
  wrong: the allow-list is what is sent. A test drives the window against the fake adb server through a start, a restart
  with the phone remembered, a reconnect and a switch from the cable and fails on anything off the list.
- **Backup on connect is not lost (R10-2):** on a network phone it waits for the answer (the card says so) and runs right
  after it.
- **The Companion tab's settings reads (R10-3):** accessibility, notification listeners, battery exemption and default
  SMS app are read after the answer; before it the tab says so.
- **A proved key no longer answers the adb question (R10-5):** on a Wireless-debugging transport too only the user (or
  this program's own check of a known phone) opens the adb pages; the key opens the companion's pages.
- **Pairing advice (R10-6):** no link is called encrypted where it cannot be: "over a cable, or on this link, where the
  number on both screens protects the pairing".
- **The Screen card explains (R10-4):** why the live view needs the answer with a paired key, that there is no
  encrypted-only live view today, and the next step.
- **The wording test (R10-8):** consts used in a text are resolved, a text about adb has every protection claim
  checked whatever sentence it is in, and a claim about "the connection" or "the link" is judged like one about adb.

### Network mode, review round 9 (one gate for every way in, what the paired key opens, the companion's install behind the question)

- **A drop is held by the question (R9-1):** a file dropped on the window while a phone's connection card is up is not
  taken on any tab (it said an APK was installed over plaintext before); every way into an action - drops, background
  reads, confirmed dialogs, the companion's updates, the command box, the command line - goes through one gate, and a
  source scan keeps a new entry point from skipping it.
- **What the paired key opens (R9-2):** over a plaintext link, once the companion's key is paired, Messages and the
  Companion tab open without "Continue anyway" (their sessions refuse a peer that cannot prove the key); the adb pages
  keep the card, say the key is paired and offer no second pairing. State model in docs/PHONE-NETWORK.md.
- **Messages and Companion carry the "Over adb" mark (R9-3):** the Google Messages read is shut with the question and
  marked next to its own button.
- **The companion's install waits for the answer (R9-4):** install, update, uninstall and grants over a link that is not
  accepted say why (a swapped APK), name the cable or the phone itself, and offer an explicit second button; after an
  install the APK on the phone is read back against the pinned digest and signing certificate.
- **The adb server's `usb:` field is the proof of a cable (R8-1 refined):** a phone whose own serial holds a colon, on
  a cable, no longer asks; no network name passes as a cable.
- **The wording test is an allow-list (R9-6):** a sentence about adb that claims encryption, security, privacy,
  authentication or the like is an overclaim unless it is one of the exactly approved sentences; format!/concat! pieces,
  catalogs and crate READMEs are scanned too.
- **The test lock (R9-7/R8-8):** writing a process-wide test override needs the exclusive turn; a shared holder panics.
- **Sub-views at the least window (R9-9)** are a permanent test.

### Network mode, review round 8 (no cable by name, a way to the encrypted channel, honest words, layout at 125 % and 150 %)

- **A host name is no cable (R8-1):** a transport listed as `phone.lan:5555`, `localhost:5555` or `[fe80::1%gone]:5555`
  (an `adb connect` made in a terminal) is a network transport by its shape (anything with a colon, a bracket or a zone),
  plaintext unless proven otherwise, and asks before every private tab. Fail closed: only a serial that cannot be a
  network name is a cable.
- **A way to the encrypted channel on a plaintext link (R8-2):** the plaintext card offers "Pair the companion's key",
  and the Companion tab stays open behind it - pairing is protected by the number both screens show.
- **Adb-only tabs say so (R8-5):** once the companion proved its key, Files, Shell, Apps, Backup, Logcat and the other
  tabs that still run over adb carry the mark "Over adb (encryption not confirmed)" with a tooltip, next steps and docs.
  The design for carrying them over the companion channel is in docs/PHONE-NETWORK.md ("Planned").
- **Honest words everywhere (R8-3, R8-4):** no string, SECURITY.md, README or doc never says an adb connection, Wireless
  debugging included, is encrypted, safe or verified; the companion channel's claim is the one allowed. A test scans
  every string literal of the program and the documents.
- **Layout at 125 % and 150 % (R8-6):** the sidebar scales and folds to an icon rail on a narrow window (and by a
  button), the window's minimum size follows the scale, and no tab needs sideways scrolling at the minimum window or the
  default one; a test per tab and scale checks it with a real pointer click.
- **The test lock is the lock (R8-8):** `hostnet::Turn` is the guard of a real lock; it cannot be made without it.

### Network mode, review rounds 6 and 7 (one honest statement about adb, zones, a guard for the tests)

- **No adb transport is called encrypted (R7-1):** the adb server reports no TLS state and does not insist on it, so a
  Wireless debugging connection is shown as "adb connection, encryption not confirmed"; the card is titled "Is this your
  phone? Not known to be encrypted"; the doctor's words follow. Only the companion channel is called encrypted and
  verified, and only after its key proved itself.
- **Link-local zones (R6-5, R6-8, R7-3, R7-4, R7-6):** an address announced without its interface is held back with a
  next step; zones are stored by interface name; a typed scope-less link-local address in the doctor asks for an
  interface; a remembered zone that is gone names the interface and the step; "Switch to Wi-Fi" refreshes an entry that
  had no proof.
- **Smaller fixes (R6-1..R6-4, R6-7, R7-2, R7-5):** the clones of a connection share the unanswered-write mark; the Apps
  list keeps its height and its action buttons their place; the card for a typed address no longer says the connection is
  encrypted; install progress is whole only after the phone's answer; the process-wide test overrides assert the test
  lock at run time.

### Network mode, review round 4 (slow links, one list of phone states)

- **A transfer under way is the link's activity (R4-2):** the heartbeat does not close a session whose ping waits behind
  one chunk on a slow link; a half-open link still ends in bounded time.
- **One enumeration of phone states (R4-4..R4-7):** every surface (the several-phones view, the Files pane, the page
  banners, a lost network phone) takes its words and steps from one `PhoneState`; "Is this your phone?" asks for the end of
  the serial from the phone's own screen; the doctor probes only the selected phone's announcements on private addresses;
  Fetch says "dropped" only for a lost connection.

### Network mode, review round 5 (install on a slow link, a real proof, no steering by the peer)

- **A bulk write is a transfer under way (R5-1):** an APK install, a backup, a restore or any stream that writes
  4 KiB or more holds the phone's busy count until the phone answers, centrally in the connection; the companion
  session is no longer closed in the middle of an install on a slow link. A half-open link still ends in bounded time.
- **No serial typing as a proof (R5-3):** "Is this your phone?" leads with pairing the companion's key (the same
  number on both screens); the Companion tab stays open for it; "Continue without verification" is the explicit
  last way. Documented in docs/PHONE-NETWORK.md.
- **The peer cannot steer plaintext (R5-4, R5-5):** a self-reported lower Android never lowers what is known; a
  phone seen with TLS is never taken as Android 10; "TLS" of an address needs STLS before and after the connect,
  and the header says what it rests on.
- **Exhaustive phone states, typed lost-link error, IPv6 zones (R5-6..R5-8):** a new state cannot slip past the
  no-dead-ends test; a failed open is its own state; Fetch's "connection lost" is a type; `[fe80::1%wlan0]:5555` works.
- **Push progress counts what the phone has**: never 100 % before its OKAY.
- Secret Service: each call races the connection's end (zbus advisory GHSA-pw6x-mf6v-82h4), gate exception until 2027-01-09.

### Network mode, review round 3 (TLS by probe, no plaintext for Android 11+, forgetting the key, no dead ends)

- **A TLS port found by its address is TLS (N1):** this program's own STLS probe is the signal for a typed
  address; the server's mDNS does not have to list it (mDNS off, a firewall, Bluetooth). The doctor's "connect by
  address" ends as TLS. `tls_by_probe_when_mdns_is_off`, `the_doctors_connect_by_address_ends_as_tls`.
- **No plaintext port of an Android 11+ phone, anywhere (N2):** after every network connect (typed, a known
  phone's click, a reconnect, Bluetooth) a transport that is not TLS stays only for an Android 10 or older phone
  or with the last resort (opt-in plus a fresh finding for the link); otherwise it is disconnected again and the
  next step is said. A remembered entry stores that it is plaintext; the reconnect checks it again every time.
- **"TLS is impossible" is a finding, per phone and per link (N3):** from a reading that looked (mDNS works and
  lists no service for this phone, or an address answered "nothing listens"/plain adb on this link), stored with
  its time, valid ten minutes. No reading, no finding: the doctor says "could not check" and asks for the port.
- **An unreadable Android version is unknown (N4):** read three times, then "connect by cable once to read it" or
  your word that it is Android 10 or older (shown as yours); the card no longer says "TLS first" while reading.
- **A server-made name is a hint, not the proof (N5):** `adb-<serial>-<x>._adb-tls-connect` starts the identity
  check; until it passes the transport is "Is this your phone?".
- **Honest words:** (corrected in round 7: buddy no longer calls any adb transport "encrypted") a Wireless
  debugging connection is designed to be encrypted but buddy cannot confirm it; only the companion's pinned key proves
  who answered. The row shows both marks.
- **Forgetting the key pairs again cleanly (N6, N7):** *Forget the key* tells the phone too (sealed session);
  *Pair again* goes over the sealed session when this program holds the phone's key, and over a plain one when
  the phone forgot; a phone that holds a key this program lost says to tap *Forget the paired computer*. The
  pairing wait is a minute with a countdown, where to tap, and a *Cancel*; the phone's "No" frees it at once and
  failed pairings are counted from a clean start after a success (companion, uncompiled).
- **No dead ends, held by tests (N8-N10):** every failure or wait in connect, pair, the doctor, the gates, the
  key, the companion, Fetch APK and the USB-only modes is a `nextstep::Msg` with steps (a build fails without
  them); `tests/no_dead_ends.rs` lists them all, walks each failure enum, and scans the windows' sources for a
  bare error line. A restart over the network says the connection ends, and after it how to come back.

### Network mode, review round 2 (the secure channel, TLS first, the connection doctor)

- **Pairing cannot be forged by a relay (R1):** commit before reveal - this program sends a hash of its nonce,
  the phone answers with its own, only then is the nonce revealed and checked before a number is shown; the
  number covers the whole transcript. A test reproduces the review's 53,000-hash relay and shows it fails;
  cancelled or unseen pairings count toward the phone's lockout. Both sides read `protocol/fixtures/secure.json`.
- **"TLS" is no longer inferred from mDNS (R2):** an address is called TLS only after this program's own probe
  of it got the TLS upgrade (`STLS`); the AOSP sources show the adb server tells nothing of a transport's type
  and accepts any phone certificate - docs/PHONE-NETWORK.md says exactly which signal is used and why.
- **No downgrade holes (R3):** a pinned phone is refused while this program's key cannot be read; the policy is
  in place before the first frame; the exchange is asked for whatever the hello says and signs the hello's
  hash; the phone serves only sealed sessions once paired and can forget the pairing from its own screen.
  SECURITY.md says exactly what the pin does and does not refuse.
- **Gates (R4):** Tools (bug report, quick switches), Network, Info and Health ask like the other private tabs;
  a Wireless-debugging connection nothing verified (encryption not confirmed) asks "Is this your phone?"; the Messages tab's sealed word is its
  own session's and what it still does over ADB (the Google Messages database, open-on-the-phone) and the other
  Files pane are held by the same question, in the workers too; an acknowledgement belongs to its transport id.
- **Smaller:** an unreadable key file is an error with a way out, never a silent new key (atomic create, a
  back-off instead of a job per frame); a network without router address or name is "unknown" for the automatic
  reconnect; a Bluetooth address that cannot be read fails closed; PowerShell is read per part, cached and
  stands in for itself when it fails; the GUI-thread checker is green.
- **TLS first (Part B):** on Android 11+ the older `adb tcpip` is never chosen - not at connect, not at
  reconnect; it is offered only where TLS is proven impossible (Android 10-, or a phone's own network after a
  check), with a per-phone opt-in and the honest warning; an opted-in phone is offered the switch back.
- **The connection doctor (Part C):** per phone, the link, TLS's state, why not, and the next step as a button
  or exact words, for every failure mode (server died, Wireless debugging off - with a watch that notices when
  it comes on, a moved port, a lost pairing, mDNS (both backends), a firewall on Windows or macOS, client
  isolation, a time-out); docs/PHONE-NETWORK.md has the AOSP findings with sources.

### Network mode, review round 1 (identity, encryption, authentication, time)

- **Identity (N1, N2, N9, N12, N13):** a typed or announced address that claims a known phone's serial no
  longer changes the known phone (address, model, `adb tcpip` mark) and is not taken for it; it is "not
  verified" in the header and the list. A legacy entry without an Android ID hash asks "Is this your
  phone?" with what answered. Twins, the selection's follow and "same phone" need verified transports.
  Something else at a remembered address stops the automatic reconnect there.
- **Plaintext unless something says otherwise (N3):** a network transport is marked Wireless-debugging-like only when
  its service name or the server's mDNS says so (a mark, not a proof of encryption - see round 7), and **plaintext otherwise**; every phone's header says "not encrypted" and the tabs
  with private data ask once per phone and session. Hostile or unknown means plaintext.
- **Authentication (N4):** the companion's pinned key - Keystore ECDSA on the phone, one key per
  installation here, a number on both screens at pairing over a cable or TLS - an authenticated ECDH
  exchange and AES-256-GCM sealed frames on every later session; a pinned phone that does not prove it is
  never talked to. The phone's side is written (companion branch `net1-secure-channel`) but **not compiled
  or run**. A Bluetooth peer's address is held to. SECURITY.md no longer says the companion's protocol
  authenticates on `adb tcpip`.
- **Time (N5):** the factor is per transport - a slow phone stretches its own calls only, once, never the
  server's probes - the tcpip loops end at one deadline, the companion's ping, input expiry, the live view's
  heartbeat and the Fetch APK waits scale with the phone's link, a big transfer does not close the
  companion's session.
- **Networks (N6, N11):** told by the gateway's link-layer address, the Wi-Fi's name and the prefix (hashes);
  a connect reads the network anew.
- **Link measuring (N7):** 256 KB, best of three, several looks, hysteresis, decay, re-measuring, "Measure
  again" and "treat as fast".
- **Windows (N8, N10):** read from PowerShell's cmdlets as JSON (no label, no language); the old reading only
  as a fallback; an adapter is never kinded by what DHCP says; every system tool by absolute path.
- **Features (N14 and the matrix):** the Tools tab reads its switches several at a time; the boot and root
  wizards say "USB only" at the top; Cancel on every busy line; tests over an `ip:port` Bluetooth-like
  link with one wire per phone for HID, app windows, the bug report, a 2,000-message restore and Fetch APK.

### No shared Wi-Fi: the phone's own network

- **Connect over Wi-Fi… → No shared Wi-Fi?:** ADB through the phone's **Bluetooth tethering** (PAN) or its
  **Wi-Fi hotspot**, for when there is no cable and no shared Wi-Fi ([docs](docs/PHONE-NETWORK.md)). Buddy
  *offers*, you act: **Detect phone network** reads this computer's interface and route tables (Linux
  `/proc/net/route` and sysfs, Windows `ipconfig /all` and `route print -4` in any language, macOS
  `netstat` and `networksetup`; read-only, no new dependency, on a worker) and names a Bluetooth network
  or a hotspot as "probably" or "maybe" the phone's, with the reasons; **Connect** checks the route, then
  connects at the phone's address (the gateway) with the Wi-Fi code's identity checks. Buddy never
  switches tethering on, joins a network or changes a route; the tab has the steps per system.
- **`adb tcpip` over the phone's network:** switch from the cable once, then connect at the phone's
  address - for phones without Wireless debugging, or whose Wireless debugging does not run on a tethered
  network.
- **The link in the phone's header:** *USB*, *Wi-Fi*, *Bluetooth network*, *Phone hotspot*, measured
  once through ADB (round trip, throughput).
- **Slow link** (Bluetooth, or measured under 8 Mbit/s or over 150 ms): the live view starts small
  (720 px, 10 pictures a second, 0.6 Mbit/s; *full quality anyway* overrides) and the ADB fast mode warns;
  the camera and app views ask for little; large file jobs ask first with an estimate; backup, bug report
  and install show a line; every call is allowed three times as long; Bluetooth and airplane mode are
  locked on a Bluetooth network.
- **Network mode, every feature:** what has no network - restarts into the bootloader, fastbootd,
  recovery or sideload, and fastboot - says "Needs a USB cable" and asks nothing
  ([the matrix](docs/PHONE-NETWORK.md#every-feature-on-every-link)).
- **Clear errors:** no route, nothing listening (Wireless debugging off), a timeout (client isolation, a
  dropped link), another phone at the address.

### Wireless debugging: an independent review's findings

- **Identity (F1, F2, F4):** an empty serial is another phone; the Android ID's hash (kept at the first
  connect) must come back; "unauthorized" is never the known phone and keeps no address; after a pairing
  the mDNS connect is checked against the serial in the GUID too. A remembered address is tried by itself
  only where this computer is on that network. The docs say plainly this is a consistency check, not an
  authentication.
- **State and jobs (F3, F8, F9, F10):** what was learnt of a connection expires with it (a reused
  `ip:port` is not the old phone, nor its cache); two network transports of a phone are marked; every
  wifi job ends its window's wait when it panics, closing the window cancels them, the `adb tcpip` loop is
  cancellable with a deadline per try; a Cancel button for the pairing.
- **Reconnect and secrets (F6, F11, F12):** twenty tries at most; the QR code expires after three minutes;
  a pairing service from a public address is not paired with; the log names a phone or address by a salted
  48-bit hash.
- **IPv6 (F7):** `[fe80::1]:5555` transports are listed and connect; `ip:+5` and a bare IPv6 with a port
  are refused; `host:connect` gets an address in its normal form only.
- **Honest warnings (F5):** `adb tcpip` is not encrypted and the phone does not prove itself; the unlock
  dialog asks before a PIN goes over it.

## 0.4.1 - 2026-12-26

A faster program, and Fetch APK (Beta): an app that is not on the phone, taken from Google Play through
the phone. Still needs the companion 0.4.1.

### Performance

- **The app list opens in 172 ms** (was 515 ms): the phone's identity, the app, info and network reads
  are asked at the same time.
- **Copying 10,000 files takes 8.3 s** on the modelled link (was 62 s): pipelined copy checks and
  asking ahead.
- **The live view uses 46 MiB of memory** (was 295 MiB) with faster H.264 plane conversion, and the
  memory it shows is the real figure.
- **Idle wake-ups are halved:** a quiet idle read; the check that the same phone is still connected is
  remembered for 2 s and voided by every link event.
- Review fixes: the identity cache is used only under a list follower and is strict without an id; its
  time-to-live survives a suspend; the idle read slice is shared and stays at 250 ms on Windows.

### Fetch APK (Beta)

- **Fetch APK…** (Apps tab): an app that is not on the phone, by package name or Play link, is
  installed through the Play Store on the connected phone, its APKs (base and splits) are pulled and
  checked, and the app is uninstalled again. Buddy never launches the app ([docs](docs/APPS.md#fetch-apk)).
  The result is `PKG-VERSIONNAME-VERSIONCODE/` with the APKs, `info.json` (SHA-256 of each file, the
  signing certificate, installer, the phone's model, ABI, density, locale, times) and optionally one
  `.apks` file. An app that is installed already is only exported.
- **Limits:** free apps only. The phone must be unlocked and the Play Store signed in. Before every tap
  buddy proves the store's page (right package, focused window, the same free Install twice, app not
  installed); when it cannot, it asks you to tap Install yourself. A price, trial or payment word, an
  update, "not compatible", a sign-in, an age check, a permission sheet, a locked screen or another
  app stop it with nothing pressed. A different app that the store installs meanwhile is reported
  and kept, never removed. Only an install buddy's own tap started is uninstalled, for the phone's
  current user only. The variant is the phone's (its ABI, density and language).
- **Beta:** the Play screen tables (22 languages) and the `dumpsys` shapes are written without real
  phones to check against; a debug option saves the structure of the store's screens with every text
  replaced.
- **Play terms:** the install and uninstall are recorded in the Google account's library and history,
  and Play Protect may scan the app. The store's terms may not allow automated use; you are
  responsible for complying with them and with the app's licence.

## 0.4.0 - 2026-12-19

The program starts the ADB server by itself, the Modem tab connects by
itself on a rooted phone, the live view takes the fastest way it can, and
file transfers and screenshots are faster. Still needs the companion 0.4.1.

### ADB server

- **Starts the ADB server when none runs:** at the start, and when the
  connection to the server is lost, the program looks whether a server
  answers on its loopback address. If nothing listens, it runs
  `adb start-server` on that port - found like fastboot (the chosen path,
  absolute `PATH` entries, the SDK, Homebrew and the usual folders, never
  the current folder), argv only, no shell, no pipes, a 10 s deadline, on
  a worker: the window shows "Starting the ADB server…" and never waits.
- **Another tool's server is never disturbed:** one that answers (any
  version) or merely listens is used as it is; no `kill-server`, no restart.
- **No adb found:** the page says where it looked, offers "Choose adb…"
  (saved in the settings) and the install command per system. Nothing is
  downloaded.
- **Safer start:** adb is looked for on a worker with a 2 s budget (a dead network drive in `PATH`
  never stops the window; cancel is honoured) and once per step; the port is looked at again right
  before `start-server` (another tool's server that came up meanwhile is not restarted); a port held by a
  program that is not an ADB server is left alone, said once, and not asked again for 30 s; the
  server's environment loses `ANDROID_ADB_SERVER_ADDRESS` and `ADB_TRACE` too; only on 127.0.0.1.
  The adb path in the settings is taken on Enter or when the field loses focus, not per keystroke.
- **Settings → Advanced → ADB server:** "Start the ADB server automatically"
  (on) and the adb path; `--no-adb-autostart` turns it off for one run.

### Modem

- **Automatic AT connect:** a phone with root and a supported model opens the AT channel by itself
  once when the Modem tab is shown (setting, on by default); never retried after a failure or
  Disconnect; 60 s deadline; the gate and the hard limits are unchanged.
- **A notice before the first automatic connect** of each phone (su may ask on the phone); the
  answer is kept per phone, a no is honoured. Never on the PC modem side. The command history keeps
  500 lines and leaves out lines with an identifier.
- **One transcript:** Catalog Run, Run the category and profiles land in the AT terminal and its
  history as if typed (masking kept); the view switches to the terminal.
- **Templates:** entries without an invocation go into the terminal as an editable line with
  `<placeholders>`; Run is off for them (tooltip), a line with placeholders is never sent;
  refused entries name their hard limit in the tooltip.
- **Without root:** one card says why AT needs root (no Android API, SELinux), what works (Radio),
  how to get root (Magisk docs) and offers the serial modems of this computer.

### Live view

- **The fastest way by itself:** companion H.264, companion JPEG, the ADB fast mode (on a phone you
  allowed it for), screenshots last. The status says the way and its numbers ("live – companion
  H.264, 58 fps", "fast mode (ADB H.264), 60 fps", "screenshots (slow, 3 fps) – because ..."); "slow"
  only where it is true. Screenshots show the reason in the line, with **Use fast mode**, **Install
  the companion** or **Update the companion** as one click. Before, any of these was a weak
  "screenshots over ADB (slow)" with the reason in a grey detail.
- **Fast mode's consent is remembered per phone** and withdrawn in the side panel; never used behind a
  no on the phone. "Remember" is not ticked by itself. The key is a salted HMAC-SHA-256 of the serial
  (256 bits, a random salt per install in the settings), no longer the 32-bit log id; consents of the
  older kind are dropped (asked again). A helper that dies after one frame ends in screenshots after
  three tries: only 30 s of streaming counts as a success.

### Performance

- **Pulls ask ahead:** a lane asks for up to 16 small files (1 MiB or less) at once, one round trip
  for a run; answers are read in order, a file that fails or is skipped never leaves the stream out
  of step. Pushes check their targets in batches (`stat_many`).
- **Screenshots over ADB** keep the raw picture in place (no second buffer) and halve it faster.
- **Benchmarks** for the live view, the GUI and the data paths (`examples/bench_stream`, `bench_gui`,
  `bench_pic`, `bench_data`) and a fake link with latency and a throughput cap for the tests.

### Review fixes

- A save that fails (a read-only settings folder) is logged once, and the fast mode's notice says the
  choice will not be remembered. The consent key is made once, not per frame. Escape in the adb path
  field discards the draft. A look for adb that is stuck (a dead share in `PATH`) is waited for again,
  never a new thread per retry.
- Tests: the pipelined pull (a missing file, a cancel, a newer local copy), the fast mode's retry loop,
  a look for adb that exceeds its budget, a relative `PATH` that does not depend on an installed adb,
  and that a refused AT line sends nothing to the modem.

## 0.3.0 - 2026-12-14

The Shell tab is a real terminal ([SHELL.md](docs/SHELL.md)): interactive
PTY sessions in tabs, an emulator of its own, root and app shells. Messages,
contacts and the call log are kept in an encrypted local cache per phone
([CACHE.md](docs/CACHE.md)). Files on the phone are made and edited in hex,
ASCII and UTF-8 views, saved without ever leaving a cut file. A hang or a
crash leaves its trace in `crash.log` (`kill -USR1` dumps the threads).
Still needs the companion 0.4.1.

### Shell

- **Terminals:** the phone's shell with a PTY (shell protocol v2, resized
  with the window; the legacy `shell:` on phones without v2, said in the
  tab), the exit status and Restart when a session ends, reconnected
  when the same phone comes back - never on another phone with its
  serial.
- **The emulator** (`axross-buddy-term`, no new crate): xterm-256color
  and truecolor, the alternate screen, scroll regions, wide and combining
  characters, mouse reporting (Shift goes around it), bracketed paste,
  the title, the cursor's style and blink. No clipboard access (OSC 52)
  and no title or colour reports for the phone.
- **Keys and text:** every key in both cursor modes, Ctrl and Alt combos,
  the function keys, IME. Ctrl+C is the interrupt; Ctrl+Shift+C copies,
  Ctrl+V and Ctrl+Shift+V paste (a setting makes Ctrl+V ^V); a paste with
  a line break or a control character asks first, every line shown whole.
- **Scrollback** with a limit of your choice, search (Ctrl+Shift+F),
  selection by word and line; the view stays put on new output while
  scrolled back.
- **Tabs** per phone, labelled by phone, a split view; Ctrl+Shift+T,
  Ctrl+Shift+W, Ctrl+PgUp/PgDn, Ctrl+Shift+E leaves the terminal.
- **Root shell (su)** only when root is found and only on your click -
  after a reconnect too - marked red; a plain tab is marked once `su` was
  typed there and a root prompt followed. **App shell (run-as)** from
  the Apps tab, for debuggable apps.
- **Display:** font, size, colour scheme (the themes'), cursor style - as
  the default or for one tab.
- **History** per phone between runs is opt-in (by the phone's hash);
  privacy mode keeps none; Clear history. **Snippets** are inserted
  without Enter.
- **A dropped file** goes to /sdcard/Download (or your folder), its
  quoted path typed without Enter.
- **Recording** a terminal to a file: opt-in, a new file only (0600),
  "● REC"; never in privacy mode.
- **Bounded:** hostile output, search and large copies never freeze the
  window (work-charged feeding, stepped search); a tab's scrollback holds
  at most 200 000 lines and 64 MiB.
- **Run command:** the one-shot mode of before.

### Local cache

- **Messages, contacts and the call log kept on this computer**, per
  phone, so the Messages tab shows them at once and only what is new is
  read: a conversation is read again only when its date or message count
  moved, and then only until a kept message; a delete further back is
  found by the count and the conversation read whole. RCS too (the chat
  copy, Google Messages' root read). "From cache, last synced …" says
  what is shown.
- **Encrypted, the key in the system's keyring** (Secret Service,
  Credential Manager, Keychain): every row sealed with ChaCha20-Poly1305
  under the phone's own key, bound to its phone, table, row and
  conversation; each conversation's rows covered by a sealed manifest (a
  row rolled back, deleted or added is told). SQLite hardened (defensive,
  no triggers, views or extensions), deletes truncated from the log, one
  process per phone (a lock file). No keyring, no cache.
- **Privacy mode means no cache at all:** the cache itself refuses every
  read, write and keyring call from the instant privacy mode is switched
  on (or the cache is turned off) - for every phone and every running job,
  whatever tab is shown, even an open waiting for the keyring; Settings
  then lists the cached phones by their file names only.
- **The open conversation's newest messages are read again on every
  change** (a status, read or delivery change shows at once); a
  conversation whose read failed is marked "not synced", never "synced
  now".
- **Safe against glitches:** a conversation missing from one listing is
  deleted only when a listing 30 s or more later lacks it too; a list
  read far shorter than the kept one (half or less of its last confirmed
  length - conversations, contacts, call log, chat copy) is taken only
  when a read 30 s or more later agrees, and a read of none only on the
  user's own read (Full re-check, the call log's Read again, Read Google
  Messages); a list held back says so ("kept from the cache: ..."); a
  keyring that is locked never makes the cache be wiped (a new key is
  stored before an old file goes).
- **Another window holding a phone's cache** (one still quitting): tried
  again after 1, 2, 4 ... up to 30 s, asking the phone and the keyring
  nothing meanwhile.
- **Settings → Privacy and messages → Local cache:** on or off, the
  phones with a cache, Forget per phone (not kept again until it connects
  anew), Clear all (filled again while on), Clear and turn off, Full
  re-check. Forgetting a Wi-Fi phone forgets its cache (by its cache id).
  Design and threat model: docs/CACHE.md.
- New crates (reviewed for the supply-chain gate): rusqlite 0.43.0 and
  libsqlite3-sys 0.40.0 (SQLite 3.54.1 compiled in), fallible-iterator,
  fallible-streaming-iterator, vcpkg (build time only). A new workspace
  crate, `axross-buddy-cache`.

### Diagnostics

- **crash.log** beside `buddy.log` (0600): a line for every start, every panic with its place
  and stack (never its text); `kill -USR1 <pid>` (Linux, macOS) writes every thread (its own with stacks)
  there and the program goes on (Windows: a named event, the threads' names); and when the
  window stops answering for 5 s, one such dump by itself (docs/TROUBLESHOOTING.md, "Logs and crash
  reports"). The same module as the other axross Rust tools (axross-shared `diag/diag.rs`, kept
  by `kit.lock`); the log stays `src/logfile.rs`'s; no new dependency.
- buddy-rt: `thread::set_start_hook`, a function every registered thread calls first; the program
  hands diag's `register_thread`, so a thread dump takes the job runtime's stacks too.

### Files: edit files on the phone

- **New file…** (toolbar, right click, Shift+F4) in the phone's folder:
  empty or with a typed text; a taken name is refused, nothing is ever
  overwritten (written under a temporary name, checked, `mv -n`).
- **Edit…** (right click, F4): the file in a tab above the panes, in
  three views of one buffer - **hex** (offset, hex and ASCII columns, 8,
  16 or 32 bytes a row), **ASCII** (other bytes as dots, kept) and
  **UTF-8 text**. Overwrite and insert, selection, copy as hex or as
  text, paste of hex or text, find (hex bytes or text, any case), go to
  an offset, undo and redo; the keyboard in every view, named for screen
  readers.
- **Every byte kept:** in the text view invalid UTF-8 is shown marked and
  written back byte for byte unless edited; CRLF and mixed line ends and
  a byte order mark stay (or are changed when asked).
- **Large files:** up to 16 MiB read whole with progress and Cancel;
  larger ones read-only, a page at a time, in parts of 4 MiB.
- **A safe save:** the file is compared with the version opened (size,
  time, SHA-256 on the phone) - changed, it asks with both hashes:
  reload, save as a copy or overwrite; the bytes go to a hidden file
  beside it, are checked by size and SHA-256 on the phone, given the
  file's owner and mode, and renamed over it - an unplug or a Cancel
  never leaves a cut file. Closing, reloading or quitting with unsaved
  changes asks.
- **Root-owned and read-only places** are refused with a clear message;
  root (`su`) only when chosen for that file and asked once more. A save
  as root keeps the file's owner, mode (owner first: setuid stays) and
  SELinux label; a program is never saved as root.
- **Never edited, root or not:** the phone's identity and NV places
  (`/efs`, `/persist`, `/nvdata`, `/nvcfg`, `/data/nvram`, ...), `/dev`,
  `/proc`, `/sys` - also through a link (root mode resolves the path as
  root, and writes nothing where the phone does not say where it leads).
- **Unsaved edits are never dropped unasked:** a phone that goes keeps
  them (the same phone gets them back; another one never), quitting asks,
  and a save that fails after Close brings the editor back.
- No file content in the log; copies to the clipboard only when you copy.

## 0.2.2 - 2026-12-10

An APK whose app is installed already is no longer simply sent: the
buddy compares first, and asks. Several apps are installed and
uninstalled at once, each step a row of one job. The ADB helpers run from
the installed companion's APK (companion 0.4.0) instead of being pushed.
Quit asks, whatever the key. Two reports against 0.2.1 are fixed: typing
into the live view no longer stops on a slow phone (no key is lost; what
0.2.1's users can do meanwhile is under "Typing into the live view"), and
a companion update installs the release it offers, never the older one
this program carries.

### Apps

- **Installed already:** before an install, the APK's package, version
  (code and name) and signing certificates are read - its
  `AndroidManifest.xml` and its signing block, an APK on the phone read
  in place with `dd`, never copied - and compared with the installed
  app's version, the SHA-256 of its APKs (`sha256sum` on the phone,
  toybox's, or - a phone with neither - the files read back and hashed
  here; where none can be had the question says the files were not
  compared) and its signing block. **The same file:** "Already installed" - Reinstall
  (the data stays) or Skip. **Another version or other files:** a
  question showing installed and new version, whether the signer is
  the same (or the same line through a rotated key), DIFFERENT (both
  certificates' start shown - only where both were read and differ) or
  not compared,
  and plainly that uninstalling deletes the app's data for that user -
  and, for another signer, that the data can't be kept in any way. It
  offers what works: **Update in place** (same signer, not older - the
  data stays; with "replace" on this goes on without asking),
  **Uninstall old, then install**, and for an older version "allow
  older version" (the default there: it keeps the data; a choice that
  deletes data is preselected only where it is the only one). The
  uninstall backs the installed APKs (base and splits, with `meta.json`)
  up to this computer first - on by default, its size shown - into a
  folder of its own (never mixed with an older backup), each file
  checked against the phone's SHA-256 before anything is uninstalled.
- **Before an uninstall** the new APK is checked, and nothing is
  uninstalled if a check fails: its v2/v3 signature (a changed APK is
  refused); that it is signed at all; a v1-only signature for an app
  that targets API 30+ on Android 11+; an IDE's test build
  (`android:testOnly`); an app that targets below API 23 on Android 14+;
  its minimum Android version and its native code's ABIs against the
  phone's. Then the APK(s) are copied to a folder of the buddy's own on
  the phone and each copy's SHA-256 compared with the checked file -
  only after that, and the backup, comes the uninstall; the install that
  follows is a new one, from those very copies (nothing waits across the
  uninstall). A v1 (JAR) signature is checked as present, not verified -
  Android verifies it, and refuses an invalid one only at the install;
  an APK with no targetSdk is judged by its minSdk (Android's own
  default), and a signing block with no v2 or v3 signer as one without a
  block. Copies a quit left behind are removed by the buddy's sweep of its
  files on the phone once they are an hour old. What Android can still refuse after that (a full phone, a
  policy) is said with the backup's folder. `pm uninstall -k` is not offered: where it could keep
  the data an update in place does that, and over another signer or an
  older version Android refuses the install anyway.
- **Android's refusal** (`INSTALL_FAILED_UPDATE_INCOMPATIBLE`,
  `..._VERSION_DOWNGRADE`, `..._ALREADY_EXISTS`) - an APK whose manifest
  does not read, a v1-only signature - opens the same question instead
  of only the error; what just failed is not offered again.
- **Never uninstalled without the click:** no "don't ask again". Only for
  the phone's current user (`--user N`); never a system app (it says
  why - only an update of the same signer can go over it); never an app
  another user or a work profile has too (Android keeps one copy: an
  uninstall for one user would not make room - it says to remove it
  there first); nor where which users have it can't be read (the
  users come from `pm list users` and `pm list packages --user`, never
  from dumpsys's text). The answer is carried out only after the phone's
  identity (that of the phone the app was read on), the installed app
  (version, its APKs' paths and SHA-256s) and the APK (its SHA-256,
  where it was read) read the same as when asked, and the choice is
  still one that is offered; quitting meanwhile asks first.
- An updated system app (dumpsys lists it twice) is compared as any
  other; the readers of the manifest and the signing block are bounded
  (strings compared by length first, at most 256 attributes an element)
  and fuzzed in the tests.
- **Uninstalled, then the install failed:** said plainly ("the old
  version WAS uninstalled … its data is gone"), with Android's reason
  and the backup's folder to install from.
- **A double click never answers two questions:** a held install's
  confirm takes a click only 0.7 s after its question shows with the
  phone checked, and only a press that began after that; the questions
  are numbered ("2 of 3"). The same APK installed twice is asked about
  once, and one answer for an app runs at a time.
- **Several at once** (several APKs, the Files tab's Install on Android,
  several phones): what can go on is installed, each app installed
  already gets its own question, one after another ("N more wait"), and
  **Skip all** leaves every waiting one as it is.
- **Several apps picked at once** in the Apps list - Ctrl-click,
  Shift-click, Ctrl+A, as in the Files tab - and **Uninstall N apps…**:
  one question names the phone and every app (version, user or system
  app, another user or work profile that keeps it) and says each app's
  data is deleted for the current user. System apps are listed apart and
  left out unless ticked; apps that don't read or that only another user
  has are left out and said. Each app's APKs are backed up first (on by
  default, checked against the phone's SHA-256; a failed backup leaves
  that app installed). The red confirm arms after 0.7 s and takes only a
  fresh press. One job with a row per app, **Stop after this app**, and a
  summary of what was uninstalled, failed and not done. One app's
  **Uninstall…** is the same, a batch of one: it now offers the backup
  too, and its confirm arms the same way.
- **Several APKs at once:** Install APK… picks several files and folders
  (single APKs, a base and its splits, folders of split sets); a drop of
  several files or folders and Files → Install on Android with several
  selected go the same way. Each APK's manifest says its app (on the
  phone read in place, at most 16), so a base and its splits go in one
  session and APKs of different apps go in separate ones - a folder's
  APKs too; two versions of one app given together are refused ("pick
  one"). APKs whose manifest doesn't read (on the phone: also more than
  16) are grouped by their file names only where one plain name has
  split-named ones (`split_*`, `config.*`) with it - those names are then
  all there is to go by - and the summary says so; otherwise each goes
  alone. One job with a row per app, Stop, and a summary; held installs
  asked as above.
- **The question's controls wait too:** within a question's 0.7 s its
  choices, backup and system-app tick take no click either. Once armed,
  its confirm takes a mouse click that began after arming, Enter or Space
  pressed on it after arming (a key held through the wait does nothing),
  and a screen reader's click.
- Every install path goes through the one check: Install APK… (this
  computer or the phone), the path field, a dropped APK, Files → Install
  on Android (this phone, another phone, a folder of splits), and the
  several-phones view. The companion's and Magisk's installs keep their
  own pinned-certificate checks.

### Files

- **The mouse's Back:** the middle (third) button and a mouse's side
  "back" button go back to the folder before, its side "forward" button
  forward again - in the pane under the pointer (this computer's, the
  phone's, another phone's) and in the "Install APK…" browser, as
  Alt+Left/Right do; a new folder forgets the way forward, as in a
  browser. A middle click never opens, selects or drags a row.

### Window

- **Quit asks, whatever the key:** egui's own Quit keys are off - they
  closed the window on Ctrl+Q, Ctrl+Shift+Q and Ctrl+Alt+Q past the
  question asked while a change is written (Ctrl+Alt+Q is also how "@" is
  typed on a German keyboard under Windows). Quit is exactly Ctrl+Q (⌘Q on
  macOS), asked first as before.
- **macOS:** the window starts without winit's default app menu, whose
  Quit took ⌘Q before the window saw it and quit without asking. ⌘Q now
  asks as everywhere. Gone with that menu is the whole app menu: About
  axross-android-buddy, Services, Hide (⌘H), Hide Others (⌥⌘H), Show
  All and its Quit item; the Dock's Quit and logging out still quit
  without the question.

### Typing into the live view

Typing on a slow phone stopped again and again (the user's report after
0.2.1): every piece of typing waited for the one before it, each a call
to the phone (100-500 ms through the companion or `adb shell input`); past
1 s a piece was dropped ("dropped: it waited N ms for the phone") and the
rest of the run held until a click. On the fake phone, typing a terminal
command line at ~10 keys a second (bursts of 20 at 25 a second), 14 of 127
keys arrived through a companion whose insert takes 150 ms, 5 of 127 by
`adb shell input` (250 ms a call). Now all of them arrive, once and in
order:

- **Pieces joined:** typed text waiting in the link's queue goes as one
  piece (one call) instead of one per piece, up to 1 KiB.
- **Typing may wait longer, where it can't land elsewhere:** a piece of a
  typing run goes up to 5 s late (`TYPING_QUEUE_EXPIRY`; taps, swipes and
  the other keys keep the 1 s limit of chaos BUG-15) - when the companion
  checks it against the run's field right before it is typed, or the app
  in front, looked at just now, is the one the run began in. Past that a
  piece is dropped and the run held, as before (no message with a hole,
  review 5 N5-M2). A tap (or Back, Home, ...) dropped as late now holds
  typing too: it would go to the field the tap meant to leave.
- **Said in the view:** "Typing is N s behind: the phone is slow - every
  key still goes, in order", and while a run is held, that a click into
  the view types again.
- **Never dropped on the way:** keys the link's queue has no room for wait
  in the window, in order, said as "N key(s) wait here"; before, they were
  dropped without a word.
- **The look at the window in front** (the guard for the companion's own
  screen) by `dumpsys window windows` - the fast mode, ADB input - is made
  ahead on a worker while the user types or taps, instead of on the
  link's thread before each piece (100-700 ms on a phone): typing in the
  fast mode went from 318 ms to 85 ms (median, fake phone with a 600 ms
  `dumpsys`). Taps and keys use a look ended at most 300 ms before, as
  before; a piece of an ongoing typing run one begun at most 1.2 s before.
- **The focus** stays on the view in the narrow and the wide layout (its
  id no longer depends on the layout); an input method's committed text
  (a dead key's accent) is typed too.
- **The fast mode's TEXT** carries at most 4096 bytes: a longer paste goes
  in pieces instead of being cut.
- **Touches as they happen** (the fast mode's taps and swipes, the
  companion's `input.touch`) went to the phone without the guard for the
  companion's own screen that taps and keys have (012-security L4): now
  checked too, from the front watch's look (ended within 300 ms, as for
  taps) - never waited for on the link's thread. A stroke without a fresh
  look waits for the next one (at most 2 s; everything after it waits
  behind it, nothing overtakes it); on the companion's own screen nothing
  of it is done, said.
- **A look that does not come** is never taken as "not the companion's
  screen": nothing is typed or tapped, said ("the window in front could
  not be read"). A phone whose look takes 0.7-1.5 s (an older phone, ADB
  over Wi-Fi) still works: the link's own look by `dumpsys` waits up to
  1.5 s, as the front watch's, and a touch up to 2 s for its look. The
  time input waited behind such `dumpsys` looks, or behind a touch held
  for its look, counts as the phone's, not as the input's own wait (still
  at most 1 s) - each input only its own wait, and at most 1.5 s in all:
  an input is sent at most 2.5 s after it was made (a piece of a typing
  run already bound to its field through the companion, which checks it
  against that field, at most 5 s + 1.5 s). `dumpsys` is credited because
  without it such a phone loses the typing after every click - not
  because its look is fresher (it samples the window at some unknown
  point). The exposure, plainly: on a slow phone the first typing after a
  click, and the click, can be done up to 2.5 s late (before: 1 s),
  possibly into an app that came to the front in between; the
  companion's own screen is refused whenever the look saw it. The
  companion's look at the window in front never counts as the phone's
  time: there typing right after a click keeps its own 1 s. Inside a typing run a look
  that did not come in time is stood in for by the last one that did,
  begun at most 2.7 s before - a verdict kept from such a look is never
  reused past that bound.
- **With 0.2.1** (before this release): type into the side panel's "Text:"
  field and press "Type", or paste with Ctrl+V - each goes as one piece; or
  use the fast mode with "Keyboard as a real keyboard (HID)", whose keys go
  to the phone as a keyboard's. In 0.2.2 its reports keep their order
  behind other input; a report that waited over a second with keys down
  is sent as "all keys let go" instead (said) - never pressed late.

### Input to picture, by stage

"Input to picture" now counts to the first picture that came after the
phone was asked (a picture already on its way said nothing about the
input), and is told by stage: the wait here, the look at the window in
front, the call that injects the input, the phone (the app's redraw,
capture, encoding and the way here), decoding and showing. On the fake
phone everything on this computer's side - wait, decode, show - takes
under 25 ms; the rest is the phone's. The companion's encoder had no
latency settings (companion branch `low-latency-mirror`).

- **A lost picture recovers within about a second:** while a key frame
  is awaited, the buddy asks the phone for it again every second, so the
  live view comes back within about 1 s instead of up to 10 s; a request
  that fails is said.

### The ADB helpers from the companion's APK

- The companion 0.4.0 carries the code of the three ADB helpers (the
  phone audio's, the fast mode's and its views', the screen-off one) in
  its APK. On a phone with it installed the buddy runs a helper from the
  installed APK (`CLASSPATH=<its base.apk> app_process`) and pushes
  nothing - after checking that `pm path` names one plain `base.apk`, its
  SHA-256 (on the phone) is a known companion release (pinned, or in a
  signed `SHA256SUMS`) of 0.4.0 or newer, and its signing certificate is
  the pinned one (the APK read back once per digest). The start command
  checks the digest again right before `app_process`: an APK replaced or
  moved since the check runs nothing (src/helper_source.rs).
- Without the companion, with an older one, or when any check fails, the
  helper's pinned jar is pushed as before: mirroring a phone needs
  nothing installed. The jars stay in the release archives.
- The screen-off note, the views' windows, the fast mode's status and the
  phone audio's status say which way: "helper: from companion 0.4.0" or
  "helper: pushed".
- Each helper is run from the APK only when the companion is not older
  than the helper's jar this build pins (the rule signed releases' jars
  follow): when a helper's pin moves on for a fix, an older companion's
  helper is never run - the pinned jar is pushed.
- A helper from the APK that refuses its arguments or speaks another
  protocol (a newer companion's) gets the jar pushed instead of failing.
- The start command single-quotes the APK's path, and only a path of
  PackageManager's shape is taken; the screen-off helper is given the
  APK's digest and checks it once more before it starts its guard.

### Companion 0.4.1

- The daily check of the companion's releases knows a newer release as
  soon as its signed `SHA256SUMS` verifies, before anything of it is
  downloaded: a companion installed another way (an APK fetched from
  GitHub by hand) is recognised as a released build - once that APK's
  signing certificate, read back from the phone, is the pinned one too:
  the release key alone never makes an APK of another certificate a
  release. A release on the program's deny-list is never offered or
  trusted on a phone. That read-back of the APK stops with what asked for
  it (the live view, Messages), is done within a minute, and once per APK
  at a time.
- The companion the release ships and the live view needs is **0.4.1**
  (`setup::NEEDED_RELEASE`) - its low-latency screen encoder and faster
  key-frame recovery - pinned by its APK's SHA-256; the three helpers'
  jars are pinned at 0.4.1 too (audio, fast mode, screen-off). 0.4.0's
  pins stay (a phone with it is a known release; its helpers are run
  from its APK only where they are not older than this build's jars).
  The four digests were checked against the release's `SHA256SUMS`, its
  `SHA256SUMS.sig` against the pinned companion release key, and the
  downloaded files against the sums.
- The quickstart, README-full and SECURITY name the 0.4.1 download.
- **Companion updates install the offered release** (reported against
  0.2.1: "the update says 0.4.0, but it installs 0.3.1"). With a Messages
  session open - it has no "stop" - or the live view running, the
  **Update** button of "Companion updates" stayed disabled, and the one
  install button beside it, "Reinstall 0.3.1 from this download", put the
  carried, older release back on. Now **Update** works while they run (the
  click is the yes; they connect again to the updated companion; the
  automatic update still waits for an idle phone); the carried release's
  install is not offered beside a newer verified release, nor over a
  companion newer than it - and the install itself refuses that before
  anything reaches the phone; an update's outcome names the version read
  back from the phone, not just pm's "Success". A newer companion release
  installs this way without a new buddy, as before.

### Security and robustness

- **Messages: a send or the outbox no longer reads as "busy" because a
  process is being started.** A child process this program starts holds a
  copy of its open files until it runs its own program, and with it the
  lock of a send's lease or of the outbox: a lease just let go looked held
  by another process - a resend answered "busy" instead of "sent
  already", a check was skipped, the outbox could be opened as a view
  only. A lock that looks held is now looked at again for half a second
  (a starting process lets go within milliseconds; a real holder holds it
  for the length of a send). Never a second SMS either way: "busy" sends
  nothing.
- **An APK's signature is checked as the file is read** (before an
  uninstall that makes room for it): only its end record, its signing
  block (at most 16 MiB) and one 1 MiB chunk at a time are held, however
  large the APK - before, an APK up to 1 GiB was read whole into memory,
  and a larger one was not checked at all. Tested with a 1.1 GiB APK.
- **serde_json 1.0.157:** RUSTSEC-2026-0649 and RUSTSEC-2026-0650 fixed
  (0.2.1 shipped 1.0.154): a `RawValue` that could hold text that is not
  one JSON value, and a crafted `$serde_json::private::RawValue` that
  overflowed the stack - the companion's frames are read with
  `raw_value` on, so a hostile app on the phone could crash the program.
  The crates' requirement is 1.0.157: a `cargo install` gets it too.
- **serde 1.0.228:** 1.0.229 was yanked on crates.io; back to 1.0.228
  after a review of the difference (the supply-chain gate's baseline).
- **Quitting while an app is replaced** asks with its own words: before
  the uninstall, that quitting stops the replace with the old app still
  there; after it, that the phone is without the app until the new one
  is in, and where the old one's APKs are backed up - "Let it finish"
  first, "Quit anyway" beside it. An uninstall whose answer was lost
  says the old version's state is not known (never "still installed"),
  and names the backup.
- **Typing never lands in another app:** the first piece after a tap
  waits at most 1 s, as any input; only a run already bound to its field
  (the companion checks each piece against it) may wait up to 5 s. A tap,
  a touch or a key that was not done (no look at the window in front in
  time, refused there, an error) holds the typing after it, in the fast
  mode too, until the user clicks into the view again; "Show the switch"
  and the accessibility settings begin a new run. A look at the window
  in front that does not come is "not known" - input is not done - never
  "not the companion's own screen". A key of the HID keyboard that waited
  over a second is let go instead of pressed late.
- **The helpers' deny-list** covers the jar too: a companion release
  whose APK is denied has its helpers run neither from the APK nor as
  its jar. A release build with debug assertions on is refused (the
  tests' trust overrides are read only in a debug build). An APK's
  signature is read once per hash, an algorithm listed twice refused.
- A second, other APK of an app whose question waits is said, not
  dropped unsaid; an Update of the companion waits for an install of it
  from the Companion tab; the mouse's Back/Forward wait while a new
  folder's or a rename's name is typed.

### Tests and CI

- The fake phone's package manager refuses a session that mixes apps,
  has two bases or none, as pm does - so a grouping that would send two
  apps in one session can't pass a test unseen.
- On Windows the fake ADB server keeps its connection threads for the
  whole test binary (a thread took up to 1.6 s to start on the runners),
  and the install tests share one job runtime: there `install_replace`
  took 1112 s, now each of its tests stays under 5 s. A slow test of it says where its
  time went, as a notice on the check run.
- The fake's open-connection list loses a connection however its serving
  ends; `buddy_adb::conn::set_connect_hook` (tests only) is hidden from
  the crate's documentation.

## 0.2.1 - 2026-12-06

The file manager finds things fast: type a name's first letters to jump
to it, Ctrl+F for the filter (now with `*` and `?`), and a search in the
subfolders on the phone and on this computer - in the "Install APK…"
browser too. And a fix to the update checks' signature.

### Files

- **Jump to a name:** with a list focused, a letter selects the first
  name that starts with it (and scrolls there); more letters within a
  second make a longer prefix, the same letter again goes to the next
  name with it. Folded as the phone folds names (`Ä` is `ä`), accents
  count; in the sort's order, never the ".." row. No such name: said in
  the status line, nothing moves. Only keys without Ctrl, ⌘ or Alt:
  every shortcut keeps its meaning. Screen readers hear the name. In
  every pane (this computer, the phone, another phone).
- **Ctrl+F / ⌘F** puts the keyboard in the focused pane's filter; Esc
  there empties it and gives the keyboard back to the list. The filter
  takes wildcards: `*.jpg`, `IMG_2026??*`; plain text still means
  "contains".
- **Search subfolders** (the magnifier beside the filter, or Enter in
  it): one `find -iname` on the phone (`ls -R` on Android 5 and older),
  a walk on this computer that follows no link; at most 16 folders deep
  and 1,000 results, hidden files as the setting says, on a worker with
  its count and Cancel. The results replace the pane's rows with a
  Folder column: Enter or a double click opens a result's folder with it
  selected, and copy, move, delete (asked and checked as always),
  rename, drag and drop and Install on Android work on them. Every
  argument is quoted: a name or a pattern with quotes, `$()`, a newline
  or a leading `-` is only ever a name. The log keeps counts only.
- **Tab** in a path field completes a folder's name (nothing to complete:
  Tab leaves the field, as everywhere).

### Apps

- **"Install APK…"** has the same: the jump to a name, the filter with
  Ctrl+F, **Find APKs in subfolders** (`.apk`, `.apks`, `.xapk`), a path
  field with Tab completion, and quick places - Downloads, the phone's
  Download, and the folders APKs were installed from lately.

### Security

- The update checks (this program's and the companion's) never use a
  weak Ed25519 key: all 14 of the reviewed list (the 8 small-order
  points, the 6 non-canonical encodings) and every other non-canonical
  one are skipped, not only the all-zero key, and with no usable key left
  nothing verifies (axross-shared release-spec R6; ring accepts a forged
  signature for such a key). The pinned keys are real ones: this was not
  open to an attack, the refusal is now complete.

## 0.2.0 - 2026-12-06

The live view much faster (H.264, the ADB fast mode), the phone's camera
and apps in windows of their own, keyboard and gamepad as HID devices,
the phone's screen dark while mirrored, quick switches and a one-click
bug report (a Tools tab), a Backup tab (media, messages, contacts, the
call log), a Boot and root tab (unlock, Magisk, TWRP, sideload, factory
images, GSI), a Health tab, Wireless ADB, a tab of its own for the
companion with updates delivered from this computer, wake and unlock
from the computer, the Modem tab, why messages are missing and RCS
chats, the phone's sound on the computer, files from phone to phone and
actions on several phones at once - and a new design. It needs the
companion 0.3.1 (protocol 2, revision 5, and its ADB helpers' jars).

### Since 0.2.0-preview.1

The fixes of four independent reviews of 0.2.0-preview.1 (security,
privacy, robustness, correctness). With the companion 0.3.1 an
interrupted SMS restore also ends on the phone when the connection is
gone; 0.3.0 still works.

#### A new design (Hallmark): amber is you, blue is the phone

- **The look:** one rule for colour everywhere - the accent marks what you
  do and choose (the one main button, the page you are on, the row you
  picked, your messages, the focus ring), the cool colour what a phone
  reports (readings, live state, unread counts, progress); the rest is
  graphite or a cool paper in three steps with hairlines, no shadows;
  status colours only with a word and a glyph. Two bundled faces (SIL OFL
  1.1): **Host Grotesk** for text, **Atkinson Hyperlegible Mono** for what
  was measured; Greek and Cyrillic fall back to egui's Ubuntu-Light (kept
  rather than adding Noto Sans: it covers the same scripts at no extra
  size). An own line icon set, drawn by the program (no icon font).
- **Themes:** **Graphite** (dark), **Daylight** (light) and a new **High
  contrast** (7:1 for every text), with **Follow system** switching
  Graphite and Daylight live; the themes of 0.1 - **Dark**, **Light**,
  **Neon Dusk**, **Slate**, **Paper** - kept, in the new system (each its
  own pair of "you" and "phone" colours). Every pair that is read is
  checked (text 4.5:1, 7:1 in High contrast; field edges and the focus
  ring 3:1; the accent as text too). A `themes.toml` of 0.1 still loads:
  its colour names are read as the new tokens, and a notice says which.
  **Reduce motion** (follows the system where it says).
- **The window:** a sidebar under the **phone switcher** (connection,
  battery; **Ctrl+P**, **Alt+1…9**), the pages in sections (Phone,
  Inspect, Tools, Boot and root), **All phones** (the phone table and the
  actions on several), **Settings** as a page (**Ctrl+,**), a status bar,
  **Ctrl+K** "go to, or do", **Ctrl+1…9**, **F1** the keyboard sheet, and
  the `…` menu beside the name in place of the File, View and Help menus.
  The window opens where you left off: the last phone (kept as a hash of
  its serial) at its page. A 2 pt focus ring on every focused control.
- **Messages, reworked:** conversation rows with initials avatars (a
  stable colour per contact), times, unread counts, Group and RCS
  markers, pinned conversations (right click), a search over what was read
  with the hits marked, and **Chats / Contacts / Outbox** in one control;
  the thread as bubbles grouped by sender with day separators and local
  times (UTC on hover), your sends' states under them (Sending, Sent,
  Delivered, "The phone did not say whether it went" with **Ask the
  phone** and **Forget…**, Not sent with **Send again…**), **Load older
  messages** keeping your place; the compose bar with a **SIM picker**
  (dual-SIM phones: the conversation's SIM, from the companion's
  `telephony.info`), the counter as the phone counts and the SMS it
  becomes, the send check **inline** (Enter, then Enter again; Esc goes
  back), and a note before writing in a group that a reply goes as one SMS
  to each member; **New message** (Ctrl+N) with To chips and suggestions
  from the contacts; the diagnostics line under the list and a **Sources**
  dialog (SMS and MMS; RCS from Google Messages' database with root; the
  chat copy); privacy mode with hatches of a fixed width (no length leaks)
  and neutral avatars, the search off. Every send rule of 0.1.2 stays: one
  question, on disk before it goes, never twice, "Not sent" only with
  proof. New in **Settings → Privacy and messages**: the check can be
  switched off for replies in **known one-to-one conversations** only -
  groups, new numbers and "Send again" always ask.
- **Messages, with the companion 0.3.1** (its additions within revision
  5, each by capability; 0.3.0 still works): MMS pictures as thumbnails in
  their bubbles (`mms.thumbnail`; with 0.3.0 "click to load" fetches the
  whole part), **Search the whole phone** (the companion's store), **Open
  on the phone** (`thread.open`; else Android's intent over ADB); a details
  pane; RCS messages of the same person merged into the SMS conversation.
- **Toolbars and tables:** the Screen and Files toolbars in the design's
  drawn icons (each named, with its tooltip), Apps as a table with
  switches, Modem/AT's views as tabs, a phone in fastboot mode with its own
  sidebar (Fastboot, Bootloader info), the status bar's jobs opening the
  jobs list. Time budgets for 5,000-row lists (conversations, a thread,
  Apps, Files, Logcat).
- **Every page** in the design's components: page headers, panels, chips,
  banners, empty and loading states, tables without stripes (sizes and
  times in the mono face), readings on Device info, the Screen page's live
  view beside its side panel, and the **dangerous-action gate** (a bad
  edge, the typed serial with paste off, the confirm in the danger style).
- **After the design's review (UI, platforms):**
  - Messages' search runs on a thread of its own, and a contact's number
    is matched against the conversations through an index: a frame used
    150 ms with 2,000 contacts and 2,000 conversations (0.9 s with 5,000 of
    each), now a few. The time budgets search with 5,000 contacts.
  - The send check stays with its conversation: opening another one, a new
    message or another source puts it away unanswered (it offered "Send
    now" to the first conversation's number under the second one).
  - Messages fits small windows and large scales: the list or the
    conversation (with **Back to the list**) when both don't fit, the
    details over the conversation, the header's tools in a **…** menu, the
    compose field around **Send**; a reply's state is never cut at the
    edge. The conversation list is walked with the arrows, Page Up/Down,
    Home and End, and is one stop of Tab.
  - Windows: no console window flashes up at the start (the reduce-motion
    check read the registry with `reg.exe`; it asks user32 now), and every
    program the app starts goes without one.
  - Icon buttons show their name on keyboard focus too; **Ctrl+P** puts
    the focus into the picker (arrows, Enter, Esc back); the sidebar's
    counts are in their names ("Messages, 5 unread"); **Ctrl+F** in
    Logcat goes to Find; a conversation is pinned from its details too.
  - Daylight's switch: its "on" track edged in the strong accent (3:1 and
    more in every theme); the phone's colour dot beside its name in the
    page header.
  - **All phones** as a table (phone, serial, state, connection). Screen in
    a narrow window: the live view first, its panel below it.
  - The program's icon in every package: the desktop entry's PNG (Linux),
    the bundle's `.icns` (macOS), the program's `.ico` (Windows, linked
    in by `build.rs` - no resource compiler or crate needed).
  - A gamepad pulled out sends one neutral report (nothing held stays
    pressed on the phone).
  - "Reply by SMS" to an RCS chat only when its number is known.

#### Updates

- **Also offer pre-releases** (the `…` menu, off by default): the check
  reads GitHub's list of releases and offers the highest version there -
  previews and release candidates too, shown as "0.2.0-preview.2
  (pre-release)" - checked exactly as a release is (the signed
  `SHA256SUMS`, the archive's SHA-256, never a downgrade); drafts never.
  Versions follow semver's order, so a preview is offered its final
  release with the setting off too. When a check runs is unchanged.

#### Security

- **Root with Magisk:** only a patched image the Magisk app made after
  this run's copy is fetched (the phone's media store names each
  Download file's maker; any app can put a file there), and only when it
  is a Magisk patch of exactly the stock image (the same header, kernel
  and other sections, another ramdisk; Magisk's `skip_initramfs` patch of
  an uncompressed legacy kernel is taken). The media store's answer is
  read only when every row is well-formed, one row per name, in Download
  itself. Its maker, time and SHA-256 are shown before the flash.
- **Relock:** the factory image of the running build is needed, and the
  lock waits for the boot images' comparison in fastbootd (every
  fetchable partition the factory image carries; one that can't be read
  refuses). A change made in the Fastboot pane after the check makes it
  stale. "OEM unlocking" off fails the check.
- **An app with its data (root):** a restore checks that the backup is of
  the app named (`meta.json`) and that every member of `data.tar` stays
  inside the app's folder (no absolute names, `..`, writes through links,
  device nodes, no hard links); it is sent straight from the backup into
  a private folder on the phone and hash-checked, extracted aside and
  swapped in by renames (the old data moved aside first and moved back
  if the swap fails). System apps are refused. On the phone the archive is made in a
  private folder (umask 077, never `chmod 644`); here the backup is 0700
  with `data.tar` 0600.
- **Modem:** the hard limit (no IMEI, raw NV or factory-mode writes) can't
  be passed with control characters any more: a command with one is
  refused, and the check also runs on the line with control characters
  removed, with backspaces applied, and as a 7-bit modem reads its bytes
  (V.250: U+0088 is "B" and backspace there); non-ASCII is taken only
  inside quotes; a message body can't end itself early (a character the
  modem reads as Ctrl-Z or ESC); `ATS3`/`S4`/`S5` are not offered.
  SIM PINs and PUKs, phonebook and message addresses, dial strings and
  numbers written with separators are masked in the journal and exports.
- **Factory and GSI archives:** sizes bounded in memory (512 MiB) and on
  disk (by the archive's size), the disk's room checked first.
- Helper jars of a signed companion release are taken only as that
  release's own, never older than the pinned helper; helper downloads are
  written exclusively. The APK verifier uses checked arithmetic
  throughout.

#### Privacy

- **Privacy mode is one switch** for every phone, as the spec says:
  turning it on for one phone no longer leaves another unmasked, and
  selecting another phone no longer saves it off.
- **Root copies never stay on the phone:** the copy of Google Messages'
  database is deleted also when the read is stopped or the program quits;
  what a cut cable left is removed at the phone's next connect (or with
  root at the next root read), and local leftovers of a killed process at
  the start.
- A contacts file handed to the Contacts app is removed at the phone's
  next connect once it is over an hour old.
- The modem journals are pruned after 30 days; a text-mode `+CMT`/`+CDS`/
  `+CBM` message body is hidden by privacy mode and masked exports.
- The call-log CSV no longer changes the chosen folder's mode; in
  privacy mode the call log's search is off.
- The log scrubber also masks `key=value` numbers, numbers with spaces,
  MAC addresses, zoned IPv6 addresses, ICCIDs ending in F and
  wireless-debugging service names.
- The unlock dialog wipes a cancelled PIN at once; privacy mode hides a
  drawn pattern. The first-start question names the companion's daily
  check; the camera window says the indicator shows on Android 12+.
- SECURITY.md lists everything `settings.json` keeps.

#### Robustness

- **The ADB fast mode and the camera/app windows have a heartbeat:** a
  phone that goes quiet shows "no answer from the phone for N s" after
  3.5 s instead of "Streaming" over a frozen picture; input made meanwhile
  is dropped and said; after 15 s the fast mode reconnects and a window
  ends. With the companion 0.3.1's helper every input also carries a
  deadline in the phone's clock (1.5 s): input that reaches the phone
  later - held in a dropped Wi-Fi link - is not done (a release still is,
  a HID device goes to "nothing pressed").
- **SMS restore:** the restore is ended on the companion on every way out
  (an error part way, a cancel, the phone not answering), so the companion
  asks for the default SMS role to go back and takes the next restore; a
  part restore says how many SMS were written and that the messaging app
  must be made the default again; quitting during a restore asks first.
- Backup: one run per phone at a time (USB and Wi-Fi at once no longer
  break each other); Cancel during the last verify is prompt.
- App data restore: Stop, and quitting asks first; the app's data is
  replaced only after the archive was extracted.
- Sideload: the silence while recovery installs is no stall; the pane says
  the phone is installing.
- Phone to phone: an earlier job's hidden part files are swept on the
  target; two sources folding to one name with "Rename" keep both.
- A job that panics no longer leaves its feature busy; helper starts can
  be cancelled; an open camera/app window holds no worker slot; part files
  a quit left are swept (bug reports, the companion-update cache).
- The modem's "channel busy" message names an earlier session that still
  holds it.

#### Correctness

- **Factory flash:** a real Pixel factory image with a radio is no longer
  refused - the radio's version is spelled `-b-` in Google's file names and
  `-B-` in `android-info.txt`, and a version taken from a file name is now
  compared without case (the comparison with the phone's own `getvar`
  stays exact, as fastboot's). A bare `name=value` requirement line is
  read as `require`, as fastboot does.
- **Quick switches:** Wi-Fi "off because of airplane mode" (3) and
  Bluetooth 2 are read and restored as off; a custom dark-theme schedule
  is read and put back on Android 13+ (refused up front on 11-12); mobile
  data is read per subscription on multi-SIM phones.
- Health: battery current and charge counter units are decided per source
  (a few mA at the charge limit, a low charge counter read right).
- Restore items are bounded in UTF-16 units, as the companion counts.
- Phone audio plays at the rate the helper says; an H.264 decoder remade
  after a fault gets the stream's parameter sets again.
- An MMS picture is decoded by its own signature (a GIF, WebP or HEIC
  part is said, not misread as JPEG).
- Message counts leave MMS reports out with older companions; SIM numbers
  of the call log agree between the companion and the shell; pairing
  accepts an mDNS serial ending in a dot.

### Wireless ADB

- **Wireless ADB** ("Connect over Wi-Fi…" above the phone list): pair a
  phone by **QR code** or **pairing code** (Android 11+: Developer options
  → Wireless debugging), connect, and reconnect known phones with one
  click - remembered by their wireless-debugging ID or serial, never by
  address, never with a code. A Wi-Fi drop is reconnected while the window
  is open (0.5 s to 15 s pauses), a new address is found by the phone's ID
  through the adb server's mDNS, and the selected phone is followed with
  its identity checked. **Older phones:** `adb tcpip` from a USB phone
  (its Wi-Fi address read, a warning that port 5555 is open to the network
  until it restarts) and **Back to USB**. The phone list says Wi-Fi or USB,
  the signal, and "same phone" for one phone on both. All of it through
  the adb server (`host:pair`, `host:mdns:check`/`services`,
  `host:connect`/`disconnect`, `tcpip:`, `usb:`), on workers. Pairing codes
  and the QR password (from the system's CSPRNG, one pairing each) are
  never logged or saved; addresses are hashed in the log, and the log's
  scrubber replaces any left. The QR code: `qrcodegen` 1.8.0 (Project
  Nayuki's encoder, no dependencies, no unsafe; reviewed into the
  supply-chain baseline).
- `scripts/third_party_licenses.py --output` writes again (a typo from the
  Python 3.9 rewrite).

### The companion's tab, wake and unlock, Quit, ".."

- **Companion tab** (the user: "there's no tab of its own for the
  companion"): per phone, everything about the companion in one place -
  installed or not, its version against the one needed ("older than
  needed"), the build (a pinned release, or an unknown build and whether
  it was accepted, with **Accept this build…** here too), the protocol
  revision and capabilities from `hello`, connected or why not (the U1
  reasons), the last error; **install / update / reinstall** (the APK
  beside the program or the pinned download) and **Uninstall…** (asked
  first, identity checked); the **switches** with their state and **Open
  the switch on the phone** (nothing is switched from here; remote
  control stays off until the phone's user turns it on, one tap); its
  **Android permissions** from `dumpsys package` with **Grant over ADB**
  (click only) and the Android 13+ "restricted settings" hint; the
  **services** - accessibility, notification listener, battery
  exemption, default SMS app - each with **Open the settings page on the
  phone** (the Settings screen per Android version); **Test the
  connection** (handshake and `hello`), the open sessions, and **Copy
  diagnostics** (versions, revision, switches, permissions - no serial,
  number, name or other app). Everything on workers. The Device info tab
  has a one-line summary with a link to the tab. The reasons that said
  "the Companion pane" name the tab now.
- **Wake, Unlock…, Lock** in the live view's toolbar and on the Device
  info tab (the user: "there is no unlock button"), over `adb shell
  input`: Wake (`KEYCODE_WAKEUP`), Lock (`KEYCODE_SLEEP`, the power key
  only if the screen stays on), Unlock - a swipe lock goes at once; a PIN
  or password is asked for and typed (`input text` and Enter, ASCII
  only); a pattern is drawn on a 3×3 grid and sent as one gesture (`input
  motionevent`, Android 10+) where `uiautomator dump` finds the phone's
  pattern view - never at a guessed place. The secret is held for the one
  attempt only, never logged, saved or shown (an error that echoes it
  shows it hidden); no attempt is repeated by itself, and after two wrong
  tries the program offers no more for that phone (Android's lockout and
  wipe-after-N policies count them too). Needs USB debugging; works
  whatever the companion's switches say - said in the dialog.
- **Quit:** File → Quit and **Ctrl+Q** (⌘Q on macOS), through the same
  question as the window's close button while a change is written.
  **Help → Keyboard shortcuts** lists the keys.
- **Files: a ".." row** at the top of each pane's list (on by default;
  Settings → File manager → "Show a .. row", kept): double click or Enter
  goes up, Home lands on it; never at a root (`/`, a drive), never
  selected, copied, moved or deleted, and the sort, the filter and Ctrl+A
  leave it alone. The "Hidden files" box (off by default) says what it
  shows, and the shortcuts list names it.

### The Modem tab

- **The Modem tab** (docs/README-full.md, "The Modem tab"): the phone's
  radio without root - the SIMs, operator, network type 2G-5G, roaming,
  SIM state, registration, signal with a history graph, cells - from
  dumpsys, the `gsm.*` properties and the companion's `telephony.info`
  (protocol 2 revision 5, where the companion offers it); with root, an
  AT terminal to a Pixel's modem through a relay of the phone's own shell
  (nothing installed), or to a serial modem on this computer; the research
  catalog of 1,269 AT commands with risk classes, SMS PDUs, USSD, a
  read-only devinfo report.
- **Pixel models:** the model, SoC (Tensor G1-G5, Qualcomm), modem
  (Exynos 5123/5300/5400, MediaTek, Qualcomm) and baseband are detected,
  and the tab says per model what works and why: Pixel 6-8 supported,
  Pixel 9 unverified (only when asked), Pixel 10, the Qualcomm Pixels and
  the Pixel Tablet not supported. A table in the long README.
- **Without root** the tab says the AT terminal needs root (Magisk; on
  the 0.4.0 roadmap) and Connect stays off; root is looked for without
  asking on the phone.
- **Hard limits:** never an IMEI, MEID, serial or MAC write; `AT+GOOGSETNV`
  refused in every form; no factory or boot mode switch (`AT+GOOGSETFTM`'s
  set form), no devinfo write - in any mode, checked on the line as the
  modem reads it (blanks, `;`, `ATE0+...` runs) three times, the last
  right before the write. Destructive commands and USSD always ask.
  Research Mode is per session, never saved.
- **Privacy mode** masks phone numbers and cell ids in the Modem tab too;
  the modem journal masks them always; the log never holds them.
- New crate `axross-buddy-modem` (`buddy_modem`), no new dependency.

### Why messages are missing, and RCS chats

- **"Why are messages missing?"** in the Messages tab (companion 0.3.0,
  `messages.stats`): what the phone has ("On the phone: 5100 SMS, 250 MMS
  in 120 conversations"), what is shown, and what can't be read and why -
  counts only. Read from AOSP's TelephonyProvider: an app that is not the
  default SMS app gets Android's restricted views (since Android 6: only
  received and sent SMS, only downloaded MMS - no drafts, outbox, failed,
  queued, or MMS not downloaded); since Android 14 every app sees only the
  SIMs of its own user or profile; a READ_SMS app-op set to "ignore" gives
  empty lists. With Google Messages (or Samsung Messages) as the SMS app
  and conversations with nothing in Android's store, the card opens by
  itself: **RCS likely**. An older companion: the tab says to update it.
- **Orphaned messages** (a thread id that names no conversation, which an
  app can write) were never listed: companion 0.3.0 lists them as
  conversations of their own; MMS delivery and read reports are no longer
  shown as empty messages.
- **RCS chats** (`Show:` above the conversations):
  - **Chat copy**: the companion's new switch "Keep a copy of new chat
    messages for the computer" (off by default; "Show the switch on the
    phone" opens it) keeps what Google Messages' notifications show, from
    then on, encrypted on the phone; shown here by conversation.
  - **Google Messages (root)**: on a rooted phone, on the click and its
    question, Google Messages' own database is copied with `su`, pulled,
    read here and deleted on the phone and here; RCS chats, SMS and MMS
    are shown together (`[chat]`, `[SMS]`, `[MMS]`), read-only, in memory
    only. Read by a new pure-Rust, read-only SQLite reader with
    write-ahead-log support (crates/buddy-messages: `sqlite`, `bugle`) -
    no new dependency.
- Tests: `tests/messages_missing.rs` against a fake companion that reads
  Android's store as the real one (restricted views, SIM filter, the
  paging with its ties, orphans: buddy-fake `telephony`), the root copy
  with the fake phone's `su`; the reader fuzzed with mutated databases.

### Phone audio

- **Phone audio here:** the phone's sound plays on this computer during
  the live view, as with scrcpy (Android 11+). Off by default and never
  remembered as on; it ends with the view. A small helper from the
  companion's release (`axross-adb-audio`, pinned by SHA-256, checked
  before every push and on the phone) captures the sound over ADB with
  the shell's rights and sends raw 48 kHz stereo PCM; a jitter buffer
  (50 ms) with drift correction keeps the delay at about 60-80 ms and
  steady behind the picture. On the phone: *keep playing* (Android 13+;
  apps that refuse capture stay on the phone only) or *mute* (Android
  11/12 can only do this; then all of the phone's sound comes here). An
  output device of this computer's, and a volume, are chosen in the
  view and kept. A dropped connection is tried again; a vanished output
  device stops it and says so. Nothing is recorded or logged.
  [Phone audio](docs/README-full.md#phone-audio).
  - New crates: **cpal 0.18.2** and the 10 crates under it that were not
    in the tree (alsa, alsa-sys, coreaudio-rs, dasp_sample, mach2,
    num-derive, objc2-audio-toolbox, objc2-avf-audio, objc2-core-audio,
    objc2-core-audio-types) - axross-amp's reviewed versions, reviewed
    again; Linux builds need ALSA's headers (`libasound2-dev` /
    `alsa-lib-devel`) and the program `libasound.so.2`.
  - A release build is refused until the helper's companion release is
    pinned (`src/audio/helper.rs`, `PINNED`).

### Several phones

- **Phone to phone in the Files tab.** The left pane's header picks what
  it shows: this computer, or any other connected phone. Between two
  phones a copy or a move is the normal two-pane one - F5 / F6, the
  buttons, Ctrl+C / Ctrl+X / Ctrl+V, drag and drop, the right click, the
  conflict rules (skip, overwrite, rename, if newer), the progress, the
  cancel and the errors per file. The files are streamed: phone A's
  sync `RECV` feeds phone B's `SEND` through a bounded buffer (16 blocks
  of 64 KiB) - nothing of them is written on this computer. A file whose
  stream broke on B's side while B is still there (a connection's
  hiccup) is sent once more from a private file of this computer (0700
  folder under the program's cache, removed after; a quit's leftovers are
  swept at the next start).
- **Checked on both phones.** B's size by STAT, and the SHA-256 of A's
  file and of B's copy (`sha256sum`, toybox's where that is missing, the
  file read back where the phone has neither) against the SHA-256 of the
  bytes that went - for copies too, while the job is at most 512 MiB, and
  always for a name given a number. A move removes from A only what B has
  whole and verified, only when the whole copy went without an error,
  each file looked at again first (size and time); both phones are
  checked to be the ones asked about before anything starts and again
  before A loses anything. The move's question names both phones. Names
  that are one name on B's storage (case, full folding, NFC/NFD) get a
  number across the whole job. Parts on B are the job's own. A root, a
  link, a phone that restarted meanwhile: refused as in 0.1.2.
- **One phone on two connections** (USB and Wi-Fi: two serials, one
  storage) is never copied onto itself: such a job is refused.
- **Several phones at once.** With two or more phones connected, a box
  beside each in the device list, and **Act on N checked phone(s)…**:
  install APKs, push files and folders to one folder of each, take a
  screenshot of each (saved by each phone's hashed serial), or restart
  each. A row per phone with its progress and its result - one phone's
  failure is its own. A restart and a push that overwrites are asked
  once, the question listing every phone with its serial, its transport
  and whether it was checked; each phone's identity is checked again
  right before. A phone whose serial another one has gets nothing that
  loses data (its row says so); its restart is checked by its transport.
- **Which phone is which.** Each phone has a colour of its own while it
  is listed - a dot beside its name in the device list, the panes' headers
  and a bar along each pane, the job rows and the questions - and a name:
  its model and a short hash of its serial (`Pixel 7 · #3fa2`), with its
  transport where two phones share a serial. The colour is never the only
  sign. Job rows and the toolbar name both phones ("Copy to Pixel 7 ·
  #3fa2 →").
- A phone's connection that changes cancels every job that acts on it,
  in any phone's pane (a phone-to-phone job, a several-phones row).

### The live view, much faster

The live view, much faster: H.264 through Cisco's OpenH264, an ADB fast
mode, a pipeline that never polls and decodes only what is shown, touch as
it happens. Numbers from `cargo run --release --example bench_stream`
(the fakes, a 1080x2400 phone; before = 0.1.1, after = this release's
code, measured 2026-12-04 on the perf-stream branch):

| mode | pictures/s | phone to display (median) | tap to picture (median) | CPU per picture |
|---|---|---|---|---|
| screenshots over ADB | 2.5 -> 9.2 | 19 -> 10 ms | 449 -> 151 ms | 13.0 -> 11.0 ms |
| companion, JPEG | 20 -> 30 | 12 -> 10 ms | 50-101 -> 34 ms | 3.7 -> 2.0 ms |
| companion, H.264 | new: 58 | 10 ms | 33 ms | 2.4 ms |
| ADB fast mode | new: 60 | 11 ms | 34 ms | 2.5 ms |

The window paints once per picture (0.1.1: 44 frames a second for a
30-pictures stream; now one frame per picture shown) and not at all for a
stream on another tab (40 -> 0.2 frames a second). The GUI thread spends
0.13-0.19 ms a frame on the view. The H.264 rows decode with buddy-fake's
fixture decoder, not OpenH264; the fakes run in the same process, so CPU
includes them.

- **H.264 with Cisco's OpenH264…** (decision D2): on that click only,
  after a notice with Cisco's licence, Cisco's own OpenH264 2.7.0 for this
  computer from ciscobinary.openh264.org (https, that host only), its
  `.bz2` and the library pinned by SHA-256 per platform, unpacked by the
  program's own bzip2 decoder, loaded at run time and checked again before
  every load; a switch turns it off and on ("OpenH264 Video Codec provided
  by Cisco Systems, Inc."). The licence ships in every archive
  (OPENH264-BINARY-LICENSE.txt). The pins are written by
  `scripts/pin_openh264.py`; all six platforms' were checked again against
  the SHA-256 files Cisco publishes beside its binaries. A release build
  refuses to compile without them for its platform. The library is kept
  0600 in a 0700 folder, and one that is a link or that another user
  could change is not loaded.
- **JPEG stays the fallback:** without OpenH264, with its switch off, or
  when H.264 does not decode here (no decoder, three key frames in a row
  that fail, or no picture for 8 s while frames come) - then the view
  starts a JPEG stream by itself and says why (the phone asks for its
  screen once more: one consent is one stream).
- **Fast mode over ADB…** - an explicit choice with a notice each time:
  the companion's `axross-adb-mirror` helper, pinned by SHA-256, checked
  before every push and on the phone, run with `app_process` and shell
  rights for the session (it deletes itself; nothing is installed):
  MediaCodec H.264 at up to 60 pictures a second, input through the
  InputManager, touch streamed. The companion's switches do not apply,
  and the view says so while it runs. The release archives carry the
  helper; "Get the helper" downloads it from the companion's GitHub
  release (pinned). The helper's stderr lines, which adbd mixes in before
  its `READY`, are passed over (a helper that warned first no longer
  fails to start); a helper that refuses is said with its reason at once.
  H.264 that does not decode ends the fast mode with the reason; a
  protected screen stays black and is said, as with the companion. The
  helper comes with companion 0.3.0: until its SHA-256 is pinned here the
  fast mode is unavailable, and a release build is refused.
- **Views of their own (scrcpy-style, roadmap 13)** - each from its own
  notice in the Screen tab ("Views of their own: 📷 Camera… / 🗗 App in
  its own window…"), each a session of the fast mode's helper with shell
  rights (the companion's switches do not apply - said before it starts
  and in its window), each in a window of its own (a native window where
  the platform has them):
  - **Camera** (Android 12+, as scrcpy's `--video-source=camera`): the
    back, front or an external camera, its size automatic or chosen,
    encoded as H.264 on the phone; another camera or size from the
    window; a quarter turn for the sensor's orientation. The camera is
    said to be on in its window ("● The phone's camera is on") and in the
    Screen tab ("● camera on"); Android shows its own camera indicator
    on the phone, and its camera access switch still applies. It goes off
    when the window closes.
  - **App in its own window** (Android 10+, as scrcpy's `--new-display`
    with `--start-app`): the helper makes a display of its own on the
    phone (its flags per Android version: 10, 13 and 14 differ), starts
    the app there with `am start --display`, and input goes to that
    display (`InputEvent.setDisplayId`). Several windows, each its own
    display; closing one removes its display and the app's task on it.
    The app is picked from the Apps tab's list or typed (a package name is
    checked before it goes anywhere).
  - **Keyboard and gamepad as real HID devices** (as scrcpy's
    `--keyboard=uhid` / `--gamepad=uhid`), in an app window and in the
    fast mode's live view: the helper makes them through the phone's
    `/dev/uhid` (no USB access, works over Wi-Fi). The keyboard sends key
    positions with their modifiers - the phone types with its own layout
    setting for "axross keyboard" (a button opens that setting) and
    repeats a held key itself; a key held when the focus goes, or when it
    is turned off, is let go. The gamepad is this computer's first one,
    read without a new crate: evdev on Linux, XInput on Windows (macOS:
    not yet). AOA2 over USB was not chosen: it needs a USB crate and, on
    Windows, a WinUSB driver, and does not work over Wi-Fi.
  - Each view ends with its window, with the phone (unplugged, reopened:
    the windows close and say why) and with the program; at most four per
    phone, one camera at a time.
  - The helper's protocol grew by CAMERAS, SOURCE and HID packets and the
    CAMERA, HID_OPEN, HID_INPUT and HID_CLOSE messages (companion
    `docs/ADB-MIRROR.md`; the byte vectors are tested on both sides); it
    still needs companion 0.3.0's helper pinned before a release.
- **The pipeline** (design 9.2): a queue of four that never waits (JPEG
  drops the oldest; H.264 drops to the next key frame and asks for one),
  one decoder thread that makes a picture of the newest frame only,
  decoded straight into the texture's pixel layout (no conversion, no
  copy on the GUI thread), the texture written in place and only in the
  rows that changed, an unchanged picture not handed over at all, and no
  33 ms polling repaint: the window paints when a picture comes.
- **The companion's stream:** H.264 at up to 60 pictures a second with
  companion 0.2.0 and 0.2.1, once OpenH264 is there. Where a companion
  offers the screen additions (by capability - no released companion has
  them yet; companion 0.3.0's protocol revision 5 is the Modem tab's and
  the messages'), the bit rate and size adapt to dropped pictures,
  latency and decode time (`screen.adapt`), the phone-to-picture latency
  is measured (`screen.clock`), and touch goes as it happens
  (`input.touch`).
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

### Tools: the phone's screen off, quick switches, a bug report

- **Phone screen off while mirroring** (as scrcpy's `--turn-screen-off`):
  a "📴 Phone screen off" toggle in the live view's toolbar turns the
  phone's own display dark while the view goes on here, and back on at
  any time; the setting "Turn the phone's screen off when the view
  starts" (off by default) does it by itself. The display comes back when
  the toggle is turned off, the view stops or fails, the phone is
  unplugged, or the program quits - and if the program crashes or the
  cable goes, the phone's side does it. A small helper from the
  companion's release (`axross-adb-display`, pinned by SHA-256, checked
  before every push and on the phone, deleted at once) sets the display's
  power the way scrcpy does per Android version (8-9: the built-in
  display; 10-13: every physical display through SurfaceControl; 14+:
  DisplayControl); a guard process on the phone restores it should the
  helper itself die. The phone's power button wins (the toggle goes off).
  [Phone screen off](docs/README-full.md#phone-screen-off-while-mirroring).
- **Quick switches** (the new **Tools** tab): dark theme, animations,
  display size (with reset), font size, screen timeout, "Stay awake while
  charging", "Show taps", "Pointer location", "Show layout bounds", "Debug
  GPU overdraw", the developer options (shown, and opened on the phone),
  Wi-Fi, Bluetooth, mobile data and airplane mode. Each shows the phone's
  value, read on a worker; a change is one click and is read back - one
  the phone does not allow from ADB is said so, with the reason where it
  is known (airplane mode before Android 11, the dark theme before 10,
  Wi-Fi and airplane mode over wireless debugging, which they would cut).
  **Restore what buddy changed** puts every switch back as it was before
  buddy's first change, from a journal per phone (`switch-journal.json`
  beside the settings, 0600) - also after a restart or a crash.
  [Quick switches](docs/README-full.md#quick-switches).
- **One-click bug report** (Tools tab): `bugreportz -p` on the phone (what
  `adb bugreport` runs) with its progress, then the ZIP copied into a
  folder of yours (0600, a new name, never over a file; a size estimate
  from the phone's earlier reports), the phone's copy deleted if you wish
  (on by default). Cancel at any time; nothing half is left. A notice
  says what a bug report holds; it is never uploaded anywhere.
  [Bug report](docs/README-full.md#bug-report), SECURITY.md.

### Boot and root

A **Boot and root** tab with step-by-step wizards; every step that writes
or erases goes through the existing gates (gate B over ADB; the fastboot
question with the identity check, and the typed serial for anything that
erases or weakens the phone); everything runs on workers.

- **Unlock the bootloader:** "OEM unlocking" read over ADB
  (`sys.oem_unlock_allowed`) and asked of the bootloader
  (`fastboot flashing get_unlock_ability`); the erase warning, a backup
  step, the restart into the bootloader, `flashing unlock` behind the
  typed serial, the phone's own confirmation (volume keys) and the orange
  verified-boot state explained. `get_unlock_ability` 0 ends it there.
- **Relock check:** `flashing lock` now goes through a stock check - the
  fastboot pane's lock button opens it, and a lock asked without it is
  refused. Over ADB: `ro.build.type` user, `ro.build.tags` release-keys,
  `ro.debuggable`, `ro.boot.verifiedbootstate`, `ro.boot.veritymode`
  (vbmeta flashed with `--disable-verity`/`--disable-verification`),
  `ro.boot.vbmeta.digest`, `ro.boot.flash.locked`, no Magisk, KernelSU or
  APatch (their apps, `su` binaries, properties, mounts). Optionally the
  factory image of the build: its device and build compared, its vbmeta
  digest (as `avbtool calculate_vbmeta_digest`) against the phone's, and
  in fastbootd the current slot's boot, init_boot and vendor_boot fetched
  and compared. Anything not stock refuses the lock with the reason; an
  expert override exists only behind the typed phrase "I accept the brick
  risk".
- **Magisk (Pixel first)**, and **root again after an update**: the
  build read, the matching factory image's init_boot.img or boot.img taken
  out (its SHA-256 checked when given; another device or build refused),
  the Magisk app installed from its GitHub release or a file only when
  both its pinned SHA-256 and its signing certificate match (APK
  Signature Scheme v2/v3 verified in Rust: `buddy_cert::apk`), the image
  pushed, Magisk opened, the newest `magisk_patched-*.img` fetched and
  flashed to the active slot or both behind the fastboot question.
  KernelSU and APatch are documented, not built.
- **TWRP:** the official device list by code name (from TWRP's website
  source, 899 code names), an honest notice for phones without one (every
  Pixel from the 6 on), the image's SHA-256 required, and
  `fastboot boot` only - never flashed. The OpenPGP `.asc` is not
  checked: TWRP's key could not be pinned (see SECURITY.md).
- **OTA sideload:** the adb host protocol (`sideload-host:<size>:<block>`,
  blocks on request, `DONEDONE`/`FAILFAIL`; the old `sideload:<size>` as
  a fallback) with progress and Stop; the package's SHA-256 checked when
  given and its `pre-device` compared with the phone.
- **Factory image flash (flash-all):** the ZIP read (bootloader, radio,
  `image-*.zip`, `android-info.txt`); the product, the `require` lines,
  and a bootloader that would go back (anti-rollback) refused; the
  bootloader and radio with restarts between, then `fastboot update`
  (dynamic partitions through fastbootd). The wipe (`-w`) is off unless
  chosen. One typed question lists every step; Stop ends between steps;
  a plan journal records each step done, and Resume goes on from there.
- **GSI and DSU:** a GSI archive started next to the installed system
  through the DSU installer (nothing wiped), or flashed to system in
  fastbootd - vbmeta with verity and verification off only by an explicit
  choice, on an unlocked bootloader only, the wipe optional.
- **Root extras (rooted phones):** Magisk modules listed, turned on or off,
  removed at the next restart (behind gate B); an app with its data
  (`/data/data/<package>`, via `su` while it is stopped) backed up, and
  put back only behind the typed serial. The system CA store's tmpfs
  overlay was already in the Certificates tab: linked from here.
- **Never built:** FRP bypass, carrier-unlock work-arounds, anything that
  gets around `get_unlock_ability` 0, EDL/emergency flashing,
  IMEI/serial/NV writes, modem FTM switching.
- New pins: Magisk v31.1 and v30.7 (SHA-256 and the signing certificate,
  `src/bootroot.rs`). No new crates: the ZIP reader is the project's own
  on `miniz_oxide`, which was in the lock already.

### Backup

A new **Backup** tab: the phone's photos and videos to this computer,
its messages and contacts exported (and restored where Android allows),
and its call log.

- **Media backup, incremental and verified.** DCIM, the screenshots,
  Movies and the WhatsApp, WhatsApp Business, Signal and Telegram media
  folders (found per phone; any folder of the shared storage can be
  added) are copied into `<folder>/<phone>/<source>/<original path>` - or
  by year and month. A manifest per phone (path, size, time, SHA-256)
  makes every later run copy only what is new or changed; a changed file
  goes beside its old copy, and nothing is ever deleted or overwritten on
  this computer - not when it is deleted on the phone either. Each copy
  is hashed back from the disk and compared with the phone's
  `sha256sum`; one that differs is removed again and copied next run.
  Part files of its own, names that are one name on this computer
  numbered (the file manager's fold). A run cut by an unplug or a cancel
  goes on where it stopped; progress, speed, time left and Cancel; "What
  would be copied" shows the plan first. The phone is only read
  (listings, `sha256sum`, `readlink`, `stat`). "Run when this phone
  connects" is off unless turned on.
- **Messages and contacts export**, through the companion, every page:
  the "SMS Backup & Restore" XML (with the MMS attachments in it), CSV and
  a readable HTML page; contacts as vCard 3.0 or 4.0 and CSV; the MMS
  attachments in a folder. The folder is 0700, every file 0600, with a
  README that says it holds personal data. The XML and the vCards are
  read back and counted before the export is done. What is not in it is
  said, from the companion's `messages.stats` where it has them (0.3.0):
  drafts and the outbox while the companion is not the default SMS app,
  other SIMs' messages on Android 14+, RCS chats. **RCS chats** on a
  rooted phone, behind their own opt-in: Google Messages' own database is
  read as in the Messages tab (`rcs::export_rcs`, at `export::RCS_SOURCE`)
  and its RCS messages exported with the rest - as SMS, or MMS naming
  their attachments (the files stay on the phone).
- **Restore**: SMS from such an XML file (this program's or the app's)
  through the companion's restore - the phone asks its user, the
  companion becomes the default SMS app for it (Android lets only that
  app write messages) and skips what is there; the program says to make
  the own messaging app the default again. Contacts: a .vcf is handed to
  the phone's Contacts app (VIEW intent, media store URI), the user
  confirms there; the file is removed from the phone on a click or after
  an hour.
- **Call log**, read only: number and name, kind (in, out, missed,
  rejected, blocked, voicemail, answered elsewhere, video), date,
  duration, SIM; filters, search, the privacy mode's masking, CSV
  export. Read through the companion's `calls.list` (0.3.0, READ_CALL_LOG,
  granted from here on a click) or, without it, through the ADB shell's
  `content query` - the shell holds READ_CALL_LOG from Android 12 on;
  where both are refused the tab says what is missing.

### Device health (a new Health tab)

- **Battery:** level, status and charger (AC/USB/wireless/dock, the
  charger's limit in W, Android 14's charging state such as "long life"),
  temperature, voltage, current now and average, the charge counter. The
  battery's **health** - full-charge against design capacity - and the
  **cycle count** where the phone lets the shell read them: `dumpsys
  battery`, the power supply's sysfs files (the standard's, Qualcomm's
  `bms`, Samsung's `battery_cycle`), and on request ("Read more") the
  health HAL's dump, batterystats' learned capacity and its level history,
  and Android 14's battery broadcast. Every value says where it came from;
  what no source gave is listed as not readable without root on this
  phone - nothing is guessed.
- **A battery history** while the phone is connected: a sample every 10 s
  to 5 min (1 min by default), kept in memory (at most three days of
  samples), charted (level, temperature, current, voltage). Optionally
  saved per phone on this PC ("Save on this PC": a file named by a hash
  of the phone's serial and android_id, 0600 in a 0700 folder, bounded;
  unticking deletes it). Once the tab was opened, recording goes on while
  other tabs show ("Keep recording while connected").
- **Storage:** every volume's totals (`df`, Android 5's toolbox format
  too); Android's own breakdown (media, apps, system, other, free) and
  per-app sizes and caches (`dumpsys diskstats`, Android 8+); the largest
  folders and files of any folder (`du` and `find` on a worker,
  streamed, cancellable, bounded, depth 1-4) with "Open in Files" and
  "Scan here". **Free all caches** (`pm trim-caches`) and, on Android 14+,
  **Clear cache** of one app (`pm clear --cache-only`), both asked first
  with the phone's identity checked; the per-app clear is only sent where
  the phone's `pm help` names `--cache-only` (an older `pm clear` would
  ignore the option and clear all of the app's data).
- **CPU, memory, processes**, read every 2-5 s only while that view shows,
  one shell command per tick: the load per core (`/proc/stat` between two
  reads), current and highest frequencies, the temperatures (`dumpsys
  thermalservice`, or the thermal zones on Android 9 and older), memory
  (`/proc/meminfo`, and `dumpsys meminfo`'s summary on request), the
  processes by CPU or memory (toybox `ps` on Android 8+, toolbox `top`
  before) with **Force stop** (asked) and **Kill background processes**
  (`am kill`) for apps.
- **Signal:** each SIM slot's technology, dBm and bars with a history
  (`dumpsys telephony.registry`; only the signal is taken from it - the
  last caller's number and the cell identity it also holds are not).

### The release, the tests

- **Pre-releases** (0.2.0-preview.1 was one): published as GitHub
  pre-releases, which the program's updater offers only where asked to; a
  pre-release build counts as just below its release
  (`update::Version::of_build`), so 0.2.0 is offered to it and 0.1.2
  never is. `scripts/sign_release.py`
  takes `vX.Y.Z-<pre>` tags and publishes them as pre-releases, never the
  latest; the macOS bundle's versions are X.Y.Z (docs/RELEASING.md, "A
  pre-release").
- **The companion 0.3.1** is the release this one needs
  (`setup::NEEDED_RELEASE`); its APK's digest and each ADB helper's are
  pinned (0.3.0's too). The release archives carry the three helpers' jars
  beside the program (`scripts/fetch_companion.py --audio | --mirror |
  --display`, each checked against its pin), and the release gate refuses
  while any of the four pins (the APK, the audio, mirror and display
  jars) - or OpenH264's for the platform - is empty.
- **Tests:** the waits on workers in the GUI tests fail only after four
  times their limit on a loaded machine (v0.1.2's release build missed
  `until(5 s, "said")` once on ubuntu); every frame's CPU and wall budget
  is still asserted.
- **Companion updates from this computer.** The companion app keeps no
  internet permission; the buddy fetches a newer companion from its GitHub
  releases and installs it over ADB - by hand (the Companion tab,
  "Companion updates": **Check now**, then "Update available: X → Y" and
  **Update**), and, once turned on, automatically when a phone connects
  (never during a live session: it waits until the live view and Messages
  stop). A release is trusted when its `SHA256SUMS` is signed with the
  companion release key, its version line names the release, the APK's
  SHA-256 is the signed one and its signing certificate the companion's -
  and only as an update over a companion signed with that certificate,
  never a downgrade. The companion APKs pinned by SHA-256 stay trusted;
  the helpers' jars listed in a verified release's `SHA256SUMS` are
  trusted for a phone with that release. The automatic check runs at most
  once a day and only after your yes to update checks.

## 0.1.2 - 2026-12-04

The file manager reworked: copy and move every way, drag and drop, a
right-click menu with "Install on Android", and an APK browser in the
Apps tab; one tap on the phone for a remote-control switch that is off.

- **Copy and move** inside this computer, inside the phone and across,
  with F5 / F6 to the other pane, Ctrl+C / Ctrl+X / Ctrl+V between panes
  and folders, or drag and drop. A move across the cable is asked first;
  each file is copied, verified (size, and SHA-256 on both sides while
  the job is at most 512 MiB), and only then is its source removed -
  only if the whole copy went without an error. Inside the phone a move
  is a rename on one file system, else the same verified copy. Nothing
  moves into itself; a root is never moved.
- **If it exists:** skip, overwrite, rename (keep both, "a (2).txt"), or
  if newer. Each job has its progress and cancel; an error of one file is
  listed with the file and the others go on.
- **Drag and drop** between the panes and onto folders: Ctrl copies,
  Shift moves; without them a drop inside a pane moves and one across
  copies. The target is outlined while a drop is held over it. Files from
  the desktop ask where they go - the phone's folder or this computer's -
  as winit 0.30 gives no position for them (X11, Windows, macOS); under
  Wayland winit takes no drop from the desktop (the pane says so).
  Dragging out to the desktop is not possible with winit 0.30.
- **A right click:** open/preview, copy, cut, paste, rename, delete, new
  folder, properties (size, permissions, time; a folder counted in the
  background), copy path, and **Install on Android** for APKs - a base and
  its splits selected together go in one session; with several phones a
  submenu picks the one. An APK on the phone is installed from its path,
  or from a copy in /data/local/tmp where the package manager can't read
  it.
- **Usability:** columns that sort (name, size, date, type), hidden files,
  a breadcrumb, back/forward/up, refresh, a filter, a double click opens
  or previews, the keyboard (arrows, Shift for ranges, Enter, Backspace,
  Alt+arrows, Ctrl+A, F2, F7, Del/F8, Ctrl+R), a status line with the
  selection's count and size. Rename and delete on this computer too
  (asked first).
- **Apps: Install APK…** opens a browser of this computer's folders or
  the phone's (buddy's own; no new crate), for one APK or a base and its
  splits. It remembers its last folder on each side.
- **One tap for a switch that is off:** when a tap, a swipe, typing, a
  paste, the clipboard, a share, the notification mirror or the screen
  itself is refused because its switch is off on the phone, the Screen tab
  shows one card ("Remote control is off on the phone") with **Open the
  switch on the phone**. It opens the companion app there at that switch,
  marked (`ShellStartActivity --es show_optin <switch>`, a companion with
  `optins.show`, 0.2.1); only the user's tap turns it on. Input works at
  once on the same connection; the live view refused for the screen switch
  goes on by itself. What was refused is never done later. An older
  companion: the card says which switch to turn on in the app.
- **The companion 0.2.1** (with `optins.show`, for the one tap above)
  is the one the program needs and ships: its APK is pinned by SHA-256
  (d66ccee8…8bd40f0); 0.2.0 stays pinned as an earlier release. A phone
  with 0.2.0 is offered the update on the Screen and Messages tabs.
- **Telegram's protected screens explained right:** a black live view in
  Telegram (or a fork such as Plus Messenger, Nekogram, exteraGram) names
  the three causes - *Settings → Privacy and Security → Passcode Lock →
  "Show App Content in Task Switcher"* off makes every screen protected
  (turn it on); channels and groups with "Restrict saving content", set
  by their admins; secret chats, always protected. (0.1.1 pointed to an
  "Allow Screen Capture" entry Telegram does not have.) Other apps keep
  the generic notice; FLAG_SECURE is still never worked around.

### Review 012 (five independent reviews of this release) and two reports from a real phone

The file manager:

- **One file under two names is one file:** paths are compared as the
  phone and this computer resolve them, and by identity (device and
  inode): a move into the folder a source is in already, under another
  name (`/sdcard/DCIM/Camera` into `/storage/emulated/0/DCIM`, a folder
  into a link to its own folder), is left - it copied the files onto
  themselves and then removed the only copy. A target folder that is a
  source folder under another name refuses the job before anything is
  copied. A storage root is never moved or deleted by any name, its mount
  views (`/mnt/user/0/emulated/0`, ...) and identity included. A link is
  moved as the link, never what it leads to.
- **A source that changed after its copy is kept:** a download or a
  recording still written is never removed after an older copy of it.
- **Names that are one name on the target** (the phone's storage,
  Windows and macOS ignore case) get a number, also across a job's
  sources: `README` and `readme` no longer overwrite each other; a move
  hashes them whatever its size. A rename that only changes case works.
- A stopped job says what it had done (copies made, sources removed); two
  jobs that meet never claim one name; parts have short names of their
  own (names of 231-255 bytes copy); a local file that can't be written
  fails alone, not as a connection error; a move that became a copy
  shows its progress; links left in a moved folder are counted.
- A stale selection never names a file of another folder (the listing
  keeps its folder; a failed listing clears its rows); a right click's
  menu acts on its entry by name. Folders of 200,000 entries sort and
  filter within a frame (the orders made on the worker).
- The keyboard: Tab switches the panes, the file keys stay alive after
  it, Alt+Enter, Ctrl+Shift+C and Ctrl+I reach Properties, the path and
  Install; the APK browser takes the keyboard; the pane with the
  keyboard is marked by more than a colour. Deletes have a row and
  Cancel; jobs show their speed and the time left; the 50 newest ended
  jobs are kept. "Overwrite" holds for a session. Windows: the drive's
  root in the breadcrumb, a Drives menu.
- Android 7.1 and older (no `stat_v2`): `/sdcard` and other linked
  folders list; files of 4 GiB and more are compared as such a phone
  gives their size. Android 6 and older (no `cmd`): APKs install from
  this computer. Several unrelated APKs install one by one.

The live view, messages and the companion:

- **Why the companion is not used** is said with everything that needs
  it ("the companion 0.2.1 on the phone is not a release this buddy knows
  - update buddy", "not installed", ...); a trusted companion without the
  screen stream keeps its session for the clipboard and the rest.
- **A permission the companion lacks** (`permission_denied`) is named
  with how to grant it on the phone (Android 13+: "Allow restricted
  settings" first for an app installed outside ADB), and **Grant over
  ADB** grants it on that click only; Android's hard restriction is said
  with the way out (install the companion from here).
- The computer never taps, types or presses keys on the companion's own
  switches. A declined view comes back by itself when the companion
  restarted. A protected screen is recognised with the status bar in the
  picture; the Telegram notice leads with what to do.

Privacy:

- An error that names a file is logged at trace level only, the path and
  the rest of its line replaced; other crates log at warn and above.
- Privacy mode covers the notification mirror and the live view's text
  fields. Screenshots and recordings are 0600 and named by the hashed
  serial. A phone recording is removed from the phone when the view
  ends; leftovers are removed at the next connect.
- A sent message's text and number are not kept in the outbox once the
  phone reported it sent. Without a home folder nothing goes into a
  shared /tmp folder; the log never follows a planted link; another
  phone's APKs are staged in a private folder. SECURITY.md lists what
  the settings file holds, and what Wi-Fi ADB and a foreign adb server
  mean.

Platforms and the release:

- At a UI scale other than 100 % the window keeps its size; a setting
  changed just before closing is kept. The window has an icon.
  `--help` and `--version` print on Windows; unknown options are refused.
  fastboot is found in Homebrew's folders and can be named in Settings;
  fastbootd's logical partitions take larger images. The README names
  this release and says how to install the desktop entry and the udev
  rules; a failed companion fetch fails the release.

What is not changed, and why, is listed in the fixes table of this
release's review round.

### Review "messages and messengers" (what a real phone showed: "only dots, and clicking does nothing")

- **The lists load by themselves:** at connect, after **Grant … over
  ADB** (no more "connect to the companion again" - there was no button
  for it), and on the new **Reload** (**Connect now** while not
  connected). Every permission the companion lacks is named at connect,
  each with its card and **Grant all**; the grant's answer is shown in
  the card, and the old "may not read the SMS" error goes once the
  conversations load.
- **Every page:** conversations past 500, contacts past 1,000 and
  messages past 500 were silently missing. They are read page by page on
  the worker (a click is served between pages) up to 5,000 / 10,000 /
  5,000 ("Load older messages"); past a cap the tab says "showing N of
  M". Reloads after new messages: one every 3 s at most.
- **Nothing is a silent blank:** "Loading…", "No conversations", and in
  a conversation without SMS/MMS why (RCS chats live in Google Messages,
  not in Android's SMS store); a request while not connected is
  answered; errors stay until their request works or are hidden.
- **Privacy mode says so:** a strip with **Show them** in the Messages
  tab and above the notification mirror; a conversation with no readable
  number is "(no number)", not dots alone.
- **Contacts:** the name acts too; a name or number opens that number's
  conversation (compared as Android does), else a new message; numbers
  listed once; a contact without a number says so. MMS pictures and
  files are named in the bubble; each message has its time.
- **Enter in messengers:** WhatsApp and Telegram ship with "Enter is
  send" off, and so does the live view now (Shift+Enter sends; a choice
  you saved is kept). With the companion, an Enter is never reported as
  sent when the phone can't say: a field that lost the focus after it is
  said as "did not send - press its send button", else once per app that
  the phone can't confirm it. A later companion's `sent` answer is read
  already.
- Molly, Element X and Threema Work are known messengers; Signal's help
  no longer says screen security is on by default.

### Confirmation review of the fix round

- **Names that are one name under Unicode folding** get a number too:
  the phone's storage (Android 11+: NFD plus full case folding) and macOS
  (normalisation-blind) take `Straße` and `STRASSE`, `café` written
  composed and decomposed, or `ﬁle` and `FILE` as one name; a big move
  removed one of them. Each target compares names its own way now - the
  phone and macOS by NFD and full case folding, Windows by NTFS's upper
  case without normalisation, Linux by bytes - and a name that is not
  Unicode is hashed in a move. NFD comes from `icu_normalizer`, already
  in the program through url (no new crate). A rename between such names
  works where the name finds the file itself.
- **A move onto something there whose identity can't be read is refused**
  with the reason ("can't say whether it is this file or folder under
  another name"): Android 5 without `stat -c`, or a Windows volume where
  the system resolves no path (some RAM disks, Dokan or WinFsp mounts).
  Copies go on - a file copied onto itself keeps its content.
- **No tap on the companion's own screen without its session either:** in
  ADB-input mode the window in front is read with `dumpsys window
  windows` (on the live view's thread, at most every 300 ms).
- **A case-only rename on the phone cut half-way** names the hidden file
  it left (`.buddy-rename-…`), and the folder's next listing gives it its
  new name; a new name taken meanwhile keeps the old one.
- An in-phone move into a folder that is a link (`/sdcard`) is a rename
  again; Android 5 installs without `cmd` no longer pass `-g`; the
  settings are written at the close in at most half a second; Windows
  offers a drive plugged in later; job rows never share an id across a
  replug.
- The README's pictures are made again from this release, and making them
  is a release step.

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
  sent but the request; a proxy from `ALL_PROXY`, `HTTPS_PROXY` or
  `HTTP_PROXY` is used (it is asked only for a `CONNECT` to those hosts,
  TLS stays end to end; `NO_PROXY=*` turns it off, SOCKS is refused - see
  SECURITY.md). Either way the APK must match its pinned SHA-256 before
  anything touches the phone; one that does not is never installed, and
  the very bytes checked are streamed to the phone from memory. A build
  without the default `net` feature has no network code.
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
- **Updates from GitHub, with consent:** **Help → Check for updates…**,
  and once a day at the start when the user said yes to the question at
  the first start (off until then). A new version is offered only when its
  `SHA256SUMS` is signed with the pinned release key, it is newer (never a
  downgrade) and no pre-release; the notice shows its release notes with
  Update, Later and Skip this version. Update fetches the archive, checks
  its signed SHA-256, runs the new program once and puts it in place with
  one rename (Windows: the old one renamed to `.old` first), the companion
  APK beside it too; Restart now. Packaged programs
  (`/etc/axross-android-buddy/no-update-check`, or built without the new
  default feature `updater`) and folders that cannot be written are
  updated by the package manager or from the release page.
- **Started from a terminal, the program leaves it** (Linux, the BSDs,
  macOS): the prompt comes back at once, and closing the terminal does not
  end it. A start that fails before the window opens (no display, no GPU)
  is still printed there, and the command ends with 1. `-f` /
  `--foreground`, `--log-stderr`, `--debug` and `BUDDY_FOREGROUND=1` keep
  it in the terminal; a start from a desktop entry or the Finder is as
  before, and Windows' GUI program needed nothing.
- **crates.io:** `cargo install --locked axross-android-buddy` builds the
  program from crates.io (Rust 1.99 or later). Its library crates are
  published beside it as `axross-buddy-<x>` (in Rust still `buddy_<x>`);
  the tests' fake phones stay unpublished. A cargo install is updated
  with cargo: the updater tells it (built from crates.io or git, or in
  cargo's `bin` folder) and does not replace it.
- **Review 8's fixes:**
  - **Privacy mode** now hides everything in the Messages tab: a picked
    conversation's or contact's number shows masked in **To:** (the real
    one is kept for the send; turn privacy mode off to change it), the
    text being typed is masked, contact names are hidden, and a number in
    a notice or an outbox note is masked. Before, the To: field and the
    Contacts view showed them in clear.
  - **The companion on two phones at once:** each install streams its own
    checked bytes from memory - no copy file that a second install could
    rewrite or remove (it failed both, or hung one for a minute) - each
    phone has its own "Installing…" and its own result, and each download
    writes its own part file (made new, 0600) in the user's cache folder,
    never in a shared temporary folder.
  - **The bundled APK** is read only as a regular file (no symlink
    followed, no FIFO or device - a FIFO under its name blocked the lookup
    for good, a link to `/dev/zero` would have filled the memory), at most
    64 MiB and within 20 s.
  - The proxy is documented (above, and in SECURITY.md).
- **Tests:** the flapping-link chaos test waits for the reconnects by
  count, not for 10 s (it failed once on a fully loaded machine); the
  settings test saves to a file of its own (another test's app saving to
  the shared one made it fail now and then).
- **Review 9's fixes** (the updater and leaving the terminal):
  - **Restart now** followed by **Keep waiting** at the question that
    closing a busy window asks takes the restart back: a later close no
    longer starts the program again.
  - **Your files beside the program stay:** an update replaces only the
    companion APK its release put there (other `axross-android-companion-*.apk`
    files are left alone), and the start removes a `<program>.old` on
    Windows only (where the update makes one) - on Linux and macOS it is
    yours, a backup copy, say.
  - **Slow links update:** the archive's download ends only when no data
    came for 30 s, or after a limit that grows with its size (about
    10 minutes for 15 MB), not after a fixed 2 minutes; at about 1 Mbit/s
    every update failed before. A failure still changes nothing.
  - **Windows:** the new program is written and run under an `.exe` name,
    a file a virus scanner holds for a moment is tried again, and CI's
    Windows runner runs the whole update, the running program renamed
    away included.
  - The detached program removes its marker (`BUDDY_DETACHED`) from its
    environment, so nothing it starts - adb, the browser, a terminal and
    a buddy started from that - inherits it.
  - **crates.io:** `cargo install` needs Rust 1.99 or later (it said
    1.100, the release builds' Rust; 1.99 builds it too).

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
