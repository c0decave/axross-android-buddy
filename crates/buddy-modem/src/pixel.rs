//! Google Pixel models: which SoC and which modem each one has, and so
//! which AT channel (if any) the Modem tab can use on it.
//!
//! The model knowledge follows the author's Pixel modem research
//! (pixel-at-tool's docs/SUPPORT-MATRIX.md and docs/TRANSPORT.md, its
//! firmware/AT-KOMMANDOS.md - the firmware builds analysed - and lexipwn
//! NG's device check, which reads the same properties as [`PROPS`]):
//!
//! - the Shannon modems of the Tensor G1-G3 Pixels (Exynos 5123 in GS101,
//!   Exynos 5300 beside GS201 and Zuma) take text AT on `/dev/umts_router`
//!   (`IPC_RAW`, `EXYNOS_CH_ID_BT_DUN`): the GS101 and Zuma device trees
//!   name it, the GS201 configuration too; the catalog's 1,269 commands
//!   come from the g5123b (Pixel 6) and g5300q (Pixel 7 / 7 Pro) firmware;
//! - the Tensor G4 Pixels keep a Samsung modem (Exynos 5400; the 9a an
//!   Exynos 5300) and the same driver family, so the channel is expected -
//!   but no G4 firmware was analysed: "unverified", tried only when asked;
//! - the Tensor G5 Pixels (Pixel 10) have a MediaTek modem: no Shannon
//!   channel, and MediaTek's AT path was not researched - not supported;
//! - the Qualcomm Pixels (Pixel 1 - 5a) speak QMI to Android: no text AT
//!   node this program uses - not supported on the phone (a USB modem
//!   configuration of a rooted phone can show up as a serial modem of this
//!   computer, which the serial side talks to);
//! - the Pixel Tablet has no cellular modem.
//!
//! Detection: `ro.product.device` (the codename) picks the row; the
//! baseband version (`gsm.version.baseband`, e.g. `g5123b-145971-...`)
//! names the modem chip and wins over the row where they differ; without a
//! row, `ro.soc.model` / `ro.board.platform` name the Tensor generation.

use std::fmt;

/// The Tensor generation (or the Qualcomm SoC) of a Pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Soc {
    /// Google Tensor G<n> (1 = GS101, 2 = GS201, 3 = Zuma, 4 = Zuma Pro,
    /// 5 = Laguna; a newer one by its number).
    Tensor(u8),
    /// A Qualcomm Snapdragon (its name).
    Qualcomm(&'static str),
}

impl fmt::Display for Soc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Soc::Tensor(1) => f.write_str("Google Tensor G1 (GS101)"),
            Soc::Tensor(2) => f.write_str("Google Tensor G2 (GS201)"),
            Soc::Tensor(3) => f.write_str("Google Tensor G3 (Zuma)"),
            Soc::Tensor(4) => f.write_str("Google Tensor G4 (Zuma Pro)"),
            Soc::Tensor(5) => f.write_str("Google Tensor G5"),
            Soc::Tensor(n) => write!(f, "Google Tensor G{n}"),
            Soc::Qualcomm(n) => write!(f, "Qualcomm {n}"),
        }
    }
}

/// The modem chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modem {
    /// A Samsung Exynos (Shannon) modem: 5123, 5300, 5400, ...
    Exynos(u16),
    /// A MediaTek modem (its name).
    MediaTek(&'static str),
    /// The Snapdragon's own modem.
    Qualcomm,
    /// No cellular modem (a Wi-Fi-only tablet).
    None,
    /// Not known.
    Unknown,
}

impl fmt::Display for Modem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Modem::Exynos(n) => write!(f, "Samsung Exynos {n} (Shannon)"),
            Modem::MediaTek(n) => write!(f, "MediaTek {n}"),
            Modem::Qualcomm => f.write_str("Qualcomm (in the Snapdragon)"),
            Modem::None => f.write_str("none (no cellular modem)"),
            Modem::Unknown => f.write_str("unknown"),
        }
    }
}

/// How far the AT channel is established for a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// `/dev/umts_router`, confirmed by the research (device tree or SoC
    /// configuration, and analysed firmware of the family).
    Confirmed,
    /// `/dev/umts_router` expected (a Shannon modem of the same driver
    /// family), not confirmed: tried only when the user asks.
    Expected,
    /// No AT channel this program can use on the phone.
    NotSupported,
}

/// A Pixel model of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    /// `ro.product.device`.
    pub codename: &'static str,
    pub name: &'static str,
    pub soc: Soc,
    pub modem: Modem,
}

/// The AT channel of a Shannon modem.
pub const UMTS_ROUTER: &str = "/dev/umts_router";

/// Every Pixel phone and tablet, oldest first.
pub const MODELS: &[Model] = &[
    // Qualcomm (QMI to Android)
    q("sailfish", "Pixel", "Snapdragon 821 (MSM8996)"),
    q("marlin", "Pixel XL", "Snapdragon 821 (MSM8996)"),
    q("walleye", "Pixel 2", "Snapdragon 835 (MSM8998)"),
    q("taimen", "Pixel 2 XL", "Snapdragon 835 (MSM8998)"),
    q("blueline", "Pixel 3", "Snapdragon 845 (SDM845)"),
    q("crosshatch", "Pixel 3 XL", "Snapdragon 845 (SDM845)"),
    q("sargo", "Pixel 3a", "Snapdragon 670 (SDM670)"),
    q("bonito", "Pixel 3a XL", "Snapdragon 670 (SDM670)"),
    q("flame", "Pixel 4", "Snapdragon 855 (SM8150)"),
    q("coral", "Pixel 4 XL", "Snapdragon 855 (SM8150)"),
    q("sunfish", "Pixel 4a", "Snapdragon 730G (SM7150)"),
    q("bramble", "Pixel 4a (5G)", "Snapdragon 765G (SM7250)"),
    q("redfin", "Pixel 5", "Snapdragon 765G (SM7250)"),
    q("barbet", "Pixel 5a", "Snapdragon 765G (SM7250)"),
    // Tensor G1: GS101 + Exynos 5123
    t("oriole", "Pixel 6", 1, Modem::Exynos(5123)),
    t("raven", "Pixel 6 Pro", 1, Modem::Exynos(5123)),
    t("bluejay", "Pixel 6a", 1, Modem::Exynos(5123)),
    // Tensor G2: GS201 + Exynos 5300
    t("panther", "Pixel 7", 2, Modem::Exynos(5300)),
    t("cheetah", "Pixel 7 Pro", 2, Modem::Exynos(5300)),
    t("lynx", "Pixel 7a", 2, Modem::Exynos(5300)),
    t("felix", "Pixel Fold", 2, Modem::Exynos(5300)),
    t("tangorpro", "Pixel Tablet", 2, Modem::None),
    // Tensor G3: Zuma + Exynos 5300
    t("shiba", "Pixel 8", 3, Modem::Exynos(5300)),
    t("husky", "Pixel 8 Pro", 3, Modem::Exynos(5300)),
    t("akita", "Pixel 8a", 3, Modem::Exynos(5300)),
    // Tensor G4: Zuma Pro + Exynos 5400 (the 9a: 5300)
    t("tokay", "Pixel 9", 4, Modem::Exynos(5400)),
    t("caiman", "Pixel 9 Pro", 4, Modem::Exynos(5400)),
    t("komodo", "Pixel 9 Pro XL", 4, Modem::Exynos(5400)),
    t("comet", "Pixel 9 Pro Fold", 4, Modem::Exynos(5400)),
    t("tegu", "Pixel 9a", 4, Modem::Exynos(5300)),
    // Tensor G5 + MediaTek
    t("frankel", "Pixel 10", 5, Modem::MediaTek("T900")),
    t("blazer", "Pixel 10 Pro", 5, Modem::MediaTek("T900")),
    t("mustang", "Pixel 10 Pro XL", 5, Modem::MediaTek("T900")),
    t("rango", "Pixel 10 Pro Fold", 5, Modem::MediaTek("T900")),
];

const fn q(codename: &'static str, name: &'static str, soc: &'static str) -> Model {
    Model {
        codename,
        name,
        soc: Soc::Qualcomm(soc),
        modem: Modem::Qualcomm,
    }
}

const fn t(codename: &'static str, name: &'static str, g: u8, modem: Modem) -> Model {
    Model {
        codename,
        name,
        soc: Soc::Tensor(g),
        modem,
    }
}

/// The model of a codename (`ro.product.device`).
pub fn model(codename: &str) -> Option<&'static Model> {
    let c = codename.trim();
    MODELS.iter().find(|m| m.codename.eq_ignore_ascii_case(c))
}

/// The Shannon modems whose firmware the research analysed and whose
/// channel a device tree or SoC configuration names.
pub const CONFIRMED_EXYNOS: &[u16] = &[5123, 5300];

/// The AT channel's level for a SoC and modem, and why - the table's rule.
pub fn level(soc: Option<Soc>, modem: Modem) -> (Level, String) {
    match (soc, modem) {
        (_, Modem::None) => (
            Level::NotSupported,
            "no cellular modem: nothing to talk AT to".into(),
        ),
        (_, Modem::Qualcomm) | (Some(Soc::Qualcomm(_)), Modem::Unknown) => (
            Level::NotSupported,
            "a Qualcomm modem speaks QMI to Android: there is no text AT node this program uses on the phone - with root, a USB modem configuration of the phone may show a serial modem on this computer (Serial modems)".into(),
        ),
        (_, Modem::MediaTek(n)) => (
            Level::NotSupported,
            format!(
                "a MediaTek {n} modem: no Shannon {UMTS_ROUTER}, and MediaTek's AT path was not researched - not supported"
            ),
        ),
        (Some(Soc::Tensor(g)), Modem::Exynos(n)) if g <= 3 && CONFIRMED_EXYNOS.contains(&n) => (
            Level::Confirmed,
            format!(
                "Exynos {n}: {UMTS_ROUTER} (IPC_RAW, BT_DUN channel) confirmed by the research - device tree / SoC configuration and analysed firmware"
            ),
        ),
        (_, Modem::Exynos(n)) => (
            Level::Expected,
            format!(
                "Exynos {n}: the same Shannon driver family, so {UMTS_ROUTER} is expected - but this combination's firmware was not analysed: unverified, tried only when you ask"
            ),
        ),
        (Some(Soc::Tensor(g)), Modem::Unknown) if g >= 5 => (
            Level::NotSupported,
            format!(
                "Tensor G{g}: from G5 on the modem is not a Shannon one (the baseband does not say otherwise) - not supported"
            ),
        ),
        (Some(Soc::Tensor(_)), Modem::Unknown) => (
            Level::Expected,
            format!(
                "a Tensor Pixel whose modem the baseband does not name: {UMTS_ROUTER} is expected, unverified - tried only when you ask"
            ),
        ),
        (None, Modem::Unknown) => (
            Level::NotSupported,
            "not a Pixel this table knows, and no modem named".into(),
        ),
    }
}

/// The Tensor generation from `ro.soc.model` or `ro.board.platform`
/// ("GS101", "Tensor G3", "zumapro", ...).
pub fn tensor_of(soc_model: &str, platform: &str) -> Option<u8> {
    for v in [soc_model, platform] {
        let v = v.trim().to_ascii_lowercase();
        let named = match v.as_str() {
            "gs101" | "tensor" | "tensor g1" => Some(1),
            "gs201" | "tensor g2" => Some(2),
            "zuma" | "gs301" | "tensor g3" => Some(3),
            "zumapro" | "zuma pro" | "gs401" | "tensor g4" => Some(4),
            "laguna" | "tensor g5" => Some(5),
            _ => None,
        };
        if named.is_some() {
            return named;
        }
        if let Some(n) = v.strip_prefix("tensor g")
            && let Ok(n) = n.trim().parse::<u8>()
            && (1..=40).contains(&n)
        {
            return Some(n);
        }
    }
    None
}

/// The modem chip a baseband version names. Pixel basebands start with
/// the chip: `g5123b-...` (Exynos 5123), `g5300q-...`, `g5400...`; the
/// Qualcomm Pixels' with the SoC (`g7250-...`, `g845-...`, `8996-...`);
/// a MediaTek modem's with `MOLY`.
pub fn modem_of_baseband(baseband: &str) -> Modem {
    let b = baseband.trim();
    // (a dual-modem phone lists one per slot: the first)
    let b = b.split(',').next().unwrap_or("").trim();
    if b.to_ascii_uppercase().starts_with("MOLY") {
        return Modem::MediaTek("(MOLY baseband)");
    }
    let rest = b.strip_prefix(['g', 'G']).unwrap_or(b);
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return Modem::Unknown;
    }
    match digits.as_str() {
        "821" | "8996" | "835" | "8998" | "845" | "670" | "8150" | "7150" | "7250" => {
            Modem::Qualcomm
        }
        d if d.len() == 4 && d.starts_with('5') => {
            d.parse().map(Modem::Exynos).unwrap_or(Modem::Unknown)
        }
        _ => Modem::Unknown,
    }
}

/// What the properties say about a phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detected {
    /// The table's row, when the codename is in it.
    pub model: Option<&'static Model>,
    pub soc: Option<Soc>,
    pub modem: Modem,
    pub level: Level,
    /// Why, in one sentence.
    pub why: String,
    /// Where the facts disagree, or what was guessed.
    pub notes: Vec<String>,
}

/// The model, SoC, modem and channel level from the properties (`get`
/// answers a property's value, "" when unset). `google`: the maker is
/// Google (a codename outside the table is then still a Pixel).
pub fn detect(get: &dyn Fn(&str) -> String) -> Detected {
    let model = model(&get("ro.product.device"));
    let mut notes = Vec::new();
    let tensor = tensor_of(&get("ro.soc.model"), &get("ro.board.platform"));
    let soc = match (model, tensor) {
        (Some(m), Some(g)) if m.soc != Soc::Tensor(g) => {
            notes.push(format!(
                "the SoC properties say Tensor G{g}, the table {}: the table is used",
                m.soc
            ));
            Some(m.soc)
        }
        (Some(m), _) => Some(m.soc),
        (None, Some(g)) => Some(Soc::Tensor(g)),
        (None, None) => None,
    };
    let from_baseband = modem_of_baseband(&get("gsm.version.baseband"));
    let modem = match (model.map(|m| m.modem), from_baseband) {
        (Some(Modem::None), _) => Modem::None,
        (Some(t), Modem::Unknown) => t,
        (Some(t), b) if t != b => {
            notes.push(format!(
                "the baseband names {b}, the table {t}: the baseband is used"
            ));
            b
        }
        (_, b) => b,
    };
    let modem = if modem == Modem::Unknown && matches!(soc, Some(Soc::Qualcomm(_))) {
        Modem::Qualcomm
    } else {
        modem
    };
    let (level, why) = level(soc, modem);
    Detected {
        model,
        soc,
        modem,
        level,
        why,
        notes,
    }
}

/// The table as Markdown (the docs' table; a test keeps them equal).
pub fn markdown_table() -> String {
    let mut out = String::from(
        "| Model | Codename | SoC | Modem | AT channel | Status |\n|---|---|---|---|---|---|\n",
    );
    for m in MODELS {
        let (lvl, _) = level(Some(m.soc), m.modem);
        let (channel, status) = match lvl {
            Level::Confirmed => (format!("`{UMTS_ROUTER}`"), "supported (root)"),
            Level::Expected => (
                format!("`{UMTS_ROUTER}` expected"),
                "unverified: only when asked (root)",
            ),
            Level::NotSupported => ("none".to_owned(), "not supported"),
        };
        out.push_str(&format!(
            "| {} | `{}` | {} | {} | {} | {} |\n",
            m.name, m.codename, m.soc, m.modem, channel, status
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props<'a>(kv: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> String + 'a {
        move |k| {
            kv.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
                .unwrap_or_default()
        }
    }

    #[test]
    fn every_codename_once() {
        let mut seen = std::collections::BTreeSet::new();
        for m in MODELS {
            assert!(seen.insert(m.codename), "{} twice", m.codename);
            assert_eq!(model(m.codename), Some(m));
            assert_eq!(model(&m.codename.to_ascii_uppercase()), Some(m));
        }
        assert_eq!(model("not-a-pixel"), None);
    }

    /// Each row's channel level, as the docs' table states it.
    #[test]
    fn the_table_by_model() {
        let lvl = |c: &str| {
            let m = model(c).unwrap();
            level(Some(m.soc), m.modem).0
        };
        for c in [
            "oriole", "raven", "bluejay", "panther", "cheetah", "lynx", "felix", "shiba", "husky",
            "akita",
        ] {
            assert_eq!(lvl(c), Level::Confirmed, "{c}");
        }
        for c in ["tokay", "caiman", "komodo", "comet", "tegu"] {
            assert_eq!(lvl(c), Level::Expected, "{c}");
        }
        for c in [
            "frankel",
            "blazer",
            "mustang",
            "rango",
            "tangorpro",
            "sailfish",
            "marlin",
            "walleye",
            "taimen",
            "blueline",
            "crosshatch",
            "sargo",
            "bonito",
            "flame",
            "coral",
            "sunfish",
            "bramble",
            "redfin",
            "barbet",
        ] {
            assert_eq!(lvl(c), Level::NotSupported, "{c}");
        }
        assert_eq!(MODELS.len(), 10 + 5 + 19);
    }

    #[test]
    fn soc_names() {
        assert_eq!(tensor_of("GS101", ""), Some(1));
        assert_eq!(tensor_of("", "gs201"), Some(2));
        assert_eq!(tensor_of("Tensor G3", "zuma"), Some(3));
        assert_eq!(tensor_of("", "zumapro"), Some(4));
        assert_eq!(tensor_of("Tensor G5", ""), Some(5));
        assert_eq!(tensor_of("Tensor G7", ""), Some(7));
        assert_eq!(tensor_of("SM8550", "kalama"), None);
        assert_eq!(tensor_of("", ""), None);
    }

    /// The research's firmware builds (firmware/AT-KOMMANDOS.md) and the
    /// Qualcomm Pixels' baseband forms.
    #[test]
    fn basebands() {
        assert_eq!(
            modem_of_baseband("g5123b-145971-250103-B-12866815"),
            Modem::Exynos(5123)
        );
        assert_eq!(
            modem_of_baseband("g5300q-241205-250127-B-12973597"),
            Modem::Exynos(5300)
        );
        assert_eq!(
            modem_of_baseband("g5400i-250901-251002-B-14000000"),
            Modem::Exynos(5400)
        );
        assert_eq!(
            modem_of_baseband("g7250-00195-220602-B-8730193"),
            Modem::Qualcomm
        );
        assert_eq!(
            modem_of_baseband("g845-00194-200304-B-6236138"),
            Modem::Qualcomm
        );
        assert_eq!(modem_of_baseband("8996-130361-1905270421"), Modem::Qualcomm);
        assert!(matches!(
            modem_of_baseband("MOLY.NR17.R1.MP1.TC1.PR1.SP.V1"),
            Modem::MediaTek(_)
        ));
        assert_eq!(modem_of_baseband(""), Modem::Unknown);
        assert_eq!(modem_of_baseband("unknown"), Modem::Unknown);
        assert_eq!(modem_of_baseband("g123"), Modem::Unknown);
        // (a second slot's version after a comma: the first counts)
        assert_eq!(modem_of_baseband("g5300q-1,g5300q-1"), Modem::Exynos(5300));
    }

    #[test]
    fn detection() {
        let d = detect(&props(&[
            ("ro.product.device", "oriole"),
            ("ro.soc.model", "GS101"),
            ("gsm.version.baseband", "g5123b-145971-250103-B-12866815"),
        ]));
        assert_eq!(d.model.unwrap().name, "Pixel 6");
        assert_eq!(d.soc, Some(Soc::Tensor(1)));
        assert_eq!(d.modem, Modem::Exynos(5123));
        assert_eq!(d.level, Level::Confirmed);
        assert!(d.notes.is_empty());

        // a Pixel 9: Exynos 5400 - expected only
        let d = detect(&props(&[
            ("ro.product.device", "komodo"),
            ("gsm.version.baseband", "g5400c-250101-B-1"),
        ]));
        assert_eq!(d.level, Level::Expected);
        assert!(d.why.contains("not analysed"));

        // a Pixel 10: MediaTek
        let d = detect(&props(&[("ro.product.device", "blazer")]));
        assert_eq!(d.modem, Modem::MediaTek("T900"));
        assert_eq!(d.level, Level::NotSupported);
        assert!(d.why.contains("MediaTek"));

        // a Qualcomm Pixel
        let d = detect(&props(&[
            ("ro.product.device", "redfin"),
            ("gsm.version.baseband", "g7250-00195-220602-B-8730193"),
        ]));
        assert_eq!(d.modem, Modem::Qualcomm);
        assert_eq!(d.level, Level::NotSupported);
        assert!(d.why.contains("QMI"));

        // the tablet: no modem, whatever the baseband property holds
        let d = detect(&props(&[("ro.product.device", "tangorpro")]));
        assert_eq!(d.modem, Modem::None);
        assert_eq!(d.level, Level::NotSupported);

        // a newer Tensor Pixel outside the table: by its SoC and baseband
        let d = detect(&props(&[
            ("ro.product.device", "futurepixel"),
            ("ro.soc.model", "Tensor G6"),
        ]));
        assert_eq!(d.soc, Some(Soc::Tensor(6)));
        assert_eq!(d.level, Level::NotSupported);
        let d = detect(&props(&[
            ("ro.product.device", "unknownpixel"),
            ("ro.board.platform", "zuma"),
            ("gsm.version.baseband", "g5300x-1"),
        ]));
        assert_eq!(d.level, Level::Confirmed);

        // the baseband wins over the table where they differ, and says so
        let d = detect(&props(&[
            ("ro.product.device", "shiba"),
            ("gsm.version.baseband", "g5400a-1"),
        ]));
        assert_eq!(d.modem, Modem::Exynos(5400));
        assert_eq!(d.level, Level::Expected);
        assert_eq!(d.notes.len(), 1);

        // nothing known
        let d = detect(&props(&[]));
        assert_eq!(d.level, Level::NotSupported);
        assert_eq!(d.model, None);
    }

    #[test]
    fn the_markdown_table_has_every_model() {
        let t = markdown_table();
        assert_eq!(t.lines().count(), MODELS.len() + 2);
        assert!(t.contains("| Pixel 6 | `oriole` | Google Tensor G1 (GS101) | Samsung Exynos 5123 (Shannon) | `/dev/umts_router` | supported (root) |"));
    }
}
