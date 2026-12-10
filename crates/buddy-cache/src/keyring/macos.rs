//! The macOS Keychain: a generic password per phone (service
//! `axross-android-buddy`, account `cache-<device id>`), through
//! Security.framework's SecItem calls - declared here, on winit's
//! core-foundation, no crate of its own. The login keychain may ask the
//! user once to let a new build of the program read its entry (the
//! system's own dialog).

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;
use core_foundation_sys::base::{CFTypeRef, OSStatus};
use core_foundation_sys::data::CFDataRef;
use core_foundation_sys::dictionary::CFDictionaryRef;
use core_foundation_sys::string::CFStringRef;

use super::{KeyError, Keyring, LIMIT, SERVICE, within};

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: CFStringRef;
    static kSecClassGenericPassword: CFStringRef;
    static kSecAttrService: CFStringRef;
    static kSecAttrAccount: CFStringRef;
    static kSecAttrLabel: CFStringRef;
    static kSecAttrAccessible: CFStringRef;
    static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: CFStringRef;
    static kSecValueData: CFStringRef;
    static kSecReturnData: CFStringRef;
    static kSecMatchLimit: CFStringRef;
    static kSecMatchLimitOne: CFStringRef;
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
}

const ERR_SEC_SUCCESS: OSStatus = 0;
const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;

pub struct Keychain;

/// The last key was stored without kSecAttrAccessibleWhenUnlockedThisDeviceOnly
/// (the keychain refused it): said in Settings and logged (review
/// cache-030, C4).
static FALLBACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn key(s: CFStringRef) -> CFType {
    // SAFETY: the Security framework's constant CFStrings live for the
    // program; get rule: retained here, released with the CFType
    unsafe { CFString::wrap_under_get_rule(s) }.as_CFType()
}

fn text(s: &str) -> CFType {
    CFString::new(s).as_CFType()
}

fn status(what: &str, s: OSStatus) -> KeyError {
    match s {
        // errSecInteractionNotAllowed, errSecAuthFailed, errSecUserCanceled
        -25308 | -25293 | -128 => KeyError::Locked(format!(
            "the Keychain refused {what} (locked, or access not allowed: status {s})"
        )),
        // errSecNotAvailable, errSecNoSuchKeychain, errSecMissingEntitlement
        -25291 | -25294 | -34018 => {
            KeyError::Unavailable(format!("no Keychain for {what} (status {s})"))
        }
        _ => KeyError::Failed(format!("the Keychain: {what} failed (status {s})")),
    }
}

/// The query naming this program's entry for `account`.
fn query(account: &str, extra: &[(CFType, CFType)]) -> CFDictionary<CFType, CFType> {
    // SAFETY: reads of the framework's constant pointers
    let mut pairs = unsafe {
        vec![
            (key(kSecClass), key(kSecClassGenericPassword)),
            (key(kSecAttrService), text(SERVICE)),
            (key(kSecAttrAccount), text(account)),
        ]
    };
    pairs.extend(extra.iter().cloned());
    CFDictionary::from_CFType_pairs(&pairs)
}

fn get(account: String) -> Result<Option<Vec<u8>>, KeyError> {
    // SAFETY: reads of the framework's constant pointers
    let extra = unsafe {
        [
            (key(kSecReturnData), CFBoolean::true_value().as_CFType()),
            (key(kSecMatchLimit), key(kSecMatchLimitOne)),
        ]
    };
    let q = query(&account, &extra);
    let mut out: CFTypeRef = std::ptr::null();
    // SAFETY: `q` is a valid dictionary for the call; `out` receives a
    // retained CFData (create rule) on success
    let s = unsafe { SecItemCopyMatching(q.as_concrete_TypeRef(), &mut out) };
    match s {
        ERR_SEC_SUCCESS if !out.is_null() => {
            // SAFETY: kSecReturnData with one match gives a CFData we own
            let d = unsafe { CFData::wrap_under_create_rule(out as CFDataRef) };
            Ok(Some(d.bytes().to_vec()))
        }
        ERR_SEC_SUCCESS | ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        s => Err(status("reading the key", s)),
    }
}

fn delete(account: String) -> Result<(), KeyError> {
    let q = query(&account, &[]);
    // SAFETY: a valid dictionary for the call
    let s = unsafe { SecItemDelete(q.as_concrete_TypeRef()) };
    match s {
        ERR_SEC_SUCCESS | ERR_SEC_ITEM_NOT_FOUND => Ok(()),
        s => Err(status("deleting the key", s)),
    }
}

fn set(account: String, label: String, secret: Vec<u8>) -> Result<(), KeyError> {
    // (replace: the old entry out first - SecItemAdd refuses a duplicate)
    delete(account.clone())?;
    let data = CFData::from_buffer(&secret);
    // (readable only while the Mac is unlocked, never synced or restored
    // to another Mac; a keychain that refuses the attribute - errSecParam
    // - gets the item without it: the login keychain is this Mac's)
    for device_only in [true, false] {
        // SAFETY: reads of the framework's constant pointers
        let mut extra = unsafe {
            vec![
                (key(kSecValueData), data.as_CFType()),
                (key(kSecAttrLabel), text(&label)),
            ]
        };
        if device_only {
            // SAFETY: as above
            unsafe {
                extra.push((
                    key(kSecAttrAccessible),
                    key(kSecAttrAccessibleWhenUnlockedThisDeviceOnly),
                ))
            };
        }
        let q = query(&account, &extra);
        // SAFETY: a valid dictionary; no result asked for
        let s = unsafe { SecItemAdd(q.as_concrete_TypeRef(), std::ptr::null_mut()) };
        match s {
            ERR_SEC_SUCCESS => {
                FALLBACK.store(!device_only, std::sync::atomic::Ordering::Relaxed);
                if !device_only {
                    log::warn!(
                        "cache: the Keychain refused the device-only attribute; the key is an item of the login keychain without it"
                    );
                } else {
                    log::info!("cache: the key is a device-only Keychain item");
                }
                return Ok(());
            }
            -50 if device_only => continue,
            s => return Err(status("storing the key", s)),
        }
    }
    Err(status("storing the key", -50))
}

impl Keyring for Keychain {
    fn name(&self) -> &'static str {
        "Keychain"
    }
    fn note(&self) -> Option<String> {
        FALLBACK
            .load(std::sync::atomic::Ordering::Relaxed)
            .then(|| "the login keychain did not take the \"this device only\" attribute: the key is an ordinary item of this Mac's login keychain (not synced; readable by this program)".to_owned())
    }
    // (the Keychain's own dialog may wait for the user: a longer limit)
    fn get_key(&self, account: &str) -> Result<Option<Vec<u8>>, KeyError> {
        let a = account.to_owned();
        within(LIMIT * 12, "the Keychain", move || get(a))
    }
    fn set_key(&self, account: &str, label: &str, secret: &[u8]) -> Result<(), KeyError> {
        let (a, l, s) = (account.to_owned(), label.to_owned(), secret.to_vec());
        within(LIMIT * 12, "the Keychain", move || set(a, l, s))
    }
    fn delete_key(&self, account: &str) -> Result<(), KeyError> {
        let a = account.to_owned();
        within(LIMIT * 12, "the Keychain", move || delete(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real Keychain: an entry of this test's own, written by this
    /// program (so readable without a dialog), read back, deleted. A
    /// Keychain that is locked or missing on the machine is said and the
    /// test ends.
    #[test]
    fn keychain_round_trip() {
        let acct = format!("cache-test-{}", std::process::id());
        let k = Keychain;
        match k.set_key(&acct, "axross-android-buddy test", b"0123abcd") {
            Ok(()) => {}
            Err(e @ (KeyError::Unavailable(_) | KeyError::Locked(_))) => {
                eprintln!("no usable Keychain here: {e}");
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
        k.delete_key(&acct).unwrap();
    }
}
