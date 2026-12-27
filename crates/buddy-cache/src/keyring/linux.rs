//! The freedesktop Secret Service (GNOME Keyring, KWallet, KeePassXC) over
//! the session bus, through zbus (accesskit's, in the lock already).
//!
//! - one connection per call, with a deadline for each method and one for
//!   the whole call (keyring::within): a bus or a service that does not
//!   answer is "unavailable";
//! - the session's algorithm is `plain`: the secret crosses the user's own
//!   session bus as it is (the bus is private to the user; the encrypted
//!   algorithm needs Diffie-Hellman and AES-CBC, neither in ring);
//! - an item is found by its attributes (`application`, `kind`, `device`);
//!   a new one goes into the collection the alias `default` names;
//! - a locked item or collection is never unlocked by a prompt from here:
//!   the cache says the keyring is locked (the user unlocks it, then
//!   retries).

use std::collections::HashMap;
use std::time::Duration;

use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::{KeyError, Keyring, LIMIT, SERVICE, within};

const DEST: &str = "org.freedesktop.secrets";
const PATH: &str = "/org/freedesktop/secrets";
const SERVICE_IF: &str = "org.freedesktop.Secret.Service";
const COLLECTION_IF: &str = "org.freedesktop.Secret.Collection";
const ITEM_IF: &str = "org.freedesktop.Secret.Item";
/// One method call's deadline.
const CALL: Duration = Duration::from_secs(4);

pub struct SecretService;

/// (session, parameters, value, content type): the Secret struct.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

fn unavailable(e: zbus::Error) -> KeyError {
    match &e {
        zbus::Error::MethodError(name, msg, _)
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner" =>
        {
            KeyError::Unavailable(format!(
                "no Secret Service on the session bus (GNOME Keyring, KWallet or KeePassXC){}",
                msg.as_deref().map(|m| format!(": {m}")).unwrap_or_default()
            ))
        }
        zbus::Error::MethodError(name, _, _)
            if name.as_str() == "org.freedesktop.Secret.Error.IsLocked" =>
        {
            KeyError::Locked("the Secret Service's collection is locked".into())
        }
        zbus::Error::InputOutput(_) => {
            KeyError::Unavailable(format!("the session bus failed ({e})"))
        }
        _ => KeyError::Failed(e.to_string()),
    }
}

/// The session bus; none reachable: "unavailable", whatever zbus calls it.
async fn connect() -> Result<Connection, KeyError> {
    let bus = |e: zbus::Error| KeyError::Unavailable(format!("no session bus ({e})"));
    zbus::conn::Builder::session()
        .map_err(bus)?
        .method_timeout(CALL)
        .build()
        .await
        .map_err(bus)
}

/// A call raced against its connection's end (zbus < 6.9.0: a message with
/// an unknown header field stops the reader, RUSTSEC-0000-0000 /
/// GHSA-pw6x-mf6v-82h4): a dead connection ends the call as "unavailable"
/// at once instead of waiting for a deadline, and since every call makes
/// its own connection, the next access connects again.
pub(super) async fn race_closed<T>(
    closed: impl std::future::Future<Output = ()>,
    op: impl std::future::Future<Output = Result<T, KeyError>>,
) -> Result<T, KeyError> {
    futures_lite::future::or(op, async {
        closed.await;
        Err(KeyError::Unavailable(
            "the session bus closed the connection (the next access connects again)".into(),
        ))
    })
    .await
}

fn attributes(account: &str) -> HashMap<&'static str, String> {
    HashMap::from([
        (
            "xdg:schema",
            "io.github.c0decave.AxrossAndroidBuddy.CacheKey".to_owned(),
        ),
        ("application", SERVICE.to_owned()),
        ("kind", "cache-key".to_owned()),
        ("device", account.to_owned()),
    ])
}

async fn session(c: &Connection) -> Result<OwnedObjectPath, KeyError> {
    let r = c
        .call_method(
            Some(DEST),
            PATH,
            Some(SERVICE_IF),
            "OpenSession",
            &("plain", Value::from("")),
        )
        .await
        .map_err(unavailable)?;
    let (_, path): (OwnedValue, OwnedObjectPath) = r.body().deserialize().map_err(unavailable)?;
    Ok(path)
}

/// The items of `account`: (unlocked, locked).
async fn search(
    c: &Connection,
    account: &str,
) -> Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>), KeyError> {
    let attrs = attributes(account);
    let r = c
        .call_method(Some(DEST), PATH, Some(SERVICE_IF), "SearchItems", &(attrs,))
        .await
        .map_err(unavailable)?;
    r.body().deserialize().map_err(unavailable)
}

async fn close(c: &Connection, session: &OwnedObjectPath) {
    let _ = c
        .call_method(
            Some(DEST),
            session,
            Some("org.freedesktop.Secret.Session"),
            "Close",
            &(),
        )
        .await;
}

/// What a search says: read the unlocked items, or the key is locked
/// away, or there is none. "None" only when no collection is locked: a
/// backend that hides the items of a locked (or closed) database -
/// KeePassXC, KWallet - must not make the cache think the key is gone
/// (review cache-030, M3).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Found {
    Read,
    Locked,
    None,
}

pub(super) fn decide(unlocked: usize, locked: usize, any_collection_locked: bool) -> Found {
    if unlocked > 0 {
        Found::Read
    } else if locked > 0 || any_collection_locked {
        Found::Locked
    } else {
        Found::None
    }
}

/// Whether any collection of the service is locked.
async fn any_locked(c: &Connection) -> Result<bool, KeyError> {
    let prop = |path: OwnedObjectPath, iface: &'static str, name: &'static str| async move {
        let r = c
            .call_method(
                Some(DEST),
                &path,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(iface, name),
            )
            .await
            .map_err(unavailable)?;
        let v: OwnedValue = r.body().deserialize().map_err(unavailable)?;
        Ok::<OwnedValue, KeyError>(v)
    };
    let root = OwnedObjectPath::try_from(PATH).map_err(|e| KeyError::Failed(e.to_string()))?;
    let v = prop(root, SERVICE_IF, "Collections").await?;
    let cols: Vec<OwnedObjectPath> = v
        .try_into()
        .map_err(|e: zbus::zvariant::Error| KeyError::Failed(e.to_string()))?;
    for col in cols {
        let v = prop(col, COLLECTION_IF, "Locked").await?;
        let locked: bool = v
            .try_into()
            .map_err(|e: zbus::zvariant::Error| KeyError::Failed(e.to_string()))?;
        if locked {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn get(account: String) -> Result<Vec<Vec<u8>>, KeyError> {
    let c = connect().await?;
    race_closed(c.closed(), get_on(&c, account)).await
}

async fn get_on(c: &Connection, account: String) -> Result<Vec<Vec<u8>>, KeyError> {
    let (unlocked, locked) = search(&c, &account).await?;
    let any = if unlocked.is_empty() && locked.is_empty() {
        any_locked(&c).await?
    } else {
        false
    };
    match decide(unlocked.len(), locked.len(), any) {
        Found::Read => {}
        Found::Locked => {
            return Err(KeyError::Locked(
                "the cache's key may be in a locked collection: unlock the keyring, then retry"
                    .into(),
            ));
        }
        Found::None => return Ok(Vec::new()),
    }
    let s = session(&c).await?;
    let r = c
        .call_method(
            Some(DEST),
            PATH,
            Some(SERVICE_IF),
            "GetSecrets",
            &(unlocked.clone(), &s),
        )
        .await
        .map_err(unavailable);
    close(&c, &s).await;
    let all: HashMap<OwnedObjectPath, Secret> = r?.body().deserialize().map_err(unavailable)?;
    // (every item's secret, in the search's order: the cache tries each
    // against its file - one left in another collection is no wipe)
    Ok(unlocked
        .iter()
        .filter_map(|p| all.get(p))
        .map(|(_, _, value, _)| value.clone())
        .collect())
}

async fn set(account: String, label: String, secret: Vec<u8>) -> Result<(), KeyError> {
    let c = connect().await?;
    race_closed(c.closed(), set_on(&c, account, label, secret)).await
}

async fn set_on(
    c: &Connection,
    account: String,
    label: String,
    secret: Vec<u8>,
) -> Result<(), KeyError> {
    let r = c
        .call_method(
            Some(DEST),
            PATH,
            Some(SERVICE_IF),
            "ReadAlias",
            &("default",),
        )
        .await
        .map_err(unavailable)?;
    let collection: OwnedObjectPath = r.body().deserialize().map_err(unavailable)?;
    if collection.as_str() == "/" {
        return Err(KeyError::Unavailable(
            "the Secret Service has no default collection (create a keyring first)".into(),
        ));
    }
    let s = session(&c).await?;
    let attrs = attributes(&account);
    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert(
        "org.freedesktop.Secret.Item.Label",
        Value::from(label.as_str()),
    );
    props.insert("org.freedesktop.Secret.Item.Attributes", Value::from(attrs));
    let secret: (&OwnedObjectPath, Vec<u8>, Vec<u8>, &str) = (&s, Vec::new(), secret, "text/plain");
    let r = c
        .call_method(
            Some(DEST),
            &collection,
            Some(COLLECTION_IF),
            "CreateItem",
            &(props, secret, true),
        )
        .await
        .map_err(unavailable);
    close(&c, &s).await;
    let (item, prompt): (OwnedObjectPath, OwnedObjectPath) =
        r?.body().deserialize().map_err(unavailable)?;
    if item.as_str() == "/" || prompt.as_str() != "/" {
        return Err(KeyError::Locked(
            "the keyring is locked: unlock it, then retry".into(),
        ));
    }
    Ok(())
}

async fn delete(account: String) -> Result<(), KeyError> {
    let c = connect().await?;
    race_closed(c.closed(), delete_on(&c, account)).await
}

async fn delete_on(c: &Connection, account: String) -> Result<(), KeyError> {
    let (unlocked, locked) = search(&c, &account).await?;
    if !locked.is_empty() {
        return Err(KeyError::Locked(
            "the cache's key is in a locked collection: unlock the keyring, then retry".into(),
        ));
    }
    for item in unlocked {
        let r = c
            .call_method(Some(DEST), &item, Some(ITEM_IF), "Delete", &())
            .await
            .map_err(unavailable)?;
        let prompt: OwnedObjectPath = r.body().deserialize().map_err(unavailable)?;
        if prompt.as_str() != "/" {
            return Err(KeyError::Locked(
                "the keyring asks to confirm the delete: unlock it, then retry".into(),
            ));
        }
    }
    Ok(())
}

fn run<T: Send + 'static>(
    f: impl std::future::Future<Output = Result<T, KeyError>> + Send + 'static,
) -> Result<T, KeyError> {
    within(LIMIT, "the Secret Service", move || async_io::block_on(f))
}

impl Keyring for SecretService {
    fn name(&self) -> &'static str {
        "Secret Service"
    }
    fn get_key(&self, account: &str) -> Result<Option<Vec<u8>>, KeyError> {
        run(get(account.to_owned())).map(|v| v.into_iter().next())
    }
    fn get_keys(&self, account: &str) -> Result<Vec<Vec<u8>>, KeyError> {
        run(get(account.to_owned()))
    }
    fn set_key(&self, account: &str, label: &str, secret: &[u8]) -> Result<(), KeyError> {
        run(set(account.to_owned(), label.to_owned(), secret.to_vec()))
    }
    fn delete_key(&self, account: &str) -> Result<(), KeyError> {
        run(delete(account.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dead connection ends a call at once, a live one does not.
    #[test]
    fn a_closed_connection_ends_the_call_and_a_live_one_does_not() {
        let r: Result<(), KeyError> = async_io::block_on(race_closed(
            std::future::ready(()),
            std::future::pending::<Result<(), KeyError>>(),
        ));
        assert!(matches!(r, Err(KeyError::Unavailable(m)) if m.contains("connects again")));
        let ok = async_io::block_on(race_closed(
            std::future::pending::<()>(),
            std::future::ready(Ok::<_, KeyError>(7)),
        ));
        assert_eq!(ok, Ok(7));
    }

    /// Nothing found while a collection is locked: locked, never "none"
    /// (the cache would make a new key and wipe its file).
    #[test]
    fn nothing_found_in_a_locked_keyring_is_locked() {
        assert_eq!(decide(1, 0, false), Found::Read);
        assert_eq!(decide(1, 1, true), Found::Read);
        assert_eq!(decide(0, 1, false), Found::Locked);
        assert_eq!(decide(0, 0, true), Found::Locked);
        assert_eq!(decide(0, 0, false), Found::None);
    }

    /// No session bus at all: "unavailable" at once, never a hang.
    #[test]
    fn without_a_bus_it_is_unavailable() {
        // (a test binary's own environment: no other test reads it)
        // SAFETY: only this test of this binary touches the variable
        unsafe {
            std::env::set_var(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent/axross-buddy-test-bus",
            )
        };
        let t = std::time::Instant::now();
        let r = SecretService.get_key("cache-test");
        assert!(matches!(r, Err(KeyError::Unavailable(_))), "{r:?}");
        assert!(t.elapsed() < LIMIT + Duration::from_secs(1));
    }
}
