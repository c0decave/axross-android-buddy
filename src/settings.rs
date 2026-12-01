//! Settings kept between runs: a small JSON file in the user's config
//! folder (`BUDDY_CONFIG_DIR` overrides it), 0600, written whole (a part
//! file renamed). Read before the window opens; written by a worker a
//! second after a change. A file that cannot be read is set aside
//! (`.corrupt`) and the defaults used.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Accept a companion build that is not a pinned release.
    pub allow_unpinned: bool,
    pub use_companion: bool,
    /// Messages: numbers and texts hidden.
    pub privacy: bool,
    pub preview: bool,
    /// "skip", "overwrite" or "newer".
    pub conflict: String,
    /// The PC side's folder.
    pub pc_folder: Option<PathBuf>,
    pub fastboot: Option<PathBuf>,
    pub window: Option<[f32; 2]>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            allow_unpinned: false,
            use_companion: true,
            privacy: false,
            preview: true,
            conflict: "skip".into(),
            pc_folder: None,
            fastboot: None,
            window: None,
        }
    }
}

pub fn path() -> PathBuf {
    std::env::var_os("BUDDY_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(dirs::config_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("axross-android-buddy")
        .join("settings.json")
}

pub fn load() -> Settings {
    let p = path();
    let Ok(bytes) = fs::read(&p) else {
        return Settings::default();
    };
    match serde_json::from_slice(&bytes) {
        Ok(s) => s,
        Err(_) => {
            let _ = fs::rename(&p, p.with_extension("json.corrupt"));
            Settings::default()
        }
    }
}

pub fn save(s: &Settings) -> std::io::Result<()> {
    let p = path();
    let dir = p.parent().unwrap();
    fs::create_dir_all(dir)?;
    let part = p.with_extension(format!("json.part-{}", std::process::id()));
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&part)?;
    f.write_all(&serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&part, &p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_unknown_fields() {
        let s: Settings = serde_json::from_str(r#"{"privacy": true, "something_new": 1}"#).unwrap();
        assert!(s.privacy && s.use_companion && s.preview);
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
