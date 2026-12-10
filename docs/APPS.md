# Apps

Part of the [full README](README-full.md#apps).

## Contents

[List and actions](#list-and-actions) · [Install APK](#install-apk) ·
[An app already installed](#an-app-already-installed) · [Several apps or APKs at once](#several-apps-or-apks-at-once)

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
