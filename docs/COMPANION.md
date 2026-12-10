# The companion app

Part of the [full README](README-full.md#the-companion-app). The live view with input, messages, the
clipboard and notifications need the axross companion app (0.4.1) on the phone.

## Contents

[Getting it on the phone](#getting-it-on-the-phone) · [Turning it on](#turning-it-on) ·
[Companion updates](#companion-updates) · [The Companion tab](#the-companion-tab)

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
