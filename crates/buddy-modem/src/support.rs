//! Which phones the AT channel is for: the research tool's support matrix.
//!
//! | family | SoC | channel | status |
//! |---|---|---|---|
//! | Pixel 6 / 6 Pro / 6a | GS101 | `/dev/umts_router` | device tree confirmed |
//! | Pixel 7 / 7 Pro / 7a / Fold | GS201 | `/dev/umts_router` | GS201 configuration confirmed |
//! | Pixel 8 / 8 Pro / 8a | Zuma | `/dev/umts_router` | Zuma configuration confirmed |
//! | other Samsung/Shannon devices | - | depends | unverified: tried only when asked |
//! | Qualcomm (QMI/MBIM) | - | none | no text AT port this way |
//!
//! Android 10 to 17 (API 29-37). Root is needed: an ordinary app (and the
//! shell) cannot open a `radio_device` node.

use buddy_device::Device;

use crate::phone::CHANNEL;

/// A Pixel the matrix names: (codename, model, SoC).
pub const MATRIX: &[(&str, &str, &str)] = &[
    ("oriole", "Pixel 6", "GS101"),
    ("raven", "Pixel 6 Pro", "GS101"),
    ("bluejay", "Pixel 6a", "GS101"),
    ("panther", "Pixel 7", "GS201"),
    ("cheetah", "Pixel 7 Pro", "GS201"),
    ("lynx", "Pixel 7a", "GS201"),
    ("felix", "Pixel Fold", "GS201"),
    ("shiba", "Pixel 8", "Zuma"),
    ("husky", "Pixel 8 Pro", "Zuma"),
    ("akita", "Pixel 8a", "Zuma"),
];

/// The Android API levels of the research tool (Android 10-17).
pub const API: std::ops::RangeInclusive<u32> = 29..=37;

/// The properties [`detect`] reads.
pub const PROPS: &[&str] = &[
    "ro.product.device",
    "ro.product.model",
    "ro.product.manufacturer",
    "ro.board.platform",
    "ro.soc.manufacturer",
    "ro.soc.model",
    "ro.build.version.sdk",
    "ro.build.version.release",
    "gsm.version.baseband",
];

/// What the phone is, as the matrix sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// In the matrix, with the channel there.
    Supported,
    /// Not in the matrix, but it has the channel: tried only when the user
    /// asks (the research tool's "check with --device").
    Unverified(String),
    /// Not this way (the text says why and what else there is).
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Support {
    pub device: String,
    pub model: String,
    pub soc: String,
    pub api: Option<u32>,
    pub release: String,
    pub baseband: String,
    /// The channel node exists (looked at without root).
    pub channel: bool,
    pub verdict: Verdict,
}

impl Support {
    /// One line for the window.
    pub fn summary(&self) -> String {
        let what = match &self.verdict {
            Verdict::Supported => "supported (research tool's matrix)".to_owned(),
            Verdict::Unverified(w) | Verdict::Unsupported(w) => w.clone(),
        };
        format!(
            "{} ({}), SoC {}, Android {} (API {}): {what}",
            self.model,
            self.device,
            if self.soc.is_empty() { "?" } else { &self.soc },
            if self.release.is_empty() {
                "?"
            } else {
                &self.release
            },
            self.api.map_or("?".into(), |a| a.to_string()),
        )
    }
}

/// The verdict from the properties (key, value) and whether the channel
/// node is there.
pub fn judge(props: &[(String, String)], channel: bool) -> Support {
    let get = |k: &str| {
        props
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.trim().to_owned())
            .unwrap_or_default()
    };
    let device = get("ro.product.device");
    let api: Option<u32> = get("ro.build.version.sdk").parse().ok();
    let platform = get("ro.board.platform").to_ascii_lowercase();
    let soc_maker = get("ro.soc.manufacturer").to_ascii_lowercase();
    let row = MATRIX.iter().find(|(c, _, _)| *c == device);
    let soc = match row {
        Some((_, _, s)) => (*s).to_owned(),
        None if !get("ro.soc.model").is_empty() => get("ro.soc.model"),
        None => platform.to_ascii_uppercase(),
    };
    let qualcomm = soc_maker.contains("qti")
        || soc_maker.contains("qualcomm")
        || [
            "msm",
            "sdm",
            "sm",
            "lahaina",
            "taro",
            "kalama",
            "pineapple",
            "sun",
            "kona",
            "lito",
            "holi",
            "parrot",
            "crow",
        ]
        .iter()
        .any(|p| platform.starts_with(p));
    let verdict = if api.is_some_and(|a| !API.contains(&a)) {
        Verdict::Unsupported(format!(
            "Android API {} is outside the supported range {}-{} (Android 10-17)",
            api.unwrap_or(0),
            API.start(),
            API.end()
        ))
    } else if row.is_some() && channel {
        Verdict::Supported
    } else if row.is_some() {
        Verdict::Unsupported(format!(
            "a {} without {CHANNEL}: its kernel does not offer the AT channel",
            row.map(|r| r.1).unwrap_or("Pixel")
        ))
    } else if qualcomm {
        Verdict::Unsupported(
            "a Qualcomm modem: QMI/MBIM, no text AT channel this way - a serial port of the phone (diag or modem USB mode) may answer AT on this computer".into(),
        )
    } else if channel {
        Verdict::Unverified(format!(
            "not in the matrix (Pixel 6-8), but {CHANNEL} is there: unverified - tried only when you ask"
        ))
    } else {
        Verdict::Unsupported(format!(
            "not in the matrix (Pixel 6-8) and no {CHANNEL}: no AT channel this way - a USB modem or a phone in modem mode can be used on this computer"
        ))
    };
    Support {
        model: {
            let m = get("ro.product.model");
            if m.is_empty() {
                row.map(|r| r.1.to_owned()).unwrap_or_default()
            } else {
                m
            }
        },
        device,
        soc,
        api,
        release: get("ro.build.version.release"),
        baseband: get("gsm.version.baseband"),
        channel,
        verdict,
    }
}

/// Reads the properties and looks for the channel (no root needed; on a
/// worker).
pub fn detect(dev: &Device) -> Result<Support, String> {
    let props = buddy_device::info::props(dev, PROPS).map_err(|e| e.to_string())?;
    let channel = dev
        .run(
            &buddy_device::Cmd::new("ls").lit("-l").lit(CHANNEL),
            &buddy_adb::Ctl::timeout(buddy_device::SHORT),
        )
        .map(|o| o.status == 0 && o.stdout.first() == Some(&b'c'))
        .map_err(|e| e.to_string())?;
    Ok(judge(&props, channel))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(kv: &[(&str, &str)]) -> Vec<(String, String)> {
        kv.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_matrix() {
        let p = props(&[
            ("ro.product.device", "panther"),
            ("ro.product.model", "Pixel 7"),
            ("ro.build.version.sdk", "35"),
        ]);
        let s = judge(&p, true);
        assert_eq!(s.verdict, Verdict::Supported);
        assert_eq!(s.soc, "GS201");
        assert!(matches!(judge(&p, false).verdict, Verdict::Unsupported(_)));
        let old = props(&[
            ("ro.product.device", "oriole"),
            ("ro.build.version.sdk", "28"),
        ]);
        assert!(
            matches!(judge(&old, true).verdict, Verdict::Unsupported(w) if w.contains("API 28"))
        );
        let next = props(&[
            ("ro.product.device", "akita"),
            ("ro.build.version.sdk", "38"),
        ]);
        assert!(matches!(
            judge(&next, true).verdict,
            Verdict::Unsupported(_)
        ));
        let p9 = props(&[
            ("ro.product.device", "tokay"),
            ("ro.board.platform", "zumapro"),
            ("ro.build.version.sdk", "35"),
        ]);
        assert!(matches!(judge(&p9, true).verdict, Verdict::Unverified(_)));
        assert!(matches!(judge(&p9, false).verdict, Verdict::Unsupported(_)));
        let qc = props(&[
            ("ro.product.device", "x"),
            ("ro.board.platform", "kalama"),
            ("ro.soc.manufacturer", "QTI"),
            ("ro.build.version.sdk", "34"),
        ]);
        assert!(
            matches!(judge(&qc, false).verdict, Verdict::Unsupported(w) if w.contains("Qualcomm"))
        );
        assert!(judge(&p, true).summary().contains("Pixel 7"));
    }
}
