use uuid::Uuid;
use zeroize::Zeroizing;

use super::Preview;
use crate::keychain::KeyEntry;

/// What an import turns into: records ready for one library write, the keys to add to the
/// keychain first, and the credentials to attach to the new profiles after.
#[derive(Default)]
pub struct Plan {
    pub preview: Preview,
    pub keys: Vec<Key>,
    pub credentials: Vec<Credential>,
}

impl Plan {
    /// For each of [`Plan::keys`], the first Keychain entry with the same public-key fingerprint.
    pub fn existing_keys(&self, entries: &[KeyEntry]) -> Vec<Option<Uuid>> {
        self.keys
            .iter()
            .map(|key| {
                let fingerprint = key.fingerprint.as_deref()?;
                entries
                    .iter()
                    .find(|entry| entry.fingerprint == fingerprint)
                    .map(|entry| entry.id)
            })
            .collect()
    }
}

pub struct Key {
    pub label: String,
    pub private_key: Zeroizing<String>,
    pub passphrase: Zeroizing<String>,
    /// SHA-256 fingerprint of the public key, when the key can be parsed.
    pub fingerprint: Option<String>,
}

impl Key {
    pub(crate) fn new(
        label: String,
        private_key: Zeroizing<String>,
        passphrase: Zeroizing<String>,
    ) -> Self {
        let fingerprint = crate::keys::describe(&private_key, None)
            .or_else(|error| match passphrase.as_str() {
                "" => Err(error),
                passphrase => crate::keys::describe(&private_key, Some(passphrase)),
            })
            .ok()
            .map(|info| info.fingerprint);
        Self {
            label,
            private_key,
            passphrase,
            fingerprint,
        }
    }
}

pub struct Credential {
    pub profile: Uuid,
    pub password: Option<Zeroizing<String>>,
    /// Index into [`Plan::keys`].
    pub key: Option<usize>,
}
