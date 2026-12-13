# Releasing axross-android-buddy

Back to the [README](../README.md).

A release is built by CI and signed by the maintainer: the signing key
never goes to CI, into a repository or into a package. (The flow is
axross-amp's, `docs/RELEASING.md` there; review 4, N4-M3.)

## What a release is

On a tag `vX.Y.Z`, `.github/workflows/release.yml`:

1. checks that the tag, `Cargo.toml` (the workspace's version, which
   every crate takes) and a dated `## X.Y.Z - YYYY-MM-DD` section of
   `CHANGELOG.md` name one version ("unreleased" is refused), and that
   `security/release-keys.txt` pins a signing key;
2. runs `ci.yml` in full: the supply-chain gate, the GUI-thread check,
   the **release gate** (the companion release the live view needs is
   pinned - `crates/buddy-companion/src/setup.rs`, `NEEDED_RELEASE` and
   `PINNED`) and the tests on Linux, macOS and Windows;
3. builds with `--features release` (which refuses to compile without
   that pin), with the Rust version `rust-toolchain.toml` pins (raised by
   hand, as a change of its own):
   - **Linux x86_64** in AlmaLinux 9 (the image's glibc checked to be
     2.34, as the `almalinux:9` tag could move), checked to need no glibc
     newer than 2.34 (`scripts/glibc_floor.py`): `axross-android-buddy-X.Y.Z-linux-x86_64.tar.gz`;
   - **macOS**, one universal binary (arm64 and x86_64, `lipo`):
     `…-macos-universal.tar.gz` and `…-macos-universal.dmg`
     (`axross-android-buddy.app`);
   - **Windows x64**, checked to be a GUI program
     (`scripts/pe_subsystem.py`) with the C runtime linked in
     (`.cargo/config.toml`; checked: no `VCRUNTIME140.dll`):
     `…-windows-x64.zip` (no bare `.exe`: the updater takes the archive,
     whose signed sum it checks, and the
     program goes with its licences);

   every archive with `LICENSE`, its platform's third-party licences as
   `THIRD_PARTY_LICENSES.md` (the checked-in list, checked against
   `Cargo.lock` for that platform), the README, SECURITY.md and the
   CHANGELOG (`scripts/pack_release.sh`, `scripts/build_macos_app.sh`);
4. writes `SHA256SUMS`, attests every file's provenance (GitHub's SLSA
   attestation) and makes a **draft** release with the CHANGELOG's
   section as its notes.

## Pinning the build image (optional, needs the network)

`almalinux:9` is used by its tag; its glibc is checked at every build. To
pin it by digest as well, look the digest up and write it into
`release.yml` as `container: almalinux:9@sha256:<digest>`:

```sh
skopeo inspect --raw docker://docker.io/library/almalinux:9 | sha256sum
# or: docker buildx imagetools inspect almalinux:9 --format '{{json .Manifest.Digest}}'
```

## The key

- An Ed25519 key, PEM (PKCS#8), mode 0600, in a folder of its own outside
  every checkout (mode 0700), of its own (not another project's). Back it
  up offline.
  Making one (Python with `cryptography`):

  ```sh
  install -d -m 0700 PATH && python3 -c 'import os,sys
  from cryptography.hazmat.primitives import serialization as s
  from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey as K
  p = sys.argv[1]; fd = os.open(p, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
  os.write(fd, K.generate().private_bytes(s.Encoding.PEM, s.PrivateFormat.PKCS8, s.NoEncryption()))' PATH/buddy-release-signing.pem
  ```

- Its public half is pinned in `security/release-keys.txt`:
  `scripts/sign_release.py pubkey --key PATH/buddy-release-signing.pem`
  prints the line to add. `sign_release.py` refuses a key that is not
  pinned there (`sign` takes no other pins file), and a tag is refused
  while none is pinned.
- Rotating: pin the new key beside the old one, sign with the new one,
  drop the old line once no one checks against it any more.

## Steps

1. The version in `Cargo.toml` (`[workspace.package]`), a
   `## X.Y.Z - YYYY-MM-DD` section in `CHANGELOG.md` (replace "unreleased"
   with the date: a tag is refused otherwise); the README's download table
   and the full README's status name X.Y.Z (`tests/release_gate.rs`
   checks both); the companion release the live view needs pinned
   (`BUDDY_RELEASE_GATE=1 cargo test --test release_gate` and
   `cargo check --release --features release` pass); the tests, clippy,
   `scripts/check_gui_thread.py`, the supply-chain gate and the three
   licence lists pass; the not-public check of the tree to be pushed
   passes.
   The README's pictures made again from this tree and committed:

   ```sh
   cargo run --example screenshots     # into docs/screenshots
   # (Linux without a GPU: VK_ICD_FILENAMES=<Mesa's lvp_icd json>)
   ```

   They show buddy-fake's demo phone only (invented names, a 555 number,
   a demo folder as `~/Pictures`); look at each picture before the commit
   - the window as this release draws it, nothing of this computer.
2. Tag `vX.Y.Z` and push the tag: the workflow runs the gates and tests
   again, builds, writes `SHA256SUMS` and the attestation, and makes the
   **draft** release.
3. On the maintainer's machine (Python 3 with `cryptography`, the GitHub
   CLI logged in):

   ```sh
   scripts/sign_release.py release vX.Y.Z --key PATH/buddy-release-signing.pem
   ```

   It downloads the draft's `SHA256SUMS`, checks every file of the draft
   against it (and that every entry has its file), refuses a key that is
   not pinned, signs, checks the signature and uploads `SHA256SUMS.sig`.
4. Look at the draft (the files, the notes), then publish it:
   `scripts/sign_release.py release vX.Y.Z --key … --publish` does steps 3
   and 4 in one, or `gh release edit vX.Y.Z --draft=false --latest`.
5. Once the GitHub release is out, crates.io, from the tag
   ([crates.io](#cratesio)):

   ```sh
   git checkout vX.Y.Z
   scripts/publish_crates.sh --dry-run     # packs and builds all twelve, uploads nothing
   scripts/publish_crates.sh               # publishes them, leaves first
   ```

`scripts/sign_release.py self-test` checks the signing code with keys
made in memory (no key file is read).

### A pre-release (X.Y.Z-<pre>, as 0.2.0-preview.1)

The same steps and the same gates, with the version `X.Y.Z-<pre>` in
`Cargo.toml`, the CHANGELOG (`## 0.2.0-preview.1 - YYYY-MM-DD`), the
READMEs and the tag `v0.2.0-preview.1`. The differences:

- `release.yml` makes the draft a GitHub **pre-release**;
  `sign_release.py release v0.2.0-preview.1 … --publish` publishes it as
  one (`--prerelease --latest=false`), never as the latest release.
- The program's updater never offers a pre-release (it reads
  `releases/latest`, which skips them, and refuses a pre-release tag), and
  a pre-release build counts as just below its X.Y.Z (`update::Version::
  of_build`): 0.2.0 is offered to 0.2.0-preview.1, 0.1.2 never is.
- The macOS bundle's versions are the numbers only (X.Y.Z); the DMG's name
  keeps the whole version.
- crates.io takes the version as it is (`=0.2.0-preview.1` between the
  crates); `cargo install` takes it only with `--version 0.2.0-preview.1`.

## crates.io

`cargo install --locked axross-android-buddy` builds the program from
crates.io. It needs the workspace's library crates there too, so each
release publishes twelve crates of one version:

| crate on crates.io | in Rust | folder |
|---|---|---|
| `axross-buddy-adb` | `buddy_adb` | `crates/buddy-adb` |
| `axross-buddy-media` | `buddy_media` | `crates/buddy-media` |
| `axross-buddy-fastboot` | `buddy_fastboot` | `crates/buddy-fastboot` |
| `axross-buddy-rt` | `buddy_rt` | `crates/buddy-rt` |
| `axross-buddy-term` | `buddy_term` | `crates/buddy-term` |
| `axross-buddy-device` | `buddy_device` | `crates/buddy-device` |
| `axross-buddy-companion` | `buddy_companion` | `crates/buddy-companion` |
| `axross-buddy-cert` | `buddy_cert` | `crates/buddy-cert` |
| `axross-buddy-messages` | `buddy_messages` | `crates/buddy-messages` |
| `axross-buddy-cache` | `buddy_cache` | `crates/buddy-cache` |
| `axross-buddy-modem` | `buddy_modem` | `crates/buddy-modem` |
| `axross-android-buddy` | (the program) | the repository's root |

- **Names.** The generic `buddy-<x>` names are left to others: the
  packages are `axross-buddy-<x>`, and each keeps its Rust name by
  `[lib] name = "buddy_<x>"`, so no code (and no test) names a package.
  `buddy-fake`, the tests' fake phones, is a dev-dependency only and
  `publish = false`; cargo leaves a path-only dev-dependency out of a
  package.
- **Versions.** The workspace's crates are `[workspace.dependencies]` in
  the root `Cargo.toml`: a path for the workspace and `version =
  "=X.Y.Z"` for crates.io. A new version changes `[workspace.package]`
  and these eleven lines (`tests/release_gate.rs` checks they agree).
- **What a package holds** (`include` in each `Cargo.toml`): the code,
  `README.md` and `LICENSE` (a copy of the root's - a symlink would be a
  text file in a Windows checkout; `tests/release_gate.rs` checks the
  copies are the same); the program adds the three third-party licence
  lists (cargo install builds on every platform), CHANGELOG.md and
  SECURITY.md. No tests, examples, pictures, docs, CI or packaging: cargo
  says so for each test it leaves out ("ignoring test ..."). The tests'
  fake fastboot program goes with `axross-buddy-fastboot` (a `[[bin]]` of
  that crate; `cargo install axross-android-buddy` installs only the
  program). No `homepage`: it would be the repository, which cargo calls
  redundant. Nothing a build reads lies outside a package (no build script;
  buddy-cert's `include_str!` file is in its `src/`, and the program's
  package carries `security/release-keys.txt`, the keys the updater
  compiles in - `tests/release_gate.rs` checks every `include_str!` /
  `include_bytes!` path is packed). Each package is well
  under 1 MB (the limit is 10 MB): `scripts/publish_crates.sh --dry-run`
  prints the sizes.
- **Features.** `cargo install` takes the default features: `net` (the
  companion's download on a click; the package carries no companion APK,
  so that is how a cargo install gets it) and `updater` (which tells a
  cargo install and does not replace it, below). `release` stays off: it
  only adds the compile-time check that the companion release the live
  view needs is pinned - the same program - and that check runs before
  every publish (step 1). `cargo install axross-android-buddy --features
  release` runs it too; `--no-default-features` builds it offline-only.
- **Order and waiting.** `scripts/publish_crates.sh` publishes the
  crates in the order above (each after the crates it depends on; it
  checks the order against `cargo metadata`), runs `cargo publish
  --locked -p NAME` for each - verified: cargo builds the packed crate,
  with its dependencies from crates.io - and waits until crates.io's
  index has the version before the next one. A crate already in the index
  is skipped: after a failed or unapproved upload, run it again. It
  refuses a dirty tree and a HEAD that is not the tag `vX.Y.Z`. Cargo's
  own token is used (`cargo login`, or `CARGO_REGISTRY_TOKEN`); the
  script reads no credentials.
- **Verified, not `--no-verify`.** axross-amp's first publishes used
  `--no-verify` because static.crates.io (where cargo downloads the
  dependencies of the packed crate) could not be reached from the
  sandbox. It can now, so every crate is verified. Before the first
  publish of a version its crates are not on crates.io yet; the dry run
  is `cargo publish --workspace --dry-run --locked` (cargo 1.90 and
  later), which packs all twelve and builds each against the others'
  packed `.crate` files (a local overlay of the registry) - so the dry
  run, too, builds every crate from its package.
- **In the sandbox** each upload to crates.io needs the host's approval
  (the Approvals click); the script waits on the index and can be run
  again.

### Updates of a cargo install

A program installed with `cargo install` is updated with cargo, never by
itself: the updater must not replace a binary in `~/.cargo/bin` (cargo's
own records, `.crates.toml`/`.crates2.json`, would no longer match it).
`src/update.rs` tells such an install apart (`Kind::Cargo`, as in
axross-amp) and its notice says "installed with cargo: update with
`cargo install --locked axross-android-buddy`" instead of offering
**Update**; a check by hand or the daily one still says a release is
out. `Install::detect_as` decides it after a distribution's marker and a
source tree (`target/debug`, `target/release`, a `CARGO_TARGET_DIR` with
cargo's `.cargo-lock`), before the release archives' kinds:

- **at build time** (`from_cargo_source`): a crate built from crates.io
  is compiled in cargo's registry folder, so `env!("CARGO_MANIFEST_DIR")`
  contains `/registry/src/` (`\registry\src\` on Windows); a `cargo
  install --git` build `/git/checkouts/`. A release build (the release
  workflow), a checkout and a distribution's build never do. This holds
  wherever the binary is put (`--root`, `CARGO_INSTALL_ROOT`, copied).
- **at run time** (`in_cargo_bin`): the program lies in `<…>/.cargo/bin`,
  `$CARGO_HOME/bin` or `$CARGO_INSTALL_ROOT/bin` - a `cargo install
  --path` from a checkout.

The `updater` feature stays a default feature for crates.io: this check,
not the feature, keeps a cargo install from replacing itself
(`a_cargo_install_is_updated_with_cargo` in `src/update.rs`).

## Checking a release (anyone)

```sh
scripts/sign_release.py verify SHA256SUMS   # SHA256SUMS.sig beside it
sha256sum -c SHA256SUMS                     # in the folder of the files
gh attestation verify FILE --repo c0decave/axross-android-buddy
```

## The companion

The companion app (axross-android-companion) is released from its own
repository (its `release.yml`: a signed APK and the phone audio's helper
jar on a `vX.Y.Z` tag, their `SHA256SUMS` signed with the companion
release key). The buddy pins the companion release it needs by SHA-256
(`setup.rs`: `NEEDED_RELEASE`, `PINNED`) and the helper jar
(`src/audio/helper.rs`: `PINNED`); a buddy release waits for that
companion release and both pins - `--features release` does not compile
without them.
