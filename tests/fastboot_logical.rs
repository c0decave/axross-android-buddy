//! Review 012 (correctness F5, Info 3): fastbootd resizes a logical
//! partition when it is flashed - its size now is no limit (a GSI on
//! `system`); `getvar all` values that hold a ':' stay whole.

#[test]
fn a_logical_partition_is_not_held_to_its_current_size() {
    let vars: std::collections::BTreeMap<String, String> = [
        ("is-userspace", "yes"),
        ("current-slot", "a"),
        ("is-logical:system_a", "yes"),
        ("partition-size:system_a", "0x1000"),
        ("partition-size:boot_a", "0x4000"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let size = axross_android_buddy::fb::partition_size(&vars, "system", None);
    assert_eq!(size, None, "a logical partition's size is not known");
    // (a physical one still is)
    assert_eq!(
        axross_android_buddy::fb::partition_size(&vars, "boot", None),
        Some(0x4000)
    );
    let d = buddy_fake::scratch::shared(format!("buddy-gsi-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let img = d.join("system.img");
    let mut data = vec![0u8; 8192];
    data[1080] = 0x53;
    data[1081] = 0xEF; // ext4 magic
    std::fs::write(&img, &data).unwrap();
    let r = buddy_fastboot::check_image(&img, "system", size);
    let _ = std::fs::remove_dir_all(&d);
    assert!(
        r.is_ok(),
        "a larger image for a logical partition is refused: {r:?}"
    );
}

#[test]
fn a_value_with_a_colon_stays_whole() {
    let v = buddy_fastboot::parse_vars(
        "(bootloader) partition-size:boot_a: 0x4000000\n\
         (bootloader) date: 12:34\n\
         (bootloader) is-logical:system_a: yes\n\
         (bootloader) version-baseband:\n\
         all: Done!\n",
    );
    assert_eq!(
        v.get("partition-size:boot_a").map(String::as_str),
        Some("0x4000000")
    );
    assert_eq!(v.get("date").map(String::as_str), Some("12:34"));
    assert_eq!(
        v.get("is-logical:system_a").map(String::as_str),
        Some("yes")
    );
    assert!(!v.contains_key("date:12"));
}
