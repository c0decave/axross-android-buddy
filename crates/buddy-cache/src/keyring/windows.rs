//! Windows' Credential Manager: a generic credential per phone,
//! `axross-android-buddy/cache-<device id>`, kept for this user on this
//! computer (DPAPI-protected by Windows; CRED_PERSIST_LOCAL_MACHINE: not
//! roamed to other computers).

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};

use super::{KeyError, Keyring, LIMIT, SERVICE, within};

pub struct CredentialManager;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn target(account: &str) -> Vec<u16> {
    wide(&format!("{SERVICE}/{account}"))
}

fn failed(what: &str, code: u32) -> KeyError {
    // (ERROR_NO_SUCH_LOGON_SESSION 1312: no user profile loaded - a
    // service account; ERROR_NOT_SUPPORTED 50)
    match code {
        1312 | 50 => KeyError::Unavailable(format!(
            "Credential Manager is not available to this session ({what}: error {code})"
        )),
        _ => KeyError::Failed(format!("Credential Manager: {what} failed (error {code})")),
    }
}

fn get(account: String) -> Result<Option<Vec<u8>>, KeyError> {
    let t = target(&account);
    let mut p: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `t` is a NUL-terminated UTF-16 string that outlives the call;
    // `p` receives a buffer Windows allocated, read below and freed once
    let ok = unsafe { CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) };
    if ok == 0 {
        // SAFETY: no arguments; the calling thread's last error
        let e = unsafe { GetLastError() };
        return if e == ERROR_NOT_FOUND {
            Ok(None)
        } else {
            Err(failed("reading the key", e))
        };
    }
    // SAFETY: CredReadW succeeded: `p` points to a CREDENTIALW whose blob
    // has CredentialBlobSize bytes (or is null when 0)
    let v = unsafe {
        let c = &*p;
        let v = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
        };
        CredFree(p as *const core::ffi::c_void);
        v
    };
    Ok(Some(v))
}

fn set(account: String, label: String, secret: Vec<u8>) -> Result<(), KeyError> {
    let mut t = target(&account);
    let mut comment = wide(&label);
    let mut user = wide(SERVICE);
    let mut blob = secret;
    let cred = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: t.as_mut_ptr(),
        Comment: comment.as_mut_ptr(),
        LastWritten: FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: user.as_mut_ptr(),
    };
    // SAFETY: every pointer in `cred` points into a live buffer of this
    // frame (NUL-terminated strings, the blob of its size)
    let ok = unsafe { CredWriteW(&cred, 0) };
    blob.iter_mut().for_each(|b| *b = 0);
    if ok == 0 {
        // SAFETY: no arguments
        return Err(failed("storing the key", unsafe { GetLastError() }));
    }
    Ok(())
}

fn delete(account: String) -> Result<(), KeyError> {
    let t = target(&account);
    // SAFETY: a NUL-terminated UTF-16 string that outlives the call
    let ok = unsafe { CredDeleteW(t.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok == 0 {
        // SAFETY: no arguments
        let e = unsafe { GetLastError() };
        if e != ERROR_NOT_FOUND {
            return Err(failed("deleting the key", e));
        }
    }
    Ok(())
}

impl Keyring for CredentialManager {
    fn name(&self) -> &'static str {
        "Credential Manager"
    }
    fn get_key(&self, account: &str) -> Result<Option<Vec<u8>>, KeyError> {
        let a = account.to_owned();
        within(LIMIT, "Credential Manager", move || get(a))
    }
    fn set_key(&self, account: &str, label: &str, secret: &[u8]) -> Result<(), KeyError> {
        let (a, l, s) = (account.to_owned(), label.to_owned(), secret.to_vec());
        within(LIMIT, "Credential Manager", move || set(a, l, s))
    }
    fn delete_key(&self, account: &str) -> Result<(), KeyError> {
        let a = account.to_owned();
        within(LIMIT, "Credential Manager", move || delete(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real Credential Manager: an entry of this test's own, written,
    /// read back, replaced, deleted.
    #[test]
    fn credential_manager_round_trip() {
        let acct = format!("cache-test-{}", std::process::id());
        let k = CredentialManager;
        match k.set_key(&acct, "axross-android-buddy test", b"0123abcd") {
            Ok(()) => {}
            Err(KeyError::Unavailable(why)) => {
                eprintln!("Credential Manager unavailable here: {why}");
                return;
            }
            Err(e) => panic!("{e}"),
        }
        assert_eq!(k.get_key(&acct).unwrap(), Some(b"0123abcd".to_vec()));
        k.set_key(&acct, "axross-android-buddy test", b"other")
            .unwrap();
        assert_eq!(k.get_key(&acct).unwrap(), Some(b"other".to_vec()));
        k.delete_key(&acct).unwrap();
        assert_eq!(k.get_key(&acct).unwrap(), None);
        // (deleting what is gone is fine)
        k.delete_key(&acct).unwrap();
    }
}
