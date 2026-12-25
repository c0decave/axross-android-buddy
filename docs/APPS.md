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

**Fetch APK…** (Apps tab) takes an app that is **not on the phone** from Google Play, *through the
connected phone*, and saves its APK files on this computer for later analysis. The app is never
started and does not stay on the phone. Enter a package name (`com.example.app`) or a Play link
(`https://play.google.com/store/apps/details?id=com.example.app`), one per line for several (done one
after another), choose the folder, optionally also a single `.apks` file, press **Fetch**. Nothing
else is needed: no tap on the phone.

**What buddy does on the phone**

1. **Checks:** the phone answers; the Play Store (`com.android.vending`) is there; the app is not
   installed for any user (if it is, only **Export APK** is offered - a plain pull of its APKs, no
   install, no uninstall, and an app that was on the phone is never removed); the screen is on and
   **not locked** - if it is, buddy says so and waits (2 minutes), then stops. It never wakes,
   unlocks or bypasses a lock screen and handles no PIN, password or account.
2. Opens the store's page: `am start -a android.intent.action.VIEW -d market://details?id=PKG -p
   com.android.vending`.
3. Reads the screen (`uiautomator dump`) and presses **only the free Install button**: a clickable,
   enabled node whose whole label is "Install" in one of 15 languages (en, de, es, fr, it, pt, nl, pl,
   sv, nb, ru, tr, ja, ko, zh) - `input tap` at its centre; every tap is in the job log with the node
   it matched (its label, class, resource id and bounds). If two Install buttons are shown, the
   store's primary button (its resource id) is taken; three or more: nothing is pressed.
   - **Never pressed, and the job stops with nothing done:** a price (a paid app, not owned: buddy
     never buys), Open/Uninstall, Update, "not compatible", "not available in your country", a
     sign-in prompt, an age or parental check, a payment sheet, a permission or system dialog, the
     lock screen, another app on top.
   - After the tap **one** confirmation sheet may be answered - a lone "Got it" / "Continue" button
     on a screen that shows no price, payment, sign-in, age or permission text. A second sheet, or
     anything else: stop.
4. Waits for the package (`pm path`), with the store's percentage when its page shows one, a timeout
   (15 minutes) and **Cancel**. A cancel presses Home, stops the store (`am force-stop
   com.android.vending`, which ends its download), looks once more for a late arrival and uninstalls
   it.
5. Pulls all APKs (base and splits), each checked against the phone's SHA-256, then **uninstalls**
   the app for every user that has it, checks it is gone and returns to the home screen.

**Safety**

- The app is **never launched**: buddy sends no intent to it (no `am start`, `monkey`, broadcast) and
  no `pm` command of it other than reading and the uninstall. A freshly installed app is in Android's
  "stopped" state and runs no code until its first launch.
- **Cleanup in every error path and on Cancel:** a failed pull, a full disk, a timeout, a sheet that
  stops the job - the uninstall runs all the same. If it cannot be removed, the message says so loudly
  and the APKs pulled so far are still exported.
- **A pending note** (`fetch-pending.json` beside the settings) is written *before* the first tap and
  cleared after the verified uninstall. If buddy dies in between, the next time that phone connects
  it asks: **Remove it from the phone** or **Keep it** (you may have installed it since).
- A quit while a fetch runs asks first.
- Never: purchases, lock bypass, credentials, a Play protocol. The tap is the only thing that makes
  the store install.

**What you get:** `PKG-VERSIONNAME-VERSIONCODE/` with `base.apk` and the splits, `info.json`, and
with the option `PKG-VERSIONNAME-VERSIONCODE.apks` (a stored ZIP of the same files). `info.json`:
package, version name and code, size and SHA-256 of each file, the **signing certificate SHA-256**
(read by buddy from the base APK's APK Signature Scheme v2/v3 block - not from the phone; `null` and
the reason for an APK with a v1 signature only), the installer (`pm list packages -i`), what the
variant was built for (model, device, Android and API level, ABIs, density, locale), the times and
buddy's version.

**Limits**

- The phone must be **unlocked** and the Play Store signed in; **free or already-owned apps only**.
- The variant is **this phone's**: Play chooses the splits for its ABI, density and language. An APK
  for another phone or a different Android is not what this fetches.
- **Play's screen changes.** The automatic tap depends on the Install button's label in the table
  above. If the page is not recognised (a new layout, another language, a button that does not react
  to three taps) buddy says **"Please tap Install on the phone yourself"** and carries on when the
  app appears (5 minutes); it taps nothing more. It never guesses a button.
- The download's progress is shown only when the store's page shows a percentage.
- Fetching an app is between you and the store's terms; you are responsible for complying with them
  (and with the app's licence).
- A leftover note can only be answered while the phone is connected.
