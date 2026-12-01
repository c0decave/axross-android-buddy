//! Sending and finding out (PROTOCOL.md `sms.send`, `sms.status`).

use std::time::Duration;

use buddy_companion::{Error, Session};
use serde_json::{Value, json};

use crate::outbox::{Entry, Lease, Outbox, Phase, State, now_ms};

/// A proving `not_found` must be seen twice, at least this far apart.
pub const NOT_FOUND_GAP_MS: u64 = 3000;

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
}

/// Sends an entry that is on disk already: the lease taken, the entry
/// marked handed over (on disk) before a byte of the request goes, then
/// the request. Only an explicit error answer, or nothing written, is "not
/// sent"; anything else after the hand-over is "?".
pub fn send(session: &Session, outbox: &Outbox, e: &mut Entry) -> SendResult {
    let lease = match outbox.lease(&e.client_ref) {
        Ok(Some(l)) => l,
        Ok(None) => return SendResult::Busy,
        Err(err) => return SendResult::NotWritten(err.to_string()),
    };
    send_leased(session, outbox, e, lease)
}

/// Writes a new send (Queued) under its lease: done at Send, before the
/// compose box is cleared; the lease is kept until [`send_leased`].
pub fn queue(outbox: &Outbox, e: &Entry) -> std::io::Result<Lease> {
    let lease = outbox
        .lease(&e.client_ref)?
        .ok_or_else(|| std::io::Error::other("the send is busy elsewhere"))?;
    outbox.put(e)?;
    Ok(lease)
}

/// As [`send`], with the lease already held.
pub fn send_leased(session: &Session, outbox: &Outbox, e: &mut Entry, lease: Lease) -> SendResult {
    e.phase = Phase::Handed;
    e.set_all(State::Sending);
    e.not_found_at = None;
    if let Some(s) = &session.hello.sends {
        e.store = s.store.clone();
        e.floor = s.next_id;
    }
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

fn state_of(s: &str) -> State {
    match s {
        "sending" => State::Accepted,
        "sent" => State::Sent,
        "delivered" => State::Delivered,
        "failed" | "delivery_failed" => State::Failed,
        _ => State::Unknown,
    }
}

/// Finds out how an open send ended (`sms.status` by `client_ref`). True
/// when the entry changed (and was written). Does nothing while another
/// process holds the send's lease.
pub fn resolve(session: &Session, outbox: &Outbox, e: &mut Entry, gap_ms: u64) -> bool {
    if e.is_final() {
        return false;
    }
    let Ok(Some(_lease)) = outbox.lease(&e.client_ref) else {
        return false;
    };
    let before = e.clone();
    if e.phase == Phase::Queued {
        // never handed over (that is written before a byte goes): proof
        e.set_all(State::NotSent);
        e.phase = Phase::Done;
        e.note = "the program stopped before sending it".into();
    } else {
        match session.call(
            "sms.status",
            json!({"client_ref": e.client_ref}),
            Duration::from_secs(15),
        ) {
            Ok(v) if v.get("pending").and_then(Value::as_bool) == Some(true) => {}
            Ok(v) => {
                e.send_id = v.get("send_id").and_then(Value::as_u64).or(e.send_id);
                e.not_found_at = None;
                if let Some(rs) = v.get("recipients").and_then(Value::as_array) {
                    for r in rs {
                        let i = r.get("index").and_then(Value::as_u64).unwrap_or(u64::MAX) as usize;
                        let st = state_of(r.get("state").and_then(Value::as_str).unwrap_or(""));
                        if let Some(x) = e.states.get_mut(i)
                            && *x != State::Delivered
                        {
                            *x = st;
                        }
                    }
                }
                e.note = String::new();
            }
            Err(Error::Remote { code, data, .. }) if code == "not_found" => {
                let store = data.get("store").and_then(Value::as_str).unwrap_or("");
                let dropped = data.get("dropped_through").and_then(Value::as_u64);
                let proves = !e.store.is_empty()
                    && store == e.store
                    && e.floor > 0
                    && dropped.is_some_and(|d| d < e.floor);
                if proves {
                    let now = now_ms();
                    match e.not_found_at {
                        None => e.not_found_at = Some(now),
                        Some(t) if now.saturating_sub(t) >= gap_ms => {
                            e.set_all(State::NotSent);
                            e.phase = Phase::Done;
                            e.note = "never accepted by the phone".into();
                        }
                        Some(_) => {}
                    }
                } else {
                    // another store, or dropped since: it may have gone
                    e.set_all(State::Unknown);
                    e.note = "the phone no longer knows this send: it may have been sent".into();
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
        true
    } else {
        false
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
