use std::collections::HashSet;

use uuid::Uuid;

use super::{Store, StoreError};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct HostStar {
    pub connection: Option<Uuid>,
    pub team: Option<Uuid>,
    pub host: Uuid,
}

impl Store {
    pub async fn host_stars(&self) -> Result<HashSet<HostStar>, StoreError> {
        let rows: Vec<(Option<String>, Option<String>, String)> =
            sqlx::query_as("SELECT NULLIF(connection, ''), NULLIF(team, ''), host FROM host_stars")
                .fetch_all(&self.pool)
                .await?;
        let parse = |value: String| {
            Uuid::parse_str(&value).map_err(|error| sqlx::Error::Decode(Box::new(error)))
        };
        rows.into_iter()
            .map(|(connection, team, host)| {
                Ok(HostStar {
                    connection: connection.map(parse).transpose()?,
                    team: team.map(parse).transpose()?,
                    host: parse(host)?,
                })
            })
            .collect()
    }

    pub async fn update_host_stars(&self, changes: &[(HostStar, bool)]) -> Result<(), StoreError> {
        let mut tx = self.begin_write().await?;
        let mut connections = HashSet::new();
        for &(star, enabled) in changes {
            if enabled
                && let Some(connection) = star.connection
                && connections.insert(connection)
            {
                Self::require_cloud_connection(&mut tx, connection).await?;
            }
            let query = if enabled {
                "INSERT INTO host_stars (connection, team, host) VALUES (?, ?, ?) ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM host_stars WHERE connection = ? AND team = ? AND host = ?"
            };
            sqlx::query(query)
                .bind(star.connection.map(|id| id.to_string()).unwrap_or_default())
                .bind(star.team.map(|id| id.to_string()).unwrap_or_default())
                .bind(star.host.to_string())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
