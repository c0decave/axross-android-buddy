//! The sealed adb relay, the computer's side (companion docs/PROTOCOL.md
//! section 14; the design is in docs/PHONE-NETWORK.md "The sealed relay").
//!
//! One TCP connection of the adb server is carried through the sealed
//! channel to the phone's own adbd. This module is the relay core:
//!
//! - [`codec`]: the frames, strictly;
//! - [`mux`]: streams, credit, late frames, liveness - no sockets, no clock;
//! - [`enable`]: the `relay.enable` request and answer;
//! - [`end`]: why a relay ended, and the rule about reconnecting;
//!
//! The gate, the supervisor and the UI that use it are not here.

pub mod codec;
pub mod enable;
pub mod end;
pub mod mux;
