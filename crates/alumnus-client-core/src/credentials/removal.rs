use std::collections::{HashMap, HashSet};

use alumnus_sync_protocol::{Document, EntityKey, Mutation};

use crate::{
    replica::{self, Replica, SyncIssue},
    store::{Store, StoreError},
};

use super::{
    ProfilePreferences, cleanup::PasswordLoginCleanup, movement::forget_profile_and_preferences,
    profile_id, profile_target_in,
};

#[derive(Clone)]
pub enum RecordRemoval {
    Single(Box<Document>),
    Selection(Vec<Document>),
}

pub struct RemovalOutcome {
    pub documents: Vec<Document>,
    pub issues: Vec<SyncIssue>,
    pub removed: HashSet<EntityKey>,
    pub credentials_cleaned: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum RemovalError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Replica(#[from] replica::Error),
}

impl RemovalError {
    pub fn is_conflict(&self) -> bool {
        matches!(
            self,
            Self::Store(StoreError::HostsChanged) | Self::Replica(replica::Error::Conflict)
        )
    }
}

impl RecordRemoval {
    pub fn records(&self) -> &[Document] {
        match self {
            Self::Single(record) => std::slice::from_ref(record.as_ref()),
            Self::Selection(records) => records,
        }
    }

    pub async fn execute(
        &self,
        store: &Store,
        replica: Option<&Replica>,
        scope: Option<&str>,
        linked_logins: HashMap<String, String>,
    ) -> Result<RemovalOutcome, RemovalError> {
        let requested = self.records();
        let before = if scope.is_some()
            && requested
                .iter()
                .any(|record| matches!(record, Document::Profile { .. }))
        {
            match replica {
                Some(replica) => replica.documents().await?,
                None => store.local_documents().await?,
            }
        } else {
            Vec::new()
        };
        let (documents, issues) = match (replica, self) {
            (Some(replica), removal) => {
                match removal {
                    Self::Single(record) => {
                        replica
                            .edit_from(
                                Mutation::Delete { key: record.key() },
                                Some(record.as_ref().clone()),
                            )
                            .await?
                    }
                    Self::Selection(records) => replica.delete_hosts(records).await?,
                }
                replica.view().await?
            }
            (None, removal) => {
                match removal {
                    Self::Single(record) => store.delete_local_from(record).await?,
                    Self::Selection(records) => store.delete_local_hosts(records).await?,
                }
                (store.local_documents().await?, Vec::new())
            }
        };
        let retained: HashSet<_> = documents
            .iter()
            .map(Document::key)
            .chain(issues.iter().map(|issue| issue.local.key()))
            .collect();
        let mut credentials_cleaned = true;
        let mut removed = HashSet::new();
        for record in requested {
            let key = record.key();
            if retained.contains(&key) {
                continue;
            }
            removed.insert(key);
            if let Some(scope) = scope
                && let Some((id, target)) = profile_target_in(record, &before)
            {
                let association = profile_id(scope, id, &target);
                let preferences = ProfilePreferences::new(scope, record, &target);
                let login = if replica.is_some_and(|replica| replica.api().is_team()) {
                    PasswordLoginCleanup::Stored {
                        scope: scope.to_owned(),
                        host: id,
                        linked_username: linked_logins.get(&association).cloned(),
                    }
                } else {
                    PasswordLoginCleanup::ProfileOnly
                };
                credentials_cleaned &=
                    forget_profile_and_preferences(store, association, target, preferences, login)
                        .await;
            } else if let Some(scope) = scope
                && let Some(proxy) = record.proxy().filter(|proxy| proxy.requires_authentication)
            {
                let id = crate::ssh::proxy::ProxyLogin::lookup_id(scope, key.id, proxy);
                credentials_cleaned &= tokio::task::spawn_blocking(move || {
                    crate::ssh::proxy::ProxyLogin::save(&id, None).is_ok()
                })
                .await
                .unwrap_or(false);
            }
        }
        Ok(RemovalOutcome {
            documents,
            issues,
            removed,
            credentials_cleaned,
        })
    }
}
