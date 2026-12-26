//! Which connections may carry a phone's private data over ADB itself (the
//! workers' half of the plaintext gate, review net-2 R4).
//!
//! The window asks before a private tab opens over a connection that is not
//! encrypted or not checked ([`crate::ui::wifi::gate`]). A worker that goes
//! on by itself - the Messages worker's database copy and its `am start`
//! fallback, a bug report, the other pane of Files - must not be able to
//! take a path around that question. The window says each frame which
//! network transports are open ([`set`]); a worker asks [`private_adb_ok`]
//! before it moves private data over ADB. A transport nobody has said
//! anything about is closed (fail closed); a cable or an emulator is
//! always open.

use std::collections::HashMap;
use std::sync::Mutex;

static OPEN: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut HashMap<String, bool>) -> R) -> R {
    let mut g = OPEN.lock().unwrap_or_else(|e| e.into_inner()); // gui-ok: a short lock, nothing held across a call
    f(g.get_or_insert_with(HashMap::new))
}

/// The window's answer for a transport: open once its question was
/// answered (or there was none to ask).
pub fn set(serial: &str, open: bool) {
    with(|m| {
        if m.len() < 256 || m.contains_key(serial) {
            m.insert(serial.to_owned(), open);
        }
    });
}

/// A transport that is gone is forgotten.
pub fn retain(listed: &std::collections::HashSet<&String>) {
    with(|m| m.retain(|k, _| listed.contains(k)));
}

/// Whether private data may go over ADB on this transport now.
pub fn private_adb_ok(serial: &str) -> bool {
    if !buddy_adb::wifi::is_wireless_serial(serial) {
        return true;
    }
    with(|m| m.get(serial).copied().unwrap_or(false))
}

/// What a worker says when it is refused.
pub const REFUSED: &str = "this connection has not been accepted for private data yet: open the phone's page and answer its question (or use a cable) - nothing was done";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cable_is_open_a_network_transport_is_closed_until_said() {
        assert!(private_adb_ok("R58M12345"));
        let a = "192.168.50.7:5555";
        assert!(!private_adb_ok(a), "nobody said: closed");
        set(a, true);
        assert!(private_adb_ok(a));
        set(a, false);
        assert!(!private_adb_ok(a));
        retain(&std::collections::HashSet::new());
        assert!(!private_adb_ok(a));
    }
}
