//! The fake phone: files (byte paths), properties, packages, a log, and
//! switches for the hostile tests.

use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Dir {
        mode: u32,
        mtime: u32,
    },
    File {
        data: Vec<u8>,
        mode: u32,
        mtime: u32,
    },
    Symlink {
        target: Vec<u8>,
    },
}

impl Node {
    pub fn dir() -> Node {
        Node::Dir {
            mode: 0o771,
            mtime: 1_700_000_000,
        }
    }
    pub fn file(data: &[u8]) -> Node {
        Node::File {
            data: data.to_vec(),
            mode: 0o660,
            mtime: 1_700_000_000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FakePackage {
    pub name: String,
    pub path: String,
    pub version_code: u64,
    pub uid: u32,
    pub system: bool,
    pub disabled: bool,
    pub version_name: String,
    /// Runtime permissions: (name, granted).
    pub runtime: Vec<(String, bool)>,
}

#[derive(Clone, Debug)]
pub struct FakeLog {
    pub prio: u8,
    pub tag: String,
    pub msg: String,
    pub pid: i32,
}

/// A test's look at each shell command: before it runs (`false`) and after
/// its effect, its status not sent yet (`true`). A cut made there lands where
/// it says on every machine; a thread polling `commands` is late on a loaded
/// one. Called without the phone's lock.
#[derive(Clone)]
pub struct Hook(std::sync::Arc<HookFn>);

/// A command line and whether it has run.
type HookFn = dyn Fn(&str, bool) + Send + Sync;

impl Hook {
    pub fn new(f: impl Fn(&str, bool) + Send + Sync + 'static) -> Hook {
        Hook(std::sync::Arc::new(f))
    }

    pub(crate) fn call(&self, command: &str, ran: bool) {
        (self.0)(command, ran)
    }
}

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hook")
    }
}

#[derive(Clone, Debug)]
pub struct Phone {
    /// See [`Hook`].
    pub hook: Option<Hook>,
    /// What `devices-l` says about the transport: `Some(true)` prints a
    /// `usb:` field (a cable), `Some(false)` none (a network transport);
    /// None: by the serial's shape, as the real server's transports are.
    pub usb: Option<bool>,
    pub product: String,
    pub model: String,
    pub device: String,
    pub features: String,
    pub shell_v2: bool,
    pub files: BTreeMap<Vec<u8>, Node>,
    pub props: BTreeMap<String, String>,
    pub packages: Vec<FakePackage>,
    pub log: Vec<FakeLog>,
    /// Logcat never ends and writes as fast as it can.
    pub log_flood: bool,
    /// Every shell command waits this long first.
    pub shell_delay_ms: u64,
    /// Every sync request waits this long first (a phone over USB 2: a few
    /// ms a round trip).
    pub sync_delay_us: u64,
    pub boot_id: String,
    pub screencap: Vec<u8>,
    /// The phone-audio helper (crate::audio).
    pub audio: crate::audio::FakeAudio,
    /// A bench screen (examples/bench_stream.rs): `screencap` and the
    /// companion's stream give its numbered pictures instead.
    pub bench: Option<std::sync::Arc<crate::screen::BenchScreen>>,
    /// The ADB fast mode's helper (crate::mirror).
    pub mirror: crate::mirror::FakeMirror,
    pub reboots: Vec<String>,
    /// Commands run (as the fake parsed them, words joined by spaces).
    pub commands: Vec<String>,
    /// Each command whose first word is named here takes this long (`input`
    /// starts a Java program on a real phone: some 100-500 ms; `dumpsys
    /// window` reads every window) - the typing tests' latency.
    pub cmd_delay_ms: BTreeMap<String, u64>,
    /// Every `input` command as it was done: when, its words.
    pub input_log: Vec<(std::time::Instant, String)>,
    pub installed: Vec<Vec<u8>>,
    /// An install through `-S` replaces the companion this relay belongs to:
    /// Android kills the app, its relay with it, before `pm` answers.
    pub replaced_kills: Option<crate::relay::FakeRelay>,
    pub abstract_sockets: BTreeSet<String>,
    /// Whether `su` gives root.
    pub su: bool,
    /// The scripts run with `su -c` (buddy's RCS copy), as given.
    pub su_scripts: Vec<String>,
    /// SELinux labels `stat -c %C` says (else `u:object_r:fake_file:s0`);
    /// `chcon` sets them.
    pub labels: HashMap<Vec<u8>, String>,
    /// `chcon -- <label> <path>` as run, in order.
    pub chcons: Vec<(String, Vec<u8>)>,
    /// Hard links `stat -c %h` says (else 1).
    pub nlinks: HashMap<Vec<u8>, u64>,
    /// The shell user can't search the folders only root writes in: the
    /// sync service's stat of a path there says nothing (v1: mode 0) or
    /// "permission denied" (v2), as on a phone.
    pub root_dirs_blind: bool,
    /// Places the shell user can't look into (DAC or SELinux, as `/efs`):
    /// its `readlink -f` of a path that leads there says nothing and
    /// fails; root's (`su -c`) says the place.
    pub shell_blind: Vec<Vec<u8>>,
    /// chown, chmod and chcon as run, in order ("chown 0:0 <path>").
    pub perm_ops: Vec<String>,
    /// `su -c <script>` runs the script (the boot-and-root tests' rooted
    /// phone); otherwise it answers as before (`ls` and "0").
    pub root_shell: bool,
    /// In sideload mode: what `sideload-host` gets.
    pub sideload: Option<FakeSideload>,
    /// `settings get secure android_id` (each phone made has its own).
    pub android_id: String,
    /// `settings get secure android_id` answers "null" this many times
    /// first (a busy phone, system_server restarting).
    pub android_id_glitches: u32,
    /// How many times `settings get secure android_id` was asked.
    pub android_id_reads: u32,
    /// `settings ... global stay_on_while_plugged_in` (svc power stayon).
    pub stay_on: String,
    /// `am get-current-user` fails (an old or odd phone).
    pub no_current_user: bool,
    /// What `am get-current-user` answers (the user in front).
    pub current_user: u32,
    /// Symlinks for `readlink -f` (a path, what it leads to).
    pub links: Vec<(Vec<u8>, Vec<u8>)>,
    /// Bind mounts: a path that is another one's folder, though no link
    /// leads there (`readlink -f` gives it back unchanged; `stat -L -c
    /// %d:%i` gives the other's identity) - as `/mnt/user/0/emulated/0`
    /// is the storage on Android 11+.
    pub binds: Vec<(Vec<u8>, Vec<u8>)>,
    /// No `stat -c` (Android 5's toolbox): "stat: not found".
    pub no_stat: bool,
    /// Names are found in any ASCII case (the shared storage: sdcardfs, or
    /// casefolded ext4 under FUSE, which folds more): a lookup of
    /// `photo.jpg` finds `photo.JPG`, and `mv -n` onto it skips.
    pub casefold: bool,
    /// Install sessions: id -> the APKs written.
    pub sessions: std::collections::BTreeMap<u64, Vec<Vec<u8>>>,
    /// The axross companion, installed (revision 3).
    pub companion: Option<crate::FakeCompanion>,
    /// `dumpsys <service>`'s text, where a phone has its own (else the
    /// fake's built-in answer).
    pub dumpsys: BTreeMap<String, String>,
    /// Every file written on the phone (`cp`, a sync SEND) gets its first
    /// byte changed: a copy that a verification must catch.
    pub corrupt: bool,
    /// `pm install <path>` and `install-write <path>` read only files under
    /// /data/local/tmp (SELinux keeps system_server out of the shared
    /// storage on many phones).
    pub pm_reads_tmp_only: bool,
    /// Permissions `pm grant` refuses as hard restricted (the app was not
    /// installed over ADB, Android 10 and later).
    pub hard_restricted: Vec<String>,
    /// `sync:` connections open now, and the most open at once (whether
    /// lanes really ran side by side: a count, never a stopwatch).
    pub sync_open: usize,
    pub sync_peak: usize,
    /// Its Wi-Fi IPv4 address (`ip -f inet addr show wlan0`, `ip route`),
    /// None with Wi-Fi off.
    pub wifi_ip: Option<String>,
    /// The Wi-Fi signal `cmd wifi status` says (dBm).
    pub rssi: Option<i32>,
    /// The lock screen (None: `input` is only recorded, as before).
    pub keyguard: Option<crate::FakeKeyguard>,
    /// `installerPackageName` of apps installed by a store (package ->
    /// installer), as `dumpsys package` says.
    pub installers: BTreeMap<String, String>,
    /// `firstInstallTime` of an app, in the phone's local time as
    /// `dumpsys package` prints it (`2026-12-25 10:00:00`); an app installed
    /// while the fake runs gets the time of its install (the fake's local
    /// time is UTC), any other the year 2020. A test may set one.
    pub install_times: BTreeMap<String, String>,
    /// `settings get secure <name>`'s answers beyond the defaults.
    pub secure_settings: BTreeMap<String, String>,
    /// The modem behind `/dev/umts_router` (crate::modem), when it has one.
    pub modem: Option<crate::FakeModem>,
    /// The devinfo partition's 8192 bytes, read by `su` (crate::modem).
    pub devinfo: Option<Vec<u8>>,
    /// No `sha256sum` on the path (toybox's still there).
    pub no_sha256sum: bool,
    /// No toybox (with `no_sha256sum`: no hash on the phone at all).
    pub no_toybox: bool,
    /// No `find` (Android 5 and older): "find: not found", status 127 -
    /// the quick search lists with `ls -R` then.
    pub no_find: bool,
    /// The names `find` and `ls -R` gave so far (how many: a search's
    /// limit must stop reading).
    pub find_names: usize,
    /// A SEND's connection dropped once it has this many bytes (once: a
    /// connection's hiccup in the middle of a file).
    pub break_send_at: Option<usize>,
    /// A SEND waits this long (ms) once it has this many bytes (once: a
    /// window to pull the cable in the middle of a file).
    pub stall_send_at: Option<(usize, u64)>,
    /// A RECV waits this long (ms) once it has sent this many bytes (once).
    pub stall_recv_at: Option<(usize, u64)>,
    /// A RECV of one of these paths fails (listed, but not readable).
    pub recv_fails: Vec<Vec<u8>>,
    /// Every `pm install` refused with this reason ("Failure [...]").
    pub install_fails: Option<String>,
    /// The apps the package manager keeps from test APKs (0.2.2,
    /// crate::apk): their signer, users and APK files.
    pub apps: BTreeMap<String, crate::apk::FakeApp>,
    /// Installs of test APKs so far (their folder's number).
    pub app_installs: u32,
    /// An old package manager: an installed app is replaced only with `-r`.
    pub pm_needs_replace: bool,
    /// `-d` refused as on a phone that is not debuggable.
    pub downgrade_refused: bool,
    /// The uninstalls of kept apps (name and user), in order.
    pub uninstalls: Vec<String>,
    /// `pm uninstall` of these packages answers a failure (and changes
    /// nothing): an uninstall that fails, in a batch of several.
    pub uninstall_fails: BTreeSet<String>,
    /// The next this many `pm list packages -3 -i` reads end with status 1
    /// and a cut-off list.
    pub list_fails: u32,
    /// The next this many `pm list packages -3 -i` reads answer with status
    /// 0 and only the first line (a list cut short).
    pub list_cuts: u32,
    /// Each `pm uninstall` takes this long (ms): a batch cancelled while
    /// it runs.
    pub uninstall_delay_ms: u64,
    /// `pm uninstall`'s answer lost: the connection ends with none (here
    /// before the uninstall - the buddy cannot tell either way).
    pub uninstall_lost: bool,
    /// `input` (taps, keys, text over ADB) fails with an error.
    pub input_fails: bool,
    /// `sha256sum` lies for every path that contains one of these.
    pub sha_lies_containing: Vec<Vec<u8>>,
    /// An install session's `-r` and `-d`.
    pub session_flags: BTreeMap<u64, (bool, bool)>,
    /// `dd` reads (the install's check reads an APK in place).
    pub dd_reads: usize,
    /// The quick switches' settings, the screen-off helper, bug reports
    /// (crate::tools).
    pub tools: crate::tools::FakeTools,
    /// The clipboard the helper axross-adb-clipboard reads.
    pub clip: crate::clipboard::FakeClip,
    /// The interactive shells with a PTY (crate::pty, 0.3.0).
    pub pty: crate::pty::FakePty,
    /// The call log as `content query --uri content://call_log/calls`
    /// gives it to the shell.
    pub call_log: Vec<FakeCall>,
    /// The shell may not read the call log (Android 11 and older):
    /// "Permission Denial".
    pub call_log_denied: bool,
    /// The media store's makers of Download files (display name, owner
    /// package; None: NULL), as `content query --uri
    /// content://media/external/downloads` gives them. A
    /// `magisk_patched*` file of Download not named here has a NULL owner.
    pub media_owners: Vec<(String, Option<String>)>,
    /// `sha256sum` gives a wrong digest for these paths (a copy that a
    /// verification must refuse).
    pub sha_lies: BTreeSet<Vec<u8>>,
    /// The time between a check and a start (crate::companion's
    /// `swap_at_hash`): a file changed - or gone, None - just before its
    /// n-th `sha256sum`.
    pub swap_at_hash: Option<crate::companion::SwapAt>,
    /// Each ADB helper's start: (its main class, its CLASSPATH).
    pub helper_runs: Vec<(String, String)>,
    /// `sha256sum` of these paths hashes these bytes instead of the file's
    /// (a file that changed after it was hashed: what is read back differs).
    pub sha_as: BTreeMap<Vec<u8>, Vec<u8>>,
    /// The protocol a helper started from a companion APK speaks (its
    /// HELLO, display's READY): 1, or another - a newer companion's.
    pub apk_helper_protocol: u16,
    /// The CPU cores `/proc/stat`, `ps` and the cpufreq files show
    /// (crate::health).
    pub cpus: u16,
    /// Reads of `/proc/stat`, `ps` and the CPU frequencies so far: each
    /// shows more CPU time than the last.
    pub health_reads: u64,
    /// What `df` prints, where a phone has its own (else the fake's).
    pub df: Option<String>,
    /// Folders only root may write in (a system folder, a read-only file
    /// system): the shell user's sync SEND, `mv`, `cp`, `touch` and `rm`
    /// of a name in them fail with "Permission denied"; a script run with
    /// `su -c` on a [`Phone::root_shell`] phone may (the editor's tests).
    pub root_dirs: Vec<Vec<u8>>,
}

/// One call of the fake's call log (the provider's columns).
#[derive(Clone, Debug, Default)]
pub struct FakeCall {
    pub id: u64,
    pub number: Option<String>,
    pub name: Option<String>,
    /// CallLog.Calls.TYPE (1 in, 2 out, 3 missed, 5 rejected, 6 blocked).
    pub kind: i64,
    pub date: u64,
    pub duration: u64,
    /// The phone account (often a SIM's ICCID).
    pub account: Option<String>,
    pub video: bool,
}

/// A phone in recovery's "Apply update from ADB".
#[derive(Clone, Debug, Default)]
pub struct FakeSideload {
    /// The package as received (by block offset).
    pub received: Vec<u8>,
    /// Blocks asked for.
    pub requests: u64,
    /// The phone refuses the package at the end (FAILFAIL).
    pub refuse: bool,
    /// The connection is dropped after this many blocks (an unplug).
    pub drop_after: Option<u64>,
    /// Only the old `sideload:<size>` is known.
    pub legacy_only: bool,
    /// How it ended: Some(true) DONEDONE, Some(false) FAILFAIL.
    pub ended: Option<bool>,
    /// Each block waits this long (to test Stop).
    pub block_delay_ms: u64,
    /// After the last block, the answer waits this long (recovery
    /// verifying and installing, silent).
    pub done_delay_ms: u64,
}

impl Phone {
    /// A rooted phone with Magisk: su, its app, its files and a module.
    pub fn rooted(mut self) -> Phone {
        self.su = true;
        self.root_shell = true;
        self.packages.push(FakePackage {
            name: "com.topjohnwu.magisk".into(),
            path: "/data/app/~~m==/com.topjohnwu.magisk-x==/base.apk".into(),
            version_code: 31100,
            uid: 10300,
            system: false,
            disabled: false,
            version_name: "31.1".into(),
            runtime: Vec::new(),
        });
        for (p, d) in [
            (b"/data/adb/magisk".as_slice(), None),
            (b"/data/adb/modules".as_slice(), None),
            (b"/data/adb/modules/zygisk_test".as_slice(), None),
            (
                b"/data/adb/modules/zygisk_test/module.prop".as_slice(),
                Some(b"id=zygisk_test\nname=Test module\nversion=v1.0\nauthor=fake\ndescription=a module of the fakes\n".as_slice()),
            ),
            (b"/data/data".as_slice(), None),
            (b"/data/data/org.example.notes".as_slice(), None),
            (
                b"/data/data/org.example.notes/shared_prefs/prefs.xml".as_slice(),
                Some(b"<map><string name=\"k\">v</string></map>".as_slice()),
            ),
            (
                b"/data/app/~~a==/org.example.notes-b==/base.apk".as_slice(),
                Some(b"PK\x03\x04 the notes app".as_slice()),
            ),
            (b"/proc/mounts".as_slice(), Some(b"magisk /debug_ramdisk tmpfs rw 0 0\n".as_slice())),
            (b"/debug_ramdisk/su".as_slice(), Some(b"".as_slice())),
        ] {
            let mut at = 1;
            while let Some(i) = p[at..].iter().position(|&c| c == b'/') {
                self.files.entry(p[..at + i].to_vec()).or_insert_with(Node::dir);
                at += i + 1;
            }
            self.files.insert(
                p.to_vec(),
                match d {
                    Some(d) => Node::file(d),
                    None => Node::dir(),
                },
            );
        }
        self.props.insert("ro.boot.flash.locked".into(), "0".into());
        self.props
            .insert("ro.boot.verifiedbootstate".into(), "orange".into());
        self.props
            .insert("ro.boot.vbmeta.device_state".into(), "unlocked".into());
        self.props
            .insert("init.svc.magisk_daemon".into(), "running".into());
        self
    }

    /// A stock phone with its bootloader unlocked (the relock check's good
    /// case).
    pub fn stock_unlocked(mut self) -> Phone {
        for (k, v) in [
            ("ro.build.type", "user"),
            ("ro.build.tags", "release-keys"),
            ("ro.debuggable", "0"),
            ("ro.boot.flash.locked", "0"),
            ("ro.boot.verifiedbootstate", "orange"),
            ("ro.boot.vbmeta.device_state", "unlocked"),
            ("ro.boot.veritymode", "enforcing"),
            (
                "ro.boot.vbmeta.digest",
                "0000000000000000000000000000000000000000000000000000000000000000",
            ),
            ("sys.oem_unlock_allowed", "1"),
        ] {
            self.props.insert(k.into(), v.into());
        }
        self
    }
}

impl Default for Phone {
    fn default() -> Self {
        Phone::new("Pixel_Fake")
    }
}

/// A 1x1 PNG (what `screencap -p` gives, small).
pub const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0,
    0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

impl Phone {
    pub fn new(model: &str) -> Phone {
        let mut props = BTreeMap::new();
        for (k, v) in [
            ("ro.product.model", model),
            ("ro.product.manufacturer", "FakeCorp"),
            ("ro.product.device", "fake"),
            ("ro.serialno", "FAKESERIAL"),
            ("ro.build.version.release", "15"),
            ("ro.build.version.sdk", "35"),
            ("ro.build.version.security_patch", "2026-11-01"),
            (
                "ro.build.fingerprint",
                "fake/fake/fake:15/AP4A.261105/1:user/release-keys",
            ),
            ("ro.product.cpu.abi", "arm64-v8a"),
            ("ro.boot.verifiedbootstate", "green"),
            ("ro.boot.flash.locked", "1"),
        ] {
            props.insert(k.to_owned(), v.to_owned());
        }
        // `settings get secure android_id`: one of its own per phone made
        // (twins with one serial still differ here, as real phones do)
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let android_id = format!(
            "{:016x}",
            t.rotate_left(17) ^ n.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        );
        let files = crate::tree(&[
            (b"/sdcard/Download/hello.txt", b"hello from the phone\n"),
            (
                b"/sdcard/DCIM/Camera/IMG_0001.jpg",
                &[0xff, 0xd8, 0xff, 0xe0],
            ),
            (b"/data/local/tmp/.keep", b""),
        ]);
        Phone {
            usb: None,
            android_id,
            android_id_glitches: 0,
            android_id_reads: 0,
            stay_on: "0".into(),
            no_current_user: false,
            current_user: 0,
            links: vec![
                (b"/sdcard".to_vec(), b"/storage/emulated/0".to_vec()),
                (
                    b"/storage/self/primary".to_vec(),
                    b"/storage/emulated/0".to_vec(),
                ),
                (b"/mnt/sdcard".to_vec(), b"/storage/emulated/0".to_vec()),
            ],
            binds: Vec::new(),
            no_stat: false,
            casefold: false,
            product: "fake_product".into(),
            model: model.into(),
            device: "fake".into(),
            features: "shell_v2,cmd,stat_v2,ls_v2,fixed_push_mkdir,abb_exec".into(),
            shell_v2: true,
            files,
            props,
            packages: vec![
                FakePackage {
                    name: "com.android.settings".into(),
                    path: "/system/priv-app/Settings/Settings.apk".into(),
                    version_code: 35,
                    uid: 1000,
                    system: true,
                    disabled: false,
                    version_name: "15".into(),
                    runtime: Vec::new(),
                },
                FakePackage {
                    name: "org.example.notes".into(),
                    path: "/data/app/~~a==/org.example.notes-b==/base.apk".into(),
                    version_code: 42,
                    uid: 10123,
                    system: false,
                    disabled: false,
                    version_name: "4.2".into(),
                    runtime: vec![
                        ("android.permission.CAMERA".into(), false),
                        ("android.permission.READ_CONTACTS".into(), true),
                    ],
                },
            ],
            log: vec![
                FakeLog {
                    prio: 4,
                    tag: "ActivityManager".into(),
                    msg: "Start proc 1234:org.example.notes".into(),
                    pid: 600,
                },
                FakeLog {
                    prio: 6,
                    tag: "Notes".into(),
                    msg: "a crash\nwith a second line".into(),
                    pid: 1234,
                },
            ],
            log_flood: false,
            shell_delay_ms: 0,
            sync_delay_us: 0,
            boot_id: "8b2c6a0e-0000-4000-8000-00000000b007".into(),
            screencap: PNG_1X1.to_vec(),
            audio: Default::default(),
            bench: None,
            mirror: Default::default(),
            reboots: Vec::new(),
            commands: Vec::new(),
            hook: None,
            cmd_delay_ms: BTreeMap::new(),
            input_log: Vec::new(),
            installed: Vec::new(),
            replaced_kills: None,
            abstract_sockets: BTreeSet::new(),
            su: false,
            su_scripts: Vec::new(),
            labels: HashMap::new(),
            chcons: Vec::new(),
            nlinks: HashMap::new(),
            root_dirs_blind: false,
            shell_blind: Vec::new(),
            perm_ops: Vec::new(),
            root_shell: false,
            sideload: None,
            sessions: Default::default(),
            companion: None,
            wifi_ip: Some("192.168.1.50".into()),
            rssi: Some(-58),
            dumpsys: BTreeMap::new(),
            corrupt: false,
            root_dirs: Vec::new(),
            pm_reads_tmp_only: false,
            hard_restricted: Vec::new(),
            sync_open: 0,
            sync_peak: 0,
            keyguard: None,
            installers: BTreeMap::new(),
            install_times: BTreeMap::new(),
            secure_settings: BTreeMap::new(),
            modem: None,
            devinfo: None,
            no_sha256sum: false,
            no_toybox: false,
            no_find: false,
            find_names: 0,
            break_send_at: None,
            stall_send_at: None,
            stall_recv_at: None,
            recv_fails: Vec::new(),
            install_fails: None,
            apps: BTreeMap::new(),
            app_installs: 0,
            pm_needs_replace: false,
            downgrade_refused: false,
            uninstalls: Vec::new(),
            uninstall_fails: BTreeSet::new(),
            list_fails: 0,
            list_cuts: 0,
            uninstall_delay_ms: 0,
            uninstall_lost: false,
            input_fails: false,
            sha_lies_containing: Vec::new(),
            session_flags: BTreeMap::new(),
            dd_reads: 0,
            tools: Default::default(),
            clip: Default::default(),
            pty: Default::default(),
            call_log: Vec::new(),
            call_log_denied: false,
            media_owners: Vec::new(),
            sha_lies: BTreeSet::new(),
            swap_at_hash: None,
            helper_runs: Vec::new(),
            sha_as: BTreeMap::new(),
            apk_helper_protocol: 1,
            cpus: 8,
            health_reads: 0,
            df: None,
        }
    }

    /// The companion installed (its APK, its package), not running yet.
    /// A Pixel with a modem behind `/dev/umts_router` and root.
    pub fn with_modem(mut self, m: crate::FakeModem) -> Phone {
        self.modem = Some(m);
        self.su = true;
        self
    }

    pub fn with_companion(mut self, c: crate::FakeCompanion) -> Phone {
        self.files.insert(
            crate::companion::APK_PATH.to_vec(),
            Node::file(crate::companion::APK),
        );
        let dir =
            &crate::companion::APK_PATH[..crate::companion::APK_PATH.len() - "/base.apk".len()];
        self.files.insert(dir.to_vec(), Node::dir());
        self.files.insert(b"/data/app/~~c==".to_vec(), Node::dir());
        self.files
            .entry(b"/data/app".to_vec())
            .or_insert_with(Node::dir);
        self.files
            .entry(b"/data".to_vec())
            .or_insert_with(Node::dir);
        self.packages.push(FakePackage {
            name: crate::companion::PACKAGE.into(),
            path: String::from_utf8_lossy(crate::companion::APK_PATH).into_owned(),
            version_code: 200,
            uid: 10200,
            system: false,
            disabled: false,
            version_name: "0.2.0".into(),
            runtime: Vec::new(),
        });
        self.companion = Some(c);
        self
    }

    /// The node a path leads to, symlinks followed (one level is enough).
    pub fn resolve(&self, path: &[u8]) -> Option<(Vec<u8>, &Node)> {
        let p = self.through_links(path);
        match self.files.get(&p)? {
            Node::Symlink { target } => {
                let t = self.through_links(target);
                self.files.get(&t).map(|n| (t, n))
            }
            n => Some((p, n)),
        }
    }

    /// A path whose folders that are symlink nodes are followed (as the
    /// kernel walks a path); the last part is left as it is.
    pub fn through_links(&self, path: &[u8]) -> Vec<u8> {
        let p = normalize(path);
        let mut out: Vec<u8> = Vec::new();
        let parts: Vec<&[u8]> = p.split(|&c| c == b'/').filter(|x| !x.is_empty()).collect();
        for (k, part) in parts.iter().enumerate() {
            out.push(b'/');
            out.extend_from_slice(part);
            if k + 1 < parts.len()
                && let Some(Node::Symlink { target }) = self.files.get(&out)
            {
                out = normalize(target);
            }
        }
        if out.is_empty() {
            out.push(b'/');
        }
        if self.casefold && !self.files.contains_key(&out) {
            return self.in_its_case(out);
        }
        out
    }

    /// A path as it is kept, where it is there in another case (each part
    /// looked up among its folder's entries, ASCII case ignored).
    fn in_its_case(&self, path: Vec<u8>) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        for part in path.split(|&c| c == b'/').filter(|x| !x.is_empty()) {
            let dir = if out.is_empty() {
                b"/".to_vec()
            } else {
                out.clone()
            };
            let found = self
                .children(&dir)
                .into_iter()
                .map(|(n, _)| n)
                .find(|n| n.eq_ignore_ascii_case(part));
            out.push(b'/');
            match found {
                Some(n) => out.extend_from_slice(&n),
                None => out.extend_from_slice(part),
            }
        }
        if out.is_empty() {
            out.push(b'/');
        }
        out
    }

    /// The entry itself (a symlink as a symlink), its folders followed.
    pub fn entry(&self, path: &[u8]) -> Option<&Node> {
        self.files.get(&self.through_links(path))
    }

    pub fn children(&self, dir: &[u8]) -> Vec<(Vec<u8>, &Node)> {
        let mut prefix = normalize(dir);
        if prefix != b"/" {
            prefix.push(b'/');
        }
        self.files
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .filter(|(k, _)| k.len() > prefix.len() && !k[prefix.len()..].contains(&b'/'))
            .map(|(k, n)| (k[prefix.len()..].to_vec(), n))
            .collect()
    }

    pub fn remove_tree(&mut self, path: &[u8]) {
        let p = normalize(path);
        let mut prefix = p.clone();
        prefix.push(b'/');
        // (the path and what is under it - a range of the sorted keys, not
        // a pass over every file: rm of 20,000 files was quadratic)
        let under: Vec<Vec<u8>> = self
            .files
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .map(|(k, _)| k.clone())
            .collect();
        for k in under {
            self.files.remove(&k);
        }
        self.files.remove(&p);
    }
}

impl Phone {
    /// A path with its links followed, as `readlink -f` says (the longest
    /// link first, as the kernel walks the path; again until none is left).
    pub fn real_path(&self, path: &[u8]) -> Vec<u8> {
        let mut n = normalize(path);
        let mut links: Vec<&(Vec<u8>, Vec<u8>)> = self.links.iter().collect();
        links.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
        for _ in 0..8 {
            let mut changed = false;
            for (from, to) in &links {
                if n == *from || (n.starts_with(from) && n.get(from.len()) == Some(&b'/')) {
                    let mut r = normalize(to);
                    r.extend_from_slice(&n[from.len()..]);
                    n = normalize(&r);
                    changed = true;
                    break;
                }
            }
            if !changed {
                break;
            }
        }
        n
    }

    /// Which file a path is, as `stat -L -c %d:%i` says: its device and an
    /// inode made from where its links and bind mounts lead.
    pub fn file_id(&self, path: &[u8]) -> (u32, u64) {
        let mut n = if self.casefold {
            self.real_path(&self.through_links(path))
        } else {
            self.real_path(path)
        };
        for (from, to) in &self.binds {
            let from = normalize(from);
            if n == from || (n.starts_with(&from) && n.get(from.len()) == Some(&b'/')) {
                let mut r = normalize(to);
                r.extend_from_slice(&n[from.len()..]);
                n = self.real_path(&r);
                break;
            }
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in &n {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        (self.fs_id(&n), h & 0xffff_ffff_ffff)
    }

    /// The file system a path is on, as `stat -c %d` says: /data and what
    /// is under it is one, everything else (the storage) another.
    pub fn fs_id(&self, path: &[u8]) -> u32 {
        let p = normalize(path);
        if p == b"/data" || p.starts_with(b"/data/") {
            2
        } else {
            1
        }
    }

    /// `data` as the phone writes it (see [`Phone::corrupt`]).
    /// Whether a name at `path` is in a folder only root may write in
    /// ([`Phone::root_dirs`]).
    pub fn root_only(&self, path: &[u8]) -> bool {
        let p = normalize(path);
        let dir = match p.iter().rposition(|&c| c == b'/') {
            Some(0) | None => b"/".to_vec(),
            Some(i) => p[..i].to_vec(),
        };
        self.root_dirs.iter().any(|d| normalize(d) == dir)
    }

    pub fn written(&self, mut data: Vec<u8>) -> Vec<u8> {
        if self.corrupt
            && let Some(b) = data.first_mut()
        {
            *b ^= 0x5a;
        }
        data
    }
}

/// `/a//b/./c/` -> `/a/b/c`.
pub fn normalize(path: &[u8]) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in path.split(|&c| c == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let mut out = Vec::new();
    for p in parts {
        out.push(b'/');
        out.extend_from_slice(p);
    }
    if out.is_empty() {
        out.push(b'/');
    }
    out
}

/// The fake phone's wall clock as `date '+%Y-%m-%d %H:%M:%S'` and
/// `dumpsys package`'s install times print it (the fake's zone is UTC).
pub fn local_now_text() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}
