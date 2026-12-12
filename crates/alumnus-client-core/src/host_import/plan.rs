use std::collections::HashMap;

use alumnus_sync_protocol::Document;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Preview, Reconciled};
use crate::{credentials, keychain::KeyEntry, ssh::Target};

/// What an import turns into: records ready for one library write, the keys to add to the
/// keychain first, and the credentials to attach to the new profiles after.
#[derive(Default)]
pub struct Plan {
    pub preview: Preview,
    pub keys: Vec<Key>,
    pub credentials: Vec<Credential>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.preview.documents().is_empty() && self.keys.is_empty()
    }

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

    pub fn prepare_credentials(
        &self,
        reconciled: &mut Reconciled,
        existing: &[Document],
        scope: &str,
        team: bool,
    ) -> (Vec<CredentialWrite>, usize) {
        let groups: Vec<_> = existing
            .iter()
            .chain(&reconciled.changes.added)
            .filter(|document| matches!(document, Document::Group { .. }))
            .cloned()
            .collect();
        let mut credentials: HashMap<_, _> = self
            .credentials
            .iter()
            .map(|credential| {
                let profile = reconciled
                    .remap
                    .get(&credential.profile)
                    .unwrap_or(&credential.profile);
                (*profile, credential)
            })
            .collect();
        let mut writes = Vec::new();
        let added = reconciled
            .changes
            .added
            .iter_mut()
            .map(|document| (document, ""));
        let updated = reconciled.changes.updated.iter_mut().map(|update| {
            let previous_username = match &update.expected {
                Document::Profile { username, .. } => username.as_str(),
                _ => "",
            };
            (&mut update.document, previous_username)
        });
        for (document, shared_username) in added.chain(updated) {
            let Document::Profile { username, .. } = document else {
                continue;
            };
            let private_username = if team {
                let imported = std::mem::replace(username, shared_username.to_owned());
                (!imported.is_empty()).then_some(imported)
            } else {
                None
            };
            let Some((id, target)) = credentials::profile_target_in(document, &groups) else {
                continue;
            };
            let credential = credentials.remove(&id);
            if private_username.is_some() || credential.is_some() {
                writes.push(CredentialWrite {
                    profile: id,
                    association: credentials::profile_id(scope, id, &target),
                    target,
                    username: private_username,
                    password: credential.and_then(|value| value.password.clone()),
                    key: credential.and_then(|value| value.key),
                });
            }
        }
        (writes, credentials.len())
    }
}

pub struct CredentialWrite {
    pub profile: Uuid,
    pub association: String,
    pub target: Target,
    pub username: Option<String>,
    pub password: Option<Zeroizing<String>>,
    /// Index into the import plan's keys.
    pub key: Option<usize>,
}

impl CredentialWrite {
    pub fn matches_destination(&self, documents: &[Document]) -> bool {
        documents
            .iter()
            .find(
                |document| matches!(document, Document::Profile { id, .. } if *id == self.profile),
            )
            .and_then(|document| credentials::profile_target_in(document, documents))
            .is_some_and(|(_, target)| {
                self.target.username == target.username
                    && self.target.matches_endpoint(&target.host, target.port)
            })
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
