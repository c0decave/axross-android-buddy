# axross-buddy-term

A VT/xterm terminal emulator without I/O: the parser, the primary and alternate screens with a scrollback of stable line ids, selection, search, and the key, mouse and paste encoders. axross-android-buddy's shell draws it; it has no dependency but unicode-width.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-term` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_term`:

```toml
[dependencies]
axross-buddy-term = "0.3"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates).

Licence: Apache-2.0 (LICENSE).
