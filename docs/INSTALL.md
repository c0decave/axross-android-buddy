# Install, updates, starting

Part of the [full README](README-full.md#install). The download table is there.

## Contents

[Requirements](#requirements) · [Per system](#per-system) · [Updates](#updates) ·
[Starting from a terminal](#starting-from-a-terminal)

## Requirements

- Android **platform-tools**: the `adb` server, and `fastboot` for phones in bootloader mode (taken
  from an absolute path only).
- The adb server on `127.0.0.1:5037`; `ADB_SERVER_SOCKET` / `ANDROID_ADB_SERVER_PORT` are honoured,
  but only on loopback.
- USB debugging on the phone, and this computer allowed on it.
- A GPU with Vulkan, Metal or DirectX 12 (egui on wgpu).
- Linux: ALSA's `libasound.so.2` (phone audio's output; on every desktop, PipeWire and PulseAudio
  included).
- No network: only the adb server on this computer. Exceptions:
  - the [update check](#updates) (once you allowed it, or by hand);
  - the companion's download (on an explicit click, [SECURITY](../SECURITY.md#network-access));
    offline, the APK in the release archive covers it.

## Per system

Each GitHub release is packed with its licences, the README, SECURITY.md and CHANGELOG.md (their
links point to GitHub at the release's tag), and a `SHA256SUMS` signed by the maintainer - check it
first: [RELEASING](RELEASING.md#checking-a-release-anyone).

**Linux**

- A desktop entry and its icon are beside the program: copy the entry to
  `~/.local/share/applications/` (give its `Exec=` the program's full path) and
  `axross-android-buddy.png` to `~/.local/share/icons/hicolor/256x256/apps/` (Wayland's dock and
  Alt+Tab take the icon from there).
- A phone shown as "no permissions" needs Android's udev rules: `android-sdk-platform-tools-common`
  (Debian, Ubuntu), `android-tools` (Fedora), `android-udev` (Arch).

**macOS**

- The app is **not signed or notarised**, so the first start is refused. Either:
  - right click → Open;
  - System Settings → Privacy & Security → Open Anyway;
  - `xattr -d com.apple.quarantine /Applications/axross-android-buddy.app`.
- Each binary carries only the linker's ad-hoc signature: on Apple silicon a quarantined copy may be
  called "damaged" - the `xattr` line is the way then.
- fastboot is looked for on `PATH`, in the SDK's platform-tools and in Homebrew's folders
  (`/opt/homebrew/bin`, `/usr/local/bin`); Settings → Advanced names it otherwise.

**Windows**

- SmartScreen may warn about an unknown publisher: More info → Run anyway.
- `--help` and `--version` print in the terminal it was started from.

**crates.io**

- The window's system libraries are loaded at run time; no development packages are needed.
- Default features: `net` (the companion's download on a click) and `updater` (the check for new
  versions). No companion APK beside it, so the companion comes from that download.
- Update with the same command (the program tells a cargo install and does not replace itself).
- `--features release` adds the release builds' compile-time check of the companion pin;
  `--no-default-features` builds it without any network access.

## Updates

The program updates itself from its GitHub releases - only with your consent.

| Step | What happens |
|---|---|
| Consent | At the first start: *Check GitHub for new axross-android-buddy versions once a day?* Until you say yes nothing is checked (kept in the settings; **Check once a day** in the `…` menu changes it). **Check for updates…** there checks by hand. |
| What is sent | Requests to `api.github.com` for the latest release, its `SHA256SUMS` and `SHA256SUMS.sig` - no identifier; through the environment's proxy as for the companion's download ([SECURITY](../SECURITY.md#updates)). |
| Pre-releases | **Also offer pre-releases** (off by default) reads GitHub's list of releases and offers the highest version, previews and release candidates too (`0.2.0-preview.2`, `0.3.0-rc.1`, shown "(pre-release)"); drafts never. Semver order: a preview is offered its final release once it is out. |
| What is offered | Only a newer version (never a downgrade) whose `SHA256SUMS` is signed with a key pinned in the program (`security/release-keys.txt`). The notice shows the release notes: **Update**, **Later**, **Skip this version** (the daily check skips it from then on). |
| Update | Downloads this system's archive beside the program (progress, **Cancel**); its SHA-256 must be the signed one and the new program must answer `--version` with its version; then one rename puts it in place. |
| Restart now | Starts the new version with the same arguments; while a change runs the close is asked first, and **Keep waiting** takes the restart back. |

- **Windows** first renames the running program to `axross-android-buddy.exe.old` and removes it at
  the next start; on Linux and macOS a `.old` file is yours and never touched.
- **The companion APK** the release put beside the program is replaced; any other APK there is left
  alone.
- **A slow link is fine:** the download ends only after 30 s without data, or a limit that grows with
  the size (about 10 minutes for 15 MB, ~250 kbit/s).
- **A failure or cancel** before the rename leaves the program as it was.
- **Not updated by itself:**
  - a distribution package (it installs `/etc/axross-android-buddy/no-update-check`, or builds
    without the `updater` feature) - the package manager updates it;
  - a program in a folder you cannot write (`/usr/bin`) or a quarantined macOS app - the notice links
    the release page;
  - a `cargo install` (crates.io, git, or cargo's `bin` folder) - the notice says to use cargo;
  - a build from source.
- **macOS:** the quarantine mark stays on an app copied from the DMG even after you allowed it, so it
  usually is **not** updated by itself. Replace the app from the new DMG, or remove the mark once
  (`xattr -d com.apple.quarantine /Applications/axross-android-buddy.app`).

## Starting from a terminal

- Started from a terminal on Linux, the BSDs or macOS, the program leaves it: it starts itself again
  in a session of its own (standard input, output and error on `/dev/null`; what it says is in its
  log) and the prompt comes back at once. Closing the terminal does not end it.
- The first start waits up to 1.5 s for the window: a failure before it opens (no display, no GPU)
  is printed, and the command ends with 1.
- It stays in the terminal with `-f` / `--foreground`, `--log-stderr` or `--debug`, with
  `BUDDY_FOREGROUND=1`, for `--help` and `--version`, and when not started from a terminal (a desktop
  entry, the Finder).
- On Windows the release program is a GUI program (no console window), which cmd and PowerShell do
  not wait for.

| Option | Meaning |
|---|---|
| `-f`, `--foreground` | stay in the terminal (`BUDDY_FOREGROUND=1` too) |
| `--debug` | log at debug level (stays in the terminal) |
| `--log-level LEVEL` | error, warn, info (default), debug or trace (`BUDDY_LOG=LEVEL` too) |
| `--log-stderr` | the log on standard error too (stays in the terminal) |
| `--log-paths` | file paths in the log (at trace level only) |
| `-h`, `--help` / `-V`, `--version` | help (with the log's path) / version |
