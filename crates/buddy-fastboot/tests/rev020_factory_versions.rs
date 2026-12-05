//! Review 0.2.0 (correctness F1, L7, I2): the factory image's versions as
//! Google ships them. The radio file names are lower case
//! (`radio-oriole-g5123b-145971-250103-b-12866815.img`), the version
//! android-info.txt asks for - the one `getvar version-baseband` reports -
//! has `-B-`. The requirement against the phone's getvar stays exact, as
//! fastboot's `CheckRequirement` compares it.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use buddy_fastboot::factory::{Factory, check, parse_android_info, version_cmp};

fn vars(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
    kv.iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn factory(device: &str, build: &str, bl: &str, radio: Option<&str>, info: &str) -> Factory {
    Factory {
        path: format!("/x/{device}-{build}-factory-1234abcd.zip").into(),
        device: device.into(),
        bootloader: Some((
            format!("{device}-{build}/bootloader-{device}-{bl}.img"),
            bl.into(),
        )),
        radio: radio.map(|r| (format!("{device}-{build}/radio-{device}-{r}.img"), r.into())),
        image: (
            format!("{device}-{build}/image-{device}-{build}.zip"),
            build.into(),
        ),
        info: parse_android_info(info),
        partitions: vec!["boot".into(), "init_boot".into(), "vendor_boot".into()],
    }
}

/// The reviewer's repro: a genuine Pixel 6 (oriole) layout.
#[test]
fn factory_radio_version_from_the_file_name_matches_android_info() {
    let info = "require board=oriole\n\
                require version-bootloader=slider-1.3-12345678\n\
                require version-baseband=g5123b-145971-250103-B-12866815\n";
    let f = factory(
        "oriole",
        "bp1a.250105.004",
        "slider-1.3-12345678",
        Some("g5123b-145971-250103-b-12866815"),
        info,
    );
    let phone = vars(&[
        ("product", "oriole"),
        ("unlocked", "yes"),
        ("version-bootloader", "slider-1.3-11403390"),
        ("version-baseband", "g5123b-133710-240119-B-11284331"),
    ]);
    let fit = check(&f, &phone);
    assert!(
        fit.ok(),
        "a genuine factory image refused: {:?}",
        fit.refusals
    );
}

/// Pixel 8 (shiba, Tensor G3): `g5300q-…-b-…` named, `G5300Q`-style
/// spellings in either place are the same version.
#[test]
fn a_tensor_g3_radio_in_any_case_is_its_version() {
    for (file, want) in [
        (
            "g5300q-241205-250127-b-12973597",
            "g5300q-241205-250127-B-12973597",
        ),
        (
            "g5300q-241205-250127-b-12973597",
            "G5300Q-241205-250127-B-12973597",
        ),
    ] {
        let info = format!(
            "require board=shiba\nrequire version-bootloader=ripcurrent-15.2-12748207\nrequire version-baseband={want}\n"
        );
        let f = factory(
            "shiba",
            "bp1a.250305.019",
            "ripcurrent-15.2-12748207",
            Some(file),
            &info,
        );
        let phone = vars(&[
            ("product", "shiba"),
            ("unlocked", "yes"),
            ("version-bootloader", "ripcurrent-15.1-12000000"),
            ("version-baseband", "g5300q-240101-240202-B-11000000"),
        ]);
        let fit = check(&f, &phone);
        assert!(fit.ok(), "{file} vs {want}: {:?}", fit.refusals);
    }
}

/// A Qualcomm Pixel (redfin, Pixel 5): `g7250-…-B-…`.
#[test]
fn a_qualcomm_radio_with_its_b_passes() {
    let info = "require board=redfin\nrequire version-bootloader=r8-0.4-7617406\nrequire version-baseband=g7250-00195-220106-B-8059159\n";
    let f = factory(
        "redfin",
        "tp1a.221005.002",
        "r8-0.4-7617406",
        Some("g7250-00195-220106-b-8059159"),
        info,
    );
    let phone = vars(&[
        ("product", "redfin"),
        ("unlocked", "yes"),
        ("version-bootloader", "r8-0.4-7617406"),
        ("version-baseband", "g7250-00195-220106-B-8059159"),
    ]);
    let fit = check(&f, &phone);
    assert!(fit.ok(), "{:?}", fit.refusals);
    // (the same version: no "goes back" note)
    assert!(
        !fit.notes.iter().any(|n| n.contains("goes back")),
        "{:?}",
        fit.notes
    );
}

/// A real mix-up is still refused: another radio than android-info asks.
#[test]
fn another_radio_than_android_info_asks_is_still_refused() {
    let info = "require board=oriole\nrequire version-bootloader=slider-1.3-12345678\nrequire version-baseband=g5123b-145971-250103-B-12866815\n";
    let f = factory(
        "oriole",
        "bp1a.250105.004",
        "slider-1.3-12345678",
        Some("g5123b-130000-240101-b-11111111"),
        info,
    );
    let phone = vars(&[
        ("product", "oriole"),
        ("unlocked", "yes"),
        ("version-bootloader", "slider-1.3-11403390"),
    ]);
    let fit = check(&f, &phone);
    assert!(
        fit.refusals.iter().any(|r| r.contains("radio")),
        "{:?}",
        fit.refusals
    );
}

/// The requirement against the phone's own getvar stays exact (fastboot
/// compares byte for byte): a ZIP without a radio needs the phone's radio
/// spelled as android-info spells it.
#[test]
fn the_phone_s_getvar_is_compared_as_fastboot_compares_it() {
    let info = "require board=oriole\nrequire version-baseband=g5123b-145971-250103-B-12866815\n";
    let f = factory("oriole", "b", "slider-1.3-1", None, info);
    let same = vars(&[
        ("product", "oriole"),
        ("unlocked", "yes"),
        ("version-baseband", "g5123b-145971-250103-B-12866815"),
    ]);
    assert!(check(&f, &same).ok(), "{:?}", check(&f, &same));
    let mut other = same.clone();
    other.insert(
        "version-baseband".into(),
        "g5123b-145971-250103-b-12866815".into(),
    );
    assert!(!check(&f, &other).ok());
}

/// L7: fastboot's pattern makes `require` optional - a bare line counts.
#[test]
fn a_bare_name_value_line_is_a_requirement() {
    let i = parse_android_info("board=oriole|raven\nversion-bootloader = slider-1.3-1\n");
    assert_eq!(i.requires.len(), 2, "{i:?}");
    assert_eq!(i.requires[0].var, "product");
    assert_eq!(i.requires[0].values, vec!["oriole", "raven"]);
    assert!(!i.requires[0].reject);
    assert_eq!(i.requires[1].var, "version-bootloader");
    let f = factory("oriole", "b", "slider-1.3-1", None, "board=raven\n");
    let phone = vars(&[("product", "oriole"), ("unlocked", "yes")]);
    assert!(
        check(&f, &phone)
            .refusals
            .iter()
            .any(|r| r.contains("wrong product")),
        "a bare board= line is not ignored"
    );
}

/// I2: radios compare - the `B` part is a word, the same in both.
#[test]
fn radio_versions_compare() {
    assert_eq!(
        version_cmp(
            "g5123b-133710-240119-B-11284331",
            "g5123b-145971-250103-b-12866815"
        ),
        Some(Ordering::Less)
    );
    assert_eq!(
        version_cmp(
            "g5123b-145971-250103-b-12866815",
            "G5123B-145971-250103-B-12866815"
        ),
        Some(Ordering::Equal)
    );
    assert_eq!(version_cmp("g5123b-1-B-2", "g5123b-1-C-2"), None);
    assert_eq!(
        version_cmp("slider-1.2-8318357", "slider-1.3-9009001"),
        Some(Ordering::Less)
    );
    // the radio note fires now
    let info = "require board=oriole\nrequire version-baseband=g5123b-133710-240119-B-11284331\n";
    let f = factory(
        "oriole",
        "b",
        "slider-1.3-1",
        Some("g5123b-133710-240119-b-11284331"),
        info,
    );
    let phone = vars(&[
        ("product", "oriole"),
        ("unlocked", "yes"),
        ("version-bootloader", "slider-1.3-1"),
        ("version-baseband", "g5123b-145971-250103-B-12866815"),
    ]);
    let fit = check(&f, &phone);
    assert!(fit.ok(), "{:?}", fit.refusals);
    assert!(
        fit.notes.iter().any(|n| n.contains("radio goes back")),
        "{:?}",
        fit.notes
    );
}
