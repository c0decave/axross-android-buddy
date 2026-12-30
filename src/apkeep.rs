//! apkeep, the pinned program Fetch APK reaches Google Play with: its pin
//! (version, URL, SHA-256 per platform), the install after the user said
//! yes, the check before every run, and the one way it is run.
//!
//! - **Install** ([`install`]): only after the user confirmed what
//!   [`download_info`] shows (name, version, licence, size, URL, SHA-256).
//!   The file comes from the project's own GitHub release (redirects only to
//!   the allowed hosts), its SHA-256 must equal the pin, and it lands in
//!   the tools folder (mode 0700) under a name buddy chose.
//! - **Verify and run in one step** ([`prepare`]): the folder's owner and
//!   mode and the file's are checked again at every run, the file is opened
//!   once (no link followed) and its bytes are copied WHILE they are hashed
//!   into a sealed in-memory file (Linux `memfd`, started as
//!   `/proc/self/fd/N`) or, where that is not possible, into a private
//!   0700 copy that is hashed again - what runs is what was hashed, never a
//!   file name that could be swapped between the hash and the start. A file
//!   that differs from the pin is never run.
//! - **Run** ([`run`]): an argument list (no shell), a minimal environment
//!   with a private HOME, its own process group, a time limit, bounded
//!   output; Cancel and the time limit kill the whole group.
//!
//! No tool for macOS exists upstream: [`ToolState::Unsupported`] says so.

use std::fs::File as MemFile;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::Cancel;

use crate::companion_get::{Allowed, Fetch, MAX_REDIRECTS};

pub const NAME: &str = "apkeep";
/// The most output of the tool that is kept.
pub const MAX_OUTPUT: usize = 4 << 20;
/// The one-time cookie exchange: it ends sooner, when the token is out.
pub const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30);

/// One release file.
#[derive(Clone, Debug)]
pub struct Asset {
    /// `linux-x86_64`, `linux-aarch64`, `windows-x86_64`.
    pub platform: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// A pinned release of the tool.
#[derive(Clone, Debug)]
pub struct ToolPin {
    pub name: String,
    pub version: String,
    pub released: String,
    pub licence: String,
    pub homepage: String,
    /// The oldest glibc the Linux builds run on.
    pub min_glibc: Option<(u32, u32)>,
    pub assets: Vec<Asset>,
}

impl ToolPin {
    /// apkeep 1.1.0 (EFF, MIT, released 2026-10-01). The SHA-256 values
    /// are GitHub's own `digest` of each release asset (checked against
    /// the API when pinned); no macOS build is published upstream.
    pub fn apkeep() -> ToolPin {
        let base = "https://github.com/EFForg/apkeep/releases/download/1.1.0/";
        let a = |platform: &str, file: &str, sha256: &str, size: u64| Asset {
            platform: platform.to_owned(),
            url: format!("{base}{file}"),
            sha256: sha256.to_owned(),
            size,
        };
        ToolPin {
            name: NAME.to_owned(),
            version: "1.1.0".to_owned(),
            released: "2026-10-01T23:29:39Z".to_owned(),
            licence: "MIT".to_owned(),
            homepage: "https://github.com/EFForg/apkeep".to_owned(),
            min_glibc: Some((2, 38)),
            assets: vec![
                a(
                    "linux-x86_64",
                    "apkeep-x86_64-unknown-linux-gnu",
                    "badd7ad9fa7d2f32abe01eaf33b7ff086361a95bbc000a33bf44b630d4bf2140",
                    16_939_544,
                ),
                a(
                    "linux-aarch64",
                    "apkeep-aarch64-unknown-linux-gnu",
                    "1a2e959842bbca4bc8db455b8132cc6f37534d70f2384409096268d8fc442ae8",
                    15_811_960,
                ),
                a(
                    "windows-x86_64",
                    "apkeep-x86_64-pc-windows-msvc.exe",
                    "fb61e52fa48c321bbbb6d899dd06abf1705e3dbd74f07813bd2784279766ff6f",
                    12_098_560,
                ),
            ],
        }
    }

    pub fn asset(&self, platform: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.platform == platform)
    }
}

/// `linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `macos`, or the
/// system's own words.
pub fn platform_key() -> String {
    use std::env::consts::{ARCH, OS};
    match (OS, ARCH) {
        ("macos", _) => "macos".into(),
        (os, "x86_64") => format!("{os}-x86_64"),
        (os, "aarch64") => format!("{os}-aarch64"),
        (os, arch) => format!("{os}-{arch}"),
    }
}

/// The pin, the folder it lives in and the platform it is for (a test
/// sets its own).
#[derive(Clone, Debug)]
pub struct Tool {
    pub pin: ToolPin,
    pub dir: PathBuf,
    pub platform: String,
    /// The glibc this system has: None - not glibc (musl, ...).
    pub glibc: Option<String>,
}

impl Tool {
    /// The real tool, in the user's data folder.
    pub fn system() -> Tool {
        Tool {
            pin: ToolPin::apkeep(),
            dir: tools_dir(),
            platform: platform_key(),
            glibc: system_glibc(),
        }
    }

    /// Where the installed file is.
    pub fn path(&self) -> PathBuf {
        let exe = if self.platform.starts_with("windows") {
            ".exe"
        } else {
            ""
        };
        self.dir
            .join(format!("{}-{}{exe}", self.pin.name, self.pin.version))
    }

    /// The release file for this platform, or why there is none.
    pub fn support(&self) -> Result<&Asset, Unsupported> {
        if self.platform == "macos" {
            return Err(Unsupported::NoMacBuild);
        }
        let asset = self
            .pin
            .asset(&self.platform)
            .ok_or_else(|| Unsupported::NoBuild(self.platform.clone()))?;
        if let Some(need) = self.pin.min_glibc
            && self.platform.starts_with("linux")
        {
            match &self.glibc {
                None => return Err(Unsupported::NotGlibc),
                Some(have) => {
                    let mut it = have.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
                    let h = (it.next().unwrap_or(0), it.next().unwrap_or(0));
                    if h < need {
                        return Err(Unsupported::GlibcOld {
                            have: have.clone(),
                            need: format!("{}.{}", need.0, need.1),
                        });
                    }
                }
            }
        }
        Ok(asset)
    }
}

/// The user's tools folder for buddy.
pub fn tools_dir() -> PathBuf {
    std::env::var_os("BUDDY_DATA_DIR")
        .map(PathBuf::from)
        .or_else(dirs::data_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("axross-android-buddy")
        .join("tools")
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn system_glibc() -> Option<String> {
    // SAFETY: gnu_get_libc_version returns a pointer to a static,
    // NUL-terminated string
    let p = unsafe { libc::gnu_get_libc_version() };
    if p.is_null() {
        return None;
    }
    // SAFETY: see above
    Some(
        unsafe { std::ffi::CStr::from_ptr(p) }
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn system_glibc() -> Option<String> {
    None
}

/// Why there is no build to run here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsupported {
    NoMacBuild,
    NoBuild(String),
    GlibcOld { have: String, need: String },
    NotGlibc,
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unsupported::NoMacBuild => {
                f.write_str("apkeep has no macOS build (upstream publishes none)")
            }
            Unsupported::NoBuild(p) => write!(f, "apkeep has no pinned build for {p}"),
            Unsupported::GlibcOld { have, need } => write!(
                f,
                "apkeep needs glibc {need} or newer; this system has glibc {have}"
            ),
            Unsupported::NotGlibc => {
                f.write_str("apkeep needs glibc 2.38 or newer; this system does not use glibc")
            }
        }
    }
}

/// Where the tool stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolState {
    Ready,
    NotInstalled,
    Unsupported(Unsupported),
}

/// What is asked before the download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadInfo {
    pub name: String,
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub licence: String,
    pub homepage: String,
}

/// Why the tool could not be installed or run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolError {
    Unsupported(Unsupported),
    NotInstalled,
    /// The file on disk is not the pinned one (SHA-256 or size differs).
    Changed(String),
    /// The folder or file is not safe to run from (owner, mode, a link).
    Unsafe(String),
    Download(String),
    Cancelled,
    Io(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::Unsupported(u) => u.fmt(f),
            ToolError::NotInstalled => f.write_str("apkeep is not installed"),
            ToolError::Changed(s)
            | ToolError::Unsafe(s)
            | ToolError::Download(s)
            | ToolError::Io(s) => f.write_str(s),
            ToolError::Cancelled => f.write_str("cancelled"),
        }
    }
}

/// The state of the tool on disk: a look at the file system.
// gui-worker: reads the file system
pub fn status(tool: &Tool) -> ToolState {
    let asset = match tool.support() {
        Ok(a) => a,
        Err(u) => return ToolState::Unsupported(u),
    };
    match std::fs::symlink_metadata(tool.path()) {
        Ok(m) if m.is_file() && m.len() == asset.size => ToolState::Ready,
        _ => ToolState::NotInstalled,
    }
}

pub fn download_info(tool: &Tool) -> Result<DownloadInfo, ToolError> {
    let a = tool.support().map_err(ToolError::Unsupported)?;
    Ok(DownloadInfo {
        name: tool.pin.name.clone(),
        version: tool.pin.version.clone(),
        url: a.url.clone(),
        size: a.size,
        sha256: a.sha256.clone(),
        licence: tool.pin.licence.clone(),
        homepage: tool.pin.homepage.clone(),
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A folder only this user can use (mode 0700 on Unix).
// gui-worker: makes a folder
fn private_dir(path: &Path) -> Result<(), ToolError> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
        .map_err(|e| ToolError::Io(format!("{}: {e}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // (a link in the place of the folder is not followed to change what it points to)
        let m = std::fs::symlink_metadata(path)
            .map_err(|e| ToolError::Io(format!("{}: {e}", path.display())))?;
        if !m.is_dir() {
            return Err(ToolError::Unsafe(format!(
                "{} is not a plain folder (a link?)",
                path.display()
            )));
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| ToolError::Io(format!("{}: {e}", path.display())))?;
    }
    Ok(())
}

/// Downloads and installs the pinned file (call it only after the user
/// confirmed [`download_info`]). `progress(done, total)` is called as the
/// file comes in.
// gui-worker: network and files
pub fn install(
    tool: &Tool,
    http: &dyn Fetch,
    allowed: &Allowed,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, ToolError> {
    let asset = tool.support().map_err(ToolError::Unsupported)?.clone();
    private_dir(&tool.dir)?;
    let mut url = asset.url.clone();
    let reply = {
        let mut got = None;
        for _ in 0..=MAX_REDIRECTS {
            let host = allowed.check(&url).map_err(ToolError::Download)?.to_owned();
            let r = http.get(&url).map_err(ToolError::Download)?;
            if matches!(r.status, 301 | 302 | 303 | 307 | 308) {
                url = r.location.ok_or_else(|| {
                    ToolError::Download(format!("{host} redirected without an address"))
                })?;
                continue;
            }
            if r.status != 200 {
                return Err(ToolError::Download(format!("{host} answered {}", r.status)));
            }
            got = Some(r);
            break;
        }
        got.ok_or_else(|| ToolError::Download("too many redirects".into()))?
    };
    if reply.length.is_some_and(|n| n != asset.size) {
        return Err(ToolError::Download(
            "the file's size is not the pinned size: refused".into(),
        ));
    }
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stage = tool.dir.join(format!(
        ".dl-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let result = (|| {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o700);
        }
        let mut out = o
            .open(&stage)
            .map_err(|e| ToolError::Io(format!("{}: {e}", stage.display())))?;
        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
        let mut body = reply.body.take(asset.size + 1);
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        let deadline = Instant::now() + Duration::from_secs(900);
        loop {
            if cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            if Instant::now() > deadline {
                return Err(ToolError::Download(
                    "the download took longer than 15 minutes".into(),
                ));
            }
            let n = body
                .read(&mut buf)
                .map_err(|e| ToolError::Download(e.to_string()))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > asset.size {
                return Err(ToolError::Download(
                    "the file is larger than the pinned size: refused".into(),
                ));
            }
            ctx.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|e| ToolError::Io(e.to_string()))?;
            progress(total, asset.size);
        }
        out.sync_all().map_err(|e| ToolError::Io(e.to_string()))?;
        if total != asset.size || hex(ctx.finish().as_ref()) != asset.sha256 {
            return Err(ToolError::Changed(
                "the download is not the pinned build (its SHA-256 differs): it was deleted".into(),
            ));
        }
        std::fs::rename(&stage, tool.path()).map_err(|e| ToolError::Io(e.to_string()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&stage);
    }
    result.map(|()| tool.path())
}

/// Removes the installed file (no error when it is not there).
// gui-worker: files
pub fn remove(tool: &Tool) {
    let _ = std::fs::remove_file(tool.path());
}

/// What [`run`] starts: verified, ready to execute.
pub struct Prepared {
    /// argv[0]: `/proc/self/fd/N` or the private copy.
    pub program: PathBuf,
    /// The SHA-256 that was verified.
    pub sha256: String,
    /// The sealed in-memory file (Linux), kept open for the child.
    #[allow(dead_code)]
    mem: Option<MemFile>,
    cleanup: Option<PathBuf>,
}

impl Prepared {
    /// The tool runs from a sealed in-memory file.
    pub fn is_memfd(&self) -> bool {
        self.mem.is_some()
    }

    #[cfg(unix)]
    fn mem_fd(&self) -> Option<i32> {
        use std::os::fd::AsRawFd;
        self.mem.as_ref().map(|f| f.as_raw_fd())
    }

    /// A stand-in that is not verified (never used outside this module).
    fn none() -> Prepared {
        Prepared {
            program: PathBuf::new(),
            sha256: String::new(),
            mem: None,
            cleanup: None,
        }
    }
}

impl Drop for Prepared {
    // gui-worker: removes the private copy (a worker drops it)
    fn drop(&mut self) {
        if let Some(d) = self.cleanup.take() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

// gui-worker: only workers call this (files and processes)
#[cfg(unix)]
fn check_folder(dir: &Path) -> Result<(), ToolError> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(dir).map_err(|_| ToolError::NotInstalled)?;
    if !m.is_dir() {
        return Err(ToolError::Unsafe(format!(
            "{} is not a plain folder (a link?): no tool is run from it",
            dir.display()
        )));
    }
    // SAFETY: geteuid has no arguments and cannot fail
    if m.uid() != unsafe { libc::geteuid() } {
        return Err(ToolError::Unsafe(format!(
            "{} is not owned by you: no tool is run from it",
            dir.display()
        )));
    }
    if m.mode() & 0o077 != 0 {
        return Err(ToolError::Unsafe(format!(
            "{} can be read or changed by others (mode {:o}): chmod 700 it. No tool is run from it",
            dir.display(),
            m.mode() & 0o777
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_folder(_dir: &Path) -> Result<(), ToolError> {
    Ok(())
}

// gui-worker: only workers call this (files and processes)
fn open_tool(path: &Path) -> Result<std::fs::File, ToolError> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // (a link is never followed)
        o.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let f = o.open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ToolError::NotInstalled
        } else {
            ToolError::Unsafe(format!("{} cannot be opened safely: {e}", path.display()))
        }
    })?;
    let m = f.metadata().map_err(|e| ToolError::Io(e.to_string()))?;
    if !m.is_file() {
        return Err(ToolError::Unsafe(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no arguments and cannot fail
        if m.uid() != unsafe { libc::geteuid() } {
            return Err(ToolError::Unsafe(format!(
                "{} is not owned by you: it is not run",
                path.display()
            )));
        }
        if m.mode() & 0o022 != 0 {
            return Err(ToolError::Unsafe(format!(
                "{} is writable by others: it is not run",
                path.display()
            )));
        }
    }
    Ok(f)
}

/// SHA-256 of what is read from `src`, written to `dst` on the way; more
/// than `limit` bytes is a different file.
fn copy_hashing(
    src: &mut impl Read,
    mut dst: Option<&mut dyn Write>,
    limit: u64,
) -> Result<String, ToolError> {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = src
            .read(&mut buf)
            .map_err(|e| ToolError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limit {
            return Err(changed());
        }
        ctx.update(&buf[..n]);
        if let Some(d) = dst.as_mut() {
            d.write_all(&buf[..n])
                .map_err(|e| ToolError::Io(e.to_string()))?;
        }
    }
    Ok(hex(ctx.finish().as_ref()))
}

fn changed() -> ToolError {
    ToolError::Changed(
        "apkeep on disk is not the pinned build (its SHA-256 differs): it is not run. Delete it and install the tool again".into(),
    )
}

/// The tests: use the private copy even where a sealed memfd works (the
/// way Windows and the systems without memfd run the tool).
#[doc(hidden)]
pub static FORCE_PRIVATE_COPY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

// gui-worker: only workers call this (files and processes)
#[cfg(target_os = "linux")]
fn memfd_exec_allowed() -> bool {
    if FORCE_PRIVATE_COPY.load(std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    // (vm.memfd_noexec: 0 allows, 1 makes files without MFD_EXEC non
    // executable - which is why MFD_EXEC is asked for below - and 2
    // forbids executing any memfd)
    match std::fs::read_to_string("/proc/sys/vm/memfd_noexec") {
        Ok(s) => s.trim().parse::<i32>().unwrap_or(0) < 2,
        Err(_) => true,
    }
}

/// `MFD_EXEC` (Linux 6.3): this memfd is meant to be executed.
#[cfg(target_os = "linux")]
const MFD_EXEC: libc::c_uint = 0x0010;

/// A sealable memfd that can be executed, or none when the system will
/// not have it (the caller then uses the private copy).
// gui-worker: a system call
#[cfg(target_os = "linux")]
fn exec_memfd() -> Option<MemFile> {
    use std::os::fd::FromRawFd;
    let make = |flags: libc::c_uint| {
        // SAFETY: a plain system call with a NUL-terminated name
        unsafe { libc::memfd_create(c"buddy-apkeep".as_ptr(), flags) }
    };
    let base = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
    let mut fd = make(base | MFD_EXEC);
    if fd < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
        // (before Linux 6.3 the flag is unknown, and every memfd can run)
        fd = make(base);
    }
    if fd < 0 {
        return None;
    }
    // SAFETY: fd is a new descriptor nobody else owns
    Some(unsafe { MemFile::from_raw_fd(fd) })
}

/// Whether the file may be executed (a memfd the system made non
/// executable has no execute bit, and none can be added).
#[cfg(target_os = "linux")]
fn can_exec(f: &MemFile) -> bool {
    use std::os::unix::fs::PermissionsExt;
    f.metadata()
        .is_ok_and(|m| m.permissions().mode() & 0o100 != 0)
}

// gui-worker: only workers call this (files and processes)
#[cfg(target_os = "linux")]
fn sealed_memfd(
    src: &mut MemFile,
    want: &str,
    limit: u64,
) -> Result<Option<(MemFile, String)>, ToolError> {
    if !memfd_exec_allowed() {
        return Ok(None);
    }
    let Some(mut mem) = exec_memfd() else {
        return Ok(None);
    };
    if !can_exec(&mem) {
        return Ok(None);
    }
    let digest = copy_hashing(src, Some(&mut mem), limit)?;
    if digest != want {
        return Err(changed());
    }
    use std::os::fd::AsRawFd;
    // SAFETY: fchmod and fcntl on the descriptor this function owns
    unsafe {
        libc::fchmod(mem.as_raw_fd(), 0o500);
        libc::fcntl(
            mem.as_raw_fd(),
            libc::F_ADD_SEALS,
            libc::F_SEAL_SEAL | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE,
        );
    }
    Ok(Some((mem, digest)))
}

/// Verifies the installed tool and gives what to execute: the bytes that
/// are hashed are the bytes that run.
// gui-worker: files
pub fn prepare(tool: &Tool) -> Result<Prepared, ToolError> {
    prepare_inner(tool, true)
}

/// Like [`prepare`], always as a private copy (where a sealed memfd cannot
/// be started: a security module, a sysctl).
// gui-worker: files
pub fn prepare_private(tool: &Tool) -> Result<Prepared, ToolError> {
    prepare_inner(tool, false)
}

// gui-worker: files
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn prepare_inner(tool: &Tool, allow_memfd: bool) -> Result<Prepared, ToolError> {
    let asset = tool.support().map_err(ToolError::Unsupported)?.clone();
    let path = tool.path();
    let dir = path.parent().unwrap_or(Path::new("."));
    check_folder(dir)?;
    let mut src = open_tool(&path)?;
    #[cfg(target_os = "linux")]
    if allow_memfd && let Some((mem, digest)) = sealed_memfd(&mut src, &asset.sha256, asset.size)? {
        use std::os::fd::AsRawFd;
        let program = PathBuf::from(format!("/proc/self/fd/{}", mem.as_raw_fd()));
        return Ok(Prepared {
            program,
            sha256: digest,
            mem: Some(mem),
            cleanup: None,
        });
    }
    // (no memfd: a private copy, hashed on the way and once more)
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let run_dir = dir.join(format!(
        ".run-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    private_dir(&run_dir)?;
    let mut prepared = Prepared::none();
    prepared.cleanup = Some(run_dir.clone());
    let copy = run_dir.join(path.file_name().unwrap_or(std::ffi::OsStr::new(NAME)));
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o700);
        }
        let mut dst = o.open(&copy).map_err(|e| ToolError::Io(e.to_string()))?;
        let digest = copy_hashing(&mut src, Some(&mut dst), asset.size)?;
        dst.sync_all().map_err(|e| ToolError::Io(e.to_string()))?;
        if digest != asset.sha256 {
            return Err(changed());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o500));
    }
    let mut again = open_tool(&copy)?;
    if copy_hashing(&mut again, None, asset.size)? != asset.sha256 {
        return Err(changed());
    }
    prepared.program = copy;
    prepared.sha256 = asset.sha256;
    Ok(prepared)
}

// ------------------------------------------------------------------ running

/// The environment of the tool: a private HOME and XDG folders, a bare
/// PATH, the proxy and certificate variables - nothing else of the user's.
pub fn minimal_env(home: &Path) -> Vec<(String, String)> {
    let h = |p: &str| home.join(p).display().to_string();
    let mut env = vec![
        ("HOME".to_owned(), home.display().to_string()),
        ("XDG_CONFIG_HOME".to_owned(), h(".config")),
        ("XDG_DATA_HOME".to_owned(), h(".local/share")),
        ("XDG_STATE_HOME".to_owned(), h(".local/state")),
        ("XDG_CACHE_HOME".to_owned(), h(".cache")),
        ("TMPDIR".to_owned(), home.display().to_string()),
        (
            "PATH".to_owned(),
            if cfg!(unix) {
                "/usr/bin:/bin".to_owned()
            } else {
                std::env::var("PATH").unwrap_or_default()
            },
        ),
        ("LANG".to_owned(), "C.UTF-8".to_owned()),
    ];
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
    ] {
        if let Some(v) = std::env::var_os(name) {
            env.push((name.to_owned(), v.to_string_lossy().into_owned()));
        }
    }
    if cfg!(windows) {
        env.push(("USERPROFILE".to_owned(), home.display().to_string()));
        env.push(("APPDATA".to_owned(), h("AppData")));
    }
    env
}

/// What to run.
#[derive(Clone)]
pub struct RunSpec<'a> {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: &'a Path,
    pub stdin: Vec<u8>,
    pub timeout: Duration,
}

/// What the tool said.
#[derive(Clone, Debug, Default)]
pub struct RunOut {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunError {
    Start(String),
    Cancelled,
    TimedOut(u64),
    /// The tick said stop (the tool wrote more than the limit).
    Stopped,
}

/// The process groups of the tools running now: quitting kills them at
/// once (a thread that waits for its tool may not get the time to).
static LIVE: Mutex<Vec<u32>> = Mutex::new(Vec::new());

struct Live(u32);

impl Live {
    // gui-worker: a lock
    fn new(pid: u32) -> Live {
        LIVE.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
        Live(pid)
    }
}

impl Drop for Live {
    // gui-worker: a lock
    fn drop(&mut self) {
        LIVE.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|p| *p != self.0);
    }
}

/// Kills every tool that runs now, with what it started.
// gui-worker: kills processes
pub fn kill_live() {
    let pids: Vec<u32> = LIVE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for pid in pids {
        #[cfg(unix)]
        // SAFETY: kill on the process group a tool of ours leads
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// Ends the process and everything it started.
/// No console window on Windows (the program is a window-subsystem one),
/// and the tool in a process group of its own there too.
fn no_window(c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
        c.creation_flags(0x0000_0200 | 0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = c;
}

/// Whether the process that started us is gone: a child whose parent is
/// no longer the one recorded before the fork was re-parented (to init,
/// or to a subreaper). Not "the parent is 1": buddy may be PID 1 itself.
#[cfg(target_os = "linux")]
fn parent_gone(recorded: i32, now: i32) -> bool {
    now != recorded
}

/// Starts the process; a program file that another thread holds open for
/// writing a moment longer (ETXTBSY: its fork between the write and our
/// exec) is tried again, a few times, with a short pause (review 2, L-A).
// gui-worker: sleeps a little; only workers start tools
fn spawn_retry(
    mut start: impl FnMut() -> std::io::Result<std::process::Child>,
) -> std::io::Result<std::process::Child> {
    let mut tries = 0;
    loop {
        match start() {
            Err(e) if tries < SPAWN_RETRIES && crate::update::busy(&e) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25 * tries as u64));
            }
            r => return r,
        }
    }
}

/// How often a start that finds the program file busy is repeated.
const SPAWN_RETRIES: u32 = 8;

/// The tool has ended, said without taking its exit status: the zombie
/// keeps its process number (and so its group's) reserved until [`reap`],
/// so the group can still be killed safely after it (review 2, I3).
#[cfg(unix)]
fn has_exited(child: &std::process::Child) -> std::io::Result<bool> {
    // SAFETY: an all-zero siginfo_t is a valid value to pass to waitid
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: waitid on our own child; WNOWAIT leaves it waitable
    let r = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id() as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // (with WNOHANG and nothing to report si_pid stays 0)
    // SAFETY: reading the field waitid fills in
    Ok(unsafe { info.si_pid() } != 0)
}

/// Takes the exit status; the tool leaves the live list first (a kill of
/// the list's groups never meets a reused number).
fn reap(
    child: &mut std::process::Child,
    live: &mut Option<Live>,
) -> std::io::Result<std::process::ExitStatus> {
    live.take();
    child.wait()
}

// gui-worker: only workers call this (files and processes)
fn kill_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // SAFETY: kill on the process group the child leads
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &child.id().to_string()])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

// gui-worker: only workers call this (files and processes)
fn pump(
    mut s: impl Read + Send + 'static,
    into: Arc<Mutex<(Vec<u8>, bool)>>,
    max: usize,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = s.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut g = into.lock().unwrap_or_else(|e| e.into_inner());
            let room = max.saturating_sub(g.0.len());
            g.0.extend_from_slice(&buf[..n.min(room)]);
            if n > room {
                g.1 = true;
            }
        }
    })
}

/// Runs the prepared tool. `tick` is called about every 300 ms (progress);
/// when it returns true the process group is ended and the result is
/// [`RunError::Stopped`];
/// `stop_when(stdout so far)` true ends the process group at once (the
/// cookie exchange: the process lives no longer than it has to).
/// [`run`], and when the system will not start the sealed in-memory file
/// (a security module, a sysctl), once more from a private copy.
// gui-worker: starts a process
pub fn run_or_copy(
    tool: &Tool,
    prep: &mut Prepared,
    spec: RunSpec<'_>,
    cancel: &Cancel,
    tick: &mut dyn FnMut() -> bool,
    stop_when: Option<&dyn Fn(&str) -> bool>,
) -> Result<RunOut, RunError> {
    match run(prep, spec.clone(), cancel, tick, stop_when) {
        Err(RunError::Start(_)) if prep.is_memfd() => {
            *prep = prepare_private(tool).map_err(|e| RunError::Start(e.to_string()))?;
            run(prep, spec, cancel, tick, stop_when)
        }
        r => r,
    }
}

// gui-worker: starts a process
// (The parent-death signal follows the thread that starts the tool: this
// function must stay on the thread that waits for it, never move to a
// short-lived helper thread.)
pub fn run(
    prep: &Prepared,
    spec: RunSpec<'_>,
    cancel: &Cancel,
    tick: &mut dyn FnMut() -> bool,
    stop_when: Option<&dyn Fn(&str) -> bool>,
) -> Result<RunOut, RunError> {
    let mut c = Command::new(&prep.program);
    no_window(&mut c);
    c.args(&spec.args)
        .env_clear()
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .current_dir(spec.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
        let mem = prep.mem_fd();
        // (the parent as it is before the fork: buddy may itself be PID 1
        // of a container, so "my parent is 1" does not mean "buddy ended")
        #[cfg(target_os = "linux")]
        // SAFETY: getpid has no preconditions
        let parent = unsafe { libc::getpid() };
        // SAFETY: only async-signal-safe calls between fork and exec
        // (fcntl, prctl, getppid): the sealed file stays open in the child
        // (a script stand-in needs it by its path), and the child dies
        // with buddy even when buddy is killed (the parent-death signal
        // follows the thread that started it: this one waits for the tool)
        unsafe {
            c.pre_exec(move || {
                if let Some(fd) = mem {
                    let fl = libc::fcntl(fd, libc::F_GETFD);
                    if fl >= 0 {
                        libc::fcntl(fd, libc::F_SETFD, fl & !libc::FD_CLOEXEC);
                    }
                }
                #[cfg(target_os = "linux")]
                {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong);
                    // (buddy may have ended between fork and here)
                    if parent_gone(parent, libc::getppid()) {
                        libc::_exit(1);
                    }
                }
                Ok(())
            });
        }
    }
    let mut child = spawn_retry(|| c.spawn()).map_err(|e| RunError::Start(e.to_string()))?;
    let mut live = Some(Live::new(child.id()));
    let out = Arc::new(Mutex::new((Vec::new(), false)));
    let err = Arc::new(Mutex::new((Vec::new(), false)));
    let mut readers = Vec::new();
    if let Some(s) = child.stdout.take() {
        readers.push(pump(s, out.clone(), MAX_OUTPUT));
    }
    if let Some(s) = child.stderr.take() {
        readers.push(pump(s, err.clone(), MAX_OUTPUT));
    }
    if let Some(mut si) = child.stdin.take() {
        let data = spec.stdin.clone();
        std::thread::spawn(move || {
            let _ = si.write_all(&data);
            let _ = si.flush();
        });
    }
    let started = Instant::now();
    let mut last_tick = Instant::now() - Duration::from_secs(1);
    let status = loop {
        #[cfg(unix)]
        let gone = has_exited(&child);
        #[cfg(not(unix))]
        let gone = child.try_wait().map(|s| s.is_some());
        match gone {
            Ok(true) => {
                // (still a zombie: its group is killed before the number
                // can be reused, then it is reaped)
                kill_group(&mut child);
                let s = reap(&mut child, &mut live).map_err(|e| RunError::Start(e.to_string()))?;
                break s.code();
            }
            Ok(false) => {}
            Err(e) => {
                kill_group(&mut child);
                let _ = reap(&mut child, &mut live);
                return Err(RunError::Start(e.to_string()));
            }
        }
        if last_tick.elapsed() > Duration::from_millis(300) {
            last_tick = Instant::now();
            if tick() {
                kill_group(&mut child);
                let _ = reap(&mut child, &mut live);
                return Err(RunError::Stopped);
            }
        }
        if cancel.is_cancelled() {
            kill_group(&mut child);
            let _ = reap(&mut child, &mut live);
            return Err(RunError::Cancelled);
        }
        if let Some(f) = stop_when {
            let so_far = String::from_utf8_lossy(&out.lock().unwrap_or_else(|e| e.into_inner()).0)
                .into_owned();
            if f(&so_far) {
                kill_group(&mut child);
                let _ = reap(&mut child, &mut live);
                break None;
            }
        }
        if started.elapsed() > spec.timeout {
            kill_group(&mut child);
            let _ = reap(&mut child, &mut live);
            return Err(RunError::TimedOut(spec.timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    // (the readers end when the pipes close: all that was written is read;
    // a process that escaped the group and holds a pipe costs 2 s at most)
    let wait = Instant::now();
    while readers.iter().any(|r| !r.is_finished()) && wait.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let take = |m: &Arc<Mutex<(Vec<u8>, bool)>>| {
        let g = m.lock().unwrap_or_else(|e| e.into_inner());
        (String::from_utf8_lossy(&g.0).into_owned(), g.1)
    };
    let (stdout, t1) = take(&out);
    let (stderr, t2) = take(&err);
    Ok(RunOut {
        status,
        stdout,
        stderr,
        truncated: t1 || t2,
    })
}

// ------------------------------------------------------- reading its output

/// Hides what must never be shown or logged: the given values and
/// anything shaped like one of Google's tokens.
pub fn scrub(text: &str, secrets: &[&str]) -> String {
    let mut s = text.to_owned();
    for v in secrets.iter().filter(|v| v.len() >= 4) {
        s = s.replace(v, "<hidden>");
    }
    for prefix in ["aas_et/", "oauth2_4/", "ya29."] {
        let mut out = String::with_capacity(s.len());
        let mut rest = s.as_str();
        while let Some(i) = rest.find(prefix) {
            out.push_str(&rest[..i]);
            out.push_str("<hidden>");
            let tail = &rest[i + prefix.len()..];
            let end = tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || "_-./=+".contains(c)))
                .unwrap_or(tail.len());
            rest = &tail[end..];
        }
        out.push_str(rest);
        s = out;
    }
    s
}

fn token_chars(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "_-./=+".contains(c))
}

/// `aas_et/...`: the long-lived token.
pub fn is_aas_token(s: &str) -> bool {
    s.strip_prefix("aas_et/")
        .is_some_and(|r| (16..=4096).contains(&r.len()) && token_chars(r))
}

/// `oauth2_4/...`: the one-time cookie.
pub fn is_oauth_token(s: &str) -> bool {
    s.strip_prefix("oauth2_4/")
        .is_some_and(|r| (16..=4096).contains(&r.len()) && token_chars(r))
}

/// The AAS token on a line of its own in the exchange's output.
pub fn find_aas(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| is_aas_token(l))
        .map(str::to_owned)
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            } else {
                it.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Why apkeep's run was not a download (from its words).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Judged {
    /// Google would not hand the app out to this account.
    NotAvailable,
    /// The token was refused.
    LoginRefused,
    /// Google wants the account to accept its terms.
    GoogleTerms,
    /// An error of the network or of Google's side.
    Network,
    /// Not what the tool says when it works or fails.
    Garbage,
}

/// Success is exit status 0 and one line that is exactly the tool's
/// success line - never a line that merely contains it, and never any
/// billing wording.
pub fn judge(out: &RunOut, package: &str) -> Result<(), Judged> {
    let all = strip_ansi(&format!("{}\n{}", out.stdout, out.stderr));
    let low = all.to_lowercase();
    // (the package name is not billing wording: org.example.payment is an app)
    let words = low.replace(&package.to_lowercase(), "");
    let billing = ["billing", "checkout", "payment", "purchase"]
        .iter()
        .any(|w| words.contains(w));
    if out.status == Some(0)
        && !billing
        && !out.truncated
        && strip_ansi(&out.stdout)
            .lines()
            .any(|l| l.trim() == format!("{package} downloaded successfully!"))
    {
        return Ok(());
    }
    if low.contains("invalid app response") {
        return Err(Judged::NotAvailable);
    }
    if low.contains("terms of service") && low.contains("accept") {
        return Err(Judged::GoogleTerms);
    }
    if low.contains("could not log in")
        || low.contains("authentication")
        || (low.contains("login") && low.contains("fail"))
        || low.contains("bad authentication")
    {
        return Err(Judged::LoginRefused);
    }
    if low.contains("an error has occurred")
        || low.contains("skipping")
        || low.contains("connection")
        || low.contains("network")
        || low.contains("timed out")
        || low.contains("dns")
    {
        return Err(Judged::Network);
    }
    Err(Judged::Garbage)
}

/// What a download left in the drop folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Path below the drop folder.
    pub rel: PathBuf,
    /// The name buddy gives it: `base.apk` or `split_NAME.apk`.
    pub name: String,
    pub base: bool,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CollectError {
    /// The tool made something that is not a plain file, or a name that
    /// apkeep does not make.
    BadEntry(String),
    TooBig,
    NoBase,
}

/// Limits of what the tool may write.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_file: u64,
    pub max_total: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_file: 2 << 30,
            max_total: 6 << 30,
        }
    }
}

fn split_part(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && !s.contains("..")
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

/// Strictly: only the file names apkeep makes (`PKG.apk`, `PKG.SPLIT.apk`),
/// plain files only (no link, no folder), bounded sizes. Names on disk
/// come from here, never from the tool.
// gui-worker: reads the file system
pub fn collect(root: &Path, package: &str, limits: Limits) -> Result<Vec<Found>, CollectError> {
    let mut found: Vec<Found> = Vec::new();
    let mut total = 0u64;
    for folder in [root.to_path_buf(), root.join(package)] {
        let rd = match std::fs::read_dir(&folder) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let mut names: Vec<std::ffi::OsString> =
            rd.filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        names.sort();
        for n in names {
            let shown: String = n.to_string_lossy().chars().take(40).collect();
            let m = std::fs::symlink_metadata(folder.join(&n))
                .map_err(|e| CollectError::BadEntry(e.to_string()))?;
            if m.is_dir() && folder == root && n == std::ffi::OsStr::new(package) {
                continue;
            }
            if !m.is_file() {
                return Err(CollectError::BadEntry(format!(
                    "{shown:?} is not a plain file"
                )));
            }
            total += m.len();
            if m.len() > limits.max_file || total > limits.max_total {
                return Err(CollectError::TooBig);
            }
            let name = n
                .to_str()
                .ok_or_else(|| CollectError::BadEntry(format!("{shown:?}")))?;
            let rel = folder
                .strip_prefix(root)
                .unwrap_or(Path::new(""))
                .join(name);
            let (final_name, base) = if name == format!("{package}.apk") {
                ("base.apk".to_owned(), true)
            } else if let Some(mid) = name
                .strip_prefix(&format!("{package}."))
                .and_then(|r| r.strip_suffix(".apk"))
                .filter(|m| split_part(m))
            {
                (format!("split_{mid}.apk"), false)
            } else {
                return Err(CollectError::BadEntry(format!(
                    "the file name {shown:?} is not one apkeep makes"
                )));
            };
            found.push(Found {
                rel,
                name: final_name,
                base,
                size: m.len(),
            });
        }
    }
    let mut names: Vec<&String> = found.iter().map(|f| &f.name).collect();
    names.sort();
    if names.windows(2).any(|w| w[0] == w[1]) {
        return Err(CollectError::BadEntry("the same file twice".into()));
    }
    if !found.iter().any(|f| f.base) {
        return Err(CollectError::NoBase);
    }
    Ok(found)
}

/// A sentence about who can read the one-time cookie from the process
/// list while it is exchanged ("" when nobody else can).
// gui-worker: reads /proc
pub fn argv_exposure_note() -> String {
    if cfg!(target_os = "linux") {
        if let Ok(m) = std::fs::read_to_string("/proc/self/mountinfo")
            && m.lines().any(|l| {
                l.contains(" - proc ")
                    && [
                        "hidepid=1",
                        "hidepid=2",
                        "hidepid=noaccess",
                        "hidepid=invisible",
                        "hidepid=4",
                    ]
                    .iter()
                    .any(|h| l.contains(h))
            })
        {
            return String::new();
        }
        if let Ok(p) = std::fs::read_to_string("/etc/passwd") {
            let others = p
                .lines()
                .filter_map(|l| {
                    let f: Vec<&str> = l.split(':').collect();
                    let uid = f.get(2)?.parse::<u32>().ok()?;
                    let shell = f.get(6)?;
                    ((1000..60000).contains(&uid)
                        && !shell.ends_with("nologin")
                        && !shell.ends_with("false")
                        && uid != current_uid())
                    .then_some(())
                })
                .count();
            if others == 0 {
                return String::new();
            }
        }
    }
    "For the few seconds the one-time cookie is exchanged it is on apkeep's command line, which other users of this computer can read (their programs could use it before buddy does). Do this only on a computer you alone use, or paste an AAS token you already have: it only ever goes through standard input.".into()
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: geteuid has no arguments and cannot fail
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn current_uid() -> u32 {
    u32::MAX
}

#[cfg(all(test, target_os = "linux"))]
mod memfd_tests {
    use super::*;

    /// `vm.memfd_noexec=1` makes a memfd made without `MFD_EXEC` a file that
    /// cannot run (review 1, L1): ours is asked to be executable, and a
    /// file that cannot run is noticed before anything is copied into it.
    #[test]
    fn the_tool_memfd_is_executable_and_a_noexec_one_is_noticed() {
        let m = exec_memfd().expect("memfd works here");
        assert!(can_exec(&m), "asked for MFD_EXEC, it must be runnable");
        // what the system makes of a memfd without the flag under
        // vm.memfd_noexec=1 (Linux 6.3+; older kernels do not know the flag)
        // SAFETY: a plain system call with a NUL-terminated name
        let fd = unsafe { libc::memfd_create(c"buddy-test".as_ptr(), 0x0008 | libc::MFD_CLOEXEC) };
        if fd >= 0 {
            use std::os::fd::FromRawFd;
            // SAFETY: a new descriptor nobody else owns
            let noexec = unsafe { MemFile::from_raw_fd(fd) };
            assert!(!can_exec(&noexec), "a no-exec memfd is told apart");
        }
    }

    /// The flag is not an error on a system that knows nothing of it.
    #[test]
    fn the_exec_flag_is_the_documented_one() {
        assert_eq!(MFD_EXEC, 0x10);
    }
}

// gui-worker: tests
#[cfg(all(test, unix))]
mod start_tests {
    use super::*;

    /// Review 2, L-C: buddy as PID 1 of a container is the real parent of
    /// its tool; only a changed parent means buddy ended.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_parent_that_is_pid_1_is_not_a_dead_parent() {
        assert!(!parent_gone(1, 1), "buddy is PID 1: its child is fine");
        assert!(!parent_gone(4242, 4242));
        assert!(parent_gone(4242, 1), "re-parented to init");
        assert!(parent_gone(4242, 77), "re-parented to a subreaper");
    }

    /// Review 2, L-A: a busy program file is tried again, a bounded number
    /// of times; another error is not.
    #[test]
    fn a_busy_program_file_is_tried_again_but_not_forever() {
        let busy = || std::io::Error::from_raw_os_error(libc::ETXTBSY);
        // unix-only: a test
        let truth = || Command::new("true").spawn();
        let mut n = 0;
        let r = spawn_retry(|| {
            n += 1;
            if n <= 3 { Err(busy()) } else { truth() }
        });
        let mut c = r.expect("started after three busy answers");
        assert!(c.wait().unwrap().success());
        assert_eq!(n, 4);

        let mut n = 0;
        let r = spawn_retry(|| {
            n += 1;
            Err(busy())
        });
        assert!(r.is_err());
        assert_eq!(n, SPAWN_RETRIES + 1, "bounded");

        // unix-only: a test
        let missing = || Command::new("/nonexistent/tool").spawn();
        let mut n = 0;
        let r = spawn_retry(|| {
            n += 1;
            missing()
        });
        assert!(r.is_err());
        assert_eq!(n, 1, "a missing program is not retried");
    }

    /// Review 2, I3: the end of the tool is seen without taking its exit
    /// status: the process number stays reserved (a zombie) while the group
    /// is signalled, and the status is still there to take afterwards.
    #[test]
    fn an_exit_is_seen_without_reaping_the_process_number() {
        use std::os::unix::process::CommandExt;
        // unix-only: a test
        let mut c = Command::new("sh");
        c.args(["-c", "exit 3"]).process_group(0);
        let mut child = c.spawn().unwrap();
        let t = Instant::now();
        while !has_exited(&child).unwrap() {
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        // SAFETY: signal 0 only asks whether the process exists
        let alive = unsafe { libc::kill(child.id() as i32, 0) };
        assert_eq!(alive, 0, "still a zombie: the number is not free");
        // seen again, still
        assert!(has_exited(&child).unwrap());
        let mut live = None;
        assert_eq!(reap(&mut child, &mut live).unwrap().code(), Some(3));
    }
}
