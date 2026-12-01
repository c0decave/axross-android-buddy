//! The runtime catches panics at every thread and job boundary; that only
//! works while the release build unwinds (design 5.5).

#[test]
fn the_release_profile_unwinds() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml");
    let toml = std::fs::read_to_string(path).unwrap();
    let mut section = "";
    let mut panic_setting = None;
    for line in toml.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == "panic"
        {
            assert_ne!(v.trim(), "\"abort\"", "{section} aborts on panic");
            if section == "[profile.release]" {
                panic_setting = Some(v.trim().to_owned());
            }
        }
    }
    assert_eq!(panic_setting.as_deref(), Some("\"unwind\""));
}
