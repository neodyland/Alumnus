use alumnus_sync_protocol::{PASSWORD_ISSUER, VaultRole};
use serde::Serialize;
use uuid::Uuid;

use super::{Error, SyncService, vaults::decode_role};

#[derive(Serialize)]
pub(crate) struct AdminDirectory {
    users: Vec<User>,
    teams: Vec<Team>,
    memberships: Vec<Membership>,
}

#[derive(Serialize, sqlx::FromRow)]
struct User {
    id: String,
    issuer: String,
    subject: String,
    local_username: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Team {
    id: Uuid,
    name: String,
    archived: bool,
}

#[derive(Serialize)]
struct Membership {
    user_id: String,
    team_id: Uuid,
    role: VaultRole,
}

impl SyncService {
    pub(crate) async fn admin_directory(&self) -> Result<AdminDirectory, Error> {
        // A concurrent join or team creation must not produce dangling references.
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        // Only HTTPS issuers represent OIDC users. Internal vault streams also use sync_accounts.
        let users = sqlx::query_as(
            "SELECT a.id::text AS id, a.issuer, a.subject, u.username AS local_username
             FROM sync_accounts a
             LEFT JOIN local_users u ON a.issuer = $1 AND a.subject = u.id::text
             WHERE a.issuer ILIKE 'https://%' OR u.id IS NOT NULL
             ORDER BY lower(a.subject), a.issuer, a.id",
        )
        .bind(PASSWORD_ISSUER)
        .fetch_all(&mut *tx)
        .await?;
        let teams = sqlx::query_as(
            "SELECT id, name, archived FROM team_vaults ORDER BY archived, lower(name), id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let rows: Vec<(String, Uuid, i16)> = sqlx::query_as(
            "SELECT account_id::text, vault_id, role FROM team_vault_members
             ORDER BY vault_id, role, account_id",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let memberships = rows
            .into_iter()
            .map(|(user_id, team_id, role)| {
                Ok(Membership {
                    user_id,
                    team_id,
                    role: decode_role(role)?,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(AdminDirectory {
            users,
            teams,
            memberships,
        })
    }
}
