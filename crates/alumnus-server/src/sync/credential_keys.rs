use super::{Digest, Error, Sha256, SyncService};
use alumnus_sync_protocol::CredentialProtocol;
use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use uuid::Uuid;
use zeroize::Zeroizing;

const MAGIC: &[u8] = b"AlumnusTCv2\0";
const HEADER_LEN: usize = MAGIC.len() + 16;

struct Key {
    header: [u8; HEADER_LEN],
    cipher: LessSafeKey,
}

#[derive(Default)]
pub(super) struct Keys(Vec<Key>);

impl SyncService {
    // The first key is the writer. Additional keys are read-only.
    pub(crate) fn with_team_credential_key(mut self, key: &[u8]) -> Result<Self, Error> {
        let mut header = [0; HEADER_LEN];
        header[..MAGIC.len()].copy_from_slice(MAGIC);
        header[MAGIC.len()..].copy_from_slice(&Sha256::digest(key)[..16]);
        if self.credential_keys.0.iter().any(|k| k.header == header) {
            return Err(Error::Invalid("Duplicate Team credential key"));
        }
        let cipher = LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, key).map_err(|_| Error::TeamCredentialEncryption)?,
        );
        self.credential_keys.0.push(Key { header, cipher });
        Ok(self)
    }

    pub(crate) async fn rotate_team_credentials(&self) -> Result<u64, Error> {
        let active = self.credential_keys.active()?;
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
                if data.starts_with(&active.header) {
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

impl Keys {
    fn active(&self) -> Result<&Key, Error> {
        self.0.first().ok_or(Error::TeamCredentialsUnavailable)
    }

    pub(super) fn open(
        &self,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
        revision: Uuid,
        data: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.active()?;
        // Legacy records start with a random nonce and have no authenticated key ID.
        let (header, body) = if data.starts_with(MAGIC) {
            data.split_at_checked(HEADER_LEN)
                .ok_or(Error::TeamCredentialEncryption)?
        } else {
            data.split_at(0)
        };
        let (nonce, payload) = body
            .split_at_checked(12)
            .ok_or(Error::TeamCredentialEncryption)?;
        for key in &self.0 {
            if !header.is_empty() && key.header != header {
                continue;
            }
            let mut buffer = Zeroizing::new(payload.to_vec());
            let nonce = Nonce::try_assume_unique_for_key(nonce)
                .map_err(|_| Error::TeamCredentialEncryption)?;
            if let Ok(plain) = key.cipher.open_in_place(
                nonce,
                credential_aad(vault, host, protocol, revision, header),
                &mut buffer,
            ) {
                let len = plain.len();
                buffer.truncate(len);
                return Ok(buffer);
            }
        }
        Err(Error::TeamCredentialEncryption)
    }

    pub(super) fn seal(
        &self,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
        revision: Uuid,
        mut plaintext: Zeroizing<Vec<u8>>,
    ) -> Result<Vec<u8>, Error> {
        let key = self.active()?;
        let mut nonce = [0; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| Error::TeamCredentialEncryption)?;
        key.cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                credential_aad(vault, host, protocol, revision, &key.header),
                &mut *plaintext,
            )
            .map_err(|_| Error::TeamCredentialEncryption)?;
        Ok([key.header.as_slice(), &nonce, &plaintext].concat())
    }
}

fn credential_aad(
    vault: Uuid,
    host: Uuid,
    protocol: CredentialProtocol,
    revision: Uuid,
    header: &[u8],
) -> Aad<Vec<u8>> {
    Aad::from(
        [
            match protocol {
                CredentialProtocol::Ssh => b"alumnus-team-host-credentials-v1".as_slice(),
                CredentialProtocol::Telnet => b"alumnus-team-telnet-credentials-v1".as_slice(),
            },
            vault.as_bytes(),
            host.as_bytes(),
            revision.as_bytes(),
            header,
        ]
        .concat(),
    )
}

#[tokio::test]
async fn old_records_use_fallback_keys_and_new_headers_are_authenticated() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/test")
        .unwrap();
    let service = SyncService::new(
        pool,
        crate::cursor::CursorCodec::new(&[1; 32], Uuid::new_v4()).unwrap(),
    )
    .with_team_credential_key(&[2; 32])
    .unwrap()
    .with_team_credential_key(&[3; 32])
    .unwrap();
    let keys = service.credential_keys;
    let vault = Uuid::new_v4();
    let host = Uuid::new_v4();
    let revision = Uuid::new_v4();
    for protocol in [CredentialProtocol::Ssh, CredentialProtocol::Telnet] {
        let mut payload = b"example".to_vec();
        keys.0[1]
            .cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key([1; 12]),
                credential_aad(vault, host, protocol, revision, &[]),
                &mut payload,
            )
            .unwrap();
        let old = [&[1; 12][..], &payload].concat();
        let open = |data: &[u8]| keys.open(vault, host, protocol, revision, data);
        let plain = open(&old).unwrap();
        assert_eq!(&**plain, b"example");
        let mut sealed = keys.seal(vault, host, protocol, revision, plain).unwrap();
        assert!(sealed.starts_with(&keys.0[0].header));
        assert_eq!(&**open(&sealed).unwrap(), b"example");
        assert!(open(&sealed[HEADER_LEN..]).is_err());
        assert!(
            keys.open(vault, host, protocol, Uuid::new_v4(), &sealed)
                .is_err()
        );
        sealed[..HEADER_LEN].copy_from_slice(&keys.0[1].header);
        assert!(open(&sealed).is_err());
    }
}
