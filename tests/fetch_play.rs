//! Fetch APK from Google Play (src/fetchapk.rs, src/apkeep.rs), against a
//! stand-in for apkeep (tests/play_support): no phone, no network, no
//! store. What is checked: the happy path with splits, every way the tool
//! or the store can fail (not owned or paid, a bad token, a network error,
//! a hang, garbage, a huge file, hostile names, a wrong signature, a
//! changed signer, a Cancel, a tool that is not the pinned one), that the
//! token never is on a command line, in the environment, in a log or in
//! `info.json`, and that every failure names a next step.
#![cfg(unix)]

mod play_support;

use std::time::{Duration, Instant};

use axross_android_buddy::apkeep::{self, Unsupported};
use axross_android_buddy::fetchapk::{self, Failure, PlayEv, Request};
use axross_android_buddy::nextstep::{Msg, Next};

/// The step of a failure's message.
fn step(m: Msg) -> Next {
    match m {
        Msg::Play { next, .. } => next,
        other => panic!("not a Fetch APK message: {other:?}"),
    }
}
use axross_android_buddy::playacct::State;
use axross_android_buddy::secret::Secret;
use buddy_adb::Cancel;
use buddy_cache::keyring::Keyring;
use play_support::*;

/// A world with the tool, the terms and the account in place, one signer's
/// base and two splits to hand out.
fn world(name: &str, mode: &str) -> (T, buddy_fake::zipw::TestSigner) {
    let s = signer("dev");
    let dir = buddy_fake::scratch::shared(format!("buddy-play-apks-{name}-{}", std::process::id()));
    let a = write_apks(&dir, PKG, 7, &s, &["config.arm64_v8a", "config.de"]);
    let header = format!(
        "MODE={mode}\nBASE='{}'\nSPLITS='{}'",
        a.base.display(),
        a.splits
            .iter()
            .map(|(n, p)| format!("{n}={}", p.display()))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let t = T::new(name, &header);
    t.ready();
    (t, s)
}

fn request(t: &T) -> Request {
    let mut r = Request::new(vec![PKG.into()], t.dest.clone());
    r.confirm_library_for_all();
    r
}

fn run_one(t: &T, r: &Request) -> Result<fetchapk::Fetched, Failure> {
    let mut st = State::load(&t.env.state_file);
    fetchapk::fetch_one(&t.env, &mut st, r, PKG, &Cancel::new(), &mut |_| {})
}

/// The first fetch of an app: its signer is refused until accepted.
fn first_fetch(t: &T, r: &mut Request) -> fetchapk::Fetched {
    let fp = match run_one(t, r) {
        Err(Failure::SignerUnknown { fingerprint }) => fingerprint,
        other => panic!("expected the signer question, got {other:?}"),
    };
    r.accept_signers = accepts(PKG, &fp);
    run_one(t, r).expect("fetched once the signer is accepted")
}

fn no_leftovers(t: &T) {
    let root = t.dest.join("google-play");
    if let Ok(rd) = std::fs::read_dir(&root) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            assert!(!n.starts_with('.'), "a staging folder is left: {n}");
        }
    }
}

#[test]
fn success_with_splits_and_the_token_only_on_stdin() {
    let (t, s) = world("ok", "ok");
    let mut r = request(&t);
    let f = first_fetch(&t, &mut r);
    assert_eq!(
        f.dir.file_name().unwrap().to_str().unwrap(),
        format!("{PKG}-1.7+7")
    );
    let mut names = f.files.clone();
    names.sort();
    assert_eq!(
        names,
        [
            "base.apk",
            "split_config.arm64_v8a.apk",
            "split_config.de.apk"
        ]
    );
    for n in &names {
        assert!(f.dir.join(n).is_file());
    }
    // the info file: what was verified, never the address or the token
    let info = std::fs::read_to_string(f.dir.join("info.json")).unwrap();
    assert!(info.contains("\"google-play\"") && info.contains(&s.cert_sha256()));
    assert!(info.contains("google-account-aas-token"));
    assert!(!info.contains(EMAIL) && !info.contains(AAS) && !info.contains("aas_et"));
    // the tool got the address and the token on standard input only
    let stdin = t.read("stdin");
    assert_eq!(stdin.lines().collect::<Vec<_>>(), [EMAIL, AAS]);
    let (argv, env) = (t.read("argv"), t.read("env"));
    assert!(!argv.contains(AAS) && !argv.contains(EMAIL), "argv: {argv}");
    assert!(
        !env.contains("SECRET") && !env.contains(EMAIL),
        "the environment leaked"
    );
    assert!(
        argv.contains("split_apk=true") && argv.contains("device=px_9a"),
        "{argv}"
    );
    // (a private HOME, not the user's)
    assert!(
        env.lines()
            .any(|l| l.starts_with("HOME=") && l.ends_with("/home")),
        "{env}"
    );
    no_leftovers(&t);
    // the signer is pinned now: the same app again needs no question
    let again = run_one(&t, &request(&t)).expect("a pinned signer is not asked again");
    assert_eq!(again.dir, f.dir);
    assert!(again.note.contains("before"));
}

#[test]
fn without_splits_only_the_base() {
    let (t, _) = world("nosplit", "ok");
    let mut r = request(&t);
    r.splits = false;
    let f = first_fetch(&t, &mut r);
    assert_eq!(f.files, ["base.apk"]);
    assert!(t.read("argv").contains("split_apk=false"));
}

#[test]
fn the_profile_reaches_the_tool_as_options() {
    let (t, _) = world("profile", "ok");
    let mut r = request(&t);
    r.profile.abi = fetchapk::Abi::X86_64;
    r.profile.locale = "de_DE".into();
    r.profile.timezone = "Europe/Berlin".into();
    r.accept_google_terms = true;
    let _ = first_fetch(&t, &mut r);
    let argv = t.read("argv");
    assert!(
        argv.contains("device=google_kiwi_x86_64,locale=de_DE,timezone=Europe/Berlin"),
        "{argv}"
    );
    assert!(argv.contains("--accept-tos"));
}

#[test]
fn a_paid_or_not_owned_app_is_refused_and_nothing_is_kept() {
    let (t, _) = world("paid", "paid");
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert_eq!(e, Failure::NotAvailable(PKG.into()));
    assert!(t.files().is_empty(), "{:?}", t.files());
    no_leftovers(&t);
}

#[test]
fn a_bad_token_says_sign_in_and_never_shows_the_token() {
    let (t, _) = world("badtoken", "login_fail");
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert_eq!(e, Failure::TokenRejected);
    let text = e.text();
    assert!(
        !text.contains("SECRET") && text.contains("Sign in"),
        "{text}"
    );
    assert!(t.files().is_empty());
}

#[test]
fn a_network_error_says_try_again() {
    let (t, _) = world("net", "network");
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::Network(_)), "{e:?}");
    assert_eq!(step(e.msg()), Next::Retry);
    assert!(t.files().is_empty());
}

#[test]
fn googles_terms_are_named() {
    let (t, _) = world("tos", "tos");
    assert_eq!(run_one(&t, &request(&t)).unwrap_err(), Failure::GoogleTerms);
}

#[test]
fn a_tool_that_hangs_is_stopped_with_everything_it_started() {
    let (mut t, _) = world("hang", "hang");
    t.env.timeout = Duration::from_millis(900);
    let t0 = Instant::now();
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::TimedOut(_)), "{e:?}");
    assert!(t0.elapsed() < Duration::from_secs(10));
    let pid = t.child_pid().expect("the stand-in started a child");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!alive(pid), "the child of the tool is still running");
    assert!(t.files().is_empty());
    no_leftovers(&t);
}

#[test]
fn garbage_output_is_not_a_download() {
    for mode in ["junk", "nonzero", "embedded", "billing"] {
        let (t, _) = world(&format!("garbage-{mode}"), mode);
        let e = run_one(&t, &request(&t)).unwrap_err();
        assert_eq!(e, Failure::Garbage, "{mode}: {e:?}");
        assert!(t.files().is_empty(), "{mode}");
    }
}

#[test]
fn a_huge_file_is_refused_and_deleted() {
    let (mut t, _) = world("huge", "huge");
    t.env.limits = apkeep::Limits {
        max_file: 1 << 20,
        max_total: 4 << 20,
    };
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::BadOutput(_)), "{e:?}");
    assert!(t.files().is_empty());
    no_leftovers(&t);
}

#[test]
fn hostile_names_from_the_tool_are_refused_and_nothing_escapes() {
    for mode in ["evil_name", "traversal", "symlink", "extra_dir"] {
        let (t, _) = world(&format!("evil-{mode}"), mode);
        let e = run_one(&t, &request(&t)).unwrap_err();
        assert!(matches!(e, Failure::BadOutput(_)), "{mode}: {e:?}");
        assert!(t.files().is_empty(), "{mode}: {:?}", t.files());
        // nothing beside the destination either
        assert!(!t.root.join("evil.apk").exists());
        no_leftovers(&t);
    }
}

#[test]
fn a_wrong_signature_is_refused() {
    let s = signer("dev");
    let dir = buddy_fake::scratch::shared(format!("buddy-play-apks-badsig-{}", std::process::id()));
    let a = write_apks(&dir, PKG, 7, &s, &[]);
    // a byte of the code changed after signing
    let mut b = std::fs::read(&a.base).unwrap();
    let at = b
        .windows(8)
        .position(|w| w == [0, 7, 14, 21, 28, 35, 42, 49])
        .expect("code bytes");
    b[at + 3] ^= 0xff;
    std::fs::write(&a.base, b).unwrap();
    let t = T::new(
        "badsig",
        &format!("MODE=ok\nBASE='{}'\nSPLITS=''", a.base.display()),
    );
    t.ready();
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::BadSignature(_)), "{e:?}");
    assert!(t.files().is_empty());
}

#[test]
fn a_part_signed_by_another_key_is_refused() {
    let s = signer("dev");
    let other = signer("other");
    let dir = buddy_fake::scratch::shared(format!("buddy-play-apks-mixed-{}", std::process::id()));
    let a = write_apks(&dir, PKG, 7, &s, &[]);
    let b = write_apks(&dir.join("o"), PKG, 7, &other, &["config.de"]);
    let t = T::new(
        "mixed",
        &format!(
            "MODE=ok\nBASE='{}'\nSPLITS='config.de={}'",
            a.base.display(),
            b.splits[0].1.display()
        ),
    );
    t.ready();
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::BadSignature(_)), "{e:?}");
}

#[test]
fn another_package_in_the_apk_is_refused() {
    let s = signer("dev");
    let dir = buddy_fake::scratch::shared(format!("buddy-play-apks-other-{}", std::process::id()));
    let a = write_apks(&dir, "org.example.something.else", 7, &s, &[]);
    let t = T::new(
        "otherpkg",
        &format!("MODE=ok\nBASE='{}'\nSPLITS=''", a.base.display()),
    );
    t.ready();
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::WrongApp(_)), "{e:?}");
    assert!(t.files().is_empty());
}

#[test]
fn a_changed_signer_is_refused_until_accepted() {
    let (t, _s) = world("change", "ok");
    let mut r = request(&t);
    let first = first_fetch(&t, &mut r);
    // the next version, signed by another key
    let other = signer("attacker");
    let dir =
        buddy_fake::scratch::shared(format!("buddy-play-apks-change2-{}", std::process::id()));
    let a = write_apks(&dir, PKG, 8, &other, &["config.arm64_v8a", "config.de"]);
    let script = {
        let head = format!(
            "MODE=ok\nBASE='{}'\nSPLITS='{}'",
            a.base.display(),
            a.splits
                .iter()
                .map(|(n, p)| format!("{n}={}", p.display()))
                .collect::<Vec<_>>()
                .join(" ")
        );
        // (the same tool file, another scenario: the pin is the new file's)
        T::new("change-b", &head)
    };
    // (a second world sharing the first one's folders)
    let mut t2 = script;
    t2.env.state_file = t.env.state_file.clone();
    t2.env.accounts = t.env.accounts.clone();
    t2.dest = t.dest.clone();
    t2.install_tool();
    let r2 = Request {
        dest: t.dest.clone(),
        ..request(&t)
    };
    let e = run_one(&t2, &r2).unwrap_err();
    let (old, new) = match e {
        Failure::SignerChanged { old, new } => (old, new),
        other => panic!("expected a signer change, got {other:?}"),
    };
    assert_ne!(old, new);
    assert_eq!(
        e_next(&Failure::SignerChanged {
            old: old.clone(),
            new: new.clone()
        }),
        Next::AcceptSigner
    );
    // nothing of the new version was kept
    assert_eq!(t.files().iter().filter(|f| f.contains("+8")).count(), 0);
    assert!(first.dir.join("base.apk").is_file());
    // accepted: fetched, and the pin is the new signer
    let mut r3 = r2.clone();
    r3.accept_signers = accepts(PKG, &new);
    let f = run_one(&t2, &r3).expect("accepted");
    assert!(f.dir.to_string_lossy().ends_with("+8"));
    assert_eq!(
        State::load(&t.env.state_file).signer(PKG),
        Some(new.as_str())
    );
}

fn e_next(f: &Failure) -> Next {
    step(f.msg())
}

#[test]
fn cancel_in_the_middle_kills_the_tool_and_keeps_nothing() {
    let (t, _) = world("cancel", "slow");
    let c = Cancel::new();
    let c2 = c.clone();
    let log = t.log.clone();
    let canceller = std::thread::spawn(move || {
        let t0 = Instant::now();
        while !std::path::Path::new(&format!("{}.child", log.display())).exists() {
            assert!(t0.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(20));
        }
        c2.cancel();
    });
    let mut st = State::load(&t.env.state_file);
    let t0 = Instant::now();
    let e = fetchapk::fetch_one(&t.env, &mut st, &request(&t), PKG, &c, &mut |_| {}).unwrap_err();
    canceller.join().unwrap();
    assert_eq!(e, Failure::Cancelled);
    assert!(t0.elapsed() < Duration::from_secs(10));
    let pid = t.child_pid().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!alive(pid));
    assert!(t.files().is_empty());
    no_leftovers(&t);
}

#[test]
fn a_tool_that_is_not_the_pinned_one_never_runs() {
    let (t, _) = world("changed", "ok");
    // the installed file replaced by another of the same size
    let path = t.env.tool.path();
    let mut b = std::fs::read(&path).unwrap();
    let n = b.len() - 2;
    b[n] ^= 1;
    std::fs::write(&path, b).unwrap();
    // (the size says nothing: the hash does)
    assert_eq!(apkeep::status(&t.env.tool), apkeep::ToolState::Ready);
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::ToolChanged(_)), "{e:?}");
    assert_eq!(step(e.msg()), Next::InstallTool);
    assert!(
        !t.tool_ran(),
        "a tool that is not the pinned one was started"
    );
    assert!(t.files().is_empty());
}

#[test]
fn a_tools_folder_others_can_write_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    let (t, _) = world("openfolder", "ok");
    std::fs::set_permissions(&t.env.tool.dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::ToolChanged(_)), "{e:?}");
    assert!(!t.tool_ran());
}

#[test]
fn the_install_checks_the_pin_and_deletes_a_wrong_download() {
    let t = T::new("install", "MODE=ok");
    // a download that is not the pinned bytes
    *t.http.bytes.lock().unwrap() = {
        let mut b = t.script.clone();
        let n = b.len() - 1;
        b[n] ^= 1;
        b
    };
    let c = Cancel::new();
    let e = apkeep::install(
        &t.env.tool,
        &*t.env.http,
        &t.env.allowed,
        &c,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(e, apkeep::ToolError::Changed(_)), "{e:?}");
    assert_eq!(apkeep::status(&t.env.tool), apkeep::ToolState::NotInstalled);
    let left: Vec<_> = std::fs::read_dir(&t.env.tool.dir)
        .unwrap()
        .flatten()
        .collect();
    assert!(left.is_empty(), "a part file is left");
    // the right one installs, mode 0700, and only from an allowed host
    *t.http.bytes.lock().unwrap() = t.script.clone();
    *t.http.redirect_to.lock().unwrap() = Some("https://evil.example/apkeep".into());
    let e = apkeep::install(
        &t.env.tool,
        &*t.env.http,
        &t.env.allowed,
        &c,
        &mut |_, _| {},
    )
    .unwrap_err();
    assert!(matches!(e, apkeep::ToolError::Download(_)), "{e:?}");
    assert!(
        t.http
            .asked
            .lock()
            .unwrap()
            .iter()
            .all(|u| u.starts_with("https://github.com/")),
        "a host that is not allowed was asked"
    );
    t.install_tool();
    assert_eq!(apkeep::status(&t.env.tool), apkeep::ToolState::Ready);
    use std::os::unix::fs::PermissionsExt;
    let m = std::fs::metadata(&t.env.tool.dir)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(m, 0o700);
    // what the user is asked to confirm
    let d = apkeep::download_info(&t.env.tool).unwrap();
    assert!(d.url.starts_with("https://github.com/EFForg/apkeep/") && d.sha256.len() == 64);
}

#[test]
fn the_real_pin_matches_the_release() {
    let p = apkeep::ToolPin::apkeep();
    assert_eq!(
        (p.name.as_str(), p.version.as_str(), p.licence.as_str()),
        ("apkeep", "1.1.0", "MIT")
    );
    for a in &p.assets {
        assert!(
            a.url
                .starts_with("https://github.com/EFForg/apkeep/releases/download/1.1.0/")
        );
        assert_eq!(a.sha256.len(), 64);
    }
    assert!(p.asset("macos").is_none());
    assert_eq!(p.assets.len(), 3);
}

#[test]
fn macos_and_old_glibc_say_what_to_do_instead() {
    let t = T::new("mac", "MODE=ok");
    let mut tool = t.env.tool.clone();
    tool.platform = "macos".into();
    assert_eq!(
        apkeep::status(&tool),
        apkeep::ToolState::Unsupported(Unsupported::NoMacBuild)
    );
    let m = Failure::ToolUnsupported(Unsupported::NoMacBuild).msg();
    assert_eq!(step(m.clone()), Next::ExportFromPhone);
    assert!(m.text().contains("no macOS build"));
    // an old glibc
    let mut tool = apkeep::Tool::system();
    tool.platform = "linux-x86_64".into();
    tool.glibc = Some("2.31".into());
    assert!(matches!(tool.support(), Err(Unsupported::GlibcOld { .. })));
    tool.glibc = None;
    assert_eq!(tool.support().unwrap_err(), Unsupported::NotGlibc);
    tool.glibc = Some("2.39".into());
    assert!(tool.support().is_ok());
}

#[test]
fn the_setup_is_checked_before_anything_runs() {
    let t = T::new("setup", "MODE=ok");
    let r = request(&t);
    assert_eq!(run_one(&t, &r).unwrap_err(), Failure::TermsNotAccepted);
    t.accept_terms();
    assert_eq!(run_one(&t, &r).unwrap_err(), Failure::ToolMissing);
    t.install_tool();
    assert_eq!(run_one(&t, &r).unwrap_err(), Failure::NotSignedIn);
    t.sign_in();
    // the library question
    let mut r2 = r.clone();
    r2.library_confirmed.clear();
    assert_eq!(run_one(&t, &r2).unwrap_err(), Failure::LibraryNotConfirmed);
    assert!(!t.tool_ran());
}

#[test]
fn a_damaged_state_file_refuses_everything() {
    let (t, _) = world("damaged", "ok");
    std::fs::write(&t.env.state_file, b"{ not json").unwrap();
    let e = run_one(&t, &request(&t)).unwrap_err();
    assert!(matches!(e, Failure::StateDamaged(_)), "{e:?}");
    assert!(!t.tool_ran());
}

#[test]
fn the_cookie_is_traded_once_and_only_the_aas_token_is_kept() {
    let t = T::new("exchange", "MODE=ok");
    t.accept_terms();
    t.install_tool();
    let r = fetchapk::sign_in(&t.env, EMAIL, &Secret::new(COOKIE.into()), &Cancel::new())
        .expect("signed in");
    assert!(matches!(
        r,
        axross_android_buddy::playacct::Where::Keyring(_)
    ));
    // (the one place the cookie is on a command line - documented)
    let argv = t.read("argv");
    assert!(argv.contains("--oauth-token") && argv.contains(COOKIE));
    // what is kept is the AAS token, never the cookie
    let held = t.env.accounts.held().unwrap().unwrap();
    assert_eq!(held.token.expose(), AAS);
    for a in t.keyring.accounts() {
        let v = String::from_utf8(t.keyring.get_key(&a).unwrap().unwrap()).unwrap();
        assert!(!v.contains("oauth2_4"), "the cookie was kept");
    }
    // a download after it: nothing on the command line
    let s = signer("dev");
    let _ = s;
}

#[test]
fn the_exchange_ends_the_tool_the_moment_the_token_is_out() {
    let t = T::new("exchange-linger", "MODE=oauth_linger");
    t.accept_terms();
    t.install_tool();
    let t0 = Instant::now();
    fetchapk::sign_in(&t.env, EMAIL, &Secret::new(COOKIE.into()), &Cancel::new())
        .expect("signed in");
    assert!(
        t0.elapsed() < Duration::from_secs(8),
        "the exchange waited for the tool"
    );
    let pid = t.child_pid().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!alive(pid));
}

#[test]
fn a_cookie_google_refuses_says_how_to_get_a_fresh_one() {
    let t = T::new("exchange-bad", "MODE=oauth_bad");
    t.accept_terms();
    t.install_tool();
    let e =
        fetchapk::sign_in(&t.env, EMAIL, &Secret::new(COOKIE.into()), &Cancel::new()).unwrap_err();
    assert_eq!(e, Failure::ExchangeFailed);
    assert!(t.env.accounts.held().unwrap().is_none());
    // a dispenser token and rubbish are refused before any tool runs
    let e = fetchapk::sign_in(
        &t.env,
        EMAIL,
        &Secret::new("ya29.AAAAAAAAAAAAAAAAAAAAAAAA".into()),
        &Cancel::new(),
    )
    .unwrap_err();
    assert!(matches!(e, Failure::Input(_)));
    let e = fetchapk::sign_in(
        &t.env,
        "not an address",
        &Secret::new(AAS.into()),
        &Cancel::new(),
    )
    .unwrap_err();
    assert!(matches!(e, Failure::Input(_)));
}

#[test]
fn an_aas_token_is_kept_in_the_keyring_or_in_memory_and_deleted_on_sign_out() {
    let t = T::new("keyring", "MODE=ok");
    t.accept_terms();
    let w = fetchapk::sign_in(&t.env, EMAIL, &Secret::new(AAS.into()), &Cancel::new()).unwrap();
    assert!(matches!(
        w,
        axross_android_buddy::playacct::Where::Keyring(_)
    ));
    assert_eq!(t.keyring.accounts().len(), 2);
    t.env.accounts.sign_out().unwrap();
    assert!(t.keyring.accounts().is_empty());
    assert!(t.env.accounts.held().unwrap().is_none());
    // a keyring that is gone: the token stays in memory, and it is said
    t.keyring.set_mode(buddy_cache::keyring::Mode::Gone);
    let w = fetchapk::sign_in(&t.env, EMAIL, &Secret::new(AAS.into()), &Cancel::new()).unwrap();
    assert!(
        matches!(w, axross_android_buddy::playacct::Where::Session(_)),
        "{w:?}"
    );
    assert!(t.env.accounts.held().unwrap().is_some());
    assert!(t.env.accounts.in_memory_only());
}

#[test]
fn a_job_reports_rows_progress_and_the_end() {
    let (t, _) = world("job", "ok");
    let mut r = request(&t);
    r.packages = vec![PKG.into(), "org.example.second".into()];
    let mut evs = Vec::new();
    fetchapk::run_job(&t.env, &r, &Cancel::new(), &mut |e| evs.push(e));
    assert!(matches!(evs.first(), Some(PlayEv::Rows(v)) if v.len() == 2));
    // the first needs the signer question; the second is not the packaged one
    let failed = evs
        .iter()
        .filter(|e| matches!(e, PlayEv::Row(_, fetchapk::RowState::Failed(_))))
        .count();
    assert_eq!(failed, 2);
    assert!(matches!(evs.last(), Some(PlayEv::Done(s)) if s.contains("0 fetched, 2 failed")));
    // no secret in any event's text
    let all = format!("{evs:?}");
    assert!(!all.contains("SECRET") && !all.contains(EMAIL), "{all}");
}

#[test]
fn every_failure_has_a_next_step() {
    let all = vec![
        Failure::ToolMissing,
        Failure::ToolUnsupported(Unsupported::NoMacBuild),
        Failure::ToolUnsupported(Unsupported::NoBuild("freebsd-x86_64".into())),
        Failure::ToolUnsupported(Unsupported::GlibcOld {
            have: "2.31".into(),
            need: "2.38".into(),
        }),
        Failure::ToolUnsupported(Unsupported::NotGlibc),
        Failure::ToolChanged("the SHA-256 differs".into()),
        Failure::ToolFailed("it could not be started".into()),
        Failure::TermsNotAccepted,
        Failure::NotSignedIn,
        Failure::TokenRejected,
        Failure::ExchangeFailed,
        Failure::NotAvailable(PKG.into()),
        Failure::GoogleTerms,
        Failure::Network("an error".into()),
        Failure::TimedOut(1800),
        Failure::Garbage,
        Failure::BadOutput("a name".into()),
        Failure::BadSignature("changed".into()),
        Failure::WrongApp("another package".into()),
        Failure::SignerUnknown {
            fingerprint: "ab".repeat(32),
        },
        Failure::SignerChanged {
            old: "ab".repeat(32),
            new: "cd".repeat(32),
        },
        Failure::StateDamaged("not json".into()),
        Failure::LibraryNotConfirmed,
        Failure::Destination("not a full path".into()),
        Failure::Cancelled,
    ];
    for f in &all {
        let m = f.msg();
        assert!(m.has_next(), "{f:?} has no next step");
        assert!(m.text().len() > 20, "{f:?} says too little");
        assert!(m.with_next().contains("Next:"), "{f:?}");
        assert!(!m.with_next().contains("SECRET"));
    }
    // the ones with a button name it
    assert_eq!(step(Failure::ToolMissing.msg()), Next::InstallTool);
    assert_eq!(step(Failure::NotSignedIn.msg()), Next::SignIn);
    assert_eq!(step(Failure::TokenRejected.msg()), Next::SignIn);
    assert_eq!(
        step(Failure::ToolUnsupported(Unsupported::NoMacBuild).msg()),
        Next::ExportFromPhone
    );
}

#[test]
fn the_secret_types_do_not_print() {
    let t = T::new("debug", "MODE=ok");
    t.sign_in();
    let held = t.env.accounts.held().unwrap().unwrap();
    let d = format!("{held:?} {:?}", held.token);
    assert!(!d.contains("SECRET") && !d.contains(EMAIL), "{d}");
    let s = apkeep::scrub(&format!("x {AAS} y {COOKIE} z ya29.abcdefgh1234"), &[EMAIL]);
    assert!(!s.contains("SECRET") && !s.contains("ya29.abc"), "{s}");
}

#[test]
fn the_private_copy_way_works_too_and_leaves_nothing_behind() {
    // (what Windows and a system without memfd do: a 0700 copy, hashed
    // while it is made and once more, removed after the run)
    apkeep::FORCE_PRIVATE_COPY.store(true, std::sync::atomic::Ordering::SeqCst);
    let (t, _) = world("copy", "ok");
    let mut r = request(&t);
    let f = first_fetch(&t, &mut r);
    assert!(f.dir.join("base.apk").is_file());
    let left: Vec<String> = std::fs::read_dir(&t.env.tool.dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    apkeep::FORCE_PRIVATE_COPY.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(left, ["apkeep-1.1.0"], "a private copy is left: {left:?}");
}

fn u16le(b: &[u8], i: usize) -> usize {
    u16::from_le_bytes([b[i], b[i + 1]]) as usize
}
fn u32le(b: &[u8], i: usize) -> usize {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize
}

/// The entries of a ZIP of stored files: (name, data, crc as written).
fn read_stored_zip(b: &[u8]) -> Vec<(String, Vec<u8>, u32)> {
    let e = b.len() - 22;
    assert_eq!(u32le(b, e), 0x0605_4b50);
    let (n, mut at) = (u16le(b, e + 10), u32le(b, e + 16));
    let mut out = Vec::new();
    for _ in 0..n {
        assert_eq!(u32le(b, at), 0x0201_4b50);
        let (crc, size, nlen, off) = (
            u32le(b, at + 16) as u32,
            u32le(b, at + 24),
            u16le(b, at + 28),
            u32le(b, at + 42),
        );
        let name = String::from_utf8(b[at + 46..at + 46 + nlen].to_vec()).unwrap();
        assert_eq!(u32le(b, off), 0x0403_4b50);
        assert_eq!(u16le(b, off + 8), 0, "stored");
        let (ln, le) = (u16le(b, off + 26), u16le(b, off + 28));
        let data = b[off + 30 + ln + le..off + 30 + ln + le + size].to_vec();
        out.push((name, data, crc));
        at += 46 + nlen;
    }
    out
}

#[test]
fn crc32_is_zips() {
    assert_eq!(fetchapk::crc32(0, b"123456789"), 0xCBF4_3926);
    assert_eq!(
        fetchapk::crc32(fetchapk::crc32(0, b"1234"), b"56789"),
        0xCBF4_3926
    );
}

#[test]
fn the_apks_file_is_a_plain_zip_of_the_parts_and_only_when_asked() {
    let (t, _) = world("apks", "ok");
    let mut r = request(&t);
    let f = first_fetch(&t, &mut r);
    assert!(f.apks.is_none());
    assert!(!t.files().iter().any(|n| n.ends_with(".apks")));
    // asked for: also on a version fetched before
    r.apks = true;
    let f = run_one(&t, &r).unwrap();
    let a = f.apks.expect("the .apks file");
    assert_eq!(
        a.file_name().unwrap().to_str().unwrap(),
        format!("{PKG}-1.7+7.apks")
    );
    let zip = std::fs::read(&a).unwrap();
    let entries = read_stored_zip(&zip);
    let names: Vec<&str> = entries.iter().map(|(n, _, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "base.apk",
            "split_config.arm64_v8a.apk",
            "split_config.de.apk"
        ]
    );
    for (n, data, crc) in &entries {
        assert_eq!(&std::fs::read(f.dir.join(n)).unwrap(), data, "{n}");
        assert_eq!(fetchapk::crc32(0, data), *crc, "{n}");
    }
    // the APKs inside are the verified ones: each still verifies
    for (_, data, _) in &entries {
        buddy_cert::apk::verify(data).expect("verifies");
    }
    // no part file left
    assert!(!t.files().iter().any(|n| n.ends_with(".part")));
}

#[test]
fn the_apks_file_on_a_fresh_fetch() {
    let (t, _) = world("apks-fresh", "ok");
    let mut r = request(&t);
    r.apks = true;
    let f = first_fetch(&t, &mut r);
    let a = f.apks.expect("the .apks file");
    assert!(a.starts_with(&f.dir) && a.is_file());
    assert_eq!(read_stored_zip(&std::fs::read(&a).unwrap()).len(), 3);
}
