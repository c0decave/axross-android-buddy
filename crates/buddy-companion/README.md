# axross-buddy-companion

The axross companion's protocol 2 (revision 3) on the computer's side: frames, the mutual HMAC handshake, sessions, the screen stream and input.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-companion` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_companion`:

```toml
[dependencies]
axross-buddy-companion = "0.1"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

Licence: Apache-2.0 (LICENSE).
