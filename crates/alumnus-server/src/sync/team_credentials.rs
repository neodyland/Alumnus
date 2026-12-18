use alumnus_sync_protocol::{
    CredentialProtocol, TeamCredentialEditRecord, TeamCredentialRecord, TeamCredentialUpdate,
    TeamHostCredentials,
};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    Document, EntityKind, Error, Json, SyncService,
    service::kind_id,
    vaults::{EDITOR, OWNER},
};

type Secret = Zeroizing<String>;

impl SyncService {
    pub(crate) async fn team_host_credentials(
        &self,
        account: i64,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
    ) -> Result<Option<TeamCredentialRecord<Secret>>, Error> {
        Ok(
            match self
                .team_host_credential_record(account, vault, host, protocol)
                .await?
            {
                Some(TeamCredentialEditRecord::Active {
                    revision,
                    credentials,
                }) => Some(TeamCredentialRecord {
                    revision,
                    credentials,
                }),
                _ => None,
            },
        )
    }

    pub(crate) async fn team_host_credential_record(
        &self,
        account: i64,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
    ) -> Result<Option<TeamCredentialEditRecord<Secret>>, Error> {
        let mut tx = self.pool.begin().await?;
        // Read the host, its group defaults and the credential revision from one snapshot.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        let (stream, Json(document), revision, ciphertext): (
            i64,
            Json<Document>,
            Option<Uuid>,
            Option<Vec<u8>>,
        ) = sqlx::query_as(
            "SELECT vault.stream_id, host.document, credential.revision, credential.ciphertext
             FROM team_vaults vault
             JOIN team_vault_members member ON member.vault_id = vault.id
             JOIN sync_records host ON host.account_id = vault.stream_id
             LEFT JOIN team_host_credentials credential
                ON credential.vault_id = vault.id AND credential.host_id = host.item_id AND credential.protocol = $5
             WHERE vault.id = $1 AND member.account_id = $2 AND NOT vault.archived
                AND host.item_id = $3 AND host.kind = $4 AND host.document IS NOT NULL",
        )
        .bind(vault)
        .bind(account)
        .bind(host)
        .bind(kind_id(EntityKind::Profile))
        .bind(protocol.name())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Forbidden)?;
        let record = if let Some((revision, ciphertext)) = revision.zip(ciphertext) {
            Some(
                match self.open_team_credentials(vault, host, protocol, revision, ciphertext) {
                    Ok(credentials) => {
                        if matches_credential_endpoint(
                            &mut tx,
                            stream,
                            &document,
                            protocol,
                            &credentials,
                        )
                        .await?
                        {
                            TeamCredentialEditRecord::Active {
                                revision,
                                credentials,
                            }
                        } else {
                            TeamCredentialEditRecord::PreviousEndpoint { revision }
                        }
                    }
                    Err(Error::TeamCredentialEncryption | Error::TeamCredentialsUnavailable) => {
                        TeamCredentialEditRecord::Unreadable { revision }
                    }
                    Err(error) => return Err(error),
                },
            )
        } else {
            None
        };
        tx.commit().await?;
        Ok(record)
    }

    fn open_team_credentials(
        &self,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
        revision: Uuid,
        ciphertext: Vec<u8>,
    ) -> Result<TeamHostCredentials<Secret>, Error> {
        let plaintext = self
            .credential_keys
            .open(vault, host, protocol, revision, &ciphertext)?;
        serde_json::from_slice(&plaintext).map_err(|_| Error::TeamCredentialEncryption)
    }

    pub(crate) async fn set_team_host_credentials(
        &self,
        account: i64,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
        update: TeamCredentialUpdate<Secret>,
    ) -> Result<Option<Uuid>, Error> {
        let mut tx = self.pool.begin().await?;
        // Match apply_scoped's lock order and keep host and ancestor changes out of this transaction.
        let stream: i64 = sqlx::query_scalar(
            "SELECT stream.id
             FROM team_vaults vault
             JOIN sync_accounts stream ON stream.id = vault.stream_id
             WHERE vault.id = $1 AND NOT vault.archived AND EXISTS (
                 SELECT 1 FROM team_vault_members member
                 WHERE member.vault_id = vault.id AND member.account_id = $2
                    AND member.role IN ($3, $4)
             )
             FOR UPDATE OF stream",
        )
        .bind(vault)
        .bind(account)
        .bind(OWNER)
        .bind(EDITOR)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Forbidden)?;
        let Json(document): Json<Document> = sqlx::query_scalar(
            "SELECT host.document
             FROM team_vaults vault
             JOIN team_vault_members member ON member.vault_id = vault.id
             JOIN sync_records host ON host.account_id = vault.stream_id
             WHERE vault.id = $1 AND member.account_id = $2 AND NOT vault.archived
                AND host.item_id = $3 AND host.kind = $4 AND host.document IS NOT NULL
                AND member.role IN ($5, $6)
             FOR SHARE OF vault, member",
        )
        .bind(vault)
        .bind(account)
        .bind(host)
        .bind(kind_id(EntityKind::Profile))
        .bind(OWNER)
        .bind(EDITOR)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Forbidden)?;
        let current: Option<Uuid> = sqlx::query_scalar(
            "SELECT revision FROM team_host_credentials WHERE vault_id = $1 AND host_id = $2 AND protocol = $3",
        )
        .bind(vault)
        .bind(host)
        .bind(protocol.name())
        .fetch_optional(&mut *tx)
        .await?;
        if current != update.revision {
            return Err(Error::Conflict(None));
        }
        let revision = if let Some(credentials) = update.credentials {
            if !credentials.valid_for(protocol, |secret| secret.as_str()) {
                return Err(Error::Invalid("Invalid team host credentials"));
            }
            if !matches_credential_endpoint(&mut tx, stream, &document, protocol, &credentials)
                .await?
            {
                return Err(Error::Conflict(None));
            }
            let revision = Uuid::new_v4();
            let ciphertext = self.credential_keys.seal(
                vault,
                host,
                protocol,
                revision,
                Zeroizing::new(serde_json::to_vec(&credentials)?),
            )?;
            sqlx::query(
                "INSERT INTO team_host_credentials (vault_id, host_id, revision, ciphertext, protocol)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (vault_id, host_id, protocol) DO UPDATE
                 SET revision = EXCLUDED.revision, ciphertext = EXCLUDED.ciphertext",
            )
            .bind(vault)
            .bind(host)
            .bind(revision)
            .bind(ciphertext)
            .bind(protocol.name())
            .execute(&mut *tx)
            .await?;
            Some(revision)
        } else {
            sqlx::query("DELETE FROM team_host_credentials WHERE vault_id = $1 AND host_id = $2 AND protocol = $3")
                .bind(vault)
                .bind(host)
                .bind(protocol.name())
                .execute(&mut *tx)
                .await?;
            None
        };
        tx.commit().await?;
        Ok(revision)
    }
}

async fn matches_credential_endpoint(
    tx: &mut Transaction<'_, Postgres>,
    stream: i64,
    document: &Document,
    protocol: CredentialProtocol,
    credentials: &TeamHostCredentials<Secret>,
) -> Result<bool, Error> {
    let Document::Profile {
        host,
        port,
        group_id,
        use_host_defaults,
        ..
    } = document
    else {
        return Err(Error::Forbidden);
    };
    if protocol == CredentialProtocol::Telnet {
        return Ok(
            document.telnet_endpoint() == Some((credentials.host.as_str(), credentials.port))
        );
    }
    if credentials.host != *host {
        return Ok(false);
    }
    let groups = if port.is_none() && group_id.is_some() && !use_host_defaults {
        sqlx::query_scalar::<_, Json<Document>>(
            "SELECT document FROM sync_records
             WHERE account_id = $1 AND kind = $2 AND document IS NOT NULL",
        )
        .bind(stream)
        .bind(kind_id(EntityKind::Group))
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|Json(group)| group)
        .collect()
    } else {
        Vec::new()
    };
    Ok(document.ssh_enabled() && document.ssh_port_in(&groups) == Some(credentials.port))
}
