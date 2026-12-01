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
/// The longest command for an adbd before Android 7 (no `shell_v2`): its
/// service name may be 4096 bytes in all, and a longer OPEN can abort the
/// whole adb server (buddy review 1, L11).
pub const MAX_CMD_OLD: usize = 4096 - 64;
/// The longest command otherwise (the server's request limit, less the
/// service's prefix).
pub const MAX_CMD: usize = buddy_adb::conn::MAX_REQUEST - 64;
/// What batched commands (many paths) are cut to: well below the limits.
pub const BATCH_CMD_OLD: usize = 3 * 1024;
pub const BATCH_CMD: usize = 12 * 1024;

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

    /// The longest command this phone's adbd takes.
    pub fn max_cmd(&self) -> usize {
        if self.features.shell_v2 {
            MAX_CMD
        } else {
            MAX_CMD_OLD
        }
    }

    /// The size batched commands are cut to for this phone.
    pub fn batch_bytes(&self) -> usize {
        if self.features.shell_v2 {
            BATCH_CMD
        } else {
            BATCH_CMD_OLD
        }
    }

    fn check_len(&self, cmd: &Cmd) -> Result<()> {
        if cmd.bytes().len() > self.max_cmd() {
            return Err(buddy_adb::AdbError::Refused(format!(
                "the command is too long for this phone ({} bytes, at most {})",
                cmd.bytes().len(),
                self.max_cmd()
            )));
        }
        Ok(())
    }

    /// Ok when this device's transport still leads to this device (an adb
    /// server restart numbers transports anew): asked before each command
    /// of work that spans many (buddy review 1, M6).
    pub fn still_same(&self) -> Result<()> {
        self.adb.still_same(&self.t, &Ctl::timeout(SHORT))
    }

    /// Runs a command; its output whatever the status.
    pub fn run(&self, cmd: &Cmd, ctl: &Ctl) -> Result<ShellOutput> {
        self.check_len(cmd)?;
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
        self.check_len(cmd)?;
        shell::exec(&self.adb, &self.t, cmd.bytes(), ctl, max)
    }
}
