use uuid::Uuid;

use crate::{
    credentials::identifier,
    store::{Store, StoreError, canonical_host},
};

use super::Target;

#[derive(Clone)]
pub struct LegacyRsaHostKey {
    id: String,
    connection: Option<Uuid>,
    host: String,
    port: u16,
}

impl LegacyRsaHostKey {
    pub fn new(scope: &str, profile: Uuid, target: &Target, connection: Option<Uuid>) -> Self {
        let connection_id = connection.map(|id| id.to_string()).unwrap_or_default();
        Self {
            id: identifier(&[
                scope,
                &connection_id,
                &profile.to_string(),
                &canonical_host(&target.host),
                &target.port.to_string(),
            ]),
            connection,
            host: target.host.clone(),
            port: target.port,
        }
    }

    pub fn preference_id(&self) -> &str {
        &self.id
    }

    pub(super) fn matches_target(&self, target: &Target) -> bool {
        target.matches_endpoint(&self.host, self.port)
    }

    pub async fn is_allowed(&self, store: &Store) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ssh_legacy_rsa_host_keys WHERE preference_id = ?)",
        )
        .bind(&self.id)
        .fetch_one(&store.pool)
        .await?)
    }

    pub async fn set_allowed(&self, store: &Store, allowed: bool) -> Result<(), StoreError> {
        let mut tx = store.begin_write().await?;
        if allowed {
            if let Some(id) = self.connection
                && !Store::read_cloud_preferences(&mut *tx)
                    .await?
                    .connections
                    .iter()
                    .any(|connection| connection.id == id && connection.settings.account.is_some())
            {
                return Err(StoreError::MissingCloud);
            }
            sqlx::query(
                "INSERT INTO ssh_legacy_rsa_host_keys VALUES (?, ?) ON CONFLICT DO NOTHING",
            )
            .bind(&self.id)
            .bind(self.connection.map(|id| id.to_string()))
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query("DELETE FROM ssh_legacy_rsa_host_keys WHERE preference_id = ?")
                .bind(&self.id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
