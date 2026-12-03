# axross-buddy-fastboot

Fastboot through the platform's fastboot program: argv only, a process group, a journal; image checks, the typed-serial rules and identity checks before a change.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-fastboot` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_fastboot`:

```toml
[dependencies]
axross-buddy-fastboot = "0.1"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package; the package carries their
fake fastboot program (`fake-fastboot`: a phone in bootloader mode whose
state is a JSON file - it never runs a real fastboot).

Licence: Apache-2.0 (LICENSE).
