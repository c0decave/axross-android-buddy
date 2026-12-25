//! Apps for the tests (0.2.2, the install's check): APKs with a binary
//! `AndroidManifest.xml` (package, versionCode, versionName, split) and a
//! v2 signing block - written here, independently of the buddy's reader,
//! so the two check each other - and what the fake package manager makes
//! of them: an install compared with the installed app as Android does
//! (another signer: `INSTALL_FAILED_UPDATE_INCOMPATIBLE`; a lower version
//! without `-d`: `INSTALL_FAILED_VERSION_DOWNGRADE`), the app's APKs kept
//! under /data/app (`pm path`, `sha256sum`, `dd` read them), uninstalled
//! per user.

use std::collections::BTreeMap;

use crate::phone::{Node, Phone};
use crate::zipw::{File, TestSigner};

/// What the fake package manager keeps of an app installed from an APK
/// of [`apk`] (or set up so by a test).
#[derive(Clone, Debug, Default)]
pub struct FakeApp {
    /// The signer's certificate SHA-256 (hex).
    pub signer: String,
    /// The users that have it.
    pub users: Vec<u32>,
    /// Its APKs on the phone (base first).
    pub apks: Vec<String>,
}

/// The `<manifest>` attributes of a test APK.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FakeManifest {
    pub package: String,
    pub version_code: u64,
    pub version_name: String,
    pub split: Option<String>,
    /// `<uses-sdk android:minSdkVersion>` (None: no such element).
    pub min_sdk: Option<u32>,
    /// Native code for these ABIs (`lib/<abi>/libapp.so`).
    pub abis: Vec<String>,
    /// `<uses-sdk android:targetSdkVersion>` (None: not there).
    pub target_sdk: Option<u32>,
    /// `<application android:testOnly="true">` (an IDE's run build).
    pub test_only: bool,
}

const MARK: &[u8] = b"BUDDYFAKEAPK ";

fn utf16_pool(strings: &[&str]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut offsets = Vec::new();
    for s in strings {
        offsets.push(data.len() as u32);
        let units: Vec<u16> = s.encode_utf16().collect();
        data.extend_from_slice(&(units.len() as u16).to_le_bytes());
        for u in units {
            data.extend_from_slice(&u.to_le_bytes());
        }
        data.extend_from_slice(&[0, 0]);
    }
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let header = 28u32;
    let start = header + 4 * strings.len() as u32;
    let mut c = Vec::new();
    c.extend_from_slice(&1u16.to_le_bytes());
    c.extend_from_slice(&(header as u16).to_le_bytes());
    c.extend_from_slice(&(start + data.len() as u32).to_le_bytes());
    c.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    c.extend_from_slice(&0u32.to_le_bytes()); // styles
    c.extend_from_slice(&0u32.to_le_bytes()); // flags: UTF-16
    c.extend_from_slice(&start.to_le_bytes());
    c.extend_from_slice(&0u32.to_le_bytes());
    for o in offsets {
        c.extend_from_slice(&o.to_le_bytes());
    }
    c.extend_from_slice(&data);
    c
}

/// A binary XML manifest: `<manifest android:versionCode=..
/// android:versionName=.. package=.. [split=..]>` and its end.
pub fn manifest_axml(m: &FakeManifest) -> Vec<u8> {
    // (the attribute names with resource ids first, as aapt2 writes them)
    let code = m.version_code.to_string();
    let mut strings = vec![
        "versionCode",
        "versionName",
        "versionCodeMajor",
        "minSdkVersion",
        "targetSdkVersion",
        "testOnly",
        "android",
        "http://schemas.android.com/apk/res/android",
        "",
        "package",
        "manifest",
        m.version_name.as_str(),
        m.package.as_str(),
        code.as_str(),
        "split",
        "uses-sdk",
        "application",
    ];
    if let Some(s) = &m.split {
        strings.push(s.as_str());
    }
    let idx = |s: &str| strings.iter().position(|x| *x == s).unwrap() as u32;
    let pool = utf16_pool(&strings);
    let mut resmap = Vec::new();
    resmap.extend_from_slice(&0x0180u16.to_le_bytes());
    resmap.extend_from_slice(&8u16.to_le_bytes());
    resmap.extend_from_slice(&(8u32 + 24).to_le_bytes());
    for id in [
        0x0101_021bu32,
        0x0101_021c,
        0x0101_0576,
        0x0101_020c,
        0x0101_0270,
        0x0101_0272,
    ] {
        resmap.extend_from_slice(&id.to_le_bytes());
    }
    let ns = idx("http://schemas.android.com/apk/res/android");
    let attr = |ns: u32, name: u32, raw: u32, typ: u8, data: u32| {
        let mut a = Vec::new();
        a.extend_from_slice(&ns.to_le_bytes());
        a.extend_from_slice(&name.to_le_bytes());
        a.extend_from_slice(&raw.to_le_bytes());
        a.extend_from_slice(&8u16.to_le_bytes());
        a.push(0);
        a.push(typ);
        a.extend_from_slice(&data.to_le_bytes());
        a
    };
    let mut attrs = vec![
        attr(ns, 0, u32::MAX, 0x10, (m.version_code & 0xffff_ffff) as u32),
        attr(ns, 1, idx(&m.version_name), 0x03, idx(&m.version_name)),
    ];
    if m.version_code >> 32 != 0 {
        attrs.push(attr(ns, 2, u32::MAX, 0x10, (m.version_code >> 32) as u32));
    }
    attrs.push(attr(
        u32::MAX,
        idx("package"),
        idx(&m.package),
        0x03,
        idx(&m.package),
    ));
    if let Some(s) = &m.split {
        attrs.push(attr(u32::MAX, idx("split"), idx(s), 0x03, idx(s)));
    }
    let body: Vec<u8> = attrs.concat();
    let mut start = Vec::new();
    start.extend_from_slice(&0x0102u16.to_le_bytes());
    start.extend_from_slice(&16u16.to_le_bytes());
    start.extend_from_slice(&(16u32 + 20 + body.len() as u32).to_le_bytes());
    start.extend_from_slice(&1u32.to_le_bytes()); // line
    start.extend_from_slice(&u32::MAX.to_le_bytes()); // comment
    start.extend_from_slice(&u32::MAX.to_le_bytes()); // ns
    start.extend_from_slice(&idx("manifest").to_le_bytes());
    start.extend_from_slice(&20u16.to_le_bytes()); // attributeStart
    start.extend_from_slice(&20u16.to_le_bytes()); // attributeSize
    start.extend_from_slice(&(attrs.len() as u16).to_le_bytes());
    start.extend_from_slice(&[0u8; 6]); // id, class, style
    start.extend_from_slice(&body);
    let mut end = Vec::new();
    end.extend_from_slice(&0x0103u16.to_le_bytes());
    end.extend_from_slice(&16u16.to_le_bytes());
    end.extend_from_slice(&24u32.to_le_bytes());
    end.extend_from_slice(&1u32.to_le_bytes());
    end.extend_from_slice(&u32::MAX.to_le_bytes());
    end.extend_from_slice(&u32::MAX.to_le_bytes());
    end.extend_from_slice(&idx("manifest").to_le_bytes());
    // an element `name` with `attrs`, and its end
    let element = |name: u32, line: u32, attrs: &[Vec<u8>]| {
        let body: Vec<u8> = attrs.concat();
        let mut e = Vec::new();
        e.extend_from_slice(&0x0102u16.to_le_bytes());
        e.extend_from_slice(&16u16.to_le_bytes());
        e.extend_from_slice(&(16u32 + 20 + body.len() as u32).to_le_bytes());
        e.extend_from_slice(&line.to_le_bytes());
        e.extend_from_slice(&u32::MAX.to_le_bytes());
        e.extend_from_slice(&u32::MAX.to_le_bytes());
        e.extend_from_slice(&name.to_le_bytes());
        e.extend_from_slice(&20u16.to_le_bytes());
        e.extend_from_slice(&20u16.to_le_bytes());
        e.extend_from_slice(&(attrs.len() as u16).to_le_bytes());
        e.extend_from_slice(&[0u8; 6]);
        e.extend_from_slice(&body);
        e.extend_from_slice(&0x0103u16.to_le_bytes());
        e.extend_from_slice(&16u16.to_le_bytes());
        e.extend_from_slice(&24u32.to_le_bytes());
        e.extend_from_slice(&line.to_le_bytes());
        e.extend_from_slice(&u32::MAX.to_le_bytes());
        e.extend_from_slice(&u32::MAX.to_le_bytes());
        e.extend_from_slice(&name.to_le_bytes());
        e
    };
    // (<uses-sdk android:minSdkVersion=.. android:targetSdkVersion=..>
    // inside, where set; then <application android:testOnly="true">)
    let mut sdk = Vec::new();
    let mut sdk_attrs = Vec::new();
    if let Some(v) = m.min_sdk {
        sdk_attrs.push(attr(ns, 3, u32::MAX, 0x10, v));
    }
    if let Some(v) = m.target_sdk {
        sdk_attrs.push(attr(ns, 4, u32::MAX, 0x10, v));
    }
    if !sdk_attrs.is_empty() {
        sdk.extend_from_slice(&element(idx("uses-sdk"), 2, &sdk_attrs));
    }
    if m.test_only {
        sdk.extend_from_slice(&element(
            idx("application"),
            3,
            &[attr(ns, 5, u32::MAX, 0x12, u32::MAX)],
        ));
    }
    let inner = [pool, resmap, start, sdk, end].concat();
    let mut x = Vec::new();
    x.extend_from_slice(&3u16.to_le_bytes());
    x.extend_from_slice(&8u16.to_le_bytes());
    x.extend_from_slice(&(8 + inner.len() as u32).to_le_bytes());
    x.extend_from_slice(&inner);
    x
}

/// A signed test APK of `m` (its manifest deflated; a note the fake
/// package manager reads; `filler` bytes of code, to make it larger).
pub fn apk(m: &FakeManifest, signer: &TestSigner, filler: usize) -> Vec<u8> {
    let axml = manifest_axml(m);
    let note = format!(
        "{}package={} version={} name={} split={} min={} abis={} signer={}\n",
        String::from_utf8_lossy(MARK),
        m.package,
        m.version_code,
        m.version_name,
        m.split.as_deref().unwrap_or(""),
        m.min_sdk.unwrap_or(0),
        m.abis.join(","),
        signer.cert_sha256()
    );
    let code: Vec<u8> = (0..filler).map(|i| (i * 7 % 251) as u8).collect();
    let libs: Vec<String> = m
        .abis
        .iter()
        .map(|a| format!("lib/{a}/libapp.so"))
        .collect();
    let mut files = vec![
        File {
            name: "AndroidManifest.xml",
            data: &axml,
            deflate: true,
        },
        File {
            name: "classes.dex",
            data: &code,
            deflate: false,
        },
    ];
    for l in &libs {
        files.push(File {
            name: l.as_str(),
            data: b"\x7fELF fake",
            deflate: false,
        });
    }
    files.push(File {
        name: "META-INF/BUDDY-FAKE",
        data: note.as_bytes(),
        deflate: false,
    });
    signer.sign(&files)
}

/// A base APK of `package` at `code` (versionName "1.<code>").
pub fn base(package: &str, code: u64, signer: &TestSigner) -> Vec<u8> {
    apk(
        &FakeManifest {
            package: package.into(),
            version_code: code,
            version_name: format!("1.{code}"),
            ..Default::default()
        },
        signer,
        3000,
    )
}

/// The note in a test APK: (manifest, signer).
pub(crate) fn note(apk: &[u8]) -> Option<(FakeManifest, String)> {
    let at = apk.windows(MARK.len()).position(|w| w == MARK)?;
    let line = &apk[at + MARK.len()..];
    let line = &line[..line.iter().position(|&c| c == b'\n')?];
    let text = String::from_utf8_lossy(line);
    let mut f: BTreeMap<&str, &str> = BTreeMap::new();
    for w in text.split(' ') {
        let (k, v) = w.split_once('=')?;
        f.insert(k, v);
    }
    Some((
        FakeManifest {
            package: f.get("package")?.to_string(),
            version_code: f.get("version")?.parse().ok()?,
            version_name: f.get("name")?.to_string(),
            split: f
                .get("split")
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
            min_sdk: f.get("min").and_then(|v| v.parse().ok()).filter(|v| *v > 0),
            abis: f
                .get("abis")
                .map(|v| {
                    v.split(',')
                        .filter(|a| !a.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            ..Default::default()
        },
        f.get("signer")?.to_string(),
    ))
}

impl Phone {
    /// An app installed from `apks` (base first) as the fake package
    /// manager installs one, for `users`.
    pub fn with_app(mut self, apks: &[Vec<u8>], users: &[u32]) -> Phone {
        self.install_apps(apks.to_vec(), true, true)
            .expect("test APKs")
            .expect("installed");
        if let Some((m, _)) = apks.first().and_then(|a| note(a.as_slice()))
            && let Some(a) = self.apps.get_mut(&m.package)
        {
            a.users = users.to_vec();
        }
        self
    }

    /// Test APKs installed now, as `pm install -r` would (an app changed
    /// on the phone while the buddy asks).
    pub fn install_now(&mut self, apks: Vec<Vec<u8>>) -> Result<(), String> {
        self.install_apps(apks, true, false)
            .unwrap_or_else(|| Err("not test APKs".into()))
    }

    /// Marks an installed app as part of the system.
    pub fn as_system(mut self, package: &str) -> Phone {
        if let Some(p) = self.packages.iter_mut().find(|p| p.name == package) {
            p.system = true;
        }
        self
    }

    /// The package manager's install of test APKs (`Some` reason: its
    /// "Failure [...]"); None when these are not test APKs (then the
    /// fake's plain install: only kept in `installed`).
    pub(crate) fn install_apps(
        &mut self,
        apks: Vec<Vec<u8>>,
        replace: bool,
        downgrade: bool,
    ) -> Option<Result<(), String>> {
        let notes: Vec<(FakeManifest, String)> = apks
            .iter()
            .map(|a| note(a.as_slice()))
            .collect::<Option<_>>()?;
        // (one session is one app, as pm has it: never two packages, never
        // two bases, never splits without their base - review 0.2.2 final,
        // N-2: a session that mixes apps must never pass here)
        let first = &notes.first()?.0.package;
        if let Some((o, _)) = notes.iter().find(|(m, _)| &m.package != first) {
            return Some(Err(format!(
                "INSTALL_FAILED_INVALID_APK: Inconsistent package {} in the session; expected {first}",
                o.package
            )));
        }
        let bases = notes.iter().filter(|(m, _)| m.split.is_none()).count();
        if bases > 1 {
            return Some(Err(
                "INSTALL_FAILED_INVALID_APK: Split null was defined multiple times".into(),
            ));
        }
        if bases == 0 {
            return Some(Err(format!(
                "INSTALL_FAILED_INVALID_APK: Full install must include a base package ({first})"
            )));
        }
        let (m, signer) = notes.iter().find(|(m, _)| m.split.is_none())?.clone();
        let name = m.package.clone();
        let sdk: u32 = self
            .props
            .get("ro.build.version.sdk")
            .and_then(|v| v.parse().ok())
            .unwrap_or(35);
        if m.min_sdk.is_some_and(|v| v > sdk) {
            return Some(Err(format!(
                "INSTALL_FAILED_OLDER_SDK: Requires newer sdk version #{} (current version is #{sdk})",
                m.min_sdk.unwrap_or(0)
            )));
        }
        let abilist: Vec<String> = self
            .props
            .get("ro.product.cpu.abilist")
            .map(|v| v.split(',').map(str::to_owned).collect())
            .unwrap_or_else(|| vec!["arm64-v8a".into()]);
        let all_abis: Vec<&String> = notes.iter().flat_map(|(n, _)| &n.abis).collect();
        if !all_abis.is_empty() && !all_abis.iter().any(|a| abilist.contains(a)) {
            return Some(Err(
                "INSTALL_FAILED_NO_MATCHING_ABIS: Failed to extract native libraries, res=-113"
                    .into(),
            ));
        }
        let old = self.packages.iter().find(|p| p.name == name).cloned();
        if let Some(o) = &old {
            let app = self.apps.get(&name);
            if app.is_some_and(|a| a.signer != signer) {
                return Some(Err(format!(
                    "INSTALL_FAILED_UPDATE_INCOMPATIBLE: Existing package {name} signatures do not match newer version; ignoring!"
                )));
            }
            if !replace && self.pm_needs_replace {
                return Some(Err(format!(
                    "INSTALL_FAILED_ALREADY_EXISTS: Attempt to re-install {name} without first uninstalling."
                )));
            }
            if m.version_code < o.version_code && (!downgrade || self.downgrade_refused) {
                return Some(Err(format!(
                    "INSTALL_FAILED_VERSION_DOWNGRADE: Downgrade detected: Update version code {} is older than current {}",
                    m.version_code, o.version_code
                )));
            }
        }
        // the APKs under /data/app (a new folder each install, as Android)
        self.app_installs += 1;
        let dir = format!("/data/app/~~fake{}/{name}-1", self.app_installs);
        let mut paths = Vec::new();
        for (a, (n, _)) in apks.iter().zip(&notes) {
            let file = match &n.split {
                None => format!("{dir}/base.apk"),
                Some(s) => format!("{dir}/split_{s}.apk"),
            };
            paths.push((file, a.clone()));
        }
        paths.sort_by_key(|(f, _)| !f.ends_with("/base.apk"));
        if let Some(a) = self.apps.get(&name) {
            for f in a.apks.clone() {
                self.files.remove(f.as_bytes());
            }
        }
        let mut at = String::new();
        for part in dir.split('/').filter(|p| !p.is_empty()) {
            at.push('/');
            at.push_str(part);
            self.files
                .entry(at.clone().into_bytes())
                .or_insert_with(Node::dir);
        }
        for (f, a) in &paths {
            self.files.insert(f.clone().into_bytes(), Node::file(a));
        }
        let users = self
            .apps
            .get(&name)
            .map(|a| a.users.clone())
            .unwrap_or_else(|| vec![0]);
        self.apps.insert(
            name.clone(),
            FakeApp {
                signer,
                users,
                apks: paths.iter().map(|(f, _)| f.clone()).collect(),
            },
        );
        let base = paths[0].0.clone();
        match self.packages.iter_mut().find(|p| p.name == name) {
            Some(p) => {
                p.path = base;
                p.version_code = m.version_code;
                p.version_name = m.version_name.clone();
            }
            None => {
                self.install_times
                    .insert(name.clone(), crate::phone::local_now_text());
                let uid = 10_500 + self.app_installs;
                self.packages.push(crate::phone::FakePackage {
                    name: name.clone(),
                    path: base,
                    version_code: m.version_code,
                    uid,
                    system: false,
                    disabled: false,
                    version_name: m.version_name.clone(),
                    runtime: Vec::new(),
                });
            }
        }
        self.installed.extend(apks);
        Some(Ok(()))
    }

    /// `pm uninstall [--user N]` of an app the fake package manager keeps:
    /// None when it keeps none of that name.
    pub(crate) fn uninstall_app(&mut self, name: &str, user: Option<u32>) -> Option<bool> {
        let app = self.apps.get_mut(name)?;
        let had = match user {
            Some(u) => {
                let had = app.users.contains(&u);
                app.users.retain(|x| *x != u);
                had
            }
            None => {
                app.users.clear();
                true
            }
        };
        let system = self.packages.iter().any(|p| p.name == name && p.system);
        if self.apps[name].users.is_empty() && !system {
            let app = self.apps.remove(name).unwrap();
            for f in app.apks {
                self.files.remove(f.as_bytes());
            }
            self.packages.retain(|p| p.name != name);
        }
        self.uninstalls.push(format!("{name} {user:?}"));
        Some(had)
    }
}
