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
//! - [`listener`] and [`peer`]: the localhost listener the adb server
//!   connects to, and who may connect;
//! - [`carrier`]: the relay over the companion's sealed session
//!   (`relay.enable`, inner kind 0x10, `session.closing`);
//! - [`host`]: the runtime (threads and sockets) around a [`mux::Mux`] and a
//!   [`host::Carrier`].
//! - [`supervisor`]: the state of one phone's relay and the steps that
//!   bring it up, which the program and the tests' harness share.
//!
//! The UI is the program's.

pub mod carrier;
pub mod codec;
pub mod enable;
pub mod end;
pub mod host;
pub mod listener;
pub mod mux;
pub mod peer;
// (each system uses its own readers; all are built and tested everywhere)
#[allow(dead_code)]
mod peer_tables;
pub mod sock;
pub mod supervisor;
