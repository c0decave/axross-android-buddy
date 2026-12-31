# axross-android-buddy

Full control of Android phones from the desktop: the live screen with mouse, keyboard and sound,
files both ways and phone to phone, messages, apps, backups, the bootloader and root - over USB or
Wi-Fi debugging, for Linux, macOS and Windows. Written in Rust (egui); the window never hangs.

![The live screen with remote control](docs/screenshots/screen.png)

<table>
<tr><td><img src="docs/screenshots/files.png" alt="Files: this computer and the phone side by side"></td><td><img src="docs/screenshots/messages.png" alt="Messages: conversations and a thread as bubbles"></td></tr>
<tr><td><img src="docs/screenshots/apps.png" alt="Apps: the installed apps and their actions"></td><td><img src="docs/screenshots/phones.png" alt="All phones: actions on several phones at once"></td></tr>
<tr><td><img src="docs/screenshots/modem.png" alt="Modem: the phone's radio without root"></td><td><img src="docs/screenshots/companion.png" alt="Companion: status, switches, permissions and services"></td></tr>
<tr><td><img src="docs/screenshots/network.png" alt="Network: every socket with its app"></td><td><img src="docs/screenshots/certificates.png" alt="Certificates: the phone's CA store"></td></tr>
</table>

<sub>An invented demo phone, drawn by the real window ([how](docs/README-full.md#the-readmes-pictures)).</sub>

## Why axross-android-buddy

- **Live screen and remote control:** up to 60 H.264 pictures a second, click, drag and type, the phone's sound here; the fastest way (companion, ADB fast mode, screenshots) is taken by itself and named with its fps.
- **Files both ways and phone to phone:** two panes, drag and drop, moves only after a verified copy; edit them in hex, ASCII or UTF-8.
- **Messenger apps from the desktop:** typing stays in the field and chat it began in, files and clipboard into chats.
- **Messages, contacts and call log:** read, send ("not sent" only with proof), export to XML, HTML, vCard and CSV; kept in an encrypted local cache.
- **Starts what it needs:** the ADB server when none runs (never another tool's), the Modem tab's AT channel on a rooted phone; faster file pulls and pushes.
- **Several phones at once:** install, push, screenshot or restart on every checked phone.
- **Verified incremental backup** of photos and videos (camera, WhatsApp, Signal, Telegram).
- **A real terminal:** PTY shells in tabs - `top`, `vi`, `su`, run-as - with its own emulator, scrollback and search.
- **Everything else in one window:** apps, Logcat, sockets, CA certificates, battery and storage health, and the Modem tab (the radio without root; an AT terminal on rooted Pixel 6-8).
- **Bootloader and root wizards:** unlock, stock-checked relock, Magisk, factory images, sideload - behind typed-serial gates.
- **Private by design:** no network unless you click or allow it; every switch on the phone is yours.

## Quickstart

**1. Download** from the [0.5.0 release](https://github.com/c0decave/axross-android-buddy/releases/tag/v0.5.0)
(plus `SHA256SUMS` and `SHA256SUMS.sig`), and install Android's
[platform-tools](https://developer.android.com/tools/releases/platform-tools) (`adb`).

| System | File | Install |
|---|---|---|
| Linux x86_64 (glibc 2.34+) | `axross-android-buddy-0.5.0-linux-x86_64.tar.gz` | unpack, run `axross-android-buddy` |
| macOS 11+ (Apple silicon, Intel) | `axross-android-buddy-0.5.0-macos-universal.dmg` | drag to Applications; first start: Privacy & Security → Open Anyway |
| Windows 10/11 x64 | `axross-android-buddy-0.5.0-windows-x64.zip` | unpack, run `axross-android-buddy.exe` |
| crates.io (Rust 1.99+) | - | `cargo install --locked axross-android-buddy` |

**2. Check it** against the release key pinned in this repository:

```sh
git clone https://github.com/c0decave/axross-android-buddy                 # the script and the pinned key
pip install cryptography                                                    # what the script needs
python3 axross-android-buddy/scripts/sign_release.py verify SHA256SUMS      # must say "signed by the pinned key"
sha256sum -c --ignore-missing SHA256SUMS                                    # macOS: shasum -a 256 -c ...
```

Windows: `python axross-android-buddy\scripts\sign_release.py verify SHA256SUMS`, then compare
`(Get-FileHash axross-android-buddy-0.5.0-windows-x64.zip).Hash` with its line. Anything but *signed by
the pinned key*: don't run the file.

**3. Prepare the phone:** Settings → About phone → tap **Build number** seven times; Developer
options → **USB debugging** on; plug it in and allow this computer.

```sh
# (the program starts the ADB server by itself when none runs; --no-adb-autostart turns it off)
adb devices                          # the phone is listed as "device" (Linux "no permissions": install the udev rules)
axross-android-buddy                 # start; it leaves the terminal - `--foreground` keeps it there
axross-android-buddy --debug         # start with a debug log, for a bug report
axross-android-buddy --help          # the options and where the log is
```

**4. First run:** pick the phone at the top of the sidebar; **Ctrl+K** finds any page. No cable?
**Connect over Wi-Fi…** pairs by QR code ([Wireless](docs/README-full.md#wireless)). On Bluetooth tethering or a hotspot the connection is not encrypted. Once you have paired the companion (needs
companion **0.5.0 or later**), Messages and the Companion tab have their own sealed channel; everything else follows your
one answer ([details](docs/README-full.md#wireless)). With the **encrypted connection** (also companion 0.5.0 or later)
every page goes inside the companion's sealed channel ([how to set it up](docs/PHONE-NETWORK.md#the-encrypted-connection)).
A paired companion serves this computer only ([what that means](docs/COMPANION.md#pairing-this-computer-only)).
**Fetch APK** (All phones) downloads an app from Google Play on this computer
([details](docs/APPS.md#fetch-apk)). **The network mode, the encrypted connection and Fetch APK have not been
tried on a real phone or account yet.** Updates: it asks
once whether to check GitHub daily, and installs only signed releases ([details](docs/README-full.md#updates)).

**5. Screen and messages** need the [axross companion 0.5.0](https://github.com/c0decave/axross-android-companion/releases/tag/v0.5.0):
the **Companion** tab installs it from the release archive's pinned APK. Turn on its switches on the
phone, then **▶ Show the screen**. Without it: screenshots, or **Fast mode over ADB…**.

## Safety notes

- **Privacy:** messages, typed text and clipboard never reach the log; the only network access is the
  update check you allowed and downloads you click. [SECURITY](SECURITY.md).
- **Your phone decides:** every companion feature is a switch on the phone, off until you turn it on.
  The ADB fast mode, your explicit choice, runs outside those switches and says so.
- **Boot and root** can erase or brick the phone; every write asks, dangerous ones want the serial
  typed. Read [Boot and root](docs/README-full.md#boot-and-root) first.

## More

- **[The full README](docs/README-full.md)** (every feature in short, each with its details file) ·
  [Troubleshooting](docs/README-full.md#troubleshooting) · [SECURITY](SECURITY.md) · [SPEC](docs/SPEC.md) ·
  [CHANGELOG](CHANGELOG.md) · [PACKAGING](PACKAGING.md) (for distributions)
- Support: [GitHub issues](https://github.com/c0decave/axross-android-buddy/issues). Licence: Apache-2.0
  ([LICENSE](LICENSE), [NOTICE](NOTICE)); third-party licences in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) and its siblings.
