use std::collections::{HashMap, HashSet};

use alumnus_sync_protocol::Document;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Preview, Reconciled};
use crate::{
    credentials,
    keychain::{KeyEntry, KeyUpdate},
    ssh::Target,
};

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
        if self.keys.is_empty() {
            return Vec::new();
        }
        let mut first = HashMap::new();
        for entry in entries {
            first.entry(entry.fingerprint.as_str()).or_insert(entry.id);
        }
        self.keys
            .iter()
            .map(|key| first.get(key.fingerprint.as_deref()?).copied())
            .collect()
    }

    pub fn prepare_credentials(
        &self,
        reconciled: &mut Reconciled,
        existing: &[Document],
        scope: &str,
        team: bool,
    ) -> PreparedCredentials {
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
        let mut prepared = PreparedCredentials::default();
        let added = reconciled
            .changes
            .added
            .iter_mut()
            .map(|document| (document, None));
        let updated = reconciled
            .changes
            .updated
            .iter_mut()
            .map(|update| (&mut update.document, Some(&update.expected)));
        for (document, previous) in added.chain(updated) {
            let Document::Profile {
                id,
                username,
                group_id,
                ..
            } = document
            else {
                continue;
            };
            let shared_username = match previous {
                Some(Document::Profile { username, .. }) => username.as_str(),
                _ => "",
            };
            let has_login = !username.trim().is_empty();
            let credential = credentials.remove(id);
            let password = credential.and_then(|value| value.password.as_ref());
            if !has_login && password.is_some() {
                prepared.skipped_passwords += 1;
            }
            let password = password.filter(|_| has_login).cloned();
            // Keys still locked at submission were skipped. Keep the other key indices stable.
            let key = credential.and_then(|value| value.key).filter(|&index| {
                self.keys
                    .get(index)
                    .is_some_and(|key| !key.requires_passphrase())
            });
            // A login resolved through a group is a match, not a new host-level override.
            if !team
                && group_id.is_some()
                && previous.and_then(Document::parent_group) == *group_id
                && password.is_none()
                && key.is_none()
            {
                shared_username.clone_into(username);
                continue;
            }
            let private_username = if team {
                let imported = std::mem::replace(username, shared_username.to_owned());
                has_login.then_some(imported)
            } else {
                None
            };
            let Some((id, target)) = credentials::profile_target_in(document, &groups) else {
                prepared.unassociated += usize::from(credential.is_some());
                continue;
            };
            if (password.is_some() || key.is_some())
                && let Document::Profile {
                    prefer_group_credentials,
                    ..
                } = document
            {
                *prefer_group_credentials = false;
            }
            if private_username.is_some() || password.is_some() || key.is_some() {
                prepared.writes.push(CredentialWrite {
                    profile: id,
                    association: credentials::profile_id(scope, id, &target),
                    target,
                    username: private_username,
                    host_fingerprint: credential.and_then(|value| value.host_fingerprint.clone()),
                    password,
                    key,
                });
            }
        }
        prepared.unassociated += credentials.len();
        prepared
    }
}

#[derive(Default)]
pub struct PreparedCredentials {
    pub writes: Vec<CredentialWrite>,
    pub unassociated: usize,
    pub skipped_passwords: usize,
}

impl PreparedCredentials {
    pub fn skip_linked(
        &mut self,
        reconciled: &mut Reconciled,
        existing: &[Document],
        scope: &str,
        linked: impl Fn(&str) -> bool,
    ) -> usize {
        // Matching uses the effective login, but the link still belongs to the original association.
        let mut preserved = HashSet::new();
        for update in &mut reconciled.changes.updated {
            if let Some((id, target)) = credentials::profile_target_in(&update.expected, existing)
                && linked(&credentials::profile_id(scope, id, &target))
                && let Document::Profile {
                    username,
                    prefer_group_credentials,
                    ..
                } = &mut update.document
            {
                *username = target.username;
                *prefer_group_credentials = update.expected.prefers_group_credentials();
                preserved.insert(id);
            }
        }
        let count = self.writes.len();
        self.writes
            .retain(|write| !preserved.contains(&write.profile) && !linked(&write.association));
        count - self.writes.len()
    }
}

pub struct CredentialWrite {
    pub profile: Uuid,
    pub association: String,
    pub target: Target,
    pub username: Option<String>,
    pub host_fingerprint: Option<String>,
    pub password: Option<Zeroizing<String>>,
    /// Index into the import plan's keys.
    pub key: Option<usize>,
}

impl CredentialWrite {
    /// A profile has a single pin for both the password and the signing key.
    /// Never move one secret to the other secret's server when merging.
    pub fn merge(
        &self,
        mut saved: credentials::ProfileCredentials,
        key: Option<Uuid>,
    ) -> Option<credentials::ProfileCredentials> {
        if self
            .username
            .as_deref()
            .is_some_and(|name| name != saved.username.as_deref().unwrap_or(&self.target.username))
        {
            saved.password = None;
            saved.key = None;
        }
        if (self.password.is_some() || key.is_some())
            && let Some(pin) = &self.host_fingerprint
        {
            let keeps_secret = (self.password.is_none() && saved.password.is_some())
                || (key.is_none() && saved.key.is_some());
            if saved.host_fingerprint.as_ref() != Some(pin)
                && (keeps_secret || saved.host_fingerprint.is_some())
            {
                return None;
            }
            saved.host_fingerprint = Some(pin.clone());
        }
        if let Some(username) = &self.username {
            saved.username = Some(username.clone());
        }
        if let Some(password) = &self.password {
            saved.password = Some(password.clone());
        }
        saved.key = key.or(saved.key);
        Some(saved)
    }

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
    remember_passphrase: bool,
    /// SHA-256 fingerprint of the public key, when the key can be parsed.
    pub fingerprint: Option<String>,
}

impl Key {
    pub fn update(&self, fallback_label: &str) -> Option<KeyUpdate> {
        if self.requires_passphrase() {
            return None;
        }
        let label = self.label.trim();
        Some(KeyUpdate {
            existing: None,
            label: if label.is_empty() {
                fallback_label
            } else {
                label
            }
            .to_owned(),
            secret: Some(self.private_key.clone()),
            passphrase: (!self.passphrase.is_empty()).then(|| self.passphrase.clone()),
            remember_passphrase: self.remember_passphrase,
            comment: None,
        })
    }

    pub fn requires_passphrase(&self) -> bool {
        self.passphrase.is_empty()
            && self.fingerprint.is_none()
            && crate::keys::encrypted_pem(&self.private_key)
    }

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
            remember_passphrase: !passphrase.is_empty(),
            passphrase,
            fingerprint,
        }
    }
}

pub struct Credential {
    pub profile: Uuid,
    pub host_fingerprint: Option<String>,
    pub password: Option<Zeroizing<String>>,
    /// Index into [`Plan::keys`].
    pub key: Option<usize>,
}
