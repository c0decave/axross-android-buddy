//! Messages and contacts through the companion's protocol 2 (SPEC 4.4),
//! with axross 0.15.186's send safety built in from the start:
//!
//! - every send has a `client_ref`, made once at Send, kept by every retry;
//! - a send is written to the outbox (atomic, 0600 in 0700, fsync'd)
//!   **before** it goes: a send not on disk does not go;
//! - a send's lease (a file lock) is held while it is sent or checked, so
//!   another process never proves "not sent" for it meanwhile;
//! - three outcomes: sent, not sent, "?" (may have been sent). "Not sent"
//!   only on proof: an explicit error answer, nothing written, a send the
//!   program stopped before handing over, or `not_found` by `client_ref`
//!   from the same store with `dropped_through` below the session's
//!   `next_id` (revision 2; no wall clock) and the companion session that
//!   carried it closed (no timer: chaos BUG-08); such a send is asked about
//!   once more at the next connect;
//! - every decision under the send's lease, on the copy on disk (another
//!   process may have changed it), and only by the phone it was made on;
//! - status events matched by `client_ref`, never by `send_id`.

pub mod bugle;
pub mod chats;
pub mod model;
pub mod outbox;
pub mod send;
pub mod sqlite;
pub mod stats;

pub use model::{Attachment, Contact, Message, Thread};
pub use outbox::{Claim, Entry, Lease, Outbox, Phase, State, Summary};
pub use send::{
    SendResult, Stored, apply_event, apply_event_stored, cancel_queued, queue, recheck_not_sent,
    resolve, same_phone, send, send_again, send_leased,
};
