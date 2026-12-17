use std::collections::{HashMap, HashSet};

use alumnus_sync_protocol::EntityKey;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

use super::{Store, StoreError, canonical_host};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Page {
    Hosts,
    KnownHosts,
    Keychain,
    Forwarding,
    Snippets,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    #[default]
    Ascending,
    Descending,
    Newest,
    Oldest,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Item {
    Record {
        connection: Option<Uuid>,
        team: Option<Uuid>,
        key: EntityKey,
    },
    KnownHost(String),
    Key(Option<Uuid>, Uuid),
    Identity(Option<Uuid>, Uuid),
}

impl Item {
    pub fn known_host(host: &str, port: u16) -> Self {
        Self::KnownHost(crate::credentials::identifier(&[
            "known-host",
            &canonical_host(host),
            &port.to_string(),
        ]))
    }

    pub fn connection(&self) -> Option<Uuid> {
        match self {
            Self::Record { connection, .. }
            | Self::Key(connection, _)
            | Self::Identity(connection, _) => *connection,
            Self::KnownHost(_) => None,
        }
    }
}

impl Store {
    pub async fn library_usage(&self) -> Result<HashMap<Item, i64>, StoreError> {
        let rows: Vec<(Json<Item>, i64)> =
            sqlx::query_as("SELECT item, used_at FROM library_usage")
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .into_iter()
            .map(|(Json(item), time)| (item, time))
            .collect())
    }

    pub async fn record_library_usage(
        &self,
        items: &[Item],
        used_at: i64,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin_write().await?;
        let mut connections = HashSet::new();
        for item in items {
            if let Some(connection) = item.connection()
                && connections.insert(connection)
            {
                Self::require_cloud_connection(&mut tx, connection).await?;
            }
            sqlx::query(
                "INSERT INTO library_usage (item, connection, used_at) VALUES (?, ?, ?)
                ON CONFLICT(item) DO UPDATE SET used_at = max(used_at, excluded.used_at)",
            )
            .bind(Json(item))
            .bind(item.connection().map(|id| id.to_string()))
            .bind(used_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
