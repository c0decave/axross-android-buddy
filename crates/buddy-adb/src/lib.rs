//! The ADB server's host protocol, spoken directly: smart-socket requests to
//! the adb server on loopback, device services through
//! `host:transport-id:<id>` (never by serial alone: two phones with the same
//! serial stay two phones), the shell protocol v2, `exec:`, `sync:` and
//! `localabstract:` streams.
//!
//! Every call takes a [`Ctl`]: a wall-clock deadline and/or a stall limit and
//! a [`Cancel`] flag, checked after every read slice (at most 250 ms) and
//! every chunk. One TCP connection per service, as the adb server is built:
//! a timeout or a cancel closes that connection only (SPEC section 3.3).
//!
//! Nothing here may run on the GUI thread; [`guard`] enforces that in debug
//! builds.

pub mod conn;
pub mod ctl;
pub mod devices;
pub mod error;
pub mod gate;
pub mod guard;
pub mod host;
pub mod link;
pub mod live;
pub mod pty;
pub mod shell;
pub mod sideload;
pub mod sync;
pub mod text;
pub mod wifi;

pub use conn::Conn;
pub use ctl::{Cancel, Ctl};
pub use devices::{DeviceEntry, DeviceState, Transport};
pub use error::{AdbError, Result};
pub use host::{Adb, Features, RebootTarget, Server};
pub use shell::{ShellOutput, StreamKind};
pub use sync::{DirEntry, FileStat, Sync};
