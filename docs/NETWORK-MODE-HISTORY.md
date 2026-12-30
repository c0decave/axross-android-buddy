# Network mode: the review rounds

The technical history of the network mode (Bluetooth tethering, the phone's hotspot, `adb tcpip`, the
connection doctor and the gate before the answer), by review round, newest first. The release notes in
the [CHANGELOG](../CHANGELOG.md) say what changed for users; the design is in
[PHONE-NETWORK](PHONE-NETWORK.md).

## Network mode, review round 10 (nothing private crosses before the answer, held at the lowest layer)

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

## Network mode, review round 9 (one gate for every way in, what the paired key opens, the companion's install behind the question)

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

## Network mode, review round 8 (no cable by name, a way to the encrypted channel, honest words, layout at 125 % and 150 %)

- **A host name is no cable (R8-1):** a transport listed as `phone.lan:5555`, `localhost:5555` or `[fe80::1%gone]:5555`
  (an `adb connect` made in a terminal) is a network transport by its shape (anything with a colon, a bracket or a zone),
  plaintext unless proven otherwise, and asks before every private tab. Fail closed: only a serial that cannot be a
  network name is a cable.
- **A way to the encrypted channel on a plaintext link (R8-2):** the plaintext card offers "Pair the companion's key",
  and the Companion tab stays open behind it - pairing is protected by the number both screens show.
- **Adb-only tabs say so (R8-5):** once the companion proved its key, Files, Shell, Apps, Backup, Logcat and the other
  tabs that still run over adb carry the mark "Over adb (encryption not confirmed)" with a tooltip, next steps and docs.
  The design for carrying them over the companion channel is in docs/PHONE-NETWORK.md (then "Planned"; built since as the encrypted connection).
- **Honest words everywhere (R8-3, R8-4):** no string, SECURITY.md, README or doc never says an adb connection, Wireless
  debugging included, is encrypted, safe or verified; the companion channel's claim is the one allowed. A test scans
  every string literal of the program and the documents.
- **Layout at 125 % and 150 % (R8-6):** the sidebar scales and folds to an icon rail on a narrow window (and by a
  button), the window's minimum size follows the scale, and no tab needs sideways scrolling at the minimum window or the
  default one; a test per tab and scale checks it with a real pointer click.
- **The test lock is the lock (R8-8):** `hostnet::Turn` is the guard of a real lock; it cannot be made without it.

## Network mode, review rounds 6 and 7 (one honest statement about adb, zones, a guard for the tests)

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

## Network mode, review round 4 (slow links, one list of phone states)

- **A transfer under way is the link's activity (R4-2):** the heartbeat does not close a session whose ping waits behind
  one chunk on a slow link; a half-open link still ends in bounded time.
- **One enumeration of phone states (R4-4..R4-7):** every surface (the several-phones view, the Files pane, the page
  banners, a lost network phone) takes its words and steps from one `PhoneState`; "Is this your phone?" asks for the end of
  the serial from the phone's own screen; the doctor probes only the selected phone's announcements on private addresses;
  Fetch says "dropped" only for a lost connection.

## Network mode, review round 5 (install on a slow link, a real proof, no steering by the peer)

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
- Secret Service: each call races the connection's end (zbus advisory GHSA-pw6x-mf6v-82h4; fixed by zbus 5.19.2, the race stays).

## Network mode, review round 3 (TLS by probe, no plaintext for Android 11+, forgetting the key, no dead ends)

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

## Network mode, review round 2 (the secure channel, TLS first, the connection doctor)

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

## Network mode, review round 1 (identity, encryption, authentication, time)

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

## No shared Wi-Fi: the phone's own network

- **Connect over Wi-Fi… → No shared Wi-Fi?:** ADB through the phone's **Bluetooth tethering** (PAN) or its
  **Wi-Fi hotspot**, for when there is no cable and no shared Wi-Fi ([docs](PHONE-NETWORK.md)). Buddy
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
  ([the matrix](PHONE-NETWORK.md#every-feature-on-every-link)).
- **Clear errors:** no route, nothing listening (Wireless debugging off), a timeout (client isolation, a
  dropped link), another phone at the address.

## Wireless debugging: an independent review's findings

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
