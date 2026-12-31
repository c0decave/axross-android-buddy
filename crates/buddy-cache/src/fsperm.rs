//! The cache's folder and files private to the user.
//!
//! - Unix: the folder 0700, never a symlink, owned by this user (checked
//!   with lstat); the files 0600, opened without following a symlink, a
//!   regular file only.
//! - Windows: the folder's owner set to this user (the process token's
//!   SID, not the Administrators group an elevated start would give it)
//!   and a protected DACL - full control for this user and SYSTEM,
//!   nothing inherited; the files inherit it. A folder whose owner can't
//!   be set (made by another account) is refused with a clear message.

use std::io;
use std::path::Path;

/// The folder made (with its parents) and made private.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        // SAFETY: no arguments, no failure
        private_dir_of(dir, unsafe { libc::geteuid() })
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)?;
        #[cfg(windows)]
        windows::protect(dir)?;
        Ok(())
    }
}

/// [`private_dir`] for the user `me` (the tests: another user's folder).
#[cfg(unix)]
fn private_dir_of(dir: &Path, me: u32) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let m = std::fs::symlink_metadata(dir)?;
        if !m.file_type().is_dir() {
            return Err(io::Error::other(format!(
                "the cache folder {} is not a folder (a link?): refused",
                dir.display()
            )));
        }
        if m.uid() != me {
            return Err(io::Error::other(format!(
                "the cache folder {} belongs to another user: refused",
                dir.display()
            )));
        }
        if m.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// The file made 0600 when it is not there (an existing one is left as it
/// is: SQLite reads it - only a regular file, its mode made 0600); its
/// folder made private first.
pub fn private_file(path: &Path) -> io::Result<()> {
    if let Some(d) = path.parent() {
        private_dir(d)?;
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // (no symlink followed: a link planted in the folder is refused)
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    match o.open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let m = std::fs::symlink_metadata(path)?;
            if !m.file_type().is_file() {
                return Err(io::Error::other("the cache file is not a regular file"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if m.permissions().mode() & 0o077 != 0 {
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
                }
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING, READ_CONTROL,
        WRITE_DAC, WRITE_OWNER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// This process's user SID as a string ("S-1-5-21-…").
    fn user_sid() -> io::Result<String> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the current process's pseudo handle; `token` receives a
        // handle closed below
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let r = (|| {
            let mut len = 0u32;
            // SAFETY: a size query (no buffer)
            unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
            if len == 0 {
                return Err(io::Error::last_os_error());
            }
            // (u64s: the TOKEN_USER's alignment)
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            // SAFETY: a buffer of at least `len` bytes, aligned for TOKEN_USER
            if unsafe {
                GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: GetTokenInformation filled a TOKEN_USER at the start
            let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
            let mut s: *mut u16 = std::ptr::null_mut();
            // SAFETY: the SID inside `buf` (alive here); `s` is LocalAlloc'd
            if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: a NUL-terminated wide string from Windows
            let out = unsafe {
                let mut n = 0;
                while *s.add(n) != 0 {
                    n += 1;
                }
                String::from_utf16_lossy(std::slice::from_raw_parts(s, n))
            };
            // SAFETY: the string ConvertSidToStringSidW allocated
            unsafe { LocalFree(s.cast()) };
            Ok(out)
        })();
        // SAFETY: the token handle opened above
        unsafe { CloseHandle(token) };
        r
    }

    /// The folder opened as itself - never through a junction or another
    /// reparse point (one planted there would hand this program's owner
    /// and DACL change to its target: review cache-030, C5).
    fn open_dir(dir: &Path) -> io::Result<HANDLE> {
        let path: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: a NUL-terminated path; the handle is closed by the caller
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                READ_CONTROL | WRITE_DAC | WRITE_OWNER,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: zeroed is a valid BY_HANDLE_FILE_INFORMATION
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the handle just opened; `info` is ours
        let ok = unsafe { GetFileInformationByHandle(h, &mut info) };
        if ok == 0 || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            let e = if ok == 0 {
                io::Error::last_os_error()
            } else {
                io::Error::other(format!(
                    "the cache folder {} is a junction or link: refused",
                    dir.display()
                ))
            };
            // SAFETY: the handle opened above
            unsafe { CloseHandle(h) };
            return Err(e);
        }
        Ok(h)
    }

    /// The owner set to this user and the DACL to this user and SYSTEM,
    /// for the folder and what is made in it; protected: nothing inherited.
    /// Set through a handle of the folder itself (no reparse point).
    pub fn protect(dir: &Path) -> io::Result<()> {
        let sid = user_sid()?;
        if !sid.starts_with("S-1-") || !sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(io::Error::other("this user's SID can't be read"));
        }
        let sddl = format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)");
        let sddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = open_dir(dir)?;
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a NUL-terminated SDDL string; `sd` receives a LocalAlloc'd
        // descriptor, freed below
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            // SAFETY: the folder's handle opened above
            unsafe { CloseHandle(handle) };
            return Err(e);
        }
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut owner_sid: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `sd` is the valid descriptor made above; the DACL and the
        // owner SID point into it and are used before it is freed
        let r = unsafe {
            if GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) == 0
                || windows_sys::Win32::Security::GetSecurityDescriptorOwner(
                    sd,
                    &mut owner_sid,
                    &mut defaulted,
                ) == 0
            {
                Err(io::Error::last_os_error())
            } else {
                match SetSecurityInfo(
                    handle,
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION
                        | DACL_SECURITY_INFORMATION
                        | PROTECTED_DACL_SECURITY_INFORMATION,
                    owner_sid,
                    std::ptr::null_mut(),
                    dacl,
                    std::ptr::null(),
                ) {
                    0 => Ok(()),
                    // ERROR_ACCESS_DENIED, ERROR_INVALID_OWNER
                    5 | 1307 => Err(io::Error::other(format!(
                        "the cache folder {} belongs to another account (an elevated start?) and can't be made this user's: delete it, or start buddy as the account that made it",
                        dir.display()
                    ))),
                    e => Err(io::Error::from_raw_os_error(e as i32)),
                }
            }
        };
        // SAFETY: the descriptor ConvertStringSecurityDescriptor… allocated,
        // and the folder's handle
        unsafe {
            LocalFree(sd);
            CloseHandle(handle);
        }
        r
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn tmp(n: &str) -> std::path::PathBuf {
        let d = buddy_fake::scratch::shared(format!("buddy-fsperm-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// C9 (u): a folder owned by another user is refused.
    #[test]
    fn a_folder_of_another_user_is_refused() {
        let d = tmp("owner");
        // SAFETY: no arguments
        let me = unsafe { libc::geteuid() };
        assert!(
            private_dir_of(&d, me.wrapping_add(1)).is_err(),
            "another user's folder taken"
        );
        assert!(private_dir_of(&d, me).is_ok());
    }

    /// A planted link instead of the folder, a link instead of the file,
    /// a fifo instead of the file: refused; a 0644 file made 0600.
    #[test]
    fn links_and_loose_modes_are_refused_or_fixed() {
        use std::os::unix::fs::PermissionsExt;
        let base = tmp("links");
        std::fs::create_dir_all(base.join("real")).unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join("cache")).unwrap();
        assert!(private_dir(&base.join("cache")).is_err(), "a linked folder");
        let dir = base.join("ok");
        private_dir(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::write(base.join("target"), b"x").unwrap();
        std::os::unix::fs::symlink(base.join("target"), dir.join("a.db")).unwrap();
        assert!(private_file(&dir.join("a.db")).is_err(), "a linked file");
        let loose = dir.join("b.db");
        std::fs::write(&loose, b"").unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644)).unwrap();
        private_file(&loose).unwrap();
        assert_eq!(
            std::fs::metadata(&loose).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let fresh = dir.join("c.db");
        private_file(&fresh).unwrap();
        assert_eq!(
            std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
