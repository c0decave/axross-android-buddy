//! Typed operations on one device, bound to its transport (SPEC section 4).
//! Commands are built from argv with [`cmd::Cmd`] - every argument quoted,
//! names checked against strict patterns - never from spliced text.

pub mod between;
pub mod bootroot;
pub mod cmd;
pub mod edit;
pub mod fileops;
pub mod files;
pub mod fold;
pub mod foldersync;
pub mod health;
pub mod identity;
pub mod info;
pub mod logcat;
pub mod net;
pub mod packages;
pub mod preview;
pub mod tarcheck;
pub mod transfer;
pub mod twrp;
pub mod wifi;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use buddy_adb::{Adb, Ctl, Features, Result, ShellOutput, Transport, shell};

pub use cmd::Cmd;

/// The cap for a command's output (a shell answer).
pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;
/// A short command's deadline.
pub const SHORT: Duration = Duration::from_secs(15);
/// The longest service for an adbd before Android 7 (no `shell_v2`): 4096
/// bytes in all with its NUL, and a longer OPEN can abort the whole adb
/// server (buddy review 1, L11). Counted on the service as sent - the v1
/// wrapper quotes the command once more (review 2, N-L1).
pub const MAX_CMD_OLD: usize = 4096 - 1;
/// The longest service otherwise (the server's request limit).
pub const MAX_CMD: usize = buddy_adb::conn::MAX_REQUEST;
/// What batched commands (many paths) are cut to, as sent: well below the
/// limits.
pub const BATCH_CMD_OLD: usize = 3 * 1024;
pub const BATCH_CMD: usize = 12 * 1024;

/// One device: the server, the transport it is bound to, what it can do.
#[derive(Clone, Debug)]
pub struct Device {
    pub adb: Adb,
    pub t: Transport,
    pub features: Features,
    /// The phone's android_id as read when it was opened (None where it
    /// can't be read): what tells twins with one serial apart.
    pub android_id: Option<String>,
    /// When the phone last said its android_id was `android_id`, and the
    /// link counters then; shared by every clone of this device.
    identity_seen: Arc<Mutex<Option<(Instant, SystemTime, buddy_adb::link::LinkEpoch)>>>,
}

/// How long an "it is still the same phone" answer from the phone's own
/// android_id is trusted (perf round 5). Never past a change of the
/// device list, a reconnect, a transport change or a server restart for
/// this phone ([`buddy_adb::link`]): those always read it again.
pub const IDENTITY_TTL: Duration = Duration::from_secs(2);

/// Is an answer read at (`at`, `wall`) still young? `Instant` stops while
/// the machine sleeps, the wall clock does not: a wall clock that went
/// back, or ran on past the TTL, voids the answer (review F3).
fn fresh(at: Instant, wall: SystemTime) -> bool {
    at.elapsed() < IDENTITY_TTL
        && SystemTime::now()
            .duration_since(wall)
            .is_ok_and(|d| d < IDENTITY_TTL)
}

impl Device {
    /// Binds to `t` and reads its features.
    pub fn open(adb: &Adb, t: &Transport, ctl: &Ctl) -> Result<Device> {
        let features = adb.features(t, ctl)?;
        let mut d = Device {
            adb: adb.clone(),
            t: t.clone(),
            features,
            android_id: None,
            identity_seen: Arc::default(),
        };
        d.android_id = d.read_android_id();
        Ok(d)
    }

    /// As [`Device::open`] and [`identity::read`] together: the android_id
    /// (a Java tool starting on the phone) and the identity (two quick
    /// commands) are asked at the same time - adbd serves both at once -
    /// so the phone is open after the slower of them, not after the sum.
    pub fn open_with_identity(
        adb: &Adb,
        t: &Transport,
        ctl: &Ctl,
    ) -> Result<(Device, identity::Identity)> {
        let features = adb.features(t, ctl)?;
        let mut d = Device {
            adb: adb.clone(),
            t: t.clone(),
            features,
            android_id: None,
            identity_seen: Arc::default(),
        };
        let (android_id, ident) = std::thread::scope(|s| {
            let id = s.spawn(|| d.read_android_id());
            let ident = identity::read(&d);
            let id = id.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
            (id, ident)
        });
        d.android_id = android_id;
        Ok((d, ident?))
    }

    /// `settings get secure android_id`, when the phone says one.
    fn read_android_id(&self) -> Option<String> {
        self.read_android_id_ctl(&Ctl::timeout(SHORT))
            .ok()
            .flatten()
    }

    /// As [`Device::read_android_id`], under `ctl`; Err when it can't ask.
    fn read_android_id_ctl(&self, ctl: &Ctl) -> Result<Option<String>> {
        let t = self
            .run_ok(
                &Cmd::new("settings")
                    .lit("get")
                    .lit("secure")
                    .lit("android_id"),
                ctl,
            )?
            .stdout_text();
        let id = t.trim();
        Ok((!id.is_empty()
            && id != "null"
            && id.len() <= 64
            && id.bytes().all(|c| c.is_ascii_alphanumeric()))
        .then(|| id.to_owned()))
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

    /// The bytes `cmd` takes as the service sent for it (run, not exec).
    pub fn cost(&self, cmd: &Cmd) -> usize {
        shell::service_len(&self.features, cmd.bytes())
    }

    fn check_len(&self, cmd: &Cmd) -> Result<()> {
        let n = self.cost(cmd);
        if n > self.max_cmd() {
            return Err(buddy_adb::AdbError::Refused(format!(
                "the command is too long for this phone ({n} bytes as sent, at most {})",
                self.max_cmd()
            )));
        }
        Ok(())
    }

    /// Commands joined with `;` into as few as fit [`Device::batch_bytes`]
    /// each, as sent (one alone may be longer: it goes by itself).
    pub fn joined(&self, parts: Vec<Cmd>) -> Vec<Cmd> {
        let budget = self.batch_bytes();
        let mut out: Vec<Cmd> = Vec::new();
        for p in parts {
            match out.last_mut() {
                Some(c) if self.cost(&c.clone().then(p.clone())) <= budget => {
                    *c = c.clone().then(p);
                }
                _ => out.push(p),
            }
        }
        out
    }

    /// `head` with as many of `paths` as fit [`Device::batch_bytes`] per
    /// command, as sent.
    pub fn with_paths(&self, head: &Cmd, paths: &[Vec<u8>]) -> Result<Vec<Cmd>> {
        let budget = self.batch_bytes();
        let mut out = Vec::new();
        let mut c = head.clone();
        let mut n = 0;
        for p in paths {
            let next = c.clone().path(p)?;
            if n > 0 && self.cost(&next) > budget {
                out.push(std::mem::replace(&mut c, head.clone().path(p)?));
                n = 1;
                continue;
            }
            c = next;
            n += 1;
        }
        if n > 0 {
            out.push(c);
        }
        Ok(out)
    }

    /// Ok when this device's transport still leads to this device (an adb
    /// server restart numbers transports anew): asked before each command
    /// of work that spans many (buddy review 1, M6).
    ///
    /// Twins share a serial: the phone's android_id is asked too, over the
    /// transport, so a server restart that swapped two twins' ids stops
    /// the work (review 2, N-L2).
    ///
    /// The job's `cancel` is heard at once (chaos BUG-14: it waited out
    /// its own 15 s deadline on a hung server).
    pub fn still_same(&self, cancel: &buddy_adb::Cancel) -> Result<()> {
        let ctl = Ctl::timeout(SHORT).with_cancel(cancel);
        // (the cheap check - the server's own answer for this transport -
        // is made every time; only the slow read on the phone is remembered)
        self.adb.still_same(&self.t, &ctl)?;
        let Some(id) = &self.android_id else {
            return Ok(());
        };
        // (review of rounds 3-5, F1/F2) the answer is remembered only while
        // the device list of this server is followed (else a server restart
        // goes unseen) and only for a transport with an id; otherwise the
        // phone is asked strictly every time, as before round 5
        if !self.adb.following() || self.t.transport_id.is_none() {
            *self.seen() = None;
            return self.read_identity(id, cancel, &ctl);
        }
        // (the counters are read BEFORE the phone is asked: an event during
        // the read leaves the answer already out of date)
        let epoch = self.adb.link_epoch(&self.t);
        if let Some((at, wall, ep)) = *self.seen()
            && ep == epoch
            && fresh(at, wall)
        {
            return Ok(());
        }
        let (asked, asked_wall) = (Instant::now(), SystemTime::now());
        let r = self.read_identity(id, cancel, &ctl);
        // (only a clear "same" is remembered: not a failure, not "could not
        // be read", not another phone)
        *self.seen() = r.is_ok().then_some((asked, asked_wall, epoch));
        r
    }

    fn seen(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<(Instant, SystemTime, buddy_adb::link::LinkEpoch)>> {
        self.identity_seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The phone's android_id read and compared with the one it had when
    /// opened.
    fn read_identity(&self, id: &str, cancel: &buddy_adb::Cancel, ctl: &Ctl) -> Result<()> {
        // (review 3, N3-L10) a read that fails or says nothing (the phone
        // busy, system_server restarting) is asked once more, and is never
        // called "another phone": only a different id is
        let mut read = self.read_android_id_ctl(ctl);
        if !matches!(read, Ok(Some(_))) && !cancel.is_cancelled() {
            read = self.read_android_id_ctl(&Ctl::timeout(SHORT).with_cancel(cancel));
        }
        match read {
            Ok(Some(now)) if now == id => Ok(()),
            Ok(Some(_)) => Err(buddy_adb::AdbError::Refused(
                "the phone's identity changed - another phone on this connection (the adb server restarted) or another user on it: stopped".into(),
            )),
            Ok(None) => Err(buddy_adb::AdbError::Refused(
                "the phone did not say its identity (android_id) just now: stopped to be safe, try again".into(),
            )),
            Err(buddy_adb::AdbError::Cancelled) => Err(buddy_adb::AdbError::Cancelled),
            Err(e) if e.is_connection() || e == buddy_adb::AdbError::Timeout => Err(e),
            Err(e) => Err(buddy_adb::AdbError::Refused(format!(
                "the phone's identity could not be checked ({e}): stopped to be safe, try again"
            ))),
        }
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
        if b"exec:".len() + cmd.len() > self.max_cmd() {
            return Err(buddy_adb::AdbError::Refused(
                "the command is too long for this phone".into(),
            ));
        }
        shell::exec(&self.adb, &self.t, cmd.bytes(), ctl, max)
    }
}

#[cfg(test)]
mod fresh_tests {
    use super::*;

    #[test]
    fn a_wall_clock_that_ran_on_or_went_back_voids_the_answer() {
        let now = Instant::now();
        assert!(fresh(now, SystemTime::now()));
        // the machine slept: Instant stood still, the wall clock did not
        assert!(!fresh(now, SystemTime::now() - Duration::from_secs(60)));
        // the wall clock went back
        assert!(!fresh(now, SystemTime::now() + Duration::from_secs(60)));
    }
}
