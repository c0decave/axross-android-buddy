# Apps

Part of the [full README](README-full.md#apps).

## Contents

[List and actions](#list-and-actions) · [Install APK](#install-apk) ·
[An app already installed](#an-app-already-installed) · [Several apps or APKs at once](#several-apps-or-apks-at-once) ·
[Fetch APK](#fetch-apk)

## List and actions

- **List** with versions, uids, system and disabled flags.
- **Details:** version and runtime permissions, each a switch (granted or revoked, then read back).
  dumpsys output with a section shown twice is refused (a version name could imitate dumpsys lines).
- **Actions:** disable/enable, force stop, APK export, back up (the APKs with a `meta.json`: version,
  SHA-256 of each APK), clear data and uninstall (asked, identity checked).

## Install APK

**Install APK…:** drop an `.apk` on the window, or a browser of this computer's or the phone's
folders; one from this computer is streamed to `cmd package install` (no copy left on the phone).

- The browser remembers its folder per side and, since 0.2.1, has the file manager's quick search:
  - jump to a name, a wildcard filter (Ctrl+F, Esc);
  - **Find APKs in subfolders** (`.apk`, `.apks`, `.xapk`; bundles found but not installed as such);
  - a path field (Enter, Tab completes);
  - quick places (Downloads, home, the phone's Download, storage, `/data/local/tmp`, **Recent**: six
    folders per side, kept).

## An app already installed

0.2.2. Before anything is sent, the APK's package, version and signer (manifest and signing block; on
the phone read in place with `dd`) are compared with the installed app.

- **The same file:** **Reinstall** or **Skip**.
- **Otherwise** a question with both versions, whether the signer differs, and that uninstalling
  deletes the app's data:
  - **Update in place** where it keeps the data (same signer, not older; with "replace" on, without a
    question);
  - **Uninstall old, then install** (current user only; the installed APKs backed up here first, on by
    default);
  - "allow older version" for a downgrade.
  - Android's own refusal (`INSTALL_FAILED_UPDATE_INCOMPATIBLE`, `..._VERSION_DOWNGRADE`) asks the
    same.
- **Before an uninstall** the new APK is checked and copied to the phone, each copy checked; the
  backup is checked against the phone's SHA-256. Any failure: nothing is uninstalled.
  - Checked: signature (unsigned, or v1-only for an app targeting API 30+ on Android 11+, refused); an
    IDE test build; targeting below API 23 on Android 14+; minimum Android version; ABIs.
  - If the install after the uninstall fails, it says so and where the backup is.
- A system app is never uninstalled, nor one another user or a work profile has.
- The confirm takes a click only 0.7 s after the question shows. Several installs: one question per
  app, or **Skip all**.

## Several apps or APKs at once

- **Several apps:** Ctrl-click (⌘), Shift-click, Ctrl+A ("3 apps selected"). **Uninstall N apps…**
  reads them, asks once naming the phone and every app (version, user or system, other users or work
  profile); data deleted for the current user only.
  - System apps are left out unless "Also uninstall the system app(s)" is ticked; unreadable apps are
    left out and said.
  - "First back up each app's APK(s)" is on (checked against the phone's SHA-256; a failed backup skips
    that app).
  - The red confirm arms after 0.7 s and takes only a fresh press.
  - One job with a row per app, **Stop after this app**, a summary. Only the current phone is touched.
    One app's **Uninstall…** is a batch of one.
- **Several APKs** (Install APK…, a drop, or Files → Install on Android): each APK's manifest says its
  app (on the phone read with `dd`, at most 16 APKs), so a base and its splits go in one session and
  different apps in separate ones; two versions of one app are refused ("pick one").
  - Unreadable manifests are grouped by name only where one plain name has `split_*` / `config.*`
    ones, else alone.
  - Each app checked as above, one job, Stop, a summary. **All phones** installs the same way on each
    phone.

## Fetch APK

**Fetch APK…** (Apps tab, the sidebar's "Fetch APK (this computer)" or the go-to box) takes an app
**straight from Google Play on this computer**. **No phone is needed**, nothing is installed on a phone
and nothing is tapped on one. It works like the axross file manager's Fetch App, built into buddy. The
design, the threat model and what is verified are in [FETCH_APK_PLAY.md](FETCH_APK_PLAY.md).

**Setup (once)**

1. **Terms.** Fetching this way breaks Google Play's terms of service; Google may suspend the account.
   Read the text, tick *I understand and use a separate account*, press Accept. Asked again when the
   pinned tool version changes.
2. **The tool.** Google Play is reached through [apkeep](https://github.com/EFForg/apkeep) 1.1.0
   (EFF, MIT), which buddy does not ship. **Install tool…** shows name, version, licence, size, URL and
   SHA-256 and downloads only after **Download and install**; the file must equal the SHA-256 pinned
   in buddy. It is kept in a private folder (0700) and checked again before every run (on Linux it runs
   from a sealed in-memory copy of exactly the bytes that were hashed). Linux x86_64 and aarch64
   (glibc 2.38 or newer) and Windows x86_64 are supported. **macOS: upstream has no build** - the page
   says so and points to *Export APK* below.
3. **The account.** Sign in with a **separate** Google account: in an ordinary browser open
   `accounts.google.com/EmbeddedSetup`, copy the cookie `oauth_token` (it starts with `oauth2_4/`) from
   the developer tools, paste it with the account's address. It works once; apkeep trades it for the
   long-lived token (`aas_et/...`), and **only that token and the address go into the system keyring**
   (Secret Service, Credential Manager, Keychain; without one, memory until buddy ends - the page says
   so). You may paste an AAS token instead. The password is never asked for or stored. The field is
   masked, emptied at once, and the token is never shown, logged or put on a command line again
   (every download hands it to apkeep through standard input). *The one exception:* for the few seconds
   of the cookie's exchange apkeep takes it on its command line, where other users of this computer can
   read it - the page says whether this computer has other users; pasting an AAS token avoids it.

**Fetch.** Enter package names or Play links (one per line), the folder, tick that a free app is added
to the account's Google Play library (apkeep asks Google for the app with its purchase request; a paid
app is refused by Google, nothing is ever bought), press **Fetch**. It runs on a worker with progress
and **Cancel** (the tool and everything it started are stopped, what it wrote is deleted).

- **Device profile.** apkeep presents a preset profile: arm64-v8a (`px_9a`) or x86_64, a locale and a
  time zone, all editable. If a phone is connected, buddy reads its ABI, locale, time zone, Android SDK
  level and density (read only: `getprop`, `wm density`; nothing installed, no tap) and suggests them;
  the SDK level and density are only recorded in `info.json` because the presets cannot take them.
- **Checks.** Every APK must verify (APK Signature Scheme v2/v3; a v1-only or RSA-1024 APK is refused),
  the manifests must name the asked package, all parts must have one signer, and the signer is pinned
  per package on first use: the fingerprint is shown and **Accept this signer and fetch again** is
  yours to press; a later **change** is refused the same way until you accept it. The tool's output must
  be exactly its success line; only the file names it is known to make are taken, names are chosen by
  buddy, and anything that fails a check is deleted.
- **Result.** `<folder>/google-play/PKG-VERSION+CODE/` with `base.apk`, `split_*.apk` and `info.json`
  (the SHA-256 of each file, the signer, the tool's version and hash, the profile; never the address or
  the token). Google publishes no hash, so the signature and the signer pin are the checks.
- **Every failure names the next step**: tool missing (*Install tool…*), not signed in or token
  refused (*Sign in…*), terms not accepted, glibc too old, no macOS build (*Export from phone*), an app
  that is paid or not owned, a network error or time-out (*Fetch again*), a signer question.

**On the command line** (`axross-android-buddy fetch-apk ...`, no window, never detaches; exit 0 done, 1 a
check or the network failed - one sentence with the next step on standard error, 2 usage; the folder is
printed on standard output): `fetch-apk PKG [--out DIR] [--abi ABI] [--locale L] [--apks]
[--add-to-library] [--accept-signer-change] [--trust-signer SHA256]`, `--install-tool` (shows the
download, asks), `--sign-in --email ADDRESS` (the token is read from standard input, never an argument),
`--forget-pin PKG`, `--reset-state` (a damaged signer file is moved aside, a copy kept; every signer is forgotten), and `--accept-terms` (prints the terms and asks, on a terminal only - the terms are
never accepted silently). **.apks:** the page's checkbox (or `--apks`) also packs base.apk and the splits
into `PKG-VERSION+CODE.apks`, a plain ZIP with the APKs at its root (what split installers such as SAI take);
it has no `toc.pb`, so it is not a bundletool set.

**An app that is installed on a phone: Export APK.** The app's row on the Apps tab has **Export APK**:
a plain copy of its base and split APKs (`pm path` and a pull) - no install, no uninstall, no tap - over
USB, Wi-Fi or BT-PAN. The Fetch APK page links to it.
