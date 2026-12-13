use alumnus_sync_protocol::{TeamVault, VaultInvitation, VaultMember, VaultRole, valid_text};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{Error, SyncService};

pub(super) const OWNER: i16 = 1;
pub(super) const EDITOR: i16 = 2;
const VIEWER: i16 = 3;
const TEAM_STREAM_NAMESPACE: &str = "alumnus:team-vault";
const MAX_OWNED_VAULTS: i64 = 32;
const MAX_MEMBERSHIPS: i64 = 64;
const MAX_MEMBERS: i64 = 128;
const MAX_INVITES: i64 = 32;

impl SyncService {
    pub async fn team_vaults(
        &self,
        account: i64,
        include_archived: bool,
    ) -> Result<Vec<TeamVault>, Error> {
        let rows: Vec<(Uuid, String, i16, bool)> = sqlx::query_as(
            "SELECT vault.id, vault.name, member.role, vault.archived FROM team_vault_members member
             JOIN team_vaults vault ON vault.id = member.vault_id
             WHERE member.account_id = $1 AND (NOT vault.archived OR ($2 AND member.role = $3))
             ORDER BY lower(vault.name), vault.id",
        )
        .bind(account)
        .bind(include_archived)
        .bind(OWNER)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, name, role, archived)| {
                Ok(TeamVault {
                    id,
                    name,
                    role: decode_role(role)?,
                    archived,
                })
            })
            .collect()
    }

    pub async fn create_team_vault(&self, account: i64, name: &str) -> Result<TeamVault, Error> {
        let name = name.trim();
        if !valid_text(name, 200) {
            return Err(Error::Invalid("Enter a vault name between 1 and 200 bytes"));
        }
        let id = Uuid::new_v4();
        let mut tx = self.pool.begin().await?;
        lock_account(&mut tx, account).await?;
        check_memberships(&mut tx, account).await?;
        let owned: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM team_vault_members WHERE account_id = $1 AND role = $2",
        )
        .bind(account)
        .bind(OWNER)
        .fetch_one(&mut *tx)
        .await?;
        if owned >= MAX_OWNED_VAULTS {
            return Err(Error::VaultLimit(
                "You have reached the team creation limit",
            ));
        }
        // Team streams reuse the same cursor, revision, and tombstone rules as personal streams.
        let stream_id: i64 = sqlx::query_scalar(
            "INSERT INTO sync_accounts (issuer, subject) VALUES ($1, $2) RETURNING id",
        )
        .bind(TEAM_STREAM_NAMESPACE)
        .bind(id.to_string())
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO team_vaults (id, stream_id, name) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(stream_id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO team_vault_members (vault_id, account_id, role) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(account)
        .bind(OWNER)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(TeamVault {
            id,
            name: name.to_owned(),
            role: VaultRole::Owner,
            archived: false,
        })
    }

    pub async fn set_vault_archived(
        &self,
        account: i64,
        id: Uuid,
        archived: bool,
    ) -> Result<TeamVault, Error> {
        let mut tx = self.pool.begin().await?;
        lock_owned_vault(&mut tx, account, id).await?;
        let name =
            sqlx::query_scalar("UPDATE team_vaults SET archived = $2 WHERE id = $1 RETURNING name")
                .bind(id)
                .bind(archived)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(TeamVault {
            id,
            name,
            role: VaultRole::Owner,
            archived,
        })
    }

    pub async fn vault_stream(&self, account: i64, vault: Uuid, edit: bool) -> Result<i64, Error> {
        let (stream, role, archived): (i64, i16, bool) = sqlx::query_as(
            "SELECT vault.stream_id, member.role, vault.archived FROM team_vault_members member
             JOIN team_vaults vault ON vault.id = member.vault_id
             WHERE member.account_id = $1 AND member.vault_id = $2",
        )
        .bind(account)
        .bind(vault)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::Forbidden)?;
        let role = decode_role(role)?;
        if (archived && role != VaultRole::Owner) || (edit && (archived || !role.can_edit())) {
            return Err(Error::Forbidden);
        }
        Ok(stream)
    }

    pub async fn invite_to_vault(
        &self,
        account: i64,
        vault: Uuid,
        role: VaultRole,
    ) -> Result<VaultInvitation, Error> {
        let role = member_role(role)?;
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let digest = Sha256::digest(token.as_bytes());
        let mut tx = self.pool.begin().await?;
        if lock_owned_vault(&mut tx, account, vault).await? {
            return Err(Error::Forbidden);
        }
        let active: i64 = sqlx::query_scalar("SELECT count(*) FROM team_vault_invites WHERE vault_id = $1 AND expires_at > CURRENT_TIMESTAMP")
            .bind(vault).fetch_one(&mut *tx).await?;
        if active >= MAX_INVITES {
            return Err(Error::VaultLimit(
                "This vault has reached its invitation limit",
            ));
        }
        sqlx::query("INSERT INTO team_vault_invites (token_digest, vault_id, role, expires_at) VALUES ($1, $2, $3, CURRENT_TIMESTAMP + INTERVAL '7 days')")
        .bind(digest.as_slice())
        .bind(vault)
        .bind(role)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(VaultInvitation { token })
    }

    pub async fn join_vault(&self, account: i64, token: &str) -> Result<TeamVault, Error> {
        let digest = invitation_digest(token)?;
        let mut tx = self.pool.begin().await?;
        lock_account(&mut tx, account).await?;
        let (vault, invited): (Uuid, i16) = sqlx::query_as("SELECT vault_id, role FROM team_vault_invites WHERE token_digest = $1 AND expires_at > CURRENT_TIMESTAMP")
            .bind(digest.as_slice()).fetch_optional(&mut *tx).await?.ok_or(Error::InvalidInvitation)?;
        let archived: bool =
            sqlx::query_scalar("SELECT archived FROM team_vaults WHERE id = $1 FOR UPDATE")
                .bind(vault)
                .fetch_one(&mut *tx)
                .await?;
        if archived {
            return Err(Error::InvalidInvitation);
        }
        let member = sqlx::query_as::<_, (String, i16)>(
            "SELECT vault.name, member.role FROM team_vault_members member
             JOIN team_vaults vault ON vault.id = member.vault_id
             WHERE member.vault_id = $1 AND member.account_id = $2",
        )
        .bind(vault)
        .bind(account)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((name, role)) = &member
            && *role <= invited
        {
            let response = TeamVault {
                id: vault,
                name: name.clone(),
                role: decode_role(*role)?,
                archived: false,
            };
            tx.commit().await?;
            return Ok(response);
        }
        if member.is_none() {
            check_memberships(&mut tx, account).await?;
            let members: i64 =
                sqlx::query_scalar("SELECT count(*) FROM team_vault_members WHERE vault_id = $1")
                    .bind(vault)
                    .fetch_one(&mut *tx)
                    .await?;
            if members >= MAX_MEMBERS {
                return Err(Error::VaultLimit("This vault has reached its member limit"));
            }
        }
        let (id, role): (Uuid, i16) = sqlx::query_as(
            "DELETE FROM team_vault_invites WHERE token_digest = $1 AND expires_at > CURRENT_TIMESTAMP
             RETURNING vault_id, role",
        )
        .bind(digest.as_slice())
        .fetch_optional(&mut *tx).await?
        .ok_or(Error::InvalidInvitation)?;
        let (name, role): (String, i16) = sqlx::query_as(
            "WITH membership AS (
                 INSERT INTO team_vault_members (vault_id, account_id, role) VALUES ($1, $2, $3)
                 ON CONFLICT (vault_id, account_id) DO UPDATE
                 SET role = LEAST(team_vault_members.role, EXCLUDED.role)
                 RETURNING role
             )
             SELECT team_vaults.name, membership.role FROM team_vaults CROSS JOIN membership
             WHERE team_vaults.id = $1",
        )
        .bind(id)
        .bind(account)
        .bind(role)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(TeamVault {
            id,
            name,
            role: decode_role(role)?,
            archived: false,
        })
    }

    pub async fn prune_invitations(&self) -> Result<(), Error> {
        sqlx::query("DELETE FROM team_vault_invites WHERE expires_at <= CURRENT_TIMESTAMP")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn vault_members(
        &self,
        account: i64,
        vault: Uuid,
    ) -> Result<Vec<VaultMember>, Error> {
        let mut tx = self.pool.begin().await?;
        lock_owned_vault(&mut tx, account, vault).await?;
        let rows = sqlx::query_as::<_, (i64, String, String, i16)>("SELECT a.id, a.issuer, a.subject, m.role FROM team_vault_members m JOIN sync_accounts a ON a.id = m.account_id WHERE m.vault_id = $1 ORDER BY m.role, a.id")
            .bind(vault).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        rows.into_iter()
            .map(|(id, issuer, subject, role)| {
                Ok(VaultMember {
                    id,
                    issuer,
                    subject,
                    role: decode_role(role)?,
                })
            })
            .collect()
    }

    pub async fn update_vault_member(
        &self,
        account: i64,
        vault: Uuid,
        member: i64,
        role: Option<VaultRole>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if lock_owned_vault(&mut tx, account, vault).await? && role.is_some() {
            return Err(Error::Forbidden);
        }
        let result = if let Some(role) = role {
            sqlx::query("UPDATE team_vault_members SET role = $3 WHERE vault_id = $1 AND account_id = $2 AND role <> $4")
                .bind(vault).bind(member).bind(member_role(role)?).bind(OWNER).execute(&mut *tx).await?
        } else {
            sqlx::query("DELETE FROM team_vault_members WHERE vault_id = $1 AND account_id = $2 AND role <> $3")
                .bind(vault).bind(member).bind(OWNER).execute(&mut *tx).await?
        };
        if result.rows_affected() == 0 {
            return Err(Error::Invalid("Select an existing editor or viewer"));
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn revoke_vault_invite(
        &self,
        account: i64,
        vault: Uuid,
        token: &str,
    ) -> Result<(), Error> {
        let digest = invitation_digest(token)?;
        let mut tx = self.pool.begin().await?;
        lock_owned_vault(&mut tx, account, vault).await?;
        sqlx::query("DELETE FROM team_vault_invites WHERE vault_id = $1 AND token_digest = $2")
            .bind(vault)
            .bind(digest.as_slice())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

fn invitation_digest(token: &str) -> Result<[u8; 32], Error> {
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::InvalidInvitation);
    }
    Ok(Sha256::digest(token.as_bytes()).into())
}

fn member_role(role: VaultRole) -> Result<i16, Error> {
    match role {
        VaultRole::Editor => Ok(EDITOR),
        VaultRole::Viewer => Ok(VIEWER),
        VaultRole::Owner => Err(Error::Invalid("Choose editor or viewer")),
    }
}

async fn lock_account(tx: &mut Transaction<'_, Postgres>, account: i64) -> Result<(), Error> {
    sqlx::query("SELECT 1 FROM sync_accounts WHERE id = $1 FOR UPDATE")
        .bind(account)
        .fetch_one(&mut **tx)
        .await?;
    Ok(())
}

async fn check_memberships(tx: &mut Transaction<'_, Postgres>, account: i64) -> Result<(), Error> {
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM team_vault_members WHERE account_id = $1")
            .bind(account)
            .fetch_one(&mut **tx)
            .await?;
    if count >= MAX_MEMBERSHIPS {
        return Err(Error::VaultLimit(
            "You have reached the team membership limit",
        ));
    }
    Ok(())
}

async fn lock_owned_vault(
    tx: &mut Transaction<'_, Postgres>,
    account: i64,
    vault: Uuid,
) -> Result<bool, Error> {
    sqlx::query_scalar("SELECT v.archived FROM team_vaults v JOIN team_vault_members m ON v.id = m.vault_id WHERE v.id = $1 AND m.account_id = $2 AND m.role = $3 FOR UPDATE OF v")
        .bind(vault).bind(account).bind(OWNER).fetch_optional(&mut **tx).await?.ok_or(Error::Forbidden)
}

pub(super) fn decode_role(role: i16) -> Result<VaultRole, Error> {
    match role {
        OWNER => Ok(VaultRole::Owner),
        EDITOR => Ok(VaultRole::Editor),
        VIEWER => Ok(VaultRole::Viewer),
        _ => Err(Error::Forbidden),
    }
}
