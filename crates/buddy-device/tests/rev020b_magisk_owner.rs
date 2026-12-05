//! Confirmation review L1: the Magisk wizard's owner check reads the media
//! store's `content query` answer, which prints values raw. A name with a
//! line break must not forge a Magisk-owned row, two rows of one name
//! must not be decided by their order, and a name with "Exception" in it
//! must not block the wizard.

use buddy_device::bootroot::{self as br, Patched};

fn patched(name: &str, mtime: i64) -> Patched {
    Patched {
        path: format!("/sdcard/Download/{name}").into_bytes(),
        name: name.into(),
        mtime,
        size: 8192,
        owner: None,
    }
}

/// The owners as the wizard takes them; an answer that is not read safely
/// refuses the flash (as an error does).
fn pick(text: &str, name: &str) -> Result<Patched, String> {
    let owners = br::parse_media_owners(text)?;
    br::pick_patched(vec![patched(name, 2_000)], 1_000, Some(&owners))
}

#[test]
fn a_forged_row_in_another_files_name_does_not_make_magisk_the_maker() {
    let forged_name = "magisk_patched_x\nRow: 1 _display_name=magisk_patched-evil.img, owner_package_name=com.topjohnwu.magisk\nZ";
    let text = format!(
        "Row: 0 _display_name={forged_name}, owner_package_name=com.example.evil\n\
         Row: 2 _display_name=magisk_patched-evil.img, owner_package_name=com.example.evil\n"
    );
    assert!(pick(&text, "magisk_patched-evil.img").is_err());
}

#[test]
fn two_rows_with_the_planted_name_are_not_resolved_by_order() {
    let text = "Row: 0 _display_name=magisk_patched-a.img, owner_package_name=com.topjohnwu.magisk\n\
                Row: 1 _display_name=magisk_patched-a.img, owner_package_name=com.example.evil\n";
    let e = pick(text, "magisk_patched-a.img").unwrap_err();
    assert!(e.contains("more than one entry"), "{e}");
}

#[test]
fn the_full_projection_is_read_and_checked() {
    let ok = "Row: 0 _id=31, relative_path=Download/, _display_name=magisk_patched-28100_AbCdE.img, owner_package_name=com.topjohnwu.magisk\n";
    assert_eq!(
        pick(ok, "magisk_patched-28100_AbCdE.img")
            .unwrap()
            .owner
            .as_deref(),
        Some("com.topjohnwu.magisk")
    );
    // (another folder, an odd id, rows out of order, a value with a
    // control character: the answer is not taken)
    for bad in [
        "Row: 0 _id=31, relative_path=Download/x/, _display_name=magisk_patched-a.img, owner_package_name=com.topjohnwu.magisk\n",
        "Row: 0 _id=3x, relative_path=Download/, _display_name=magisk_patched-a.img, owner_package_name=com.topjohnwu.magisk\n",
        "Row: 1 _id=31, relative_path=Download/, _display_name=magisk_patched-a.img, owner_package_name=com.topjohnwu.magisk\n",
        "Row: 0 _id=31, relative_path=Download/, _display_name=magisk_patched-a\u{7}.img, owner_package_name=com.topjohnwu.magisk\n",
        "Row: 0 _id=31, relative_path=Download/, _display_name=magisk_patched-a.img, owner_package_name=not a package\n",
    ] {
        assert!(br::parse_media_owners(bad).is_err(), "{bad:?}");
    }
    // (a name with "Exception" in it is just a name)
    let exc = "Row: 0 _id=4, relative_path=Download/, _display_name=magisk_patched_Exception.img, owner_package_name=com.example.planter\n\
               Row: 1 _id=5, relative_path=Download/, _display_name=magisk_patched-1_AbCdE.img, owner_package_name=com.topjohnwu.magisk\n";
    assert!(pick(exc, "magisk_patched-1_AbCdE.img").is_ok());
    assert!(
        br::parse_media_owners("No result found.\n")
            .unwrap()
            .is_empty()
    );
}
