use std::{collections::HashSet, sync::Arc};

use alumnus_sync_protocol::{
    Change, Document, EntityKey, EntityKind, ErrorCode, MAX_VAULT_RECORDS, Mutation, Operation,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{
    credentials::profile_target_in,
    ssh::Target,
    store::Store,
    sync_api::{self, SyncApi},
};

use super::{
    Account, personal,
    state::{Checkpoint, Draft, Entry, State, equivalent},
};

const MAX_PULL_PAGES: usize = 512;
const MAX_CURSOR_BYTES: usize = 512;

fn valid_cursor(cursor: &str) -> bool {
    !cursor.is_empty()
        && cursor.len() <= MAX_CURSOR_BYTES
        && cursor.is_ascii()
        && !cursor.bytes().any(|byte| byte.is_ascii_control())
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Unlock the Personal Vault to sync or read its encrypted records")]
    Locked,
    #[error("The encrypted host or group could not be authenticated")]
    Encryption,
    #[error(transparent)]
    Store(#[from] sqlx::Error),
    #[error(transparent)]
    InvalidDocument(#[from] alumnus_sync_protocol::InvalidField),
    #[error("The sync server returned inconsistent records or a cursor that did not advance")]
    InvalidResponse,
    #[error(transparent)]
    Server(#[from] sync_api::Error),
    #[error("The selected group does not exist")]
    MissingGroup,
    #[error("The selected snippet package does not exist")]
    MissingPackage,
    #[error("The record is no longer available")]
    MissingRecord,
    #[error("Resolve the outstanding conflict first")]
    Conflict,
    #[error("There is not enough space in this vault for the import")]
    ImportExceedsVaultLimit,
}

#[derive(Clone)]
pub struct Replica {
    pub(super) store: Store,
    pub(super) api: SyncApi,
    pub(super) account: Account,
    pub(super) sync_gate: Arc<Mutex<()>>,
    pub(super) personal: Option<personal::PersonalVault>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncIssue {
    pub local: Mutation,
    pub remote: Option<Change>,
    pub kind: SyncIssueKind,
    pub reason: Option<String>,
}

#[derive(Clone, Copy)]
pub enum Resolution {
    KeepLocal,
    UseCloud,
    Retry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum SyncIssueKind {
    Conflict,
    Rejected,
}

impl Replica {
    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    pub(crate) fn api(&self) -> &SyncApi {
        &self.api
    }

    pub fn team(&self, id: Uuid) -> Self {
        Self::new(
            self.store.clone(),
            self.api.in_team(id),
            self.account.clone(),
        )
    }

    pub fn credentials(&self) -> Self {
        Self::new(
            self.store.clone(),
            self.api.credentials(),
            self.account.clone(),
        )
    }

    pub async fn refresh_read_only(&self, token: &str) -> Result<(), Error> {
        let _lock = self.sync_gate.lock().await;
        self.prepare_personal().await?;
        self.pull(token).await
    }

    pub fn new(store: Store, api: SyncApi, account: Account) -> Self {
        Self {
            store,
            api,
            account,
            sync_gate: Arc::new(Mutex::new(())),
            personal: None,
        }
    }

    pub async fn documents(&self) -> Result<Vec<Document>, Error> {
        Ok(self.state().await?.documents())
    }

    pub async fn sync_issues(&self) -> Result<Vec<SyncIssue>, Error> {
        Ok(self.state().await?.sync_issues())
    }

    pub async fn has_pending_changes(&self) -> Result<bool, Error> {
        Ok(self.state().await?.entries.iter().any(|entry| {
            entry
                .draft
                .as_ref()
                .is_some_and(|draft| draft.blocked.is_none())
        }))
    }

    pub async fn view(&self) -> Result<(Vec<Document>, Vec<SyncIssue>), Error> {
        let state = self.state().await?;
        Ok((state.documents(), state.sync_issues()))
    }

    pub(crate) async fn has_synced_endpoint(
        &self,
        host: EntityKey,
        target: &Target,
        protocol: alumnus_sync_protocol::CredentialProtocol,
    ) -> Result<bool, Error> {
        let state = self.state().await?;
        let unresolved = state.entries.iter().any(|entry| {
            entry.key == host
                && entry
                    .draft
                    .as_ref()
                    .is_some_and(|draft| draft.blocked.is_some())
        });
        let matches_endpoint = |documents: &[Document]| {
            documents
                .iter()
                .find(|document| document.key() == host)
                .is_some_and(|document| match protocol {
                    alumnus_sync_protocol::CredentialProtocol::Ssh => {
                        document.ssh_enabled()
                            && profile_target_in(document, documents).is_some_and(|(_, saved)| {
                                saved.host == target.host && saved.port == target.port
                            })
                    }
                    alumnus_sync_protocol::CredentialProtocol::Telnet => {
                        document.telnet_endpoint() == Some((target.host.as_str(), target.port))
                    }
                })
        };
        Ok(!unresolved
            && matches_endpoint(&state.remote_documents())
            && matches_endpoint(&state.documents()))
    }

    pub async fn edit(&self, mutation: Mutation) -> Result<(), Error> {
        self.update(move |state| state.edit(mutation)).await
    }

    /// Adds and updates the records of an import in one draft, failing with [`Error::Conflict`]
    /// if an added key exists or an updated record or reused group changed.
    pub async fn import_hosts(
        &self,
        changes: crate::host_import::Changes,
    ) -> Result<(Vec<Document>, Vec<SyncIssue>), Error> {
        self.update(move |state| {
            if state
                .entries
                .iter()
                .filter(|entry| matches!(entry.effective(), Some(Mutation::Put { .. })))
                .count()
                + changes.added.len()
                > MAX_VAULT_RECORDS
            {
                return Err(Error::ImportExceedsVaultLimit);
            }
            let documents = state.documents();
            if changes.added.iter().any(|document| {
                state
                    .entries
                    .iter()
                    .any(|entry| entry.key == document.key())
            }) || !changes.matches_existing(&documents)
            {
                return Err(Error::Conflict);
            }
            crate::host_import::validate_import(&changes, &documents)?;
            for document in changes
                .added
                .into_iter()
                .chain(changes.updated.into_iter().map(|update| update.document))
            {
                state.edit(Mutation::put(document))?;
            }
            Ok((state.documents(), state.sync_issues()))
        })
        .await
    }

    pub(crate) async fn edit_credential(
        &self,
        previous: Option<Document>,
        mutation: Mutation,
    ) -> Result<(), Error> {
        self.update(move |state| {
            let key = mutation.key();
            if state
                .documents()
                .into_iter()
                .find(|document| document.key() == key)
                != previous
            {
                return Err(Error::Conflict);
            }
            state.edit(mutation)
        })
        .await
    }

    pub(crate) async fn edit_credential_in(
        &self,
        tx: &mut sqlx::SqliteConnection,
        expected: &Document,
        updated: &Document,
    ) -> Result<(), Error> {
        let mut state = self.load_state(&mut *tx).await?;
        let key = expected.key();
        if state
            .documents()
            .iter()
            .find(|document| document.key() == key)
            != Some(expected)
        {
            return Err(Error::Conflict);
        }
        state.edit(Mutation::put(updated.clone()))?;
        self.write_state(tx, &state).await
    }

    pub(crate) async fn remote_document(&self, key: EntityKey) -> Result<Option<Document>, Error> {
        Ok(self.state().await?.entries.into_iter().find_map(|entry| {
            if entry.key == key
                && let Some(Change {
                    mutation: Mutation::Put { document },
                    ..
                }) = entry.remote
            {
                return Some(*document);
            }
            None
        }))
    }

    pub async fn edit_from(
        &self,
        mutation: Mutation,
        displayed: Option<Document>,
    ) -> Result<(), Error> {
        self.update(move |state| {
            let key = mutation.key();
            if let Some(displayed) = displayed
                && state
                    .entries
                    .iter()
                    .find(|entry| entry.key == key)
                    .is_none_or(|entry| entry.draft.is_none())
                && state
                    .documents()
                    .iter()
                    .find(|document| document.key() == key)
                    != Some(&displayed)
            {
                if let Mutation::Put { document } = &mutation {
                    document.validate()?;
                }
                let entry = state.entries.iter_mut().find(|entry| entry.key == key);
                let remote = entry.as_ref().and_then(|entry| entry.remote.as_ref());
                if equivalent(&mutation, remote) {
                    return Ok(());
                }
                let mut draft = Draft::new(mutation, remote.map(|change| change.revision));
                draft.blocked = Some(SyncIssueKind::Conflict);
                match entry {
                    Some(entry) => entry.draft = Some(draft),
                    None => state.entries.push(Entry {
                        key,
                        remote: None,
                        draft: Some(draft),
                    }),
                }
                return Ok(());
            }
            state.edit(mutation)
        })
        .await
    }

    pub async fn edit_membership_from(
        &self,
        document: Document,
        expected: Document,
    ) -> Result<(), Error> {
        self.edit_membership_with_links(document, expected, &[])
            .await
    }

    pub async fn edit_membership_with_links(
        &self,
        document: Document,
        expected: Document,
        links: &[crate::private_vault::IdentityLinkEdit],
    ) -> Result<(), Error> {
        self.update_with_links(links, move |state| {
            let documents = state.documents();
            let key = document.key();
            if documents.iter().find(|record| record.key() == key) != Some(&expected) {
                return Err(Error::Conflict);
            }
            if let Document::Snippet { package_id: Some(id), .. } = &document
                && !documents.iter().any(|record| {
                    matches!(record, Document::SnippetPackage { id: package, .. } if package == id)
                })
            {
                return Err(Error::MissingPackage);
            }
            state.edit(Mutation::put(document))
        })
        .await
    }

    pub async fn delete_hosts(&self, expected: &[Document]) -> Result<(), Error> {
        self.update(|state| {
            if !crate::store::matching_hosts(&state.documents(), expected) {
                return Err(Error::Conflict);
            }
            for host in expected {
                state.edit(Mutation::Delete { key: host.key() })?;
            }
            Ok(())
        })
        .await
    }

    pub async fn resolve(&self, key: EntityKey, resolution: Resolution) -> Result<(), Error> {
        self.update(move |state| state.resolve(key, resolution))
            .await
    }

    pub async fn synchronize(&self, token: &str) -> Result<(), Error> {
        self.synchronize_up_to(token, 100).await
    }

    pub(crate) async fn synchronize_up_to(&self, token: &str, limit: usize) -> Result<(), Error> {
        let _lock = self.sync_gate.lock().await;
        self.prepare_personal().await?;
        self.pull(token).await?;
        let mut creation_limit = None;
        // Limit writes per pass so an offline backlog can yield to other work.
        for _ in 0..limit {
            let Some(operation) = self
                .update(|state| Ok(state.next_operation_allowing_creates(creation_limit.is_none())))
                .await?
            else {
                break;
            };
            let sent = self.outgoing_operation(&operation).await?;
            match self.api.apply(token, &sent).await {
                Ok(change) => {
                    let change = self.operation_change(&operation, change).await?;
                    self.update(move |state| {
                        state.acknowledge(&operation, change);
                        Ok(())
                    })
                    .await?
                }
                Err(error)
                    if matches!(
                        error.code(),
                        Some(ErrorCode::Conflict | ErrorCode::InvalidRequest)
                    ) =>
                {
                    let kind = if error.code() == Some(ErrorCode::Conflict) {
                        SyncIssueKind::Conflict
                    } else {
                        SyncIssueKind::Rejected
                    };
                    let remote = match error.current().cloned() {
                        Some(change) => Some(self.operation_change(&operation, change).await?),
                        None => None,
                    };
                    let rejection_reason = error.message().map(|message| {
                        message
                            .chars()
                            .filter(|ch| !ch.is_control())
                            .take(240)
                            .collect()
                    });
                    self.update(move |state| {
                        state.reject(&operation, kind, remote, rejection_reason);
                        Ok(())
                    })
                    .await?;
                }
                Err(error) if error.code() == Some(ErrorCode::CursorExpired) => {
                    self.refresh(token).await?;
                }
                Err(error)
                    if error.code() == Some(ErrorCode::CreationLimit)
                        && operation.base_revision.is_none() =>
                {
                    // Keep the original operation for replay and send other edits independently.
                    creation_limit = Some(error);
                }
                Err(error) => return Err(error.into()),
            }
        }
        self.pull(token).await?;
        creation_limit.map_or(Ok(()), |error| Err(error.into()))
    }

    async fn pull(&self, token: &str) -> Result<(), Error> {
        let mut visited = HashSet::new();
        let mut revision = 0;
        for _ in 0..MAX_PULL_PAGES {
            let Some(Checkpoint { cursor, .. }) = self.state().await?.checkpoint else {
                return self.refresh(token).await;
            };
            match self.api.changes(token, &cursor).await {
                Ok(mut changes) => {
                    let advanced = changes.cursor != cursor && !visited.contains(&changes.cursor);
                    if !valid_cursor(&changes.cursor)
                        || (changes.has_more && changes.records.is_empty())
                        || ((!changes.records.is_empty() || changes.has_more) && !advanced)
                    {
                        return Err(Error::InvalidResponse);
                    }
                    self.decode_and_validate(&mut changes.records, &mut revision)
                        .await?;
                    visited.insert(cursor.clone());
                    let more = changes.has_more;
                    self.update(move |state| {
                        if state
                            .checkpoint
                            .as_ref()
                            .is_some_and(|current| current.cursor == cursor)
                        {
                            state.apply_changes(changes);
                        }
                        Ok(())
                    })
                    .await?;
                    if !more {
                        return Ok(());
                    }
                }
                Err(error) if error.code() == Some(ErrorCode::CursorExpired) => {
                    return self.refresh(token).await;
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::InvalidResponse)
    }

    async fn refresh(&self, token: &str) -> Result<(), Error> {
        let mut snapshot = self.api.snapshot(token).await?;
        let mut keys = HashSet::new();
        if !valid_cursor(&snapshot.cursor)
            || snapshot.records.iter().any(|change| {
                !matches!(change.mutation, Mutation::Put { .. })
                    || !keys.insert(change.mutation.key())
            })
        {
            return Err(Error::InvalidResponse);
        }
        self.decode_and_validate(&mut snapshot.records, &mut 0)
            .await?;
        self.update(move |state| {
            state.replace_snapshot(snapshot);
            Ok(())
        })
        .await
    }

    async fn operation_change(
        &self,
        operation: &Operation,
        mut change: Change,
    ) -> Result<Change, Error> {
        if change.mutation.key() != operation.mutation.key() {
            return Err(Error::InvalidResponse);
        }
        self.decode_and_validate(std::slice::from_mut(&mut change), &mut 0)
            .await?;
        Ok(change)
    }

    pub(super) async fn decode_and_validate(
        &self,
        changes: &mut [Change],
        revision: &mut i64,
    ) -> Result<(), Error> {
        if let Some(personal) = &self.personal {
            personal.decode_changes(changes).await?;
        }
        for change in changes {
            if change.revision <= *revision
                || ((change.mutation.key().kind == EntityKind::Credential)
                    != self.api.is_credentials())
            {
                return Err(Error::InvalidResponse);
            }
            if let Mutation::Put { document } = &change.mutation {
                if matches!(document.as_ref(), Document::Encrypted { .. }) {
                    return Err(Error::InvalidResponse);
                }
                document.validate()?;
            }
            *revision = change.revision;
        }
        Ok(())
    }

    pub(super) async fn state(&self) -> Result<State, Error> {
        self.load_state(&self.store.pool).await
    }

    pub(super) async fn load_state<'a>(
        &self,
        executor: impl sqlx::Executor<'a, Database = sqlx::Sqlite>,
    ) -> Result<State, Error> {
        let state: Option<String> = sqlx::query_scalar(
            "SELECT state FROM replicas WHERE server = ? AND issuer = ? AND subject = ?",
        )
        .bind(self.api.namespace().as_str())
        .bind(&self.account.issuer)
        .bind(&self.account.subject)
        .fetch_optional(executor)
        .await?;
        let Some(state) = state else {
            return Ok(State::default());
        };
        if let Some(personal) = &self.personal {
            personal.open_state(&state).await
        } else {
            serde_json::from_str(&state)
                .map_err(|error| sqlx::Error::Decode(Box::new(error)).into())
        }
    }

    pub(super) async fn update<T>(
        &self,
        edit: impl FnOnce(&mut State) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.update_with_links(&[], edit).await
    }

    async fn update_with_links<T>(
        &self,
        links: &[crate::private_vault::IdentityLinkEdit],
        edit: impl FnOnce(&mut State) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.prepare_personal().await?;
        let mut tx = self.store.begin_write().await?;
        let mut state = self.load_state(&mut *tx).await?;
        let result = edit(&mut state)?;
        self.write_state(&mut tx, &state).await?;
        for link in links {
            link.apply(&mut tx).await.map_err(|_| Error::Conflict)?;
        }
        tx.commit().await?;
        Ok(result)
    }

    pub(super) async fn write_state(
        &self,
        connection: &mut sqlx::SqliteConnection,
        state: &State,
    ) -> Result<(), Error> {
        let stored = if let Some(personal) = &self.personal {
            personal.seal_state(state).await?
        } else {
            serde_json::to_string(state).map_err(|error| sqlx::Error::Encode(Box::new(error)))?
        };
        sqlx::query(
            "INSERT INTO replicas (server, issuer, subject, state) VALUES (?, ?, ?, ?)
             ON CONFLICT (server, issuer, subject) DO UPDATE SET state = excluded.state
             WHERE state <> excluded.state",
        )
        .bind(self.api.namespace().as_str())
        .bind(&self.account.issuer)
        .bind(&self.account.subject)
        .bind(stored)
        .execute(connection)
        .await?;
        Ok(())
    }
}
