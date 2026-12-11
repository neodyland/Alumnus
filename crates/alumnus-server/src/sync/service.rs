use std::{collections::HashSet, sync::Mutex};

use super::*;
use crate::rate_limit::RateLimit;

pub(super) const PAGE_SIZE: i64 = 100;
pub(super) const MAX_LIVE_RECORDS: i64 = MAX_VAULT_RECORDS as i64;
pub(super) const MAX_LIVE_CREDENTIALS: i64 = 256;
pub(super) const MAX_DAILY_RECORD_CREATIONS: i32 = MAX_VAULT_RECORDS as i32 * 4;
pub(super) const MAX_HOST_HISTORY: i64 = 8192;
pub(super) const MAX_CREDENTIAL_HISTORY: i64 = 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Sync is busy")]
    Busy,
    #[error("Too many snapshots. Try again shortly.")]
    SnapshotRateLimit,
    #[error("This vault has reached its daily record creation limit")]
    CreationLimit,
    #[error("The sync cursor must be refreshed")]
    CursorExpired,
    #[error("The record has changed")]
    Conflict(Option<Change>),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("You don't have access to this vault")]
    Forbidden,
    #[error("Team credential storage is unavailable")]
    TeamCredentialsUnavailable,
    #[error("Team credential encryption failed")]
    TeamCredentialEncryption,
    #[error("The invitation is invalid or expired")]
    InvalidInvitation,
    #[error("{0}")]
    VaultLimit(&'static str),
    #[error(transparent)]
    InvalidField(#[from] InvalidField),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Cursor(#[from] jsonwebtoken::errors::Error),
    #[error(transparent)]
    Serialization(#[from] serde_json::Error),
}

impl Error {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Database(sqlx::Error::PoolTimedOut) => "database_pool_timeout",
            Self::Database(sqlx::Error::Database(_)) => "database_statement",
            Self::Database(_) => "database",
            Self::Cursor(_) => "cursor",
            Self::Serialization(_) => "serialization",
            Self::CursorExpired => "cursor_expired",
            Self::Busy => "busy",
            Self::SnapshotRateLimit => "rate_limited",
            Self::CreationLimit => "creation_limit",
            Self::Conflict(_) => "conflict",
            Self::Forbidden => "forbidden",
            Self::TeamCredentialsUnavailable => "team_credentials_unavailable",
            Self::TeamCredentialEncryption => "team_credential_encryption",
            Self::Invalid(_) | Self::InvalidField(_) | Self::InvalidInvitation => "invalid_request",
            Self::VaultLimit(_) => "vault_limit",
        }
    }

    pub fn database_code(&self) -> Option<std::borrow::Cow<'_, str>> {
        match self {
            Self::Database(sqlx::Error::Database(error)) => error.code(),
            _ => None,
        }
    }
}

pub struct SyncService {
    pub(super) pool: PgPool,
    pub(super) cursors: CursorCodec,
    pub(super) snapshot_slots: tokio::sync::Semaphore,
    snapshot_accounts: Mutex<HashSet<i64>>,
    snapshot_limit: RateLimit<i64>,
    pub(super) team_credential_key: Option<aws_lc_rs::aead::LessSafeKey>,
}

pub(crate) struct SnapshotSlot<'a> {
    _global: tokio::sync::SemaphorePermit<'a>,
    _account: AccountSnapshot<'a>,
}

struct AccountSnapshot<'a> {
    accounts: &'a Mutex<HashSet<i64>>,
    id: i64,
}

impl Drop for AccountSnapshot<'_> {
    fn drop(&mut self) {
        self.accounts
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&self.id);
    }
}

impl SyncService {
    pub fn new(pool: PgPool, cursors: CursorCodec) -> Self {
        Self {
            pool,
            cursors,
            snapshot_slots: tokio::sync::Semaphore::new(2),
            snapshot_accounts: Mutex::default(),
            snapshot_limit: RateLimit::default(),
            team_credential_key: None,
        }
    }

    pub(crate) async fn snapshot_slot(&self, account: i64) -> Result<SnapshotSlot<'_>, Error> {
        if !self
            .snapshot_accounts
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(account)
        {
            return Err(Error::Busy);
        }
        let account_slot = AccountSnapshot {
            accounts: &self.snapshot_accounts,
            id: account,
        };
        if !self.snapshot_limit.allow(account, 120) {
            return Err(Error::SnapshotRateLimit);
        }
        let global = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            self.snapshot_slots.acquire(),
        )
        .await
        .map_err(|_| Error::Busy)?
        .map_err(|_| Error::Busy)?;
        Ok(SnapshotSlot {
            _global: global,
            _account: account_slot,
        })
    }

    pub async fn account(&self, issuer: &str, subject: &str) -> Result<i64, Error> {
        let lookup = || {
            sqlx::query_scalar("SELECT id FROM sync_accounts WHERE issuer = $1 AND subject = $2")
                .bind(issuer)
                .bind(subject)
        };
        if let Some(id) = lookup().fetch_optional(&self.pool).await? {
            return Ok(id);
        }
        let inserted = sqlx::query_scalar(
            "INSERT INTO sync_accounts (issuer, subject) VALUES ($1, $2)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(issuer)
        .bind(subject)
        .fetch_optional(&self.pool)
        .await?;
        match inserted {
            Some(id) => Ok(id),
            None => Ok(lookup().fetch_one(&self.pool).await?),
        }
    }

    pub async fn ready(&self) -> Result<(), Error> {
        sqlx::query("SELECT 1 FROM sync_accounts LIMIT 1")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub(crate) async fn exchange_interface_theme(
        &self,
        account: i64,
        exchange: alumnus_sync_protocol::InterfaceThemeExchange,
    ) -> Result<alumnus_sync_protocol::InterfaceThemeSettings, Error> {
        use sqlx::types::Json;

        if !exchange.settings.is_valid() {
            return Err(Error::Invalid("Interface colors must be 24-bit RGB values"));
        }
        if let Some(Json(settings)) = sqlx::query_scalar(
            "UPDATE sync_accounts SET interface_theme = $2
             WHERE id = $1 AND ($3 OR interface_theme IS NULL)
             RETURNING interface_theme",
        )
        .bind(account)
        .bind(Json(exchange.settings))
        .bind(exchange.publish)
        .fetch_optional(&self.pool)
        .await?
        {
            return Ok(settings);
        }

        let Json(settings) =
            sqlx::query_scalar("SELECT interface_theme FROM sync_accounts WHERE id = $1")
                .bind(account)
                .fetch_one(&self.pool)
                .await?;
        Ok(settings)
    }

    pub async fn snapshot(&self, account: i64) -> Result<Snapshot, Error> {
        let mut tx = self.read_transaction().await?;
        let (position, _) = read_position(&mut tx, account).await?;
        let mut documents: Vec<(i64, Json<Document>)> = sqlx::query_as(
            "SELECT record.revision, record.document
             FROM sync_records AS record
             WHERE record.account_id = $1 AND record.document IS NOT NULL
             ORDER BY record.revision LIMIT $2",
        )
        .bind(account)
        .bind(MAX_LIVE_RECORDS + 1)
        .fetch_all(&mut *tx)
        .await?;
        if documents.len() > MAX_LIVE_RECORDS as usize {
            return Err(Error::Invalid(
                "The vault exceeds the snapshot record limit",
            ));
        }
        let groups: std::collections::HashSet<_> = documents
            .iter()
            .filter_map(|(_, Json(doc))| {
                (doc.key().kind == EntityKind::Group).then_some(doc.key().id)
            })
            .collect();
        for (_, Json(document)) in &mut documents {
            if document
                .parent_group()
                .is_some_and(|id| !groups.contains(&id))
            {
                document.set_parent_group(None);
            }
        }
        tx.commit().await?;
        let records = documents
            .into_iter()
            .map(|(revision, Json(document))| Change {
                revision,
                mutation: Mutation::put(document),
            })
            .collect();
        Ok(Snapshot {
            cursor: self.cursors.issue(account, position)?,
            generation: self.cursors.generation,
            records,
        })
    }

    pub async fn changes(&self, account: i64, cursor: &str) -> Result<Changes, Error> {
        let mut tx = self.read_transaction().await?;
        let (tip, floor) = read_position(&mut tx, account).await?;
        let position = self
            .cursors
            .position(cursor, account, floor, tip)
            .ok_or(Error::CursorExpired)?;
        let rows: Vec<(i64, Json<Mutation>)> = sqlx::query_as(
            "SELECT revision, mutation FROM sync_changes
             WHERE account_id = $1 AND revision > $2 ORDER BY revision LIMIT $3",
        )
        .bind(account)
        .bind(position)
        .bind(PAGE_SIZE)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let records: Vec<_> = rows
            .into_iter()
            .map(|(revision, Json(mutation))| Change { revision, mutation })
            .collect();
        let end = records.last().map_or(position, |change| change.revision);
        Ok(Changes {
            cursor: self.cursors.issue(account, end)?,
            has_more: end < tip,
            records,
        })
    }

    pub async fn apply(&self, account: i64, operation: Operation) -> Result<Change, Error> {
        self.apply_scoped(account, operation, None).await
    }

    pub(crate) async fn apply_team(
        &self,
        stream: i64,
        operation: Operation,
        account: i64,
        vault: uuid::Uuid,
    ) -> Result<Change, Error> {
        self.apply_scoped(stream, operation, Some((account, vault)))
            .await
    }

    pub(super) async fn apply_scoped(
        &self,
        account: i64,
        operation: Operation,
        membership: Option<(i64, uuid::Uuid)>,
    ) -> Result<Change, Error> {
        if operation
            .base_revision
            .is_some_and(|revision| revision <= 0)
        {
            return Err(Error::Invalid("Invalid base revision"));
        }
        if let Mutation::Put { document } = &operation.mutation {
            document.validate()?;
        }
        let digest = Sha256::digest(serde_json::to_vec(&(
            operation.base_revision,
            &operation.mutation,
        ))?);
        let mut tx = self.pool.begin().await?;

        // The account lock orders commits and lets housekeeping advance the history floor safely.
        let (position, floor): (i64, i64) = sqlx::query_as(
            "SELECT position, history_floor FROM sync_accounts WHERE id = $1 FOR UPDATE",
        )
        .bind(account)
        .fetch_one(&mut *tx)
        .await?;
        if let Some((member, vault)) = membership {
            // Team management locks the vault before changing any membership rows.
            let archived: Option<bool> = sqlx::query_scalar(
                "SELECT archived FROM team_vaults WHERE id = $1 AND stream_id = $2 FOR SHARE",
            )
            .bind(vault)
            .bind(account)
            .fetch_optional(&mut *tx)
            .await?;
            if archived != Some(false) {
                return Err(Error::Forbidden);
            }
            let allowed: Option<bool> = sqlx::query_scalar("SELECT role IN ($3, $4) FROM team_vault_members WHERE account_id = $1 AND vault_id = $2 FOR SHARE")
                .bind(member).bind(vault).bind(super::vaults::OWNER).bind(super::vaults::EDITOR)
                .fetch_optional(&mut *tx).await?;
            if allowed != Some(true) {
                return Err(Error::Forbidden);
            }
        }
        self.cursors
            .position(&operation.cursor, account, floor, position)
            .ok_or(Error::CursorExpired)?;

        if let Some((saved_digest, Json(result))) = sqlx::query_as::<_, (Vec<u8>, Json<Change>)>(
            "SELECT request_digest, result FROM sync_operations WHERE account_id = $1 AND operation_id = $2",
        )
        .bind(account)
        .bind(operation.id)
        .fetch_optional(&mut *tx)
        .await?
        {
            if saved_digest.as_slice() != digest.as_slice() {
                return Err(Error::Invalid("Operation ID was already used with different content"));
            }
            tx.commit().await?;
            return Ok(result);
        }

        let key = operation.mutation.key();
        let current = read_record(&mut tx, account, key).await?;
        let matches = match &current {
            Some(Change {
                mutation: Mutation::Put { .. },
                revision,
            }) => operation.base_revision == Some(*revision),
            Some(Change {
                mutation: Mutation::Delete { .. },
                ..
            }) => false,
            None => {
                operation.base_revision.is_none()
                    && matches!(operation.mutation, Mutation::Put { .. })
            }
        };
        if !matches {
            return Err(Error::Conflict(current));
        }
        if current.is_none() && matches!(operation.mutation, Mutation::Put { .. }) {
            let live: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM sync_records WHERE account_id = $1 AND document IS NOT NULL",
            )
            .bind(account)
            .fetch_one(&mut *tx)
            .await?;
            let maximum = if key.kind == EntityKind::Credential {
                MAX_LIVE_CREDENTIALS
            } else {
                MAX_LIVE_RECORDS
            };
            if live >= maximum {
                return Err(Error::Invalid("The vault has reached its record limit"));
            }
            // Deleted IDs remain reserved without reducing the live record limit.
            let charged = sqlx::query(
                "WITH day AS (SELECT (CURRENT_TIMESTAMP AT TIME ZONE 'UTC')::date AS today)
                 UPDATE sync_accounts
                 SET creation_day = day.today,
                     creations_today =
                        CASE WHEN creation_day = day.today THEN creations_today + 1 ELSE 1 END
                 FROM day
                 WHERE id = $1 AND
                    (creation_day IS DISTINCT FROM day.today OR creations_today < $2)",
            )
            .bind(account)
            .bind(MAX_DAILY_RECORD_CREATIONS)
            .execute(&mut *tx)
            .await?;
            if charged.rows_affected() == 0 {
                return Err(Error::CreationLimit);
            }
        }

        let mut mutation = operation.mutation;
        let document = match &mut mutation {
            Mutation::Put { document } => {
                normalize_group(&mut tx, account, document).await?;
                Some(Json(document))
            }
            Mutation::Delete { .. } => None,
        };

        let revision = sqlx::query_scalar::<_, i64>(
            "UPDATE sync_accounts SET position = position + 1 WHERE id = $1 RETURNING position",
        )
        .bind(account)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO sync_records (account_id, kind, item_id, revision, document) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (account_id, kind, item_id) DO UPDATE SET revision = EXCLUDED.revision, document = EXCLUDED.document",
        )
        .bind(account)
        .bind(kind_id(key.kind))
        .bind(key.id)
        .bind(revision)
        .bind(document)
        .execute(&mut *tx)
        .await?;

        if let Some((_, vault)) = membership
            && key.kind == EntityKind::Profile
            && matches!(mutation, Mutation::Delete { .. })
        {
            sqlx::query("DELETE FROM team_host_credentials WHERE vault_id = $1 AND host_id = $2")
                .bind(vault)
                .bind(key.id)
                .execute(&mut *tx)
                .await?;
        }

        let result = Change { revision, mutation };
        sqlx::query(
            "WITH appended AS (
                 INSERT INTO sync_changes (account_id, revision, mutation) VALUES ($1, $2, $3)
             )
             INSERT INTO sync_operations (account_id, operation_id, request_digest, revision, result)
             VALUES ($1, $4, $5, $2, $6)",
        )
        .bind(account)
        .bind(revision)
        .bind(Json(&result.mutation))
        .bind(operation.id)
        .bind(digest.as_slice())
        .bind(Json(&result))
        .execute(&mut *tx)
        .await?;
        let history_limit = if key.kind == EntityKind::Credential {
            MAX_CREDENTIAL_HISTORY
        } else {
            MAX_HOST_HISTORY
        };
        if revision - floor > history_limit {
            trim_history(&mut tx, account, revision - history_limit).await?;
        }
        tx.commit().await?;
        Ok(result)
    }

    pub async fn prune_expired(&self) -> Result<(), Error> {
        while self.prune_account().await? {}
        Ok(())
    }

    pub(super) async fn prune_account(&self) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        let seconds = RETENTION.as_secs() as f64;
        let account: Option<i64> = sqlx::query_scalar(
            "SELECT account.id FROM sync_accounts AS account
             INNER JOIN sync_changes AS oldest ON oldest.account_id = account.id
                 AND oldest.revision = account.history_floor + 1
             WHERE oldest.accepted_at < CURRENT_TIMESTAMP - make_interval(secs => $1::double precision)
             ORDER BY account.id LIMIT 1 FOR UPDATE OF account SKIP LOCKED"
        )
        .bind(seconds)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(account) = account {
            let floor: Option<i64> = sqlx::query_scalar(
                "SELECT COALESCE(MIN(revision) FILTER (
                     WHERE accepted_at >= CURRENT_TIMESTAMP - make_interval(secs => $1::double precision)
                 ) - 1, MAX(revision))
                 FROM sync_changes WHERE account_id = $2"
            )
            .bind(seconds)
            .bind(account)
            .fetch_one(&mut *tx)
            .await?;
            if let Some(floor) = floor {
                trim_history(&mut tx, account, floor).await?;
            }
        }
        tx.commit().await?;
        Ok(account.is_some())
    }

    pub(super) async fn read_transaction(&self) -> Result<Transaction<'static, Postgres>, Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }
}

pub(super) async fn trim_history(
    tx: &mut Transaction<'_, Postgres>,
    account: i64,
    floor: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH changes AS (DELETE FROM sync_changes WHERE account_id = $1 AND revision <= $2),
              operations AS (DELETE FROM sync_operations WHERE account_id = $1 AND revision <= $2)
         UPDATE sync_accounts SET history_floor = $2 WHERE id = $1",
    )
    .bind(account)
    .bind(floor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn read_position(
    tx: &mut Transaction<'_, Postgres>,
    account: i64,
) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as("SELECT position, history_floor FROM sync_accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&mut **tx)
        .await
}

pub(super) async fn read_record(
    tx: &mut Transaction<'_, Postgres>,
    account: i64,
    key: EntityKey,
) -> Result<Option<Change>, sqlx::Error> {
    let record: Option<(i64, Option<Json<Document>>)> = sqlx::query_as(
        "SELECT revision, document FROM sync_records WHERE account_id = $1 AND kind = $2 AND item_id = $3",
    )
    .bind(account)
    .bind(kind_id(key.kind))
    .bind(key.id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(record.map(|(revision, document)| Change {
        revision,
        mutation: match document {
            Some(Json(document)) => Mutation::put(document),
            None => Mutation::Delete { key },
        },
    }))
}

pub(super) async fn normalize_group(
    tx: &mut Transaction<'_, Postgres>,
    account: i64,
    document: &mut Document,
) -> Result<(), Error> {
    let Some(mut id) = document.parent_group() else {
        return Ok(());
    };
    let key = document.key();
    let mut visited = std::collections::HashSet::new();
    loop {
        let parent = EntityKey {
            id,
            kind: EntityKind::Group,
        };
        if parent == key || !visited.insert(id) {
            return Err(Error::Invalid("Groups cannot be nested in a cycle"));
        }
        match read_record(tx, account, parent)
            .await?
            .map(|change| change.mutation)
        {
            Some(Mutation::Put { document: ancestor }) => {
                if key.kind != EntityKind::Group {
                    break;
                }
                let Some(next) = ancestor.parent_group() else {
                    break;
                };
                id = next;
            }
            Some(Mutation::Delete { .. }) => {
                if visited.len() == 1 {
                    document.set_parent_group(None);
                }
                break;
            }
            None => return Err(Error::Invalid("Unknown group")),
        }
    }
    Ok(())
}

pub(super) fn kind_id(kind: EntityKind) -> i16 {
    match kind {
        // Credential records live in a separate stream with its own cursor.
        EntityKind::Profile | EntityKind::Credential => 1,
        EntityKind::Group => 2,
        EntityKind::Snippet => 3,
        EntityKind::SnippetPackage => 4,
        EntityKind::ForwardingRule => 5,
    }
}
