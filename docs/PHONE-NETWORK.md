# The phone's own network: Bluetooth tethering and the hotspot

Part of the [full README](README-full.md#wireless).

ADB over the phone's own IP network, for when there is no USB cable and no Wi-Fi both share:
**Bluetooth tethering** (the PC joins the phone's Bluetooth network - "PAN") or the phone's **Wi-Fi
hotspot**. It is a tab of **Connect over Wi-Fi…**: **No shared Wi-Fi?**. Everything else - pairing, the
identity checks, remembering a phone - is the [wireless debugging](PHONES.md#wireless) code, unchanged.

## Contents

[What buddy does and what you do](#what-buddy-does-and-what-you-do) · [Steps](#steps) ·
[Detection](#detection) · [Connecting](#connecting) · [TLS first](#tls-first) ·
[What Wireless debugging needs](#what-wireless-debugging-needs-aosp) · [The connection doctor](#the-connection-doctor) ·
[A slow link](#a-slow-link) · [When it does not work](#when-it-does-not-work) ·
[Every feature on every link](#every-feature-on-every-link) ·
[Which channel carries a page](#which-channel-carries-a-page) ·
[Planned: private features over the companion channel](#planned-private-features-over-the-companion-channel)

## What buddy does and what you do

| You | Buddy |
|---|---|
| Switch Bluetooth tethering (or the hotspot) on, on the phone. | Nothing: it never switches tethering, joins a network, changes a route or touches either side's network settings. |
| Pair the phone with the computer and join its network (or its Wi-Fi). | Reads the computer's own interface and route tables once a time **Detect phone network** is pressed (and when the tab opens, and once when a network phone appears): read-only, on a worker, nothing sent. |
| Press **Connect** (and pair once, on Android 11+, with the pairing code). | Offers what it found with the reasons; fills in the phone's address; checks the route; connects through the adb server; checks it is the phone as any wireless phone is; remembers it by its ID. |
| Press **Switch to port 5555 and connect** (only where Wireless debugging is shown not to run for this phone on this link, with your opt-in, on the cable once). | `adb tcpip`, then the connect at the phone's address on that network. |

Nothing connects by itself because a network looked right: detection only **offers**.

## Steps

The tab has them per system, with the one for this computer open. In short:

1. **Phone:** Settings → Network & internet → Hotspot & tethering → **Bluetooth tethering** on (or
   **Wi-Fi hotspot** on).
2. **Computer, Bluetooth:** pair the phone, then join its network.
   - *Linux:* the phone's entry in Settings → Bluetooth ("Connect to network"), or `nmcli connection add
     type bluetooth con-name phone-pan autoconnect no bt-type panu bluetooth.bdaddr AA:BB:CC:DD:EE:FF` and
     `nmcli connection up phone-pan`; the interface is `bnep0`.
   - *Windows:* Settings → Bluetooth & devices → Devices → More Bluetooth settings → Devices and Printers →
     the phone → Connect using → **Access point**; the adapter is "Bluetooth Network Connection".
   - *macOS:* System Settings → Network → Bluetooth PAN → Connect (newer macOS versions list it only for
     some devices - use the hotspot then).
3. **Computer, hotspot:** join the phone's Wi-Fi network like any other.
4. **Buddy:** *Connect over Wi-Fi… → No shared Wi-Fi? → Detect phone network → Connect.* On Android 11+,
   Wireless debugging needs the phone to be on a Wi-Fi network (see [below](#what-wireless-debugging-needs-aosp)):
   switch it on and pair once with the pairing code (the button fills the address in), then connect with the
   port the Wireless debugging screen shows. On the phone's own hotspot or Bluetooth network it usually does
   not run: the **Connection doctor** checks and says what is possible.

## Detection

Read-only, no new dependency, on a worker (never the window's thread):

| System | Read |
|---|---|
| Linux | `/proc/net/route`, `/sys/class/net/*` (`bnep*` or `DEVTYPE=bluetooth` is a Bluetooth network; `wireless`/`phy80211` is Wi-Fi) |
| Windows | `ipconfig /all` and `route print -4` (read by their layout and the addresses, not their labels: any Windows language), "Bluetooth Network Connection" is the Bluetooth adapter |
| macOS | `netstat -rn -f inet` and `networksetup -listallhardwareports` ("Bluetooth PAN") |

What it says:

- **Probably the phone's network:** a Bluetooth interface on 192.168.44.x (Android's Bluetooth tethering
  network) with a default gateway; a Wi-Fi interface on a hotspot's usual network (192.168.43.x for
  Android, 172.20.10.x for an iPhone, 192.168.49.x for Wi-Fi Direct) with its gateway at the first address.
- **Maybe the phone's network:** a Bluetooth network of another shape; a hotspot's network on a cable or
  with the gateway elsewhere; a small random 10.x network on Wi-Fi (some phones use one - so do routers).
  The window says "Not sure it is a phone's: check the address".
- **The phone is where the gateway is.** Without a default gateway the address is the network's first one
  and is called "a guess".
- A Bluetooth adapter with no address (or only 169.254.x.x) is not offered; the window says that the
  phone's DHCP did not answer.
- The DHCP server being the gateway (Windows: the gateway address is repeated as DHCP and DNS server) is
  noted as a further sign.

## Connecting

- **The route is checked first:** "no route to 192.168.44.1: this computer is not on the phone's network"
  - or: the address would be reached through the ordinary network, not the phone's.
- **Android 11+:** Wireless debugging (TLS) - **never `adb tcpip` while that can run.** Where the phone is a
  client of the Wi-Fi network this computer is on, it is the way. On the phone's own hotspot or Bluetooth
  network Android does not run it (see [below](#what-wireless-debugging-needs-aosp)): if the phone is *also*
  on a Wi-Fi network it may listen on the tethered network as well, and the doctor looks for it (the server's
  mDNS if it sees the phone there, else the port you type).
- **Older phones, or a link where Wireless debugging cannot run:** `adb tcpip` over the cable once (the
  computer on the phone's network at the same time), then the phone's address - offered only after
  [Wireless debugging is shown not to run](#tls-first), with your opt-in for that phone. The same checks follow: its serial
  and the hash of its Android ID (taken over the cable) must come back.
- **Identity** is the Wi-Fi code's: remembered by ID/serial, never by address; a phone at a remembered
  address must have the remembered serial *and* the remembered Android ID (a hash is kept, never the ID);
  "unauthorized" is never the known phone. A typed address, or one a name announced on the network gave, is
  **not verified**: it never changes a remembered phone and is not taken for one (the header and the list
  say "not verified"); a remembered phone without an Android ID hash asks you ("Is this your phone?", with
  what answered) before it takes any. This is a consistency check against a look-alike, not an
  authentication: see [PHONES](PHONES.md#wireless). What authenticates is the companion's pinned key
  ([COMPANION](COMPANION.md#authenticated-channel)).
- **Which network it is** is told by the gateway's link-layer address, the Wi-Fi's name and the prefix
  (kept as hashes): a remembered address is tried by itself only on a network the phone was reached on -
  the same numbers in a café or on another phone's hotspot (every Android hotspot is 192.168.43.0/24) are
  not it. A click on *Connect* can override. **On a Bluetooth network the phone's Bluetooth address**
  (the neighbour table's, which the Bluetooth pairing authenticates) is kept and held to.
- **Wireless debugging or plaintext:** a connection is treated as Wireless debugging (not as `adb tcpip`; encryption still not confirmed, see below) when this program's own probe of its
  address gets the TLS upgrade (`STLS`, as the adb server reads it - a plaintext port answers `AUTH`), or when
  its name is the server's own mDNS form (it makes that only by connecting to an instance it knows from
  pairing). The probe alone is the signal for an address you type: the server's mDNS does not have to list it
  (mDNS off, a firewall, a Bluetooth link - the doctor's "connect by address" ends as TLS), and an
  announcement alone is never taken for it: mDNS is not authenticated. **Plaintext otherwise** (the
  adb server's list does not tell `adb tcpip`'s `ip:port` from Wireless debugging's). A plaintext
  connection says "not encrypted" in every header and list, and the tabs that carry private data - the
  screen and typing, Messages, Files, Backup, Apps and installs, the shell, Logcat, the modem, Companion,
  **and** the bug report and quick switches (Tools), Network, Device info and Health - ask once per phone and
  session before they open. An adb connection announced as Wireless debugging that nothing has verified asks too ("Is this your phone? Not known to be encrypted"): the host adb never insists on TLS and reports no TLS state, so this program never calls an adb transport encrypted. Messages and the Companion tab open without asking once the companion's key is paired for the phone (the companion's sessions refuse a peer that cannot prove it), and the adb part of those pages - Google Messages' database, opening a conversation on the phone, the companion's install, update and permission grants - is held by the same question, in the workers too (`linkgate`), as is the other pane of Files. A file dropped on the window is held by it as well.
  Everything sent over plaintext (files, typed text, an unlock PIN) can be read on the network. Bluetooth
  tethering is a link between your computer and the phone only; a hotspot is shared with whoever has its
  password. The unlock dialog asks before a PIN goes over it.
- **What this program calls "encrypted", and what "verified" says (net-7 R7-1).** No adb signal proves TLS: the
  host adb connects in plain adb unless the peer asks for the upgrade, never insists on TLS, and neither
  `host:devices-l` nor mDNS says what a connection used - for a typed `ip:port` and for a transport the server
  named itself alike. So an adb transport is labelled "adb connection, encryption not confirmed" (header marks:
  `adb, announced as Wireless debugging`, `adb, answered STLS when asked`). The only thing called **encrypted and
  verified** is the companion's own secure channel after the short number was compared (its pinned key).
  *Verified* for an adb transport - the identity check of a remembered phone (serial and Android ID) - tells
  look-alikes apart (another phone at the same address, a device that only knows the name). It is no proof
  against a listener: the serial and the Android ID cross a plaintext link in the clear (see "What does cross
  before you answer"), so someone who listened to one connect can answer the check as the phone. A transport the server made
  itself, named `adb-<serial>-<x>._adb-tls-connect._tcp`, is **not** verified by its name (the name is public
  in mDNS): the name starts the check, and until the check passes it is "Is this your phone?". That card is
  not a check you can pass by typing: nothing public is asked for (see "Who answered: the proof" below).
  doctor probes only addresses of the **selected phone's** announcements (its remembered service name or its
  own serial in the name) on private or link-local addresses - never an arbitrary announcement.

## Who answered: the proof

The adb server does the TLS and accepts any certificate the other end shows, so buddy never sees a
certificate of the phone it could pin; and a serial - or a part of it - is public (it is in the phone's mDNS
name, on its box, in `getprop`), and what the peer reports of itself is the answer of the thing in doubt.
So the card **"Is this your phone?"** asks for no serial characters. What exists, strongest first:

1. **The companion's pinned key.** Pair it once (Companion tab, which stays open over a connection nobody has verified
   for exactly this): this program and the phone each show the same short number (the SAS of
   the key exchange), the user compares and confirms on both, and the key is pinned for that phone. From then
   on the companion proves the key on every connection, and the transport is **verified**. The card's first
   button goes to this. When a key is pinned already, the card shows its fingerprint and says the companion has
   not proved it on this connection yet.
2. **What was kept when the user brought the phone here**: a cable, or a Wireless debugging pairing code
   or QR code typed or scanned in this program. The hash of the Android ID read then is kept, and a
   later connection must give the same one (the identity check of a known phone; "verified" in the header).
3. **Nothing** - a first contact over the network with no key of the phone known. The card says so
   ("No key of this phone is known to this program: this is a first contact"), and the way on is (1), or a cable,
   or **"Continue without verification (this session)"**: an explicit, per-phone, per-session decision, shown as
   "not verified" afterwards. Never a blind "Yes, this is my phone".

Not possible, and why: showing a fingerprint of the adbd TLS key pinned at pairing needs the TLS session in
this program; the adb server owns it. If that moves into buddy, it becomes step 1.5.

### What decides plaintext, and who is believed

- **TLS is the default; the peer's report of its Android version never lowers what is known.** A phone
  that was reached with TLS once (`tls_seen`), or as Android 11 or newer, is never taken for an Android 10
  because a plain-adb answer says so: that answer is refused (cable step), the user's "it is Android 10"
  is not taken for it, and plaintext for it needs the opt-in, the finding "no TLS here" and the warning, like for
  any Android 11+. The remembered version only ever goes up. A phone nothing is known of keeps its
  report, and the card says it is the phone's word.
- **"TLS" of an `ip:port` is asked of the address twice** - once before the adb server connects and once after
  - and both must answer `STLS`; a peer that flips reads as plaintext (and is then refused for an Android 11+).
  The mark in the header says what it rests on: `adb, announced as Wireless debugging` for a transport the
  server named itself (`adb-..._adb-tls-connect._tcp`), `adb, answered STLS when asked` for an address. The probe is a connection
  of its own: it is the peer's word, not a property of the server's transport.
- **Whether the adb server's own connection is TLS cannot be read** (review net-6 R6-4): `host:devices-l`,
  `host:features` and the transport list say nothing of it, and this program has no way to watch the
  server's socket. So for **every** adb transport the program says only what it
  knows: the card ("Is this your phone? Not known to be encrypted") says what the connection rests on (an
  announcement, or an answer to the program's own probe), that encryption is not confirmed, and the next step:
  pair the companion's key and use its secure channel for private data, or a cable. The connect itself is
  accepted - refusing every address would keep a real Wireless debugging port from connecting. For an Android
  11+ phone the plaintext refusal (`plain_guard`) **does not apply** to a typed address that passed the
  probe, nor to a server-named transport: for them the per-session card is the only gate, so it is shown
  for both (a device can spoof a name as well as a probe), and nothing private is sent before "Continue" (only what the list in the state model below names).
- **A legacy remembered phone (no Android ID kept) is never adopted by a click** (R6-6): the old "Is this your
  phone?" window stored the claimant's own Android ID, a trust on first use. A claimant of such an entry stays
  unverified; the message names the companion's key (a number compared on both screens), a cable, or the
  actions that really refresh the entry: "Switch to Wi-Fi" from a cable connection, or pairing it again.
- Plaintext needs an explicit per-phone decision with a warning, never silently.

### Long transfers and the companion session

A transfer under way is the link's activity: every write of 4 KiB or more on a phone's stream - an install
(`exec` with input), backup, restore, a file push, a screen or shell stream, anything written through
`Conn::write_all` - holds the phone's "busy" count until the phone says something on that stream (its
answer or an acknowledgement) or the connection ends. So a ping that waits behind the data is not a dead link.
This is central (in `Conn`), so a new long path gets it by default. It is bounded: the heartbeat excuses at most
`excused_misses` late pings, and the transfer ends at its stall limit; a half-open link ends both. The mark is
shared by a stream's clones (the companion session reads on one and writes on the other): an answer on the
reader ends what the writer began, so detecting a dead link after a big answered call takes as long as
without it (about 11 s at the normal link factor, not the 47 s a stuck mark gave - review net-6 R6-1).
The install stream's progress reaches the whole only after the phone has answered.
A push's progress is what the phone is taken to have: the sync protocol answers once, at the end, so the
whole count comes with the OKAY, never before.

### IPv6 link-local

`[fe80::1%wlan0]:5555` (a zone name) and `[fe80::1%3]:5555` (an interface index) are accepted for typed
addresses, the doctor and the connect; the zone is resolved by the system's numeric lookup (no DNS) and kept
as the address's scope, without which a link-local address cannot be reached. Only fe80::/10 takes a zone. A
remembered address keeps the zone's **name** (`%wlan0`), not the index, which changes with a reboot or another
adapter. An mDNS announcement that carries no zone is not guessed at, not probed and not connected: the
doctor says "announced without its network interface" with the next step (type it with the interface name, or
use the phone's IPv4 address), and a connect to one is refused with the same words - it is never read as a
broken network. For the plaintext rule an IPv6 link-local is a Bluetooth network only where its zone names a
Bluetooth interface; a hotspot cannot be told from IPv6 and is held as Wi-Fi, with the refusal naming the
step (use the phone's IPv4 address on that link).

## TLS first

The rule: **Wireless debugging (TLS) is the way on Android 11 and newer; the older `adb tcpip` (not
encrypted) is a last resort** - never chosen by this program on its own, at connect or at reconnect, while
TLS can run. Offered only when TLS is *shown* impossible - for this phone **and** this link, by a reading
that actually looked (below):

| Case | Plaintext |
|---|---|
| Android 11+ (API 30+), the phone on Wi-Fi | **Never.** A plaintext port typed for such a phone is refused (disconnected, not remembered) with the next step: Wireless debugging, or the doctor. |
| Android 10 and older (API 29-) | Offered, with the phone's own opt-in and the warning. A typed plaintext port connects (marked "not encrypted", remembered as plaintext, never reconnected by itself without the opt-in). |
| A phone whose Android version could not be read | Neither "new" nor "old": read again (three tries), then **unknown** - refused with "connect by cable once to read it, or say it is Android 10 or older" (your word is used for the opt-in and shown as yours). |
| Android 11+, the phone's own network (hotspot, Bluetooth) | Offered only after the doctor's reading for *this phone on this link* found no TLS listener, then with the opt-in and the warning. |
| A phone remembered as `adb tcpip` | Not reconnected by itself unless it was opted in **and** TLS cannot run on the link it is on now; the Known tab says why and how. A click on *Connect* still works (with the "not encrypted" marks). |
| An opted-in phone that can now use TLS (on Wi-Fi, Android 11+) | The Known tab **proposes the switch** to Wireless debugging. |

What counts as "no TLS listener for this phone on this link": the adb server's mDNS works and lists no
Wireless debugging service carrying this phone's GUID or serial, **or** an address that was typed or
remembered was probed on this link and answered "nothing listens", plain adb, or something that is not adb.
A silence, a timeout or a server whose mDNS cannot be read is *not* a finding: the doctor then says "could not
check" and asks for the port from the phone's Wireless debugging screen. A finding is kept per phone and
per link with its time, stands ten minutes, and is read again after that.

The check is made three times: by the window before the click, by the worker before it sends `adb tcpip`,
and after **every** network connect (typed, a known phone's click, a reconnect, Bluetooth): a transport
that is not TLS stays only for an Android 10 or older phone, or with the opt-in and a fresh finding for the
link (`tlsplan::guard`). The remembered entry stores that it is plaintext, and the reconnect checks it again
every time. The opt-in is per phone, with the honest warning; it is dropped when the phone is connected
by TLS.

## What Wireless debugging needs (AOSP)

Read from the Android sources (the mirrors named; versions: the platform's `android-11.0.0_r1`, where it
began, and the current development branch):

- **Android 11 (API 30) is the first** with Wireless debugging; before it there is only `adb tcpip`.
  [`AdbDebuggingManager.java`](https://raw.githubusercontent.com/aosp-mirror/platform_frameworks_base/android-11.0.0_r1/services/core/java/com/android/server/adb/AdbDebuggingManager.java)
- **Wi-Fi client only.** `MSG_ADBDWIFI_ENABLE` calls `getCurrentWifiApInfo()`, which needs a connected Wi-Fi
  network (`WifiInfo.getNetworkId() != -1`) with a BSSID, and asks the user to trust that network (the
  *Allow wireless debugging on this network?* dialog, kept per BSSID). It registers for
  `WIFI_STATE_CHANGED_ACTION` and `NETWORK_STATE_CHANGED_ACTION` and **switches Wireless debugging off**
  when Wi-Fi is turned off, the network disconnects, or the BSSID changes. A phone that *provides* a
  network - its hotspot, Bluetooth tethering - is not a Wi-Fi client of anything, so it does not run
  there; this is design, not a bug of one make. (Ethernet is a known gap in the current source:
  `TODO(b/373819573): Consider how to handle Ethernet for wireless debugging`.)
  When the phone *is* a client of a trusted Wi-Fi, adbd listens on `INADDR_ANY`
  ([`daemon/adb_wifi.cpp`](https://raw.githubusercontent.com/aosp-mirror/platform_system_core/android-11.0.0_r1/adb/daemon/adb_wifi.cpp),
  `network_inaddr_any_server`), so the same port also answers on an address of another interface - the
  tethered one - which is why the doctor probes there too.
- **The port is the system's.** The TLS server asks for port 0; the kernel picks one, adbd puts it in
  `service.adb.tls.port`, and `AdbConnectionPortPoller` (up to ten seconds) reads it to publish the mDNS
  service. A new port every time Wireless debugging is switched on, adbd restarts, or the phone restarts.
  This is why a remembered `ip:port` goes stale and mDNS is the way to find it.
- **Pairing.** Pairing code or QR: a SPAKE2 exchange authenticated by the six-digit code (or the QR's
  password); the host's key goes into the phone's `adb_keys` and the phone's GUID into the host's
  `adb_known_hosts.pb` ([`client/adb_wifi.cpp`](https://raw.githubusercontent.com/aosp-mirror/platform_system_core/android-11.0.0_r1/adb/client/adb_wifi.cpp)).
  It lasts until revoked (Developer options → Wireless debugging → Paired devices → Forget, or *Revoke USB
  debugging authorizations*); a key not used for the period of `Settings.Global.ADB_ALLOWED_CONNECTION_TIME`
  (the "Disable adb authorization timeout" option's setting, a week by default on phones that have it) is
  dropped by `AdbKeyStore`. A phone that was reset or re-imaged has no pairing: pair again.
- **The TLS handshake.** TLS 1.3, the host's certificate made from its adb key. The phone verifies the host
  against the keys it paired (`adbd_tls_verify_cert`). **The host accepts any certificate the phone shows**
  (`tls_->SetCertVerifyCallback([](X509_STORE_CTX*) { return 1; })`,
  [`transport.cpp`](https://raw.githubusercontent.com/aosp-mirror/platform_system_core/android-11.0.0_r1/adb/transport.cpp);
  unchanged in the current branch): the adb server does not pin the phone. So the protocol encrypts when it is used (the host does not insist on it, and buddy cannot confirm it for a given transport), and
  authenticates only this computer to the phone, never the phone to this computer - the companion's key is what authenticates the phone.
  After the handshake the client peeks a byte to learn whether the phone rejected its certificate.
- **TLS or plain is the phone's first word.** The host sends `CNXN`; Wireless debugging's listener answers
  `STLS` (`A_STLS`), the legacy `adb tcpip` listener answers `AUTH` (`handle_new_connection` in
  [`adb.cpp`](https://raw.githubusercontent.com/aosp-mirror/platform_system_core/android-11.0.0_r1/adb/adb.cpp)).
  `atransport::use_tls` is set from it and is **not** exposed by any host service. This program probes the
  same way (`src/tlsprobe.rs`).
- **What the server tells.** `host:devices-l` lists serial, state, `product:`, `model:`, `device:` and
  `transport_id:` ([`transport.cpp`](https://raw.githubusercontent.com/aosp-mirror/platform_system_core/android-11.0.0_r1/adb/transport.cpp),
  `append_transport`) - nothing of the transport's kind. `adb host-features` lists the *server's* features
  (`libusb`, ...). A transport's serial is `ip:port`, **except** that the server, when it connects by an
  mDNS instance name (its own auto-connect of an instance whose GUID is in `adb_known_hosts`, or `adb connect
  <instance>._adb-tls-connect._tcp`), names it `<instance>._adb-tls-connect._tcp`
  ([`socket_spec.cpp`](https://raw.githubusercontent.com/GrapheneOS/platform_packages_modules_adb/17/socket_spec.cpp),
  `socket_spec_connect`, `mdns_get_connect_service_info`). An attacker can announce an instance name too: the
  name is **not proof of who answered** (see the SECURITY notes).
- **The server's mDNS backends** ([`client/mdns_utils.cpp`](https://raw.githubusercontent.com/GrapheneOS/platform_packages_modules_adb/17/client/mdns_utils.cpp),
  [`docs/user/adb.1.md`](https://raw.githubusercontent.com/GrapheneOS/platform_packages_modules_adb/17/docs/user/adb.1.md)):
  `ADB_MDNS=0` turns mDNS off; `ADB_MDNS_OPENSCREEN=1` selects the server's own (openscreen), `=0` the
  system's Bonjour (mdnsResponder - on Linux Avahi's compatibility layer); not set: the build's default
  (Bonjour on older platform-tools, the server's own on newer ones). `ADB_MDNS_AUTO_CONNECT` lists the service
  types it connects by itself (default `adb-tls-connect`). The doctor offers a restart with either backend.
  Platform-tools older than 30 have no mDNS and no pairing at all (the fake models it: `MdnsMode::Unknown`).
- **Client isolation and firewalls** are not Android's: a router with AP/client isolation drops
  Wi-Fi-to-Wi-Fi traffic; a host firewall (Windows Defender Firewall, the macOS application firewall) drops
  the mDNS answers (UDP 5353) the server waits for. Both show as "the router answers, the phone does not" /
  "mDNS sees nothing, the address works" - the doctor tells them apart and gives the exact steps.

## The connection doctor

*Connect over Wi-Fi… → Connection doctor* (or a known phone's **Connection doctor** button): for the phone
chosen - a remembered one, or an address typed - it reads, on a worker, the adb server (alive?), its mDNS
(working? which services?), a probe of the phone's last or typed address and of its announced one
(`STLS`, `AUTH`, refused, no answer), the router (does it answer?), and the link kind - and shows:

**Link** · **Wireless debugging (adb connection)**: *working / can be connected now / cannot run here / not working
yet* · **why** · **Next**: one or more buttons or exact instructions. Every outcome has at least one; a test
runs every combination of the facts (more than ten thousand) and asserts it.

| Failure | How it is detected | Next step | Test |
|---|---|---|---|
| The adb server died or hangs | `host:version` fails | **Start the adb server again** (stops a stuck one, starts it); the reading retries by itself with pauses of 2, 4, 8, 16, 30 s | `a_dead_adb_server_is_diagnosed_and_retried_with_growing_pauses` |
| Android 10 or older | the phone's API level < 30 | the older way, with opt-in; or the cable | `every_failure_mode_shows_a_button_or_exact_words` |
| The phone's own network (hotspot, Bluetooth) | the link kind, no TLS listener found | why (Wi-Fi client only), the *Check here* button, the phone on Wi-Fi; after the check, the older way (opt-in) | `a_phones_own_network_says_why...` |
| Wireless debugging off | the remembered address refuses, nothing announced | the exact menu path, **Watch for it** (reads with growing pauses and offers the connect as soon as the phone announces itself), the address by hand | `wireless_debugging_off_is_noticed_when_it_comes_on` |
| The port changed (toggle, restart) | the remembered port refuses, mDNS lists another | **Connect to ip:newport** | `a_port_that_moved_is_found_by_mdns...` |
| Pairing lost or expired | the connect said "failed to authenticate" (and the like) | **Pair again**, and the phone's menu path | `a_lost_pairing_is_diagnosed...` |
| mDNS does not work | `host:mdns:check` says so | **restart with openscreen**, **restart with the system's mDNS**, the address by hand (and the firewall words on Windows/macOS) | `mdns_that_does_not_work_offers_both_backends_and_the_address` |
| A firewall blocks mDNS (Windows, macOS) | mDNS lists nothing, the address answers `STLS` | **Connect to ip:port**, and the exact steps: Windows (Firewall → allow adb.exe; `netsh advfirewall firewall add rule ... UDP 5353 ...`), macOS (Firewall options; `socketfilterfw --add/--unblockapp`) | `the_exact_words_of_the_firewall_and_the_phones_menu_are_on_screen` |
| Client isolation | the router answers, the phone does not | the router's AP/client isolation setting, **Use the phone's hotspot instead** | `client_isolation_is_told_from_a_router_that_is_down...` |
| Not on that network | neither the phone nor the router answers | join the network | (same test) |
| A time-out | the connect timed out, nothing else shows | **Try again now** (the pauses grow), restart the server, wake the phone | `every_failure_mode...` |
| A pairing dialog is open on the phone | a pairing service in mDNS | **Pair now** | `every_failure_mode...` |

Plaintext appears in this list only as the last line of the two "cannot run" rows.

## A slow link

Bluetooth tethering manages about 1-3 Mbit/s.

- **Measured** once the phone is open, through ADB itself (nothing of buddy's own on the network): the
  median round trip of five small commands and the best of up to three 256 KB streams. "Slow" is under
  8 Mbit/s or over 150 ms - and a Bluetooth network is slow by its nature, measured or not. One look is
  never a verdict: a first one is provisional and is repeated after twenty seconds, a verdict changes
  only when two looks in a row say so, a settled one is looked at again every five minutes while the
  phone is the one in use, a failed measuring is tried again, older samples decay, and a changed link
  measures anew. **Measure again** and **treat as fast** (not for a Bluetooth network) are on the phone's
  row in the Wi-Fi window.
- **Times** are the phone's own: a slow phone's calls are allowed three times as long (more under 1 Mbit/s),
  never anybody else's - not another phone's, not the adb server's own probes - and never twice over. The
  companion's heartbeat, its input expiry, the live view's staleness, the Fetch APK waits stretch the same
  way, and a big transfer on the same wire does not close the companion's session: a late answer while
  other streams of the phone move bytes is a busy link, not a dead one. What counts as a sign of life is what
  comes **from** the phone, and a push or pull that is under way (a chunk and its ack can take longer than the
  heartbeat's timeout at 1 Mbit/s); what this computer writes into a half-open link proves nothing. The excuse is
  bounded (twelve late answers in a row), so a dead companion behind a busy link is still found.
- **The header** says how the phone is connected: *USB*, *Wi-Fi*, *Bluetooth network*, *Phone hotspot*,
  with ", slow link" where it is.
- **The live view** starts small (720 pixels, up to 10 pictures a second, 0.6 Mbit/s; screenshots no
  more than one every 1.5 s) - with *full quality anyway* to override. The ADB fast mode warns first.
  The camera and app views ask for little too.
- **Large transfers** in the Files tab ask first (over 20 MB, or folders whose size is not known) with an
  estimate; backup, bug report and install show a line.
- **Time allowed** is tripled for every call while a phone is on a slow link, and a connect is tried twice.
- **Quick switches:** Bluetooth and airplane mode are locked on a Bluetooth network (they would cut it);
  Wi-Fi and airplane mode are locked on any network link.

## When it does not work

| The window says | It means |
|---|---|
| "No phone network found" | The computer is not on a Bluetooth network or a hotspot (as far as it can tell): do the steps, Detect again. |
| "…is a Bluetooth network adapter without an IPv4 address" / "only 169.254.x.x" | The adapter exists but the phone's DHCP did not answer: tethering is off on the phone or the network was not joined. |
| "no route to …: not on the phone's network" | The address is not behind the phone's interface (not joined any more). |
| "nothing listens at that port … Wireless debugging is off" | The phone answered "refused": Wireless debugging is off, or the port is not the one it shows now (it changes). Or `adb tcpip` was not done / the phone restarted. The **Connection doctor** tells which. |
| "Nothing answered … client isolation" | A timeout. The **Connection doctor** reads the router and the phone's address and says whether it is client isolation, no route, or a phone that sleeps - each with its next step. Over Bluetooth the link may just have dropped. |
| "another phone answers…", "does not accept this computer's key", "does not give the Android ID remembered" | The identity checks; the transport is let go again. |
| "Needs a USB cable" | See below. |

## Every feature on every link

*works* - the same as over a cable; *slow* - works, with the warnings above; *USB only* - says so, never
fails silently. "Run" means a test of this program runs it over an `ip:port` transport against the fake
phone with a Bluetooth-like link (`tests/network_mode.rs`, `tests/btpan.rs`); the others have no code that
depends on how the phone is connected - they go over the same transport id and the same adb streams (the
companion's channel is an adb stream through the server: no port forwarding on this computer) - and are
verified by reading, not run over a network. **Nothing here has run on a real phone and a real Bluetooth
link yet.**

| Feature | USB | Wi-Fi | Hotspot | Bluetooth network | Run over the network |
|---|---|---|---|---|---|
| Files: list, pull, push, move, edit | works | works | works | slow: big jobs asked first | yes (push, pull) |
| Phone to phone (through this computer) | works | works | works | slow: both legs; asked first | by reading |
| Backup and restore, exports, call log | works | works | works | slow: a line before | yes (a 2,000-message restore) |
| Apps: list, uninstall, install, Fetch APK | works | works | works | slow: a line before install | yes (Fetch APK with the real times) |
| Terminal (PTY), shell, App shell | works | works | works | works (each key a round trip) | yes (PTY) |
| Logcat, Device info, Network, Certificates, Health | works | works | works | works (large dumps slow); each asks first on a connection that is not encrypted or not verified | Device info and the shell only; Logcat, Network, Certificates and Health by reading |
| Messages, messengers, calls, contacts (companion) | works | works | works | works (small calls) | by reading |
| Screen: companion live view (JPEG, H.264) | works | works | works | slow: starts small | yes |
| Screen: ADB fast mode (60 fps helper) | works | works | works | not suited: warns, adapts down | by reading |
| Camera mirror, app window | works | works | works | slow: asks for little | yes (camera, two app windows) |
| HID keyboard and gamepad (uhid) | works | works | works | works (reports are small) | yes |
| Modem/AT tab (the phone's modem through its shell) | works | works | works | works | by reading |
| Local cache, several phones | works | works | works | works | by reading |
| Quick switches, screen off, wake/unlock | works | works | works | works; Bluetooth/airplane locked; read several at a time | yes (the lock, the switches) |
| Bug report | works | works | works | slow: a line before | yes (1 MB through the shared wire) |
| Companion install and update | works | works | works | slow | by reading |
| Restart (system) | works | works | works | works: the confirmation says the connection ends; the phone leaves, the window says it was the restart and opens Known phones (Wireless debugging may be off after a restart: switch it on, then Connect; a phone reached with adb tcpip needs the cable again) | against the fake (`a_restart_over_the_network_says_how_to_come_back`) |
| Restart into bootloader, fastbootd, recovery, sideload | works | **USB only** | **USB only** | **USB only** | yes |
| The boot and root wizards (Boot and root tab) | works | **USB only** (said at the top) | **USB only** | **USB only** | yes (the banner) |
| Fastboot tab, bootloader unlock/flash, the root wizard's fastboot steps | works | **USB only** | **USB only** | **USB only** | by reading |

"USB only" is said in words ("Needs a USB cable: this phone is connected over the network…"): those modes
have no network, so the phone would leave and nothing could bring it back.

## Which channel carries a page

Over a network connection (not a cable) a page's data goes over one of two channels, and the window says which:

| Channel | Pages | What the window shows |
|---|---|---|
| adb only | Files, Shell, Apps, Backup, Logcat, Device info, Network, Certificates, Health, Quick tools, Modem/AT | the mark **Over adb (encryption not confirmed)** on the page, with a tooltip and the next step |
| Both | Screen: the companion's stream goes through the companion; the adb fast mode, the helper jars, the keys and the unlock PIN's `input` go over adb. Messages: the conversations go through the companion; Google Messages' database (RCS) and opening a chat on the phone go over adb. Companion: pairing and the switches go through the companion; install, update, uninstall and the permission grants go over adb | the same mark, with a line saying which part is which; the mark sits next to the RCS button itself |

The mark stays after the companion's key is paired: the key secures the companion's channel, not adb.

**The state model (net-9).**

- *The adb question* (the card) is answered per phone and per session, by the user alone. On a plaintext link nothing
  the companion does answers it; on a Wireless-debugging transport a proved key does not either (review net-10 R10-5:
  the key secures the companion's channel, not adb - only the user's answer, or this program's own check of a phone it
  knows, opens it). Until it is answered, no private data is read from or sent to the phone over adb: not from a page,
  not from a drop on the window, not from a timer, a refresh after an action, the open of the session or a confirmed
  dialog, not from the companion's install or update. This is held at the lowest layer (`buddy_adb::gate`, asked by
  `Adb::open` for every shell, `exec:`, `sync:` and `localabstract:` stream), not by the callers: a service that is not
  on the list below is refused there, whoever asks. `tests/net10.rs` drives the window against the fake adb server and
  records everything it receives before the answer - through a start, a remembered phone, a reconnect and a switch from
  the cable.

**What does cross before you answer (net-10 R10-1, net-11 R11-3).** Before your answer the phone's serial number, its
raw Android ID, its build fingerprint, its model and Android version cross the link **in the clear**: on Bluetooth
tethering, a hotspot and `adb tcpip` the link is not encrypted, and the card has to read them to tell you which phone
this is and to tell two phones apart. Anyone who can listen on the link reads them (the serial is a stable number of
the hardware; the Android ID is what the "known phone" check rests on, see above). Besides the list below, adb's own
handshake crosses too, which buddy does not control: the phone's banner (model, device, product) and this computer's
adb public key with its comment (normally `user@hostname`). No file name, message, package list, setting or screen is
on the list, and nothing else is sent by buddy - each item with the reason the card or the companion needs it:

| Sent before the answer | Why |
|---|---|
| `true` (a command that does nothing) | the liveness ping and the round-trip time of the link; no data moves |
| `getprop ro.serialno`, `getprop ro.build.fingerprint`, the phone's boot id (`/proc/sys/kernel/random/boot_id`) | who the phone is: the card asks "is this the phone you meant?" and a later action checks it is still the same phone. The serial number is the hardware's own number, the fingerprint names the exact Android build and the boot id changes at each start: a listener on the link reads all three |
| `settings get secure android_id` | tells two phones with one serial apart and proves a known phone again. This computer keeps only a hash of it, but the Android ID itself crosses the link as it is: a listener on the link learns it, so this check tells look-alikes apart and is no proof against someone who listened before |
| `getprop` of the model, manufacturer, device name, Android release and SDK level | the card names the phone and the Android version the advice depends on |
| `head -c <n> /dev/zero` (test bytes, nothing of the phone's; at most 4 MiB) | the link measurement: whether the link is fast enough for the live view |
| the companion's own package: `pm path`, `sha256sum` of its APK (the one file under `/data/app/` that `pm path` names for it), `dumpsys package` of it, `am get-current-user` | the Companion tab and Messages find and check the companion before they start it; they say only whether it is installed and which build |
| `am start-foreground-service` / `am start` of the companion's own components, with its start token or the name of one of its switches | starts the companion on the phone; everything after is its sealed stream |
| the stream `localabstract:axross-companion` | the companion's sealed channel (its own key and pairing: the numbers on both screens); pairing is possible on any link |
| `usb:` (adbd back to the cable) | leaving the network mode must never wait for a question |

Waiting for the answer, and started the moment it is given: the Files listing, Fetch APK's leftover check, the backup
state and "Backup on connect" (the card says it waits), the sweep of old private copies on the phone, the Wi-Fi signal
(`cmd wifi status` carries the network's name), the Companion tab's reads of the accessibility service, the
notification listener, the battery exemption and the default SMS app (the tab says so).

- *The companion's key* is **paired** when it is pinned for the phone the transport is believed to be, and **proved**
  while a companion session on the transport has proved it. Paired is enough to open the pages that go through the
  companion's own channel: **Messages and the Companion tab**. Their sessions refuse a peer that cannot prove the key,
  so the page being open gives a stranger nothing. Their adb part stays shut and says so, with a button that answers
  the question explicitly ("Allow adb here (this phone, this session; in the clear)").
- *Everything else* - the live view included, because its fast mode, helpers, keys and screenshots ride on adb -
  keeps the card until the question is answered; the card says the key is paired and offers no second pairing. On the
  Screen tab the card says why (the picture and the input go through the companion; starting it, the fast mode, the
  helpers, keys sent as input and the unlock PIN go over adb), that there is no encrypted-only live view today (net-10
  R10-4: a decision for a later release, not a gap in the card), and the next step: a cable, or Continue.
- *The companion's install, update, uninstall and grants* cross adb and are shut like the rest: an attacker on the link
  could swap the APK, and anything that checks it afterwards crosses the same link. The Companion tab says so and names
  the cable or the phone itself (F-Droid, the GitHub release) as the way; "Install or change over this link anyway"
  is the explicit second way. After an install the APK on the phone is read back: its digest must be the one that was
  sent and its signing certificate the companion's pinned one, or the install is refused with the next step.
- *What is a cable:* the adb server's own `usb:` field of `host:devices-l`. A listed transport with it is a cable
  (also a phone whose own serial holds a colon); a listed transport without it, and not an emulator, is a network
  transport whatever its name looks like. A transport the list does not mention is judged by its shape, as before.

## Planned: private features over the companion channel

*Not built, and in no release yet: the reviewer's proposal, with no date.* Today a network user who wants an encrypted and verified path gets it for the companion's own features
only; everything in the adb-only row above rides on an adb connection buddy cannot confirm as encrypted. This is the
design for closing that gap, so that every feature has an encrypted and verified path once the key is paired.

**What moves.** A sealed stream service inside the companion channel (which is already sealed per frame and already an
adb stream through the server). Buddy opens named streams through it instead of `shell:`/`sync:` over plain adb:

- `exec` and `shell` (a command, or a PTY): Shell, Logcat, Device info, Network, Certificates, Health, Quick tools,
  Modem/AT, the unlock PIN, `pm` installs and the bug report.
- `sync` (list, stat, pull, push): Files, backup and restore, Apps export, Fetch APK.
- `socket` (the helper jars' own sockets): the Screen fast mode, camera mirror, app window, HID.

**Where the commands run.** The companion app runs as its own uid and cannot do what the adb shell does (`dumpsys`,
`pm`, `input`). The helper jars already run as the shell uid (started with `app_process`). The plan: the companion
hands the helper a fresh session key over a local socket on the phone (never over the network), and the helper serves
the sealed streams to the companion's channel. What crosses the network is only sealed frames. Starting the helper
needs one adb command line - and over unprotected adb that start (the command, the jar's push) is itself a tamper
point: an attacker in the middle can rewrite it and run code as the shell user on the real phone, which the companion
cannot tell from the genuine helper (the same uid). "A rogue gets no session key" covers a rogue at the address, not a
man in the middle of the start. The design must start the helper once over a channel that is trusted (a cable, or
Wireless debugging the user chose) and keep it until the phone restarts, or ship it inside the companion and have the
companion check its hash before it accepts the key.

**Protocol sketch.** Frames inside the existing sealed session: `OPEN(stream, kind, args)`, `DATA(stream, bytes)`,
`WINDOW(stream, credits)` (flow control, so a slow Bluetooth link does not stall other streams), `EXIT(stream, code)`,
`CLOSE(stream)`. Each kind is allowed by a policy on the phone (some kinds, like `shell`, ask on the phone the first
time per paired computer). Stream ids are per session; the channel's counters already stop replay and reordering.

**Threat model.** In scope: a passive listener and an active attacker on the link (Wi-Fi, hotspot, Bluetooth network)
who can read, change, drop, replay or answer in place of the phone - they see sealed frames only, cannot inject, and a
phone that does not hold the pinned key is refused. Out of scope: a compromised phone or computer; the local adb server
on this computer (a loopback component the user started); sizes and timing of frames (they leak what kind of work is
going on). Downgrade: with the service available buddy refuses plain adb for private pages unless the user answers the
card, and says so ("Over adb") when it is the only path - never silently.

**Effort.** The estimate above (12 person-weeks) was optimistic. With real-phone work on Android 8 to 15 for the
helper bridge, the PTY, flow control on a slow Bluetooth link, backup and restore semantics (`adb backup` is gone from
Android 12, so a "backup" over a sealed stream is a different feature) and this repository's own practice of ten
review and fix rounds per feature, the full per-feature stream is **16 to 24 person-weeks**. It needs real-phone work
that this repository cannot do without a phone. Two more points of the design: a `shell` kind makes a stolen pinned
key equal to a remote shell, so every kind that reaches the phone's files or installs (not `shell` alone) asks on the
phone per paired computer; and the companion's channel becomes the single point of availability - when the OS battery
manager kills the companion the window must say so with a next step, never fall back silently.

**A cheaper path to the same end (reviewer's proposal, not built).** A sealed loopback relay instead of
re-implementing the services: the companion (already sealed, per frame, with the pinned key) gets one service
`relay.connect(port)` that opens a TCP connection from the phone to `127.0.0.1:<port>` on the phone and pipes the bytes
through the sealed channel; buddy listens on a loopback port of its own, pipes it into the channel and runs
`adb connect 127.0.0.1:N`. The adb protocol (shell, sync, helper sockets, installs, PTY, bug report) then runs end to
end between the adb server and adbd *inside* the sealed stream: every feature unchanged, and the helper start, the
jar push and the install protected too (which closes the tamper point above for everything after the relay is up).
adbd's own key authorisation still applies. The relay needs adbd to listen on TCP, which is true on exactly the
plaintext (`adb tcpip`) and Wireless debugging links it is for; whether an app can reach adbd on loopback on Android 8
to 15 is **one real-phone check** that must come first. buddy would classify the relay's own `127.0.0.1:N` as sealed
(it made the listener) and mark its pages "Over adb, inside the companion's sealed channel"; the phone's real address
keeps the card. Estimate: **3 to 5 person-weeks** (the companion service and the relay 2, classification, gate and UI
1, chaos, slow-link and reconnect tests with the fakes 1, the real-phone check days). Recommendation: build the relay
first, and do not start the per-feature service until a real phone shows the relay cannot reach adbd.

## Not verified on real hardware

- That a phone that is on Wi-Fi *and* on a Bluetooth or hotspot network listens for Wireless debugging on
  the tethered address too (the source says it listens on every interface; no phone was tried).
- Whether mDNS crosses a Bluetooth PAN or a hotspot (the port is typed otherwise).
- The real round trip and throughput of a Bluetooth link, and the thresholds' fit.
- Windows and macOS: the parsers are tested against recorded layouts, not against machines.
