//! Sending and finding out (PROTOCOL.md `sms.send`, `sms.status`).
//!
//! Every decision is taken under the send's lease on the copy read from
//! disk right then ([`Outbox::get`]): another process may have sent,
//! checked or forgotten it since this one last looked (review 1, H2). A
//! send belongs to the companion send store it was made with: another
//! phone's companion never sends it or decides about it (H3).

use std::time::Duration;

use buddy_companion::{Error, Session};
use serde_json::{Value, json};

use crate::outbox::{Entry, Lease, Outbox, Phase, State, Summary};

/// The note of a send proven never accepted (asked about once more at the
/// next connect: the outbox converges to the truth).
pub const NEVER_ACCEPTED: &str = "never accepted by the phone";

/// How long one `sms.status` may take (the worker serves the GUI between
/// checks; a slow phone is asked again next time).
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendResult {
    Sent {
        send_id: u64,
        duplicate: bool,
    },
    /// Proof that it did not go (the reason).
    NotSent(String),
    /// "?": it may have gone.
    Uncertain(String),
    /// Another process holds the send's lease.
    Busy,
    /// It could not be written to disk: not sent.
    NotWritten(String),
    /// Not sent now, nothing went this time (why): it is on its way or gone
    /// already, it was forgotten, or it belongs to another phone.
    Refused(String),
}

/// The session's send store, if it has one.
fn session_store(session: &Session) -> Option<&str> {
    session.hello.sends.as_ref().map(|s| s.store.as_str())
}

/// Whether `e` belongs to this session's phone (its companion's send
/// store). An entry made without a store (a companion before revision 1)
/// is taken as this phone's.
pub fn same_phone(session: &Session, e: &Entry) -> bool {
    e.store.is_empty() || session_store(session) == Some(e.store.as_str())
}

/// Whether `e` (from disk, under its lease) may be handed over now: new,
/// queued and never handed, or proven not sent.
fn may_go(disk: Option<&Entry>) -> Result<(), String> {
    match disk {
        None => Ok(()),
        Some(d) if d.phase == Phase::Queued => Ok(()),
        Some(d) if d.phase == Phase::Done && d.summary() == Summary::NotSent => Ok(()),
        Some(d) => Err(format!(
            "it is {} already: not sent again",
            match d.summary() {
                Summary::Sending | Summary::Queued => "on its way",
                Summary::Uncertain => "possibly sent (?)",
                Summary::NotSent => "being sent",
                _ => "sent",
            }
        )),
    }
}

/// Sends an entry (new, or proven not sent): the lease taken, the copy on
/// disk read and checked, the entry marked handed over (on disk) before a
/// byte of the request goes, then the request. Only an explicit error
/// answer, or nothing written, is "not sent"; anything else after the
/// hand-over is "?".
pub fn send(session: &Session, outbox: &Outbox, e: &mut Entry) -> SendResult {
    let lease = match outbox.lease(&e.client_ref) {
        Ok(Some(l)) => l,
        Ok(None) => return SendResult::Busy,
        Err(err) => return SendResult::NotWritten(err.to_string()),
    };
    match outbox.get(&e.client_ref) {
        Ok(disk) => {
            if let Err(why) = may_go(disk.as_ref()) {
                if let Some(d) = disk {
                    *e = d;
                }
                return SendResult::Refused(why);
            }
        }
        Err(err) => return SendResult::Refused(format!("its file can't be read: {err}")),
    }
    send_leased(session, outbox, e, lease)
}

/// Writes a new send (Queued) under its lease: done at Send, before the
/// compose box is cleared; the lease is kept until [`send_leased`]. A send
/// with this client_ref on disk already that is not proven "not sent" is
/// refused (the same yes twice, or another process sent it meanwhile).
pub fn queue(outbox: &Outbox, e: &Entry) -> std::io::Result<Lease> {
    let lease = outbox
        .lease(&e.client_ref)?
        .ok_or_else(|| std::io::Error::other("the send is busy elsewhere"))?;
    let disk = outbox.get(&e.client_ref)?;
    if let Some(d) = &disk
        && d.store != e.store
    {
        return Err(std::io::Error::other(
            "this send belongs to another phone: not sent",
        ));
    }
    may_go(disk.as_ref()).map_err(std::io::Error::other)?;
    outbox.put(e)?;
    Ok(lease)
}

/// Sends a send again that was proven not sent, by its client_ref: under
/// its lease, on the copy on disk, only from the phone it was made for.
pub fn send_again(
    session: &Session,
    outbox: &Outbox,
    client_ref: &str,
) -> (SendResult, Option<Entry>) {
    let lease = match outbox.lease(client_ref) {
        Ok(Some(l)) => l,
        Ok(None) => return (SendResult::Busy, None),
        Err(err) => return (SendResult::NotWritten(err.to_string()), None),
    };
    let mut e = match outbox.get(client_ref) {
        Ok(Some(e)) => e,
        Ok(None) => return (SendResult::Refused("it was forgotten".into()), None),
        Err(err) => {
            return (
                SendResult::Refused(format!("its file can't be read: {err}")),
                None,
            );
        }
    };
    if !(e.phase == Phase::Done && e.summary() == Summary::NotSent) {
        let why = may_go(Some(&e))
            .err()
            .unwrap_or_else(|| "it is not proven not sent".into());
        return (SendResult::Refused(why), Some(e));
    }
    if !same_phone(session, &e) {
        return (
            SendResult::Refused("it was made on another phone (or before the companion was reset): not sent from this one".into()),
            Some(e),
        );
    }
    e.phase = Phase::Queued;
    e.set_all(State::Queued);
    e.note.clear();
    if let Err(err) = outbox.put(&e) {
        return (SendResult::NotWritten(err.to_string()), None);
    }
    let r = send_leased(session, outbox, &mut e, lease);
    (r, Some(e))
}

/// As [`send`], with the lease already held (from [`queue`]).
pub fn send_leased(session: &Session, outbox: &Outbox, e: &mut Entry, lease: Lease) -> SendResult {
    if !same_phone(session, e) {
        // (never handed over: proof)
        e.phase = Phase::Done;
        e.set_all(State::NotSent);
        e.note = "made for another phone: not sent from this one".into();
        let _ = outbox.put(e);
        drop(lease);
        return SendResult::NotSent(e.note.clone());
    }
    e.phase = Phase::Handed;
    e.set_all(State::Sending);
    if let Some(s) = &session.hello.sends {
        e.store = s.store.clone();
        e.floor = s.next_id;
    }
    e.session = session.hello.session.clone().unwrap_or_default();
    if let Err(err) = outbox.put(e) {
        // (a send not on disk does not go)
        e.phase = Phase::Done;
        e.set_all(State::NotSent);
        e.note = format!("not written to disk: {err}");
        return SendResult::NotWritten(err.to_string());
    }
    let r = session.call(
        "sms.send",
        json!({"recipients": e.recipients, "text": e.text, "sub_id": e.sub_id,
               "delivery_report": true, "client_ref": e.client_ref}),
        Duration::from_secs(60),
    );
    let out = match r {
        Ok(v) => {
            let send_id = v.get("send_id").and_then(Value::as_u64).unwrap_or(0);
            let duplicate = v.get("duplicate").and_then(Value::as_bool).unwrap_or(false);
            e.send_id = Some(send_id);
            for s in &mut e.states {
                if *s == State::Sending {
                    *s = State::Accepted;
                }
            }
            e.note = if duplicate {
                "already sent before".into()
            } else {
                String::new()
            };
            SendResult::Sent { send_id, duplicate }
        }
        Err(Error::Remote { code, .. }) => {
            e.set_all(State::NotSent);
            e.phase = Phase::Done;
            e.note = code.clone();
            SendResult::NotSent(code)
        }
        Err(Error::NotWritten(why)) => {
            e.set_all(State::NotSent);
            e.phase = Phase::Done;
            e.note = format!("nothing was sent: {why}");
            SendResult::NotSent(e.note.clone())
        }
        Err(other) => {
            e.set_all(State::Unknown);
            e.note = other.to_string();
            SendResult::Uncertain(e.note.clone())
        }
    };
    let _ = outbox.put(e);
    drop(lease);
    out
}

/// Marks a queued send (never handed over) not sent: the program stops or
/// the user cancelled between queueing and the hand-over.
pub fn cancel_queued(outbox: &Outbox, e: &mut Entry, lease: Lease, why: &str) {
    e.phase = Phase::Done;
    e.set_all(State::NotSent);
    e.note = why.into();
    let _ = outbox.put(e);
    drop(lease);
}

fn state_of(s: &str) -> State {
    match s {
        "sending" => State::Accepted,
        "sent" => State::Sent,
        "delivered" => State::Delivered,
        "failed" | "delivery_failed" => State::Failed,
        _ => State::Unknown,
    }
}

/// A recipient's state from a later report: never back from a final state
/// to an open one, never away from delivered.
fn advance(x: &mut State, new: State) {
    if *x == State::Delivered || (x.is_final() && !new.is_final()) {
        return;
    }
    *x = new;
}

/// `sms.status`'s answer for a known send, into `e`.
fn apply_status(e: &mut Entry, v: &Value) {
    e.send_id = v.get("send_id").and_then(Value::as_u64).or(e.send_id);
    if let Some(rs) = v.get("recipients").and_then(Value::as_array) {
        for r in rs {
            let i = r.get("index").and_then(Value::as_u64).unwrap_or(u64::MAX) as usize;
            let st = state_of(r.get("state").and_then(Value::as_str).unwrap_or(""));
            if let Some(x) = e.states.get_mut(i) {
                advance(x, st);
            }
        }
    }
    e.note = String::new();
}

/// Whether a `not_found` proves that `e` was never accepted - causally, no
/// timer (chaos BUG-08): the same send store, nothing dropped since the
/// send's floor, and the companion session that carried it closed (not in
/// the answer's `open_sessions`): a session's requests are all noted when
/// they are read, so once it is closed nothing of it can still arrive.
fn proves_not_sent(e: &Entry, data: &Value) -> Option<bool> {
    let store = data.get("store").and_then(Value::as_str).unwrap_or("");
    let dropped = data.get("dropped_through").and_then(Value::as_u64);
    let known = !e.store.is_empty()
        && store == e.store
        && e.floor > 0
        && dropped.is_some_and(|d| d < e.floor);
    if !known {
        return None;
    }
    let open = data.get("open_sessions").and_then(Value::as_array);
    Some(
        !e.session.is_empty()
            && open.is_some_and(|o| o.iter().all(|s| s.as_str() != Some(e.session.as_str()))),
    )
}

/// Finds out how an open send ended (`sms.status` by `client_ref`). The
/// decision is taken on the copy on disk, under the send's lease; `e` is
/// replaced by it. True when `e` changed (and what changed was written).
/// Does nothing while another process holds the send's lease, nor for a
/// send of another phone.
pub fn resolve(session: &Session, outbox: &Outbox, e: &mut Entry) -> bool {
    let Ok(Some(_lease)) = outbox.lease(&e.client_ref) else {
        return false;
    };
    let mine = e.clone();
    match outbox.get(&e.client_ref) {
        Ok(Some(d)) => *e = d,
        // forgotten, or unreadable now: nothing to decide
        _ => return false,
    }
    if e.is_final() || !same_phone(session, e) {
        return *e != mine;
    }
    let before = e.clone();
    if e.phase == Phase::Queued {
        // never handed over (that is written before a byte goes, under the
        // lease this process holds now): proof
        e.set_all(State::NotSent);
        e.phase = Phase::Done;
        e.note = "the program stopped before sending it".into();
    } else {
        match session.call(
            "sms.status",
            json!({"client_ref": e.client_ref}),
            STATUS_TIMEOUT,
        ) {
            Ok(v) if v.get("pending").and_then(Value::as_bool) == Some(true) => {}
            Ok(v) => apply_status(e, &v),
            Err(Error::Remote { code, data, .. }) if code == "not_found" => {
                match proves_not_sent(e, &data) {
                    Some(true) => {
                        e.set_all(State::NotSent);
                        e.phase = Phase::Done;
                        e.note = NEVER_ACCEPTED.into();
                    }
                    Some(false) => {
                        // the session that carried it may still bring it
                        // (or the companion does not say): "?" until then
                        e.note = "the phone has no record of it yet - the connection that carried it may still bring it".into();
                    }
                    None => {
                        // another store, or dropped since: it may have gone
                        // - recipients already reported stay as they are
                        for x in &mut e.states {
                            if !x.is_final() {
                                *x = State::Unknown;
                            }
                        }
                        e.note =
                            "the phone no longer knows this send: it may have been sent".into();
                    }
                }
            }
            Err(_) => {}
        }
    }
    if e.is_final() {
        e.phase = Phase::Done;
    }
    if *e != before {
        let _ = outbox.put(e);
    }
    *e != mine
}

/// A send proven never accepted, asked about once more (at a connect): if
/// the phone has it after all, the outbox says what it says. True when `e`
/// changed (and was written).
pub fn recheck_not_sent(session: &Session, outbox: &Outbox, e: &mut Entry) -> bool {
    let Ok(Some(_lease)) = outbox.lease(&e.client_ref) else {
        return false;
    };
    match outbox.get(&e.client_ref) {
        Ok(Some(d)) => *e = d,
        _ => return false,
    }
    if !(e.phase == Phase::Done && e.summary() == Summary::NotSent && e.note == NEVER_ACCEPTED)
        || !same_phone(session, e)
    {
        return false;
    }
    match session.call(
        "sms.status",
        json!({"client_ref": e.client_ref}),
        STATUS_TIMEOUT,
    ) {
        Ok(v) => {
            e.states.fill(State::Accepted);
            apply_status(e, &v);
            e.phase = if e.is_final() {
                Phase::Done
            } else {
                Phase::Handed
            };
            e.note = "the phone has it after all".into();
            let _ = outbox.put(e);
            true
        }
        Err(_) => false,
    }
}

/// What came of an event written to the outbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stored {
    /// The send changed (as written).
    Changed(Box<Entry>),
    /// Not a send of this outbox, or nothing changed.
    Nothing,
    /// Another process holds the send's lease: keep the event, try again.
    Busy,
}

/// An `sms.*` event for the send `client_ref`, written under its lease on
/// the copy on disk.
pub fn apply_event_stored(outbox: &Outbox, client_ref: &str, name: &str, data: &Value) -> Stored {
    if !crate::outbox::valid_ref(client_ref) {
        return Stored::Nothing;
    }
    let lease = match outbox.lease(client_ref) {
        Ok(Some(l)) => l,
        Ok(None) => return Stored::Busy,
        Err(_) => return Stored::Nothing,
    };
    let Ok(Some(mut e)) = outbox.get(client_ref) else {
        return Stored::Nothing;
    };
    if !apply_event(&mut e, name, data) {
        return Stored::Nothing;
    }
    let r = outbox.put(&e);
    drop(lease);
    match r {
        Ok(()) => Stored::Changed(Box::new(e)),
        Err(_) => Stored::Nothing,
    }
}

/// An `sms.*` event, matched by `client_ref` (never by `send_id`): true
/// when it was this entry's (the caller writes it).
pub fn apply_event(e: &mut Entry, name: &str, data: &Value) -> bool {
    if data.get("client_ref").and_then(Value::as_str) != Some(e.client_ref.as_str()) {
        return false;
    }
    let i = data
        .get("index")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX) as usize;
    let Some(s) = e.states.get_mut(i) else {
        return false;
    };
    let new = match name {
        "sms.sent" => State::Sent,
        "sms.failed" => State::Failed,
        "sms.delivered" => match data.get("status").and_then(Value::as_str) {
            Some("complete") => State::Delivered,
            Some("failed") => State::Failed,
            _ => return false,
        },
        _ => return false,
    };
    // (delivered never goes back to sent)
    if *s == State::Delivered {
        return false;
    }
    *s = new;
    if e.is_final() {
        e.phase = Phase::Done;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_by_ref_only() {
        let mut e = Entry::new(
            vec!["+1".into(), "+2".into()],
            "t".into(),
            -1,
            String::new(),
            0,
        );
        e.phase = Phase::Handed;
        e.set_all(State::Accepted);
        let r = e.client_ref.clone();
        assert!(!apply_event(
            &mut e,
            "sms.sent",
            &json!({"send_id": 1, "index": 0, "client_ref": "other"})
        ));
        assert!(apply_event(
            &mut e,
            "sms.sent",
            &json!({"index": 0, "client_ref": r})
        ));
        assert!(apply_event(
            &mut e,
            "sms.delivered",
            &json!({"index": 0, "status": "complete", "client_ref": r})
        ));
        assert!(
            !apply_event(&mut e, "sms.sent", &json!({"index": 0, "client_ref": r})),
            "delivered stays"
        );
        assert!(apply_event(
            &mut e,
            "sms.failed",
            &json!({"index": 1, "reason": "radio_off", "client_ref": r})
        ));
        assert!(e.is_final());
        assert!(!apply_event(
            &mut e,
            "sms.sent",
            &json!({"index": 9, "client_ref": r})
        ));
    }
}
