//! RCS chats from Google Messages' own database, on a rooted phone only,
//! read-only and only on the user's click (docs/MESSAGES.md, "RCS chats").
//!
//! Google Messages keeps RCS chats in `bugle_db`, in its private folder;
//! Android's SMS store (what the companion reads) never has them. With
//! root, a copy is read:
//!
//! 1. `su -c` copies `bugle_db` and its write-ahead log `bugle_db-wal`
//!    (the newest messages may be only there) into a folder of its own
//!    under `/data/local/tmp` (made with umask 077, then given to the shell
//!    user so `adb` can pull it: no app can read it); Google Messages' own
//!    files are only read (`cp`), never written, locked or moved;
//! 2. the two files are pulled into a private temporary folder here (0700);
//! 3. the folder on the phone is deleted (as the shell user, and with
//!    `su` if that is not enough) - also when anything went wrong;
//! 4. the copy is read here (crates/buddy-messages: sqlite, bugle) and the
//!    local folder deleted; what was read is never logged, and kept only
//!    sealed in the local cache when that is on (docs/CACHE.md).
//!
//! The copy is of a database in use: the database file and its log are
//! copied by one command, milliseconds apart; a copy that does not read
//! is made once more.

use std::path::{Path, PathBuf};
use std::time::Duration;

use buddy_adb::{Cancel, Ctl};
use buddy_device::packages::Root;
use buddy_device::{Cmd, Device};
use buddy_messages::bugle::{self, Bugle};

/// Google Messages and where it keeps its database (the primary user's).
pub const PACKAGE: &str = "com.google.android.apps.messaging";
pub const DB_DIR: &str = "/data/data/com.google.android.apps.messaging/databases";
pub const DB: &str = "bugle_db";

/// The folders on the phone and here are named `axross-rcs-<16 hex>`.
const PREFIX: &str = "axross-rcs-";
const PHONE_TMP: &str = "/data/local/tmp";

/// What the user is told before the copy is made (the button's question).
pub const NOTICE: &str = "Reads Google Messages' own database (bugle_db) through root: a copy is made on the phone with su, pulled to this computer, read here and deleted - on the phone and here. Your RCS chats, SMS and MMS are then shown read-only in this tab; the copy itself is not kept. What was read is kept only in buddy's encrypted local cache (when it is on and privacy mode is off - Settings → Privacy and messages → Local cache), nothing is written to Google Messages. The phone may ask to grant root (Magisk) - allow it once.";

/// A random name for this copy's folders (unguessable: another app can't
/// prepare a folder of the same name), held while it is in use so a sweep
/// of leftovers never takes it (buddy_device::files::TmpHold).
// gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
fn name() -> buddy_device::files::TmpHold {
    buddy_device::files::TmpHold::new(&buddy_device::files::private_copy_name(PREFIX))
}

/// The command `su -c` runs: the copy into `dir` (umask 077: only root can
/// read it until it is given to the shell user). The log is optional: a
/// database that has none (checkpointed, closed) is complete in itself.
pub fn copy_script(dir: &str) -> String {
    format!(
        "umask 077 && mkdir {dir} && cp {DB_DIR}/{DB} {dir}/db && cp {DB_DIR}/{DB}-wal {dir}/wal ; chown -R 2000:2000 {dir}"
    )
}

/// The phone's folder of this copy, deleted on drop (as the shell user,
/// then with su).
struct PhoneDir<'a> {
    dev: &'a Device,
    path: String,
    how: Root,
}

impl Drop for PhoneDir<'_> {
    // gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
    fn drop(&mut self) {
        // (a clean-up the job's cancel does not stop: a quit or a stopped
        // read must still delete the copy - review 0.2.0 privacy M3; what a
        // cut cable leaves, the next connect or root read sweeps)
        let ctl = Ctl::cleanup(Duration::from_secs(10));
        let gone = Cmd::new("rm")
            .lit("-rf")
            .arg(&self.path)
            .ok()
            .and_then(|c| self.dev.run(&c, &ctl).ok())
            .is_some_and(|o| o.status == 0);
        if !gone && let Ok(c) = as_root(self.how, &format!("rm -rf {}", self.path)) {
            let _ = self.dev.run(&c, &ctl);
        }
    }
}

/// The local folder of this copy (0700 on unix), deleted on drop.
struct LocalDir(PathBuf);

impl LocalDir {
    // gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
    fn new(name: &str) -> std::io::Result<LocalDir> {
        let p = std::env::temp_dir().join(name);
        // (0700 where the mode means something; Windows' temporary folder
        // is the user's own)
        #[cfg(unix)]
        let b = {
            let mut b = std::fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b
        };
        #[cfg(not(unix))]
        let b = std::fs::DirBuilder::new();
        b.create(&p)?;
        Ok(LocalDir(p))
    }
}

impl Drop for LocalDir {
    // gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One file from the phone into `to` (false: the phone has none).
// gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
fn pull(dev: &Device, remote: &str, to: &Path, cancel: &Cancel) -> Result<bool, String> {
    let ctl = Ctl::timeout(Duration::from_secs(600)).with_cancel(cancel);
    let mut s = buddy_adb::sync::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)
        .map_err(|e| format!("the copy can't be pulled: {e}"))?;
    if s.stat(remote.as_bytes())
        .map_err(|e| format!("the copy can't be pulled: {e}"))?
        .is_none()
    {
        return Ok(false);
    }
    let mut f =
        std::fs::File::create(to).map_err(|e| format!("the copy can't be written here: {e}"))?;
    s.recv(remote.as_bytes(), &mut f, &mut |_| {})
        .map_err(|e| format!("the copy can't be pulled: {e}"))?;
    Ok(true)
}

/// How the phone gives root: adbd itself (a userdebug build: a plain
/// `sh -c`), or `su` (Magisk may ask on the phone); None: no root.
// gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
pub fn root(dev: &Device) -> Result<Option<Root>, String> {
    match buddy_device::packages::detect_root(dev) {
        Ok(Root::No) => Ok(None),
        Ok(r) => Ok(Some(r)),
        Err(e) => Err(format!("root can't be asked: {e}")),
    }
}

/// A command line run as root, the way this phone gives it.
fn as_root(how: Root, script: &str) -> Result<Cmd, String> {
    let shell = if how == Root::Adbd { "sh" } else { "su" };
    Cmd::new(shell)
        .lit("-c")
        .arg(script)
        .map_err(|e| e.to_string())
}

/// One copy: made, pulled, deleted on the phone, read, deleted here.
// gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
fn once(dev: &Device, how: Root, cancel: &Cancel) -> Result<Bugle, String> {
    let hold = name();
    let n = hold.name().to_owned();
    // (what an earlier read left - a cut cable, a crash - goes first, with
    // the root this read asks for anyway: a copy root still owns too)
    sweep_leftovers(dev, how, cancel);
    let phone = PhoneDir {
        dev,
        path: format!("{PHONE_TMP}/{n}"),
        how,
    };
    let ctl = Ctl::timeout(Duration::from_secs(120)).with_cancel(cancel);
    let out = dev
        .run(&as_root(how, &copy_script(&phone.path))?, &ctl)
        .map_err(|e| format!("the copy can't be made: {e}"))?;
    let local = LocalDir::new(&n).map_err(|e| format!("no private folder here: {e}"))?;
    let db = local.0.join("db");
    let wal = local.0.join("wal");
    if !pull(dev, &format!("{}/db", phone.path), &db, cancel)? {
        // (su refused, or no Google Messages: what the shell said, cut -
        // it names paths, never content)
        let said: String = String::from_utf8_lossy(&out.stderr)
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        return Err(if said.contains("No such file") {
            "Google Messages' database is not on this phone (is Google Messages installed and opened once?)".into()
        } else if said.is_empty() {
            "the copy was not made (root refused?)".into()
        } else {
            format!("the copy was not made: {said}")
        });
    }
    let has_wal = pull(dev, &format!("{}/wal", phone.path), &wal, cancel)?;
    // (the phone's copy goes before the reading here)
    drop(phone);
    if cancel.is_cancelled() {
        return Err("stopped".into());
    }
    // (a copy that does not read: the database changed while it was
    // copied - marked, so it is made once more)
    bugle::read(&db, has_wal.then_some(wal.as_path())).map_err(|e| format!("{AGAIN}{e}"))
}

/// This program's private copies an earlier read left on the phone, removed
/// as root (best effort: names checked by buddy_device::files).
// gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
pub fn sweep_leftovers(dev: &Device, how: Root, cancel: &Cancel) {
    let Ok(left) = buddy_device::files::private_leftovers(dev, cancel) else {
        return;
    };
    if let Some(script) = buddy_device::files::private_leftovers_script(&left)
        && let Ok(c) = as_root(how, &script)
    {
        let _ = dev.run(
            &c,
            &Ctl::timeout(Duration::from_secs(20)).with_cancel(cancel),
        );
    }
}

/// This program's local copies a killed process left in the temporary
/// folder (`axross-rcs-*` older than an hour: a kill skips `Drop`), removed
/// at the start.
// gui-worker: called from the startup job
pub fn sweep_local_leftovers() {
    let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for e in rd.flatten() {
        let n = e.file_name();
        if buddy_device::files::is_private_copy(n.as_encoded_bytes())
            && n.to_string_lossy().starts_with(PREFIX)
            && e.file_type().is_ok_and(|t| t.is_dir())
            && e.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > 3600))
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The mark of an error a second copy may not have.
const AGAIN: &str = "the copy could not be read: ";

/// Reads Google Messages' database through root (the module's steps); a
/// copy that does not read is made once more.
// gui-worker: the root read runs on a job of its own (messages.rs, read_rcs)
pub fn read_google_messages(dev: &Device, cancel: &Cancel) -> Result<Bugle, String> {
    let Some(how) = root(dev)? else {
        return Err("this phone gives no root (su): Google Messages' database can't be read. Without root: the companion's chat copy keeps new chats from their notifications.".into());
    };
    match once(dev, how, cancel) {
        // (only a copy that did not read is made again: never a second
        // root question for a refusal)
        Err(e) if e.starts_with(AGAIN) && !cancel.is_cancelled() => once(dev, how, cancel),
        r => r,
    }
}

/// The Backup tab's export of RCS chats (`crate::export::RCS_SOURCE`,
/// behind the export's own opt-in): Google Messages' database read through
/// root, as above, and its RCS messages as the export's messages - only
/// those: its SMS and MMS are Android's store's, which the companion
/// exports already. RCS has no box of its own in the XML: a chat is an SMS,
/// or an MMS when it carried attachments (named in its text; their files
/// stay in Google Messages' folders, not copied). Ids and conversations not
/// in Android's store are moved past the store's (from 2^40).
// gui-worker: the export's job
pub fn export_rcs(dev: &Device, cancel: &Cancel) -> Result<Vec<crate::export::ExMessage>, String> {
    let b = read_google_messages(dev, cancel)?;
    Ok(rcs_messages(&b))
}

/// The RCS messages of a read database, as the export's messages.
pub fn rcs_messages(b: &Bugle) -> Vec<crate::export::ExMessage> {
    use crate::export::{ExMessage, MsgKind};
    use buddy_messages::model::Attachment;
    const APART: u64 = 1 << 40;
    let mut out = Vec::new();
    for t in &b.threads {
        let thread_id = if t.sms_thread_id != 0 {
            t.sms_thread_id
        } else {
            APART + t.thread.id
        };
        for m in b.messages(t.thread.id) {
            if m.kind != "rcs" {
                continue;
            }
            let mut body = m.body.clone();
            for a in &m.attachments {
                let what = match a {
                    Attachment::Picture => "picture".to_owned(),
                    Attachment::Video => "video".to_owned(),
                    Attachment::Audio => "audio".to_owned(),
                    Attachment::File(n) if n.is_empty() => "file".to_owned(),
                    Attachment::File(n) => n.clone(),
                };
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(&format!("[{what}]"));
            }
            let kind = if m.attachments.is_empty() {
                MsgKind::Sms
            } else {
                MsgKind::Mms
            };
            let role = if m.folder == "inbox" { "from" } else { "to" };
            out.push(ExMessage {
                kind,
                id: APART + m.id,
                thread_id,
                address: m.address.clone(),
                addrs: match kind {
                    MsgKind::Mms => vec![(m.address.clone(), role.to_owned())],
                    MsgKind::Sms => Vec::new(),
                },
                date: m.date,
                date_sent: 0,
                folder: m.folder.clone(),
                read: true,
                seen: true,
                status: m.status.clone(),
                body,
                subject: None,
                sub_id: -1,
                locked: false,
                m_type: None,
                parts: Vec::new(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The export takes only the RCS messages (the store's SMS and MMS
    /// come from the companion), apart from the store's ids.
    #[test]
    fn the_export_takes_the_rcs_messages_only() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/buddy-messages/tests/data/bugle_synthetic.db");
        let b = bugle::read(&data, None).unwrap();
        let rcs: u64 = b.threads.iter().map(|t| t.rcs).sum();
        let ex = rcs_messages(&b);
        assert!(rcs > 0);
        assert_eq!(ex.len() as u64, rcs);
        assert!(ex.iter().all(|m| m.id >= 1 << 40 && m.parts.is_empty()));
    }

    #[test]
    fn the_copy_only_reads_google_messages_files() {
        let s = copy_script("/data/local/tmp/axross-rcs-0011223344556677");
        assert!(
            s.starts_with("umask 077 && mkdir /data/local/tmp/axross-rcs-0011223344556677 && ")
        );
        // (cp from the app's folder, nothing else touches it)
        for w in s.split(' ').filter(|w| w.contains(DB_DIR)) {
            assert!(
                s.contains(&format!("cp {w} ")),
                "only ever copied from: {w}"
            );
        }
        for bad in ["rm ", "mv ", "sqlite3", ">", "am ", "pm ", "force-stop"] {
            assert!(!s.contains(bad), "{bad}");
        }
        assert!(name().name().starts_with(PREFIX));
        assert_eq!(name().name().len(), PREFIX.len() + 16);
    }
}
