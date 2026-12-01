//! The phone's CA stores over ADB (SPEC 4.6):
//!
//! - the system store, readable by the shell (`/apex/com.android.conscrypt/
//!   cacerts` on Android 14+, else `/system/etc/security/cacerts`);
//! - the user store, `/data/misc/user/0/cacerts-added`: root only;
//! - adding a user CA: Android 11+ takes it only from Settings, so the file
//!   is copied to Download and Settings opened, the user taps through;
//! - removing one: Settings → Trusted credentials → User (opened for them);
//! - the system store with root, until the next restart: a tmpfs copy with
//!   the new file mounted over the store (and, on Android 14+, bound into
//!   zygote's and every app's mount namespace). Never on its own: gate A.

use std::time::Duration;

use buddy_adb::sync::Sync;
use buddy_adb::{AdbError, Cancel, Ctl, Result};
use buddy_device::{Cmd, Device, SHORT};

use crate::{Cert, parse, pem};

pub const APEX_STORE: &[u8] = b"/apex/com.android.conscrypt/cacerts";
pub const SYSTEM_STORE: &[u8] = b"/system/etc/security/cacerts";
pub const USER_STORE: &str = "/data/misc/user/0/cacerts-added";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub file: String,
    /// Parsed, or why not.
    pub cert: std::result::Result<Cert, String>,
}

fn entries_from(files: Vec<(String, Vec<u8>)>) -> Vec<Entry> {
    files
        .into_iter()
        .map(|(file, data)| {
            let cert = pem::certificates(&data)
                .into_iter()
                .next()
                .ok_or_else(|| "no certificate in the file".to_owned())
                .and_then(|d| parse(&d));
            Entry { file, cert }
        })
        .collect()
}

/// The system store (its folder, and its entries). A store that can't be
/// listed is an error (never shown as "no CAs"); a file that can't be read
/// is an entry saying so.
pub fn system(dev: &Device, cancel: &Cancel) -> Result<(String, Vec<Entry>)> {
    let ctl = Ctl::timeout(Duration::from_secs(60)).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut found: Option<(&[u8], Vec<buddy_adb::sync::DirEntry>)> = None;
    let mut errors = Vec::new();
    for dir in [APEX_STORE, SYSTEM_STORE] {
        match s.list(dir, 2000) {
            Ok(l) if !l.is_empty() => {
                found = Some((dir, l));
                break;
            }
            Ok(_) => {}
            Err(e) => {
                if matches!(e, AdbError::Cancelled) {
                    return Err(e);
                }
                errors.push(format!("{}: {e}", String::from_utf8_lossy(dir)));
            }
        }
        if !s.usable() {
            s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        }
    }
    let (store, list) = match found {
        Some(f) => f,
        // the platform store could not be read (an empty APEX folder or a
        // missing one is normal on older Android; the platform one is not)
        None if errors.iter().any(|e| e.starts_with("/system/")) => {
            return Err(AdbError::Fail(format!(
                "the system store could not be listed: {}",
                errors.join("; ")
            )));
        }
        None => (SYSTEM_STORE, Vec::new()),
    };
    let mut files = Vec::new();
    let mut unreadable = Vec::new();
    for e in list
        .iter()
        .filter(|e| e.stat.is_file() && e.stat.size <= pem::MAX_CERT as u64)
    {
        if !s.usable() {
            s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        }
        let mut data = Vec::new();
        let mut path = store.to_vec();
        path.push(b'/');
        path.extend_from_slice(&e.name);
        let name = String::from_utf8_lossy(&e.name).into_owned();
        match s.recv(&path, &mut data, &mut |_| {}) {
            Ok(_) => files.push((name, data)),
            Err(AdbError::Cancelled) => return Err(AdbError::Cancelled),
            Err(err) => unreadable.push(Entry {
                file: name,
                cert: Err(format!("could not be read: {err}")),
            }),
        }
    }
    files.sort();
    let mut entries = entries_from(files);
    entries.extend(unreadable);
    entries.sort_by(|a, b| a.file.cmp(&b.file));
    Ok((String::from_utf8_lossy(store).into_owned(), entries))
}

/// A user store file name: hex hash and a number (what Android writes).
fn store_name(n: &str) -> bool {
    n.len() <= 16
        && n.split_once('.').is_some_and(|(h, k)| {
            h.len() == 8
                && h.bytes().all(|c| c.is_ascii_hexdigit())
                && !k.is_empty()
                && k.bytes().all(|c| c.is_ascii_digit())
        })
}

/// The user store, through `su` (root only).
pub fn user(dev: &Device) -> Result<Vec<Entry>> {
    let ctl = Ctl::timeout(Duration::from_secs(20));
    if !has_root(dev)? {
        return Err(AdbError::Refused("the user store needs root".into()));
    }
    let ls = dev.run(
        &Cmd::new("su").lit("-c").arg(&format!("ls {USER_STORE}"))?,
        &ctl,
    )?;
    // (the folder only exists once a user CA was added)
    if ls.status != 0 {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for name in ls
        .stdout_text()
        .split_whitespace()
        .filter(|n| store_name(n))
        .take(500)
    {
        let o = dev.run_ok(
            &Cmd::new("su")
                .lit("-c")
                .arg(&format!("cat {USER_STORE}/{name}"))?,
            &ctl,
        )?;
        files.push((name.to_owned(), o.stdout));
    }
    Ok(entries_from(files))
}

/// Copies a CA to Download for Android's own installer and opens the
/// security settings (the user installs it there: "Encryption &
/// credentials" → "Install a certificate" → "CA certificate").
pub fn offer_user_install(dev: &Device, cert_der: &[u8], name: &str) -> Result<String> {
    let safe: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    let path = format!(
        "/sdcard/Download/{}.crt",
        if safe.is_empty() { "ca" } else { &safe }
    );
    let ctl = Ctl::timeout(Duration::from_secs(30));
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let p = pem::encode(cert_der);
    s.send(
        path.as_bytes(),
        0o644,
        buddy_adb::sync::now_mtime(),
        &mut p.as_bytes(),
        &mut |_| {},
    )?;
    s.quit();
    dev.run_ok(
        &Cmd::new("am")
            .lit("start")
            .lit("-a")
            .lit("android.settings.SECURITY_SETTINGS"),
        &Ctl::timeout(SHORT),
    )?;
    Ok(path)
}

/// Opens Settings → Trusted credentials (the user removes a CA there).
pub fn open_trusted_credentials(dev: &Device) -> Result<()> {
    dev.run_ok(
        &Cmd::new("am")
            .lit("start")
            .lit("-a")
            .lit("com.android.settings.TRUSTED_CREDENTIALS_USER"),
        &Ctl::timeout(SHORT),
    )?;
    Ok(())
}

/// The script that puts a CA into the system store until the next
/// restart (`overlay.sh` next to this file). Fixed text; its arguments are
/// the CA file and the work folder. It prepares the complete new store in
/// a staging tmpfs, checks the count, every file's checksum and every
/// SELinux label, and only then bind-mounts it over the store; any failure
/// after that is undone and the original store read back. Each outcome is
/// one `BUDDY-CA-*` line ([`overlay_outcome`]).
pub const OVERLAY_SCRIPT: &str = include_str!("overlay.sh");

/// What the overlay script did, as it read the store back.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Overlay {
    /// The new CA's file name (`<hash>.<n>`), or the name of the identical
    /// file that is already in the store ([`Overlay::already`]).
    pub file: String,
    /// The CA was in the store already, byte for byte: nothing changed.
    pub already: bool,
    /// Other CAs in the store with the same subject hash (they all stay).
    pub same_hash: Vec<String>,
    /// The folders that now show the new store, with their file count.
    pub active: Vec<(String, usize)>,
    /// The zygote processes (Android 14+) that see it.
    pub zygotes: usize,
    /// Running apps rebound, and those that keep the old store until
    /// they restart.
    pub apps_bound: usize,
    pub apps_missed: usize,
}

impl Overlay {
    pub fn describe(&self) -> String {
        if self.already {
            return format!(
                "this CA is in the system store already (as {}); nothing changed",
                self.file
            );
        }
        let mut t = format!("active until the next restart: {}", self.file);
        for (dir, n) in &self.active {
            t.push_str(&format!("; {dir} holds {n} CAs"));
        }
        if !self.same_hash.is_empty() {
            t.push_str(&format!(
                "; another CA has the same subject hash ({}) and stays as it is",
                self.same_hash.join(", ")
            ));
        }
        if self.zygotes > 0 {
            t.push_str(&format!(
                "; apps started from now on see it ({} zygote{}); {} running app{} rebound",
                self.zygotes,
                if self.zygotes == 1 { "" } else { "s" },
                self.apps_bound,
                if self.apps_bound == 1 { "" } else { "s" },
            ));
            if self.apps_missed > 0 {
                t.push_str(&format!(
                    ", {} keep the old store until they restart",
                    self.apps_missed
                ));
            }
        }
        t
    }
}

/// The overlay script's answer, read: what is true on the phone now.
/// `started`: whether the script ran at all.
pub fn overlay_outcome(stdout: &str, stderr: &str) -> std::result::Result<Overlay, String> {
    let mut o = Overlay::default();
    let mut started = false;
    let mut done = false;
    let clean = |t: &str| buddy_adb::text::clean_line(t, 300);
    for line in stdout.lines() {
        let Some(rest) = line.strip_prefix("BUDDY-CA-") else {
            continue;
        };
        let (key, val) = rest.split_once(' ').unwrap_or((rest, ""));
        match key {
            "START" => started = true,
            "UNCHANGED" => {
                return Err(format!("the system store was not changed: {}", clean(val)));
            }
            "ROLLED-BACK" => {
                return Err(format!(
                    "the change failed and was undone; the original system store is back (read back and checked): {}",
                    clean(val)
                ));
            }
            "UNKNOWN" => {
                return Err(format!(
                    "the change failed and could not be undone completely: {}. The system store may be changed — restart the phone to restore it",
                    clean(val)
                ));
            }
            "ALREADY" => {
                o.already = true;
                o.file = clean(val);
                return Ok(o);
            }
            "SAME-HASH" => o.same_hash = val.split_whitespace().map(clean).collect(),
            "ACTIVE" => {
                if let Some((dir, n)) = val.rsplit_once(' ')
                    && let Ok(n) = n.trim().parse()
                {
                    o.active.push((clean(dir), n));
                }
            }
            "ZYGOTE" => o.zygotes += 1,
            "APPS" => {
                let mut it = val.split_whitespace().map(|v| v.parse().unwrap_or(0));
                o.apps_bound = it.next().unwrap_or(0);
                o.apps_missed = it.next().unwrap_or(0);
            }
            "NEW" => o.file = clean(val),
            "DONE" => done = true,
            _ => {}
        }
    }
    if done && !o.file.is_empty() && !o.active.is_empty() {
        return Ok(o);
    }
    if !started {
        return Err(format!(
            "the system store was not changed: su did not run the script ({})",
            clean(&format!("{} {}", stdout.trim(), stderr.trim()))
        ));
    }
    Err(format!(
        "the script stopped without a result ({}). The system store may be changed — restart the phone to restore it",
        clean(stderr.trim())
    ))
}

/// Whether `su` gives root on this phone (asks su: the phone may ask).
pub fn has_root(dev: &Device) -> Result<bool> {
    let o = dev.run(
        &Cmd::new("su").lit("-c").lit("id -u"),
        &Ctl::timeout(Duration::from_secs(20)),
    )?;
    Ok(o.status == 0 && o.stdout_text().trim() == "0")
}

/// Puts `cert` into the system store until the next restart (root). The
/// caller has asked with the typed serial and checked the identity. The
/// script runs on even when the program quits or the phone disconnects, and
/// cleans up after itself; the answer says what is true on the phone - or,
/// when that can't be known (the connection lost while the script may run),
/// [`AdbError::Lost`]: never "not changed" (chaos BUG-04).
pub fn system_overlay(dev: &Device, cert: &Cert) -> Result<Overlay> {
    system_overlay_noting(dev, cert, &mut |_| {})
}

/// An overlay whose outcome is not known yet: its folder on the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    /// `/data/local/tmp/buddy-ca-<12 hex>` (its result file: `<work>.result`).
    pub work: String,
    /// The CA's file name in it (`<hash>.0`).
    pub ca_file: String,
}

/// As [`system_overlay`]; `pending` is told where it ran when the outcome
/// is not known yet, for [`overlay_check`] once the phone is back.
pub fn system_overlay_noting(
    dev: &Device,
    cert: &Cert,
    pending: &mut dyn FnMut(&Pending),
) -> Result<Overlay> {
    let work = format!(
        "/data/local/tmp/buddy-ca-{}",
        &buddy_adb::shell::marker()[..12]
    );
    let name = cert.android_name();
    let ctl = Ctl::timeout(Duration::from_secs(30));
    dev.run_ok(
        &Cmd::new("mkdir")
            .lit("-p")
            .lit("--")
            .path(work.as_bytes())?,
        &ctl,
    )?;
    let ca_path = format!("{work}/{name}");
    let script_path = format!("{work}/overlay.sh");
    let here = Pending {
        work: work.clone(),
        ca_file: name.clone(),
    };
    let pushed = (|| {
        let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        let now = buddy_adb::sync::now_mtime();
        // only the certificate itself (never bytes after it)
        let p = pem::encode(&cert.raw);
        s.send(
            ca_path.as_bytes(),
            0o644,
            now,
            &mut p.as_bytes(),
            &mut |_| {},
        )?;
        s.send(
            script_path.as_bytes(),
            0o700,
            now,
            &mut OVERLAY_SCRIPT.as_bytes(),
            &mut |_| {},
        )?;
        s.quit();
        Ok::<(), AdbError>(())
    })();
    if let Err(e) = pushed {
        // (no script ran yet: su was never asked)
        let _ = tidy(dev, &here);
        return Err(AdbError::Fail(format!(
            "the system store was not changed: {e}"
        )));
    }
    // (the paths are ours: letters, digits, '/', '-', '.')
    let out = dev.run(
        &Cmd::new("su")
            .lit("-c")
            .arg(&format!("sh {script_path} {ca_path} {work}"))?,
        &Ctl::timeout(Duration::from_secs(180)),
    );
    // the whole answer: what it says is what is true
    if let Ok(o) = &out {
        let stdout = o.stdout_text();
        if let Some(r) = finished(&stdout) {
            let _ = forget_result(dev, &work);
            return r;
        }
    }
    // no outcome in the answer (su refused, the connection lost, the
    // deadline): the phone-side lock and result file say what happened
    let r = overlay_check(dev, &here, Duration::from_secs(60));
    if let Err(AdbError::Lost(_)) = &r {
        pending(&here);
    }
    r
}

/// The outcome lines in `text`, if the script got to one.
fn finished(text: &str) -> Option<Result<Overlay>> {
    let final_line = text.lines().any(|l| {
        let k = l.strip_prefix("BUDDY-CA-").unwrap_or("");
        let k = k.split(' ').next().unwrap_or("");
        matches!(
            k,
            "UNCHANGED" | "ROLLED-BACK" | "UNKNOWN" | "ALREADY" | "DONE"
        )
    });
    final_line.then(|| overlay_outcome(text, "").map_err(AdbError::Fail))
}

/// What became of an overlay whose answer did not come: the script's
/// result file, else the work folder's lock. Waits up to `wait` for a
/// running script. A definite answer (done, not changed, undone) or
/// [`AdbError::Lost`] - "not changed" only when the lock was ours, so the
/// script never ran and never will.
pub fn overlay_check(dev: &Device, p: &Pending, wait: Duration) -> Result<Overlay> {
    let work = p.work.as_str();
    let until = std::time::Instant::now() + wait;
    let unknown = |why: &str| {
        AdbError::Lost(format!(
            "{why}. The system store may be changed - the result is read again when the phone is back; a restart of the phone restores the store"
        ))
    };
    let result = format!("{work}.result");
    loop {
        let r = dev.run(
            &Cmd::new("cat").lit("--").path(result.as_bytes())?,
            &Ctl::timeout(SHORT),
        );
        match r {
            Err(e) => return Err(unknown(&format!("no answer from the phone ({e})"))),
            Ok(o) if o.status == 0 => {
                let text = o.stdout_text();
                if let Some(r) = finished(&text) {
                    let _ = forget_result(dev, work);
                    return r;
                }
                if text.lines().any(|l| l == "BUDDY-CA-END") {
                    // over, without its outcome line (killed hard)
                    let _ = forget_result(dev, work);
                    return Err(unknown("the script stopped without a result"));
                }
            }
            Ok(_) => {
                // no result file: take the lock - if it is ours, the
                // script never started and will not (it checks it first)
                match dev.run(
                    &Cmd::new("mkdir")
                        .lit("--")
                        .path(format!("{work}/lock").as_bytes())?,
                    &Ctl::timeout(SHORT),
                ) {
                    Ok(o) if o.status == 0 => {
                        let _ = tidy(dev, p);
                        return Err(AdbError::Fail(
                            "the system store was not changed: su did not run the script (refused, or no answer)".into(),
                        ));
                    }
                    Ok(_) => {}
                    Err(e) => return Err(unknown(&format!("no answer from the phone ({e})"))),
                }
                // the lock is the script's: it is starting
            }
        }
        if std::time::Instant::now() >= until {
            return Err(unknown("the script is still running on the phone"));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Removes what the program put into the work folder - only while it holds
/// the folder's lock (taken by [`overlay_check`]) or before su was asked.
/// Never `rm -r`.
fn tidy(dev: &Device, p: &Pending) -> Result<()> {
    let work = &p.work;
    let _ = dev.run(
        &Cmd::new("rm")
            .lit("-f")
            .lit("--")
            .path(format!("{work}/overlay.sh").as_bytes())?
            .path(format!("{work}/{}", p.ca_file).as_bytes())?
            .path(format!("{work}.result").as_bytes())?,
        &Ctl::timeout(SHORT),
    );
    let _ = dev.run(
        &Cmd::new("rmdir")
            .lit("--")
            .path(format!("{work}/lock").as_bytes())?,
        &Ctl::timeout(SHORT),
    );
    let _ = dev.run(
        &Cmd::new("rmdir").lit("--").path(work.as_bytes())?,
        &Ctl::timeout(SHORT),
    );
    Ok(())
}

/// The leftovers of an overlay on a phone restarted since (a restart ends
/// the script and every mount): removed, the lock included.
pub fn overlay_forget(dev: &Device, p: &Pending) -> Result<()> {
    tidy(dev, p)
}

/// The result file, read: gone.
fn forget_result(dev: &Device, work: &str) -> Result<()> {
    dev.run(
        &Cmd::new("rm")
            .lit("-f")
            .lit("--")
            .path(format!("{work}.result").as_bytes())?,
        &Ctl::timeout(SHORT),
    )
    .map(|_| ())
}
