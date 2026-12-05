//! `adb sideload`: an OTA package to a phone in recovery's "Apply update
//! from ADB" mode (state `sideload`).
//!
//! The host protocol (`sideload-host:<size>:<block size>`, Android 5+): the
//! phone asks for blocks by number - eight ASCII digits - in any order and
//! as often as it likes; the host answers each with that block's bytes
//! (the last one short). The phone ends with `DONEDONE` (installed) or
//! `FAILFAIL` (refused - a wrong package, a failed check). An older
//! recovery that does not know it takes `sideload:<size>` and the whole
//! file, then a status.
//!
//! Progress counts the bytes sent (a block asked for twice counts twice,
//! as `adb` does); cancel closes the stream, which the phone takes as a
//! failed install - nothing is written by an install that did not verify.
//!
//! Once every block went at least once (or the phone asked for the last
//! one), recovery verifies and installs - on A/B phones for minutes, with
//! no block asked for: the answer is then waited for without the stall
//! limit (cancel and a deadline still end it), and the caller is told the
//! phone is installing (review 020-robustness L3).

use std::io::{Read, Seek, SeekFrom};

use crate::conn::Conn;
use crate::ctl::Ctl;
use crate::devices::Transport;
use crate::error::{AdbError, Result};
use crate::host::Adb;

pub const BLOCK: u32 = 65_536;
pub const DONE: &[u8; 8] = b"DONEDONE";
pub const FAIL: &[u8; 8] = b"FAILFAIL";

/// How a sideload ended (when the phone said so).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// `DONEDONE`: the phone took the package (recovery installs it; the
    /// result is on its screen).
    Installed,
    /// `FAILFAIL`: the phone refused it.
    Refused,
}

/// Parses a block request: eight ASCII digits.
pub fn parse_request(b: &[u8; 8]) -> Option<u64> {
    if !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(b).ok()?.parse().ok()
}

/// Sends `file` (its length `size`) to the phone `t` in sideload mode.
/// `progress(sent, size)` after each block; `ctl`'s cancel stops it.
pub fn sideload<R: Read + Seek>(
    adb: &Adb,
    t: &Transport,
    file: &mut R,
    size: u64,
    ctl: &Ctl,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Outcome> {
    sideload_with(adb, t, file, size, ctl, progress, &mut || {})
}

/// [`sideload`], and `installing()` once every block went: the phone
/// verifies and installs now ("watch its screen"), its answer waited for
/// without the stall limit.
pub fn sideload_with<R: Read + Seek>(
    adb: &Adb,
    t: &Transport,
    file: &mut R,
    size: u64,
    ctl: &Ctl,
    progress: &mut dyn FnMut(u64, u64),
    installing: &mut dyn FnMut(),
) -> Result<Outcome> {
    if size == 0 {
        return Err(AdbError::Refused("an empty file".into()));
    }
    let service = format!("sideload-host:{size}:{BLOCK}");
    let mut c = match adb.open(t, service.as_bytes(), ctl) {
        Ok(c) => c,
        Err(AdbError::Fail(_)) => return legacy(adb, t, file, size, ctl, progress, installing),
        Err(e) => return Err(e),
    };
    host_protocol_with(&mut c, file, size, ctl, progress, installing)
}

/// The block loop on an open `sideload-host` stream.
pub fn host_protocol<R: Read + Seek>(
    c: &mut Conn,
    file: &mut R,
    size: u64,
    ctl: &Ctl,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Outcome> {
    host_protocol_with(c, file, size, ctl, progress, &mut || {})
}

/// [`host_protocol`], with `installing()` once every block went.
pub fn host_protocol_with<R: Read + Seek>(
    c: &mut Conn,
    file: &mut R,
    size: u64,
    ctl: &Ctl,
    progress: &mut dyn FnMut(u64, u64),
    installing: &mut dyn FnMut(),
) -> Result<Outcome> {
    let blocks = size.div_ceil(BLOCK as u64);
    let mut buf = vec![0u8; BLOCK as usize];
    let mut sent = 0u64;
    // (which blocks went at least once; all of them, or the last one asked
    // for: the phone has the package and installs - no stall limit then)
    let mut went = vec![false; usize::try_from(blocks).unwrap_or(usize::MAX).min(1 << 24)];
    let mut left = went.len() as u64;
    let mut waiting = false;
    loop {
        if ctl.is_cancelled() {
            c.shutdown();
            return Err(AdbError::Cancelled);
        }
        let mut req = [0u8; 8];
        c.read_exact(&mut req).map_err(|e| match e {
            AdbError::Protocol(_) | AdbError::Io(_) => AdbError::Lost(
                "the phone closed the sideload before it said how it ended (unplugged, or recovery stopped)".into(),
            ),
            e => e,
        })?;
        if &req == DONE {
            return Ok(Outcome::Installed);
        }
        if &req == FAIL {
            return Ok(Outcome::Refused);
        }
        let n = parse_request(&req).ok_or_else(|| {
            AdbError::Protocol("the phone asked for something that is not a block".into())
        })?;
        if n >= blocks {
            return Err(AdbError::Protocol(format!(
                "the phone asked for block {n}, past the end ({blocks} blocks)"
            )));
        }
        let off = n * BLOCK as u64;
        let len = (size - off).min(BLOCK as u64) as usize;
        file.seek(SeekFrom::Start(off))
            .map_err(|e| AdbError::Local(e.to_string()))?;
        file.read_exact(&mut buf[..len])
            .map_err(|e| AdbError::Local(e.to_string()))?;
        c.write_all(&buf[..len])?;
        sent += len as u64;
        progress(sent, size);
        if let Some(w) = usize::try_from(n).ok().and_then(|i| went.get_mut(i))
            && !*w
        {
            *w = true;
            left -= 1;
        }
        if !waiting && (left == 0 || n + 1 == blocks) {
            waiting = true;
            let mut patient = ctl.clone();
            patient.stall = None;
            c.set_ctl(patient);
            installing();
        }
    }
}

/// The old way: `sideload:<size>`, the whole file, then a status.
fn legacy<R: Read + Seek>(
    adb: &Adb,
    t: &Transport,
    file: &mut R,
    size: u64,
    ctl: &Ctl,
    progress: &mut dyn FnMut(u64, u64),
    installing: &mut dyn FnMut(),
) -> Result<Outcome> {
    let mut c = adb.open(t, format!("sideload:{size}").as_bytes(), ctl)?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| AdbError::Local(e.to_string()))?;
    let mut buf = vec![0u8; BLOCK as usize];
    let mut sent = 0u64;
    while sent < size {
        if ctl.is_cancelled() {
            c.shutdown();
            return Err(AdbError::Cancelled);
        }
        let n = (size - sent).min(BLOCK as u64) as usize;
        file.read_exact(&mut buf[..n])
            .map_err(|e| AdbError::Local(e.to_string()))?;
        c.write_all(&buf[..n])?;
        sent += n as u64;
        progress(sent, size);
    }
    let mut patient = ctl.clone();
    patient.stall = None;
    c.set_ctl(patient);
    installing();
    match c.read_status() {
        Ok(()) => Ok(Outcome::Installed),
        Err(AdbError::Fail(_)) => Ok(Outcome::Refused),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests() {
        assert_eq!(parse_request(b"00000012"), Some(12));
        assert_eq!(parse_request(b"0000001x"), None);
        assert_eq!(parse_request(DONE), None);
    }
}
