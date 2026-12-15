//! The Hub: one thread that follows the adb server's device list
//! (`host:track-devices-l`), reconnecting every two seconds while the
//! server does not answer. Before each list it asks `host:version`: with
//! the list's transport ids that tells a new server (another adb started
//! one) - said in the connection log (src/connlog.rs).

use std::time::Duration;

use buddy_adb::{Adb, AdbError, Cancel, Ctl};

use crate::connlog::ServerWatch;
use crate::jobs::{Event, Jobs};

pub const RETRY: Duration = Duration::from_secs(2);

pub fn start(jobs: &Jobs, adb: Adb, cancel: Cancel, auto: crate::adbstart::Shared) {
    jobs.spawn("hub", move |jobs| {
        let mut starter = crate::adbstart::Starter::new(auto, adb.server.clone());
        let mut watch = ServerWatch::default();
        let note = |text: String| jobs.send(Event::ConnNote { serial: None, text }, Some(&cancel));
        while !cancel.is_cancelled() {
            // (the version only tells a new server: not known - a busy
            // server - the list is asked for all the same)
            match adb.version(&Ctl::timeout(Duration::from_secs(5)).with_cancel(&cancel)) {
                Err(AdbError::Cancelled) => break,
                Err(e) => {
                    log::debug!("adb server: no version ({e})");
                    // (nothing listens: started when allowed - this thread
                    // waits for it, never the window; once per outage)
                    starter.step(&cancel, &mut |n| {
                        jobs.send(Event::AdbStart(n), Some(&cancel));
                    });
                }
                Ok(v) => {
                    log::info!("adb server: version {v}");
                    starter.running(v, &mut |n| {
                        jobs.send(Event::AdbStart(n), Some(&cancel));
                    });
                    let mut ok = true;
                    for n in watch.answered(v) {
                        log::warn!("{n}");
                        ok &= note(n);
                    }
                    if !ok {
                        break;
                    }
                }
            }
            let ctl = Ctl::timeout(Duration::from_secs(5)).with_cancel(&cancel);
            log::info!("adb server: following the device list");
            let mut first = true;
            let r = adb.track_devices(&ctl, |list| {
                for n in watch.list(&list, first) {
                    log::warn!("{n}");
                    note(n);
                }
                first = false;
                jobs.send(Event::Devices(list), Some(&cancel))
            });
            let down = match r {
                Err(AdbError::Cancelled) => break,
                Err(e) => Some(e.to_string()),
                Ok(()) => Some("the ADB server ended the device list".to_owned()),
            };
            if let Some(why) = down {
                log::warn!("adb server: the device list ended: {why}");
                watch.ended(&why);
                if !jobs.send(Event::ServerDown(why), Some(&cancel)) {
                    break;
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
