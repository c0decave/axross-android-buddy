//! Boot and root on the fastboot side, against the fake fastboot and fake
//! factory images: the ZIP reader, the factory image's checks and plan,
//! the plan runner (stop, cancel, resume, an unplug), unlock_ability and
//! fetch.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use buddy_fake::zipw::{self, Factory as FakeFactory, File};
use buddy_fastboot::factory::{self, Parts};
use buddy_fastboot::plan::{self, Expect, Limits};
use buddy_fastboot::zip::Zip;
use buddy_fastboot::{Change, Fastboot, Lock};
use serde_json::json;

static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Fake {
    fb: Fastboot,
    state: PathBuf,
    dir: PathBuf,
}

fn fake(name: &str, vars: serde_json::Value, flash_ms: u64) -> Fake {
    let dir = buddy_fake::scratch::shared(format!("buddy-fbboot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("state.json");
    std::fs::write(
        &state,
        serde_json::to_vec(&json!({"devices": [{"serial": "PX1", "usb": "1-1", "vars": vars}], "log": [], "flash_ms": flash_ms})).unwrap(),
    )
    .unwrap();
    // SAFETY: one test at a time (LOCK), set before its runs
    unsafe { std::env::set_var("FAKE_FASTBOOT_STATE", &state) };
    Fake {
        fb: Fastboot::at(PathBuf::from(env!("CARGO_BIN_EXE_fake-fastboot"))),
        state,
        dir,
    }
}

fn state(f: &Fake) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(&f.state).unwrap()).unwrap()
}

fn pixel_vars() -> serde_json::Value {
    json!({"product": "oriole", "serialno": "PX1", "unlocked": "yes", "current-slot": "a",
        "is-userspace": "no", "version-bootloader": "slider-1.2-8318357",
        "version-baseband": "g5123b-120000-1", "unlock_ability": "1",
        "partition-size:boot_a": "0x4000000"})
}

const INFO: &str = "require board=oriole\nrequire version-bootloader=slider-1.3-9009001\nrequire version-baseband=g5123b-130000-1\n";

fn boot_img(tag: &str) -> Vec<u8> {
    let mut v = b"ANDROID!".to_vec();
    v.extend_from_slice(tag.as_bytes());
    v.resize(8192, 0);
    v
}

fn factory_zip(dir: &std::path::Path, bl: &str, deflated: bool) -> PathBuf {
    let vbmeta = buddy_fastboot::avb::build(0, &["vbmeta_system"], "avbtool");
    let vbs = buddy_fastboot::avb::build(0, &[], "sys");
    let f = FakeFactory {
        device: "oriole",
        build: "AP4A.250105.002",
        bootloader: Some(bl),
        radio: Some("g5123b-130000-1"),
        info: INFO,
        images: vec![
            ("boot.img", boot_img("boot")),
            ("init_boot.img", boot_img("init")),
            ("vbmeta.img", vbmeta),
            ("vbmeta_system.img", vbs),
            ("system.img", vec![1u8; 20000]),
        ],
        inner_deflated: deflated,
    };
    let p = dir.join(format!("oriole-ap4a-factory-{bl}-{deflated}.zip"));
    std::fs::write(&p, f.build()).unwrap();
    p
}

#[test]
fn the_zip_reader_checks_what_it_reads() {
    let dir = buddy_fake::scratch::shared(format!("buddy-zipr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let big: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let bytes = zipw::zip(&[
        File {
            name: "a.txt",
            data: b"hello",
            deflate: false,
        },
        File {
            name: "dir/big.bin",
            data: &big,
            deflate: true,
        },
    ]);
    let p = dir.join("t.zip");
    std::fs::write(&p, &bytes).unwrap();
    let mut z = Zip::open(&p).unwrap();
    assert_eq!(z.entries.len(), 2);
    let e = z.find("dir/big.bin").unwrap().clone();
    let mut out = Vec::new();
    z.extract(&e, &mut out, u64::MAX, &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(out, big);
    // a size cap
    assert!(
        z.extract(
            &e,
            &mut Vec::new(),
            10,
            &AtomicBool::new(false),
            &mut |_| {}
        )
        .is_err()
    );
    // a byte changed in a stored entry: the CRC-32 catches it
    let mut bad = bytes.clone();
    let at = bad.windows(5).position(|w| w == b"hello").unwrap();
    bad[at] = b'j';
    std::fs::write(&p, &bad).unwrap();
    let mut z = Zip::open(&p).unwrap();
    let e = z.find("a.txt").unwrap().clone();
    let err = z.read_small(&e, 100).unwrap_err().to_string();
    assert!(err.contains("CRC"), "{err}");
    // a name that climbs out is refused
    let evil = zipw::zip(&[File {
        name: "../evil",
        data: b"x",
        deflate: false,
    }]);
    std::fs::write(&p, evil).unwrap();
    assert!(Zip::open(&p).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_factory_image_is_read_checked_and_flashed_without_a_wipe() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fake("happy", pixel_vars(), 0);
    for deflated in [false, true] {
        let zip = factory_zip(&f.dir, "slider-1.3-9009001", deflated);
        let work = f.dir.join(format!("work-{deflated}"));
        std::fs::create_dir_all(&work).unwrap();
        let fz = factory::inspect(&zip, &work, &AtomicBool::new(false)).unwrap();
        assert_eq!(fz.device, "oriole");
        assert_eq!(fz.image.1, "ap4a.250105.002");
        assert!(fz.partitions.contains(&"init_boot".to_owned()));
        // the vbmeta digest over the chain
        let entry = Zip::open(&zip).unwrap().find(&fz.image.0).unwrap().clone();
        let mut inner =
            factory::image_zip(&zip, &entry, &work, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let d = buddy_fastboot::avb::digest(&mut |n| {
            let mut v = Vec::new();
            inner
                .extract_named(&format!("{n}.img"), &mut v, &AtomicBool::new(false))
                .map(|_| v)
        })
        .unwrap();
        assert_eq!(d.len(), 32);
    }
    let zip = factory_zip(&f.dir, "slider-1.3-9009001", true);
    let work = f.dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let fz = factory::inspect(&zip, &work, &AtomicBool::new(false)).unwrap();
    let vars = f.fb.getvar_all("PX1").unwrap();
    let fit = factory::check(&fz, &vars);
    assert!(fit.ok(), "{fit:?}");
    // the parts taken out
    let mut z = Zip::open(&zip).unwrap();
    let mut take = |n: &str| {
        let e = z.find(n).unwrap().clone();
        let out = work.join(e.base());
        let mut file = std::fs::File::create(&out).unwrap();
        z.extract(
            &e,
            &mut file,
            u64::MAX,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        out
    };
    let parts = Parts {
        bootloader: Some(take(&fz.bootloader.as_ref().unwrap().0)),
        radio: Some(take(&fz.radio.as_ref().unwrap().0)),
        image_zip: take(&fz.image.0),
    };
    let steps = factory::plan(&fz, &parts, false);
    let expect = Expect::of("PX1", &vars, true);
    let jdir = f.dir.join("journal");
    let pj = plan::journal::create(&jdir, "PX1", &steps).unwrap();
    let limits = Limits {
        wait: Duration::from_secs(10),
        settle: Duration::from_millis(10),
    };
    let end = plan::run(
        &f.fb,
        &expect,
        &steps,
        &[],
        &pj,
        &jdir,
        &limits,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(end.done.len(), 5);
    assert!(!end.stopped);
    let st = state(&f);
    let dev = &st["devices"][0];
    // the bootloader and radio written first (their versions now the new ones),
    // then the update - which checked android-info.txt itself
    assert_eq!(dev["vars"]["version-bootloader"], "slider-1.3-9009001");
    assert_eq!(dev["vars"]["version-baseband"], "g5123b-130000-1");
    assert!(dev["updated"].is_string());
    assert!(dev["wiped"].is_null(), "no wipe unless chosen");
    let log: Vec<Vec<String>> = serde_json::from_value(st["log"].clone()).unwrap();
    assert!(
        log.iter()
            .any(|a| a.contains(&"update".to_owned()) && !a.contains(&"-w".to_owned()))
    );
    assert_eq!(plan::journal::done(&pj), vec![0, 1, 2, 3, 4]);
    // with the wipe chosen: -w
    let steps = factory::plan(&fz, &parts, true);
    let pj = plan::journal::create(&jdir, "PX1", &steps).unwrap();
    plan::run(
        &f.fb,
        &expect,
        &steps,
        &[0, 1, 2, 3],
        &pj,
        &jdir,
        &limits,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(state(&f)["devices"][0]["wiped"], true);
}

#[test]
fn a_factory_image_that_does_not_fit_is_refused() {
    let zip_dir = buddy_fake::scratch::shared(format!("buddy-fbrefuse-{}", std::process::id()));
    std::fs::create_dir_all(&zip_dir).unwrap();
    let zip = factory_zip(&zip_dir, "slider-1.3-9009001", false);
    let fz = factory::inspect(&zip, &zip_dir, &AtomicBool::new(false)).unwrap();
    let base: BTreeMap<String, String> = serde_json::from_value(pixel_vars()).unwrap();
    // the wrong product
    let mut v = base.clone();
    v.insert("product".into(), "raven".into());
    assert!(
        factory::check(&fz, &v)
            .refusals
            .iter()
            .any(|r| r.contains("wrong product"))
    );
    // a bootloader newer than the image's: going back is refused
    let mut v = base.clone();
    v.insert("version-bootloader".into(), "slider-1.4-9999999".into());
    let fit = factory::check(&fz, &v);
    assert!(
        fit.refusals.iter().any(|r| r.contains("go back")),
        "{fit:?}"
    );
    // a locked bootloader
    let mut v = base.clone();
    v.insert("unlocked".into(), "no".into());
    assert!(!factory::check(&fz, &v).ok());
    // an image whose bootloader is not the one its android-info asks for
    let zip2 = factory_zip(&zip_dir, "slider-1.1-1", false);
    let fz2 = factory::inspect(&zip2, &zip_dir, &AtomicBool::new(false)).unwrap();
    assert!(
        factory::check(&fz2, &base)
            .refusals
            .iter()
            .any(|r| r.contains("mixed-up"))
    );
    // an OTA package is not a factory image
    let ota = zipw::zip(&[
        File {
            name: "payload.bin",
            data: b"CrAU",
            deflate: false,
        },
        File {
            name: "META-INF/com/android/metadata",
            data: b"pre-device=oriole\n",
            deflate: true,
        },
    ]);
    let p = zip_dir.join("ota.zip");
    std::fs::write(&p, ota).unwrap();
    let e = factory::inspect(&p, &zip_dir, &AtomicBool::new(false))
        .unwrap_err()
        .to_string();
    assert!(e.contains("OTA package"), "{e}");
    let _ = std::fs::remove_dir_all(&zip_dir);
}

#[test]
fn stop_cancel_resume_and_an_unplug() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fake("stop", pixel_vars(), 1500);
    let img = f.dir.join("x.img");
    std::fs::write(&img, boot_img("x")).unwrap();
    let flash = |p: &str| factory::Step {
        change: Change::Flash {
            partition: p.into(),
            image: img.clone(),
            slot: None,
        },
        what: format!("write {p}"),
        userspace: false,
    };
    let steps = vec![flash("boot"), flash("init_boot"), flash("dtbo")];
    let vars = f.fb.getvar_all("PX1").unwrap();
    let expect = Expect::of("PX1", &vars, true);
    let jdir = f.dir.join("journal");
    let limits = Limits {
        wait: Duration::from_secs(3),
        settle: Duration::from_millis(10),
    };
    // Stop: asked during step 1, it ends after that step - nothing half-written
    let pj = plan::journal::create(&jdir, "PX1", &steps).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let end = plan::run(
        &f.fb,
        &expect,
        &steps,
        &[],
        &pj,
        &jdir,
        &limits,
        &stop,
        &AtomicBool::new(false),
        &mut |n| {
            if n == plan::Note::Running(0) {
                s2.store(true, Ordering::SeqCst);
            }
        },
    )
    .unwrap();
    assert!(end.stopped);
    assert_eq!(end.done, vec![0]);
    assert_eq!(plan::journal::done(&pj), vec![0]);
    // the hard cancel in the middle of step 2: that change's journal never ended
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    let e = plan::run(
        &f.fb,
        &expect,
        &steps,
        &plan::journal::done(&pj),
        &pj,
        &jdir,
        &limits,
        &AtomicBool::new(false),
        &cancel,
        &mut |n| {
            if n == plan::Note::Running(1) {
                let c3 = c2.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(400));
                    c3.store(true, Ordering::SeqCst);
                });
            }
        },
    )
    .unwrap_err();
    assert_eq!(e, buddy_fastboot::Error::Cancelled);
    assert_eq!(
        plan::journal::done(&pj),
        vec![0],
        "step 2 is not recorded done"
    );
    let unfinished = buddy_fastboot::run::journal::recent(&jdir, 10)
        .into_iter()
        .filter(|(p, o)| o.is_none() && p != &pj)
        .count();
    assert_eq!(unfinished, 1, "the cut flash's journal has no end mark");
    // resume: from what the journal says, steps 2 and 3
    let end = plan::run(
        &f.fb,
        &expect,
        &steps,
        &plan::journal::done(&pj),
        &pj,
        &jdir,
        &limits,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(end.done, vec![0, 1, 2]);
    // an unplug: the phone gone, the plan ends with why
    let mut st = state(&f);
    st["devices"] = json!([]);
    std::fs::write(&f.state, serde_json::to_vec(&st).unwrap()).unwrap();
    let pj2 = plan::journal::create(&jdir, "PX1", &steps).unwrap();
    let e = plan::run(
        &f.fb,
        &expect,
        &steps,
        &[],
        &pj2,
        &jdir,
        &limits,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(e.to_string().contains("did not come back"), "{e}");
}

#[test]
fn another_phone_or_mode_stops_a_plan() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fake("other", pixel_vars(), 0);
    let vars = f.fb.getvar_all("PX1").unwrap();
    let mut expect = Expect::of("PX1", &vars, true);
    expect.product = "raven".into();
    let steps = vec![factory::Step {
        change: Change::Reboot(buddy_fastboot::RebootTarget::Bootloader),
        what: "restart".into(),
        userspace: false,
    }];
    let jdir = f.dir.join("journal");
    let pj = plan::journal::create(&jdir, "PX1", &steps).unwrap();
    let limits = Limits {
        wait: Duration::from_secs(3),
        settle: Duration::from_millis(10),
    };
    let e = plan::run(
        &f.fb,
        &expect,
        &steps,
        &[],
        &pj,
        &jdir,
        &limits,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(e, buddy_fastboot::Error::Changed(_)), "{e:?}");
    // a step for fastbootd while the phone is in the bootloader
    let expect = Expect::of("PX1", &vars, true);
    let steps = vec![factory::Step {
        userspace: true,
        ..steps[0].clone()
    }];
    let e = plan::run(
        &f.fb,
        &expect,
        &steps,
        &[],
        &pj,
        &jdir,
        &limits,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(e.to_string().contains("fastbootd"), "{e}");
}

#[test]
fn unlock_ability_and_fetch() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut v = pixel_vars();
    v["unlocked"] = json!("no");
    v["unlock_ability"] = json!("0");
    let f = fake("ability", v, 0);
    assert_eq!(f.fb.unlock_ability("PX1").unwrap(), Some(false));
    // the bootloader refuses: nothing gets around it
    let e =
        f.fb.change(
            "PX1",
            &Change::Flashing(Lock::Unlock),
            &f.dir.join("j"),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(matches!(e, buddy_fastboot::Error::Failed { .. }), "{e:?}");
    assert_eq!(f.fb.getvar_all("PX1").unwrap()["unlocked"], "no");
    let mut st = state(&f);
    st["devices"][0]["vars"]["unlock_ability"] = json!("1");
    std::fs::write(&f.state, serde_json::to_vec(&st).unwrap()).unwrap();
    assert_eq!(f.fb.unlock_ability("PX1").unwrap(), Some(true));
    // fetch: fastbootd only
    let out = f.dir.join("boot_a.img");
    let mut st = state(&f);
    st["devices"][0]["images"] = json!({"boot_a": "414e44524f494421"});
    std::fs::write(&f.state, serde_json::to_vec(&st).unwrap()).unwrap();
    assert!(
        f.fb.fetch("PX1", "boot_a", &out, &AtomicBool::new(false))
            .is_err()
    );
    f.fb.change(
        "PX1",
        &Change::Reboot(buddy_fastboot::RebootTarget::Fastbootd),
        &f.dir.join("j"),
        &AtomicBool::new(false),
    )
    .unwrap();
    f.fb.fetch("PX1", "boot_a", &out, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), b"ANDROID!");
    assert!(
        f.fb.fetch("PX1", "../x", &out, &AtomicBool::new(false))
            .is_err()
    );
}
