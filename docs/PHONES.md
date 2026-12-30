# Several phones, wireless

Part of the [full README](README-full.md#several-phones).

## Contents

[The ADB server](#the-adb-server) · [Several phones](#several-phones) · [Act on several phones](#act-on-several-phones) ·
[Wireless](#wireless)

## The ADB server

- Started for you: when no ADB server answers on this computer's adb port (5037, or
  `ANDROID_ADB_SERVER_PORT` / `ADB_SERVER_SOCKET`), at the start and whenever the connection is lost, the
  program runs `adb start-server` on that port. The status line says "Starting the ADB server…"; the
  window never waits for it (a worker, a 10 s deadline, then the error is shown).
- Only when nothing listens. A server that answers - another tool's, even an older version - is used as
  it is, never restarted or stopped (`adb kill-server` is never run).
- `adb` is looked for like `fastboot`: the path chosen in Settings → Advanced → ADB server (or
  `BUDDY_ADB`), the absolute folders of `PATH`, the Android SDK's `platform-tools`
  (`ANDROID_HOME`, `ANDROID_SDK_ROOT`), Homebrew's folders (macOS) and `~/Android/Sdk`. Never the current folder.
- None found: the page says where it looked and how to install it - Debian/Ubuntu `sudo apt install adb`,
  Fedora `sudo dnf install android-tools`, Arch `sudo pacman -S android-tools`, macOS
  `brew install android-platform-tools`, Windows `winget install Google.PlatformTools` - and has
  **Choose adb…** for its path. Nothing is downloaded by itself.
- Off: Settings → Advanced → **Start the ADB server automatically**, or `--no-adb-autostart` for one run.
  Then start it yourself (`adb start-server`).
- Started with no pipes and no shell (on Windows without a console window): its output never reaches
  the terminal, and it keeps running after the program closes, as adb does.

## Several phones

- Each phone is kept apart by its ADB transport, not its serial alone: two phones reporting one
  serial stay two (marked red, "same serial twice").
- Labels are the shortest prefix that tells serials apart.
- Each phone has a colour (a dot in the device list, panes, job rows and questions; never the only
  sign) and a name: model plus a short hash of its serial (`Pixel 7 · #3fa2`), with its transport
  when two share a serial.
- The live view's **fast mode consent is per phone**: allowed on one, the others still ask. The
  settings keep the phone's hash only; **Withdraw** in the Screen tab's side panel takes it back
  ([SCREEN](SCREEN.md#three-ways-to-see-the-screen)).

### Act on several phones

0.2.0. With two or more connected, tick them and **Act on N checked phone(s)…**:

| Action | What |
|---|---|
| **Install N APK(s) on each** | one app's base and splits, or apps one by one; an installed app is replaced |
| **Push N item(s) to each phone's folder** | with the conflict rule |
| **Screenshot each** | PNGs named by each phone's hashed serial, 0600 |
| **Restart each…** | asked, see below |

- Every phone gets a row with progress and result; one that fails fails alone. A phone not ready gets
  a row saying so.
- A restart or an overwriting push is asked once: the question lists every phone with serial and
  transport, reads each identity (yes is off until all are read), and each job checks it again right
  before.
- A phone whose serial another device has gets nothing that loses data; a restart is allowed,
  checked by its transport.

## Wireless

**Connect over Wi-Fi…** at the foot of the phone picker (Ctrl+P) and on **All phones** (0.2.0). Phone
and computer on the same network. Everything goes through the adb server (its pairing, mDNS and
connections): the program puts nothing on the network itself, and all of it runs on workers.

| Way | How |
|---|---|
| **QR code** (Android 11+) | Phone: Developer options → **Wireless debugging** → **Pair device with QR code**, scan the window's code. It holds `WIFI:T:ADB;S:<name>;P:<password>;;`, made by the system's random generator for one pairing (new after each try, gone when the window closes). The phone announces `_adb-tls-pairing._tcp`; the program finds it via the server's mDNS (`host:mdns:services`) and pairs. |
| **Pairing code** (Android 11+) | **Wireless debugging → Pair device with pairing code**; type the *IP address & port* and the six-digit code (`host:pair:<code>:<ip:port>`). Services seen by mDNS are offered as buttons. |
| **Older phones (`adb tcpip`)** | Android 10 and older or by choice: on USB and the same Wi-Fi, **Switch to Wi-Fi** reads the address (`ip -f inet addr show wlan0`, else `ip route`, else `dhcp.wlan0.ipaddress`), sends `tcpip:5555` and connects. **Back to USB** (`usb:`) ends it. |

- **Pairing errors are said in words:** wrong code, dialog closed or reopened (new port and code each
  time), no answer in 45 s, adb too old (platform-tools 30+ needed).
- **Once paired** the server connects (mDNS), or the program looks the phone up; without mDNS it asks
  for the *IP address & port* of the Wireless debugging screen (not the pairing dialog's).
- **`adb tcpip`, careful:** the connection is **not encrypted** and the phone does not prove itself to
  this computer: a device on the network can read everything sent (files, typed text, an unlock PIN -
  the unlock dialog asks first) and can pretend to be the phone or take the connection over. The phone
  also takes ADB connections on port 5555 from the whole network until it restarts - allow only your
  own computer, use trusted networks, prefer a cable, or Wireless debugging (designed to be encrypted; buddy cannot confirm it).
- **Known phones** are remembered in `settings.json` by wireless-debugging ID (`adb-<serial>-<random>`)
  or, for `adb tcpip`, by serial - never by address alone, never with a code or password.
  - A phone is **verified** when it passed that check against what was remembered, or you brought it
    here with a cable or a pairing code. A typed address and a first contact are **not verified**
    (shown so): they never change, or are taken for, a remembered phone - not its address, not its
    `adb tcpip` mark. A remembered phone without an Android ID hash asks you before it takes the first
    claimant's. What authenticates a phone for real is the companion's pinned key
    ([COMPANION](COMPANION.md#authenticated-channel)).
  - **Connect** finds it by ID via mDNS (`_adb-tls-connect._tcp`), else at its last address. What
    answers must give the remembered serial (an empty answer is another phone) **and** the hash of the
    Android ID taken at the first connect (`proof` in `settings.json`: a hash, never the ID), and must
    accept this computer's key ("unauthorized" is never the known phone). That is a consistency check
    against a look-alike, **not an authentication**: the serial is public (it is in the mDNS name), and
    the adb server shows nothing of the phone's TLS certificate to pin, so a device that copied an
    observed session would pass.
  - **Disconnect** (`host:disconnect:`), **Forget**. Unknown phones on the network are listed too.
- **Drops:** a known phone is reconnected while buddy is open (unless its "Reconnect when it
  drops" is off): pauses from 0.5 s growing to 15 s, twenty tries, then it is left to you. An address
  remembered from another network is never tried by itself - only where this computer is on that network
  (its interface and route tables say; src/hostnet.rs); elsewhere **Connect** is yours to press.
  - A new address (DHCP) is found by ID via mDNS.
  - The selected phone is followed; its identity (serial, build, android_id) decides whether the view
    state carries over.
  - Your **Disconnect** is never undone.
- **All phones** shows **Wi-Fi** or **USB** per row, and an opened Wi-Fi phone's signal (`cmd wifi
  status` or `dumpsys wifi`, every 30 s). One phone over USB and Wi-Fi at once is two rows marked
  "same phone as on USB / on Wi-Fi".
- **Trust:** pairing makes the phone trust this computer's ADB key (`~/.android/adbkey`, the same as
  USB's "Always allow"): anyone with that file can use the phone over Wi-Fi while Wireless debugging
  is on. Undo under **Wireless debugging → Paired devices**. Wireless debugging switches itself off
  when the phone leaves that network.
- **Privacy:** pairing codes and QR passwords are never logged or saved, and are overwritten in memory
  once used. Addresses are hashed in the log like serials: with a random salt of this installation
  (`log-salt` beside the settings, 0600, never in the log folder) and 48 bits. A QR code is replaced after
  three minutes; a pairing service announced from a public address is not paired with.
- **No shared Wi-Fi?** The window's last tab connects through the phone's own network (Bluetooth
  tethering or its hotspot): [PHONE-NETWORK](PHONE-NETWORK.md).
  On such a network the connection is not encrypted. Only Messages and the Companion have their own sealed channel; everything
  else crosses in the clear after your answer ([what crosses](PHONE-NETWORK.md#which-channel-carries-a-page)). The
  [encrypted connection](PHONE-NETWORK.md#the-encrypted-connection) carries every page through the companion instead.
- **mDNS** is the adb server's own (`adb mdns check` tells). If missing, update platform-tools (an
  older Linux adb may need `ADB_MDNS_OPENSCREEN=1` before its server starts) and check `ADB_MDNS` is
  not `0`. Without it the QR code can't be used; the pairing code and a typed address work.
