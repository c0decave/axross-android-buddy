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

/// The system store (its folder, and its entries).
pub fn system(dev: &Device, cancel: &Cancel) -> Result<(String, Vec<Entry>)> {
    let ctl = Ctl::timeout(Duration::from_secs(60)).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let mut store = SYSTEM_STORE;
    let mut list = Vec::new();
    for dir in [APEX_STORE, SYSTEM_STORE] {
        if let Ok(l) = s.list(dir, 2000)
            && !l.is_empty()
        {
            store = dir;
            list = l;
            break;
        }
        if !s.usable() {
            s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
        }
    }
    let mut files = Vec::new();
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
        if s.recv(&path, &mut data, &mut |_| {}).is_ok() {
            files.push((String::from_utf8_lossy(&e.name).into_owned(), data));
        }
    }
    files.sort();
    Ok((
        String::from_utf8_lossy(store).into_owned(),
        entries_from(files),
    ))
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
    let ls = dev.run(
        &Cmd::new("su").lit("-c").arg(&format!("ls {USER_STORE}"))?,
        &ctl,
    )?;
    if ls.status != 0 {
        return Err(AdbError::Refused("the user store needs root".into()));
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
    s.send(path.as_bytes(), 0o644, 0, &mut p.as_bytes(), &mut |_| {})?;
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
/// restart. Fixed text; its arguments are the CA file and the work folder.
pub const OVERLAY_SCRIPT: &str = r#"set -e
CA="$1"; T="$2"
D=/system/etc/security/cacerts
A=/apex/com.android.conscrypt/cacerts
[ -d "$A" ] && [ -n "$(ls "$A" 2>/dev/null)" ] && SRC="$A" || SRC="$D"
rm -rf "$T/store"; mkdir -p "$T/store"
cp "$SRC"/* "$T/store"/
cp "$CA" "$T/store"/
chmod 644 "$T/store"/*
chcon u:object_r:system_file:s0 "$T/store"/* 2>/dev/null || true
mount -t tmpfs tmpfs "$D"
cp "$T/store"/* "$D"/
chmod 644 "$D"/*
chcon u:object_r:system_file:s0 "$D"/* 2>/dev/null || true
if [ "$SRC" = "$A" ]; then
  mount --bind "$D" "$A"
  for z in $(pidof zygote zygote64); do
    nsenter --mount=/proc/$z/ns/mnt -- mount --bind "$D" "$A" || true
    for p in $(ps -o PID= -P $z); do
      nsenter --mount=/proc/$p/ns/mnt -- mount --bind "$D" "$A" 2>/dev/null || true
    done
  done
fi
echo BUDDY-CA-DONE
"#;

/// Puts `cert` into the system store until the next restart (root). The
/// caller has asked with the typed serial and checked the identity.
pub fn system_overlay(dev: &Device, cert_der: &[u8], cert: &Cert) -> Result<()> {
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
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)?;
    let ca_path = format!("{work}/{name}");
    let script_path = format!("{work}/overlay.sh");
    let p = pem::encode(cert_der);
    s.send(ca_path.as_bytes(), 0o644, 0, &mut p.as_bytes(), &mut |_| {})?;
    s.send(
        script_path.as_bytes(),
        0o700,
        0,
        &mut OVERLAY_SCRIPT.as_bytes(),
        &mut |_| {},
    )?;
    s.quit();
    // (the paths are ours: letters, digits, '/', '-', '.')
    let out = dev.run(
        &Cmd::new("su")
            .lit("-c")
            .arg(&format!("sh {script_path} {ca_path} {work}"))?,
        &Ctl::timeout(Duration::from_secs(120)),
    )?;
    let _ = dev.run(
        &Cmd::new("rm").lit("-rf").lit("--").path(work.as_bytes())?,
        &Ctl::timeout(SHORT),
    );
    if out.status != 0 || !out.stdout_text().contains("BUDDY-CA-DONE") {
        return Err(AdbError::Fail(format!(
            "the system store was not changed: {}",
            buddy_adb::text::clean_line(&String::from_utf8_lossy(&out.stderr), 300)
        )));
    }
    Ok(())
}
