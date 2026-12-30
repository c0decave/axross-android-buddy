# Fetch APK from Google Play: design

Fetch APK takes an app **straight from Google Play, on this computer, without a phone**. The first
design (the Play Store page opened on the phone, Install tapped, the APK pulled, the app removed)
is gone: it needed taps and a phone. The design follows the axross file manager's Fetch App
(accepted there), in Rust, with no new crate.

## Flow

1. **Tool.** Google Play is reached through [apkeep](https://github.com/EFForg/apkeep) 1.1.0 (EFF,
   MIT), a pinned external program that buddy does not ship. *Install tool...* shows name, version,
   licence, size, URL and SHA-256 and downloads only after **Install**. The download is checked
   against the SHA-256 pinned in `src/apkeep.rs` (verified against GitHub's release digests) and
   stored in `<data>/axross-android-buddy/tools/` (mode 0700).
2. **Terms.** The ToS warning (below) is accepted once with a checkbox, and again when the pinned
   tool version changes.
3. **Sign in.** The user pastes the one-time `oauth_token` cookie (from
   `accounts.google.com/EmbeddedSetup`) or an AAS token they already have, plus the account's
   address. apkeep exchanges the cookie once for the AAS token; **only the AAS token and the
   address go into the system keyring** (the `buddy-cache` keyring: Secret Service, Credential
   Manager, Keychain). Without a usable keyring the token lives in memory until buddy ends and the
   page says so. The password is never asked for or stored.
4. **Fetch.** Package name or Play link (several, one after another), destination folder. Optional
   device profile: with a phone connected buddy reads its ABI, SDK level, density and locale
   (`getprop`, `wm density`: read only, nothing is installed, no tap) and picks the matching
   apkeep profile; without a phone the choices are the page's own. Everything runs on a worker
   with progress and Cancel.
5. **Check.** Every APK is verified (APK Signature Scheme v2/v3, the `buddy-cert` verifier), all
   parts must have one signer, the manifest's package name must be the asked one. The signer is
   pinned per package on first use (accepted explicitly), and a **changed** signer is refused until
   it is accepted. Names on disk come from buddy, never from the tool.
6. **Result.** `<dest>/google-play/PKG-VERSION+CODE/` with `base.apk`, `split_*.apk` and `info.json` (and, when asked,
   `PKG-VERSION+CODE.apks`). A second fetch of the same version with a *different* set of parts (another ABI profile)
   gets its own folder (`...-2`); the folder is reused only when every part's name, size and SHA-256 are the same.

*Export an installed app from the phone* stays, separately: Apps tab, **Export APK** (`pm path` and
a pull of base and splits; no install, no uninstall, no tap; USB, Wi-Fi or BT-PAN). The page links to it.

## Threat model

| Threat | What is done |
|---|---|
| A swapped or tampered tool | pinned SHA-256; folder owner/mode re-checked every run; Linux: the file is copied **while hashed** into a sealed `memfd` and that is executed (never the name); elsewhere a private 0700 copy hashed again |
| The token leaking | never on argv (stdin), never in the environment, never in a file, never in logs / crash.log / debug / clipboard / UI after entry; texts are scrubbed of the token shapes (`aas_et/`, `oauth2_4/`, `ya29.`) and of the values in use |
| A hostile tool output | strict parsing: exact success line and exit 0; only the file names apkeep makes are taken (regular files, no links, size limits); anything else deletes the staging folder |
| A tool that hangs or floods | minimal environment (private HOME), own process group, time limit, bounded output, Cancel kills the group; the group is also killed when the download's size passes the limit, when buddy quits (window or SIGTERM/SIGHUP/SIGINT of the command line), and, on Linux, when buddy is killed (`PR_SET_PDEATHSIG`); staging folders of dead runs (those whose owner lock nobody holds) are swept at the next start; the command line ends at once on a signal while it waits at a prompt, and on a second signal |
| A wrong app / a swapped signer | package name from the manifest, one signer, signer pin per package (TOFU, change refused) |
| Spending money, DRM | nothing is bought: apkeep's request for a paid app is refused by Google; copy protection is never touched |

Fail closed: a file that fails a check is deleted, nothing is kept half-checked.

**How the token travels.** apkeep 1.1.0 (source read at the tag): with `-e` and no `-t` it reads the
AAS token from **standard input**, and with neither it reads the address and then the token, one
line each. Buddy writes `address\ntoken\n` to the pipe for every download. The one-time cookie
exchange is the exception: apkeep takes `--oauth-token` only on the **command line** (no stdin, no
environment, no file), so for the few seconds of that call the cookie is visible in the process
list to other users of this computer. The tool is installed and verified *before* the cookie is
asked for, the process is stopped as soon as the AAS token is printed (30 s at most), and the
sign-in page says whether this computer has other users. Pasting an AAS token avoids it.

**Free only.** apkeep asks Google Play for the app with its *purchase* request (offer type 1); a paid
app is refused by Google (no delivery token), a free app is **added to the account's Play library**.
The page asks **app by app**: a list of the packages with one tick each, an app left unticked is not fetched,
and the question comes back at every fetch (it is not a setting that stays ticked). An app this account got
before (noted in the state file by an account tag, never the address) is not asked again; another account is
asked. The command line asks per invocation with `--add-to-library` (one package). There is no price pre-check.

## Where things are kept

- The tool: `<data>/axross-android-buddy/tools/apkeep-1.1.0` (0700 folder; `BUDDY_DATA_DIR` moves it).
- The token and the address: the system keyring, entries `play-aas-token` and `play-email` of the
  service `axross-android-buddy`. The terms answer and the signer pins: `fetch-play.json` beside
  buddy's settings (0600). Every change is made under a lock on what is in the file at that moment, with a
  decision time per pin: a window that was open longer never overwrites a newer pin and never brings a
  forgotten one back (a changed signer decided elsewhere meanwhile is refused with a message).
  **A damaged file** stays where it is and refuses every fetch, on every load, until you reset it (the page's
  *Reset the signer list*, which asks once more, or `fetch-apk --reset-state`, which asks on a terminal and needs `--yes` without one); a copy `fetch-play.json.damaged-N` is kept, nothing
  is deleted, and after the reset every app asks for its signer again.
- The command line is described in [APPS](APPS.md#fetch-apk); it shares every check above.

## What is not verified

- Google publishes no hash; the APK signature and the signer pin are the checks.
- A v1-only (JAR-signed) APK and an RSA key shorter than 2048 bits are refused (the verifier reads v2/v3; Play delivers v2+). A v3.1 block (a rotated signing key) is refused, and so is a v2 signature that says a v3 signature must be there when none is (stripping protection). The verifier is checked against a corpus of 16 real APKs kept outside the repository (the test does nothing without it).
- apkeep's profiles are fixed presets (`px_9a` arm64-v8a, `google_kiwi_x86_64`); the phone's SDK level and density are recorded in `info.json` but cannot be applied to the preset.
- Not run against the real Google Play without an account: the tests use a fake apkeep.

## ToS text (shown, with the box "I understand and use a separate account")

> Downloading apps this way breaks the terms of service of Google Play. Google may suspend or lock
> the account you use, including everything bought or stored with it (mail, photos, purchases). Use
> a separate account created only for this, with no payment method and no important data, never your
> main account. Buddy never stores your password; it keeps a Google token in your system keyring.
> Only free apps, or apps this account already owns, are downloaded, and buddy never removes copy
> protection. You are responsible for what you download and how you use it.

## Platforms

| System | apkeep 1.1.0 |
|---|---|
| Linux x86_64, aarch64 | yes (glibc 2.38 or newer; older glibc / musl: said, with the way out) |
| Windows x86_64 | yes |
| macOS | **no upstream build**: Fetch APK says so and points to *Export APK* on the Apps tab |
