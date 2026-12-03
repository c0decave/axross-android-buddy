# axross-buddy-adb

The ADB server's host protocol (smart sockets, shell v2, exec, sync), with deadlines and cancellation on every call.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-adb` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_adb`:

```toml
[dependencies]
axross-buddy-adb = "0.1"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

Licence: Apache-2.0 (LICENSE).
