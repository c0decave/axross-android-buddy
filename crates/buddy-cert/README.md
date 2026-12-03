# axross-buddy-cert

CA certificates for display: a minimal, bounded DER/X.509 reader (subject, issuer, validity, SHA-256, key), PEM, Android's subject-hash names; the phone's stores read over ADB.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-cert` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_cert`:

```toml
[dependencies]
axross-buddy-cert = "0.1"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

Licence: Apache-2.0 (LICENSE).
