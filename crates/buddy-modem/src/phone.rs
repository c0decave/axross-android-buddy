//! The phone's AT channel: a Pixel 6-8's `/dev/umts_router` (IPC_RAW,
//! EXYNOS_CH_ID_BT_DUN - the kernel adds the SIT framing; the channel
//! takes AT text ending in CR), reached as root through ADB.
//!
//! **The choice (and why).** The research tool drives the channel with its
//! own arm64 binary, `atctl`, through a long-lived `su -c 'atctl serve'`.
//! This program does not push that binary: it is a prebuilt executable
//! with no published reproducible build, which this project's supply-chain
//! gate cannot check, and it would be left on the phone as root code. Here
//! the phone runs only a fixed relay of its own shell (mksh and toybox,
//! present on every Android 10+ phone): it opens the channel once and
//! copies bytes both ways - nothing is installed, nothing stays when the
//! session ends. Everything else - one command at a time, the final
//! result codes, total and idle deadlines, unsolicited codes - is
//! [`crate::frame`] on this computer, in reviewed Rust, by the research
//! tool's rules.
//!
//! **Only `/dev/umts_router`.** Never `/dev/umts_ipc*` (the RIL's),
//! `/dev/umts_dm0` (diagnostic logs) or `/dev/oem_ipc*` (binary OEM SIT):
//! the path is a constant of the relay, not a choice.
//!
//! **One reader.** The kernel keeps one receive queue per channel, not per
//! descriptor: a second reader takes answers away. The relay refuses to
//! start when another process has the channel open (`atctl`, a second
//! window) - the research tool's `flock`, done by looking.

use std::time::Duration;

use buddy_adb::{AdbError, Cancel, Conn, Ctl};
use buddy_device::{Cmd, Device};

use crate::link::{Link, LinkError};

/// The AT channel. The only one.
pub const CHANNEL: &str = "/dev/umts_router";

/// How long the relay may take to start (`su` may ask on the phone first).
pub const START: Duration = Duration::from_secs(30);

/// How root is had on the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    /// adbd itself runs as root (a userdebug build).
    Adbd,
    /// `su -c` (Magisk, KernelSU).
    Su,
}

/// The relay, as one line of shell (a token marks its own messages).
///
/// It checks the channel is a character device, that no other process has
/// it open, that it opens; says ready; then copies the channel to its
/// output in the background and its input to the channel. Its input's end
/// (the session closed, the connection lost) ends both copies.
pub fn relay_script(token: &str) -> String {
    debug_assert!(token.bytes().all(|b| b.is_ascii_alphanumeric()));
    let d = CHANNEL;
    format!(
        "d={d}; t={token}; \
         if [ ! -c $d ]; then echo \"BUDDY-AT $t nodev\"; exit 2; fi; \
         if ls -l /proc/[0-9]*/fd/ 2>/dev/null | grep -q -- \"-> $d\\$\"; then echo \"BUDDY-AT $t busy\"; exit 3; fi; \
         if ! ( exec 3<>$d ) 2>/dev/null; then echo \"BUDDY-AT $t noopen\"; exit 4; fi; \
         exec 3<>$d; \
         echo \"BUDDY-AT $t ready\"; \
         cat <&3 & r=$!; \
         cat >&3; \
         kill $r 2>/dev/null; exit 0"
    )
}

/// The command that starts the relay as root.
pub fn relay_command(root: Root, token: &str) -> Result<Cmd, AdbError> {
    let script = relay_script(token);
    match root {
        Root::Adbd => Cmd::new("sh").lit("-c").arg(&script),
        Root::Su => Cmd::new("su").lit("-c").arg(&script),
    }
}

/// A fresh token for the relay's messages (not a secret: it keeps the
/// channel's own bytes from imitating the relay).
pub fn token() -> String {
    buddy_adb::shell::marker()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .collect()
}

/// Why the relay did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenError {
    NoChannel,
    Busy,
    NoAccess,
    /// No root (or `su` refused).
    NoRoot(String),
    Adb(String),
    /// It ended or answered something else.
    Failed(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::NoChannel => write!(
                f,
                "this phone has no {CHANNEL}: its modem is not reachable this way (see the support matrix)"
            ),
            OpenError::Busy => write!(
                f,
                "another program has {CHANNEL} open (atctl, a second window, or an earlier session of this program that still holds the channel - it ends when the phone notices the lost connection): answers would be split between readers, so nothing was started"
            ),
            OpenError::NoAccess => write!(
                f,
                "{CHANNEL} could not be opened as root (SELinux: the su context needs radio_device access)"
            ),
            OpenError::NoRoot(w) => write!(f, "root is needed for the AT channel: {w}"),
            OpenError::Adb(w) => write!(f, "{w}"),
            OpenError::Failed(w) => write!(f, "the relay did not start: {w}"),
        }
    }
}

/// The relay's stream: bytes to and from `/dev/umts_router`.
pub struct PhoneLink {
    conn: Conn,
    cancel: Cancel,
    what: String,
}

impl PhoneLink {
    /// Starts the relay (`root` as detected) and waits for its ready line.
    /// Bytes after it (rare) are returned with the link.
    pub fn open(
        dev: &Device,
        root: Root,
        cancel: &Cancel,
    ) -> Result<(PhoneLink, Vec<u8>), OpenError> {
        let token = token();
        let cmd = relay_command(root, &token).map_err(|e| OpenError::Adb(e.to_string()))?;
        let mut service = b"exec:".to_vec();
        service.extend_from_slice(cmd.bytes());
        if service.len() > dev.max_cmd() {
            return Err(OpenError::Adb(
                "the relay is too long for this phone's adbd".into(),
            ));
        }
        let ctl = Ctl::timeout(START).with_cancel(cancel);
        let mut conn = dev
            .adb
            .open(&dev.t, &service, &ctl)
            .map_err(|e| OpenError::Adb(e.to_string()))?;
        let mut got: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        let mark = format!("BUDDY-AT {token} ");
        loop {
            let n = match conn.read_some(&mut buf) {
                Ok(n) => n,
                Err(AdbError::Timeout) => {
                    return Err(OpenError::Failed(
                        "no answer in time (was su asked on the phone?)".into(),
                    ));
                }
                Err(e) => return Err(OpenError::Adb(e.to_string())),
            };
            if n == 0 {
                let said = crate::frame::line_text(&got);
                let said = said.trim();
                return Err(
                    if said.contains("not found")
                        || said.contains("denied")
                        || said.contains("ermission")
                    {
                        OpenError::NoRoot(buddy_adb::text::clean_line(said, 200))
                    } else if said.is_empty() {
                        OpenError::NoRoot("su ended without a word (refused on the phone?)".into())
                    } else {
                        OpenError::Failed(buddy_adb::text::clean_line(said, 200))
                    },
                );
            }
            got.extend_from_slice(&buf[..n]);
            if got.len() > 64 * 1024 {
                return Err(OpenError::Failed(
                    "an answer that is not the relay's".into(),
                ));
            }
            let text = String::from_utf8_lossy(&got).into_owned();
            if let Some(at) = text.find(&mark) {
                let rest = &text[at + mark.len()..];
                let Some(end) = rest.find('\n') else { continue };
                let word = rest[..end].trim();
                return match word {
                    "ready" => {
                        let after = at + mark.len() + end + 1;
                        let pending = got[after.min(got.len())..].to_vec();
                        Ok((
                            PhoneLink {
                                conn,
                                cancel: cancel.clone(),
                                what: format!("{CHANNEL} on {}", dev.t.serial),
                            },
                            pending,
                        ))
                    }
                    "nodev" => Err(OpenError::NoChannel),
                    "busy" => Err(OpenError::Busy),
                    "noopen" => Err(OpenError::NoAccess),
                    other => Err(OpenError::Failed(buddy_adb::text::clean_line(other, 80))),
                };
            }
        }
    }

    fn map(&self, e: AdbError) -> LinkError {
        match e {
            AdbError::Cancelled => LinkError::Cancelled,
            _ if self.cancel.is_cancelled() => LinkError::Cancelled,
            AdbError::Io(w) | AdbError::Lost(w) | AdbError::Protocol(w) => LinkError::Closed(w),
            e => LinkError::Io(e.to_string()),
        }
    }
}

impl Link for PhoneLink {
    fn write_all(&mut self, b: &[u8], wait: Duration) -> Result<(), LinkError> {
        self.conn
            .set_ctl(Ctl::timeout(wait).with_cancel(&self.cancel));
        self.conn.write_all(b).map_err(|e| self.map(e))
    }

    fn read(&mut self, buf: &mut [u8], wait: Duration) -> Result<usize, LinkError> {
        if self.cancel.is_cancelled() {
            return Err(LinkError::Cancelled);
        }
        self.conn
            .set_ctl(Ctl::timeout(wait).with_cancel(&self.cancel));
        match self.conn.read_some(buf) {
            Ok(0) => Err(LinkError::Closed("the phone's relay ended".into())),
            Ok(n) => Ok(n),
            // (a stream's deadline is not a link error: nothing came)
            Err(AdbError::Timeout) => Ok(0),
            Err(e) => Err(self.map(e)),
        }
    }

    fn describe(&self) -> String {
        self.what.clone()
    }
}

impl Drop for PhoneLink {
    fn drop(&mut self) {
        // (the relay sees its input end and stops both copies)
        self.conn.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_relay_uses_only_the_dun_channel() {
        let s = relay_script("abc123");
        assert!(s.contains("/dev/umts_router"));
        for never in [
            "umts_ipc",
            "umts_dm",
            "oem_ipc",
            "setenforce",
            "chmod",
            "chown",
            "\n",
            "'",
        ] {
            assert!(!s.contains(never), "{never}");
        }
        let c = relay_command(Root::Su, "abc123").unwrap();
        assert!(c.bytes().starts_with(b"su '-c' '"));
        let t = token();
        assert_eq!(t.len(), 16);
        assert!(t.bytes().all(|b| b.is_ascii_alphanumeric()));
    }
}
