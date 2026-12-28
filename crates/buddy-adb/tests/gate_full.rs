//! Review net-11 R11-5: a full table of answers leaves a new network
//! transport closed (the safe side). Alone in its binary: the table is
//! the process's.
use buddy_adb::gate;

#[test]
fn a_full_table_leaves_a_new_network_transport_closed() {
    gate::forget_all();
    for i in 0..256 {
        gate::set(&format!("192.0.2.{}:{}", i % 250, 5555 + i / 250), true);
    }
    assert!(
        gate::is_open("192.0.2.1:5555"),
        "an entry that fits is kept"
    );
    gate::set("198.51.100.7:5555", true);
    assert!(
        !gate::is_open("198.51.100.7:5555"),
        "a 257th is not recorded as open"
    );
    // (an entry already in the table can still change)
    gate::set("192.0.2.1:5555", false);
    assert!(!gate::is_open("192.0.2.1:5555"));
}
