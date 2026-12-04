# axross-buddy-modem

The modem: AT commands to a Google Pixel's Shannon modem (`/dev/umts_router`,
reached through `su` with a relay of the phone's own shell - nothing installed)
and to modems on serial ports of this computer; the embedded research catalog
of 1,269 AT commands with its risk classes and the gate every command passes
(identity writers, raw NV writes and the factory-mode switch are refused in
every mode); Pixel model detection (Tensor G1-G4 with a Samsung Exynos modem,
Tensor G5 with a MediaTek modem, the Qualcomm Pixels); response parsers, SMS
PDUs, USSD, the radio's state without root and a read-only devinfo report.

A part of [axross-android-buddy](https://github.com/c0decave/axross-android-buddy)
(`crates/buddy-modem` there), published so that `cargo install axross-android-buddy`
builds. In Rust it is `buddy_modem`:

```toml
[dependencies]
axross-buddy-modem = "0.2"
```

Its API follows the program's needs and may change in any release; it is
versioned with the program (one version for all of its crates). Its tests
are in the repository, not in this package.

The AT catalog (`data/at-catalog.tsv.deflate`, provenance in `data/SOURCE`)
and the devinfo parser come from the author's Pixel modem research
(pixel-at-tool; lexipwn NG, a fork of Luxferre's Lexipwn, Unlicense).

Licence: Apache-2.0 (LICENSE).
