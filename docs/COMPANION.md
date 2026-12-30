# The companion app

Part of the [full README](README-full.md#the-companion-app). The live view with input, messages, the
clipboard and notifications need the axross companion app (0.4.1) on the phone.

## Contents

[Getting it on the phone](#getting-it-on-the-phone) · [Turning it on](#turning-it-on) ·
[Companion updates](#companion-updates) · [The Companion tab](#the-companion-tab) ·
[Authenticated channel](#authenticated-channel)

## Getting it on the phone

When it is missing or older, the **Screen** and **Messages** tabs show a card; the **Companion tab**
has the same install, update, reinstall and uninstall for every phone.

- **Install from this download:** the APK beside the program (Linux and Windows next to it, macOS
  inside the .app's `Contents/Resources`; a package may put it in `share/axross-android-buddy/`).
- **Download from GitHub and install:** only without a bundled APK, only on that click: the
  companion's release by its tag, never "latest"
  ([SECURITY: network access](../SECURITY.md#network-access)).
- Either way the APK's SHA-256 must be the pinned one before anything touches the phone; it goes in
  with `pm install -r` (never a downgrade).
- **By hand:** the companion release's `SHA256SUMS` and `SHA256SUMS.sig` (checked by its repository's
  script), then the APK:

  ```sh
  python3 axross-android-companion/scripts/sign_release.py verify SHA256SUMS
  sha256sum -c --ignore-missing SHA256SUMS
  adb install -r axross-android-companion-0.4.1.apk
  ```

### A proxy

The download uses a proxy from the environment ([SECURITY: a proxy](../SECURITY.md#a-proxy)):

- the first of `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` (or lower case) that is set; hosts in
  `NO_PROXY` go without it;
- the proxy is only asked for `CONNECT github.com:443` (and GitHub's download host after the
  redirect), every host checked against the program's list first;
- TLS runs end to end through it, checked against the root certificates built into the program;
- SOCKS is not supported: the download is then refused;
- without the proxy: start with `NO_PROXY=*`.

## Turning it on

- **On the phone:** open **axross companion**, under *Computer control* turn on *Share the screen
  with the computer* and *Let the computer tap, swipe and type* (plus "axross companion" in Settings →
  Accessibility; the app has a button), then **Connect again** on the card. Every switch is off until
  you turn it on.
- **A switch that is off:** a refused tap, key, typing, paste, clipboard, share, notification mirror
  or screen shows one card ("Remote control is off on the phone") with **Open the switch on the
  phone**.
  - The companion opens at that switch, marked (`am start ... ShellStartActivity --es show_optin
    <switch>`, capability `optins.show`).
  - Only your tap there turns it on; the program never sets a switch.
  - Input then works at once on the same connection, and a view refused for the screen goes on by
    itself (Android still asks before sharing). What was refused is never done later.
  - An older companion: the card names the switch to turn on.

## Companion updates

The companion has no internet permission, so its updates come from this computer: **Companion tab →
Companion updates → Check now** asks the companion's GitHub releases; "Update available: X → Y" with
**Update**.

- **Installed only when** its `SHA256SUMS` is signed with the companion key pinned in the program, its
  version line names the release, the APK's SHA-256 is the signed one and its certificate the
  companion's - over a companion signed with that certificate, never as a downgrade (one signed
  otherwise must be uninstalled first; the section says so).
- **Works while the live view or Messages runs:** they reconnect to the new companion. The bundled
  install steps aside while a newer verified release is offered, and never goes over a newer
  companion.
- **Update the companion automatically when a phone connects** (off by default): a verified release
  kept here goes on without a click, never while the live view or Messages runs. At most once a day,
  only after your yes to update checks ([SECURITY: companion updates](../SECURITY.md#companion-updates)).

## The Companion tab

Everything about the companion on this phone (Device info has a one-line summary). Every read and
action runs on a worker.

| Part | What |
|---|---|
| Status | installed or not; its version against the needed one; the build (a pinned release, or an unknown build used only once you accept it for this phone, until the program ends); protocol revision and capabilities from its `hello`; connected, or why not - never a bare "no companion"; the last error |
| Install, update, reinstall | from the bundled APK or the pinned GitHub download (SHA-256 checked first); **Uninstall…** asked, identity checked |
| Switches | screen, remote control, clipboard both ways, sharing files, notification mirror, keep the screen on - live from the view's session or the last test, each with **Open the switch on the phone**; nothing is switched from the computer |
| Android permissions | READ_SMS, SEND_SMS, RECEIVE_SMS, READ_CONTACTS, READ_PHONE_STATE, POST_NOTIFICATIONS as `dumpsys package` reads them, with **Grant over ADB** (on that click) and, on Android 13+, the "Allow restricted settings" hint (an install from this tab is not restricted) |
| Services | accessibility service (for remote control), notification listener, battery-optimisation exemption, default SMS app - each with **Open the settings page on the phone** (Accessibility; Notification access from 4.3; Battery optimisation from 6.0; Default apps from 7.0, Wireless & networks on 4.4-6.0) |
| Diagnostics | **Test the connection** (start with a new token, handshake, `hello`, close), the open sessions, **Copy diagnostics** (versions, revision, capabilities, switches, permissions, services - no serial, number, name or other app) |

## Authenticated channel

Over a connection that is not encrypted (`adb tcpip`, or an `ip:port` nothing shows to be Wireless
debugging) the companion's token is handed over in the clear - `am startservice --es token` crosses the
adb connection - so the handshake proves only that a peer saw the token: a relay or a fake adbd can play
the companion, and what is typed or shown through it is readable. A key pair on each side fixes that,
once it is paired:

- **The phone's key** lives in the Android Keystore (ECDSA P-256; StrongBox where the phone has it) and
  never leaves it. **This program's key** is one per installation, `companion-key.pk8` beside the settings
  (0600, like ADB's own key). Only public keys are exchanged and kept.
- **Pairing** (Companion tab → *Authenticated channel* → *Pair the companion's key*), once, on any
  connection - it is safe on a plaintext one too, because the two numbers cannot be made equal by a relay: this
  program **commits** to its nonce before it learns the phone's and reveals it after, the phone checks the
  reveal before it shows anything, and the number covers the whole transcript. The phone shows a six-digit
  number and so does this window; you compare them, say *They match* here and on the phone's notification.
  Each side then keeps the other's public key (this program: `companion_pins` in the settings; the phone: its
  private preferences). Three pairings in a row that did not end in two yes (a no, silence, a cancel) lock the
  phone's door for ten minutes. A phone that is paired already is paired again **over its sealed session** (*Pair
  again*: this program holds its key, so the exchange runs first, and the phone takes `pair.begin` on it) - or,
  when this computer's key was lost, after you tapped *Forget the paired computer* in the companion app on the
  phone. Waiting for the phone's *Yes* takes up to a minute; the window counts it down, says where to tap
  (the notification is private on a locked screen) and has a *Cancel pairing*, which ends the phone's side too;
  a timeout or a *No* ends with *Pair again* beside it.
- **Forgetting, on either side, pairs again cleanly.** *Forget the key* here tells the phone to forget this
  program's key too (`pair.forget`, over the sealed session - only a computer whose key the phone holds can say
  so), then drops the phone's key here; if the phone cannot be reached the key here goes all the same and the
  window says what is left (on the phone: *Forget the paired computer*). If the **phone** forgot (its own
  button): the exchange fails with "does not know this program's key", and *Pair again* then pairs over a plain
  session (a phone that holds no key). If the phone still holds a key this program does not (forgotten here
  earlier, another computer's): the phone refuses with `denied`, and the window says to tap *Forget the paired
  computer* on the phone, then pair - never a bare "denied". The phone's "No" ends its pairing at once (it
  counts as a failed one); the count of failed pairings starts again after a pairing that worked and after the
  lockout or ten quiet minutes.
- **Every session** of a phone that has a pinned key then runs an authenticated key exchange (ECDH P-256,
  signed by both keys over the whole transcript: both handshake nonces, both ephemeral keys, a fresh
  challenge, both public keys) and every later frame is AES-256-GCM sealed under a counter nonce. A
  listener sees lengths; a relay cannot sign; a replayed or changed frame ends the session. Nothing else
  changes for you: Messages, the live view through the companion and what you type through it go over it
  unchanged.
- **No downgrade.** A phone this program believes a transport to be - by its name, its remembered address or
  the serial it claims - and holds a pin for is asked for the exchange whatever its hello says, and is never
  talked to without the proof: not when its companion stops offering the exchange, not when another key
  answers, not when the hello was changed on the way (it is signed), not while this program's own key cannot
  be read (a message in the Companion tab says so, with the way out). A transport nothing says is a pinned
  phone stays "not verified" and reaches no private tab until you say it is yours. The phone itself, once paired,
  serves only sealed sessions. Reinstalled companion: pair again.
- **A transport whose companion proved the pinned key is verified**: the one thing here that is an
  authentication of the phone, not a consistency check (serial and Android ID are, [PHONES](PHONES.md#wireless)).
  Messages then open without the "not encrypted" question.
- **Not covered yet:** ADB's own traffic (files, the shell, installs, the PIN dialog's `input`) stays
  readable on a plaintext connection, and so do the fast mode's and the views' helper jars, which run on
  sockets of their own: those tabs keep asking first. Needs companion 0.5.0 or later (Android 8+). Written from `protocol/fixtures/secure.json`,
  which both programs read and compute.

## Pairing: this computer only

A companion that is paired answers only the computer whose key it holds, over the sealed channel. **axross, buddy 0.4
and older, and buddy on another computer are refused** until you tap *Forget the paired computer* in the companion app
on the phone. The Companion tab says so above the pairing button.
