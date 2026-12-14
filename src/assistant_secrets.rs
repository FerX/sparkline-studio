//! OS-backed assistant credentials.
//!
//! Provider credentials never enter preferences or project documents. Native
//! credential-store calls are serialized because Linux Secret Service calls
//! block and Windows does not guarantee cross-thread ordering.

use crate::assistant::{AssistantError, ProviderSecret};
use std::sync::{Mutex, OnceLock};

const SERVICE: &str = "app.sparkline.studio.assistant";

fn keyring_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyringSecretStore;

impl KeyringSecretStore {
    pub fn store(&self, provider_id: &str, secret: ProviderSecret) -> Result<(), AssistantError> {
        validate_provider_id(provider_id)?;
        let _guard = keyring_lock()
            .lock()
            .map_err(|_| storage_error("credential store lock is unavailable"))?;
        store_with_backend(&KeyringCredential(entry(provider_id)?), secret)
    }

    pub fn load(&self, provider_id: &str) -> Result<Option<ProviderSecret>, AssistantError> {
        validate_provider_id(provider_id)?;
        let _guard = keyring_lock()
            .lock()
            .map_err(|_| storage_error("credential store lock is unavailable"))?;
        match entry(provider_id)?.get_secret() {
            Ok(bytes) => ProviderSecret::from_bytes(bytes).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(storage_error("could not read the credential")),
        }
    }

    pub fn delete(&self, provider_id: &str) -> Result<(), AssistantError> {
        validate_provider_id(provider_id)?;
        let _guard = keyring_lock()
            .lock()
            .map_err(|_| storage_error("credential store lock is unavailable"))?;
        match entry(provider_id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(storage_error("could not delete the credential")),
        }
    }
}

#[derive(Debug)]
enum BackendError {
    Missing,
    Other,
}

trait CredentialBackend {
    fn get(&self) -> Result<Vec<u8>, BackendError>;
    fn set(&self, secret: &[u8]) -> Result<(), BackendError>;
    fn delete(&self) -> Result<(), BackendError>;
}

struct KeyringCredential(keyring::Entry);

impl CredentialBackend for KeyringCredential {
    fn get(&self) -> Result<Vec<u8>, BackendError> {
        self.0.get_secret().map_err(|error| match error {
            keyring::Error::NoEntry => BackendError::Missing,
            _ => BackendError::Other,
        })
    }

    fn set(&self, secret: &[u8]) -> Result<(), BackendError> {
        self.0.set_secret(secret).map_err(|_| BackendError::Other)
    }

    fn delete(&self) -> Result<(), BackendError> {
        self.0.delete_credential().map_err(|error| match error {
            keyring::Error::NoEntry => BackendError::Missing,
            _ => BackendError::Other,
        })
    }
}

struct SecretBytes(Vec<u8>);

impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

fn store_with_backend(
    backend: &dyn CredentialBackend,
    secret: ProviderSecret,
) -> Result<(), AssistantError> {
    let previous = match backend.get() {
        Ok(bytes) => Some(SecretBytes(bytes)),
        Err(BackendError::Missing) => None,
        Err(BackendError::Other) => {
            return Err(storage_error("could not read the existing credential"));
        }
    };
    if backend.set(secret.as_bytes()).is_err() {
        rollback(backend, previous.as_ref());
        return Err(storage_error("could not save the credential"));
    }
    let verified = backend
        .get()
        .map(SecretBytes)
        .map(|stored| same_bytes(&stored.0, secret.as_bytes()))
        .unwrap_or(false);
    if !verified {
        rollback(backend, previous.as_ref());
        return Err(storage_error("credential verification failed"));
    }
    Ok(())
}

fn rollback(backend: &dyn CredentialBackend, previous: Option<&SecretBytes>) {
    match previous {
        Some(previous) => {
            let _ = backend.set(&previous.0);
        }
        None => {
            let _ = backend.delete();
        }
    }
}

fn entry(provider_id: &str) -> Result<keyring::Entry, AssistantError> {
    keyring::Entry::new(SERVICE, provider_id)
        .map_err(|_| storage_error("could not open the OS credential store"))
}

fn validate_provider_id(provider_id: &str) -> Result<(), AssistantError> {
    if provider_id.is_empty()
        || provider_id.len() > 64
        || !provider_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(AssistantError::Provider(
            "Provider ID must use 1..=64 ASCII letters, digits, dots, dashes or underscores".into(),
        ));
    }
    Ok(())
}

fn same_bytes(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

fn storage_error(message: &str) -> AssistantError {
    // Platform errors are intentionally not forwarded: some credential stores
    // include account metadata in their Display implementation.
    AssistantError::Provider(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct CorruptFirstWrite {
        state: Mutex<(Vec<u8>, usize)>,
    }

    impl CredentialBackend for CorruptFirstWrite {
        fn get(&self) -> Result<Vec<u8>, BackendError> {
            Ok(self.state.lock().unwrap().0.clone())
        }

        fn set(&self, secret: &[u8]) -> Result<(), BackendError> {
            let mut state = self.state.lock().unwrap();
            state.1 += 1;
            state.0 = if state.1 == 1 {
                b"corrupt-write".to_vec()
            } else {
                secret.to_vec()
            };
            Ok(())
        }

        fn delete(&self) -> Result<(), BackendError> {
            self.state.lock().unwrap().0.clear();
            Ok(())
        }
    }

    #[test]
    fn provider_ids_are_safe_keyring_accounts() {
        for valid in ["openai", "studio.local-1", "provider_name"] {
            validate_provider_id(valid).unwrap();
        }
        for invalid in ["", "space name", "../provider", "provider/key"] {
            assert!(validate_provider_id(invalid).is_err());
        }
    }

    #[test]
    fn byte_comparison_checks_length_and_contents() {
        assert!(same_bytes(b"secret", b"secret"));
        assert!(!same_bytes(b"secret", b"secrex"));
        assert!(!same_bytes(b"secret", b"secret-long"));
    }

    #[test]
    fn failed_verification_restores_existing_credential() {
        let backend = CorruptFirstWrite {
            state: Mutex::new((b"existing-secret".to_vec(), 0)),
        };
        let result = store_with_backend(
            &backend,
            ProviderSecret::new("replacement-secret".into()).unwrap(),
        );
        assert!(result.is_err());
        assert_eq!(backend.get().unwrap(), b"existing-secret");
    }
}
