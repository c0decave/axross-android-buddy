//! What changed about a phone's link to the adb server, as numbers
//! (perf round 5).
//!
//! The identity guard (`Device::still_same`) may remember "this is still
//! the same phone" for a short time. A swap of two phones behind one serial
//! always shows up as a change of the device list, a lost connection, a
//! new transport id or a server restart - so every such event bumps a
//! counter here, and a remembered answer is only used while both counters
//! are as they were when the answer was read. Counters are per adb server
//! (address) and per serial; they live in one process-wide table, so every
//! `Adb`, every clone of a `Device` and every thread sees the same ones.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;

use crate::devices::DeviceEntry;

/// The counters for one phone on one server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkEpoch {
    server: u64,
    serial: u64,
}

#[derive(Default)]
struct ServerState {
    epoch: u64,
    /// serial -> (what the last list said about it, the serial's counter)
    serials: HashMap<String, (Option<Vec<String>>, u64)>,
}

/// More serials than this in one table: it is cleared and the server's
/// counter bumped (every remembered answer of that server is void).
const MAX_SERIALS: usize = 2048;

/// Followers of the device list (`track_devices`) per server address.
static FOLLOWERS: Mutex<Option<HashMap<SocketAddr, usize>>> = Mutex::new(None);

/// Alive while one `track_devices` follows `addr`'s list.
pub struct Following(SocketAddr);

impl Following {
    pub fn new(addr: SocketAddr) -> Following {
        let mut g = FOLLOWERS.lock().unwrap_or_else(|e| e.into_inner());
        *g.get_or_insert_with(HashMap::new).entry(addr).or_insert(0) += 1;
        Following(addr)
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let mut g = FOLLOWERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = g.as_mut()
            && let Some(n) = m.get_mut(&self.0)
        {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.0);
            }
        }
    }
}

/// Is a device-list follower running for this server now? Only then do
/// the counters see every change of the server's links; without one a
/// restart of the server (transport ids anew) goes unseen, so nothing may
/// be remembered (review of rounds 3-5, F1).
pub fn following(addr: SocketAddr) -> bool {
    let g = FOLLOWERS.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().is_some_and(|m| m.contains_key(&addr))
}

static TABLE: Mutex<Option<HashMap<SocketAddr, ServerState>>> = Mutex::new(None);

fn with<R>(addr: SocketAddr, f: impl FnOnce(&mut ServerState) -> R) -> R {
    // (a poisoned lock still holds consistent counters: only +1s happen)
    let mut g = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    f(map.entry(addr).or_default())
}

/// The counters now.
pub fn epoch(addr: SocketAddr, serial: &str) -> LinkEpoch {
    with(addr, |s| LinkEpoch {
        server: s.epoch,
        serial: s.serials.get(serial).map(|e| e.1).unwrap_or(0),
    })
}

/// Anything that may mean the server is another one or every link is
/// new: a failed connect, the start or end of the followed list, a
/// restart.
pub fn note_server(addr: SocketAddr) {
    with(addr, |s| s.epoch += 1);
}

/// One phone's link may have changed (a failed or lost command stream).
pub fn note_serial(addr: SocketAddr, serial: &str) {
    with(addr, |s| {
        let e = s.serials.entry(serial.to_owned()).or_insert((None, 0));
        e.1 += 1;
    });
}

/// A device list as the server gave it: every serial whose lines differ
/// from the last list seen (state, transport id, usb path, names, their
/// order, or gone) is bumped.
pub fn note_list(addr: SocketAddr, list: &[DeviceEntry]) {
    let mut now: HashMap<&str, Vec<String>> = HashMap::new();
    for e in list {
        now.entry(e.serial.as_str()).or_default().push(format!(
            "{:?}/{:?}/{}/{}/{}/{}",
            e.state, e.transport_id, e.usb, e.product, e.model, e.device
        ));
    }
    // (the lines stay in the server's order: two twins that change places
    // are a change)
    with(addr, |s| {
        if s.serials.len() + now.len() > MAX_SERIALS {
            s.serials.clear();
            s.epoch += 1;
        }
        for (serial, e) in s.serials.iter_mut() {
            if !now.contains_key(serial.as_str()) && e.0.is_some() {
                e.0 = None;
                e.1 += 1;
            }
        }
        for (serial, sig) in now {
            let e = s.serials.entry(serial.to_owned()).or_insert((None, 0));
            if e.0.as_ref() != Some(&sig) {
                e.0 = Some(sig);
                e.1 += 1;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::DeviceState;

    fn entry(serial: &str, id: u64) -> DeviceEntry {
        DeviceEntry {
            serial: serial.into(),
            state: DeviceState::Device,
            product: String::new(),
            model: String::new(),
            device: String::new(),
            usb: String::new(),
            transport_id: Some(id),
        }
    }

    #[test]
    fn only_a_changed_serial_is_bumped() {
        let addr: SocketAddr = "127.0.0.1:59001".parse().unwrap();
        note_list(addr, &[entry("A", 1), entry("B", 2)]);
        let (a, b) = (epoch(addr, "A"), epoch(addr, "B"));
        note_list(addr, &[entry("A", 1), entry("B", 2)]);
        assert_eq!((epoch(addr, "A"), epoch(addr, "B")), (a, b));
        note_list(addr, &[entry("A", 1), entry("B", 5)]);
        assert_eq!(epoch(addr, "A"), a);
        assert_ne!(epoch(addr, "B"), b);
        let b = epoch(addr, "B");
        note_list(addr, &[entry("A", 1)]);
        assert_ne!(epoch(addr, "B"), b);
        assert_eq!(epoch(addr, "A"), a);
        note_server(addr);
        assert_ne!(epoch(addr, "A"), a);
    }
}
