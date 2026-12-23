//! Credential storage backends for SSH profile secrets.
//!
//! Secrets (passwords, private-key passphrases) are **never** persisted inside
//! [`SshProfile`](crate::profile::SshProfile) or the `profiles.toml` file. They
//! live in a [`CredentialStore`] keyed by the profile `id`:
//!
//! - [`KeyringCredentialStore`] uses the OS-native credential store (Windows
//!   Credential Manager on Windows, Keychain on macOS, Secret Service on Linux)
//!   via the `keyring` crate.
//! - [`MemoryCredentialStore`] is an in-process store used by tests.

use std::collections::HashMap;

use parking_lot::Mutex;

/// Default keyring service name under which Termc stores SSH secrets.
pub const DEFAULT_KEYRING_SERVICE: &str = "termc.ssh";

/// Abstract credential storage keyed by SSH profile id.
pub trait CredentialStore: Send + Sync {
    /// Look up the secret for `profile_id`.
    ///
    /// Returns `Ok(None)` when no secret is stored for that profile.
    fn get_secret(&self, profile_id: &str) -> Result<Option<String>, String>;

    /// Store (or overwrite) the secret for `profile_id`.
    fn set_secret(&self, profile_id: &str, secret: &str) -> Result<(), String>;

    /// Delete the secret for `profile_id`.
    ///
    /// Deleting a profile with no stored secret succeeds.
    fn delete_secret(&self, profile_id: &str) -> Result<(), String>;
}

/// OS credential-store backed implementation using the `keyring` crate.
///
/// On Windows this is the Windows Credential Manager.
pub struct KeyringCredentialStore {
    service: String,
}

impl KeyringCredentialStore {
    /// Create a store that namespaces entries under `service`.
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    /// The service name used as the keyring "service" attribute.
    pub fn service(&self) -> &str {
        &self.service
    }

    fn entry(&self, profile_id: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, profile_id).map_err(|err| {
            format!("failed to open keyring entry for profile '{profile_id}': {err}")
        })
    }
}

impl Default for KeyringCredentialStore {
    fn default() -> Self {
        Self::new(DEFAULT_KEYRING_SERVICE)
    }
}

impl CredentialStore for KeyringCredentialStore {
    fn get_secret(&self, profile_id: &str) -> Result<Option<String>, String> {
        let entry = self.entry(profile_id)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(format!(
                "failed to read secret for profile '{profile_id}': {err}"
            )),
        }
    }

    fn set_secret(&self, profile_id: &str, secret: &str) -> Result<(), String> {
        let entry = self.entry(profile_id)?;
        entry
            .set_password(secret)
            .map_err(|err| format!("failed to store secret for profile '{profile_id}': {err}"))
    }

    fn delete_secret(&self, profile_id: &str) -> Result<(), String> {
        let entry = self.entry(profile_id)?;
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(format!(
                "failed to delete secret for profile '{profile_id}': {err}"
            )),
        }
    }
}

/// In-memory credential store for tests and ephemeral use.
#[derive(Default)]
pub struct MemoryCredentialStore {
    secrets: Mutex<HashMap<String, String>>,
}

impl MemoryCredentialStore {
    /// Create an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn get_secret(&self, profile_id: &str) -> Result<Option<String>, String> {
        Ok(self.secrets.lock().get(profile_id).cloned())
    }

    fn set_secret(&self, profile_id: &str, secret: &str) -> Result<(), String> {
        self.secrets
            .lock()
            .insert(profile_id.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete_secret(&self, profile_id: &str) -> Result<(), String> {
        self.secrets.lock().remove(profile_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip() {
        let store = MemoryCredentialStore::new();
        assert_eq!(store.get_secret("p1").unwrap(), None);

        store.set_secret("p1", "s3cr3t").unwrap();
        assert_eq!(store.get_secret("p1").unwrap(), Some("s3cr3t".to_string()));

        store.set_secret("p1", "overwritten").unwrap();
        assert_eq!(
            store.get_secret("p1").unwrap(),
            Some("overwritten".to_string())
        );

        store.delete_secret("p1").unwrap();
        assert_eq!(store.get_secret("p1").unwrap(), None);
    }

    #[test]
    fn memory_store_is_keyed_by_profile_id() {
        let store = MemoryCredentialStore::new();
        store.set_secret("a", "alpha").unwrap();
        store.set_secret("b", "beta").unwrap();
        assert_eq!(store.get_secret("a").unwrap(), Some("alpha".to_string()));
        assert_eq!(store.get_secret("b").unwrap(), Some("beta".to_string()));

        store.delete_secret("a").unwrap();
        assert_eq!(store.get_secret("a").unwrap(), None);
        assert_eq!(store.get_secret("b").unwrap(), Some("beta".to_string()));
    }

    #[test]
    fn memory_store_delete_missing_is_ok() {
        let store = MemoryCredentialStore::new();
        assert!(store.delete_secret("does-not-exist").is_ok());
    }

    #[test]
    fn memory_store_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<MemoryCredentialStore>();
        assert_send_sync::<KeyringCredentialStore>();
    }

    #[test]
    fn keyring_store_default_service_and_custom_service() {
        let default_store = KeyringCredentialStore::default();
        assert_eq!(default_store.service(), "termc.ssh");

        let custom = KeyringCredentialStore::new("com.example.termc");
        assert_eq!(custom.service(), "com.example.termc");
    }

    #[test]
    fn credential_store_trait_object_usable() {
        let store: Box<dyn CredentialStore> = Box::new(MemoryCredentialStore::default());
        store.set_secret("id", "pw").unwrap();
        assert_eq!(store.get_secret("id").unwrap(), Some("pw".to_string()));
        store.delete_secret("id").unwrap();
        assert_eq!(store.get_secret("id").unwrap(), None);
    }
}
