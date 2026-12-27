//! The gate's exception for the zbus advisory (security/cargo_baseline/
//! zbus.json) is temporary: zbus 6.9.0 is 14 days old on 2027-01-09. After
//! that date this fails until the exception is removed and zbus upgraded.

#[test]
fn zbus_exception_expires() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // 2027-01-10 00:00 UTC
    let limit = 20828u64 * 86_400;
    let base = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("security/cargo_baseline/zbus.json"),
    )
    .unwrap();
    if base.contains("GHSA-pw6x-mf6v-82h4") {
        assert!(
            now < limit,
            "the zbus advisory exception expired on 2027-01-09: upgrade zbus (6.9.0 or newer), remove the exception"
        );
    }
}
