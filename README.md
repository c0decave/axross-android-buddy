# axross-android-buddy

Full control of an Android phone from the desktop: its live screen with
mouse and keyboard (and its sound, if you like; the phone's own screen
can stay dark while mirrored), files both ways and from phone to phone,
actions on several phones at once, a verified incremental backup of its
photos and videos, an export of its messages, contacts and call log,
apps, messages, a modem view, Logcat, a shell, the network, certificates
and device info, quick switches and a one-click bug report, the
bootloader and root - over USB or Wi-Fi debugging, for Linux, macOS and
Windows. Written in Rust (egui); the window never hangs.

![The live screen with remote control](docs/screenshots/screen.png)

<table>
  <tr>
    <td><img src="docs/screenshots/files.png" alt="Files: this computer and the phone side by side - sortable columns, two photos selected, a preview and a finished copy"></td>
    <td><img src="docs/screenshots/apps.png" alt="Apps: the installed apps, their versions and actions (Neon Dusk, a theme of 0.1 in the new design)"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/messages.png" alt="Messages: conversations with initials avatars, the thread as bubbles with delivery states, the compose bar (Graphite)"></td>
    <td><img src="docs/screenshots/network.png" alt="Network: every socket with its app (Daylight)"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/certificates.png" alt="Certificates: the phone's CA store (High contrast)"></td>
    <td><img src="docs/screenshots/settings.png" alt="Settings: the themes with a preview each - Graphite, Daylight, High contrast and the themes of 0.1"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/companion.png" alt="Companion: the companion app's status, switches, permissions and services on the phone (Daylight)"></td>
    <td><img src="docs/screenshots/modem.png" alt="Modem: the phone's radio without root - operator, LTE, signal with its history, the serving and neighbour cells"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/phones.png" alt="All phones: two phones checked, two photos picked to push to each one (Daylight)"></td>
    <td></td>
  </tr>
</table>

<sub>The phone in the pictures is invented: a demo phone of the test suite's
fake ADB server, rendered by the program's real window
(`cargo run --example screenshots`, see
[the full README](docs/README-full.md#the-readmes-pictures)).</sub>

**Everything in detail - every feature, the themes, security and privacy,
building, the architecture: [the full README](docs/README-full.md).**

## Quickstart

### 1. Download

From the [0.2.0-preview.1 release](https://github.com/c0decave/axross-android-buddy/releases/tag/v0.2.0-preview.1)
(a preview of 0.2.0, published as a GitHub pre-release; the program's
updater offers only full releases - the last one is
[0.1.2](https://github.com/c0decave/axross-android-buddy/releases/tag/v0.1.2)),
the file for your system and `SHA256SUMS` with `SHA256SUMS.sig`:

| System | File |
|---|---|
| Linux x86_64 (glibc 2.34 or later: Ubuntu 22.04, Debian 12, RHEL 9 and newer) | `axross-android-buddy-0.2.0-preview.1-linux-x86_64.tar.gz` |
| macOS 11 or later (Apple silicon and Intel) | `axross-android-buddy-0.2.0-preview.1-macos-universal.dmg` (or the `.tar.gz`) |
| Windows 10/11 x64 | `axross-android-buddy-0.2.0-preview.1-windows-x64.zip` |

You also need Android's [platform-tools](https://developer.android.com/tools/releases/platform-tools)
(`adb`) on this computer.

### 2. Check it

The signature on `SHA256SUMS` is checked against the release key pinned in
this repository; then the file against `SHA256SUMS`:

```sh
git clone https://github.com/c0decave/axross-android-buddy   # the script and the pinned key
pip install cryptography                                      # what the script needs
python3 axross-android-buddy/scripts/sign_release.py verify SHA256SUMS   # SHA256SUMS.sig beside it
sha256sum -c --ignore-missing SHA256SUMS                      # macOS: shasum -a 256 -c --ignore-missing SHA256SUMS
```

On Windows: `python axross-android-buddy\scripts\sign_release.py verify SHA256SUMS`,
then compare `(Get-FileHash axross-android-buddy-0.2.0-preview.1-windows-x64.zip).Hash`
with its line in `SHA256SUMS`. The script must say *signed by the pinned
key*; anything else, don't run the file.

### 3. Install

- **Linux:** unpack the archive and start `axross-android-buddy`. A desktop
  entry is beside it: copy it to `~/.local/share/applications/` and set its
  `Exec=` to the program's full path (it is not on your `PATH`).
- **macOS:** open the DMG and drag `axross-android-buddy.app` to
  Applications. It is not notarised: the first time, System Settings →
  Privacy & Security → Open Anyway.
- **Windows:** unpack the zip and start `axross-android-buddy.exe`.
  SmartScreen may ask once (More info → Run anyway).
- **Or from crates.io**, built here (Rust 1.99+):
  `cargo install --locked axross-android-buddy` - updated the same way
  ([more](docs/README-full.md#install)).

### 4. The phone: USB debugging

1. Settings → About phone → tap **Build number** seven times (developer
   options are on).
2. Settings → System → Developer options → **USB debugging** on.
3. Connect the phone by USB and run `adb devices`; allow this computer on
   the phone ("Always allow from this computer").
   On Linux, a phone shown as "no permissions" needs udev rules for
   Android: `sudo apt install android-sdk-platform-tools-common` (Debian,
   Ubuntu), `sudo dnf install android-tools` (Fedora), `sudo pacman -S
   android-udev` (Arch); then plug the phone in again.

Files, apps, Logcat, the shell, the network, certificates and device info
work from here on. No cable? **Connect over Wi-Fi…** (at the foot of the phone
picker, and on **All phones**) pairs
by QR code or pairing code (Android 11+) or switches an older phone with `adb
tcpip` ([Wireless](docs/README-full.md#wireless)).

### 5. The companion app (for the screen, remote control and messages)

The live screen, taps and typing, the clipboard and SMS go through the
[axross companion 0.3.0](https://github.com/c0decave/axross-android-companion/releases/tag/v0.3.0)
(released and pinned: the program checks the APK against the companion's
signed `SHA256SUMS`).
Its APK is in the release archive beside the program: when a phone has no
companion (or an older one), the **Screen** and **Messages** tabs offer
**Install from this download** - and the **Companion** tab has it always,
with the companion's status, switches, permissions and services. The program trusts only the released APK
(its SHA-256 is pinned) and checks it before it installs it. Without the
bundled APK it offers **Download from GitHub and install** - on that click
only, from the companion's release by its tag (besides the update check
you allow, the program's only network access; see
[SECURITY](SECURITY.md#network-access)). By hand:

```sh
# the companion release's SHA256SUMS and SHA256SUMS.sig (signed with the
# companion release key, checked by its repository's script), then the APK:
python3 axross-android-companion/scripts/sign_release.py verify SHA256SUMS
sha256sum -c --ignore-missing SHA256SUMS
adb install -r axross-android-companion-0.3.0.apk
```

Then open **axross companion** on the phone and turn on what you want,
under *Computer control*: *Share the screen with the computer*, *Let the
computer tap, swipe and type* (it also needs "axross companion" turned on
in Settings → Accessibility; the app has a button for it), and the
clipboard, sharing, notification and keep-awake switches. Every switch is
off until you turn it on. You need not hunt for them: when something is
refused because its switch is off ("Remote control is off on the phone"),
the Screen tab offers **Open the switch on the phone** - the companion app
opens on the phone at that switch, and you turn it on there with one tap
(the program never switches it). Input works at once, without
reconnecting; what was refused is not done later, so do it again. (A
companion older than this feature: the card says which switch to turn on
in the app.)

### 6. First run

Start axross-android-buddy. Started from a terminal, it leaves it and the
prompt comes back at once (`--foreground` keeps it there; an error at the
start, such as no display, is still printed). The phone appears in the switcher at the top of
the sidebar, and its pages are listed under it: **Screen**, **Messages**,
**Files**, **Apps**, **Device info**, **Network**, **Certificates**,
**Logcat**, **Shell** and more (**Ctrl+K** finds any of them). On
**Screen**, click **▶ Show the screen** and allow the screen sharing on the
phone: click to tap, drag to swipe, type to type. **Settings** (Ctrl+,)
picks the theme.

Without the companion the screen is mirrored with screenshots over ADB,
and taps go through `adb shell input`; **Fast mode over ADB…** (your
explicit choice: a helper with shell rights, the companion's switches do
not apply) streams it at up to 60 pictures a second. **H.264 with Cisco's
OpenH264…** makes the view smoother (a download from Cisco on that click).

### 7. Updates

At the first start a line at the top asks whether to check GitHub for new
versions once a day (nothing is checked until you say yes; **Check for
updates…** in the `…` menu beside the name asks by hand). A new version is offered with its release
notes - **Update**, **Later** or **Skip this version** - and only when its
`SHA256SUMS` carries the maintainer's signature; the program then replaces
itself and offers **Restart now**. **Also offer pre-releases** (off by
default) offers previews and release candidates too, checked the same way. A program installed by a package, or in
a folder you cannot write (`/usr/bin`), is updated by the package manager
or by hand from the release page instead, one from `cargo install` with
cargo ([details](docs/README-full.md#updates)).

## More

- [The full README](docs/README-full.md): every feature and its limits,
  themes and custom themes, requirements, building, the workspace.
- [Troubleshooting](docs/README-full.md#troubleshooting): a phone that
  keeps disconnecting (try another USB cable or port first), the
  connection log, and how to send a log.
- [SECURITY](SECURITY.md): what goes where - messenger apps, the
  clipboard, notifications, protected screens, the log, network access.
- [SPEC](docs/SPEC.md): the architecture, the ADB layer, the companion
  protocol, freeze safety. [CHANGELOG](CHANGELOG.md).
- Licence: Apache-2.0 ([LICENSE](LICENSE)); third-party licences per
  platform in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) and its
  Windows and macOS siblings.
