//! Who a device is, for gated actions (SPEC sections 2.2 and 8.5): taken
//! when the question opens, read again on the worker right before the
//! action, the device list looked at last. Any difference: nothing runs.

use std::time::Duration;

use buddy_adb::{AdbError, Ctl, Result};

use crate::{Cmd, Device, info};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub serial: String,
    pub transport_id: Option<u64>,
    pub serialno: String,
    pub fingerprint: String,
    pub boot_id: String,
}

pub fn read(dev: &Device) -> Result<Identity> {
    let p = info::props(dev, &["ro.serialno", "ro.build.fingerprint"])?;
    let boot_id = dev
        .text(&Cmd::new("cat").lit("/proc/sys/kernel/random/boot_id"))?
        .trim()
        .to_owned();
    Ok(Identity {
        serial: dev.t.serial.clone(),
        transport_id: dev.t.transport_id,
        serialno: p[0].1.clone(),
        fingerprint: p[1].1.clone(),
        boot_id,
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
