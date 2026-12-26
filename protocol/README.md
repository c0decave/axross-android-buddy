# protocol/

Shared test vectors of the companion's protocol, mirrored byte for byte from
the companion's repository (`protocol/fixtures/`). The Rust tests of
`crates/buddy-companion` read them from here; the companion's JVM tests read
the same files from its own `protocol/`. A change to a vector is a change to
the protocol: it is made in both repositories in the same step.
