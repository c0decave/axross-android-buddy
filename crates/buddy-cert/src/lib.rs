//! CA certificates for display (SPEC 4.6). No X.509 crate is in reach
//! without crates.io (D8), so this is a minimal DER reader of its own: only
//! what is shown - subject, issuer, validity, serial, the key's kind and
//! size, the SHA-256 of the whole certificate, Android's subject hash -
//! never a signature check (nothing here decides trust; Android does).
//! Bounded: at most 64 KiB a certificate, every length checked, no
//! recursion beyond the fixed structure; anything malformed is an error.
//! Fuzzed in the tests.

pub mod android;
pub mod apk;
pub mod der;
pub mod md5;
pub mod pem;
pub mod x509;

pub use x509::{Cert, parse};
