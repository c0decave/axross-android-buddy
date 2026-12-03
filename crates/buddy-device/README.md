# axross-buddy-device

Typed operations on one Android device bound to its ADB transport: files, packages, logcat, properties, device info.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-device` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_device`:

```toml
[dependencies]
axross-buddy-device = "0.1"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

Licence: Apache-2.0 (LICENSE).
