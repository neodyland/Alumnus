use std::collections::{HashMap, HashSet};

use alumnus_sync_protocol::{
    Change, Changes, Document, EntityKey, EntityKind, Mutation, Operation, Snapshot,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Error, Resolution, SyncIssue, SyncIssueKind};

#[derive(Default, Deserialize, Serialize)]
pub(super) struct State {
    pub(super) checkpoint: Option<Checkpoint>,
    pub(super) entries: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Checkpoint {
    pub(super) cursor: String,
    pub(super) generation: Uuid,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Entry {
    pub(super) key: EntityKey,
    pub(super) remote: Option<Change>,
    pub(super) draft: Option<Draft>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Draft {
    pub(super) desired: Mutation,
    pub(super) base_revision: Option<i64>,
    pub(super) in_flight: Option<Operation>,
    pub(super) blocked: Option<SyncIssueKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) rejection_reason: Option<String>,
}

impl State {
    pub(super) fn sync_issues(&self) -> Vec<SyncIssue> {
        self.entries
            .iter()
            .filter_map(|entry| {
                let draft = entry.draft.as_ref()?;
                let kind = draft.blocked?;
                Some(SyncIssue {
                    local: draft.desired.clone(),
                    remote: entry.remote.clone(),
                    kind,
                    reason: draft
                        .rejection_reason
                        .clone()
                        .filter(|_| kind == SyncIssueKind::Rejected),
                })
            })
            .collect()
    }

    pub(super) fn documents(&self) -> Vec<Document> {
        self.collect_documents(Entry::effective)
    }

    pub(super) fn remote_documents(&self) -> Vec<Document> {
        self.collect_documents(|entry| entry.remote.as_ref().map(|change| &change.mutation))
    }

    fn collect_documents(&self, mutation: impl Fn(&Entry) -> Option<&Mutation>) -> Vec<Document> {
        let mut documents: Vec<_> = self
            .entries
            .iter()
            .filter_map(|entry| match mutation(entry) {
                Some(Mutation::Put { document }) => Some(document.as_ref().clone()),
                _ => None,
            })
            .collect();
        alumnus_sync_protocol::normalize_group_parents(&mut documents);
        documents
    }

    pub(super) fn edit(&mut self, mutation: Mutation) -> Result<(), Error> {
        if let Mutation::Put { document } = &mutation {
            document.validate()?;
            if let Some(id) = document.parent_group()
                && !self.entries.iter().any(|entry| {
                    entry.key == group_key(id)
                        && matches!(entry.effective(), Some(Mutation::Put { .. }))
                })
            {
                return Err(Error::MissingGroup);
            }
            if document.key().kind == EntityKind::Group
                && alumnus_sync_protocol::group_ancestors(
                    &self.documents(),
                    document.parent_group(),
                )
                .any(|ancestor| ancestor.key() == document.key())
            {
                return Err(alumnus_sync_protocol::InvalidField::ParentGroup.into());
            }
        }
        let key = mutation.key();
        if key.kind == EntityKind::Group && matches!(mutation, Mutation::Delete { .. }) {
            let before = self.documents();
            for original in &before {
                let mut member = original.clone();
                alumnus_sync_protocol::detach_removed_group(&mut member, key.id, &before);
                if &member == original {
                    continue;
                }
                let mut normalized = original.clone();
                normalized.set_parent_group(member.parent_group());
                // Parent links already normalize against tombstones. Preserve that
                // behavior so a plain detach does not conflict with offline edits.
                if member != normalized || original.prefers_group_credentials() {
                    self.edit(Mutation::put(member))?;
                }
            }
        }
        let index = self.entries.iter().position(|entry| entry.key == key);
        if let Some(index) = index {
            let entry = &mut self.entries[index];
            if let Some(draft) = &mut entry.draft {
                if draft.blocked == Some(SyncIssueKind::Conflict) {
                    return Err(Error::Conflict);
                }
                if draft.in_flight.is_none()
                    && draft.base_revision.is_none()
                    && matches!(mutation, Mutation::Delete { .. })
                {
                    self.entries.remove(index);
                    if key.kind == EntityKind::Group {
                        for entry in &mut self.entries {
                            if let Some(draft) = &mut entry.draft {
                                remove_group(&mut draft.desired, key.id);
                            }
                        }
                    }
                    return Ok(());
                }
                if draft.desired != mutation {
                    draft.blocked = None;
                    draft.rejection_reason = None;
                    draft.desired = mutation;
                }
            } else if matches!(
                entry.remote.as_ref().map(|change| &change.mutation),
                Some(Mutation::Put { .. })
            ) {
                entry.draft = Some(Draft::new(
                    mutation,
                    entry.remote.as_ref().map(|change| change.revision),
                ));
            } else {
                return Err(Error::MissingRecord);
            }
        } else if matches!(mutation, Mutation::Put { .. }) {
            self.entries.push(Entry {
                key,
                remote: None,
                draft: Some(Draft::new(mutation, None)),
            });
        } else {
            return Err(Error::MissingRecord);
        }
        Ok(())
    }

    pub(super) fn resolve(&mut self, key: EntityKey, resolution: Resolution) -> Result<(), Error> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.key == key)
            .ok_or(Error::MissingRecord)?;
        let mut draft = entry.draft.take().ok_or(Error::MissingRecord)?;
        let Some(kind) = draft.blocked else {
            entry.draft = Some(draft);
            return Err(Error::MissingRecord);
        };
        if matches!(resolution, Resolution::Retry) {
            if kind != SyncIssueKind::Rejected {
                entry.draft = Some(draft);
                return Err(Error::Conflict);
            }
            // Retrying a rejected request preserves the revision the edit was based on.
            draft.blocked = None;
            draft.rejection_reason = None;
            entry.draft = Some(draft);
            return Ok(());
        }
        if matches!(resolution, Resolution::KeepLocal) {
            if kind != SyncIssueKind::Conflict {
                entry.draft = Some(draft);
                return Err(Error::Conflict);
            }
            match (&entry.remote, draft.desired) {
                (
                    Some(Change {
                        revision,
                        mutation: Mutation::Put { .. },
                    }),
                    desired,
                ) => {
                    entry.draft = Some(Draft::new(desired, Some(*revision)));
                }
                (_, Mutation::Put { mut document }) => {
                    let id = Uuid::new_v4();
                    match document.as_mut() {
                        Document::Profile { id: old, .. }
                        | Document::Group { id: old, .. }
                        | Document::Snippet { id: old, .. }
                        | Document::SnippetPackage { id: old, .. }
                        | Document::ForwardingRule { id: old, .. } => *old = id,
                        Document::Credential { .. } | Document::Encrypted { .. } => {
                            return Err(Error::Conflict);
                        }
                    }
                    self.entries.push(Entry {
                        key: document.key(),
                        remote: None,
                        draft: Some(Draft::new(Mutation::Put { document }, None)),
                    });
                    if key.kind == EntityKind::Group {
                        for entry in &mut self.entries {
                            if let Some(draft) = &mut entry.draft {
                                replace_group(&mut draft.desired, key.id, Some(id));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.entries
            .retain(|entry| entry.remote.is_some() || entry.draft.is_some());
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn next_operation(&mut self) -> Option<Operation> {
        self.next_operation_allowing_creates(true)
    }

    pub(super) fn next_operation_allowing_creates(
        &mut self,
        allow_creates: bool,
    ) -> Option<Operation> {
        let cursor = &self.checkpoint.as_ref()?.cursor;
        if let Some(operation) = self
            .entries
            .iter()
            .filter_map(|entry| entry.draft.as_ref()?.in_flight.as_ref())
            .find(|operation| allow_creates || operation.base_revision.is_some())
        {
            return Some(operation.clone());
        }
        let groups: HashMap<_, _> = self
            .entries
            .iter()
            .filter(|entry| entry.key.kind == EntityKind::Group)
            .map(|entry| (entry.key.id, group_readiness(entry)))
            .collect();
        for entry in &mut self.entries {
            let Some(draft) = &mut entry.draft else {
                continue;
            };
            if draft.blocked.is_some()
                || draft.in_flight.is_some()
                || (!allow_creates && draft.base_revision.is_none())
            {
                continue;
            }
            let mut mutation = draft.desired.clone();
            if let Some(group) = group_reference(&mutation) {
                match groups.get(&group) {
                    Some(GroupReadiness::Live) => {}
                    Some(GroupReadiness::Pending) => continue,
                    _ => remove_group(&mut mutation, group),
                }
            }
            // Compare acknowledgements with the intent actually submitted.
            draft.desired = mutation.clone();
            let operation = Operation {
                id: Uuid::new_v4(),
                cursor: cursor.clone(),
                base_revision: draft.base_revision,
                mutation,
            };
            draft.in_flight = Some(operation.clone());
            return Some(operation);
        }
        None
    }

    pub(super) fn acknowledge(&mut self, operation: &Operation, accepted: Change) {
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.key == operation.mutation.key())
        else {
            return;
        };
        if entry
            .draft
            .as_ref()
            .and_then(|draft| draft.in_flight.as_ref())
            .is_none_or(|flight| flight.id != operation.id)
        {
            return;
        }
        let revision = accepted.revision;
        entry.update_remote(accepted);
        if let Some(mut draft) = entry.draft.take()
            && draft.desired != operation.mutation
        {
            draft.in_flight = None;
            draft.base_revision = Some(revision);
            entry.draft = Some(draft);
        }
    }

    pub(super) fn reject(
        &mut self,
        operation: &Operation,
        kind: SyncIssueKind,
        remote: Option<Change>,
        reason: Option<String>,
    ) {
        let key = operation.mutation.key();
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.key == key) else {
            return;
        };
        let Some(draft) = &mut entry.draft else {
            return;
        };
        if draft
            .in_flight
            .as_ref()
            .is_none_or(|flight| flight.id != operation.id)
        {
            return;
        }
        draft.in_flight = None;
        draft.blocked = (kind == SyncIssueKind::Conflict || draft.desired == operation.mutation)
            .then_some(kind);
        draft.rejection_reason = reason.filter(|_| draft.blocked == Some(SyncIssueKind::Rejected));
        let discard = draft.blocked.is_none() && equivalent(&draft.desired, entry.remote.as_ref());
        if let Some(remote) = remote {
            entry.update_remote(remote);
        }
        if discard {
            entry.draft = None;
            self.entries
                .retain(|entry| entry.remote.is_some() || entry.draft.is_some());
        }
    }

    pub(super) fn apply_changes(&mut self, changes: Changes) {
        if let Some(checkpoint) = &mut self.checkpoint {
            checkpoint.cursor = changes.cursor;
        }
        let mut positions: HashMap<_, _> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.key, index))
            .collect();
        for change in changes.records {
            let key = change.mutation.key();
            if let Some(index) = positions.get(&key) {
                self.entries[*index].update_remote(change);
            } else {
                positions.insert(key, self.entries.len());
                self.entries.push(Entry {
                    key,
                    remote: Some(change),
                    draft: None,
                });
            }
        }
    }

    pub(super) fn replace_snapshot(&mut self, snapshot: Snapshot) {
        let same_generation = self
            .checkpoint
            .as_ref()
            .is_some_and(|point| point.generation == snapshot.generation);
        let mut remote: HashMap<_, _> = snapshot
            .records
            .into_iter()
            .map(|change| (change.mutation.key(), change))
            .collect();
        let live_groups: HashSet<_> = remote
            .keys()
            .filter(|key| key.kind == EntityKind::Group)
            .map(|key| key.id)
            .collect();
        let pending_groups: HashSet<_> = self
            .entries
            .iter()
            .filter_map(|entry| {
                let draft = entry.draft.as_ref()?;
                (entry.key.kind == EntityKind::Group
                    && matches!(draft.desired, Mutation::Put { .. }))
                .then_some(entry.key.id)
            })
            .collect();
        for entry in &mut self.entries {
            entry.remote = remote.remove(&entry.key);
            let Some(mut draft) = entry.draft.take() else {
                continue;
            };
            if let Some(group) = group_reference(&draft.desired)
                && !live_groups.contains(&group)
                && !pending_groups.contains(&group)
            {
                remove_group(&mut draft.desired, group);
            }
            if equivalent(&draft.desired, entry.remote.as_ref()) {
                continue;
            }
            let current = entry.remote.as_ref().map(|change| change.revision);
            let flight = draft.in_flight.take();
            let acknowledged_flight = flight.as_ref().is_some_and(|flight| {
                let mut mutation = flight.mutation.clone();
                if let Some(group) = group_reference(&mutation)
                    && !live_groups.contains(&group)
                {
                    remove_group(&mut mutation, group);
                }
                equivalent(&mutation, entry.remote.as_ref())
                    && (same_generation || current.is_none())
            });
            if acknowledged_flight {
                draft.base_revision = current;
            } else if let Some(mut flight) = flight {
                if same_generation {
                    // The journal can replay the operation, and tombstones still guard old IDs.
                    flight.cursor.clone_from(&snapshot.cursor);
                    draft.in_flight = Some(flight);
                } else {
                    draft.blocked = Some(SyncIssueKind::Conflict);
                }
            } else if (!same_generation || draft.base_revision != current)
                && (draft.base_revision.is_some() || current.is_some())
            {
                // Fresh local creates have no server-side edit base to lose.
                draft.blocked = Some(SyncIssueKind::Conflict);
            }
            entry.draft = Some(draft);
        }
        self.entries
            .retain(|entry| entry.remote.is_some() || entry.draft.is_some());
        self.entries
            .extend(remote.into_iter().map(|(key, remote)| Entry {
                key,
                remote: Some(remote),
                draft: None,
            }));
        self.checkpoint = Some(Checkpoint {
            cursor: snapshot.cursor,
            generation: snapshot.generation,
        });
    }
}

impl Entry {
    pub(super) fn update_remote(&mut self, change: Change) {
        if self
            .remote
            .as_ref()
            .is_none_or(|current| change.revision > current.revision)
        {
            self.remote = Some(change);
        }
    }

    pub(super) fn effective(&self) -> Option<&Mutation> {
        self.draft
            .as_ref()
            .map(|draft| &draft.desired)
            .or_else(|| self.remote.as_ref().map(|change| &change.mutation))
    }
}

impl Draft {
    pub(super) fn new(desired: Mutation, base_revision: Option<i64>) -> Self {
        Self {
            desired,
            base_revision,
            in_flight: None,
            blocked: None,
            rejection_reason: None,
        }
    }
}

enum GroupReadiness {
    Live,
    Gone,
    Pending,
}

fn group_readiness(entry: &Entry) -> GroupReadiness {
    match entry.remote.as_ref().map(|change| &change.mutation) {
        Some(Mutation::Put { .. }) => GroupReadiness::Live,
        _ if matches!(entry.effective(), Some(Mutation::Put { .. })) => GroupReadiness::Pending,
        _ => GroupReadiness::Gone,
    }
}

pub(super) fn group_key(id: Uuid) -> EntityKey {
    EntityKey {
        kind: EntityKind::Group,
        id,
    }
}

pub(super) fn group_reference(mutation: &Mutation) -> Option<Uuid> {
    match mutation {
        Mutation::Put { document } => document.parent_group(),
        _ => None,
    }
}

pub(super) fn remove_group(mutation: &mut Mutation, group: Uuid) {
    replace_group(mutation, group, None);
}

fn replace_group(mutation: &mut Mutation, group: Uuid, replacement: Option<Uuid>) {
    if let Mutation::Put { document } = mutation
        && document.parent_group() == Some(group)
    {
        document.set_parent_group(replacement);
    }
}

pub(super) fn equivalent(mutation: &Mutation, remote: Option<&Change>) -> bool {
    match (mutation, remote) {
        (Mutation::Delete { .. }, None) => true,
        (_, Some(remote)) => remote.mutation == *mutation,
        _ => false,
    }
}
