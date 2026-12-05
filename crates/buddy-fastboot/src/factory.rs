//! A factory image (Pixel `flash-all`): the ZIP Google publishes holds a
//! folder with `bootloader-<device>-<version>.img`, `radio-<device>-
//! <version>.img` (phones with a modem) and `image-<device>-<build>.zip`,
//! whose `android-info.txt` says what the phone must be (`require board=`,
//! `require version-bootloader=`, ...).
//!
//! [`inspect`] reads that; [`check`] compares it with the phone's
//! variables and refuses a wrong product, a bootloader that would go back
//! (anti-rollback can make that a brick), a locked bootloader or a ZIP
//! whose parts disagree; [`plan`] lists every step in the order flash-all
//! runs them - bootloader, restart, radio, restart, then `fastboot update`
//! (which flashes the images, the dynamic partitions through fastbootd)
//! with `-w` only when the user chose the wipe.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use crate::zip::{Entry, Zip};
use crate::{Change, Error, RebootTarget, Result};

/// One `require` line of android-info.txt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Require {
    /// `require-for-product:<p>`: only for that product.
    pub product: Option<String>,
    /// The variable (`board` is read as `product`, as fastboot does).
    pub var: String,
    pub values: Vec<String>,
    /// `reject`: the phone must NOT have one of the values.
    pub reject: bool,
}

/// android-info.txt: its requirements.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AndroidInfo {
    pub requires: Vec<Require>,
}

/// android-info.txt's lines, read as fastboot's `ParseRequirementLine`
/// reads them: `require-for-product:<p> <var>=<values>`, or
/// `[require|reject] <var>=<values>` - the keyword is optional in fastboot's
/// pattern (`(require\s+|reject\s+)?\s*(\S+)\s*=\s*(.*)`), so a bare
/// `<var>=<values>` line is a requirement too (review 0.2.0 correctness L7).
pub fn parse_android_info(text: &str) -> AndroidInfo {
    let mut requires = Vec::new();
    for line in text.lines().take(256) {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let word = |kw: &str| -> Option<&str> {
            let rest = l.strip_prefix(kw)?;
            rest.starts_with(char::is_whitespace)
                .then(|| rest.trim_start())
        };
        let (product, reject, rest) = if let Some(rest) = word("require") {
            (None, false, rest)
        } else if let Some(rest) = word("reject") {
            (None, true, rest)
        } else if let Some(after) = l.strip_prefix("require-for-product:") {
            let after = after.trim_start();
            let Some((p, rest)) = after.split_once(char::is_whitespace) else {
                continue;
            };
            (Some(p.to_owned()), false, rest.trim_start())
        } else {
            (None, false, l)
        };
        let Some((var, vals)) = rest.split_once('=') else {
            continue;
        };
        let var = var.trim();
        // (fastboot's name is one run of non-space characters)
        if var.is_empty() || var.contains(char::is_whitespace) {
            continue;
        }
        let var = match var {
            "board" => "product".to_owned(),
            v => v.to_owned(),
        };
        let values = vals
            .split('|')
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .collect();
        requires.push(Require {
            product,
            var,
            values,
            reject,
        });
    }
    AndroidInfo { requires }
}

/// fastboot's `CheckRequirement`: the phone's `getvar` value equals an
/// option exactly, or starts with an option's text before its trailing `*`.
/// Byte for byte - fastboot does not fold case there, so neither does this.
fn value_matches(want: &str, have: &str) -> bool {
    match want.strip_suffix('*') {
        Some(prefix) => have.starts_with(prefix),
        None => want == have,
    }
}

/// The same rule for a version taken from a FILE NAME of the factory ZIP.
/// Google lower-cases those names (`radio-oriole-g5123b-145971-250103-b-
/// 12866815.img`) while the version itself - in the image, in `getvar
/// version-baseband` and in android-info.txt - has `-B-` (review 0.2.0
/// correctness F1). fastboot never compares a file name (flash-all flashes
/// the files, then `fastboot update` checks android-info against getvar),
/// so the case of a name says nothing: compared without ASCII case.
fn file_version_matches(want: &str, have: &str) -> bool {
    match want.strip_suffix('*') {
        Some(prefix) => have
            .get(..prefix.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(prefix)),
        None => want.eq_ignore_ascii_case(have),
    }
}

impl Require {
    /// Whether `have` (the phone's `getvar` value) passes, exactly as
    /// fastboot decides it.
    pub fn passes(&self, have: &str) -> bool {
        let hit = self.values.iter().any(|w| value_matches(w, have));
        hit != self.reject
    }

    /// Whether a version read from one of the ZIP's file names passes (see
    /// [`file_version_matches`]: case is not compared).
    pub fn passes_file_name(&self, version: &str) -> bool {
        let hit = self.values.iter().any(|w| file_version_matches(w, version));
        hit != self.reject
    }
}

/// `slider-1.2-8318357` against `slider-1.3-9009001`, or a radio's
/// `g5123b-133710-240119-B-11284331` against `g5123b-145971-250103-b-
/// 12866815`: by name, then part by part - numbers by value, words (the
/// radio's `B`) must be the same word, without case. None when they are
/// not comparable (other names or shapes, no numbers).
pub fn version_cmp(a: &str, b: &str) -> Option<Ordering> {
    #[derive(PartialEq, Eq)]
    enum Part {
        Num(u64),
        Word(String),
    }
    let split = |s: &str| -> Option<(String, Vec<Part>)> {
        let mut parts = s.split('-');
        let name = parts.next()?.to_ascii_lowercase();
        let mut v = Vec::new();
        for p in parts.flat_map(|p| p.split('.')) {
            if let Ok(n) = p.parse::<u64>() {
                v.push(Part::Num(n));
            } else if !p.is_empty() && p.bytes().all(|c| c.is_ascii_alphabetic()) {
                v.push(Part::Word(p.to_ascii_lowercase()));
            } else {
                return None;
            }
        }
        if !v.iter().any(|p| matches!(p, Part::Num(_))) {
            return None;
        }
        Some((name, v))
    };
    let (na, va) = split(a)?;
    let (nb, vb) = split(b)?;
    if na != nb || va.len() != vb.len() {
        return None;
    }
    let mut out = Ordering::Equal;
    for (x, y) in va.iter().zip(&vb) {
        match (x, y) {
            (Part::Num(x), Part::Num(y)) => {
                if out == Ordering::Equal {
                    out = x.cmp(y);
                }
            }
            (Part::Word(x), Part::Word(y)) if x == y => {}
            _ => return None,
        }
    }
    Some(out)
}

/// What a factory ZIP holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Factory {
    pub path: PathBuf,
    /// The device's code name, as the file names say.
    pub device: String,
    /// `bootloader-<device>-<version>.img`: (entry, version).
    pub bootloader: Option<(String, String)>,
    pub radio: Option<(String, String)>,
    /// `image-<device>-<build>.zip`: (entry, build).
    pub image: (String, String),
    pub info: AndroidInfo,
    /// The image archive's partitions (`boot.img` -> `boot`).
    pub partitions: Vec<String>,
}

/// The largest android-info.txt read.
const MAX_INFO: u64 = 64 * 1024;

fn part_of(base: &str, prefix: &str, device: Option<&str>) -> Option<(String, String)> {
    let rest = base.strip_prefix(prefix)?;
    let stem = rest
        .strip_suffix(".img")
        .or_else(|| rest.strip_suffix(".zip"))?;
    let (dev, ver) = stem.split_once('-')?;
    if device.is_some_and(|d| d != dev) || dev.is_empty() || ver.is_empty() {
        return None;
    }
    Some((dev.to_owned(), ver.to_owned()))
}

/// Opens the inner image archive of `outer` (read in place when stored,
/// else extracted into `work`).
pub fn image_zip(
    outer: &Path,
    entry: &Entry,
    work: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<ImageZip> {
    let z = Zip::open(outer)?;
    let e = entry.clone();
    if let Some(w) = z.window(&e)? {
        return Ok(ImageZip::InPlace(Zip::new(w)?));
    }
    let out = work.join(e.base());
    let mut z = Zip::open(outer)?;
    let limit = z.disk_limit();
    if e.size > limit {
        return Err(Error::Refused(format!(
            "{} says it is {} MiB, more than its archive can hold ({} MiB): not a factory image",
            e.name,
            e.size >> 20,
            limit >> 20
        )));
    }
    crate::zip::check_room(work, e.size)?;
    {
        let mut f = File::create(&out).map_err(|x| Error::Io(format!("{}: {x}", out.display())))?;
        z.extract(&e, &mut f, limit, cancel, progress)?;
    }
    Ok(ImageZip::Extracted(Zip::open(&out)?, out))
}

/// The image archive of a factory ZIP.
pub enum ImageZip {
    InPlace(Zip<crate::zip::Window<File>>),
    Extracted(Zip<File>, PathBuf),
}

impl ImageZip {
    pub fn entries(&self) -> &[Entry] {
        match self {
            ImageZip::InPlace(z) => &z.entries,
            ImageZip::Extracted(z, _) => &z.entries,
        }
    }

    pub fn extract(
        &mut self,
        e: &Entry,
        out: &mut dyn std::io::Write,
        max: u64,
        cancel: &std::sync::atomic::AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        match self {
            ImageZip::InPlace(z) => z.extract(e, out, max, cancel, progress),
            ImageZip::Extracted(z, _) => z.extract(e, out, max, cancel, progress),
        }
    }

    /// The image file of the archive, as a path `fastboot update` takes
    /// (None when it is read in place: the outer ZIP must be extracted).
    pub fn file(&self) -> Option<&Path> {
        match self {
            ImageZip::Extracted(_, p) => Some(p),
            ImageZip::InPlace(_) => None,
        }
    }

    /// One entry by its base name (`boot.img`), whole into `out`: at most
    /// [`crate::zip::MAX_IN_MEMORY`] bytes (boot-type and vbmeta images;
    /// review 0.2.0 security L3) - a larger one is refused before it is
    /// inflated. [`ImageZip::extract_named_limited`] takes another limit.
    pub fn extract_named(
        &mut self,
        base: &str,
        out: &mut dyn std::io::Write,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<u64> {
        self.extract_named_limited(base, out, crate::zip::MAX_IN_MEMORY, cancel)
    }

    /// [`ImageZip::extract_named`] with a limit of the caller's.
    pub fn extract_named_limited(
        &mut self,
        base: &str,
        out: &mut dyn std::io::Write,
        max: u64,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<u64> {
        let e = self
            .entries()
            .iter()
            .find(|e| e.name == base || e.base() == base)
            .cloned()
            .ok_or_else(|| Error::Refused(format!("the image archive has no {base}")))?;
        self.extract(&e, out, max, cancel, &mut |_| {})
    }
}

/// The factory ZIP's parts and android-info.txt.
pub fn inspect(
    path: &Path,
    work: &Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Factory> {
    let z = Zip::open(path)?;
    let mut images: Vec<(Entry, (String, String))> = Vec::new();
    for e in &z.entries {
        if let Some(dv) = part_of(e.base(), "image-", None) {
            images.push((e.clone(), dv));
        }
    }
    let (img_entry, (device, build)) = match images.len() {
        1 => images.remove(0),
        0 => {
            // an OTA package or an image archive on its own: not a factory image
            if z.find("payload.bin").is_some() || z.find("META-INF/com/android/metadata").is_some()
            {
                return Err(Error::Refused(
                    "this is an OTA package, not a factory image: sideload it instead".into(),
                ));
            }
            return Err(Error::Refused(
                "no image-<device>-<build>.zip in it: not a factory image".into(),
            ));
        }
        _ => {
            return Err(Error::Refused(
                "more than one image-*.zip in it: which one is meant is not clear".into(),
            ));
        }
    };
    let one = |prefix: &str| -> Result<Option<(String, String)>> {
        let v: Vec<(String, String)> = z
            .entries
            .iter()
            .filter(|e| e.base().ends_with(".img"))
            .filter_map(|e| {
                part_of(e.base(), prefix, Some(&device)).map(|(_, ver)| (e.name.clone(), ver))
            })
            .collect();
        match v.len() {
            0 => Ok(None),
            1 => Ok(Some(v[0].clone())),
            _ => Err(Error::Refused(format!("more than one {prefix}*.img in it"))),
        }
    };
    let bootloader = one("bootloader-")?;
    let radio = one("radio-")?;
    // (the image archive's android-info.txt)
    let mut inner = image_zip(path, &img_entry, work, cancel, &mut |_| {})?;
    let info_entry = inner
        .entries()
        .iter()
        .find(|e| e.name == "android-info.txt")
        .cloned()
        .ok_or_else(|| Error::Refused("the image archive has no android-info.txt".into()))?;
    let mut text = Vec::new();
    inner.extract(&info_entry, &mut text, MAX_INFO, cancel, &mut |_| {})?;
    let info = parse_android_info(&String::from_utf8_lossy(&text));
    let partitions = inner
        .entries()
        .iter()
        .filter_map(|e| e.name.strip_suffix(".img"))
        .filter(|n| !n.contains('/'))
        .map(str::to_owned)
        .collect();
    Ok(Factory {
        path: path.to_path_buf(),
        device,
        bootloader,
        radio,
        image: (img_entry.name.clone(), build),
        info,
        partitions,
    })
}

/// How a factory image fits the phone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fit {
    /// Reasons it is refused (nothing is flashed while there is one).
    pub refusals: Vec<String>,
    /// Things to know (the question shows them).
    pub notes: Vec<String>,
}

impl Fit {
    pub fn ok(&self) -> bool {
        self.refusals.is_empty()
    }
}

/// The factory image against the phone's `getvar all`.
pub fn check(f: &Factory, vars: &BTreeMap<String, String>) -> Fit {
    let mut fit = Fit::default();
    let product = vars.get("product").map(String::as_str).unwrap_or("");
    if vars.get("unlocked").map(|v| v.trim()) != Some("yes") {
        fit.refusals.push(
            "the bootloader is locked: a factory image is flashed only on an unlocked bootloader (unlock it first, with the Unlock wizard)".into(),
        );
    }
    if vars.get("is-userspace").map(|v| v.trim()) == Some("yes") {
        fit.refusals.push(
            "the phone is in fastbootd: restart it into the bootloader first (the bootloader and radio are flashed from there)".into(),
        );
    }
    let mut product_said = false;
    for r in &f.info.requires {
        if r.product.as_deref().is_some_and(|p| p != product) {
            continue;
        }
        match r.var.as_str() {
            "product" => {
                product_said = true;
                if !r.passes(product) {
                    fit.refusals.push(format!(
                        "wrong product: this image is for {}, the phone is {}",
                        r.values.join(" or "),
                        if product.is_empty() {
                            "unknown"
                        } else {
                            product
                        }
                    ));
                }
            }
            "version-bootloader" => match &f.bootloader {
                Some((_, ver)) => {
                    if !r.passes_file_name(ver) {
                        fit.refusals.push(format!(
                            "the ZIP's bootloader {ver} is not the one its own android-info.txt asks for ({}): a broken or mixed-up download",
                            r.values.join(" or ")
                        ));
                    }
                }
                None => {
                    let have = vars
                        .get("version-bootloader")
                        .map(String::as_str)
                        .unwrap_or("");
                    if !r.passes(have) {
                        fit.refusals.push(format!(
                            "the phone's bootloader {have} is not the one this image needs ({}), and the ZIP has none to flash",
                            r.values.join(" or ")
                        ));
                    }
                }
            },
            "version-baseband" => match &f.radio {
                Some((_, ver)) => {
                    if !r.passes_file_name(ver) {
                        fit.refusals.push(format!(
                            "the ZIP's radio {ver} is not the one its android-info.txt asks for ({})",
                            r.values.join(" or ")
                        ));
                    }
                }
                None => {
                    let have = vars
                        .get("version-baseband")
                        .map(String::as_str)
                        .unwrap_or("");
                    if !r.passes(have) {
                        fit.refusals.push(format!(
                            "the phone's radio {have} is not the one this image needs ({})",
                            r.values.join(" or ")
                        ));
                    }
                }
            },
            "partition-exists" => {
                for p in &r.values {
                    let has = |q: &str| {
                        vars.contains_key(&format!("partition-size:{q}"))
                            || vars.contains_key(&format!("partition-type:{q}"))
                    };
                    if !(has(p) || has(&format!("{p}_a"))) && !r.reject {
                        fit.notes
                            .push(format!("the phone did not list a partition {p}"));
                    }
                }
            }
            other => {
                let have = vars.get(other).map(String::as_str).unwrap_or("");
                if !r.passes(have) {
                    fit.refusals.push(format!(
                        "the phone's {other} is {have}; this image {} {}",
                        if r.reject { "refuses" } else { "needs" },
                        r.values.join(" or ")
                    ));
                }
            }
        }
    }
    if !product_said {
        if f.device != product {
            fit.refusals.push(format!(
                "wrong product: the file names say {}, the phone is {}",
                f.device,
                if product.is_empty() {
                    "unknown"
                } else {
                    product
                }
            ));
        } else {
            fit.notes
                .push("android-info.txt names no board: the file names were compared".into());
        }
    }
    // never back: a bootloader older than the phone's (anti-rollback on
    // newer Pixels makes that a phone that no longer starts)
    let have_bl = vars
        .get("version-bootloader")
        .map(String::as_str)
        .unwrap_or("");
    if let Some((_, ver)) = &f.bootloader {
        match version_cmp(ver, have_bl) {
            Some(Ordering::Less) => fit.refusals.push(format!(
                "the bootloader would go back from {have_bl} to {ver}: refused (anti-rollback can leave the phone unable to start; use a factory image at least as new as the phone's bootloader)"
            )),
            Some(_) => {}
            None if !have_bl.is_empty() => fit.notes.push(format!(
                "the bootloader versions {have_bl} (phone) and {ver} (image) could not be compared"
            )),
            None => fit
                .notes
                .push("the phone did not say its bootloader version".into()),
        }
    }
    if let Some(anti) = vars.get("anti") {
        fit.notes.push(format!(
            "the phone's anti-rollback index is {anti}: it is not in the factory image to compare"
        ));
    }
    let have_bb = vars
        .get("version-baseband")
        .map(String::as_str)
        .unwrap_or("");
    if let Some((_, ver)) = &f.radio
        && version_cmp(ver, have_bb) == Some(Ordering::Less)
    {
        fit.notes
            .push(format!("the radio goes back from {have_bb} to {ver}"));
    }
    fit
}

/// One step of a factory flash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub change: Change,
    /// What it is, for the list the question shows.
    pub what: String,
    /// The mode the phone must be in before it: false the bootloader,
    /// true fastbootd.
    pub userspace: bool,
}

/// The extracted parts a plan writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parts {
    pub bootloader: Option<PathBuf>,
    pub radio: Option<PathBuf>,
    pub image_zip: PathBuf,
}

/// The steps flash-all runs, in its order.
pub fn plan(f: &Factory, parts: &Parts, wipe: bool) -> Vec<Step> {
    let mut v = Vec::new();
    if let (Some(p), Some((_, ver))) = (&parts.bootloader, &f.bootloader) {
        v.push(Step {
            change: Change::Flash {
                partition: "bootloader".into(),
                image: p.clone(),
                slot: None,
            },
            what: format!("write the bootloader {ver}"),
            userspace: false,
        });
        v.push(Step {
            change: Change::Reboot(RebootTarget::Bootloader),
            what: "restart into the new bootloader".into(),
            userspace: false,
        });
    }
    if let (Some(p), Some((_, ver))) = (&parts.radio, &f.radio) {
        v.push(Step {
            change: Change::Flash {
                partition: "radio".into(),
                image: p.clone(),
                slot: None,
            },
            what: format!("write the radio {ver}"),
            userspace: false,
        });
        v.push(Step {
            change: Change::Reboot(RebootTarget::Bootloader),
            what: "restart into the bootloader".into(),
            userspace: false,
        });
    }
    v.push(Step {
        change: Change::Update {
            zip: parts.image_zip.clone(),
            wipe,
        },
        what: format!(
            "write the images of build {} ({}){}, then restart",
            f.image.1,
            f.partitions.join(", "),
            if wipe {
                " - and ERASE all data (wipe)"
            } else {
                " - data kept (no wipe)"
            }
        ),
        userspace: false,
    });
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
        kv.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn factory(bl: &str, radio: &str, info: &str) -> Factory {
        Factory {
            path: "/f.zip".into(),
            device: "oriole".into(),
            bootloader: Some(("o/bootloader-oriole-x.img".into(), bl.into())),
            radio: Some(("o/radio-oriole-x.img".into(), radio.into())),
            image: ("o/image-oriole-ap4a.zip".into(), "ap4a".into()),
            info: parse_android_info(info),
            partitions: vec!["boot".into(), "init_boot".into()],
        }
    }

    const INFO: &str = "require board=oriole\nrequire version-bootloader=slider-1.3-9009001\nrequire version-baseband=g5123b-130000-1\n";

    #[test]
    fn android_info() {
        let i = parse_android_info(
            "require board=a|b\nrequire-for-product:x version-baseband=1*\nreject version-bootloader=old\njunk\n",
        );
        assert_eq!(i.requires.len(), 3);
        assert_eq!(i.requires[0].var, "product");
        assert_eq!(i.requires[0].values, vec!["a", "b"]);
        assert!(i.requires[1].passes("123"));
        assert!(!i.requires[2].passes("old"));
        assert!(i.requires[2].passes("new"));
    }

    #[test]
    fn versions() {
        assert_eq!(
            version_cmp("slider-1.2-8318357", "slider-1.3-9009001"),
            Some(Ordering::Less)
        );
        assert_eq!(
            version_cmp("slider-1.3-9009001", "slider-1.3-9009001"),
            Some(Ordering::Equal)
        );
        assert_eq!(version_cmp("a-1", "b-1"), None);
        assert_eq!(version_cmp("slider", "slider-1"), None);
    }

    #[test]
    fn fit() {
        let f = factory("slider-1.3-9009001", "g5123b-130000-1", INFO);
        let good = vars(&[
            ("product", "oriole"),
            ("unlocked", "yes"),
            ("version-bootloader", "slider-1.2-8318357"),
            ("version-baseband", "g5123b-120000-1"),
        ]);
        assert!(check(&f, &good).ok(), "{:?}", check(&f, &good));
        // a wrong product
        let mut v = good.clone();
        v.insert("product".into(), "raven".into());
        assert!(
            check(&f, &v)
                .refusals
                .iter()
                .any(|r| r.contains("wrong product"))
        );
        // locked
        let mut v = good.clone();
        v.insert("unlocked".into(), "no".into());
        assert!(!check(&f, &v).ok());
        // the bootloader would go back
        let mut v = good.clone();
        v.insert("version-bootloader".into(), "slider-1.4-9999999".into());
        assert!(check(&f, &v).refusals.iter().any(|r| r.contains("go back")));
        // the ZIP's bootloader is not what its android-info asks
        let f2 = factory("slider-1.1-1", "g5123b-130000-1", INFO);
        assert!(
            check(&f2, &good)
                .refusals
                .iter()
                .any(|r| r.contains("mixed-up"))
        );
        // the plan: bootloader, restart, radio, restart, update
        let parts = Parts {
            bootloader: Some("/w/bl.img".into()),
            radio: Some("/w/radio.img".into()),
            image_zip: "/w/image.zip".into(),
        };
        let p = plan(&f, &parts, false);
        assert_eq!(p.len(), 5);
        assert!(matches!(p[4].change, Change::Update { wipe: false, .. }));
        assert!(plan(&f, &parts, true)[4].what.contains("ERASE"));
    }
}
