# axross-buddy-rt

The program's small runtime on std threads: hierarchical cancel, an injectable clock, latest-value cells, bounded pipes, ordered locks, registered threads, the job scheduler and its worker pool.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-rt` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_rt`:

```toml
[dependencies]
axross-buddy-rt = "0.1"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

Licence: Apache-2.0 (LICENSE).
