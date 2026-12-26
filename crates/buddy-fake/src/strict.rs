//! The strict side of the fake phone: the commands "Fetch APK" sends,
//! parsed the way Android parses them.
//!
//! The fake used to be written by the same author as the code that talks
//! to it, and it accepted whatever that code sent - including an `am start`
//! option that does not exist (`--activity-new-task`), which a real phone
//! refuses. Here every command of the flow has its grammar, copied from the
//! AOSP sources (the file is named at each rule; Android 10 to 15), and a
//! command that does not fit is refused with the text and the exit code a
//! real phone gives:
//!
//! - `am` (ActivityManagerShellCommand + `Intent.parseCommandArgs`): an
//!   unknown option or a missing argument is an `IllegalArgumentException`,
//!   which `ShellCommand.exec` prints as "Exception occurred while
//!   executing 'start':" and a stack trace on stderr, exit status 255;
//!   `Error: Activity not started, ...` is stderr with exit 1.
//! - `pm` / `cmd package` (PackageManagerShellCommand): `pm path` looks at
//!   ONE option only; `pm list packages` prints "Error: Unknown option" to
//!   STDOUT, exit 255.
//! - `input` (Input.java, BaseCommand.run): a bad argument prints the usage
//!   and `Error: ...` to stderr and ends with status 0; only an exception
//!   (a SecurityException) ends with status 1.
//! - `uiautomator dump` (DumpCommand.java): errors are `ERROR: ...` on
//!   stderr and the status is 0; the success line has the tool's own
//!   spelling, "UI hierchary dumped to: FILE".
//!
//! A command with no grammar here is passed on and listed in
//! `FakePlay::unvalidated`, so a test can see that the flow sent nothing
//! that was not checked.

/// A refusal, as the phone gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub out: String,
    pub err: String,
    pub status: i32,
}

/// The answer of the grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// A command of the known grammar, well formed.
    Ok,
    /// Refused as Android refuses it.
    Refused(Refusal),
    /// No grammar here: not validated.
    Unknown,
}

fn exception(cmd: &str, class: &str, msg: &str, at: &str) -> Verdict {
    Verdict::Refused(Refusal {
        out: String::new(),
        err: format!(
            "Exception occurred while executing '{cmd}':\n{class}: {msg}\n\tat {at}\n\tat com.android.modules.utils.BasicShellCommandHandler.exec(BasicShellCommandHandler.java:97)\n\tat android.os.ShellCommand.exec(ShellCommand.java:38)\n"
        ),
        status: 255,
    })
}

fn illegal(cmd: &str, msg: &str, at: &str) -> Verdict {
    exception(cmd, "java.lang.IllegalArgumentException", msg, at)
}

/// Options of `Intent.parseCommandArgs` that take no argument (the flags:
/// Intent.java, the `case "--activity-...":` lines) and the ones of
/// `ActivityManagerShellCommand.makeIntent`'s handler that take none.
const INTENT_FLAGS: &[&str] = &[
    "--grant-read-uri-permission",
    "--grant-write-uri-permission",
    "--grant-persistable-uri-permission",
    "--grant-prefix-uri-permission",
    "--exclude-stopped-packages",
    "--include-stopped-packages",
    "--debug-log-resolution",
    "--activity-brought-to-front",
    "--activity-clear-top",
    "--activity-clear-when-task-reset",
    "--activity-exclude-from-recents",
    "--activity-launched-from-history",
    "--activity-multiple-task",
    "--activity-no-animation",
    "--activity-no-history",
    "--activity-no-user-action",
    "--activity-previous-is-top",
    "--activity-reorder-to-front",
    "--activity-reset-task-if-needed",
    "--activity-single-top",
    "--activity-clear-task",
    "--activity-task-on-home",
    "--activity-match-external",
    "--receiver-registered-only",
    "--receiver-replace-pending",
    "--receiver-foreground",
    "--receiver-no-abort",
    "--receiver-include-background",
    "--selector",
];

/// Options of `Intent.parseCommandArgs` with one argument.
const INTENT_ONE: &[&str] = &["-a", "-d", "-t", "-i", "-c", "-n", "-p", "-f", "--esn"];

/// Options with two arguments (key and value).
const INTENT_TWO: &[&str] = &[
    "-e", "--es", "--ez", "--ei", "--el", "--ef", "--eu", "--ecn", "--eia", "--eial", "--ela",
    "--elal", "--efa", "--efal", "--esa", "--esal",
];

/// `am start`'s own options without an argument
/// (ActivityManagerShellCommand.makeIntent's handler).
const START_FLAGS: &[&str] = &[
    "-D",
    "--suspend",
    "-N",
    "-W",
    "--streaming",
    "-S",
    "--track-allocation",
    "--task-overlay",
    "--lock-task",
    "--allow-background-activity-starts",
    "--async",
    "--splashscreen-show-icon",
    "--dismiss-keyguard-if-insecure",
    "--dismiss-keyguard",
];

/// ... and with one argument.
const START_ONE: &[&str] = &[
    "-P",
    "--start-profiler",
    "--sampling",
    "--clock-type",
    "--attach-agent",
    "--attach-agent-bind",
    "-R",
    "--user",
    "--receiver-permission",
    "--display",
    "--task-display-area-feature-id",
    "--windowingMode",
    "--activityType",
    "--task",
    "--allow-fgs-start-reason",
];

const INTENT_AT: &str = "android.content.Intent.parseCommandArgs(Intent.java:9116)";

/// `am start ARGS` as `makeIntent` + `Intent.parseCommandArgs` read it.
fn am_start(args: &[String]) -> Verdict {
    let mut i = 0;
    let mut has_info = false;
    while i < args.len() {
        let o = args[i].as_str();
        if !o.starts_with('-') {
            break;
        }
        i += 1;
        if o == "--" {
            break;
        }
        // (ShellCommand.getNextOption: "-pX" is option "-p" with data X,
        // which no option here accepts: "Unknown option: -p" would be wrong,
        // the real text is the extra-data one; both end the same way)
        let long = o.starts_with("--");
        if !long && o.len() > 2 {
            return illegal("start", &format!("Unknown option: {}", &o[..2]), INTENT_AT);
        }
        let need = if INTENT_ONE.contains(&o) {
            1
        } else if INTENT_TWO.contains(&o) {
            2
        } else if START_ONE.contains(&o) {
            1
        } else if INTENT_FLAGS.contains(&o) || START_FLAGS.contains(&o) {
            0
        } else {
            return illegal("start", &format!("Unknown option: {o}"), INTENT_AT);
        };
        for _ in 0..need {
            if i >= args.len() {
                return illegal(
                    "start",
                    &format!("Argument expected after \"{o}\""),
                    "android.os.ShellCommand.getNextArgRequired(ShellCommand.java:322)",
                );
            }
            i += 1;
        }
        if matches!(o, "-a" | "-d" | "-t" | "-i" | "-c" | "-n" | "-p") {
            has_info = true;
        }
        if o == "-n" {
            let comp = &args[i - 1];
            if !comp.contains('/') {
                return illegal("start", &format!("Bad component name: {comp}"), INTENT_AT);
            }
        }
        if o == "-f" && args[i - 1].parse::<i64>().is_err() && !args[i - 1].starts_with("0x") {
            return exception(
                "start",
                "java.lang.NumberFormatException",
                &format!("For input string: \"{}\"", args[i - 1]),
                "java.lang.Integer.decode(Integer.java:1423)",
            );
        }
        if matches!(
            o,
            "--user" | "--display" | "--task" | "--windowingMode" | "--activityType"
        ) && !(o == "--user" && matches!(args[i - 1].as_str(), "current" | "cur" | "all"))
            && args[i - 1].parse::<i32>().is_err()
        {
            return exception(
                "start",
                "java.lang.NumberFormatException",
                &format!("For input string: \"{}\"", args[i - 1]),
                "java.lang.NumberFormatException.forInputString(NumberFormatException.java:67)",
            );
        }
    }
    let positional = args.get(i);
    if !has_info && positional.is_none() {
        return illegal("start", "No intent supplied", INTENT_AT);
    }
    Verdict::Ok
}

/// `am force-stop [--user ID] PACKAGE` (runForceStop: another option is
/// "Error: Unknown option" on stderr and -1).
fn am_force_stop(args: &[String]) -> Verdict {
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') {
        if args[i] == "--user" {
            i += 2;
        } else {
            return Verdict::Refused(Refusal {
                out: String::new(),
                err: format!("Error: Unknown option: {}\n", args[i]),
                status: 255,
            });
        }
    }
    if args.get(i).is_none_or(|p| p.is_empty()) {
        return illegal(
            "force-stop",
            "Argument expected after \"force-stop\"",
            "android.os.ShellCommand.getNextArgRequired(ShellCommand.java:322)",
        );
    }
    Verdict::Ok
}

/// `pm path [--user ID] PACKAGE` (PackageManagerShellCommand.runPath: ONE
/// option is looked at; no package is "Error: no package specified",
/// status 1).
fn pm_path(args: &[String]) -> Verdict {
    let mut i = 0;
    if args.first().is_some_and(|a| a.starts_with('-')) {
        if args[0] == "--user" {
            if args.len() < 2 {
                return illegal(
                    "path",
                    "Argument expected after \"--user\"",
                    "android.os.ShellCommand.getNextArgRequired(ShellCommand.java:322)",
                );
            }
            i = 2;
        } else {
            return Verdict::Refused(Refusal {
                out: String::new(),
                err: format!("Error: Unknown option: {}\n", args[0]),
                status: 255,
            });
        }
    }
    if args.get(i).is_none() {
        return Verdict::Refused(Refusal {
            out: String::new(),
            err: "Error: no package specified\n".into(),
            status: 1,
        });
    }
    Verdict::Ok
}

/// `pm list packages [options] [FILTER]` (runListPackages: the options
/// are -d -e -a -f -i -l -s -q -U -u -3 --show-versioncode --apex-only
/// --factory-only --user N --uid N --match-libraries X --show-stopped; an
/// unknown one is "Error: Unknown option: X" on STDOUT, status 255).
fn pm_list_packages(args: &[String]) -> Verdict {
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') {
        let o = args[i].as_str();
        i += 1;
        match o {
            "-d" | "-e" | "-a" | "-f" | "-i" | "-l" | "-s" | "-q" | "-U" | "-u" | "-3"
            | "--show-versioncode" | "--apex-only" | "--factory-only" | "--show-stopped" => {}
            "--user" | "--uid" | "--match-libraries" => {
                let Some(v) = args.get(i) else {
                    return illegal(
                        "list",
                        &format!("Argument expected after \"{o}\""),
                        "android.os.ShellCommand.getNextArgRequired(ShellCommand.java:322)",
                    );
                };
                if o == "--user"
                    && v.parse::<u32>().is_err()
                    && !matches!(v.as_str(), "current" | "cur" | "all")
                {
                    return Verdict::Refused(Refusal {
                        out: format!(
                            "Error: java.lang.NumberFormatException: For input string: \"{v}\"\n"
                        ),
                        err: String::new(),
                        status: 255,
                    });
                }
                i += 1;
            }
            _ => {
                return Verdict::Refused(Refusal {
                    out: format!("Error: Unknown option: {o}\n"),
                    err: String::new(),
                    status: 255,
                });
            }
        }
    }
    Verdict::Ok
}

/// `pm uninstall [-k] [--user ID] [--versionCode N] PACKAGE`.
fn pm_uninstall(args: &[String]) -> Verdict {
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') {
        match args[i].as_str() {
            "-k" => i += 1,
            "--user" | "--versionCode" => i += 2,
            o => {
                return Verdict::Refused(Refusal {
                    out: String::new(),
                    err: format!("Error: Unknown option: {o}\n"),
                    status: 255,
                });
            }
        }
    }
    if args.get(i).is_none() {
        return Verdict::Refused(Refusal {
            out: String::new(),
            err: "Error: package name not specified\n".into(),
            status: 1,
        });
    }
    Verdict::Ok
}

/// The usage text of `input` (the beginning of Input.java's).
const INPUT_USAGE: &str = "Usage: input [<source>] [-d DISPLAY_ID] <command> [<arg>...]\n\nThe sources are:\n      dpad\n      keyboard\n      mouse\n      touchpad\n      gamepad\n      touchnavigation\n      joystick\n      touchscreen\n      stylus\n      trackball\n\nThe commands and default sources are:\n      text <string> (Default: touchscreen)\n      keyevent [--longpress] <key code number or name> ... (Default: keyboard)\n      tap <x> <y> (Default: touchscreen)\n      swipe <x1> <y1> <x2> <y2> [duration(ms)] (Default: touchscreen)\n      draganddrop <x1> <y1> <x2> <y2> [duration(ms)] (Default: touchscreen)\n      press (Default: trackball)\n      roll <dx> <dy> (Default: trackball)\n";

fn input_error(msg: &str) -> Verdict {
    // (BaseCommand.run: an IllegalArgumentException prints the usage and
    // "Error: ..." to stderr - and the process ends with status 0)
    Verdict::Refused(Refusal {
        out: String::new(),
        err: format!("{INPUT_USAGE}\nError: {msg}\n"),
        status: 0,
    })
}

const INPUT_SOURCES: &[&str] = &[
    "dpad",
    "keyboard",
    "mouse",
    "touchpad",
    "gamepad",
    "touchnavigation",
    "joystick",
    "touchscreen",
    "stylus",
    "trackball",
];

/// `input [source] [-d DISPLAY] tap X Y` and `input keyevent [--longpress]
/// KEY...` (Input.java). Other commands are not sent by the flow.
fn input(args: &[String]) -> Verdict {
    let mut i = 0;
    let Some(first) = args.first() else {
        return Verdict::Refused(Refusal {
            out: INPUT_USAGE.into(),
            err: String::new(),
            status: 0,
        });
    };
    if INPUT_SOURCES.contains(&first.as_str()) {
        i += 1;
    }
    if args.get(i).is_some_and(|a| a == "-d") {
        i += 2;
    }
    let Some(cmd) = args.get(i) else {
        return input_error("Argument expected after \"input\"");
    };
    let rest = &args[i + 1..];
    match cmd.as_str() {
        "tap" => {
            if rest.len() < 2 {
                return input_error(&format!(
                    "Argument expected after \"{}\"",
                    rest.last().unwrap_or(cmd)
                ));
            }
            for v in &rest[..2] {
                if v.parse::<f32>().is_err() {
                    return input_error("Invalid arguments for command: tap");
                }
            }
            Verdict::Ok
        }
        "keyevent" => {
            let mut keys = rest;
            if keys.first().is_some_and(|k| k == "--longpress") {
                keys = &keys[1..];
            }
            if keys.is_empty() {
                return input_error("Argument expected after \"keyevent\"");
            }
            Verdict::Ok
        }
        "text" | "swipe" | "draganddrop" | "press" | "roll" | "motionevent" => Verdict::Unknown,
        other => input_error(&format!("Unknown command: {other}")),
    }
}

/// `uiautomator dump [--compressed] [FILE]` (DumpCommand.java: other
/// dash words are ignored; a subcommand that is not `dump` prints the
/// usage).
fn uiautomator(args: &[String]) -> Verdict {
    match args.first().map(String::as_str) {
        Some("dump") => Verdict::Ok,
        _ => Verdict::Refused(Refusal {
            out: String::new(),
            err: "Usage: uiautomator <subcommand> [options]\n\nAvailable subcommands:\n\nruntest: executes UI automation tests\n...\ndump: creates an XML dump of current UI hierarchy\n".into(),
            status: 0,
        }),
    }
}

/// `dumpsys SERVICE [args]` for the services the flow reads.
fn dumpsys(args: &[String]) -> Verdict {
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["activity", "activities"] | ["window", "windows"] | ["window", "policy"] | ["power"] => {
            Verdict::Ok
        }
        ["package", p] if !p.starts_with('-') => Verdict::Ok,
        [] => Verdict::Unknown,
        _ => Verdict::Unknown,
    }
}

/// The grammar of one command. `name` and `args` are the words after
/// quoting was removed (what the phone's shell hands the program).
pub fn check(name: &str, args: &[String]) -> Verdict {
    let a = |i: usize| args.get(i).map(String::as_str);
    match (name, a(0)) {
        ("am", Some("start")) => am_start(&args[1..]),
        ("am", Some("force-stop")) => am_force_stop(&args[1..]),
        ("am", Some("get-current-user")) => Verdict::Ok,
        ("pm", Some("path")) | ("cmd", Some("package")) if name == "pm" || a(1) == Some("path") => {
            let rest = if name == "cmd" { &args[2..] } else { &args[1..] };
            pm_path(rest)
        }
        ("pm", Some("list")) | ("cmd", Some("package")) if name == "pm" || a(1) == Some("list") => {
            let rest = if name == "cmd" { &args[2..] } else { &args[1..] };
            match rest.first().map(String::as_str) {
                Some("packages") => pm_list_packages(&rest[1..]),
                Some("users") => Verdict::Ok,
                None => Verdict::Refused(Refusal {
                    out: "Error: didn't specify type of data to list\n".into(),
                    err: String::new(),
                    status: 255,
                }),
                Some(_) => Verdict::Unknown,
            }
        }
        ("pm", Some("uninstall")) => pm_uninstall(&args[1..]),
        ("dumpsys", _) => dumpsys(args),
        ("input", _) => input(args),
        ("uiautomator", _) => uiautomator(args),
        // `settings get {system|secure|global} KEY` (SettingsService's
        // shell command: another namespace is an error and the usage)
        ("settings", Some("get")) => match (a(1), a(2), args.len()) {
            (Some("system" | "secure" | "global"), Some(_), 3) => Verdict::Ok,
            _ => Verdict::Refused(Refusal {
                out: String::new(),
                err: "Invalid namespace or missing key\nSettings provider commands:\n  get [--user <USER_ID> | current] NAMESPACE KEY\n".into(),
                status: 255,
            }),
        },
        ("wm", Some("density")) if args.len() == 1 => Verdict::Ok,
        // (a density that is SET: buddy never does this)
        ("wm", Some("density")) | ("wm", Some("size")) | ("wm", Some("overscan")) => {
            Verdict::Refused(Refusal {
                out: String::new(),
                err: "strict fake: Fetch APK must not change the display\n".into(),
                status: 255,
            })
        }
        ("rm", _) => {
            if args.first().is_some_and(|f| f == "-f") && args.len() == 2 {
                Verdict::Ok
            } else {
                Verdict::Unknown
            }
        }
        ("date", Some(f)) if f.starts_with('+') && args.len() == 1 => Verdict::Ok,
        ("getprop", Some(k)) if !k.starts_with('-') && args.len() == 1 => Verdict::Ok,
        ("cat", Some(f)) if !f.starts_with('-') && args.len() == 1 => Verdict::Ok,
        _ => Verdict::Unknown,
    }
}

/// `name` + `args` of one logged command, for the tests that replay a
/// command log (the words as the fake logged them, joined by a space; only
/// the words that hold no space are rebuilt exactly).
pub fn check_line(line: &str) -> Verdict {
    let mut w = line.split(' ').map(str::to_owned);
    let Some(name) = w.next() else {
        return Verdict::Unknown;
    };
    let args: Vec<String> = w.collect();
    check(&name, &args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_option_the_real_phone_refused() {
        let r = check(
            "am",
            &v(
                "start -a android.intent.action.VIEW -d market://details?id=x -p com.android.vending --activity-new-task",
            ),
        );
        let Verdict::Refused(r) = r else {
            panic!("accepted");
        };
        assert_eq!(r.status, 255);
        assert!(
            r.err.contains("Unknown option: --activity-new-task"),
            "{}",
            r.err
        );
    }

    #[test]
    fn the_flow_s_commands_pass() {
        for c in [
            "am start -a android.intent.action.VIEW -d market://details?id=x -p com.android.vending --activity-clear-task",
            "am force-stop com.android.vending",
            "pm path --user 0 com.x",
            "pm list packages -3 -i --user 0",
            "input tap 10 20",
            "input keyevent KEYCODE_HOME",
            "uiautomator dump /data/local/tmp/x.xml",
            "dumpsys activity activities",
        ] {
            let (n, a) = c.split_once(' ').unwrap();
            assert_eq!(check(n, &v(a)), Verdict::Ok, "{c}");
        }
    }

    #[test]
    fn input_bad_arguments_end_with_status_0() {
        let Verdict::Refused(r) = check("input", &v("tap 10")) else {
            panic!()
        };
        assert_eq!(r.status, 0);
        assert!(r.err.contains("Error:"));
    }
}
