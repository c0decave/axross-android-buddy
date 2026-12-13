# Packaging axross-android-buddy

For distributions (Debian, Fedora, Arch, openSUSE, nixpkgs) that build the
program from source. Our own releases are built by
`.github/workflows/release.yml` ([docs/RELEASING.md](docs/RELEASING.md)).

## Licence

- Apache-2.0: [LICENSE](LICENSE) is the verbatim licence text (in every
  crate of the workspace too), the copyright line is in [NOTICE](NOTICE).
- The crates linked in, per platform: [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)
  (Linux), `THIRD_PARTY_LICENSES-macos.md`, `THIRD_PARTY_LICENSES-windows.md`.
- `assets/fonts/`: Atkinson Hyperlegible Mono and Host Grotesk, OFL-1.1,
  compiled into the binary (`src/fonts.rs`), their licences beside them.

## Build

```sh
cargo build --release --locked --no-default-features --features net
# target/release/axross-android-buddy
```

- **Rust**: 1.99 or later (`rust-version`). `rust-toolchain.toml` pins the
  version CI and our releases use; a distribution's build may ignore it.
- **crates.io**: the program is `axross-android-buddy`, its workspace crates
  are `axross-buddy-{adb,cert,companion,device,fastboot,media,messages,modem,rt}`,
  each with LICENSE, NOTICE and README. `buddy-fake` (the tests' fake phone)
  is not published.
- **Version floors**: the `Cargo.toml` requirements are the lowest versions
  checked to build and pass the tests (where Debian or Fedora ship an older
  patch level than our lock: log 0.4.34, libc 0.2.186, icu_normalizer 2.2,
  dirs 6 or 7). `Cargo.lock` holds the versions our releases are built and
  reviewed with.
- **Build-time libraries**: ALSA (`libasound2-dev` / `alsa-lib-devel`, through
  cpal) and `pkg-config`. Everything else is Rust.
- **Run-time libraries** (loaded by name, not linked): libxkbcommon,
  libwayland-client or libX11/libxcb/libXcursor/libXi, and Vulkan or OpenGL
  (wgpu). A package should depend on them. `adb` (Android platform-tools) is
  needed to talk to a phone; `fastboot` for the Boot and root tab.

## Features: network and updates

| Feature | Default | What |
|---|---|---|
| `net` | on | The companion's download from its GitHub release, Cisco's OpenH264 binary and the ADB helpers, each on an explicit click only and checked against pinned SHA-256s. Without it the program has no network code at all. |
| `updater` | on | Updates of the program from its own GitHub releases (… menu → Check for updates; the daily check only with consent). Needs `net`. |
| `release` | off | Our release builds: refuses to compile while the companion release is not pinned. Not for distributions. |

- **Distribution builds**: `--no-default-features --features net` (no
  self-update; the companion can still be fetched on a click), or
  `--no-default-features` (no network at all).
- **Or** keep the default features and install
  `/etc/axross-android-buddy/no-update-check` (an empty file): the program
  then never looks for or installs updates and says to update with the
  package manager.
- Our own release binaries keep both features on, as today.

## Install

| File | Goes to |
|---|---|
| `target/release/axross-android-buddy` | `/usr/bin/` |
| `packaging/axross-android-buddy.desktop` | `/usr/share/applications/` |
| `packaging/axross-android-buddy.png` (256×256) | `/usr/share/icons/hicolor/256x256/apps/axross-android-buddy.png` |
| `packaging/linux/io.github.c0decave.axross-android-buddy.metainfo.xml` | `/usr/share/metainfo/` |
| `packaging/linux/axross-android-buddy.1` | `/usr/share/man/man1/` |
| `LICENSE`, `NOTICE`, `THIRD_PARTY_LICENSES.md` | the package's doc/licence folder |
| the companion APK (optional) | `/usr/share/axross-android-buddy/` |

```sh
install -Dm755 target/release/axross-android-buddy "$DESTDIR/usr/bin/axross-android-buddy"
install -Dm644 packaging/axross-android-buddy.desktop "$DESTDIR/usr/share/applications/axross-android-buddy.desktop"
install -Dm644 packaging/axross-android-buddy.png "$DESTDIR/usr/share/icons/hicolor/256x256/apps/axross-android-buddy.png"
install -Dm644 packaging/linux/io.github.c0decave.axross-android-buddy.metainfo.xml "$DESTDIR/usr/share/metainfo/io.github.c0decave.axross-android-buddy.metainfo.xml"
install -Dm644 packaging/linux/axross-android-buddy.1 "$DESTDIR/usr/share/man/man1/axross-android-buddy.1"
```

- **Checks**: `appstreamcli validate --no-net packaging/linux/*.metainfo.xml`,
  `desktop-file-validate packaging/axross-android-buddy.desktop`.
  `tests/release_gate.rs` checks the metainfo names the crate's version, the
  desktop entry's icon exists and the man page has every `--help` option.
- **The companion APK**: the program looks for it beside itself, in
  `../share/axross-android-buddy/` and in `$BUDDY_COMPANION_APK_DIR`, and
  installs it on a phone only if its SHA-256 is the release it pins
  (`crates/buddy-companion/src/setup.rs`). It is an Android binary built in
  [axross-android-companion](https://github.com/c0decave/axross-android-companion)'s
  CI; a distribution that cannot ship it leaves it out, and the user gets it
  on a click (`net`) or by hand.

## Tests

```sh
cargo fetch --locked                                    # once, with network
cargo test --workspace --locked --offline               # no network, no phone, no GPU needed
BUDDY_TEST_NO_DISPLAY=1 cargo test --workspace --locked --offline   # also without the X client libraries
```

- **No network**: every test talks to the fake ADB server, fake companion and
  fake fastboot of `crates/buddy-fake` on 127.0.0.1 (loopback must be up).
- **No phone**: nothing needs `adb` or a device.
- **No GPU**: `tests/theme_snapshots.rs` renders the themes with wgpu where an
  adapter exists and passes without one (unless `BUDDY_REQUIRE_GPU=1`, as in
  CI). `tests/openh264_real.rs` runs only with `BUDDY_OPENH264_BZ2` set.
- **No display**: `tests/detach.rs` starts the real program under a
  pseudo-terminal against a silent fake X server; two of its tests need the
  X client libraries (libX11, libxcb) and are skipped with
  `BUDDY_TEST_NO_DISPLAY=1`. The tests need `/dev/ptmx`.
- **Tools**: `tests/release_gate.rs` runs `bash`, `tar` and `python3` on the
  packing scripts; it reads `.github/` and `scripts/`, so it needs the git
  tree (a GitHub source archive has them; the crates.io packages carry no
  tests).
- **Time budgets**: the GUI tests measure a frame's CPU time against hostile
  fake phones (the window must never hang). They are sized for a loaded CI
  runner; a very slow builder may need `--test-threads=1`.

## Reproducible builds

- `Cargo.lock` is committed; build with `--locked`.
- No build-time timestamps or paths are compiled in; `build.rs` only links the
  Windows icon.
- The release profile is `lto = "thin"`, `codegen-units = 1`, `strip = true`,
  `panic = "unwind"` (the job runtime relies on catching a worker's panic:
  keep `unwind`).

## Proposals (not done)

- `native-roots`: rustls with the system's CA store (rustls-native-certs)
  instead of the bundled webpki-roots, which Debian does not package.
- The system's OpenH264 (Fedora's `openh264`, Debian's `libopenh264`) as an
  alternative to Cisco's pinned download: changes what is loaded, so it
  needs its own review.
- The hicolor icon set at more sizes and a reverse-DNS desktop id
  (`io.github.c0decave.axross-android-buddy.desktop`, as the metainfo's id),
  together with the window's app id.
- The release archives (Linux tarball, Windows zip) carrying NOTICE, the
  metainfo and the man page (the Windows zip is made in the release workflow).
- AppStream and desktop-file validation in CI (`appstreamcli`,
  `desktop-file-validate` from the runner's apt).
