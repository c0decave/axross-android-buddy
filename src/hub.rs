//! The Hub: one thread that follows the adb server's device list
//! (`host:track-devices-l`), reconnecting every two seconds while the
//! server does not answer.

use std::time::Duration;

use buddy_adb::{Adb, AdbError, Cancel, Ctl};

use crate::jobs::{Event, Jobs};

pub const RETRY: Duration = Duration::from_secs(2);

pub fn start(jobs: &Jobs, adb: Adb, cancel: Cancel) {
    jobs.spawn("hub", move |jobs| {
        while !cancel.is_cancelled() {
            let ctl = Ctl::timeout(Duration::from_secs(5)).with_cancel(&cancel);
            let r = adb.track_devices(&ctl, |list| jobs.send(Event::Devices(list), Some(&cancel)));
            match r {
                Err(AdbError::Cancelled) => break,
                Err(e) => {
                    if !jobs.send(Event::ServerDown(e.to_string()), Some(&cancel)) {
                        break;
                    }
                }
                Ok(()) => {
                    if !jobs.send(
                        Event::ServerDown("the ADB server ended the device list".into()),
                        Some(&cancel),
                    ) {
                        break;
                    }
                }
            }
            // wait, in slices that look at the cancel flag
            let mut waited = Duration::ZERO;
            while waited < RETRY && !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(100));
                waited += Duration::from_millis(100);
            }
        }
    });
}
