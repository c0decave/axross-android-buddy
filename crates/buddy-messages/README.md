# axross-buddy-messages

Messages and contacts through the axross companion: the durable outbox (written before a send, leased per send), client_ref dedupe, "?" for uncertain sends, "not sent" only on proof.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-messages` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_messages`:

```toml
[dependencies]
axross-buddy-messages = "0.1"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

Licence: Apache-2.0 (LICENSE).
