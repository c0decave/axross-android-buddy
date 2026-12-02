//! The adb server's liveness, from all of its traffic: an answer (OKAY or
//! FAIL) on any connection to a server, and bytes on a connection it had
//! answered, count. The device list's watchdog (host.rs) declares a server
//! down only when its probes miss *and* nothing else heard from it - a
//! server busy with a screencap loop or a USB transfer is slow to answer a
//! probe, not gone.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Instant;

static SEEN: Mutex<BTreeMap<SocketAddr, Instant>> = Mutex::new(BTreeMap::new());

/// The server at `addr` answered just now.
pub fn touch(addr: SocketAddr) {
    if let Ok(mut m) = SEEN.lock() {
        m.insert(addr, Instant::now());
    }
}

/// When the server at `addr` was last heard from (by any connection).
pub fn last(addr: SocketAddr) -> Option<Instant> {
    SEEN.lock().ok().and_then(|m| m.get(&addr).copied())
}

/// Heard from at or after `t`.
pub fn heard_since(addr: SocketAddr, t: Instant) -> bool {
    last(addr).is_some_and(|l| l >= t)
}
