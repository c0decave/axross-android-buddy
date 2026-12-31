//! `fetch-apk` on the command line (src/fetchcli.rs) against the stand-in
//! for apkeep: every exit path (0 done, 1 failed, 2 usage), the token from
//! standard input only, the terms never accepted silently, the signer
//! questions as flags, and the real binary's own start (no detach, no
//! window).
#![cfg(unix)]

mod play_support;

use axross_android_buddy::fetchcli::{self, Term};
use axross_android_buddy::playacct::State;
use buddy_adb::Cancel;
use play_support::*;

struct Fake {
    tty: bool,
    input: Vec<String>,
    out: Vec<String>,
    err: Vec<String>,
    secret_reads: usize,
}

impl Fake {
    fn new(tty: bool, input: &[&str]) -> Fake {
        Fake {
            tty,
            input: input.iter().map(|s| s.to_string()).collect(),
            out: vec![],
            err: vec![],
            secret_reads: 0,
        }
    }
}

impl Term for Fake {
    fn is_tty(&self) -> bool {
        self.tty
    }
    fn read_line(&mut self, secret: bool) -> Option<String> {
        if secret {
            self.secret_reads += 1;
        }
        (!self.input.is_empty()).then(|| self.input.remove(0))
    }
    fn out(&mut self, s: &str) {
        self.out.push(s.into());
    }
    fn err(&mut self, s: &str) {
        self.err.push(s.into());
    }
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

fn go(t: &T, a: &[&str], term: &mut Fake) -> i32 {
    fetchcli::run(&args(a), term, &t.env, &Cancel::new())
}

fn world(name: &str, mode: &str) -> T {
    let s = signer("dev");
    let dir =
        buddy_fake::scratch::shared(format!("buddy-play-cli-apks-{name}-{}", std::process::id()));
    let a = write_apks(&dir, PKG, 7, &s, &["config.de"]);
    T::new(
        name,
        &format!(
            "MODE={mode}\nBASE='{}'\nSPLITS='config.de={}'",
            a.base.display(),
            a.splits[0].1.display()
        ),
    )
}

fn errs(f: &Fake) -> String {
    f.err.join("\n")
}

#[test]
fn usage_errors_are_exit_2() {
    let t = world("cli-usage", "ok");
    for a in [
        &[][..],
        &["--bogus"],
        &["--out"],
        &["--abi", "mips"],
        &["--locale", "english"],
        &["--trust-signer", "abc", PKG],
        &["not a package"],
        &[PKG, "org.example.second"],
        &["--install-tool", PKG],
        &["--sign-in"],
        &["--email", EMAIL],
        &["--out", "/tmp"],
        &["--forget-pin", "nonsense"],
    ] {
        let mut f = Fake::new(false, &[]);
        assert_eq!(go(&t, a, &mut f), 2, "{a:?}: {}", errs(&f));
        assert!(errs(&f).contains("usage:"), "{a:?}");
    }
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &["--help"], &mut f), 0);
    assert!(f.out.join("\n").contains("usage:"));
    assert!(!t.tool_ran());
}

#[test]
fn the_terms_are_never_accepted_silently() {
    let t = world("cli-terms", "ok");
    // without them, a fetch says how
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &[PKG], &mut f), 1);
    assert!(errs(&f).contains("--accept-terms"), "{}", errs(&f));
    // not on a pipe, even with the right words on it
    let mut f = Fake::new(false, &["I understand"]);
    assert_eq!(go(&t, &["--accept-terms"], &mut f), 1);
    assert!(!State::load(&t.env.state_file).terms_accepted("1.1.0"));
    // on a terminal: the text is printed, and only the words accept
    let mut f = Fake::new(true, &["yes"]);
    assert_eq!(go(&t, &["--accept-terms"], &mut f), 1);
    assert!(f.out.join("\n").contains("separate account"));
    assert!(!State::load(&t.env.state_file).terms_accepted("1.1.0"));
    let mut f = Fake::new(true, &["I understand"]);
    assert_eq!(go(&t, &["--accept-terms"], &mut f), 0);
    assert!(State::load(&t.env.state_file).terms_accepted("1.1.0"));
}

#[test]
fn install_tool_asks_first() {
    let t = world("cli-install", "ok");
    t.accept_terms();
    let mut f = Fake::new(false, &["n"]);
    assert_eq!(go(&t, &["--install-tool"], &mut f), 1);
    assert!(errs(&f).contains("SHA-256") && errs(&f).contains("not confirmed"));
    assert!(!t.env.tool.path().exists());
    let mut f = Fake::new(false, &["y"]);
    assert_eq!(go(&t, &["--install-tool"], &mut f), 0, "{}", errs(&f));
    assert!(t.env.tool.path().exists());
    // again: already there
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &["--install-tool"], &mut f), 0);
}

#[test]
fn sign_in_reads_the_token_from_input_and_keeps_only_the_aas_token() {
    let t = world("cli-signin", "ok");
    t.accept_terms();
    t.install_tool();
    let mut f = Fake::new(false, &[AAS]);
    assert_eq!(
        go(&t, &["--sign-in", "--email", EMAIL], &mut f),
        0,
        "{}",
        errs(&f)
    );
    assert_eq!(f.secret_reads, 1);
    assert!(!errs(&f).contains("SECRET") && !f.out.join("").contains("SECRET"));
    assert_eq!(t.env.accounts.held().unwrap().unwrap().token.expose(), AAS);
    // a cookie is traded; the token is never an argument
    t.env.accounts.sign_out().unwrap();
    let mut f = Fake::new(false, &[COOKIE]);
    assert_eq!(
        go(&t, &["--sign-in", "--email", EMAIL], &mut f),
        0,
        "{}",
        errs(&f)
    );
    assert_eq!(t.env.accounts.held().unwrap().unwrap().token.expose(), AAS);
    // nothing on input, a refused cookie, a bad token
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &["--sign-in", "--email", EMAIL], &mut f), 1);
    let mut f = Fake::new(false, &["hunter2"]);
    assert_eq!(go(&t, &["--sign-in", "--email", EMAIL], &mut f), 1);
    assert!(!errs(&f).contains("hunter2"));
}

#[test]
fn a_fetch_prints_the_folder_and_the_signer_questions_are_flags() {
    let t = world("cli-fetch", "ok");
    t.ready();
    let out = t.dest.display().to_string();
    // the library question is a flag, never silent (an app this account never
    // got is asked; once fetched it is in the library and is not asked again)
    let mut f = Fake::new(false, &[]);
    assert_eq!(
        go(
            &t,
            &[PKG, "--out", &out, "--trust-signer", &"ab".repeat(32)],
            &mut f
        ),
        1
    );
    assert!(errs(&f).contains("--add-to-library"));
    assert!(!t.tool_ran());
    // the first fetch of an app: refused until the fingerprint is trusted
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &[PKG, "--out", &out, "--add-to-library"], &mut f), 1);
    let fp = errs(&f)
        .split("--trust-signer ")
        .nth(1)
        .expect("the fingerprint is named")
        .trim()
        .to_owned();
    assert_eq!(fp.len(), 64, "{}", errs(&f));
    // done: one line, the folder
    let mut f = Fake::new(false, &[]);
    assert_eq!(
        go(
            &t,
            &[
                PKG,
                "--out",
                &out,
                "--add-to-library",
                "--trust-signer",
                &fp,
                "--apks",
                "--abi",
                "x86_64",
                "--locale",
                "de_DE"
            ],
            &mut f
        ),
        0,
        "{}",
        errs(&f)
    );
    assert_eq!(f.out.len(), 1);
    let dir = std::path::PathBuf::from(&f.out[0]);
    assert!(dir.join("base.apk").is_file() && dir.join(format!("{PKG}-1.7+7.apks")).is_file());
    assert!(
        t.read("argv")
            .contains("device=google_kiwi_x86_64,locale=de_DE")
    );
    // a pinned app needs no flag again
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &[PKG, "--out", &out], &mut f), 0, "{}", errs(&f));
    // forgotten: asked again
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &["--forget-pin", PKG], &mut f), 0);
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &[PKG, "--out", &out], &mut f), 1);
    assert!(errs(&f).contains("--trust-signer"));
}

#[test]
fn a_changed_signer_needs_its_own_flag() {
    let t = world("cli-change", "ok");
    t.ready();
    let out = t.dest.display().to_string();
    let mut f = Fake::new(false, &[]);
    go(&t, &[PKG, "--out", &out, "--add-to-library"], &mut f);
    let fp = errs(&f)
        .split("--trust-signer ")
        .nth(1)
        .unwrap()
        .trim()
        .to_owned();
    let mut f = Fake::new(false, &[]);
    assert_eq!(
        go(
            &t,
            &[
                PKG,
                "--out",
                &out,
                "--add-to-library",
                "--trust-signer",
                &fp
            ],
            &mut f
        ),
        0
    );
    // the next version, another key (a second stand-in sharing the state)
    let other = signer("other");
    let dir = buddy_fake::scratch::shared(format!(
        "buddy-play-cli-apks-change2-{}",
        std::process::id()
    ));
    let a = write_apks(&dir, PKG, 8, &other, &[]);
    let mut t2 = T::new(
        "cli-change-b",
        &format!("MODE=ok\nBASE='{}'\nSPLITS=''", a.base.display()),
    );
    t2.env.state_file = t.env.state_file.clone();
    t2.env.accounts = t.env.accounts.clone();
    t2.install_tool();
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t2, &[PKG, "--out", &out], &mut f), 1);
    assert!(errs(&f).contains("--accept-signer-change"), "{}", errs(&f));
    let mut f = Fake::new(false, &[]);
    assert_eq!(
        go(&t2, &[PKG, "--out", &out, "--accept-signer-change"], &mut f),
        0,
        "{}",
        errs(&f)
    );
    assert!(f.out[0].ends_with("+8"));
    // the flag does not accept a first use
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t2, &["--forget-pin", PKG], &mut f), 0);
    let mut f = Fake::new(false, &[]);
    assert_eq!(
        go(&t2, &[PKG, "--out", &out, "--accept-signer-change"], &mut f),
        1
    );
}

#[test]
fn each_failure_is_exit_1_with_its_next_step_on_stderr() {
    for (mode, word) in [
        ("paid", "not owned"),
        ("login_fail", "--sign-in"),
        ("network", "Next"),
        ("junk", "Next"),
    ] {
        let t = world(&format!("cli-{mode}"), mode);
        t.ready();
        let mut f = Fake::new(false, &[]);
        let out = t.dest.display().to_string();
        assert_eq!(
            go(&t, &[PKG, "--out", &out, "--add-to-library"], &mut f),
            1,
            "{mode}"
        );
        assert!(f.out.is_empty(), "nothing on standard output on a failure");
        assert!(errs(&f).contains(word), "{mode}: {}", errs(&f));
        assert!(t.files().is_empty());
    }
    // not set up: each says which command
    let t = world("cli-setup", "ok");
    t.accept_terms();
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &[PKG], &mut f), 1);
    assert!(errs(&f).contains("--install-tool"));
    t.install_tool();
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &[PKG], &mut f), 1);
    assert!(errs(&f).contains("--sign-in"));
}

#[test]
fn the_real_binary_stays_in_the_terminal_and_exits_by_the_codes() {
    let exe = env!("CARGO_BIN_EXE_axross-android-buddy");
    let dir = tmpdir("cli-bin");
    let run = |a: &[&str]| {
        std::process::Command::new(exe)
            .args(a)
            .env("BUDDY_CONFIG_DIR", &dir)
            .env("BUDDY_DATA_DIR", &dir)
            .output()
            .unwrap()
    };
    let o = run(&["fetch-apk", "--bogus"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("usage:"));
    let o = run(&["fetch-apk", "--help"]);
    assert_eq!(o.status.code(), Some(0));
    // not set up: 1, said on stderr, and it did not detach (the code came back)
    let o = run(&["fetch-apk", "org.example.app"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("--accept-terms"));
    assert!(o.stdout.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_sign_in_kept_only_in_memory_is_not_a_success_of_a_command_that_ends() {
    let t = world("cli-memory", "ok");
    t.accept_terms();
    t.install_tool();
    t.keyring.set_mode(buddy_cache::keyring::Mode::Gone);
    let mut f = Fake::new(false, &[AAS]);
    assert_eq!(go(&t, &["--sign-in", "--email", EMAIL], &mut f), 1);
    assert!(
        errs(&f).contains("not kept") && errs(&f).contains("Next:"),
        "{}",
        errs(&f)
    );
}

#[test]
fn a_damaged_state_file_names_the_reset_and_the_reset_keeps_a_copy() {
    let t = world("cli-damaged", "ok");
    std::fs::write(&t.env.state_file, b"{ not json").unwrap();
    let out = t.dest.display().to_string();
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &[PKG, "--out", &out, "--add-to-library"], &mut f), 1);
    assert!(errs(&f).contains("--reset-state"), "{}", errs(&f));
    // (asking twice changes nothing: the file is still the damaged one)
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &[PKG, "--out", &out, "--add-to-library"], &mut f), 1);
    assert!(errs(&f).contains("--reset-state"));
    // (review 2, L-D: not without a question; no terminal and no --yes: refused)
    let mut f = Fake::new(false, &[]);
    assert_eq!(go(&t, &["--reset-state"], &mut f), 1);
    assert!(
        errs(&f).contains("--yes") && errs(&f).contains("every pinned signer"),
        "{}",
        errs(&f)
    );
    assert!(t.env.state_file.exists(), "nothing was moved");
    // a terminal that says no, or nothing
    for answer in [&["n"][..], &[][..], &["yes please no"][..]] {
        let mut f = Fake::new(true, answer);
        assert_eq!(go(&t, &["--reset-state"], &mut f), 1, "{answer:?}");
        assert!(t.env.state_file.exists(), "{answer:?}");
    }
    let mut f = Fake::new(true, &["y"]);
    assert_eq!(go(&t, &["--reset-state"], &mut f), 0, "{}", errs(&f));
    assert!(!t.env.state_file.exists());
    // --yes without a terminal (a script): done
    std::fs::write(&t.env.state_file, b"{ not json").unwrap();
    let mut f = Fake::new(false, &[]);
    assert_eq!(
        go(&t, &["--reset-state", "--yes"], &mut f),
        0,
        "{}",
        errs(&f)
    );
    assert!(!t.env.state_file.exists());
    assert_eq!(
        std::fs::read(t.root.join("fetch-play.json.damaged-1")).unwrap(),
        b"{ not json"
    );
}
