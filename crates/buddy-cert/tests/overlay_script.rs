//! The root CA overlay script (review 1: H1, M4, M5, L17), run for real
//! under `sh` with the store paths moved into a sandbox and `mount`,
//! `umount`, `chcon`, `ls -Z`, `pidof`, `ps`, `nsenter` and `id` stubbed:
//!
//! - a mount hides the folder (kept as `<dir>.lower`) and a bind mount
//!   shows a copy of its source; `umount` brings the folder back;
//! - SELinux labels live in `.labels`/`.self` files next to the entries
//!   (a fresh tmpfs has none: "tmpfs"); `chcon` writes them;
//! - one zygote (pid 4242) with three apps under it on "Android 14".
//!
//! Each scenario checks what the store holds afterwards and that the
//! script's last word says exactly that. `BUDDY_OVERLAY_SCRIPT` runs
//! another script text (the old one, to show these fail there).
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const D: &str = "/system/etc/security/cacerts";
const A: &str = "/apex/com.android.conscrypt/cacerts";
const SYS_LABEL: &str = "u:object_r:system_file:s0";
const APEX_LABEL: &str = "u:object_r:system_security_cacerts_file:s0";

struct Run {
    root: PathBuf,
    d: PathBuf,
    a: PathBuf,
    work: PathBuf,
    out: String,
    status: i32,
}

impl Run {
    /// The store folder as it reads now: (name, content), sorted.
    fn store(dir: &Path) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(e.path()).unwrap(),
                )
            })
            .collect();
        v.sort();
        v
    }
    fn d(&self) -> Vec<(String, String)> {
        Self::store(&self.d)
    }
    fn a(&self) -> Vec<(String, String)> {
        Self::store(&self.a)
    }
    fn mounted(dir: &Path) -> bool {
        Path::new(&format!("{}.MOUNTED", dir.display())).exists()
    }
    fn log(&self) -> String {
        fs::read_to_string(self.root.join("log")).unwrap_or_default()
    }
    fn last(&self) -> &str {
        self.out
            .lines()
            .rev()
            .find(|l| {
                l.starts_with("BUDDY-CA-")
                    && !l.starts_with("BUDDY-CA-WARN")
                    && *l != "BUDDY-CA-END"
            })
            .unwrap_or("")
    }
    fn label(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(".labels"))
            .unwrap_or_default()
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix(&format!("{name} ")).map(str::to_owned))
            .unwrap_or_else(|| "u:object_r:tmpfs:s0".into())
    }
}

fn originals(dir: &Path, names: &[&str], label: &str) {
    fs::create_dir_all(dir).unwrap();
    let mut labels = String::new();
    for n in names {
        fs::write(dir.join(n), format!("ORIGINAL {n}\n")).unwrap();
        labels.push_str(&format!("{n} {label}\n"));
    }
    fs::write(dir.join(".labels"), labels).unwrap();
    fs::write(dir.join(".self"), format!("{label}\n")).unwrap();
}

fn stub(bin: &Path, name: &str, body: &str) {
    let p = bin.join(name);
    fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Runs the script once. `apex`: Android 14+ (the APEX store in use).
fn run(scen: &str, apex: bool, ca_name: &str, ca: &str) -> Run {
    run_with(scen, apex, ca_name, ca, None)
}

/// As [`run`], the legacy store holding one file more (`extra`).
fn run_with(scen: &str, apex: bool, ca_name: &str, ca: &str, extra: Option<&str>) -> Run {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "overlay-{scen}{}",
        extra.map(|e| format!("-{e}")).unwrap_or_default()
    ));
    let _ = fs::remove_dir_all(&root);
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let d = root.join("system-cacerts");
    let a = root.join("apex-cacerts");
    let mut legacy_names = vec!["6187b673.0", "02639f60.0", "aaaaaaaa.0"];
    if let Some(e) = extra {
        legacy_names.push(e);
    }
    originals(&d, &legacy_names, SYS_LABEL);
    if apex {
        originals(
            &a,
            &["6187b673.0", "0badf00d.0", "bbbbbbbb.0", "cccccccc.0"],
            APEX_LABEL,
        );
    }
    let work = root.join("data-local-tmp").join("buddy-ca-0123456789ab");
    fs::create_dir_all(&work).unwrap();
    let r = root.display();
    let script = match std::env::var("BUDDY_OVERLAY_SCRIPT") {
        Ok(p) => fs::read_to_string(p).unwrap(),
        Err(_) => buddy_cert::android::OVERLAY_SCRIPT.to_owned(),
    };
    let script = script
        .replace(D, &d.display().to_string())
        .replace(A, &a.display().to_string());
    fs::write(work.join("overlay.sh"), script).unwrap();
    fs::write(work.join(ca_name), ca).unwrap();
    if scen == "locked" {
        // the program took the work folder back before su ran the script
        fs::create_dir(work.join("lock")).unwrap();
    }

    let log = format!("echo \"$(basename \"$0\") $*\" >> {r}/log");
    stub(
        &bin,
        "mount",
        &format!(
            r#"{log}
case "$1" in
-t) eval "d=\${{$#}}"
    [ -e "$d.lower" ] && exit 1
    mv "$d" "$d.lower" && mkdir "$d" && chmod 755 "$d" && echo tmpfs > "$d.MOUNTED";;
--bind)
    [ "{scen}" = bindfail ] && {{ echo "mount: Permission denied" >&2; exit 1; }}
    s=$2; d=$3
    [ -e "$d.lower" ] && exit 1
    mv "$d" "$d.lower" && cp -a "$s" "$d" && echo bind > "$d.MOUNTED" || exit 1
    case "{scen}" in shortbind|stuck) rm -f "$d/02639f60.0";; esac;;
*) exit 1;;
esac"#
        ),
    );
    stub(
        &bin,
        "umount",
        &format!(
            r#"{log}
[ "$1" = -l ] && shift
d=$1
[ "{scen}" = stuck ] && case "$d" in *cacerts) echo "umount: busy" >&2; exit 1;; esac
[ -e "$d.MOUNTED" ] || {{ echo "umount: $d: not mounted" >&2; exit 1; }}
rm -rf "$d" && mv "$d.lower" "$d" && rm -f "$d.MOUNTED""#
        ),
    );
    stub(
        &bin,
        "chcon",
        &format!(
            r#"{log}
[ "{scen}" = chconfail ] && {{ echo "chcon: Operation not supported" >&2; exit 1; }}
[ "{scen}" = chconnoop ] && exit 0
l=$1; shift
for p; do
  if [ -d "$p" ]; then echo "$l" > "$p/.self"; else echo "${{p##*/}} $l" >> "${{p%/*}}/.labels"; fi
done"#
        ),
    );
    stub(
        &bin,
        "ls",
        r#"if [ "$1" = -Zd ]; then
  [ "$2" = -- ] && shift
  p=$2
  if [ -d "$p" ]; then l=$(cat "$p/.self" 2>/dev/null)
  else l=$(grep "^${p##*/} " "${p%/*}/.labels" 2>/dev/null | tail -n 1 | cut -d' ' -f2); fi
  echo "${l:-u:object_r:tmpfs:s0} $p"; exit 0
fi
exec /bin/ls "$@""#,
    );
    stub(
        &bin,
        "cp",
        &format!(
            r#"[ "{scen}" = cpfail ] && case "$*" in *stage*|*cacerts/*) echo "cp: No space left on device" >&2; exit 1;; esac
exec /bin/cp "$@""#
        ),
    );
    stub(&bin, "pidof", if apex { "echo 4242" } else { "exit 1" });
    stub(
        &bin,
        "ps",
        "printf 'PID PPID\\n4242 1\\n5000 4242\\n5001 4242\\n5002 5001\\n6000 1\\n'",
    );
    stub(&bin, "id", "echo 0");
    stub(
        &bin,
        "nsenter",
        &format!(
            r#"{log}
ns=$1; shift; [ "$1" = -- ] && shift
pid=${{ns#--mount=/proc/}}; pid=${{pid%%/*}}
# another namespace: whether our store is bound there is a marker file
case "$1" in
mount)
  [ "{scen}" = zygotefail ] && [ $pid = 4242 ] && exit 1
  [ "{scen}" = appfail ] && [ $pid = 5001 ] && exit 1
  : > {r}/ns-$pid
  [ "{scen}" = term ] && [ $pid = 4242 ] && kill -TERM $PPID
  [ "{scen}" = hup ] && [ $pid = 4242 ] && kill -HUP $PPID
  exit 0;;
umount) [ -e {r}/ns-$pid ] || exit 1; rm -f {r}/ns-$pid; exit 0;;
ls) [ -e {r}/ns-$pid ]; exit;;
cat) [ -e {r}/ns-$pid ] || exit 1
     [ "{scen}" = appstale ] && [ $pid = 5000 ] && exit 1;;
esac
exec "$@""#
        ),
    );
    let ca_path = work.join(ca_name);
    let o = Command::new("sh")
        .arg(work.join("overlay.sh"))
        .arg(&ca_path)
        .arg(&work)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    Run {
        root,
        d,
        a,
        work,
        out,
        status: o.status.code().unwrap_or(-1),
    }
}

fn originals_of(names: &[&str]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = names
        .iter()
        .map(|n| (n.to_string(), format!("ORIGINAL {n}\n")))
        .collect();
    v.sort();
    v
}

fn legacy() -> Vec<(String, String)> {
    originals_of(&["6187b673.0", "02639f60.0", "aaaaaaaa.0"])
}

fn apex_store() -> Vec<(String, String)> {
    originals_of(&["6187b673.0", "0badf00d.0", "bbbbbbbb.0", "cccccccc.0"])
}

const NEW: &str = "-----BEGIN CERTIFICATE----- NEW CA\n";

fn with(mut v: Vec<(String, String)>, name: &str, content: &str) -> Vec<(String, String)> {
    v.push((name.into(), content.into()));
    v.sort();
    v
}

/// The work folder is gone (the root script cleaned up after itself).
fn cleaned(r: &Run) {
    assert!(!r.work.exists(), "the work folder stays:\n{}", r.out);
}

#[test]
fn success_adds_the_ca_in_one_step_and_says_what_is_active() {
    let r = run("ok", false, "0badcafe.0", NEW);
    assert_eq!(r.status, 0, "{}", r.out);
    assert_eq!(r.last(), "BUDDY-CA-DONE", "{}", r.out);
    assert_eq!(r.d(), with(legacy(), "0badcafe.0", NEW));
    assert!(Run::mounted(&r.d));
    // the store is switched by one bind mount of a ready copy: no tmpfs
    // is ever mounted over the store itself
    let log = r.log();
    assert!(
        !log.lines()
            .any(|l| l.starts_with("mount -t") && l.ends_with("cacerts")),
        "{log}"
    );
    // labels: those of the original store, on every file and the folder
    for (n, _) in r.d() {
        assert_eq!(Run::label(&r.d, &n), SYS_LABEL, "{n}");
    }
    let o = buddy_cert::android::overlay_outcome(&r.out, "").unwrap();
    assert_eq!(o.file, "0badcafe.0");
    assert_eq!(o.active, vec![(r.d.display().to_string(), 4)]);
    assert!(o.describe().contains("holds 4 CAs"), "{}", o.describe());
    cleaned(&r);
}

#[test]
fn a_failed_copy_leaves_the_store_untouched_and_says_so() {
    // H1: the old script mounted an empty tmpfs over the store first and
    // left it there when the copy failed
    let r = run("cpfail", false, "0badcafe.0", NEW);
    assert_ne!(r.status, 0);
    assert_eq!(r.d(), legacy(), "{}", r.out);
    assert!(!Run::mounted(&r.d), "something is mounted over the store");
    assert!(r.last().starts_with("BUDDY-CA-UNCHANGED"), "{}", r.out);
    let e = buddy_cert::android::overlay_outcome(&r.out, "").unwrap_err();
    assert!(e.contains("not changed"), "{e}");
    cleaned(&r);
}

#[test]
fn a_hash_collision_never_overwrites_the_ca_already_there() {
    // M4: the old script copied the new CA over ISRG's 6187b673.0
    let r = run("collision", false, "6187b673.0", NEW);
    assert_eq!(r.status, 0, "{}", r.out);
    assert_eq!(r.d(), with(legacy(), "6187b673.1", NEW), "{}", r.out);
    let o = buddy_cert::android::overlay_outcome(&r.out, "").unwrap();
    assert_eq!(o.file, "6187b673.1");
    assert_eq!(o.same_hash, vec!["6187b673.0".to_owned()]);
    assert!(
        o.describe().contains("same subject hash"),
        "{}",
        o.describe()
    );
    cleaned(&r);
}

#[test]
fn the_same_ca_again_changes_nothing() {
    let r = run("identical", false, "02639f60.0", "ORIGINAL 02639f60.0\n");
    assert_eq!(r.status, 0, "{}", r.out);
    assert_eq!(r.last(), "BUDDY-CA-ALREADY 02639f60.0");
    assert_eq!(r.d(), legacy());
    assert!(!Run::mounted(&r.d));
    assert!(!r.log().contains("mount"), "{}", r.log());
    let o = buddy_cert::android::overlay_outcome(&r.out, "").unwrap();
    assert!(o.already && o.describe().contains("nothing changed"));
    cleaned(&r);
}

#[test]
fn a_failed_chcon_stops_before_the_store_is_touched() {
    // M5: the old script ignored chcon failures and printed DONE
    let r = run("chconfail", false, "0badcafe.0", NEW);
    assert_ne!(r.status, 0);
    assert!(r.last().starts_with("BUDDY-CA-UNCHANGED"), "{}", r.out);
    assert_eq!(r.d(), legacy());
    assert!(!Run::mounted(&r.d));
    cleaned(&r);
}

#[test]
fn labels_are_read_back_not_assumed() {
    // chcon says yes but nothing changed: the label check catches it
    let r = run("chconnoop", false, "0badcafe.0", NEW);
    assert_ne!(r.status, 0);
    assert!(
        r.last().starts_with("BUDDY-CA-UNCHANGED") && r.last().contains("labelled"),
        "{}",
        r.out
    );
    assert_eq!(r.d(), legacy());
    assert!(!Run::mounted(&r.d));
}

#[test]
fn the_staging_tmpfs_is_private_755() {
    let r = run("mode", false, "0badcafe.0", NEW);
    assert_eq!(r.status, 0, "{}", r.out);
    assert!(
        r.log()
            .lines()
            .any(|l| l.starts_with("mount -t tmpfs -o mode=755 ")),
        "{}",
        r.log()
    );
}

#[test]
fn a_failure_after_the_switch_is_undone_and_checked() {
    // the store reads back wrong after the bind mount: undone, and the
    // original store read back before the script says so
    let r = run("shortbind", false, "0badcafe.0", NEW);
    assert_ne!(r.status, 0);
    assert!(r.last().starts_with("BUDDY-CA-ROLLED-BACK"), "{}", r.out);
    assert_eq!(r.d(), legacy());
    assert!(!Run::mounted(&r.d));
    let e = buddy_cert::android::overlay_outcome(&r.out, "").unwrap_err();
    assert!(e.contains("undone") && e.contains("original"), "{e}");
    cleaned(&r);
}

#[test]
fn a_failed_bind_is_reported_as_checked_unchanged() {
    let r = run("bindfail", false, "0badcafe.0", NEW);
    assert_ne!(r.status, 0);
    assert!(r.last().starts_with("BUDDY-CA-ROLLED-BACK"), "{}", r.out);
    assert_eq!(r.d(), legacy());
}

#[test]
fn an_undo_that_fails_is_reported_as_unknown_with_restart_advice() {
    let r = run("stuck", false, "0badcafe.0", NEW);
    assert_ne!(r.status, 0);
    assert!(r.last().starts_with("BUDDY-CA-UNKNOWN"), "{}", r.out);
    let e = buddy_cert::android::overlay_outcome(&r.out, "").unwrap_err();
    assert!(e.contains("restart the phone"), "{e}");
    // and nothing of the live store was deleted by the cleanup
    assert!(!r.d().is_empty());
}

#[test]
fn android_14_binds_zygote_and_running_apps_and_reads_it_back() {
    let r = run("apex", true, "0badcafe.0", NEW);
    assert_eq!(r.status, 0, "{}", r.out);
    assert_eq!(r.last(), "BUDDY-CA-DONE");
    // both folders show the APEX store plus the new CA
    assert_eq!(r.a(), with(apex_store(), "0badcafe.0", NEW));
    assert_eq!(r.d(), with(apex_store(), "0badcafe.0", NEW));
    for (n, _) in r.a() {
        assert_eq!(Run::label(&r.a, &n), APEX_LABEL, "{n}");
    }
    let log = r.log();
    // zygote, its apps (5000, 5001) and the child of an app zygote (5002)
    for p in [4242, 5000, 5001, 5002] {
        assert!(
            log.contains(&format!("nsenter --mount=/proc/{p}/ns/mnt -- mount --bind")),
            "{p}: {log}"
        );
    }
    assert!(!log.contains("/proc/6000/"), "not a zygote child: {log}");
    for p in [4242, 5000, 5001, 5002] {
        assert!(r.root.join(format!("ns-{p}")).exists(), "{p}");
    }
    let o = buddy_cert::android::overlay_outcome(&r.out, "").unwrap();
    assert_eq!((o.zygotes, o.apps_bound, o.apps_missed), (1, 3, 0));
    assert_eq!(o.active.len(), 2);
    cleaned(&r);
}

#[test]
fn an_app_that_can_not_be_rebound_is_counted_not_fatal() {
    let r = run("appfail", true, "0badcafe.0", NEW);
    assert_eq!(r.status, 0, "{}", r.out);
    let o = buddy_cert::android::overlay_outcome(&r.out, "").unwrap();
    assert_eq!((o.apps_bound, o.apps_missed), (2, 1));
    assert!(
        o.describe().contains("keep the old store"),
        "{}",
        o.describe()
    );
}

#[test]
fn a_zygote_that_can_not_be_bound_rolls_everything_back() {
    let r = run("zygotefail", true, "0badcafe.0", NEW);
    assert_ne!(r.status, 0);
    assert!(r.last().starts_with("BUDDY-CA-ROLLED-BACK"), "{}", r.out);
    assert_eq!(r.a(), apex_store());
    assert_eq!(r.d(), legacy());
    assert!(!Run::mounted(&r.a) && !Run::mounted(&r.d));
    assert!(!r.root.join("ns-4242").exists());
    cleaned(&r);
}

#[test]
fn being_stopped_mid_way_undoes_the_change() {
    // TERM (the phone's shell going away, a timeout's kill)
    let r = run("term", true, "0badcafe.0", NEW);
    assert_ne!(r.status, 0);
    assert!(r.last().starts_with("BUDDY-CA-ROLLED-BACK"), "{}", r.out);
    assert!(r.last().contains("signal"), "{}", r.out);
    assert_eq!(r.a(), apex_store());
    assert_eq!(r.d(), legacy());
    // the zygote's bind is undone too (the signal came right after it,
    // before the script could note it)
    assert!(
        r.log()
            .contains("nsenter --mount=/proc/4242/ns/mnt -- umount"),
        "{}",
        r.log()
    );
    assert!(!r.root.join("ns-4242").exists(), "zygote still sees it");
}

#[test]
fn a_hangup_does_not_stop_it_half_way() {
    // the program quits or the cable is pulled: the script finishes
    let r = run("hup", true, "0badcafe.0", NEW);
    assert_eq!(r.status, 0, "{}", r.out);
    assert_eq!(r.last(), "BUDDY-CA-DONE");
    assert_eq!(r.a(), with(apex_store(), "0badcafe.0", NEW));
}

#[test]
fn the_answer_without_an_end_is_never_called_unchanged() {
    // the script started and then went silent: the store may be changed
    let e = buddy_cert::android::overlay_outcome("BUDDY-CA-START\n", "").unwrap_err();
    assert!(
        e.contains("may be changed") && e.contains("restart the phone"),
        "{e}"
    );
    // su never ran it: unchanged
    let e = buddy_cert::android::overlay_outcome("", "su: permission denied").unwrap_err();
    assert!(e.contains("not changed"), "{e}");
}

/// Review 2, N-L5: on Android 14 the legacy store already holds the new
/// name (a module's copy of the CA): a clean undo is reported as rolled
/// back, not "unknown".
#[test]
fn a_legacy_store_with_the_new_name_still_rolls_back_cleanly() {
    let r = run_with("zygotefail", true, "0badcafe.0", NEW, Some("0badcafe.0"));
    assert_ne!(r.status, 0);
    assert!(r.last().starts_with("BUDDY-CA-ROLLED-BACK"), "{}", r.out);
    let mut want = legacy();
    want.push(("0badcafe.0".into(), "ORIGINAL 0badcafe.0\n".into()));
    want.sort();
    assert_eq!(r.d(), want);
    assert_eq!(r.a(), apex_store());
    assert!(!Run::mounted(&r.a) && !Run::mounted(&r.d));
}

/// Review 2, N-L6: an app counts as rebound only when the new CA reads
/// back in its namespace.
#[test]
fn an_app_is_rebound_only_when_it_reads_back() {
    let r = run("appstale", true, "0badcafe.0", NEW);
    assert_eq!(r.status, 0, "{}", r.out);
    let o = buddy_cert::android::overlay_outcome(&r.out, "").unwrap();
    assert_eq!((o.apps_bound, o.apps_missed), (2, 1));
}

/// Chaos BUG-04: the lock taken by the program first - the script changes
/// nothing and removes nothing (the program tidies what it holds).
#[test]
fn a_script_that_finds_the_lock_taken_touches_nothing() {
    let r = run("locked", true, "02639f60.0", NEW);
    assert_eq!(r.status, 1, "{}", r.out);
    assert!(r.last().starts_with("BUDDY-CA-UNCHANGED"), "{}", r.out);
    assert_eq!(r.d(), legacy());
    assert_eq!(r.a(), apex_store());
    assert!(
        r.work.join("02639f60.0").exists(),
        "the CA file was removed"
    );
    assert!(r.work.join("overlay.sh").exists());
    assert!(r.work.join("lock").is_dir());
    assert!(r.log().is_empty(), "{}", r.log());
}

/// Chaos BUG-04: every outcome line also goes to `<work>.result`, readable
/// after a lost connection, ending with BUDDY-CA-END once the script is
/// over; the lock goes with the work folder.
#[test]
fn the_result_file_has_every_line_and_the_end() {
    let r = run("resultfile", true, "02639f60.0", NEW);
    assert_eq!(r.status, 0, "{}", r.out);
    let result = fs::read_to_string(format!("{}.result", r.work.display())).unwrap();
    let said: Vec<&str> = r
        .out
        .lines()
        .filter(|l| l.starts_with("BUDDY-CA-"))
        .collect();
    assert_eq!(result.lines().collect::<Vec<_>>(), said);
    assert_eq!(said.last(), Some(&"BUDDY-CA-END"));
    assert!(result.contains("BUDDY-CA-DONE"));
    cleaned(&r);
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(format!("{}.result", r.work.display()))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o644);
}
