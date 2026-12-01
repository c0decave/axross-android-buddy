//! Typed operations on one device, bound to its transport (SPEC section 4).
//! Commands are built from argv with [`cmd::Cmd`] - every argument quoted,
//! names checked against strict patterns - never from spliced text.

pub mod cmd;
pub mod files;
pub mod foldersync;
pub mod identity;
pub mod info;
pub mod logcat;
pub mod net;
pub mod packages;
pub mod preview;
pub mod transfer;

use std::time::Duration;

use buddy_adb::{Adb, Ctl, Features, Result, ShellOutput, Transport, shell};

pub use cmd::Cmd;

/// The cap for a command's output (a shell answer).
pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;
/// A short command's deadline.
pub const SHORT: Duration = Duration::from_secs(15);

/// One device: the server, the transport it is bound to, what it can do.
#[derive(Clone, Debug)]
pub struct Device {
    pub adb: Adb,
    pub t: Transport,
    pub features: Features,
}

impl Device {
    /// Binds to `t` and reads its features.
    pub fn open(adb: &Adb, t: &Transport, ctl: &Ctl) -> Result<Device> {
        let features = adb.features(t, ctl)?;
        Ok(Device {
            adb: adb.clone(),
            t: t.clone(),
            features,
        })
    }

    /// Runs a command; its output whatever the status.
    pub fn run(&self, cmd: &Cmd, ctl: &Ctl) -> Result<ShellOutput> {
        shell::run(
            &self.adb,
            &self.t,
            &self.features,
            cmd.bytes(),
            ctl,
            MAX_OUTPUT,
        )
    }

    /// Runs a command that must end with status 0.
    pub fn run_ok(&self, cmd: &Cmd, ctl: &Ctl) -> Result<ShellOutput> {
        self.run(cmd, ctl)?.ok()
    }

    /// A short command's stdout as text (status 0 required).
    pub fn text(&self, cmd: &Cmd) -> Result<String> {
        Ok(self.run_ok(cmd, &Ctl::timeout(SHORT))?.stdout_text())
    }

    /// Binary-clean output (`exec:`).
    pub fn exec(&self, cmd: &Cmd, ctl: &Ctl, max: usize) -> Result<Vec<u8>> {
        shell::exec(&self.adb, &self.t, cmd.bytes(), ctl, max)
    }
}
