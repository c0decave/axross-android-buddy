//! A stand-in for apkeep and the environment around it (Unix only; no
//! store is ever contacted). The stand-in is a shell script whose header
//! (written by the test) holds its scenario; it logs what it was given to
//! `<log>.argv`, `<log>.env` and `<log>.stdin`, so a test can check that
//! the token never was on the command line or in the environment.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axross_android_buddy::apkeep::{self, Asset, Tool, ToolPin};
use axross_android_buddy::companion_get::{Allowed, Fetch, Reply};
use axross_android_buddy::fetchapk::PlayEnv;
use axross_android_buddy::playacct::{Accounts, State};
use buddy_cache::keyring::Memory;
use buddy_fake::apk::{FakeManifest, apk};
use buddy_fake::zipw::TestSigner;

pub const EMAIL: &str = "spare.account@example.org";
pub const AAS: &str = "aas_et/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA-SECRET-aas";
pub const COOKIE: &str = "oauth2_4/BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB-SECRET-cookie";
pub const PKG: &str = "org.example.fetched";

const BODY: &str = r#"
echo "$*" >> "$LOG.argv"
env > "$LOG.env"
pkg=""; opts=""; last=""; oauth=0; email=0; tok=0; prev=""
for a in "$@"; do
  last="$a"
  case "$prev" in -a) pkg="$a";; -o) opts="$a";; esac
  case "$a" in --oauth-token) oauth=1;; -e|--email) email=1;; -t|--aas-token) tok=1;; esac
  prev="$a"
done
if [ $oauth = 1 ]; then
  case "$MODE" in
    oauth_bad) echo "Error: was not able to retrieve AAS token with the provided OAuth token. Please provide new OAuth token and try again."; exit 0;;
    # (the child's pid is on disk before the token is out: the program ends the tool the moment it reads it)
    oauth_linger) sleep 600 & echo $! > "$LOG.child"; echo "AAS Token:" >&2; echo "$AAS"; wait; exit 0;;
    *) echo "AAS Token:" >&2; echo "$AAS"; exit 0;;
  esac
fi
: > "$LOG.stdin"
l1=""; l2=""
if [ $email = 0 ]; then read l1; echo "$l1" >> "$LOG.stdin"; fi
if [ $tok = 0 ]; then read l2; echo "$l2" >> "$LOG.stdin"; fi
case "$MODE" in
  hang) echo $$ > "$LOG.self"; sleep 600 & echo $! > "$LOG.child"; wait; exit 0;;
  login_fail) echo "Could not log in to Google Play.  Please check your credentials and try again later. token was $l2" >&2; exit 1;;
  network) echo "Downloading $pkg from Google Play..."; echo "An error has occurred attempting to download $pkg.  Retry #1..."; echo "An error has occurred attempting to download $pkg. Skipping..."; exit 0;;
  paid) echo "Downloading $pkg from Google Play..."; echo "Invalid app response for $pkg. Skipping..."; exit 0;;
  junk) echo "lorem ipsum"; exit 0;;
  tos) echo "Google Play Terms of Service must be accepted. If you accept, please pass the --accept-tos flag."; exit 1;;
  nonzero) echo "$pkg downloaded successfully!"; exit 3;;
  embedded) echo "note: $pkg downloaded successfully! (not really)"; exit 0;;
  billing) echo "$pkg downloaded successfully!"; echo "checkout required"; exit 0;;
esac
echo "Downloading $pkg from Google Play..."
case "$opts" in *split_apk=true*) split=1;; *) split=0;; esac
if [ "$split" = 1 ] && [ -n "$SPLITS" ]; then T="$last/$pkg"; else T="$last"; fi
mkdir -p "$T"
cp "$BASE" "$T/$pkg.apk"
if [ "$split" = 1 ]; then
  for s in $SPLITS; do name=${s%%=*}; path=${s#*=}; cp "$path" "$T/$pkg.$name.apk"; done
fi
case "$MODE" in
  evil_name) echo '#!/bin/sh' > "$T/run.sh";;
  traversal) : > "$T/..%2f..%2fevil.apk"; : > "$T/$pkg.a..b.apk";;
  symlink) ln -s /etc/passwd "$T/$pkg.config.evil.apk";;
  huge) head -c 3000000 /dev/zero > "$T/$pkg.config.big.apk";;
  flood) head -c 3000000 /dev/zero > "$T/$pkg.config.big.apk"; sleep 600 & echo $! > "$LOG.child"; wait; exit 0;;
  slow) sleep 600 & echo $! > "$LOG.child"; wait;;
  extra_dir) mkdir "$T/sub";;
esac
echo "$pkg downloaded successfully!"
"#;

pub fn tmpdir(name: &str) -> PathBuf {
    let d = buddy_fake::scratch::shared(format!("buddy-play-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Serves the tool's bytes for any URL (a redirect table too).
pub struct FakeHttp {
    pub bytes: Mutex<Vec<u8>>,
    pub redirect_to: Mutex<Option<String>>,
    pub asked: Mutex<Vec<String>>,
}

impl Fetch for FakeHttp {
    fn get(&self, url: &str) -> Result<Reply, String> {
        self.asked.lock().unwrap().push(url.to_owned());
        if let Some(to) = self.redirect_to.lock().unwrap().take() {
            return Ok(Reply {
                status: 302,
                location: Some(to),
                length: None,
                body: Box::new(std::io::empty()),
            });
        }
        let b = self.bytes.lock().unwrap().clone();
        Ok(Reply {
            status: 200,
            length: Some(b.len() as u64),
            location: None,
            body: Box::new(std::io::Cursor::new(b)),
        })
    }
}

pub fn sha256_hex(b: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, b)
        .as_ref()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// One test's world.
pub struct T {
    pub root: PathBuf,
    pub env: PlayEnv,
    pub dest: PathBuf,
    pub log: PathBuf,
    pub keyring: Arc<Memory>,
    pub http: Arc<FakeHttp>,
    pub script: Vec<u8>,
}

pub fn signer(name: &str) -> TestSigner {
    TestSigner::new(name)
}

pub fn manifest(pkg: &str, code: u64, split: Option<&str>) -> FakeManifest {
    FakeManifest {
        package: pkg.into(),
        version_code: code,
        version_name: format!("1.{code}"),
        split: split.map(str::to_owned),
        ..Default::default()
    }
}

/// The APKs a scenario puts out: (base, [(split name, file)]).
pub struct Apks {
    pub base: PathBuf,
    pub splits: Vec<(String, PathBuf)>,
}

pub fn write_apks(dir: &Path, pkg: &str, code: u64, signer: &TestSigner, splits: &[&str]) -> Apks {
    std::fs::create_dir_all(dir).unwrap();
    let base = dir.join(format!("base-{code}.apk"));
    std::fs::write(&base, apk(&manifest(pkg, code, None), signer, 3000)).unwrap();
    let mut out = Vec::new();
    for s in splits {
        let p = dir.join(format!("{s}-{code}.apk"));
        std::fs::write(&p, apk(&manifest(pkg, code, Some(s)), signer, 500)).unwrap();
        out.push(((*s).to_owned(), p));
    }
    Apks { base, splits: out }
}

impl T {
    /// `header` is shell assignments (MODE=..., BASE=..., SPLITS=...).
    pub fn new(name: &str, header: &str) -> T {
        let root = tmpdir(name);
        let log = root.join("tool-log");
        let script = format!(
            "#!/bin/sh\nLOG='{}'\nAAS='{AAS}'\n{header}\n{BODY}",
            log.display()
        )
        .into_bytes();
        T::with_script(root, log, script)
    }

    pub fn with_script(root: PathBuf, log: PathBuf, script: Vec<u8>) -> T {
        let tools = root.join("tools");
        let dest = root.join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let sha = sha256_hex(&script);
        let size = script.len() as u64;
        let pin = ToolPin {
            name: "apkeep".into(),
            version: "1.1.0".into(),
            released: "2026-10-01T23:29:39Z".into(),
            licence: "MIT".into(),
            homepage: "https://github.com/EFForg/apkeep".into(),
            min_glibc: None,
            assets: vec![Asset {
                platform: "test-os".into(),
                url: "https://github.com/EFForg/apkeep/releases/download/1.1.0/apkeep-test".into(),
                sha256: sha,
                size,
            }],
        };
        let keyring = Memory::new();
        let http = Arc::new(FakeHttp {
            bytes: Mutex::new(script.clone()),
            redirect_to: Mutex::new(None),
            asked: Mutex::new(Vec::new()),
        });
        let env = PlayEnv {
            tool: Tool {
                pin,
                dir: tools,
                platform: "test-os".into(),
                glibc: None,
            },
            state_file: root.join("fetch-play.json"),
            accounts: Arc::new(Accounts::new(keyring.clone())),
            http: http.clone(),
            allowed: Allowed::github(),
            limits: apkeep::Limits::default(),
            timeout: Duration::from_secs(60),
            exchange_timeout: Duration::from_secs(10),
        };
        T {
            root,
            env,
            dest,
            log,
            keyring,
            http,
            script,
        }
    }

    pub fn install_tool(&self) {
        let c = buddy_adb::Cancel::new();
        apkeep::install(
            &self.env.tool,
            &*self.env.http,
            &self.env.allowed,
            &c,
            &mut |_, _| {},
        )
        .expect("the fake tool installs");
    }

    pub fn accept_terms(&self) {
        let mut st = State::load(&self.env.state_file);
        st.accept_terms(&self.env.tool.pin.version).unwrap();
    }

    pub fn sign_in(&self) {
        self.env.accounts.sign_in(EMAIL, AAS).unwrap();
    }

    /// Everything done that a fetch needs.
    pub fn ready(&self) {
        self.accept_terms();
        self.install_tool();
        self.sign_in();
    }

    pub fn read(&self, suffix: &str) -> String {
        std::fs::read_to_string(format!("{}.{suffix}", self.log.display())).unwrap_or_default()
    }

    pub fn tool_ran(&self) -> bool {
        std::path::Path::new(&format!("{}.argv", self.log.display())).exists()
    }

    /// The pid the stand-in left sleeping, when it did.
    pub fn child_pid(&self) -> Option<i32> {
        self.read("child").trim().parse().ok()
    }

    /// Every file below `dest`, relative.
    pub fn files(&self) -> Vec<String> {
        fn walk(d: &Path, base: &Path, out: &mut Vec<String>) {
            if let Ok(rd) = std::fs::read_dir(d) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        walk(&p, base, out);
                    } else {
                        out.push(p.strip_prefix(base).unwrap().display().to_string());
                    }
                }
            }
        }
        let mut v = Vec::new();
        walk(&self.dest, &self.dest, &mut v);
        v.sort();
        v
    }
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The process exists and is not a zombie.
pub fn alive(pid: i32) -> bool {
    if cfg!(target_os = "linux") {
        return match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(s) => s
                .rsplit(')')
                .next()
                .is_some_and(|r| !r.trim_start().starts_with('Z')),
            Err(_) => false,
        };
    }
    // (no /proc elsewhere: `ps` knows the state; nothing printed: gone)
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

pub fn accepts(pkg: &str, fp: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(pkg.to_owned(), fp.to_owned())])
}
