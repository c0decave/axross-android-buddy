//! The sealed adb relay, the computer's side (companion docs/PROTOCOL.md
//! section 14; the design is in docs/PHONE-NETWORK.md "The sealed relay").
//!
//! One TCP connection of the adb server is carried through the sealed
//! channel to the phone's own adbd. This module is the relay core:
//!
//! - [`codec`]: the frames, strictly;
//! - [`mux`]: streams, credit, late frames, liveness - no sockets, no clock;
//!
//! The gate, the supervisor and the UI that use it are not here.

pub mod codec;
pub mod mux;
