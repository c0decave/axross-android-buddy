//! The computer's side of the axross companion's protocol 2, revision 3
//! (axross-android-companion, docs/PROTOCOL.md): framing, the mutual
//! HMAC handshake, sessions with a reader that never waits for its
//! consumer, the APK pin, the start with a token over ADB, and the screen
//! stream's and input's methods.
//!
//! Security (SPEC section 8): the socket is reached only through the adb
//! server's `localabstract:` service (no forward, no port here); nothing is
//! sent before the companion proved it holds the token this program gave
//! it; tokens, nonces and proofs are never logged or shown.

pub mod auth;
pub mod frame;
pub mod relay;
pub mod remote;
pub mod secure;
pub mod session;
pub mod setup;

pub use auth::Token;
pub use frame::{MediaFrame, MediaType};
pub use session::{Caller, Error, Event, Hello, Session};
