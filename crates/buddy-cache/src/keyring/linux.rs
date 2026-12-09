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

fn attributes(account: &str) -> HashMap<&'static str, String> {
    HashMap::from([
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

async fn get(account: String) -> Result<Option<Vec<u8>>, KeyError> {
    let c = connect().await?;
    let (unlocked, locked) = search(&c, &account).await?;
    if unlocked.is_empty() {
        if !locked.is_empty() {
            return Err(KeyError::Locked(
                "the cache's key is in a locked collection: unlock the keyring, then retry".into(),
            ));
        }
        return Ok(None);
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
    // (the first item that has a secret; more than one is a leftover)
    Ok(unlocked
        .iter()
        .find_map(|p| all.get(p))
        .map(|(_, _, value, _)| value.clone()))
}

async fn set(account: String, label: String, secret: Vec<u8>) -> Result<(), KeyError> {
    let c = connect().await?;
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
