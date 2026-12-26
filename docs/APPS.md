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

> **Beta.** The Play Store page rules are unverified on real phones, and buddy asks you to tap
> Install yourself whenever it is unsure. The window says **Fetch APK (Beta)**.

**Fetch APK…** (Apps tab) takes an app that is **not on the phone** from Google Play, *through the
connected phone*, and saves its APK files on this computer for later analysis. Buddy never launches
the app, and it does not stay on the phone. Enter a package name (`com.example.app`) or a Play link
(`https://play.google.com/store/apps/details?id=com.example.app`), one per line for several (done one
after another), choose the folder, optionally also a single `.apks` file, press **Fetch**. The phone
must be unlocked and the Play Store signed in; where buddy cannot prove which screen it sees, you tap
Install on the phone yourself (below).

> **The screen tables are unverified.** The button words (22 languages), the resource ids and the
> layout rules in `src/playstore.rs` (`LANGS`, `LAYOUT`) were written without a real Play Store to
> check against, and the test fixtures (`tests/fixtures/play/`) are hand-written to the shape of
> `uiautomator dump`, not captured from a device. The same goes for the `dumpsys` shapes of Android
> 10 to 15 that the page proof reads (hand-written fixtures). Expect that on some phones buddy does
> not recognise the page and asks you to tap Install (it then taps nothing). To fix a table: turn on
> **Debug: save the structure of the store's screens** in the Fetch window, run one fetch, open the
> saved `buddy-fetch-debug/dumps-…/*.xml` files and send them with the phone model, Android version,
> Play Store version and language in a bug report. The saved file keeps the nesting, classes,
> packages, resource ids, bounds and flags of the **store's** screens only; **every text and
> description is replaced by `<redacted>` unless it is exactly one of buddy's own labels** (Install,
> Open, and so on, in the table languages), and the home screen, the lock screen and other apps'
> screens are never saved. It is still the shape of a screen, with the package names on it: read it
> before you send it. (So a label in a language the table does not have can not be seen in it: say
> the button's words in the report.)

**What buddy does on the phone**

1. **Checks:** the phone answers; the Play Store (`com.android.vending`) is there; the app is not
   installed for any user (if it is, only **Export APK** is offered - a plain pull of its APKs, no
   install, no uninstall, and an app that was on the phone is never removed); the screen is on and
   **not locked** - if it is, buddy says so and waits (2 minutes), then stops. It never wakes,
   unlocks or bypasses a lock screen and handles no PIN, password or account.
2. Starts clean: Home, then the store's page in a new task: `am start -a
   android.intent.action.VIEW -d market://details?id=PKG -p com.android.vending
   --activity-clear-task` (`am start` itself adds the new-task flag).
3. **Checks the page before any tap - and what that proof is.** The proof is five things: (1) the
   **launch intent**: the store's activity is the resumed one and its intent names exactly this package
   (`dumpsys activity activities`; exactly one resumed activity, running as the phone's current user -
   several displays or windows, a work profile's store or an unreadable shape are no proof); (2) the
   **focus**: the store's window has it (`dumpsys window windows`), read once more right before the
   tap and once more right after it (a focus that moved ends the job); (3) a **stable button**: two
   looks (`uiautomator dump`) a moment apart, each inside the same proof, show the same free Install
   button - a clickable, enabled node of the store whose whole label is "Install", in the **header** of
   the page (below the title and close to it), in no list or carousel inside the page's own, near no
   "Sponsored" / "Ad" marker, and the title is not the previous app's; (4) a **not-installed
   re-check** right before the tap (and a phone's clock and package list taken then); (5) a
   **post-install check**: after the tap buddy watches for ANY new package, and the pulled base APK's
   own manifest is read and must name the requested package (if it can not be read, the files are
   exported into a folder named `UNVERIFIED-...` with a warning, `info.json` says
   `"package_verified": false` and does not call them the requested package; the uninstall still
   follows the normal rules below).
   - **What this is not:** it is not a reading of the page's identity from the screen. The intent says
     where the store was *sent*; nothing compares the drawn page with the requested app (the app's
     name is only known after the install, and buddy does not read app labels). A store that redirects
     the link to a successor app, or a page changed by a tap or an interstitial after the launch, can
     still show a free Install of **another** app. That is why (5) exists: a package that the store
     installed after buddy's tap and that is not the requested one is **reported** in the result and
     the job log as "also installed during this fetch: PKG (installer, time)", **journaled and KEPT on
     the phone** - buddy does not remove it. It can be a dependency the store installs together with
     the app, a download you queued, a restore, or the result of a redirect: buddy can not tell which.
     Only the **requested** package is ever removed by the job. The result window offers **Remove**
     and **Keep** for each such package; Remove applies the same checks as a leftover (the store is
     the installer, the install is at or after the tap, this phone's identity) and removes for the
     current user only. If the requested package **never appears** and exactly one other package
     appeared right after the tap (a likely redirect), the job says **LIKELY REDIRECT** and asks the
     same way; it never removes it silently and never exports it as the requested app. The package
     list taken before the tap is trusted only when `pm` ended with status 0 and two reads agree; an
     empty, failed, cut-off or unstable list means there is **no snapshot**, the log says so, and no
     conclusion about other packages is drawn at all (the requested package's own logic still runs).
     A package that was **not** installed by the store is left alone and logged. A human using the phone in the moment between
     the last look and the tap can still race it; the focus checks and (5) are the net.
   - Two such buttons are not decided by a guess: only one with the store's primary id is taken. Every
     tap is in the job log with the node (label, class, resource id, bounds).
   - **Never pressed, and the job stops with nothing done:** a price (a paid app, not owned: buddy
     never buys), Open/Uninstall, Update, "not compatible", "not available in your country", a
     sign-in prompt, an age or parental check, a payment sheet, a permission or system dialog, the
     lock screen, another app on top, another app's page. Phrases are matched as **whole words**
     (an app that says "transparent" is not a parental check).
   - After the tap **one** confirmation sheet may be answered - a lone "Got it" / "Continue" button
     in a dialog or sheet of the store, under the same proof as the Install (the store's record must
     still name this package: a missing intent is a refusal), on a screen that shows no price, payment,
     sign-in, age or permission text. **Every** text of the screen, clickable or not, is scanned: a
     digit with a currency sign or code, or a word of a trial, subscription, price, billing or
     purchase (all the table languages) anywhere on the screen or in the sheet means **refuse, never
     tap**. A second sheet, or anything else: stop.
   - If the Install button is still shown after the tap, only **that same button** is pressed
     again (up to 3 taps), after the same proof. Any other Install on the screen (a sponsored one,
     "similar apps") is never pressed.
4. Waits for the package (`pm path`), with the store's percentage when its page shows one, a timeout
   (15 minutes) and **Cancel**. This wait needs no screen: if the phone locks meanwhile, buddy keeps
   waiting, pulls and uninstalls all the same. A cancel or an error presses Home, **force-stops the
   Play Store** (`am force-stop com.android.vending`, which ends its download - and any other
   download or update the store is running at that moment), looks once more for a late arrival and
   uninstalls it.
5. Pulls all APKs (base and splits), each checked against the phone's SHA-256, then **uninstalls**
   the app for the phone's **current (foreground) user only** (`pm uninstall --user N`) - copies of
   other users and work profiles are never touched: the result names them ("also exists for
   user/profile 10: left alone") - only if (a) buddy tapped (or asked you to), (b) Android names
   the Play Store as the app's installer, and (c) the app's install time (`firstInstallTime`, the
   phone's own clock) is **not before the phone's clock as buddy read it right before the tap** - checks
   it is gone and returns to the home screen. An app that does not pass (installed by something else, or
   before the tap) is exported if it is there, and left on the phone with a warning. When the
   refusal is about the time (the install looks older than the tap - which a phone clock that was set
   back also causes - or the time can not be read), the pending note **stays** and the next connect
   asks; a note is never cleared while buddy's own install can not be excluded. **What this can not
   tell apart:** if you install the same app through the Play Store by hand while buddy waits, it
   looks exactly like buddy's own install and is treated as buddy's (buddy asked for an install of
   that app; the check that it was not on the phone runs right before the tap, not after).

**If buddy would not press anything:** the job ends with the reason. Below the rows the window offers
**Continue anyway - I tap Install myself**: buddy opens the store's page, taps nothing at all, waits
5 minutes for the app to appear, then pulls it and removes it as above. Use it when the refusal is
wrong (a label buddy misreads as a price or as "installed"); do not use it for an app that costs
money. The same way is taken automatically when the page can't be proved and no refusal applies.

**What the fetch leaves on your Google account.** The install and the uninstall are recorded by
Google: the app appears in the account's library ("Apps and devices"), in its install history and in
the list of the phone's installs, and Play Protect may scan the app and send it to Google. Fetching
changes the account's state; it is not invisible, and the store's terms may not allow automated use:
you are responsible for complying with them (and with the app's licence).

**Safety**

- **Buddy never launches the app:** it sends no intent to it (no `am start`, `monkey`, broadcast) and
  no `pm` command of it other than reading and the uninstall. Android keeps a freshly installed app in
  the "stopped" state until something starts it, but buddy cannot promise nothing else on the phone
  ever does: another app, a system component or the store itself can start a stopped app's process (a
  bound service, a provider, a sync adapter, an OEM component).
- **Cleanup in every error path and on Cancel:** a failed pull, a full disk, a timeout, a sheet that
  stops the job - the uninstall runs all the same (for an install that is buddy's, see above). If it
  cannot be removed, the message says so loudly and the APKs pulled so far are still exported. If the
  export itself cannot be written after the uninstall, the pulled APKs are kept in the hidden
  `.buddy-fetch-…` folder next to it.
- **A pending note** (`fetch-pending.json` beside the settings) is written *before* the first tap and
  cleared after the verified uninstall. It names the phone by its serial **and** its Android ID, so
  two phones with the same serial do not mix up notes (buddy never clears another phone's note), and
  it is updated under a lock, so two phones or two buddy windows lose no entry. It also holds the
  phone's clock at the tap and the installed version. A damaged file is never read as empty and
  silently replaced: it is moved to `fetch-pending.json.corrupt` (the first free `.corrupt.N`) and you
  are told; if it can **not** be moved aside, it is not written over at all and **no fetch starts**
  until you move or fix it. Unreadable entries in an otherwise good file are copied whole to a
  `.corrupt.N` once, right before they are dropped from the file, never without a word. If buddy dies in between, the next
  time that phone connects it asks: **Remove it from the phone** or **Keep it**. **Remove** applies the
  same checks as the job: the same phone (Android ID), installed by the Play Store, not before the
  recorded tap, the recorded version. If any fails it says **"This looks like a different install"**,
  removes nothing, and offers a second, separate button (**Remove it anyway - it is not mine**).
  That button needs the phone's identity (Android ID) to be known on both sides and equal; if it is
  not, nothing is removed and a **third**, explicit button names the uncertainty (**I understand the
  phone's identity is unconfirmed - remove it anyway**). Every removal is for the current user only.
- The screen dump file on the phone (`/data/local/tmp/buddy-fetch-ui.xml`) is deleted after each read
  and at the job's start and end, and buddy never writes the dump's text to its log (it can hold your
  account's name or address). `info.json` is written whole (a temporary file renamed); a hidden
  `.buddy-fetch-…` staging folder left by an earlier run is named in the log and never deleted.
- A quit while a fetch runs asks first.
- Never: purchases, lock bypass, credentials, a Play protocol. The tap is the only thing that makes
  the store install.

**What you get:** `PKG-VERSIONNAME-VERSIONCODE/` with `base.apk` and the splits, `info.json`, and
with the option `PKG-VERSIONNAME-VERSIONCODE.apks` (a stored ZIP of the same files, a plain ZIP: not
checked against any particular split-installer tool; no ZIP is made, with a note, for files over 4
GiB). Long package names are cut (with a short hash) and a name that Windows keeps for devices (`con`,
`nul`, `com1`...) gets a leading `_`. `info.json`: package, version name and code, size and SHA-256 of
each file, the **signing certificate SHA-256** (read by buddy from the base APK's APK Signature Scheme
v2/v3 block - not from the phone; `null` and the reason for an APK with a v1 signature only), the
installer (`pm list packages -i`), what the variant was built for (model, device, Android and API
level, ABIs, density, locale), the times and buddy's version.

**Limits**

- The phone must be **unlocked** for the tap phase and the Play Store signed in; **free or
  already-owned apps only**.
- The variant is **this phone's**: Play chooses the splits for its ABI, density and language. An APK
  for another phone or a different Android is not what this fetches.
- **Play's screen changes**, and the tables are unverified (see the box above). When a page is not
  proved (a new layout, a language not in the table, a button that does not react to three taps) buddy
  says **"Please tap Install on the phone yourself"** and carries on when the app appears (5 minutes);
  it taps nothing more. Where it presses, it presses only what the page proof and the tables both
  allow; where either is missing it presses nothing.
- The download's progress is shown only when the store's page shows a percentage.
- A leftover note can only be answered while the phone is connected.
