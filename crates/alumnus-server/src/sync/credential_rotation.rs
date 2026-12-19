use super::{Error, SyncService};
use alumnus_sync_protocol::CredentialProtocol;
use uuid::Uuid;

impl SyncService {
    pub(crate) async fn rotate_team_credentials(&self) -> Result<u64, Error> {
        self.credential_keys.require_active()?;
        let mut tx = self.pool.begin().await?;
        // Keep writers out until every row, including archived vaults, has authenticated.
        sqlx::query("LOCK TABLE team_host_credentials IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DECLARE credentials NO SCROLL CURSOR FOR
             SELECT vault_id, host_id, protocol, revision, ciphertext FROM team_host_credentials",
        )
        .execute(&mut *tx)
        .await?;
        let mut changed = 0;
        loop {
            let rows = sqlx::query_as::<_, (Uuid, Uuid, String, Uuid, Vec<u8>)>(
                "FETCH FORWARD 32 FROM credentials",
            )
            .fetch_all(&mut *tx)
            .await?;
            if rows.is_empty() {
                break;
            }
            for (vault, host, name, revision, data) in rows {
                let protocol = match name.as_str() {
                    "ssh" => CredentialProtocol::Ssh,
                    "telnet" => CredentialProtocol::Telnet,
                    _ => return Err(Error::TeamCredentialEncryption),
                };
                let plaintext = self
                    .credential_keys
                    .open(vault, host, protocol, revision, &data)?;
                if self.credential_keys.is_current(&data)? {
                    continue;
                }
                let sealed = self
                    .credential_keys
                    .seal(vault, host, protocol, revision, plaintext)?;
                sqlx::query(
                    "UPDATE team_host_credentials SET ciphertext = $1
                     WHERE vault_id = $2 AND host_id = $3 AND protocol = $4",
                )
                .bind(sealed)
                .bind(vault)
                .bind(host)
                .bind(name)
                .execute(&mut *tx)
                .await?;
                changed += 1;
            }
        }
        tx.commit().await?;
        Ok(changed)
    }
}
