//! Which phones the AT channel is for, and why (crate::pixel has the
//! Pixel table and its reasons; docs/README-full.md, "Modem", shows it).
//!
//! | phone | AT channel | verdict |
//! |---|---|---|
//! | Pixel 6-8 (Tensor G1-G3, Exynos 5123/5300) | `/dev/umts_router` | supported (root) |
//! | Pixel 9 / 9a (Tensor G4, Exynos 5400/5300) | `/dev/umts_router` expected | unverified: only when asked |
//! | Pixel 10 (Tensor G5, MediaTek) | none | not supported |
//! | Pixel 1-5a (Qualcomm) | none on the phone | not supported (a serial modem of this computer may be) |
//! | Pixel Tablet | none (no modem) | not supported |
//! | other phones with the node | `/dev/umts_router` | unverified: only when asked |
//! | other Qualcomm phones (QMI/MBIM) | none | not supported |
//!
//! Android 10 to 17 (API 29-37). Root is needed: an ordinary app (and the
//! shell) cannot open a `radio_device` node.

use buddy_device::Device;

use crate::phone::CHANNEL;
use crate::pixel::{self, Level};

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

/// What the phone is, as the table sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Its modem's channel is confirmed, and the node is there.
    Supported,
    /// The channel is expected (or the node is there on a phone outside
    /// the table): tried only when the user asks.
    Unverified(String),
    /// Not this way (the text says why and what else there is).
    Unsupported(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Support {
    pub device: String,
    pub model: String,
    pub soc: String,
    /// The modem chip ("Samsung Exynos 5300 (Shannon)", "unknown").
    pub modem: String,
    pub api: Option<u32>,
    pub release: String,
    /// `gsm.version.baseband` (the modem firmware's version).
    pub baseband: String,
    /// The channel node exists (looked at without root).
    pub channel: bool,
    /// The AT transport chosen for this model, when there is one.
    pub transport: Option<&'static str>,
    /// What the Pixel table says (None: not a Pixel it knows).
    pub pixel: Option<pixel::Detected>,
    pub verdict: Verdict,
}

impl Support {
    /// One line for the window.
    pub fn summary(&self) -> String {
        let what = match &self.verdict {
            Verdict::Supported => format!("supported: AT through {CHANNEL} (root)"),
            Verdict::Unverified(w) | Verdict::Unsupported(w) => w.clone(),
        };
        format!(
            "{} ({}), SoC {}, modem {}, Android {} (API {}): {what}",
            if self.model.is_empty() {
                "?"
            } else {
                &self.model
            },
            self.device,
            if self.soc.is_empty() { "?" } else { &self.soc },
            self.modem,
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
    let det = pixel::detect(&get);
    let is_pixel = det.model.is_some() || matches!(det.soc, Some(pixel::Soc::Tensor(_)));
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
    let name = det.model.map(|m| m.name).unwrap_or("this phone").to_owned();
    let verdict = if api.is_some_and(|a| !API.contains(&a)) {
        Verdict::Unsupported(format!(
            "Android API {} is outside the supported range {}-{} (Android 10-17)",
            api.unwrap_or(0),
            API.start(),
            API.end()
        ))
    } else if is_pixel {
        match (det.level, channel) {
            (Level::Confirmed, true) => Verdict::Supported,
            (Level::Confirmed, false) => Verdict::Unsupported(format!(
                "a {name} without {CHANNEL}: its kernel does not offer the AT channel here (another ROM?)"
            )),
            (Level::Expected, true) => Verdict::Unverified(det.why.clone()),
            (Level::Expected, false) => Verdict::Unsupported(format!(
                "{} - and {CHANNEL} is not there on this phone",
                det.why
            )),
            (Level::NotSupported, _) => Verdict::Unsupported(det.why.clone()),
        }
    } else if qualcomm {
        Verdict::Unsupported(
            "a Qualcomm modem: QMI/MBIM, no text AT channel this way - a serial port of the phone (diag or modem USB mode) may answer AT on this computer".into(),
        )
    } else if channel {
        Verdict::Unverified(format!(
            "not a Pixel the table knows, but {CHANNEL} is there: unverified - tried only when you ask"
        ))
    } else {
        Verdict::Unsupported(format!(
            "not a Pixel the table knows and no {CHANNEL}: no AT channel this way - a USB modem or a phone in modem mode can be used on this computer"
        ))
    };
    let transport = match &verdict {
        Verdict::Supported | Verdict::Unverified(_) => Some(CHANNEL),
        Verdict::Unsupported(_) => None,
    };
    Support {
        model: {
            let m = get("ro.product.model");
            if m.is_empty() {
                det.model.map(|r| r.name.to_owned()).unwrap_or_default()
            } else {
                m
            }
        },
        soc: match det.soc {
            Some(s) => s.to_string(),
            None if !get("ro.soc.model").is_empty() => get("ro.soc.model"),
            None => platform.to_ascii_uppercase(),
        },
        modem: det.modem.to_string(),
        device,
        api,
        release: get("ro.build.version.release"),
        baseband: get("gsm.version.baseband"),
        channel,
        transport,
        pixel: is_pixel.then_some(det),
        verdict,
    }
}

/// What the phone shows of root without asking for it (`su` is never
/// run here: Magisk would ask on the phone).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootHint {
    /// adbd runs as root (a userdebug or eng build).
    Adbd,
    /// An `su` is installed (Magisk and the like): root is asked for at
    /// Connect, on the phone.
    SuInstalled,
    /// Neither: the AT channel cannot be opened.
    None,
}

/// Reads the properties, looks for the channel and for `su` (no root
/// needed, nothing asked on the phone; on a worker).
pub fn detect(dev: &Device) -> Result<(Support, RootHint), String> {
    let props = buddy_device::info::props(dev, PROPS).map_err(|e| e.to_string())?;
    let ctl = buddy_adb::Ctl::timeout(buddy_device::SHORT);
    let channel = dev
        .run(&buddy_device::Cmd::new("ls").lit("-l").lit(CHANNEL), &ctl)
        .map(|o| o.status == 0 && o.stdout.first() == Some(&b'c'))
        .map_err(|e| e.to_string())?;
    let uid = dev
        .run(&buddy_device::Cmd::new("id").lit("-u"), &ctl)
        .map(|o| o.stdout_text().trim() == "0")
        .unwrap_or(false);
    let su = !uid
        && dev
            .run(&buddy_device::Cmd::new("which").lit("su"), &ctl)
            .map(|o| o.status == 0 && !o.stdout_text().trim().is_empty())
            .unwrap_or(false);
    let root = if uid {
        RootHint::Adbd
    } else if su {
        RootHint::SuInstalled
    } else {
        RootHint::None
    };
    Ok((judge(&props, channel), root))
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
            ("gsm.version.baseband", "g5300q-241205-250127-B-12973597"),
        ]);
        let s = judge(&p, true);
        assert_eq!(s.verdict, Verdict::Supported);
        assert_eq!(s.soc, "Google Tensor G2 (GS201)");
        assert_eq!(s.modem, "Samsung Exynos 5300 (Shannon)");
        assert_eq!(s.transport, Some(CHANNEL));
        assert!(matches!(judge(&p, false).verdict, Verdict::Unsupported(_)));
        assert_eq!(judge(&p, false).transport, None);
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
        // a Pixel 10: never, node or not
        let p10 = props(&[
            ("ro.product.device", "frankel"),
            ("ro.build.version.sdk", "36"),
        ]);
        assert!(
            matches!(judge(&p10, true).verdict, Verdict::Unsupported(w) if w.contains("MediaTek"))
        );
        // a Qualcomm Pixel: never on the phone
        let p5 = props(&[
            ("ro.product.device", "redfin"),
            ("ro.board.platform", "lito"),
            ("ro.build.version.sdk", "34"),
        ]);
        let s5 = judge(&p5, true);
        assert!(matches!(&s5.verdict, Verdict::Unsupported(w) if w.contains("Qualcomm")));
        assert_eq!(s5.soc, "Qualcomm Snapdragon 765G (SM7250)");
        let qc = props(&[
            ("ro.product.device", "x"),
            ("ro.board.platform", "kalama"),
            ("ro.soc.manufacturer", "QTI"),
            ("ro.build.version.sdk", "34"),
        ]);
        assert!(
            matches!(judge(&qc, false).verdict, Verdict::Unsupported(w) if w.contains("Qualcomm"))
        );
        assert!(judge(&qc, false).pixel.is_none());
        let other = props(&[("ro.product.device", "a52"), ("ro.build.version.sdk", "33")]);
        assert!(matches!(
            judge(&other, true).verdict,
            Verdict::Unverified(_)
        ));
        assert!(judge(&p, true).summary().contains("Pixel 7"));
    }
}
