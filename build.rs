//! The Windows program gets its icon (Explorer, the Start menu, the task
//! bar before the window is up): packaging/windows/axross-android-buddy.ico
//! as a `.res` handed to MSVC's linker. Nothing on other systems, or with
//! the GNU toolchain on Windows (whose linker takes no `.res`: the window
//! still sets its icon when it opens).

#[path = "packaging/windows/res.rs"]
mod res;

fn main() {
    const ICO: &str = "packaging/windows/axross-android-buddy.ico";
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=packaging/windows/res.rs");
    println!("cargo:rerun-if-changed={ICO}");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    let ico = std::fs::read(ICO).unwrap_or_else(|e| panic!("{ICO}: {e}"));
    let res = res::ico_to_res(&ico).unwrap_or_else(|e| panic!("{ICO}: {e}"));
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"))
        .join("axross-android-buddy.res");
    std::fs::write(&out, res).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    println!("cargo:rustc-link-arg-bins={}", out.display());
}
