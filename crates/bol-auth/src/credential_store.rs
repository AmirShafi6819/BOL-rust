//! Secure credential persistence abstraction for Microsoft OAuth refresh
//! tokens.
//!
//! Production uses the Linux Secret Service (`keyring` with the pure-Rust
//! `secret-service`/`zbus` backend). Tokens are never written to plaintext
//! files and returned strings are wrapped in [`Zeroizing`]. The in-memory
//! store exists for tests only.

use crate::{AuthError, Result};
use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use zeroize::Zeroizing;

/// Keyring service name used for all BOL-rust authentication entries.
pub const CREDENTIAL_SERVICE: &str = "bol-rust-auth";

/// Secure storage for cached OAuth secrets, keyed by `(service, account)`.
pub trait CredentialStore: Send + Sync {
    /// Loads a stored secret, or `None` if no entry exists.
    fn load(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>>;
    /// Stores or replaces a secret.
    fn store(&self, service: &str, account: &str, secret: &str) -> Result<()>;
    /// Deletes a stored secret (deleting an absent entry is not an error).
    fn delete(&self, service: &str, account: &str) -> Result<()>;
}

/// Production Linux Secret Service credential store (`org.freedesktop.secrets`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SecretServiceStore;

impl SecretServiceStore {
    /// Creates a store backed by the desktop Secret Service.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    fn entry(service: &str, account: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(service, account)
            .map_err(|error| AuthError::CredentialStore(error.to_string()))
    }
}

impl CredentialStore for SecretServiceStore {
    fn load(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>> {
        let entry = Self::entry(service, account)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(AuthError::CredentialStore(error.to_string())),
        }
    }

    fn store(&self, service: &str, account: &str, secret: &str) -> Result<()> {
        let entry = Self::entry(service, account)?;
        entry
            .set_password(secret)
            .map_err(|error| AuthError::CredentialStore(error.to_string()))
    }

    fn delete(&self, service: &str, account: &str) -> Result<()> {
        let entry = Self::entry(service, account)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(AuthError::CredentialStore(error.to_string())),
        }
    }
}

/// Non-persistent in-memory credential store for deterministic tests.
#[derive(Default)]
pub struct MemoryCredentialStore {
    entries: Mutex<HashMap<(String, String), Zeroizing<String>>>,
}

impl MemoryCredentialStore {
    /// Creates an empty in-memory store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl fmt::Debug for MemoryCredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self
            .entries
            .lock()
            .map(|entries| entries.len())
            .unwrap_or(0);
        f.debug_struct("MemoryCredentialStore")
            .field("entries", &count)
            .finish()
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn load(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>> {
        let entries = self.entries.lock().map_err(|_| {
            AuthError::CredentialStore("credential store lock poisoned".to_string())
        })?;
        Ok(entries
            .get(&(service.to_string(), account.to_string()))
            .cloned())
    }

    fn store(&self, service: &str, account: &str, secret: &str) -> Result<()> {
        let mut entries = self.entries.lock().map_err(|_| {
            AuthError::CredentialStore("credential store lock poisoned".to_string())
        })?;
        entries.insert(
            (service.to_string(), account.to_string()),
            Zeroizing::new(secret.to_string()),
        );
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<()> {
        let mut entries = self.entries.lock().map_err(|_| {
            AuthError::CredentialStore("credential store lock poisoned".to_string())
        })?;
        entries.remove(&(service.to_string(), account.to_string()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip_and_delete() {
        let store = MemoryCredentialStore::new();
        assert_eq!(store.load("svc", "user").unwrap(), None);
        store.store("svc", "user", "secret-1").unwrap();
        assert_eq!(
            store.load("svc", "user").unwrap().unwrap().as_str(),
            "secret-1"
        );
        assert_eq!(store.load("svc", "other").unwrap(), None);
        store.store("svc", "user", "secret-2").unwrap();
        assert_eq!(
            store.load("svc", "user").unwrap().unwrap().as_str(),
            "secret-2"
        );
        store.delete("svc", "user").unwrap();
        assert_eq!(store.load("svc", "user").unwrap(), None);
        store.delete("svc", "missing").unwrap();
    }

    #[test]
    fn memory_store_debug_does_not_print_secrets() {
        let store = MemoryCredentialStore::new();
        store.store("svc", "user", "super-secret").unwrap();
        let rendered = format!("{store:?}");
        assert!(rendered.contains("entries: 1"));
        assert!(!rendered.contains("super-secret"));
    }
}
