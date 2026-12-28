//! Tokens: in the macOS Keychain or the Linux Secret Service, or, in a sandbox, a file only
//! its owner can read (see [`Secrets`]).

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::env::{Env, Secrets};

/// The Keychain service every git-ex-machina secret is filed under.
const SERVICE: &str = "git-ex-machina";

#[derive(Debug)]
pub struct SecretError(String);

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "couldn't reach the Keychain: {}", self.0)
    }
}

impl std::error::Error for SecretError {}

/// Keeps `secret` under `key` (`github.com`), replacing what was there.
pub fn save(env: &Env, key: &str, secret: &str) -> Result<(), SecretError> {
    env.off_ui_thread(&format_args!("saving the secret for {key}"));
    match &env.secrets {
        Secrets::Keychain => save_in(&store()?, key, secret),
        Secrets::File(path) => {
            let mut all = read_file(path)?;
            all.insert(key.to_owned(), secret.to_owned());
            write_file(path, &all)
        }
    }
}

/// The secret under `key`, if there is one.
pub fn load(env: &Env, key: &str) -> Result<Option<String>, SecretError> {
    env.off_ui_thread(&format_args!("reading the secret for {key}"));
    match &env.secrets {
        Secrets::Keychain => load_in(&store()?, key),
        Secrets::File(path) => Ok(read_file(path)?.remove(key)),
    }
}

/// Forgets the secret under `key`. Forgetting one that isn't there is fine.
pub fn delete(env: &Env, key: &str) -> Result<(), SecretError> {
    env.off_ui_thread(&format_args!("deleting the secret for {key}"));
    match &env.secrets {
        Secrets::Keychain => delete_in(&store()?, key),
        Secrets::File(path) => {
            let mut all = read_file(path)?;
            all.remove(key);
            write_file(path, &all)
        }
    }
}

fn entry(store: &Arc<keyring_core::CredentialStore>, key: &str) -> Result<keyring_core::Entry, SecretError> {
    keyring_core::Entry::new_in_store(store, SERVICE, key).map_err(|e| SecretError(e.to_string()))
}

fn save_in(store: &Arc<keyring_core::CredentialStore>, key: &str, secret: &str) -> Result<(), SecretError> {
    entry(store, key)?.set_password(secret).map_err(|e| SecretError(e.to_string()))
}

fn load_in(store: &Arc<keyring_core::CredentialStore>, key: &str) -> Result<Option<String>, SecretError> {
    match entry(store, key)?.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(e) => Err(SecretError(e.to_string())),
    }
}

fn delete_in(store: &Arc<keyring_core::CredentialStore>, key: &str) -> Result<(), SecretError> {
    match entry(store, key)?.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(e) => Err(SecretError(e.to_string())),
    }
}

fn store() -> Result<Arc<keyring_core::CredentialStore>, SecretError> {
    static STORE: Mutex<Option<Arc<keyring_core::CredentialStore>>> = Mutex::new(None);
    let mut cached = STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(store) = cached.as_ref() {
        return Ok(store.clone());
    }
    let fresh = native_store()?;
    *cached = Some(fresh.clone());
    Ok(fresh)
}

fn native_store() -> Result<Arc<keyring_core::CredentialStore>, SecretError> {
    #[cfg(target_os = "macos")]
    {
        let store = apple_native_keyring_store::keychain::Store::new().map_err(|e| SecretError(e.to_string()))?;
        Ok(store)
    }
    #[cfg(target_os = "linux")]
    {
        let store = zbus_secret_service_keyring_store::Store::new().map_err(|e| SecretError(e.to_string()))?;
        Ok(store)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Err(SecretError("no native credential store on this platform".to_owned()))
    }
}

fn read_file(path: &Path) -> Result<BTreeMap<String, String>, SecretError> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| SecretError(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(SecretError(e.to_string())),
    }
}

fn write_file(path: &Path, all: &BTreeMap<String, String>) -> Result<(), SecretError> {
    let fail = |e: std::io::Error| SecretError(e.to_string());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let text = serde_json::to_string_pretty(all).map_err(|e| SecretError(e.to_string()))?;
    std::fs::write(path, text).map_err(fail)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(fail)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_store_saves_reads_replaces_and_forgets_secrets() {
        let store: Arc<keyring_core::CredentialStore> = keyring_core::mock::Store::new().unwrap();
        assert_eq!(load_in(&store, "github.com").unwrap(), None);
        delete_in(&store, "github.com").unwrap();
        save_in(&store, "github.com", "first-token").unwrap();
        assert_eq!(load_in(&store, "github.com").unwrap().as_deref(), Some("first-token"));
        save_in(&store, "github.com", "second-token").unwrap();
        assert_eq!(load_in(&store, "github.com").unwrap().as_deref(), Some("second-token"));
        delete_in(&store, "github.com").unwrap();
        assert_eq!(load_in(&store, "github.com").unwrap(), None);
        delete_in(&store, "github.com").unwrap();
    }
}
