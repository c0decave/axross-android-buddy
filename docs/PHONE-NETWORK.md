# The phone's own network: Bluetooth tethering and the hotspot

Part of the [full README](README-full.md#wireless).

ADB over the phone's own IP network, for when there is no USB cable and no Wi-Fi both share:
**Bluetooth tethering** (the PC joins the phone's Bluetooth network - "PAN") or the phone's **Wi-Fi
hotspot**. It is a tab of **Connect over Wi-Fi…**: **No shared Wi-Fi?**. Everything else - pairing, the
identity checks, remembering a phone - is the [wireless debugging](PHONES.md#wireless) code, unchanged.

## Contents

[What buddy does and what you do](#what-buddy-does-and-what-you-do) · [Steps](#steps) ·
[Detection](#detection) · [Connecting](#connecting) · [A slow link](#a-slow-link) ·
[When it does not work](#when-it-does-not-work) · [Every feature on every link](#every-feature-on-every-link)

## What buddy does and what you do

| You | Buddy |
|---|---|
| Switch Bluetooth tethering (or the hotspot) on, on the phone. | Nothing: it never switches tethering, joins a network, changes a route or touches either side's network settings. |
| Pair the phone with the computer and join its network (or its Wi-Fi). | Reads the computer's own interface and route tables once a time **Detect phone network** is pressed (and when the tab opens, and once when a network phone appears): read-only, on a worker, nothing sent. |
| Press **Connect** (and pair once, on Android 11+, with the pairing code). | Offers what it found with the reasons; fills in the phone's address; checks the route; connects through the adb server; checks it is the phone as any wireless phone is; remembers it by its ID. |
| Press **Switch to port 5555 and connect** (a phone without Wireless debugging, on the cable once). | `adb tcpip`, then the connect at the phone's address on that network. |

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
   switch **Wireless debugging** on and pair once with the pairing code (the button fills the address in),
   then connect with the port the Wireless debugging screen shows.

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
- **Android 11+:** Wireless debugging works on the tethered network as on Wi-Fi. The server's mDNS is used
  if it sees the phone on that network (its service name gives the serial to expect); else the port you
  type; else 5555.
- **Older phones:** `adb tcpip` over the cable once (the computer on the phone's network at the same
  time), then the phone's address. The same checks follow: its serial and the hash of its Android ID
  (taken over the cable) must come back.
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
- **Encryption:** the connection is called Wireless debugging (TLS) only when something proves it - the
  server's service name, or its mDNS announcing that address as a connect service - and **plaintext
  otherwise** (the adb server's list does not tell `adb tcpip`'s `ip:port` from Wireless debugging's). A
  plaintext connection says "not encrypted" in every header and list, and the tabs that carry private
  data - the screen and typing, Messages, Files, Backup, Apps and installs, the shell, Logcat, the modem,
  Companion - ask once per phone and session before they open (Messages go through the companion's
  sealed channel without asking once its key is paired). Everything sent over it (files, typed text, an
  unlock PIN) can be read on the network. Bluetooth tethering is a link between your computer and the
  phone only; a hotspot is shared with whoever has its password. The unlock dialog asks before a PIN goes
  over it. TLS hides the traffic and keeps a stranger out; it does not prove the other end is your phone.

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
  other streams of the phone move bytes is a busy link, not a dead one.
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
| "nothing listens at that port … Wireless debugging is off" | The phone answered "refused": Wireless debugging is off, or the port is not the one it shows now (it changes). Or `adb tcpip` was not done / the phone restarted. |
| "Nothing answered … client isolation" | A timeout. Check the address and that Wireless debugging is on. Some hotspots isolate their devices or filter tethered traffic; some phones' Wireless debugging does not run while the hotspot is on or without a Wi-Fi network - use `adb tcpip` once over the cable. Over Bluetooth the link may just have dropped. |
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
| Logcat, Device info, Network, Certificates, Health | works | works | works | works (large dumps slow) | yes (info, shell) |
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
| Restart (system) | works | works | works | works: the phone leaves; Wireless debugging is off after a restart | by reading |
| Restart into bootloader, fastbootd, recovery, sideload | works | **USB only** | **USB only** | **USB only** | yes |
| The boot and root wizards (Boot and root tab) | works | **USB only** (said at the top) | **USB only** | **USB only** | yes (the banner) |
| Fastboot tab, bootloader unlock/flash, the root wizard's fastboot steps | works | **USB only** | **USB only** | **USB only** | by reading |

"USB only" is said in words ("Needs a USB cable: this phone is connected over the network…"): those modes
have no network, so the phone would leave and nothing could bring it back.

## Not verified on real hardware

- That a phone's Wireless debugging runs on a Bluetooth or hotspot network at all (it depends on the
  make and Android version - the older `adb tcpip` way is the fallback).
- Whether mDNS crosses a Bluetooth PAN or a hotspot (the port is typed otherwise).
- The real round trip and throughput of a Bluetooth link, and the thresholds' fit.
- Windows and macOS: the parsers are tested against recorded layouts, not against machines.
