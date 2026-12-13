# axross-buddy-cache

The program's local cache: one SQLite file per phone, every row sealed with ChaCha20-Poly1305 under a key kept in the OS keyring (Secret Service, Credential Manager, Keychain), and the incremental sync of messages, contacts and calls. No keyring, no cache: a key is never written to disk.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-cache` there; the design is docs/CACHE.md), published so that
`cargo install axross-android-buddy` builds. In Rust it is `buddy_cache`:

```toml
[dependencies]
axross-buddy-cache = "0.3"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

Licence: Apache-2.0 (LICENSE).
