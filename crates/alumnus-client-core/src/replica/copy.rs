use std::collections::{HashMap, HashSet};

use alumnus_sync_protocol::{Document, EntityKey, EntityKind, Mutation};
use uuid::Uuid;

use crate::{
    credentials::{self, CredentialError, ProfileCredentials, profile_target_in},
    keychain::Vault,
    private_vault::{self, Credential, Identity, IdentityLink, PrivateVault},
    ssh::Target,
    store::StoreError,
};

use super::{Error, Replica};

#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error(transparent)]
    Replica(#[from] Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Vault(#[from] private_vault::Error),
    #[error(transparent)]
    Key(#[from] crate::keychain::Error),
    #[error(transparent)]
    Credentials(#[from] CredentialError),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
}

struct CopiedHost {
    telnet: Option<(String, String)>,
    source: String,
    destination: IdentityLink,
    target: Target,
}

impl Replica {
    pub async fn copy_local_to_personal(
        &self,
        selected: HashSet<EntityKey>,
    ) -> Result<(), CopyError> {
        self.copy_local(selected, &PrivateVault::local(self.store.clone()))
            .await
    }

    pub(super) async fn copy_local(
        &self,
        mut selected: HashSet<EntityKey>,
        local_vault: &PrivateVault,
    ) -> Result<(), CopyError> {
        let personal = self.personal.as_ref().ok_or(Error::Locked)?;
        let credential_replica = self.credentials();
        let vault = &personal.keyring;
        let encryption_key = vault.key(false).await?.ok_or(Error::Locked)?;
        let local_documents = self.store.local_documents().await?;
        let (mut documents, hosts) = copy_hosts(local_documents, &mut selected, &personal.scope)?;
        for document in &documents {
            if let Document::Group { settings, .. } = document
                && let Some(id) = settings.identity
            {
                selected.insert(EntityKey {
                    kind: EntityKind::Credential,
                    id,
                });
            }
        }
        let local_credentials = if hosts.is_empty() && selected.is_empty() {
            Vec::new()
        } else {
            local_vault.records().await?
        };
        let bindings: HashMap<_, _> = hosts
            .iter()
            .filter_map(|host| host.telnet.as_ref().cloned())
            .collect();
        let mut telnet = Vec::new();
        let mut telnet_identities = HashSet::new();
        for record in &local_credentials {
            if let Credential::Telnet { association, login } = &record.value
                && let Some(destination) = bindings.get(association)
            {
                if let Some(id) = login.identity {
                    telnet_identities.insert(id);
                }
                telnet.push((destination.clone(), login.clone()));
            }
        }
        let mut identities = Vec::new();
        let mut identity_ids = HashMap::new();
        let mut linked_hosts = HashSet::new();
        for record in local_credentials {
            let Credential::Identity(mut identity) = record.value else {
                continue;
            };
            let explicitly_selected = selected.remove(&record.document.key());
            let mut links = Vec::new();
            for existing in identity.links {
                if let Some(host) = hosts
                    .iter()
                    .find(|host| host.source == existing.association)
                {
                    if !linked_hosts.insert(existing.association) {
                        return Err(Error::Conflict.into());
                    }
                    links.push(IdentityLink {
                        fingerprint: existing.fingerprint,
                        ..host.destination.clone()
                    });
                }
            }
            let used_for_ssh = explicitly_selected || !links.is_empty();
            if used_for_ssh || telnet_identities.contains(&record.document.key().id) {
                // A Telnet-only reference must not bring an SSH private key into the cloud.
                if !used_for_ssh {
                    identity.key = None;
                }
                identity.links = links;
                let id = Uuid::new_v4();
                identity_ids.insert(record.document.key().id, id);
                identities.push((id, identity));
            }
        }
        for document in &mut documents {
            if let Document::Group { settings, .. } = document
                && let Some(id) = &mut settings.identity
            {
                *id = *identity_ids.get(id).ok_or(Error::MissingRecord)?;
            }
        }
        for host in hosts {
            if !linked_hosts.contains(&host.source)
                && let Some(identity) = self.copy_profile_credentials(host).await?
            {
                identities.push((Uuid::new_v4(), identity));
            }
        }

        let keys = Vault::new(self.store.clone());
        let entries = keys.entries().await?;
        let biometric_keys: HashSet<_> = entries
            .iter()
            .filter(|entry| entry.is_biometric())
            .map(|entry| entry.id)
            .collect();
        for (_, identity) in &mut identities {
            if identity
                .key
                .is_some_and(|key| biometric_keys.contains(&key))
            {
                identity.key = None;
            }
        }
        let referenced_keys: HashSet<_> = selected
            .iter()
            .map(|key| key.id)
            .chain(identities.iter().filter_map(|(_, identity)| identity.key))
            .collect();
        let key_ids: HashMap<_, _> = if referenced_keys.is_empty() {
            HashMap::new()
        } else {
            entries
                .into_iter()
                .filter(|key| referenced_keys.contains(&key.id) && !key.is_biometric())
                .map(|key| (key.id, Uuid::new_v4()))
                .collect()
        };
        if selected
            .iter()
            .any(|key| key.kind != EntityKind::Credential || !key_ids.contains_key(&key.id))
        {
            return Err(Error::MissingRecord.into());
        }

        let mut credentials = Vec::new();
        for (association, mut login) in telnet {
            if let Some(id) = &mut login.identity {
                *id = *identity_ids.get(id).ok_or(Error::MissingRecord)?;
            }
            let id = private_vault::telnet::record_id(&association)?;
            credentials.push(vault.seal(
                id,
                &Credential::Telnet { association, login },
                &encryption_key,
            )?);
        }
        for (&old_id, &id) in &key_ids {
            let (mut entry, material) = keys.named_material(old_id).await?;
            entry.id = id;
            let value = Credential::Key {
                entry,
                secret: material.secret,
                passphrase: material.passphrase,
            };
            credentials.push(vault.seal(id, &value, &encryption_key)?);
        }
        let mut reused_keys = HashSet::new();
        for (identity_id, mut identity) in identities {
            if let Some(id) = &mut identity.key {
                if let Some(&new_id) = key_ids.get(id) {
                    *id = new_id;
                } else {
                    reused_keys.insert(*id);
                }
            }
            credentials.push(vault.seal(
                identity_id,
                &Credential::Identity(identity),
                &encryption_key,
            )?);
        }

        // Publish both replicas together so a failed copy cannot leave duplicates on retry.
        self.prepare_personal().await?;
        let mut tx = self.store.begin_write().await.map_err(Error::from)?;
        if !documents.is_empty() {
            let mut state = self.load_state(&mut *tx).await?;
            for document in documents {
                state.edit(Mutation::put(document))?;
            }
            self.write_state(&mut tx, &state).await?;
        }
        if !credentials.is_empty() {
            let mut state = credential_replica.load_state(&mut *tx).await?;
            if !reused_keys.is_empty() {
                for document in state.documents() {
                    if reused_keys.contains(&document.key().id)
                        && matches!(
                            vault.open(&document, &encryption_key)?,
                            Credential::Key { .. }
                        )
                    {
                        reused_keys.remove(&document.key().id);
                    }
                }
                if !reused_keys.is_empty() {
                    return Err(Error::MissingRecord.into());
                }
            }
            for document in credentials {
                state.edit(Mutation::put(document))?;
            }
            credential_replica.write_state(&mut tx, &state).await?;
        }
        tx.commit().await.map_err(Error::from)?;
        Ok(())
    }

    async fn copy_profile_credentials(
        &self,
        mut host: CopiedHost,
    ) -> Result<Option<Identity>, CopyError> {
        if host.target.username.is_empty() {
            return Ok(None);
        }
        let known = self
            .store
            .saved_host_key(&host.target.host, host.target.port)
            .await?
            .map(|key| key.fingerprint);
        let pins = self
            .store
            .saved_host_fingerprints(&host.target.host)
            .await?;
        let credentials = tokio::task::spawn_blocking(move || {
            let mut credentials = ProfileCredentials::load(&host.source)?.unwrap_or_default();
            let profile_pin = credentials.host_fingerprint.as_deref();
            let preferred = profile_pin.or(known.as_deref());
            if credentials.password.is_none() {
                let alternatives = pins.iter().map(String::as_str);
                let remembered = find_remembered_password(
                    preferred,
                    profile_pin.is_none(),
                    alternatives,
                    |fingerprint| {
                        let id = credentials::session_password_id(&host.source, fingerprint);
                        credentials::get_optional(credentials::SSH_PASSWORD, &id)
                            .map_err(CredentialError::from)
                    },
                )?;
                if let Some((fingerprint, password)) = remembered {
                    credentials.host_fingerprint = Some(fingerprint.to_owned());
                    credentials.password = Some(password);
                }
            }
            credentials.host_fingerprint = credentials.host_fingerprint.or(known);
            Ok::<_, CredentialError>(credentials)
        })
        .await??;
        if credentials.password.is_none() && credentials.key.is_none() {
            return Ok(None);
        }
        host.destination.fingerprint = credentials.host_fingerprint;
        Ok(Some(Identity {
            label: host.destination.label.clone(),
            username: host.target.username,
            password: credentials.password,
            key: credentials.key,
            links: vec![host.destination],
        }))
    }
}

fn find_remembered_password<'a, T, E>(
    preferred: Option<&'a str>,
    allow_fallback: bool,
    alternatives: impl Iterator<Item = &'a str>,
    mut read: impl FnMut(&str) -> Result<Option<T>, E>,
) -> Result<Option<(&'a str, T)>, E> {
    if let Some(pin) = preferred
        && let Some(password) = read(pin)?
    {
        return Ok(Some((pin, password)));
    }
    if !allow_fallback {
        return Ok(None);
    }
    let mut found = None;
    for pin in alternatives.filter(|pin| Some(*pin) != preferred) {
        if let Some(password) = read(pin)? {
            if found.is_some() {
                return Ok(None);
            }
            found = Some((pin, password));
        }
    }
    Ok(found)
}

fn copy_hosts(
    documents: Vec<Document>,
    selected: &mut HashSet<EntityKey>,
    destination: &str,
) -> Result<(Vec<Document>, Vec<CopiedHost>), Error> {
    let mut pending: Vec<_> = selected
        .iter()
        .filter(|key| key.kind != EntityKind::Credential)
        .copied()
        .collect();
    let sources: HashMap<_, _> = documents
        .iter()
        .map(|document| (document.key(), document))
        .collect();
    while let Some(key) = pending.pop() {
        let source = sources.get(&key).ok_or(Error::MissingRecord)?;
        if let Some(id) = source.parent_group() {
            let group = EntityKey {
                kind: EntityKind::Group,
                id,
            };
            if selected.insert(group) {
                pending.push(group);
            }
        }
        if let Some(id) = source.startup_snippet() {
            let snippet = EntityKey {
                kind: EntityKind::Snippet,
                id,
            };
            if sources.contains_key(&snippet) && selected.insert(snippet) {
                pending.push(snippet);
            }
        }
        let jump_hosts = match source {
            Document::Profile { jump_hosts, .. } => jump_hosts.as_deref().unwrap_or_default(),
            Document::Group { settings, .. } => settings.jump_hosts.as_deref().unwrap_or_default(),
            Document::Snippet { package_id, .. } => {
                if let Some(id) = package_id {
                    let package = EntityKey {
                        kind: EntityKind::SnippetPackage,
                        id: *id,
                    };
                    if sources.contains_key(&package) && selected.insert(package) {
                        pending.push(package);
                    }
                }
                continue;
            }
            Document::SnippetPackage { .. } => continue,
            _ => return Err(Error::MissingRecord),
        };
        for &id in jump_hosts {
            let jump = EntityKey {
                kind: EntityKind::Profile,
                id,
            };
            if selected.insert(jump) {
                pending.push(jump);
            }
        }
    }
    let copies: HashMap<_, _> = selected
        .iter()
        .filter(|key| key.kind != EntityKind::Credential)
        .map(|&key| (key, Uuid::new_v4()))
        .collect();
    let mut groups = Vec::new();
    let mut group_depth = HashMap::new();
    let mut profiles = Vec::new();
    let mut packages = Vec::new();
    let mut snippets = Vec::new();
    let mut hosts = Vec::new();
    for (key, id) in &copies {
        let source = *sources.get(key).ok_or(Error::MissingRecord)?;
        selected.remove(key);
        let mut document = source.clone();
        let parent = document.parent_group().and_then(|id| {
            copies
                .get(&EntityKey {
                    kind: EntityKind::Group,
                    id,
                })
                .copied()
        });
        document.set_parent_group(parent);
        if let Some(startup) = document.startup_snippet_mut() {
            *startup = startup.and_then(|id| {
                copies
                    .get(&EntityKey {
                        kind: EntityKind::Snippet,
                        id,
                    })
                    .copied()
            });
        }
        match &mut document {
            Document::Group {
                id: group,
                settings,
                ..
            } => {
                let mut depth = 0;
                let mut visited = HashSet::from([key.id]);
                let mut next = source.parent_group();
                while let Some(parent) = next {
                    let parent = EntityKey {
                        kind: EntityKind::Group,
                        id: parent,
                    };
                    if !copies.contains_key(&parent) {
                        break;
                    }
                    if !visited.insert(parent.id) {
                        return Err(Error::Conflict);
                    }
                    depth += 1;
                    next = sources[&parent].parent_group();
                }
                group_depth.insert(*id, depth);
                *group = *id;
                if let Some(hops) = &mut settings.jump_hosts {
                    for hop in hops {
                        *hop = copies[&EntityKey {
                            kind: EntityKind::Profile,
                            id: *hop,
                        }];
                    }
                }
                groups.push(document);
            }
            Document::Profile {
                id: profile,
                name,
                jump_hosts,
                ..
            } => {
                let (_, target) =
                    profile_target_in(source, &documents).ok_or(Error::MissingRecord)?;
                *profile = *id;
                for jump in jump_hosts.iter_mut().flatten() {
                    *jump = copies[&EntityKey {
                        kind: EntityKind::Profile,
                        id: *jump,
                    }];
                }
                let label = name.clone();
                hosts.push(CopiedHost {
                    telnet: credentials::telnet_profile_id("local", source)
                        .zip(credentials::telnet_profile_id(destination, &document)),
                    source: credentials::profile_id("local", key.id, &target),
                    destination: IdentityLink {
                        association: credentials::profile_id(destination, *id, &target),
                        label,
                        fingerprint: None,
                    },
                    target,
                });
                profiles.push(document);
            }
            Document::SnippetPackage { id: package, .. } => {
                *package = *id;
                packages.push(document);
            }
            Document::Snippet {
                id: snippet,
                package_id,
                targets,
                ..
            } => {
                *snippet = *id;
                *package_id = package_id.and_then(|id| {
                    copies
                        .get(&EntityKey {
                            kind: EntityKind::SnippetPackage,
                            id,
                        })
                        .copied()
                });
                targets.retain_mut(|target| {
                    if let Some(id) = copies.get(&EntityKey {
                        kind: EntityKind::Profile,
                        id: *target,
                    }) {
                        *target = *id;
                        true
                    } else {
                        false
                    }
                });
                snippets.push(document);
            }
            _ => return Err(Error::InvalidResponse),
        }
    }
    groups.sort_by_key(|document| group_depth[&document.key().id]);
    groups.extend(profiles);
    groups.extend(packages);
    groups.extend(snippets);
    Ok((groups, hosts))
}

#[cfg(test)]
mod tests {
    use super::find_remembered_password;

    #[test]
    fn an_unvisited_port_uses_the_only_remembered_password_with_its_original_pin() {
        let passwords = [("original-key", "remembered-password")];
        let lookup = |pin: &str| {
            Ok::<_, std::convert::Infallible>(
                passwords
                    .iter()
                    .find(|(key, _)| *key == pin)
                    .map(|(_, value)| *value),
            )
        };
        let pins = ["current-port-without-password", "original-key"];
        assert_eq!(
            find_remembered_password(None, true, pins.into_iter(), lookup).unwrap(),
            Some(("original-key", "remembered-password"))
        );
        assert_eq!(
            find_remembered_password(Some(pins[0]), false, pins.into_iter(), lookup).unwrap(),
            None,
        );
    }
}
