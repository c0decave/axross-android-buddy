//! Boot and root: the wizards' work, on workers (the window never waits).
//! Each job answers with one [`BootEvent`] carrying the id the wizard gave
//! it, so an answer that comes after the wizard moved on is dropped.
//!
//! The Magisk APK is pinned twice: the SHA-256 of each release taken
//! (below, [`MAGISK_PINS`]) and the certificate it is signed with
//! ([`MAGISK_CERT_SHA256`], checked with the APK's v2/v3 signature by
//! `buddy_cert::apk`). An APK that is not both is never installed - also
//! one the user picks from a file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use buddy_adb::{Adb, Cancel, Ctl, Transport};
use buddy_device::Device;
use buddy_device::bootroot::{self as br, Line, Module, ModuleAction, StockReport, Verdict};
use buddy_fastboot::factory::{self, Factory, Parts, Step};
use buddy_fastboot::plan::{self, End, Expect, Note};
use buddy_fastboot::zip::{Zip, hex, sha256_file};
use buddy_fastboot::{Fastboot, Identity};

use crate::jobs::{Event, Jobs};

/// Magisk releases taken, newest first: (tag, SHA-256 of `Magisk-<tag>.apk`
/// as GitHub serves it, published). Each was downloaded, its SHA-256
/// compared with GitHub's own asset digest and its signing certificate
/// read and compared with [`MAGISK_CERT_SHA256`] (2026-12-04). Only stable
/// releases at least 14 days old.
pub const MAGISK_PINS: &[(&str, &str, &str)] = &[
    (
        "v31.1",
        "89cefac0a318afa39fb3880c45c87b036c05bc1ebf02a7a715b7f8d7c26ac6e7",
        "2026-10-25",
    ),
    (
        "v30.7",
        "e0d32d2123532860f97123d927b1bb86c4e08e6fd8a48bfc6b5bee0afae9ebd5",
        "2026-02-23",
    ),
];

/// The SHA-256 of the certificate Magisk's releases are signed with
/// (CN=John Wu, L=Taipei, C=TW; RSA 2048; valid 2016-08-14 to 2116): the
/// same in every release pinned above.
pub const MAGISK_CERT_SHA256: &str =
    "b4cb83b4dad99f997dbe872f013aa16c14eec41d167021f371f7e1330f273ee6";

pub const MAGISK_REPO: &str = "topjohnwu/Magisk";
/// The largest Magisk APK taken.
pub const MAX_MAGISK: u64 = 64 << 20;

pub fn magisk_url(tag: &str) -> String {
    format!("https://github.com/{MAGISK_REPO}/releases/download/{tag}/Magisk-{tag}.apk")
}

/// The tests' stand-ins (debug builds only, as the companion's): an APK
/// SHA-256 and a certificate SHA-256 that replace the pins.
fn test_override(var: &str) -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var(var).ok().filter(|v| v.len() == 64)
}

/// The bytes are Magisk `tag`: its pinned SHA-256 and its signing
/// certificate. Ok: a line saying what was checked.
pub fn verify_magisk(bytes: &[u8], tag: &str) -> Result<String, String> {
    let want = test_override("BUDDY_MAGISK_TEST_PIN").or_else(|| {
        MAGISK_PINS
            .iter()
            .find(|(t, _, _)| *t == tag)
            .map(|(_, h, _)| (*h).to_owned())
    });
    let want = want.ok_or_else(|| {
        format!("Magisk {tag} is not pinned in this program: it is not installed")
    })?;
    let have = hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref());
    if have != want {
        return Err(format!(
            "this is not the Magisk {tag} release (its SHA-256 is {have}, the pin is {want}): it is not installed"
        ));
    }
    let signer = buddy_cert::apk::verify(bytes).map_err(|e| format!("its signature: {e}"))?;
    let cert = hex(&signer.cert_sha256);
    let want_cert =
        test_override("BUDDY_MAGISK_TEST_CERT").unwrap_or_else(|| MAGISK_CERT_SHA256.to_owned());
    if cert != want_cert {
        return Err(format!(
            "the APK is signed by another certificate ({cert}) than Magisk's ({want_cert}): it is not installed"
        ));
    }
    Ok(format!(
        "Magisk {tag}: SHA-256 {have} as pinned; APK signature v{} verified, certificate {cert} as pinned",
        signer.scheme
    ))
}

/// What a wizard's job answers.
#[derive(Debug)]
pub enum Out {
    Progress(u64, u64, String),
    Text(Result<String, String>),
    Props(Result<BTreeMap<String, String>, String>),
    Report(Result<StockReport, String>),
    Ability(Result<Option<bool>, String>),
    Factory(Result<Factory, String>),
    Parts(Result<Parts, String>),
    /// An image taken out of an archive: (file, partition).
    Image(Result<(PathBuf, String), String>),
    /// Magisk downloaded or read, verified and installed.
    Apk(Result<String, String>),
    /// The image's path in Download and the phone's clock right before
    /// the copy.
    Pushed(Result<(String, i64), String>),
    /// The patched image fetched, and what the flash question shows of it.
    Patched(Result<(PathBuf, String), String>),
    Ota(Result<OtaInfo, String>),
    Sideloaded(Result<buddy_adb::sideload::Outcome, String>),
    Plan(Note),
    PlanEnd(Result<End, String>),
    Root(Result<bool, String>),
    Modules(Result<Vec<Module>, String>),
    /// A GSI's system image and its vbmeta (when the archive has one).
    Gsi(Result<(PathBuf, Option<PathBuf>), String>),
    Lines(Result<Vec<Line>, String>),
}

#[derive(Debug)]
pub struct BootEvent {
    pub id: u64,
    pub out: Out,
}

fn send(jobs: &Jobs, id: u64, out: Out) {
    jobs.send(Event::Boot(BootEvent { id, out }), None);
}

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// The wizards' work folder (images taken out of archives, patched images
/// pulled): private, in the program's state folder.
pub fn work_dir(serial: &str) -> PathBuf {
    let safe: String = serial
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    crate::fb::journal_dir()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::settings::fallback_dir)
        .join("bootroot")
        .join(safe)
}

// gui-worker: on workers only (every job below)
fn make_work(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// A user-given SHA-256 checked (None: none given).
// gui-worker: on workers only
fn check_sha(
    path: &Path,
    want: Option<[u8; 32]>,
    cancel: &AtomicBool,
) -> Result<Option<String>, String> {
    let Some(want) = want else { return Ok(None) };
    let have = sha256_file(path, cancel).map_err(s)?;
    if have != want {
        return Err(format!(
            "the SHA-256 of {} is {}, not the {} given: a broken or another download - nothing more was done",
            path.display(),
            hex(&have),
            hex(&want)
        ));
    }
    Ok(Some(hex(&have)))
}

pub fn props(jobs: &Jobs, id: u64, dev: Device) {
    jobs.spawn("boot-props", move |jobs| {
        send(jobs, id, Out::Props(br::props(&dev).map_err(s)));
    });
}

pub fn unlock_ability(jobs: &Jobs, id: u64, fb: Fastboot, serial: String) {
    jobs.spawn("boot-ability", move |jobs| {
        send(
            jobs,
            id,
            Out::Ability(fb.unlock_ability(&serial).map_err(s)),
        );
    });
}

/// The vbmeta digest of a factory image's images.
// gui-worker: on workers only
fn factory_vbmeta_digest(
    f: &Factory,
    work: &Path,
    cancel: &AtomicBool,
) -> Result<[u8; 32], String> {
    let entry = Zip::open(&f.path)
        .map_err(s)?
        .find(&f.image.0)
        .cloned()
        .ok_or("the image archive is gone")?;
    let mut inner = factory::image_zip(&f.path, &entry, work, cancel, &mut |_| {}).map_err(s)?;
    buddy_fastboot::avb::digest(&mut |name| {
        let mut v = Vec::new();
        inner
            .extract_named(&format!("{name}.img"), &mut v, cancel)
            .map(|_| v)
    })
    .map_err(s)
}

/// The relock check: what Android says, and - with a factory image - its
/// build and vbmeta digest compared.
pub fn stock(
    jobs: &Jobs,
    id: u64,
    dev: Device,
    factory_zip: Option<(PathBuf, Option<[u8; 32]>)>,
    work: PathBuf,
) {
    jobs.spawn("boot-stock", move |jobs| {
        let run = || -> Result<StockReport, String> {
            let inputs = br::read_stock_inputs(&dev, &Cancel::new()).map_err(s)?;
            let mut r = br::stock_report(&inputs);
            if factory_zip.is_none() {
                // (properties alone pass a custom OS built with release
                // keys, or a patched boot image whose root app is gone:
                // review 0.2.0 security M3)
                r.push(
                    "Factory image",
                    Verdict::Unknown,
                    "not given: without it the check can't tell the maker's build from a custom OS signed with its own keys, or a boot image patched and with its root app removed",
                );
            }
            if let Some((path, sha)) = factory_zip {
                make_work(&work)?;
                let cancel = AtomicBool::new(false);
                check_sha(&path, sha, &cancel)?;
                let f = factory::inspect(&path, &work, &cancel).map_err(s)?;
                let p = |k: &str| inputs.props.get(k).cloned().unwrap_or_default();
                let device = p("ro.product.device");
                r.push(
                    "Factory image: device",
                    if f.device == device {
                        Verdict::Pass
                    } else {
                        Verdict::Fail
                    },
                    format!("image for {}, phone is {device}", f.device),
                );
                let build = p("ro.build.id");
                r.push(
                    "Factory image: build",
                    if f.image.1.eq_ignore_ascii_case(&build) {
                        Verdict::Pass
                    } else {
                        Verdict::Fail
                    },
                    format!(
                        "image is {}, the phone runs {build}",
                        f.image.1.to_ascii_uppercase()
                    ),
                );
                match factory_vbmeta_digest(&f, &work, &cancel) {
                    Ok(d) => {
                        let have = p("ro.boot.vbmeta.digest").to_ascii_lowercase();
                        r.push(
                            "Factory image: vbmeta",
                            if hex(&d) == have {
                                Verdict::Pass
                            } else {
                                Verdict::Fail
                            },
                            if hex(&d) == have {
                                "the phone started exactly this image's vbmeta".to_owned()
                            } else {
                                format!(
                                    "the phone's vbmeta digest {have} is not the image's {}",
                                    hex(&d)
                                )
                            },
                        );
                    }
                    Err(e) => r.push("Factory image: vbmeta", Verdict::Unknown, e),
                }
            }
            Ok(r)
        };
        send(jobs, id, Out::Report(run()));
    });
}

/// The partitions fastbootd lets `fastboot fetch` read (AOSP fastboot's
/// device commands: boot, init_boot, vendor_boot, vendor_kernel_boot,
/// dtbo, recovery).
pub const FETCHABLE: [&str; 6] = [
    "boot",
    "init_boot",
    "vendor_boot",
    "vendor_kernel_boot",
    "dtbo",
    "recovery",
];

/// In fastbootd: the current slot's boot images compared with the factory
/// image's (`fastboot fetch`) - every one the factory image carries; one
/// that can't be fetched is "not compared", which refuses the lock as a
/// difference does.
pub fn compare_fetched(
    jobs: &Jobs,
    id: u64,
    fb: Fastboot,
    serial: String,
    factory_zip: PathBuf,
    slot: String,
    work: PathBuf,
) {
    jobs.spawn("boot-fetch", move |jobs| {
        let run = || -> Result<Vec<Line>, String> {
            make_work(&work)?;
            let cancel = AtomicBool::new(false);
            let f = factory::inspect(&factory_zip, &work, &cancel).map_err(s)?;
            let entry = Zip::open(&f.path)
                .map_err(s)?
                .find(&f.image.0)
                .cloned()
                .ok_or("the image archive is gone")?;
            let mut inner =
                factory::image_zip(&f.path, &entry, &work, &cancel, &mut |_| {}).map_err(s)?;
            let mut lines = Vec::new();
            // (every partition of the factory image that fastbootd lets
            // fetch: boot, init_boot, vendor_boot, vendor_kernel_boot,
            // dtbo, recovery - review 0.2.0 security M3)
            for part in FETCHABLE {
                if !f.partitions.iter().any(|p| p == part) {
                    continue;
                }
                let mut want = Vec::new();
                inner
                    .extract_named(&format!("{part}.img"), &mut want, &cancel)
                    .map_err(s)?;
                let name = if slot.is_empty() {
                    part.to_owned()
                } else {
                    format!("{part}_{slot}")
                };
                let out = work.join(format!("fetched-{name}.img"));
                let line = match fb.fetch(&serial, &name, &out, &cancel) {
                    Ok(()) => {
                        let got = std::fs::read(&out).map_err(s)?;
                        let _ = std::fs::remove_file(&out);
                        let same = got.len() >= want.len()
                            && got[..want.len()] == want[..]
                            && got[want.len()..].iter().all(|&b| b == 0);
                        Line {
                            what: format!("Image {name}"),
                            verdict: if same { Verdict::Pass } else { Verdict::Fail },
                            detail: if same {
                                "the same as the factory image's".into()
                            } else {
                                "differs from the factory image's (patched, or another build)"
                                    .into()
                            },
                        }
                    }
                    Err(e) => Line {
                        what: format!("Image {name}"),
                        verdict: Verdict::Unknown,
                        detail: format!("could not be read ({e}): not compared"),
                    },
                };
                lines.push(line);
            }
            Ok(lines)
        };
        send(jobs, id, Out::Lines(run()));
    });
}

pub fn factory_inspect(jobs: &Jobs, id: u64, path: PathBuf, sha: Option<[u8; 32]>, work: PathBuf) {
    jobs.spawn("boot-factory", move |jobs| {
        let run = || -> Result<Factory, String> {
            make_work(&work)?;
            let cancel = AtomicBool::new(false);
            check_sha(&path, sha, &cancel)?;
            factory::inspect(&path, &work, &cancel).map_err(s)
        };
        send(jobs, id, Out::Factory(run()));
    });
}

/// The factory image's parts taken out for the flash: the bootloader, the
/// radio and the image archive, into the work folder.
pub fn factory_prepare(jobs: &Jobs, id: u64, f: Factory, work: PathBuf, cancel: Arc<AtomicBool>) {
    jobs.spawn("boot-prepare", move |jobs| {
        let run = || -> Result<Parts, String> {
            make_work(&work)?;
            let mut z = Zip::open(&f.path).map_err(s)?;
            let mut take = |name: &str, what: &str| -> Result<PathBuf, String> {
                let e = z
                    .find(name)
                    .cloned()
                    .ok_or_else(|| format!("{name} is gone"))?;
                // (bounded by the archive's own size, and the disk's room
                // checked first: a ZIP's declared sizes are its own word -
                // review 0.2.0 security L3)
                let lim = z.disk_limit();
                buddy_fastboot::zip::check_room(&work, e.size.min(lim)).map_err(s)?;
                let out = work.join(e.base());
                let mut file =
                    std::fs::File::create(&out).map_err(|x| format!("{}: {x}", out.display()))?;
                let total = e.size;
                let mut last = 0u64;
                z.extract(&e, &mut file, lim, &cancel, &mut |n| {
                    if n - last >= 8 << 20 || n == total {
                        last = n;
                        send(jobs, id, Out::Progress(n, total, what.to_owned()));
                    }
                })
                .map_err(s)?;
                Ok(out)
            };
            let bootloader = f
                .bootloader
                .as_ref()
                .map(|(n, _)| take(n, "the bootloader"))
                .transpose()?;
            let radio = f
                .radio
                .as_ref()
                .map(|(n, _)| take(n, "the radio"))
                .transpose()?;
            let image_zip = take(&f.image.0, "the image archive")?;
            Ok(Parts {
                bootloader,
                radio,
                image_zip,
            })
        };
        send(jobs, id, Out::Parts(run()));
    });
}

/// A plan (factory image, GSI) after the user said yes: the phone's
/// identity read again and compared first, then step by step.
#[allow(clippy::too_many_arguments)]
pub fn plan_run(
    jobs: &Jobs,
    id: u64,
    fb: Fastboot,
    identity: Identity,
    expect: Expect,
    steps: Vec<Step>,
    resume: Option<PathBuf>,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    limits: plan::Limits,
) {
    jobs.spawn("boot-plan", move |jobs| {
        let run = || -> Result<End, String> {
            let dir = crate::fb::journal_dir();
            let (journal, already) = match resume {
                Some(j) => {
                    let d = plan::journal::done(&j);
                    (j, d)
                }
                None => {
                    // the first step only: the phone as asked about
                    let now = fb.getvar_all(&expect.serial).map_err(s)?;
                    let devices = fb.devices().map_err(s)?;
                    identity.same(&devices, &now).map_err(s)?;
                    (
                        plan::journal::create(&dir, &expect.serial, &steps).map_err(s)?,
                        Vec::new(),
                    )
                }
            };
            send(
                jobs,
                id,
                Out::Text(Ok(format!("plan journal: {}", journal.display()))),
            );
            let end = plan::run(
                &fb,
                &expect,
                &steps,
                &already,
                &journal,
                &dir,
                &limits,
                &stop,
                &cancel,
                &mut |n| send(jobs, id, Out::Plan(n)),
            );
            match &end {
                Ok(e) if !e.stopped => plan::journal::finish(&journal, 0),
                Ok(_) => {}
                Err(_) => plan::journal::finish(&journal, 1),
            }
            end.map_err(|e| format!("{e} (plan journal: {})", journal.display()))
        };
        send(jobs, id, Out::PlanEnd(run()));
        jobs.send(
            Event::Fastboot(crate::fb::FbEvent::Journals(crate::fb::journals(
                &crate::fb::journal_dir(),
            ))),
            None,
        );
    });
}

/// The boot image Magisk patches, from the factory image of the build the
/// phone runs: init_boot.img where the archive has one (Pixel 7 and
/// newer), else boot.img.
pub fn magisk_image(
    jobs: &Jobs,
    id: u64,
    path: PathBuf,
    sha: Option<[u8; 32]>,
    device: String,
    build: String,
    work: PathBuf,
) {
    jobs.spawn("boot-magisk-image", move |jobs| {
        let run = || -> Result<(PathBuf, String), String> {
            make_work(&work)?;
            let cancel = AtomicBool::new(false);
            check_sha(&path, sha, &cancel)?;
            let f = factory::inspect(&path, &work, &cancel).map_err(s)?;
            if !device.is_empty() && f.device != device {
                return Err(format!(
                    "this factory image is for {}, the phone is {device}: not used",
                    f.device
                ));
            }
            if !build.is_empty() && !f.image.1.eq_ignore_ascii_case(&build) {
                return Err(format!(
                    "this factory image is build {}, the phone runs {build}: an image of another build can leave the phone unable to start - use the factory image of exactly {build}",
                    f.image.1.to_ascii_uppercase()
                ));
            }
            let part = if f.partitions.iter().any(|p| p == "init_boot") {
                "init_boot"
            } else {
                "boot"
            };
            let entry = Zip::open(&f.path)
                .map_err(s)?
                .find(&f.image.0)
                .cloned()
                .ok_or("the image archive is gone")?;
            let mut inner = factory::image_zip(&f.path, &entry, &work, &cancel, &mut |_| {}).map_err(s)?;
            let out = work.join(format!("{part}.img"));
            let mut file = std::fs::File::create(&out).map_err(s)?;
            inner
                .extract_named(&format!("{part}.img"), &mut file, &cancel)
                .map_err(s)?;
            Ok((out, part.to_owned()))
        };
        send(jobs, id, Out::Image(run()));
    });
}

/// Where the Magisk APK comes from.
#[derive(Clone, Debug)]
pub enum ApkFrom {
    /// GitHub's release (an explicit click).
    Download,
    /// A file the user picked.
    File(PathBuf),
}

/// Magisk `tag` fetched or read, verified (pin and certificate), then
/// installed - the very bytes verified.
pub fn magisk_install(jobs: &Jobs, id: u64, dev: Device, tag: String, from: ApkFrom) {
    jobs.spawn("boot-magisk-apk", move |jobs| {
        let run = || -> Result<String, String> {
            let bytes = match &from {
                ApkFrom::File(p) => crate::companion_get::read_apk(p, Duration::from_secs(30))?
                    .ok_or_else(|| format!("{} is not there", p.display()))?,
                ApkFrom::Download => download(&magisk_url(&tag))?,
            };
            let said = verify_magisk(&bytes, &tag)?;
            buddy_device::packages::install_bytes(
                &dev,
                &bytes,
                buddy_device::packages::InstallOptions {
                    replace: true,
                    downgrade: false,
                    grant: false,
                },
                &Cancel::new(),
                &mut |_, _| {},
            )
            .map_err(s)?;
            Ok(format!("installed. {said}"))
        };
        send(jobs, id, Out::Apk(run()));
    });
}

#[cfg(feature = "net")]
// gui-worker: on workers only
fn download(url: &str) -> Result<Vec<u8>, String> {
    use crate::companion_get::{Allowed, Web, fetch};
    fetch(
        &Web::with_limits(true, Duration::from_secs(30), Duration::from_secs(600)),
        url,
        MAX_MAGISK,
        &Allowed::github(),
    )
}

#[cfg(not(feature = "net"))]
fn download(_url: &str) -> Result<Vec<u8>, String> {
    Err("this build has no network access: choose the APK file instead".into())
}

pub fn push_image(jobs: &Jobs, id: u64, dev: Device, path: PathBuf) {
    jobs.spawn("boot-push", move |jobs| {
        // (the phone's clock before the copy: a patched image older than
        // it is not this run's - review 0.2.0 security H1)
        let r = br::phone_now(&dev)
            .and_then(|t| {
                br::push_to_download(&dev, &path, &Cancel::new(), &mut |_| {})
                    .map(|p| (String::from_utf8_lossy(&p).into_owned(), t))
            })
            .map_err(s);
        send(jobs, id, Out::Pushed(r));
    });
}

pub fn open_app(jobs: &Jobs, id: u64, dev: Device, package: &'static str) {
    jobs.spawn("boot-open", move |jobs| {
        let r = br::open_app(&dev, package)
            .map(|c| format!("{c} opened on the phone"))
            .map_err(s);
        send(jobs, id, Out::Text(r));
    });
}

/// The largest boot-type image read into memory to be compared.
const MAX_BOOT_IMAGE: u64 = 256 << 20;

/// The patched image pulled into the work folder - only one made after
/// this run's copy (`since`, the phone's clock) by the Magisk app (the
/// phone's media store says so, Android 10+), and only when it is a Magisk
/// patch of the stock image `stock`: the same boot-image header and
/// kernel, another ramdisk (review 0.2.0 security H1). The text the flash
/// question shows: its name, maker, time and SHA-256.
pub fn fetch_patched(jobs: &Jobs, id: u64, dev: Device, work: PathBuf, since: i64, stock: PathBuf) {
    jobs.spawn("boot-patched", move |jobs| {
        let run = || -> Result<(PathBuf, String), String> {
            make_work(&work)?;
            let found = br::patched_images(&dev).map_err(s)?;
            let sdk = buddy_device::info::props(&dev, &["ro.build.version.sdk"])
                .ok()
                .and_then(|v| v.first().and_then(|(_, v)| v.trim().parse::<u32>().ok()))
                .ok_or("the phone did not say its Android version")?;
            let owners = if found.is_empty() {
                None
            } else {
                br::media_owners(&dev, sdk).map_err(s)?
            };
            let p = br::pick_patched(found, since, owners.as_deref())?;
            if p.size < 4096 {
                return Err("the patched image is too small to be one".into());
            }
            if p.size > MAX_BOOT_IMAGE {
                return Err("the patched image is larger than 256 MiB: not a boot image".into());
            }
            let read = |path: &std::path::Path| -> Result<Vec<u8>, String> {
                let len = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
                if len > MAX_BOOT_IMAGE {
                    return Err(format!("{} is larger than 256 MiB", path.display()));
                }
                std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
            };
            let stock_bytes = read(&stock)?;
            buddy_device::files::pull(
                &dev,
                &p.path,
                &work,
                buddy_device::files::Conflict::Overwrite,
                &Cancel::new(),
                &mut |_| {},
            )
            .map_err(s)?;
            let local = work.join(&p.name);
            let patched = read(&local)?;
            if let Err(e) = buddy_fastboot::image::magisk_patch_matches(&stock_bytes, &patched) {
                let _ = std::fs::remove_file(&local);
                return Err(format!(
                    "{} is not a Magisk patch of the stock image copied in this run: {e}. It is not flashed.",
                    p.name
                ));
            }
            let sha: String = ring::digest::digest(&ring::digest::SHA256, &patched)
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let when = format!(
                "written {} (the phone's clock, UTC)",
                &crate::logfile::timestamp(
                    std::time::UNIX_EPOCH
                        + Duration::from_secs(u64::try_from(p.mtime).unwrap_or(0))
                )[..19]
            )
            .replace('T', " ");
            let who = match &p.owner {
                Some(o) => format!("made by {o}"),
                None => "the phone (Android 9 or older) can't say which app made it".into(),
            };
            Ok((
                local,
                format!(
                    "{}: {who}, {when}; checked against the stock image (the same header and kernel, a patched ramdisk); SHA-256 {sha}",
                    p.name
                ),
            ))
        };
        send(jobs, id, Out::Patched(run()));
    });
}

/// What an OTA package says about itself (META-INF/com/android/metadata).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OtaInfo {
    pub size: u64,
    pub pre_device: Vec<String>,
    pub post_build: String,
    pub ota_type: String,
    pub sha256: Option<String>,
}

pub fn ota_check(jobs: &Jobs, id: u64, path: PathBuf, sha: Option<[u8; 32]>, device: String) {
    jobs.spawn("boot-ota", move |jobs| {
        let run = || -> Result<OtaInfo, String> {
            let cancel = AtomicBool::new(false);
            let sha256 = check_sha(&path, sha, &cancel)?;
            let mut z = Zip::open(&path).map_err(s)?;
            let e = z
                .find("META-INF/com/android/metadata")
                .cloned()
                .ok_or("no META-INF/com/android/metadata: not an OTA package")?;
            let text =
                String::from_utf8_lossy(&z.read_small(&e, 64 * 1024).map_err(s)?).into_owned();
            let get = |k: &str| {
                text.lines()
                    .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
                    .map(|v| buddy_fastboot::clean(v.trim(), 200))
                    .unwrap_or_default()
            };
            let pre_device: Vec<String> = get("pre-device")
                .split(',')
                .map(|x| x.trim().to_owned())
                .filter(|x| !x.is_empty())
                .collect();
            if !device.is_empty() && !pre_device.is_empty() && !pre_device.contains(&device) {
                return Err(format!(
                    "this package is for {}, the phone is {device}: not sent",
                    pre_device.join(", ")
                ));
            }
            Ok(OtaInfo {
                size: std::fs::metadata(&path).map_err(s)?.len(),
                pre_device,
                post_build: get("post-build"),
                ota_type: get("ota-type"),
                sha256,
            })
        };
        send(jobs, id, Out::Ota(run()));
    });
}

/// The package to the phone in sideload mode, with progress; `cancel`
/// stops it.
pub fn sideload(jobs: &Jobs, id: u64, adb: Adb, t: Transport, path: PathBuf, cancel: Cancel) {
    jobs.spawn("boot-sideload", move |jobs| {
        let run = || -> Result<buddy_adb::sideload::Outcome, String> {
            let mut f =
                std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let size = f.metadata().map_err(s)?.len();
            let ctl = Ctl::stall(Duration::from_secs(120)).with_cancel(&cancel);
            let mut last = 0u64;
            buddy_adb::sideload::sideload_with(
                &adb,
                &t,
                &mut f,
                size,
                &ctl,
                &mut |n, total| {
                    if n - last >= 4 << 20 || n >= total {
                        last = n;
                        send(jobs, id, Out::Progress(n, total, "sent".into()));
                    }
                },
                // (after the last block recovery installs, silent for
                // minutes: no stall then - review 0.2.0 robustness L3)
                &mut || {
                    send(
                        jobs,
                        id,
                        Out::Progress(
                            size,
                            size,
                            "sent - the phone is installing: watch its screen".into(),
                        ),
                    )
                },
            )
            .map_err(s)
        };
        send(jobs, id, Out::Sideloaded(run()));
    });
}

/// A GSI archive's system image (and vbmeta) taken out, or the image as
/// given.
pub fn gsi_prepare(jobs: &Jobs, id: u64, path: PathBuf, sha: Option<[u8; 32]>, work: PathBuf) {
    jobs.spawn("boot-gsi", move |jobs| {
        let run = || -> Result<(PathBuf, Option<PathBuf>), String> {
            let cancel = AtomicBool::new(false);
            check_sha(&path, sha, &cancel)?;
            let is_zip = path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("zip"));
            if !is_zip {
                return Ok((path, None));
            }
            make_work(&work)?;
            let mut z = Zip::open(&path).map_err(s)?;
            let mut take = |name: &str| -> Result<Option<PathBuf>, String> {
                let Some(e) = z.entries.iter().find(|e| e.base() == name).cloned() else {
                    return Ok(None);
                };
                let lim = z.disk_limit();
                buddy_fastboot::zip::check_room(&work, e.size.min(lim)).map_err(s)?;
                let out = work.join(format!("gsi-{name}"));
                let mut f = std::fs::File::create(&out).map_err(s)?;
                z.extract(&e, &mut f, lim, &cancel, &mut |_| {})
                    .map_err(s)?;
                Ok(Some(out))
            };
            let system =
                take("system.img")?.ok_or("the archive has no system.img: not a GSI archive")?;
            let vbmeta = take("vbmeta.img")?;
            Ok((system, vbmeta))
        };
        send(jobs, id, Out::Gsi(run()));
    });
}

/// DSU: the GSI archive pushed to Download, the installer started.
pub fn dsu(
    jobs: &Jobs,
    id: u64,
    dev: Device,
    path: PathBuf,
    sha: Option<[u8; 32]>,
    userdata_gib: u64,
) {
    jobs.spawn("boot-dsu", move |jobs| {
        let run = || -> Result<String, String> {
            let cancel = AtomicBool::new(false);
            check_sha(&path, sha, &cancel)?;
            let z = Zip::open(&path).map_err(s)?;
            if !z.entries.iter().any(|e| e.base() == "system.img") {
                return Err("the archive has no system.img: DSU takes a GSI archive (.zip)".into());
            }
            let remote =
                br::push_to_download(&dev, &path, &Cancel::new(), &mut |_| {}).map_err(s)?;
            br::dsu_start(&dev, &remote, userdata_gib << 30).map_err(s)?;
            Ok("the DSU installer started on the phone: follow its notification".into())
        };
        send(jobs, id, Out::Text(run()));
    });
}

pub fn detect_root(jobs: &Jobs, id: u64, dev: Device) {
    jobs.spawn("boot-root", move |jobs| {
        let r = buddy_device::packages::detect_root(&dev)
            .map(|r| r != buddy_device::packages::Root::No)
            .map_err(s);
        send(jobs, id, Out::Root(r));
    });
}

pub fn modules(jobs: &Jobs, id: u64, dev: Device) {
    jobs.spawn("boot-modules", move |jobs| {
        send(jobs, id, Out::Modules(br::modules(&dev).map_err(s)));
    });
}

pub fn module_set(jobs: &Jobs, id: u64, dev: Device, module: String, a: ModuleAction) {
    jobs.spawn("boot-module", move |jobs| {
        let r = br::module_set(&dev, &module, a).and_then(|_| br::modules(&dev));
        send(jobs, id, Out::Modules(r.map_err(s)));
    });
}

pub fn backup_full(
    jobs: &Jobs,
    id: u64,
    dev: Device,
    package: String,
    into: PathBuf,
    cancel: Cancel,
) {
    jobs.spawn("boot-backup", move |jobs| {
        let r = br::backup_full(&dev, &package, &into, &cancel, &mut |_| {})
            .map(|d| format!("{package}: APKs and data saved to {}", d.display()))
            .map_err(s);
        send(jobs, id, Out::Text(r));
    });
}

/// An app's data put back - after the gate: the identity read when the
/// question opened is checked again first.
pub fn restore(
    jobs: &Jobs,
    id: u64,
    dev: Device,
    identity: buddy_device::identity::Identity,
    package: String,
    tar: PathBuf,
    cancel: Cancel,
) {
    jobs.spawn("boot-restore", move |jobs| {
        let r = buddy_device::identity::verify(&dev, &identity)
            .and_then(|_| br::restore_data(&dev, &package, &tar, &cancel))
            .map(|_| format!("{package}: data put back"))
            .map_err(s);
        send(jobs, id, Out::Text(r));
    });
}

/// A module removed at the next restart - after the gate.
pub fn module_remove(
    jobs: &Jobs,
    id: u64,
    dev: Device,
    identity: buddy_device::identity::Identity,
    module: String,
) {
    jobs.spawn("boot-module-remove", move |jobs| {
        let r = buddy_device::identity::verify(&dev, &identity)
            .and_then(|_| br::module_set(&dev, &module, ModuleAction::Remove))
            .and_then(|_| br::modules(&dev));
        send(jobs, id, Out::Modules(r.map_err(s)));
    });
}

/// The work folder removed (the wizard closed).
pub fn tidy(jobs: &Jobs, work: PathBuf) {
    jobs.spawn("boot-tidy", move |_| {
        let _ = std::fs::remove_dir_all(&work);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_are_well_formed() {
        for (tag, sha, date) in MAGISK_PINS {
            assert!(tag.starts_with('v'));
            assert!(buddy_fastboot::zip::parse_sha256(sha).is_some(), "{tag}");
            assert_eq!(date.len(), 10);
        }
        assert!(buddy_fastboot::zip::parse_sha256(MAGISK_CERT_SHA256).is_some());
        assert!(
            magisk_url("v31.1")
                .starts_with("https://github.com/topjohnwu/Magisk/releases/download/v31.1/")
        );
        // a wrong APK is refused before its signature is even read
        assert!(
            verify_magisk(b"PK\x03\x04 not magisk", "v31.1")
                .unwrap_err()
                .contains("not the Magisk")
        );
        assert!(
            verify_magisk(b"x", "v1.0")
                .unwrap_err()
                .contains("not pinned")
        );
    }

    /// The tests' stand-ins work in debug builds only (as the companion's).
    #[test]
    fn the_test_pins_are_debug_only() {
        // SAFETY: a variable no other test reads
        unsafe { std::env::set_var("BUDDY_MAGISK_TEST_SWITCH_CHECK", "ab".repeat(32)) };
        assert_eq!(
            test_override("BUDDY_MAGISK_TEST_SWITCH_CHECK").is_some(),
            cfg!(debug_assertions)
        );
    }

    /// The real releases, when a folder with them is given
    /// (BUDDY_MAGISK_APK_DIR: Magisk-<tag>.apk files as GitHub serves them).
    #[test]
    fn real_magisk_releases() {
        let Some(dir) = std::env::var_os("BUDDY_MAGISK_APK_DIR") else {
            return;
        };
        for (tag, _, _) in MAGISK_PINS {
            let b = std::fs::read(Path::new(&dir).join(format!("Magisk-{tag}.apk"))).unwrap();
            let said = verify_magisk(&b, tag).unwrap();
            assert!(said.contains(MAGISK_CERT_SHA256), "{said}");
        }
    }
}
