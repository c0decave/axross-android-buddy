//! The modem: AT commands to a phone's modem and to modems on this
//! computer, the research catalog they come from, and what a phone says
//! about its radio without root.
//!
//! - [`link`]: a byte link to an AT interpreter, and its two real kinds:
//!   [`phone`] (a Pixel 6-8's `/dev/umts_router` through `su`, a relay run
//!   with the phone's own shell - nothing installed) and [`serial`] (ports
//!   of this computer: a phone in modem mode, USB LTE/5G modems).
//! - [`frame`]: one command at a time, its final result code found
//!   (`OK`, `ERROR`, `+CME ERROR`, ...), total and idle deadlines,
//!   unsolicited result codes kept apart - the research tool's rules.
//! - [`catalog`]: the research tool's catalog of 1,269 commands, embedded,
//!   with search, categories, profiles and a user's own file; [`risk`]: the
//!   classes and the gate every command passes, identity writers refused.
//! - [`mask`], [`parse`], [`telephony`], [`sms`], [`ussd`], [`vendor`],
//!   [`support`], [`pixel`], [`devinfo`]: identifiers masked, responses read, the
//!   radio's state from `dumpsys`, PDUs, presets, the Pixel model table and a
//!   read-only devinfo report.
//!
//! Nothing here touches the window: the program calls it from workers.

pub mod catalog;
pub mod devinfo;
pub mod frame;
pub mod link;
pub mod mask;
pub mod parse;
pub mod phone;
pub mod pixel;
pub mod risk;
pub mod serial;
pub mod sms;
pub mod support;
pub mod telephony;
pub mod ussd;
pub mod vendor;

pub use catalog::{Catalog, Entry};
pub use frame::{AtSession, Response, Status};
pub use link::{Link, LinkError};
pub use risk::{Gate, Risk};
