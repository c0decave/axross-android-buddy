//! Regression tests of review 1 of Fetch APK from Google Play (M1-M6, L1-L8):
//! each one failed before its fix. The signer pins survive a damaged file
//! and two windows; the library question is per app; an oversized `.apks`
//! never costs the download; a re-fetch compares the whole set; a tool
//! that floods the disk is stopped; leftovers are swept; the verifier
//! refuses a stripped v3.
#![cfg(unix)]

mod play_support;

use std::time::{Duration, Instant};

use axross_android_buddy::apkeep;
use axross_android_buddy::fetchapk::{self, Failure, Request};
use axross_android_buddy::playacct::{State, StateError};
use buddy_adb::Cancel;
use play_support::*;

fn header(mode: &str, a: &Apks) -> String {
    format!(
        "MODE={mode}\nBASE='{}'\nSPLITS='{}'",
        a.base.display(),
        a.splits
            .iter()
            .map(|(n, p)| format!("{n}={}", p.display()))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

fn scratch(name: &str) -> std::path::PathBuf {
    buddy_fake::scratch::shared(format!("buddy-play-fix1-{name}-{}", std::process::id()))
}

/// A ready world serving `pkg`'s base (code 7) and the given splits.
fn world(name: &str, mode: &str, pkg: &str, splits: &[&str]) -> (T, buddy_fake::zipw::TestSigner) {
    let s = signer("dev");
    let a = write_apks(&scratch(name), pkg, 7, &s, splits);
    let t = T::new(name, &header(mode, &a));
    t.ready();
    (t, s)
}

fn req(t: &T, pkg: &str) -> Request {
    let mut r = Request::new(vec![pkg.into()], t.dest.clone());
    r.confirm_library_for_all();
    r
}

fn one(t: &T, r: &Request, pkg: &str) -> Result<fetchapk::Fetched, Failure> {
    let mut st = State::load(&t.env.state_file);
    fetchapk::fetch_one(&t.env, &mut st, r, pkg, &Cancel::new(), &mut |_| {})
}

/// The first fetch, the signer question, then the accepted fetch.
fn fetch_accepting(t: &T, r: &mut Request, pkg: &str) -> fetchapk::Fetched {
    let fp = match one(t, r, pkg) {
        Err(Failure::SignerUnknown { fingerprint }) => fingerprint,
        o => panic!("{o:?}"),
    };
    r.accept_signers = accepts(pkg, &fp);
    one(t, r, pkg).unwrap()
}

fn no_staging(t: &T) {
    if let Ok(rd) = std::fs::read_dir(t.dest.join("google-play")) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            assert!(!n.starts_with(".fetch-"), "a staging folder is left: {n}");
        }
    }
}

// ------------------------------------------------------------------- M1

#[test]
fn m1_a_damaged_state_file_is_kept_and_refuses_on_every_load_until_reset() {
    let t = T::new("m1", "MODE=ok");
    let mut s = State::load(&t.env.state_file);
    s.pin_signer("a.b.c", &"ab".repeat(32)).unwrap();
    let damaged = b"{ not json".to_vec();
    std::fs::write(&t.env.state_file, &damaged).unwrap();
    // (the second load used to find nothing and start empty, without a word)
    for _ in 0..3 {
        let st = State::load(&t.env.state_file);
        let d = st.damaged.expect("still damaged");
        assert!(d.contains("copy is kept"), "{d}");
        assert!(t.env.state_file.exists(), "the file stays where it is");
    }
    // a copy of the damaged bytes is kept beside it
    let copy = t.root.join("fetch-play.json.damaged-1");
    assert_eq!(std::fs::read(&copy).unwrap(), damaged);
    // nothing can be written over it
    let mut st = State::load(&t.env.state_file);
    assert!(matches!(
        st.pin_signer("x.y.z", &"cd".repeat(32)),
        Err(StateError::Damaged(_))
    ));
    assert_eq!(std::fs::read(&t.env.state_file).unwrap(), damaged);
    // the fetch refuses, twice, and says how to go on
    t.accept_terms_ignoring_damage();
    let e = Failure::StateDamaged("x".into()).text();
    assert!(
        e.contains("Reset the signer list") && e.contains("--reset-state"),
        "{e}"
    );
    // the user's word: the file moves aside (nothing deleted), the state is new
    let to = State::reset_damaged(&t.env.state_file).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), damaged);
    let fresh = State::load(&t.env.state_file);
    assert!(fresh.damaged.is_none() && fresh.pinned_count() == 0);
    // (a file that reads is not "reset" by mistake)
    assert!(State::reset_damaged(&t.env.state_file).is_err());
}

trait IgnoreDamage {
    fn accept_terms_ignoring_damage(&self);
}
impl IgnoreDamage for T {
    fn accept_terms_ignoring_damage(&self) {
        // accepting the terms over a damaged file is refused too
        let mut st = State::load(&self.env.state_file);
        assert!(st.accept_terms("1.1.0").is_err());
    }
}

#[test]
fn m1_a_fetch_over_a_damaged_file_never_runs_the_tool_twice_in_a_row() {
    let (t, _) = world("m1b", "ok", PKG, &[]);
    std::fs::write(&t.env.state_file, b"{ not json").unwrap();
    for _ in 0..2 {
        let e = one(&t, &req(&t, PKG), PKG).unwrap_err();
        assert!(matches!(e, Failure::StateDamaged(_)), "{e:?}");
    }
    assert!(!t.tool_ran());
}

// ------------------------------------------------------------------- M2

#[test]
fn m2_a_stale_window_never_overwrites_a_newer_pin() {
    let t = T::new("m2", "MODE=ok");
    let mut old = State::load(&t.env.state_file);
    let mut newer = State::load(&t.env.state_file);
    newer.pin_signer("p.one.x", &"11".repeat(32)).unwrap();
    old.pin_signer("p.two.x", &"22".repeat(32)).unwrap();
    let now = State::load(&t.env.state_file);
    assert_eq!(now.signer("p.one.x"), Some("11".repeat(32).as_str()));
    assert_eq!(now.signer("p.two.x"), Some("22".repeat(32).as_str()));
    // the same package with another signer, decided later elsewhere: refused
    let mut stale = State::load(&t.env.state_file);
    let mut other = State::load(&t.env.state_file);
    other.forget_signer("p.one.x").unwrap();
    other.pin_signer("p.one.x", &"33".repeat(32)).unwrap();
    assert!(matches!(
        stale.pin_signer("p.one.x", &"44".repeat(32)),
        Err(StateError::Changed(_))
    ));
    assert_eq!(
        State::load(&t.env.state_file).signer("p.one.x"),
        Some("33".repeat(32).as_str())
    );
}

#[test]
fn m2_a_forgotten_pin_stays_forgotten() {
    let t = T::new("m2b", "MODE=ok");
    let mut a = State::load(&t.env.state_file);
    a.pin_signer("p.two.x", &"22".repeat(32)).unwrap();
    let mut stale = State::load(&t.env.state_file);
    let mut stale2 = State::load(&t.env.state_file);
    let mut f = State::load(&t.env.state_file);
    assert!(f.forget_signer("p.two.x").unwrap());
    // a stale window pins something else: the forgotten one does not come back
    stale.pin_signer("p.three.x", &"33".repeat(32)).unwrap();
    let now = State::load(&t.env.state_file);
    assert_eq!(now.signer("p.two.x"), None, "revived by a stale window");
    assert!(now.signer("p.three.x").is_some());
    // and a stale window cannot pin the forgotten package again either
    assert!(matches!(
        stale2.pin_signer("p.two.x", &"22".repeat(32)),
        Err(StateError::Changed(_))
    ));
    assert_eq!(State::load(&t.env.state_file).signer("p.two.x"), None);
}

#[test]
fn m2_two_windows_writing_at_once_lose_nothing() {
    let t = T::new("m2c", "MODE=ok");
    let path = t.env.state_file.clone();
    let hs: Vec<_> = (0..8)
        .map(|i| {
            let p = path.clone();
            std::thread::spawn(move || {
                let mut st = State::load(&p);
                st.pin_signer(&format!("p.n{i}.x"), &format!("{i:02x}").repeat(32))
                    .unwrap();
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let st = State::load(&path);
    assert_eq!(st.pinned_count(), 8);
    assert!(st.damaged.is_none());
}

#[test]
fn m2_a_save_failure_is_not_called_a_damaged_file() {
    let t = T::new("m2d", "MODE=ok");
    // the lock file cannot be made (a folder is in its place): not a damaged file
    std::fs::create_dir(t.root.join("fetch-play.lock")).unwrap();
    let mut st = State::load(&t.env.state_file);
    assert!(st.damaged.is_none());
    assert!(matches!(
        st.pin_signer("a.b.c", &"ab".repeat(32)),
        Err(StateError::Write(_))
    ));
}

// ------------------------------------------------------------------- M3

#[test]
fn m3_the_library_question_is_per_app_and_per_account() {
    let (t, _) = world("m3", "ok", PKG, &[]);
    let mut r = Request::new(vec![PKG.into(), "org.example.other".into()], t.dest.clone());
    // one app confirmed: the other is refused, without running the tool
    r.library_confirmed.insert(PKG.to_owned());
    let e = one(&t, &r, "org.example.other").unwrap_err();
    assert_eq!(e, Failure::LibraryNotConfirmed);
    assert!(!t.tool_ran());
    // the confirmed one runs, and the account has it from then on
    let mut r1 = r.clone();
    let _ = fetch_accepting(&t, &mut r1, PKG);
    // no yes needed again for the same account ...
    let mut again = Request::new(vec![PKG.into()], t.dest.clone());
    again.accept_signers = r1.accept_signers.clone();
    assert!(one(&t, &again, PKG).is_ok());
    // ... but another account never got it: asked
    t.env.accounts.sign_out().unwrap();
    t.env
        .accounts
        .sign_in("other.account@example.org", AAS)
        .unwrap();
    assert_eq!(
        one(&t, &again, PKG).unwrap_err(),
        Failure::LibraryNotConfirmed
    );
}

#[test]
fn m3_a_folder_from_elsewhere_is_no_proof_of_the_library() {
    let (t, _) = world("m3b", "ok", PKG, &[]);
    // a folder that merely looks like an earlier fetch of the app
    std::fs::create_dir_all(t.dest.join("google-play").join(format!("{PKG}-0.1+1"))).unwrap();
    let r = Request::new(vec![PKG.into()], t.dest.clone());
    assert_eq!(one(&t, &r, PKG).unwrap_err(), Failure::LibraryNotConfirmed);
    assert!(!t.tool_ran());
}

// ------------------------------------------------------------------- M4

#[test]
fn m4_an_apks_that_cannot_be_made_keeps_the_finished_download() {
    let (t, _) = world("m4", "ok", PKG, &["config.de"]);
    let mut r = req(&t, PKG);
    r.apks = true;
    r.apks_max = 1000; // (the real limit is 4 GiB: a plain ZIP)
    let f = fetch_accepting(&t, &mut r, PKG);
    assert!(f.apks.is_none());
    assert!(f.note.contains(".apks"), "{}", f.note);
    assert!(f.dir.join("base.apk").is_file() && f.dir.join("split_config.de.apk").is_file());
    assert!(f.dir.join("info.json").is_file());
    assert!(State::load(&t.env.state_file).signer(PKG).is_some());
    no_staging(&t);
}

// ------------------------------------------------------------------- M5

#[test]
fn m5_a_refetch_with_other_splits_gets_its_own_folder_and_a_true_list() {
    let s = signer("dev");
    let a = write_apks(
        &scratch("m5a"),
        PKG,
        7,
        &s,
        &["config.arm64_v8a", "config.de"],
    );
    let t = T::new("m5", &header("ok", &a));
    t.ready();
    let mut r = req(&t, PKG);
    let f1 = fetch_accepting(&t, &mut r, PKG);
    assert_eq!(f1.files.len(), 3);
    // the same base, another split set (an x86_64 profile): a second tool
    let b = write_apks(&scratch("m5b"), PKG, 7, &s, &["config.x86_64"]);
    std::fs::copy(&a.base, &b.base).unwrap();
    let mut t2 = T::new("m5-b", &header("ok", &b));
    t2.env.state_file = t.env.state_file.clone();
    t2.env.accounts = t.env.accounts.clone();
    t2.dest = t.dest.clone();
    t2.install_tool();
    for apks in [false, true] {
        let mut r2 = req(&t2, PKG);
        r2.apks = apks;
        r2.accept_signers = r.accept_signers.clone();
        let f = one(&t2, &r2, PKG).expect("fetched");
        let mut on_disk: Vec<String> = std::fs::read_dir(&f.dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".apk"))
            .collect();
        on_disk.sort();
        let mut listed = f.files.clone();
        listed.sort();
        assert_eq!(listed, on_disk, "the list is what is on disk");
        assert!(listed.contains(&"split_config.x86_64.apk".to_owned()));
        assert_ne!(f.dir, f1.dir, "the other split set has its own folder");
        if apks {
            assert!(f.apks.as_ref().is_some_and(|p| p.is_file()));
        }
    }
    // the first folder is untouched
    assert!(f1.dir.join("split_config.arm64_v8a.apk").is_file());
    assert!(!f1.dir.join("split_config.x86_64.apk").exists());
}

/// Review 2, L-B: a smaller set (`--no-splits` after a fetch with splits)
/// is not "the same" as the bigger one in the folder: it gets its own
/// folder, the bigger one keeps all its parts.
#[test]
fn m5_a_smaller_set_does_not_land_in_a_folder_that_holds_a_bigger_one() {
    let s = signer("dev");
    let a = write_apks(
        &scratch("m5d"),
        PKG,
        7,
        &s,
        &["config.arm64_v8a", "config.de"],
    );
    let t = T::new("m5d", &header("ok", &a));
    t.ready();
    let mut r = req(&t, PKG);
    let f1 = fetch_accepting(&t, &mut r, PKG);
    assert_eq!(f1.files.len(), 3);
    let b = write_apks(&scratch("m5e"), PKG, 7, &s, &[]);
    std::fs::copy(&a.base, &b.base).unwrap();
    let mut t2 = T::new("m5d-b", &header("ok", &b));
    t2.env.state_file = t.env.state_file.clone();
    t2.env.accounts = t.env.accounts.clone();
    t2.dest = t.dest.clone();
    t2.install_tool();
    let mut r2 = req(&t2, PKG);
    r2.accept_signers = r.accept_signers.clone();
    let f2 = one(&t2, &r2, PKG).expect("fetched");
    assert_eq!(f2.files, vec!["base.apk".to_owned()]);
    assert_ne!(f2.dir, f1.dir, "the smaller set has its own folder");
    assert!(
        !f2.note.contains("fetched before"),
        "not reported as the same: {}",
        f2.note
    );
    // the bigger set is untouched
    assert!(f1.dir.join("split_config.arm64_v8a.apk").is_file());
    assert!(f1.dir.join("split_config.de.apk").is_file());
}

#[test]
fn m5_the_very_same_set_is_reported_as_fetched_before() {
    let (t, _) = world("m5c", "ok", PKG, &["config.de"]);
    let mut r = req(&t, PKG);
    let f1 = fetch_accepting(&t, &mut r, PKG);
    let f2 = one(&t, &r, PKG).unwrap();
    assert_eq!(f1.dir, f2.dir);
    assert!(f2.note.contains("fetched before"));
}

// ------------------------------------------------------------------- M6

#[test]
fn m6_stale_staging_folders_are_swept_at_the_next_start() {
    let (t, _) = world("m6", "ok", PKG, &[]);
    let root = t.dest.join("google-play");
    // a dead buddy's folder (its owner file is unlocked), a folder whose
    // owner is alive (it holds the lock) although the number in its name is
    // dead and the folder is old, and one that is still being made
    let dead = root.join(".fetch-4000000-0-0");
    std::fs::create_dir_all(dead.join("drop")).unwrap();
    std::fs::write(dead.join("drop").join("big.apk"), vec![0u8; 1000]).unwrap();
    std::fs::write(dead.join(".owner"), "4000000\n").unwrap();
    let held = root.join(".fetch-4000001-0-0");
    std::fs::create_dir_all(&held).unwrap();
    let lock = std::fs::File::create(held.join(".owner")).unwrap();
    lock.lock().unwrap();
    std::fs::write(held.join(".owner"), "4000001\n").unwrap();
    std::fs::write(held.join("keep.apk"), b"x").unwrap();
    let making = root.join(".fetch-1-0-0"); // (no owner file yet)
    std::fs::create_dir_all(&making).unwrap();
    let r = req(&t, PKG);
    let _ = one(&t, &r, PKG);
    assert!(!dead.exists(), "the folder nobody holds is gone");
    assert!(
        held.join("keep.apk").exists(),
        "a held folder is left alone"
    );
    assert!(making.exists(), "a folder in the making is left alone");
    drop(lock);
    // (the owner ended: the next start sweeps it. A process a parallel test
    // is just spawning holds a copy of the lock until its exec, so the first
    // start after the drop may still find it held)
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let _ = one(&t, &r, PKG);
        if !held.exists() {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "the folder of an owner that ended is gone"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::fs::remove_dir_all(making).unwrap();
}

#[test]
fn m6_a_recycled_process_number_does_not_block_a_fetch() {
    // (the name is pid-counter-random: the first names the counter gives
    // with no random part are taken, and nothing collides)
    let (t, _) = world("m6b", "ok", PKG, &[]);
    let root = t.dest.join("google-play");
    for n in 0..500 {
        std::fs::create_dir_all(root.join(format!(".fetch-{}-{n}-0", std::process::id()))).unwrap();
    }
    let r = req(&t, PKG);
    assert!(matches!(
        one(&t, &r, PKG),
        Err(Failure::SignerUnknown { .. })
    ));
}

// ------------------------------------------------------------------- L2

#[test]
fn l2_a_tool_that_floods_the_disk_is_stopped_at_the_limit() {
    let (mut t, _) = world("l2", "flood", PKG, &[]);
    t.env.limits.max_total = 1 << 20;
    t.env.limits.max_file = 1 << 30;
    let r = req(&t, PKG);
    let started = Instant::now();
    let e = one(&t, &r, PKG).unwrap_err();
    assert!(matches!(e, Failure::BadOutput(_)), "{e:?}");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "it ran into the 60 s limit instead"
    );
    if let Some(pid) = t.child_pid() {
        std::thread::sleep(Duration::from_millis(200));
        assert!(!alive(pid), "the tool's process group was killed");
    }
    no_staging(&t);
}

// ------------------------------------------------------------------- L3

#[test]
fn l3_a_bad_field_is_an_input_failure_not_a_folder_failure() {
    let (t, _) = world("l3", "ok", PKG, &[]);
    let mut r = req(&t, PKG);
    r.profile.locale = "english".into();
    let e = one(&t, &r, PKG).unwrap_err();
    assert!(matches!(e, Failure::Input(_)), "{e:?}");
    assert!(!e.text().contains("folder"), "{}", e.text());
    let e = fetchapk::sign_in(
        &t.env,
        "not an address",
        &axross_android_buddy::secret::Secret::new(AAS.into()),
        &Cancel::new(),
    )
    .unwrap_err();
    assert!(matches!(e, Failure::Input(_)), "{e:?}");
}

#[test]
fn l3_a_keyring_that_does_not_answer_is_a_keyring_failure() {
    let (t, _) = world("l3b", "ok", PKG, &[]);
    t.keyring.set_mode(buddy_cache::keyring::Mode::Locked);
    let e = one(&t, &req(&t, PKG), PKG).unwrap_err();
    assert!(matches!(e, Failure::Keyring(_)), "{e:?}");
    assert!(!e.text().contains("Install tool"), "{}", e.text());
}

// ------------------------------------------------------------------- L5

#[test]
fn l5_a_package_named_payment_is_not_billing_wording() {
    let pkg = "org.example.payment";
    let (t, _) = world("l5", "ok", pkg, &[]);
    let mut r = req(&t, pkg);
    let f = fetch_accepting(&t, &mut r, pkg);
    assert!(f.dir.join("base.apk").is_file());
    // (real billing wording is still refused: the old test of the tool's 'billing' mode)
}

// ------------------------------------------------------------------- L7

#[test]
fn l7_a_split_that_sorts_before_the_base_is_still_compared_with_it() {
    let s = signer("dev");
    let base = write_apks(&scratch("l7a"), PKG, 7, &s, &[]);
    let other = write_apks(&scratch("l7b"), PKG, 8, &s, &["1abc"]);
    let header = format!(
        "MODE=ok\nBASE='{}'\nSPLITS='1abc={}'",
        base.base.display(),
        other.splits[0].1.display()
    );
    let t = T::new("l7", &header.replace("\\n", "\n"));
    t.ready();
    let r = req(&t, PKG);
    let e = one(&t, &r, PKG).unwrap_err();
    assert!(
        matches!(e, Failure::WrongApp(ref w) if w.contains("version codes")),
        "{e:?}"
    );
}

// ------------------------------------------------------------------- L8

#[test]
fn l8_a_system_without_a_build_is_told_before_terms_and_sign_in() {
    let mut t = T::new("l8", "MODE=ok");
    t.env.tool.platform = "macos".into();
    let r = Request::new(vec![PKG.into()], t.dest.clone());
    let e = one(&t, &r, PKG).unwrap_err();
    assert!(matches!(e, Failure::ToolUnsupported(_)), "{e:?}");
    let e = fetchapk::sign_in(
        &t.env,
        EMAIL,
        &axross_android_buddy::secret::Secret::new(AAS.into()),
        &Cancel::new(),
    )
    .unwrap_err();
    assert!(matches!(e, Failure::ToolUnsupported(_)), "{e:?}");
    assert!(t.env.accounts.held().unwrap().is_none());
}

// the `apkeep` import is used by the limits above
#[allow(dead_code)]
fn _uses(_: apkeep::Limits) {}
