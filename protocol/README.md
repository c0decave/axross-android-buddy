# protocol/

Shared test vectors of the companion's protocol, mirrored byte for byte from
the companion's repository (`protocol/fixtures/`). The Rust tests of
`crates/buddy-companion` read them from here; the companion's JVM tests read
the same files from its own `protocol/`. A change to a vector is a change to
the protocol: it is made in both repositories in the same step.

`fixtures/relay.json` (the sealed adb relay, companion docs/PROTOCOL.md
section 14) is mirrored from the companion's branch `relay` at 774d9cf (docs/PROTOCOL.md sections 13 and 14 of that commit). It is
read by `crates/buddy-companion/tests/relay_conformance.rs`: every frame, every
must-refuse case, every stateful script (run against the phone's role of the
stream machine), every `relay.enable` case and the end reasons. To update it,
copy the companion's file byte for byte and run that test: a change of a vector
is a change of the protocol and is made in both repositories in one step.

`fixtures/fingerprint.json` (section 13, "The fingerprint"; the string the
phone shows for a key) is mirrored from the same commit. `relay_conformance.rs`
reads it too (`secure::fingerprint_display`).
