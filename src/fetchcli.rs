//! `axross-android-buddy fetch-apk ...`: Fetch APK on the command line (the
//! same checks as the page, src/fetchapk.rs; docs/FETCH_APK_PLAY.md).
//!
//! ```text
//! fetch-apk PKG [--out DIR] [--abi ABI] [--locale L] [--apks] [--add-to-library]
//!               [--accept-signer-change] [--trust-signer FP]
//! fetch-apk --install-tool | --sign-in --email ADDR | --forget-pin PKG | --accept-terms
//!           | --reset-state
//! ```
//!
//! Exit codes, as in axross: 0 done, 1 a check or the network failed (one
//! sentence on standard error, with the next step), 2 usage. The result's
//! folder is the one line on standard output. Nothing secret is an
//! argument: the token is read from standard input, and the terms are
//! accepted only by typing it on a terminal - never silently.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use buddy_adb::Cancel;

use crate::apkeep::{self, ToolState};
use crate::fetchapk::{self, Abi, Failure, PlayEnv, PlayEv, Request};
use crate::playacct::{self, State, Where};
use crate::secret::Secret;

pub const USAGE: &str = "usage:
  axross-android-buddy fetch-apk PKG [--out DIR] [--abi arm64-v8a|x86_64] [--locale en_US]
                                 [--apks] [--add-to-library]
                                 [--accept-signer-change] [--trust-signer SHA256]
  axross-android-buddy fetch-apk --accept-terms      (on a terminal: prints the terms, asks)
  axross-android-buddy fetch-apk --install-tool      (shows the download, asks)
  axross-android-buddy fetch-apk --sign-in --email ADDRESS   (the token is read from standard input)
  axross-android-buddy fetch-apk --forget-pin PKG
  axross-android-buddy fetch-apk --reset-state [--yes]   (only for a damaged signer file: it is kept as a copy, every pin is forgotten; asks on a terminal, needs --yes without one)
PKG is a package name or a Play link. Exit: 0 done, 1 failed, 2 usage.";

/// The terminal the command talks to (a test brings its own).
pub trait Term {
    fn is_tty(&self) -> bool;
    /// One line of input (without its newline); `secret`: not echoed.
    fn read_line(&mut self, secret: bool) -> Option<String>;
    fn out(&mut self, s: &str);
    fn err(&mut self, s: &str);
}

/// Standard input, output and error.
pub struct Std;

#[cfg(unix)]
fn set_echo(on: bool) -> Option<libc::termios> {
    // SAFETY: termios calls on standard input with a zeroed struct they fill
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut t) != 0 {
            return None;
        }
        let old = t;
        if on {
            t.c_lflag |= libc::ECHO;
        } else {
            t.c_lflag &= !libc::ECHO;
        }
        libc::tcsetattr(0, libc::TCSANOW, &t);
        Some(old)
    }
}

impl Term for Std {
    fn is_tty(&self) -> bool {
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
    }
    // gui-worker: the command line has no GUI thread; it waits for the terminal
    fn read_line(&mut self, secret: bool) -> Option<String> {
        #[cfg(unix)]
        let saved = if secret && std::io::stdin().is_terminal() {
            set_echo(false)
        } else {
            None
        };
        let mut s = String::new();
        #[cfg(unix)]
        PROMPTING.store(true, std::sync::atomic::Ordering::SeqCst);
        let n = std::io::stdin().lock().read_line(&mut s).ok();
        #[cfg(unix)]
        PROMPTING.store(false, std::sync::atomic::Ordering::SeqCst);
        #[cfg(unix)]
        if let Some(old) = saved {
            // SAFETY: puts back the settings read above
            unsafe {
                libc::tcsetattr(0, libc::TCSANOW, &old);
            }
            eprintln!();
        }
        #[cfg(not(unix))]
        let _ = secret;
        n.filter(|n| *n > 0)?;
        Some(s.trim_end_matches(['\r', '\n']).to_owned())
    }
    fn out(&mut self, s: &str) {
        println!("{s}");
    }
    fn err(&mut self, s: &str) {
        eprintln!("{s}");
    }
}

#[cfg(unix)]
static INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Signals received so far.
#[cfg(unix)]
static SIGNALS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// The command waits for the person at the terminal right now.
#[cfg(unix)]
static PROMPTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What a signal does: ends the command the plain way (the system's own
/// action) when it waits at a prompt - there is nothing to clean up, and a
/// read that restarts after a signal would make `kill` do nothing - or when
/// it is the second one (the first is still cleaning up and the person
/// wants out); the first one during the work asks for a clean stop.
#[cfg(unix)]
fn signal_ends_now(earlier: usize, prompting: bool) -> bool {
    earlier > 0 || prompting
}

#[cfg(unix)]
extern "C" fn on_int(sig: libc::c_int) {
    use std::sync::atomic::Ordering::SeqCst;
    let earlier = SIGNALS.fetch_add(1, SeqCst);
    if signal_ends_now(earlier, PROMPTING.load(SeqCst)) {
        // (async-signal-safe: back to the default action, and again)
        // SAFETY: signal and raise are async-signal-safe
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            libc::raise(sig);
        }
        return;
    }
    INTERRUPTED.store(true, SeqCst);
}

/// Ctrl-C, closing the terminal (SIGHUP) and `kill` (SIGTERM) all stop the
/// download the same way: the tool's process group is killed and its
/// staging folder removed before this command ends. At a prompt, and for a
/// second signal, they end the command at once.
// gui-worker: the command line has no GUI thread; this one only polls a flag
#[cfg(unix)]
fn watch_signals(cancel: &Cancel) {
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only touches atomics and async-signal-safe calls
        unsafe {
            libc::signal(sig, on_int as *const () as libc::sighandler_t);
        }
    }
    let c = cancel.clone();
    std::thread::spawn(move || {
        loop {
            if INTERRUPTED.load(std::sync::atomic::Ordering::SeqCst) {
                c.cancel();
                fetchapk::abort_all();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
}

/// The real command: the user's folders, this terminal, Ctrl-C = Cancel.
pub fn main(args: &[String]) -> i32 {
    let env = PlayEnv::system(crate::settings::path().with_file_name("fetch-play.json"));
    main_with(args, &env)
}

/// [`main`] with the given environment (a test brings its own).
pub fn main_with(args: &[String], env: &PlayEnv) -> i32 {
    let cancel = Cancel::new();
    #[cfg(unix)]
    watch_signals(&cancel);
    run(args, &mut Std, env, &cancel)
}

#[derive(Debug, Default)]
struct Opts {
    pkg: Option<String>,
    out: Option<PathBuf>,
    abi: Option<Abi>,
    locale: Option<String>,
    apks: bool,
    library: bool,
    accept_change: bool,
    trust: Option<String>,
    install_tool: bool,
    sign_in: bool,
    email: Option<String>,
    forget: Option<String>,
    accept_terms: bool,
    reset_state: bool,
    yes: bool,
    help: bool,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut i = 0;
    let value = |i: &mut usize, name: &str| -> Result<String, String> {
        *i += 1;
        args.get(*i)
            .cloned()
            .ok_or_else(|| format!("{name} needs a value"))
    };
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-h" | "--help" => o.help = true,
            "--out" => o.out = Some(PathBuf::from(value(&mut i, a)?)),
            "--abi" => {
                o.abi = Some(match value(&mut i, a)?.as_str() {
                    "arm64-v8a" | "arm64" => Abi::Arm64,
                    "x86_64" => Abi::X86_64,
                    other => return Err(format!("--abi: {other:?} is not arm64-v8a or x86_64")),
                })
            }
            "--locale" => {
                let l = value(&mut i, a)?;
                if !fetchapk::valid_locale(&l) {
                    return Err("--locale looks like en_US".into());
                }
                o.locale = Some(l);
            }
            "--apks" => o.apks = true,
            "--add-to-library" => o.library = true,
            "--accept-signer-change" => o.accept_change = true,
            "--trust-signer" => {
                let f = value(&mut i, a)?.to_lowercase().replace(':', "");
                if f.len() != 64 || !f.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return Err(
                        "--trust-signer takes the 64 hex digits of the certificate's SHA-256"
                            .into(),
                    );
                }
                o.trust = Some(f);
            }
            "--install-tool" => o.install_tool = true,
            "--sign-in" => o.sign_in = true,
            "--email" => o.email = Some(value(&mut i, a)?),
            "--forget-pin" => {
                o.forget = Some(
                    playacct::parse_target(&value(&mut i, a)?)
                        .map_err(|e| format!("--forget-pin: {e}"))?,
                )
            }
            "--accept-terms" => o.accept_terms = true,
            "--reset-state" => o.reset_state = true,
            "--yes" | "-y" => o.yes = true,
            _ if a.starts_with('-') => return Err(format!("{a}: not an option")),
            _ => {
                if o.pkg.is_some() {
                    return Err("one package at a time".into());
                }
                o.pkg = Some(playacct::parse_target(a)?);
            }
        }
        i += 1;
    }
    let modes = [
        o.install_tool,
        o.sign_in,
        o.forget.is_some(),
        o.reset_state,
        o.pkg.is_some(),
    ]
    .iter()
    .filter(|m| **m)
    .count();
    if o.help {
        return Ok(o);
    }
    if modes > 1 {
        return Err("one action at a time".into());
    }
    if modes == 0 && !o.accept_terms {
        return Err("no package and no action".into());
    }
    if o.sign_in && o.email.is_none() {
        return Err(
            "--sign-in needs --email ADDRESS (the token is read from standard input)".into(),
        );
    }
    if o.yes && !o.reset_state {
        return Err("--yes goes with --reset-state".into());
    }
    if o.email.is_some() && !o.sign_in {
        return Err("--email goes with --sign-in".into());
    }
    if o.pkg.is_none()
        && (o.out.is_some()
            || o.abi.is_some()
            || o.locale.is_some()
            || o.apks
            || o.library
            || o.accept_change
            || o.trust.is_some())
    {
        return Err("that option goes with a package".into());
    }
    Ok(o)
}

fn fail(t: &mut dyn Term, text: &str) -> i32 {
    t.err(&format!("fetch-apk: {text}"));
    1
}

/// The failure's sentence, with the command-line way of its next step.
fn cli_text(f: &Failure, pkg: &str) -> String {
    match f {
        Failure::ToolMissing | Failure::ToolChanged(_) | Failure::ToolFailed(_) => {
            format!(
                "{} Run: axross-android-buddy fetch-apk --install-tool",
                f.msg().text()
            )
        }
        Failure::NotSignedIn | Failure::TokenRejected => format!(
            "{} Run: axross-android-buddy fetch-apk --sign-in --email ADDRESS (token on standard input)",
            f.msg().text()
        ),
        Failure::StateDamaged(_) => format!(
            "{} Run: axross-android-buddy fetch-apk --reset-state (the damaged file is kept as a copy next to it; every app asks for its signer again)",
            f.msg().text()
        ),
        Failure::TermsNotAccepted => format!(
            "{} Run in a terminal: axross-android-buddy fetch-apk --accept-terms",
            f.msg().text()
        ),
        Failure::LibraryNotConfirmed => format!(
            "{} Add --add-to-library to say you know that.",
            f.msg().text()
        ),
        Failure::SignerUnknown { fingerprint } => format!(
            "{} Compare it with a fingerprint you trust, then run again with --trust-signer {fingerprint}",
            f.msg().text()
        ),
        Failure::SignerChanged { new, .. } => format!(
            "{} To accept it anyway run again with --accept-signer-change (or --trust-signer {new}); to forget the old one: --forget-pin {pkg}",
            f.msg().text()
        ),
        other => other.text(),
    }
}

/// Runs the command; the exit code.
pub fn run(args: &[String], term: &mut dyn Term, env: &PlayEnv, cancel: &Cancel) -> i32 {
    let o = match parse(args) {
        Ok(o) => o,
        Err(e) => {
            term.err(&format!("fetch-apk: {e}\n{USAGE}"));
            return 2;
        }
    };
    if o.help {
        term.out(USAGE);
        return 0;
    }
    if o.reset_state {
        // (every pinned signer is lost: asked, never silently)
        const LOST: &str = "Resetting forgets every pinned signer of every app (the damaged file is kept as a copy beside it); each app asks for its signer again";
        if !o.yes {
            if !term.is_tty() {
                return fail(
                    term,
                    &format!("{LOST}. Run again with --yes to do it without a question."),
                );
            }
            term.err(&format!("{LOST}. Reset it? [y/N]: "));
            let yes = term
                .read_line(false)
                .is_some_and(|l| matches!(l.trim().to_lowercase().as_str(), "y" | "yes"));
            if !yes {
                return fail(term, "not confirmed: nothing was reset");
            }
        }
        return match State::reset_damaged(&env.state_file) {
            Ok(to) => {
                term.err(&format!(
                    "The damaged file was moved to {}; every signer is forgotten, so each app asks for its signer again.",
                    to.display()
                ));
                0
            }
            Err(e) => fail(term, &e.to_string()),
        };
    }
    // the terms: only typed, on a terminal
    if o.accept_terms {
        if let Some(f) = fetchapk::unsupported(env) {
            return fail(term, &f.text());
        }
        if !term.is_tty() {
            return fail(
                term,
                "the terms are accepted only by typing it on a terminal (or on the Fetch APK page), never silently",
            );
        }
        term.out(playacct::TERMS);
        term.err("Type \"I understand\" to accept, and use a separate account: ");
        let said = term.read_line(false).unwrap_or_default();
        if !said.trim().eq_ignore_ascii_case("I understand") {
            return fail(term, "the terms were not accepted");
        }
        let mut st = State::load(&env.state_file);
        if let Some(d) = &st.damaged {
            return fail(term, &cli_text(&Failure::StateDamaged(d.clone()), ""));
        }
        if let Err(e) = st.accept_terms(&env.tool.pin.version) {
            return fail(term, &format!("the answer could not be saved: {e}"));
        }
        term.err("The terms are accepted for this version of apkeep.");
        if o.pkg.is_none() && !o.install_tool && !o.sign_in && o.forget.is_none() {
            return 0;
        }
    }
    let state = State::load(&env.state_file);
    if let Some(pkg) = &o.forget {
        let mut st = state;
        return match st.forget_signer(pkg) {
            Ok(true) => {
                term.err(&format!(
                    "The pinned signer of {pkg} is forgotten: the next fetch asks again."
                ));
                0
            }
            Ok(false) => {
                term.err(&format!("No signer is pinned for {pkg}."));
                0
            }
            Err(e) => fail(term, &e.to_string()),
        };
    }
    if let Some(d) = &state.damaged {
        return fail(term, &cli_text(&Failure::StateDamaged(d.clone()), ""));
    }
    if !state.terms_accepted(&env.tool.pin.version) {
        return fail(term, &cli_text(&Failure::TermsNotAccepted, ""));
    }
    if o.install_tool {
        return install_tool(term, env, cancel);
    }
    if o.sign_in {
        return sign_in(term, env, cancel, o.email.as_deref().unwrap_or(""));
    }
    let pkg = o.pkg.clone().unwrap_or_default();
    let dest = match &o.out {
        Some(p) if p.is_absolute() => p.clone(),
        Some(p) => std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.clone()),
        None => std::env::current_dir().unwrap_or_default(),
    };
    let mut req = Request::new(vec![pkg.clone()], dest);
    if let Some(a) = o.abi {
        req.profile.abi = a;
    }
    if let Some(l) = &o.locale {
        req.profile.locale = l.clone();
    }
    req.apks = o.apks;
    if o.library {
        req.confirm_library_for_all();
    }
    if let Some(fp) = &o.trust {
        req.accept_signers.insert(pkg.clone(), fp.clone());
    }
    let mut st = state;
    let mut log = |e: PlayEv| {
        if let PlayEv::Log(l) = e {
            term_log(&l);
        }
    };
    let mut r = fetchapk::fetch_one(env, &mut st, &req, &pkg, cancel, &mut log);
    if let Err(Failure::SignerChanged { new, .. }) = &r
        && o.accept_change
    {
        req.accept_signers.insert(pkg.clone(), new.clone());
        r = fetchapk::fetch_one(env, &mut st, &req, &pkg, cancel, &mut log);
    }
    match r {
        Ok(f) => {
            if !f.note.is_empty() {
                term.err(&f.note);
            }
            if let Some(a) = &f.apks {
                term.err(&format!("also {}", a.display()));
            }
            term.out(&f.dir.display().to_string());
            0
        }
        Err(e) => fail(term, &cli_text(&e, &pkg)),
    }
}

fn term_log(l: &str) {
    eprintln!("{l}");
}

fn install_tool(term: &mut dyn Term, env: &PlayEnv, cancel: &Cancel) -> i32 {
    match apkeep::status(&env.tool) {
        ToolState::Ready => {
            term.err("apkeep is installed already.");
            return 0;
        }
        ToolState::Unsupported(u) => return fail(term, &Failure::ToolUnsupported(u).text()),
        ToolState::NotInstalled => {}
    }
    let d = match apkeep::download_info(&env.tool) {
        Ok(d) => d,
        Err(e) => return fail(term, &Failure::from(e).text()),
    };
    term.err(&format!(
        "Download {} {} ({}), {:.1} MB\n  from {}\n  SHA-256 {} (pinned in this program)",
        d.name,
        d.version,
        d.licence,
        d.size as f64 / 1e6,
        d.url,
        d.sha256
    ));
    term.err("Download and install it? [y/N]: ");
    let yes = term
        .read_line(false)
        .is_some_and(|l| matches!(l.trim().to_lowercase().as_str(), "y" | "yes"));
    if !yes {
        return fail(term, "not confirmed: nothing was downloaded");
    }
    match apkeep::install(&env.tool, &*env.http, &env.allowed, cancel, &mut |_, _| {}) {
        Ok(p) => {
            term.err(&format!(
                "Installed {} (checked against its pinned SHA-256).",
                p.display()
            ));
            0
        }
        Err(e) => fail(term, &Failure::from(e).text()),
    }
}

fn sign_in(term: &mut dyn Term, env: &PlayEnv, cancel: &Cancel, email: &str) -> i32 {
    if term.is_tty() {
        term.err("oauth_token cookie (oauth2_4/...) or AAS token (aas_et/...), not shown: ");
    }
    let Some(line) = term.read_line(true) else {
        return fail(term, "no token on standard input");
    };
    let token = Secret::new(line.trim().to_owned());
    match fetchapk::sign_in(env, email, &token, cancel) {
        Ok(Where::Keyring(k)) => {
            term.err(&format!(
                "Signed in. The token is kept in the system keyring ({k})."
            ));
            0
        }
        Ok(Where::Session(why)) => {
            // (this command ends now: nothing was kept, so it did not work)
            fail(
                term,
                &format!(
                    "the token was not kept: there is no usable keyring ({why}), and this command ends right now. Next: start or unlock a Secret Service keyring, then run --sign-in again"
                ),
            )
        }
        Err(e) => fail(term, &cli_text(&e, "")),
    }
}

#[allow(dead_code)]
fn flush() {
    let _ = std::io::stderr().flush();
}

#[cfg(all(test, unix))]
mod signal_tests {
    use super::*;

    #[test]
    fn a_second_signal_and_a_prompt_end_the_command_at_once() {
        assert!(!signal_ends_now(0, false), "the first one stops cleanly");
        assert!(signal_ends_now(1, false), "the second one ends it");
        assert!(
            signal_ends_now(0, true),
            "at a prompt there is nothing to clean"
        );
    }
}
