//! Who a device is, for gated actions (SPEC sections 2.2 and 8.5): taken
//! when the question opens, read again on the worker right before the
//! action, the device list looked at last. Any difference: nothing runs.

use std::time::Duration;

use buddy_adb::{AdbError, Ctl, Result};

use crate::{Cmd, Device};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub serial: String,
    pub transport_id: Option<u64>,
    pub serialno: String,
    pub fingerprint: String,
    pub boot_id: String,
}

pub fn read(dev: &Device) -> Result<Identity> {
    // one command for all three (a shell started on the phone costs more
    // than the three reads): the properties each followed by a marker, then
    // the boot id
    let mark = format!("BUDDY{}", buddy_adb::shell::marker());
    let mut c: Option<Cmd> = None;
    for k in ["ro.serialno", "ro.build.fingerprint"] {
        let one = Cmd::new("getprop")
            .arg(k)?
            .then(Cmd::new("echo").arg(&mark)?);
        c = Some(match c {
            None => one,
            Some(c) => c.then(one),
        });
    }
    let c = c
        .unwrap()
        .then(Cmd::new("cat").lit("/proc/sys/kernel/random/boot_id"));
    let out = dev.text(&c)?;
    let parts: Vec<&str> = out.split(&format!("{mark}\n")).collect();
    // one part per property, then the boot id
    if parts.len() != 3 {
        return Err(AdbError::Protocol(
            "the properties did not come back in order".into(),
        ));
    }
    let prop = |v: &str| buddy_adb::text::clean_line(v.trim_end_matches('\n'), 500);
    Ok(Identity {
        serial: dev.t.serial.clone(),
        transport_id: dev.t.transport_id,
        serialno: prop(parts[0]),
        fingerprint: prop(parts[1]),
        boot_id: parts[2].trim().to_owned(),
    })
}

/// Reads the identity again and checks the device list: Ok only when it is
/// the same phone, booted the same time, still on the same transport, and
/// no second phone has its serial.
pub fn verify(dev: &Device, expected: &Identity) -> Result<()> {
    let now = read(dev)?;
    if &now != expected {
        return Err(AdbError::Refused(
            "the phone is not the one asked about (it changed or restarted)".into(),
        ));
    }
    let list = dev.adb.devices(&Ctl::timeout(Duration::from_secs(5)))?;
    let same: Vec<_> = list
        .iter()
        .filter(|e| e.serial == expected.serial)
        .collect();
    if same.len() != 1 || same[0].transport_id != expected.transport_id {
        return Err(AdbError::Refused(
            "the phone was reconnected, or a second one has its serial".into(),
        ));
    }
    Ok(())
}

/// As [`verify`] for what loses no data on a phone whose serial another
/// one has (a restart: the twin rules, SPEC 2.2): the same phone, booted
/// the same time, still listed under its serial on the same transport -
/// another device with that serial beside it is allowed.
pub fn verify_by_transport(dev: &Device, expected: &Identity) -> Result<()> {
    let now = read(dev)?;
    if &now != expected {
        return Err(AdbError::Refused(
            "the phone is not the one asked about (it changed or restarted)".into(),
        ));
    }
    let list = dev.adb.devices(&Ctl::timeout(Duration::from_secs(5)))?;
    if !list
        .iter()
        .any(|e| e.serial == expected.serial && e.transport_id == expected.transport_id)
    {
        return Err(AdbError::Refused(
            "the phone was reconnected (its transport is another)".into(),
        ));
    }
    Ok(())
}
