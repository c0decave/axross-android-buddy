# axross-buddy-media

The screen stream's pictures: decoders behind one trait (JPEG now, H.264 later) and an MJPEG AVI writer for recordings.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-media` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_media`:

```toml
[dependencies]
axross-buddy-media = "0.1"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

Licence: Apache-2.0 (LICENSE).
