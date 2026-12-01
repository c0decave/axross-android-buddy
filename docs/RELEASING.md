# Releasing axross-android-buddy

Back to the [README](../README.md).

A release is built by CI and signed by the maintainer: the signing key
never goes to CI, into a repository or into a package. (The flow is
axross-amp's, `docs/RELEASING.md` there; review 4, N4-M3.)

## What a release is

On a tag `vX.Y.Z`, `.github/workflows/release.yml`:

1. checks that the tag, `Cargo.toml` (the workspace's version, which
   every crate takes) and a `## X.Y.Z - DATE` section of `CHANGELOG.md`
   name one version;
2. runs `ci.yml` in full: the supply-chain gate, the GUI-thread check,
   the **release gate** (the companion release the live view needs is
   pinned - `crates/buddy-companion/src/setup.rs`, `NEEDED_RELEASE` and
   `PINNED`) and the tests on Linux, macOS and Windows;
3. builds with `--features release` (which refuses to compile without
   that pin):
   - **Linux x86_64** in AlmaLinux 9, checked to need no glibc newer than
     2.34 (`scripts/glibc_floor.py`): `axross-android-buddy-X.Y.Z-linux-x86_64.tar.gz`;
   - **macOS**, one universal binary (arm64 and x86_64, `lipo`):
     `…-macos-universal.tar.gz` and `…-macos-universal.dmg`
     (`axross-android-buddy.app`);
   - **Windows x64**, checked to be a GUI program
     (`scripts/pe_subsystem.py`): `…-windows-x64.zip` and `…-windows-x64.exe`;

   every archive with `LICENSE`, its platform's third-party licences as
   `THIRD_PARTY_LICENSES.md` (the checked-in list, checked against
   `Cargo.lock` for that platform), the README, SECURITY.md and the
   CHANGELOG (`scripts/pack_release.sh`, `scripts/build_macos_app.sh`);
4. writes `SHA256SUMS`, attests every file's provenance (GitHub's SLSA
   attestation) and makes a **draft** release with the CHANGELOG's
   section as its notes.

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
  pinned there. None is pinned yet: pinning one is part of the first
  release.
- Rotating: pin the new key beside the old one, sign with the new one,
  drop the old line once no one checks against it any more.

## Steps

1. The version in `Cargo.toml` (`[workspace.package]`), a
   `## X.Y.Z - DATE` section in `CHANGELOG.md` (replace "unreleased" with
   the date); the companion release the live view needs pinned
   (`BUDDY_RELEASE_GATE=1 cargo test --test release_gate` and
   `cargo check --release --features release` pass); the tests, clippy,
   `scripts/check_gui_thread.py`, the supply-chain gate and the three
   licence lists pass; the not-public check of the tree to be pushed
   passes.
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

`scripts/sign_release.py self-test` checks the signing code with keys
made in memory (no key file is read).

## Checking a release (anyone)

```sh
scripts/sign_release.py verify SHA256SUMS   # SHA256SUMS.sig beside it
sha256sum -c SHA256SUMS                     # in the folder of the files
gh attestation verify FILE --repo c0decave/axross-android-buddy
```

## The companion

The companion app (axross-android-companion) is released from its own
repository (its `release.yml`: a signed APK on a `vX.Y.Z` tag). The buddy
pins the companion release it needs by SHA-256 (`setup.rs`); a buddy
release waits for that companion release and its pin.
