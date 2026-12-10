use std::collections::{HashMap, HashSet};

use alumnus_sync_protocol::{Document, EntityKey, EntityKind, Mutation};
use uuid::Uuid;

use super::{Error, Replica, SyncIssue, state::State};
use crate::{
    cloud::{Authorization, Status},
    private_vault::IdentityLinkEdit,
    store::{delete_local_in, read_local_records, upsert_local_in},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub enum MoveDestination {
    Local,
    Cloud,
}

pub struct RecordMove {
    pub source: Document,
    pub destination: Document,
}

pub struct StorageMove {
    records: Vec<RecordMove>,
    members: Option<Vec<RecordMove>>,
    source_host_links: Vec<(Document, Document)>,
    identity_links: Vec<IdentityLinkEdit>,
}

impl StorageMove {
    pub fn record(record: RecordMove, members: Option<Vec<RecordMove>>) -> Self {
        Self {
            records: vec![record],
            members,
            source_host_links: Vec::new(),
            identity_links: Vec::new(),
        }
    }

    pub fn hosts(records: Vec<RecordMove>) -> Self {
        Self {
            records,
            members: None,
            source_host_links: Vec::new(),
            identity_links: Vec::new(),
        }
    }

    pub fn items(&self) -> impl DoubleEndedIterator<Item = &RecordMove> {
        self.records.iter().chain(self.members.iter().flatten())
    }

    pub fn items_mut(&mut self) -> impl Iterator<Item = &mut RecordMove> {
        self.records
            .iter_mut()
            .chain(self.members.iter_mut().flatten())
    }

    pub fn retain_snippet_links(
        document: &mut Document,
        contains: impl Fn(EntityKey) -> bool,
    ) -> bool {
        let Document::Snippet {
            package_id,
            targets,
            ..
        } = document
        else {
            return false;
        };
        let package_missing = package_id.is_some_and(|id| {
            !contains(EntityKey {
                kind: EntityKind::SnippetPackage,
                id,
            })
        });
        if package_missing {
            *package_id = None;
        }
        let target_count = targets.len();
        targets.retain(|&id| {
            contains(EntityKey {
                kind: EntityKind::Profile,
                id,
            })
        });
        package_missing || target_count != targets.len()
    }

    pub fn rebind_jump_hosts(&mut self, destination: &[Document]) -> Vec<(EntityKey, Uuid)> {
        let moved: HashMap<_, _> = self
            .items()
            .filter(|item| item.source.key().kind == EntityKind::Profile)
            .map(|item| (item.source.key().id, item.destination.key().id))
            .collect();
        let existing: HashSet<_> = destination
            .iter()
            .filter_map(|record| match record {
                Document::Profile { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        let mut removed = Vec::new();
        for item in self.items_mut() {
            let source = item.source.key();
            let jump_hosts = match &mut item.destination {
                Document::Profile { jump_hosts, .. } => jump_hosts.as_mut(),
                Document::Group { settings, .. } => settings.jump_hosts.as_mut(),
                _ => None,
            };
            if let Some(jump_hosts) = jump_hosts {
                jump_hosts.retain_mut(|hop| {
                    if let Some(id) = moved.get(hop) {
                        *hop = *id;
                        true
                    } else if existing.contains(hop) {
                        true
                    } else {
                        removed.push((source, *hop));
                        false
                    }
                });
            }
        }
        removed
    }

    pub fn detach_source_host_links(&mut self, source: &[Document]) -> &[(Document, Document)] {
        self.source_host_links = self.source_host_link_changes(source);
        &self.source_host_links
    }

    pub fn set_identity_link_edits(&mut self, edits: Vec<IdentityLinkEdit>) {
        self.identity_links = edits;
    }

    pub(crate) async fn rebind_identity_link_associations(
        &mut self,
        associations: &HashMap<String, String>,
    ) -> Result<(), crate::private_vault::Error> {
        if !associations.is_empty() {
            for edit in &mut self.identity_links {
                edit.rebind_associations(associations).await?;
            }
        }
        Ok(())
    }

    async fn update_identity_links(&self, tx: &mut sqlx::SqliteConnection) -> Result<(), Error> {
        for edit in &self.identity_links {
            edit.apply(tx).await.map_err(|_| Error::Conflict)?;
        }
        Ok(())
    }

    fn source_host_link_changes(&self, records: &[Document]) -> Vec<(Document, Document)> {
        let moved: HashSet<_> = self.items().map(|item| item.source.key()).collect();
        let moved_host = |id: Uuid| {
            moved.contains(&EntityKey {
                kind: EntityKind::Profile,
                id,
            })
        };
        let mut edits: Vec<_> = records
            .iter()
            .filter(|doc| !moved.contains(&doc.key()))
            .filter_map(|original| {
                let mut updated = original.clone();
                match &mut updated {
                    Document::Profile {
                        jump_hosts: Some(hops),
                        ..
                    }
                    | Document::Group {
                        settings:
                            alumnus_sync_protocol::GroupSettings {
                                jump_hosts: Some(hops),
                                ..
                            },
                        ..
                    } => {
                        hops.retain(|id| !moved_host(*id));
                    }
                    Document::ForwardingRule { ssh_host, .. }
                        if ssh_host.is_some_and(moved_host) =>
                    {
                        *ssh_host = None
                    }
                    Document::Snippet { targets, .. } => targets.retain(|id| !moved_host(*id)),
                    _ => {}
                }
                (&updated != original).then(|| (original.clone(), updated))
            })
            .collect();
        edits.sort_unstable_by_key(|(document, _)| {
            let key = document.key();
            (key.kind.as_str(), key.id)
        });
        edits
    }

    fn into_documents(self) -> Vec<Document> {
        self.records
            .into_iter()
            .map(|item| item.destination)
            .collect()
    }
}

pub(crate) struct MovedRecords {
    pub(crate) documents: Vec<Document>,
    local: Vec<Document>,
    cloud: Vec<Document>,
    issues: Vec<SyncIssue>,
}

pub struct MovedRecord {
    pub document: Document,
    pub local: Vec<Document>,
    pub cloud: Vec<Document>,
    pub issues: Vec<SyncIssue>,
}

impl Replica {
    /// Moves a record and optionally the members of a group or snippet package.
    /// Members left behind are detached from the source container.
    pub async fn move_storage(
        &self,
        destination: MoveDestination,
        record: RecordMove,
        members: Option<Vec<RecordMove>>,
    ) -> Result<MovedRecord, Error> {
        let moved = self
            .move_records(destination, StorageMove::record(record, members))
            .await?;
        Ok(MovedRecord {
            document: moved
                .documents
                .into_iter()
                .next()
                .ok_or(Error::MissingRecord)?,
            local: moved.local,
            cloud: moved.cloud,
            issues: moved.issues,
        })
    }

    pub(crate) async fn move_records(
        &self,
        destination: MoveDestination,
        transfer: StorageMove,
    ) -> Result<MovedRecords, Error> {
        self.prepare_personal().await?;
        let mut tx = self.store.begin_write().await?;
        let mut state = self.load_state(&mut *tx).await?;
        let local = read_local_records(&mut *tx).await?;
        let cloud = state.documents();
        let (source_records, destination_records) = match destination {
            MoveDestination::Local => (&cloud, &local),
            MoveDestination::Cloud => (&local, &cloud),
        };

        let destination_keys = match destination {
            MoveDestination::Local => local.iter().map(Document::key).collect(),
            MoveDestination::Cloud => state.entries.iter().map(|entry| entry.key).collect(),
        };
        let plan = transfer.prepare(destination_records, destination_keys)?;
        let updates = plan.source_updates(source_records)?;
        for item in plan.items() {
            match destination {
                MoveDestination::Local => {
                    upsert_local_in(&mut tx, &item.destination).await?;
                }
                MoveDestination::Cloud => state.edit(Mutation::put(item.destination.clone()))?,
            }
        }

        match destination {
            MoveDestination::Local => plan.remove_from_replica(&mut state, updates)?,
            MoveDestination::Cloud => plan.remove_from_local(&mut tx, updates).await?,
        }

        let local = read_local_records(&mut *tx).await?;
        self.write_state(&mut tx, &state).await?;
        plan.update_identity_links(&mut tx).await?;
        tx.commit().await?;
        Ok(MovedRecords {
            documents: plan.into_documents(),
            local,
            cloud: state.documents(),
            issues: state.sync_issues(),
        })
    }
}

impl Replica {
    pub(crate) async fn move_into_vault(
        &self,
        source: Option<&Replica>,
        transfer: StorageMove,
        authorization: &mut Authorization,
    ) -> Result<Vec<Document>, VaultMoveError> {
        let ready = authorization
            .sync_replica(self, true, &CancellationToken::new())
            .await;
        if !matches!(ready, Status::Synced) {
            return Err(VaultMoveError::Offline);
        }
        if let Some(source) = source {
            source.prepare_personal().await?;
        }
        let mut tx = self.store.begin_write().await?;
        let mut destination = self.load_state(&mut *tx).await?;
        let plan = transfer.prepare(
            &destination.documents(),
            destination.entries.iter().map(|entry| entry.key).collect(),
        )?;
        if let Some(source) = source {
            let mut state = source.load_state(&mut *tx).await?;
            let updates = plan.source_updates(&state.documents())?;
            plan.remove_from_replica(&mut state, updates)?;
        } else {
            plan.source_updates(&read_local_records(&mut *tx).await?)?;
        }
        // Validate every link update against its current record before publishing the copy.
        let mut check = sqlx::Acquire::begin(&mut *tx).await?;
        plan.update_identity_links(&mut check).await?;
        check.rollback().await?;
        for item in plan.items() {
            destination.edit(Mutation::put(item.destination.clone()))?;
        }
        self.write_state(&mut tx, &destination).await?;
        tx.commit().await?;

        // The destination must acknowledge the full copy before any source deletion is queued.
        let confirmed = authorization.flush_vault(self).await;
        if !confirmed || self.finish_vault_move(source, &plan).await.is_err() {
            return Err(VaultMoveError::Unconfirmed);
        }
        Ok(plan.into_documents())
    }

    async fn finish_vault_move(
        &self,
        source: Option<&Replica>,
        plan: &StorageMove,
    ) -> Result<(), Error> {
        let mut tx = self.store.begin_write().await?;
        let destination = self.load_state(&mut *tx).await?;
        let remote: HashMap<_, _> = destination
            .entries
            .iter()
            .filter(|entry| entry.draft.is_none())
            .filter_map(|entry| Some((entry.key, &entry.remote.as_ref()?.mutation)))
            .collect();
        if plan.items().any(|item| {
            let expected = Mutation::put(item.destination.clone());
            remote.get(&expected.key()) != Some(&&expected)
        }) {
            return Err(Error::Conflict);
        }
        if let Some(source) = source {
            let mut state = source.load_state(&mut *tx).await?;
            let updates = plan.source_updates(&state.documents())?;
            plan.remove_from_replica(&mut state, updates)?;
            source.write_state(&mut tx, &state).await?;
        } else {
            let updates = plan.source_updates(&read_local_records(&mut *tx).await?)?;
            plan.remove_from_local(&mut tx, updates).await?;
        }
        plan.update_identity_links(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) enum VaultMoveError {
    Offline,
    Unconfirmed,
    Prepare(Error),
}

impl From<Error> for VaultMoveError {
    fn from(error: Error) -> Self {
        Self::Prepare(error)
    }
}

impl From<sqlx::Error> for VaultMoveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Prepare(error.into())
    }
}

impl StorageMove {
    fn prepare(
        mut self,
        destination: &[Document],
        mut keys: HashSet<EntityKey>,
    ) -> Result<Self, Error> {
        let [primary, ..] = self.records.as_slice() else {
            return Err(Error::MissingRecord);
        };
        let destination_key = primary.destination.key();
        let available_profiles: HashSet<_> = self
            .items()
            .filter(|item| item.destination.key().kind == EntityKind::Profile)
            .map(|item| item.destination.key().id)
            .chain(destination.iter().filter_map(|document| match document {
                Document::Profile { id, .. } => Some(*id),
                _ => None,
            }))
            .collect();
        if self.items().any(|item| {
            let hops: &[Uuid] = match &item.destination {
                Document::Profile { jump_hosts, .. } => jump_hosts.as_deref().unwrap_or_default(),
                Document::Group { settings, .. } => {
                    settings.jump_hosts.as_deref().unwrap_or_default()
                }
                _ => &[],
            };
            hops.iter().any(|hop| !available_profiles.contains(hop))
        }) {
            return Err(Error::Conflict);
        }
        if self.records.len() > 1
            && self
                .records
                .iter()
                .any(|record| record.source.key().kind != EntityKind::Profile)
        {
            return Err(Error::Conflict);
        }
        let groups: HashSet<_> = destination
            .iter()
            .filter_map(|doc| match doc {
                Document::Group { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        for record in &mut self.records {
            if record
                .destination
                .parent_group()
                .is_some_and(|id| !groups.contains(&id))
            {
                record.destination.set_parent_group(None);
            }
        }
        if let Some(members) = &mut self.members
            && destination_key.kind == EntityKind::SnippetPackage
        {
            for member in members {
                let Document::Snippet { package_id, .. } = &mut member.destination else {
                    return Err(Error::Conflict);
                };
                *package_id = Some(destination_key.id);
            }
        } else if let Some(members) = &mut self.members {
            if destination_key.kind != EntityKind::Group {
                return Err(Error::Conflict);
            }
            let root = self
                .records
                .first()
                .ok_or(Error::MissingRecord)?
                .source
                .key()
                .id;
            let parents: HashMap<_, _> = members
                .iter()
                .filter(|member| member.source.key().kind == EntityKind::Group)
                .map(|member| {
                    (
                        member.source.key().id,
                        (member.destination.key().id, member.source.parent_group()),
                    )
                })
                .collect();
            let mut depth = HashMap::new();
            for member in members.iter_mut() {
                let mut parent = member.source.parent_group().ok_or(Error::Conflict)?;
                let mut visited = HashSet::from([member.source.key().id]);
                let destination_parent = if parent == root {
                    destination_key.id
                } else {
                    parents.get(&parent).ok_or(Error::Conflict)?.0
                };
                while parent != root {
                    if !visited.insert(parent) {
                        return Err(Error::Conflict);
                    }
                    parent = parents
                        .get(&parent)
                        .and_then(|(_, id)| *id)
                        .ok_or(Error::Conflict)?;
                }
                member
                    .destination
                    .set_parent_group(Some(destination_parent));
                depth.insert(member.destination.key(), visited.len());
            }
            members.sort_by_key(|member| depth[&member.destination.key()]);
        }
        let live_keys: HashSet<_> = destination
            .iter()
            .map(Document::key)
            .chain(self.items().map(|item| item.destination.key()))
            .collect();
        if self.items().any(|item| match &item.destination {
            Document::Profile { terminal, .. } => terminal.startup_snippet.is_some_and(|id| {
                !live_keys.contains(&EntityKey {
                    kind: EntityKind::Snippet,
                    id,
                })
            }),
            _ => false,
        }) {
            return Err(Error::Conflict);
        }
        if self
            .records
            .iter_mut()
            .chain(self.members.iter_mut().flatten())
            .any(|item| {
                Self::retain_snippet_links(&mut item.destination, |key| live_keys.contains(&key))
            })
        {
            return Err(Error::Conflict);
        }
        let mut sources = HashSet::new();
        for item in self.items() {
            let from = item.source.key();
            let to = item.destination.key();
            if from.kind != to.kind || from == to || !keys.insert(to) || !sources.insert(from) {
                return Err(Error::Conflict);
            }
            item.destination.validate()?;
        }
        Ok(self)
    }

    fn remaining_members<'a>(
        &self,
        source: &'a [Document],
    ) -> Result<HashMap<EntityKey, &'a Document>, Error> {
        let source_by_key: HashMap<_, _> = source.iter().map(|doc| (doc.key(), doc)).collect();
        if self
            .records
            .iter()
            .any(|item| source_by_key.get(&item.source.key()) != Some(&&item.source))
        {
            return Err(Error::Conflict);
        }
        let key = self
            .records
            .first()
            .ok_or(Error::MissingRecord)?
            .source
            .key();
        let mut current: HashMap<_, _> = source
            .iter()
            .filter(|document| match key.kind {
                EntityKind::Group if document.key() != key && self.members.is_some() => {
                    alumnus_sync_protocol::group_ancestors(source, document.parent_group())
                        .any(|ancestor| ancestor.key() == key)
                }
                EntityKind::Group if document.key() != key => document.parent_group() == Some(key.id),
                EntityKind::SnippetPackage => matches!(document, Document::Snippet { package_id: Some(id), .. } if *id == key.id),
                _ => false,
            })
            .map(|document| (document.key(), document))
            .collect();
        if let Some(members) = &self.members {
            if members.len() != current.len() {
                return Err(Error::Conflict);
            }
            for member in members {
                if current.remove(&member.source.key()) != Some(&member.source) {
                    return Err(Error::Conflict);
                }
            }
        }
        Ok(current)
    }

    fn source_updates(&self, source: &[Document]) -> Result<Vec<Document>, Error> {
        if self.source_host_link_changes(source) != self.source_host_links {
            return Err(Error::Conflict);
        }
        let mut updates = Vec::new();
        for document in self.remaining_members(source)?.into_values() {
            if let Document::Snippet { .. } = document {
                let mut document = document.clone();
                if let Document::Snippet { package_id, .. } = &mut document {
                    *package_id = None;
                }
                updates.push(document);
            }
        }
        let moved_snippets: HashSet<_> = self
            .items()
            .filter_map(|item| match &item.source {
                Document::Snippet { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        updates.extend(source.iter().filter_map(|document| {
            let Document::Profile { terminal, .. } = document else {
                return None;
            };
            if !terminal
                .startup_snippet
                .is_some_and(|id| moved_snippets.contains(&id))
            {
                return None;
            }
            let mut updated = document.clone();
            if let Document::Profile { terminal, .. } = &mut updated {
                terminal.startup_snippet = None;
            }
            Some(updated)
        }));
        for (old, updated) in &self.source_host_links {
            if let Some(detached) = updates
                .iter_mut()
                .find(|document| document.key() == old.key())
            {
                let mut updated = updated.clone();
                updated.set_parent_group(detached.parent_group());
                if let Document::Snippet { package_id, .. } = detached
                    && let Document::Snippet {
                        package_id: current,
                        ..
                    } = &mut updated
                {
                    *current = *package_id;
                }
                *detached = updated;
            } else {
                updates.push(updated.clone());
            }
        }
        if self.members.is_none()
            && let Some(group) = self
                .records
                .first()
                .filter(|item| item.source.key().kind == EntityKind::Group)
        {
            let group = group.source.key().id;
            for original in source {
                if let Some(updated) = updates.iter_mut().find(|doc| doc.key() == original.key()) {
                    alumnus_sync_protocol::detach_removed_group(updated, group, source);
                } else {
                    let mut updated = original.clone();
                    alumnus_sync_protocol::detach_removed_group(&mut updated, group, source);
                    if &updated != original {
                        updates.push(updated);
                    }
                }
            }
        }
        Ok(updates)
    }

    fn remove_from_replica(&self, source: &mut State, updates: Vec<Document>) -> Result<(), Error> {
        for document in updates {
            source.edit(Mutation::put(document))?;
        }
        for item in self.items().rev() {
            source.edit(Mutation::Delete {
                key: item.source.key(),
            })?;
        }
        Ok(())
    }

    async fn remove_from_local(
        &self,
        connection: &mut sqlx::SqliteConnection,
        updates: Vec<Document>,
    ) -> Result<(), Error> {
        for document in updates {
            upsert_local_in(connection, &document).await?;
        }
        for item in self.items().rev() {
            delete_local_in(connection, item.source.key()).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Account, store::Store, sync_api::SyncApi};
    use alumnus_sync_protocol::{Change, Changes};

    #[tokio::test]
    async fn source_survives_until_the_entire_group_is_confirmed_in_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("move.sqlite3")).await.unwrap();
        let source = Replica::new(
            store,
            SyncApi::new("https://sync.example.test").unwrap(),
            Account {
                issuer: "https://issuer.example.test".into(),
                subject: "owner".into(),
            },
        );
        let destination = source.team(Uuid::new_v4());
        let old_group = Uuid::new_v4();
        let new_group = Uuid::new_v4();
        let group = |id| Document::Group {
            id,
            name: "Infrastructure".into(),
            parent_id: None,
            settings: Default::default(),
        };
        let host = |id, group_id| Document::Profile {
            id,
            group_id,
            name: "Bastion".into(),
            host: "ssh.example.test".into(),
            username: "admin".into(),
            port: Some(22),
            backspace: Default::default(),
            terminal: Default::default(),
            proxy: None,
            tags: Vec::new(),
            jump_hosts: None,
            use_host_defaults: false,
            use_host_credentials: false,
            prefer_group_credentials: false,
        };
        let old_host = host(Uuid::new_v4(), Some(old_group));
        let new_host = host(Uuid::new_v4(), Some(new_group));
        source.edit(Mutation::put(group(old_group))).await.unwrap();
        source.edit(Mutation::put(old_host.clone())).await.unwrap();
        let forwarding = Document::ForwardingRule {
            id: Uuid::new_v4(),
            name: "Local forwarding".into(),
            ssh_host: Some(old_host.key().id),
            forwarding: alumnus_sync_protocol::Forwarding {
                mode: alumnus_sync_protocol::ForwardingMode::Dynamic,
                listen: "127.0.0.1:1080".parse().unwrap(),
                destination: None,
            },
        };
        source
            .edit(Mutation::put(forwarding.clone()))
            .await
            .unwrap();
        let mut plan = StorageMove::record(
            RecordMove {
                source: group(old_group),
                destination: group(new_group),
            },
            Some(vec![RecordMove {
                source: old_host.clone(),
                destination: new_host.clone(),
            }]),
        );
        assert_eq!(
            plan.detach_source_host_links(&source.documents().await.unwrap())
                .len(),
            1
        );
        let plan = plan.prepare(&[], HashSet::new()).unwrap();
        destination
            .update(|state| {
                state.apply_changes(Changes {
                    cursor: String::new(),
                    has_more: false,
                    records: vec![Change {
                        revision: 1,
                        mutation: Mutation::put(group(new_group)),
                    }],
                });
                state.edit(Mutation::put(new_host.clone()))
            })
            .await
            .unwrap();

        assert!(matches!(
            destination.finish_vault_move(Some(&source), &plan).await,
            Err(Error::Conflict)
        ));
        let unchanged = source.documents().await.unwrap();
        assert_eq!(unchanged.len(), 3);
        for record in [group(old_group), old_host, forwarding.clone()] {
            assert!(unchanged.contains(&record));
        }
        destination
            .update(|state| {
                let entry = state
                    .entries
                    .iter_mut()
                    .find(|entry| entry.key == new_host.key())
                    .unwrap();
                entry.draft = None;
                state.apply_changes(Changes {
                    cursor: String::new(),
                    has_more: false,
                    records: vec![Change {
                        revision: 2,
                        mutation: Mutation::put(new_host.clone()),
                    }],
                });
                Ok(())
            })
            .await
            .unwrap();

        destination
            .finish_vault_move(Some(&source), &plan)
            .await
            .unwrap();
        let mut unlinked = forwarding;
        if let Document::ForwardingRule { ssh_host, .. } = &mut unlinked {
            *ssh_host = None;
        }
        assert_eq!(source.documents().await.unwrap(), vec![unlinked]);
        assert_eq!(
            destination.documents().await.unwrap(),
            vec![group(new_group), new_host]
        );
    }
}
