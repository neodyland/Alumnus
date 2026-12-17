use std::{collections::HashMap, sync::Arc};

use crate::crypto;

use alumnus_sync_protocol::{Document, EntityKey, EntityKind, Mutation};
use argon2::{Algorithm, Argon2, Params, Version};
use aws_lc_rs::{
    aead::AES_256_GCM,
    rand::{SecureRandom, SystemRandom},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    cloud::{Authorization, Status},
    credentials::{SecretStore, SystemSecretStore},
    keychain::KeyEntry,
    replica::{Replica, Resolution},
    store::Store,
};

pub(crate) mod telnet;
pub use telnet::{TelnetLogin, TelnetTransfer};

const SERVICE: &str = "Alumnus private vault";
const LOCAL: &str = "local:private-vault";
const LOCAL_KEY_ID: &str = "wrapping-key-id";
const CHECK: &str = "Alumnus personal vault recovery key v1";
const PASSPHRASE_HEADER: &[u8] = b"alumnus-vault-argon2id-v1\0";
const SALT_LENGTH: usize = 16;
pub const MIN_RECOVERY_PASSPHRASE_LENGTH: usize = 15;
const MAX_PASSPHRASE_BYTES: usize = 1024;

pub(crate) fn forget_personal_key(secrets: &dyn SecretStore, scope: &str) -> keyring::Result<()> {
    secrets.remove(SERVICE, scope)
}

#[derive(Clone, Copy)]
pub enum RecoveryMode {
    Unlock,
    SetGeneratedKey,
    SetPassphrase,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The private vault could not be read or updated")]
    Database(#[from] sqlx::Error),
    #[error("The private vault sync failed")]
    Replica(#[from] crate::replica::Error),
    #[error("The saved vault key is unavailable")]
    Keyring(#[from] keyring::Error),
    #[error("The key store task failed")]
    Task(#[from] tokio::task::JoinError),
    #[error("The vault could not be encrypted or unlocked")]
    Encryption,
    #[error("The encrypted record is invalid")]
    Record(#[from] serde_json::Error),
    #[error("Connect to the server to verify the recovery key")]
    Offline,
    #[error("This vault already has a recovery secret")]
    AlreadyConfigured,
    #[error("This vault does not have a recovery secret yet")]
    SetupRequired,
    #[error("The recovery passphrase does not meet the length requirements")]
    InvalidPassphrase,
    #[error("This credential changed on another device")]
    Conflict,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub label: String,
    pub username: String,
    pub password: Option<Zeroizing<String>>,
    pub key: Option<Uuid>,
    pub links: Vec<IdentityLink>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityLink {
    pub association: String,
    pub label: String,
    pub fingerprint: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Credential {
    Verification {
        check: String,
    },
    Identity(Identity),
    Telnet {
        association: String,
        login: TelnetLogin,
    },
    Key {
        entry: KeyEntry,
        secret: Zeroizing<String>,
        passphrase: Option<Zeroizing<String>>,
    },
}

pub struct Record {
    pub document: Document,
    pub value: Credential,
}

#[derive(Clone)]
pub struct PrivateVault {
    scope: String,
    backend: Backend,
    secrets: Arc<dyn SecretStore>,
}

pub struct IdentityLinkEdit {
    vault: PrivateVault,
    previous: Document,
    updated: Document,
}

impl IdentityLinkEdit {
    pub fn into_documents(self) -> (Document, Document) {
        (self.previous, self.updated)
    }

    pub(crate) async fn rebind_associations(
        &mut self,
        associations: &HashMap<String, String>,
    ) -> Result<(), Error> {
        let key = self.vault.key(false).await?.ok_or(Error::Encryption)?;
        let Credential::Identity(mut identity) = self.vault.open(&self.updated, &key)? else {
            return Err(Error::Encryption);
        };
        let mut changed = false;
        for link in &mut identity.links {
            if let Some(association) = associations.get(&link.association) {
                link.association.clone_from(association);
                changed = true;
            }
        }
        if changed {
            let updated =
                self.vault
                    .seal(self.updated.key().id, &Credential::Identity(identity), &key)?;
            updated.validate().map_err(crate::replica::Error::from)?;
            self.updated = updated;
        }
        Ok(())
    }

    pub(crate) async fn apply(&self, tx: &mut sqlx::SqliteConnection) -> Result<(), Error> {
        match &self.vault.backend {
            Backend::Local(_) => {
                let result = sqlx::query(
                    "UPDATE replicas SET state = ?
                     WHERE server = ? AND issuer = ? AND subject = ? AND state = ?",
                )
                .bind(Json(&self.updated))
                .bind(LOCAL)
                .bind(SERVICE)
                .bind(self.previous.key().id.to_string())
                .bind(Json(&self.previous))
                .execute(tx)
                .await?;
                if result.rows_affected() != 1 {
                    return Err(Error::Conflict);
                }
            }
            Backend::Personal(replica) => {
                replica
                    .edit_credential_in(tx, &self.previous, &self.updated)
                    .await?
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
enum Backend {
    Local(Store),
    Personal(Arc<Replica>),
}

impl PrivateVault {
    pub async fn prepare_identity_link_edit(
        &self,
        previous: Document,
        identity: Identity,
    ) -> Result<IdentityLinkEdit, Error> {
        let id = previous.key().id;
        let key = self.key(false).await?.ok_or(Error::Encryption)?;
        let updated = self.seal(id, &Credential::Identity(identity), &key)?;
        updated.validate().map_err(crate::replica::Error::from)?;
        Ok(IdentityLinkEdit {
            vault: self.clone(),
            previous,
            updated,
        })
    }
    pub fn local(store: Store) -> Self {
        Self {
            scope: LOCAL.into(),
            backend: Backend::Local(store),
            secrets: Arc::new(SystemSecretStore),
        }
    }

    pub fn personal(scope: String, replica: Arc<Replica>) -> Self {
        Self {
            scope,
            backend: Backend::Personal(replica),
            secrets: Arc::new(SystemSecretStore),
        }
    }

    #[cfg(feature = "test-support")]
    pub fn with_ephemeral_keyring(self) -> Self {
        self.with_ephemeral_keyring_key(None)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_ephemeral_keyring_key(mut self, key: Option<[u8; 32]>) -> Self {
        struct Ephemeral(std::sync::Mutex<Option<Zeroizing<Vec<u8>>>>);
        impl SecretStore for Ephemeral {
            fn read(&self, _: &str, _: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
                self.0
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or(keyring::Error::NoEntry)
            }
            fn write(&self, _: &str, _: &str, key: &[u8]) -> keyring::Result<()> {
                *self.0.lock().unwrap() = Some(Zeroizing::new(key.to_vec()));
                Ok(())
            }
            fn remove(&self, _: &str, _: &str) -> keyring::Result<()> {
                self.0.lock().unwrap().take();
                Ok(())
            }
        }
        self.secrets = Arc::new(Ephemeral(std::sync::Mutex::new(
            key.map(|key| Zeroizing::new(key.to_vec())),
        )));
        self
    }

    pub fn recovery_code() -> Result<Zeroizing<String>, Error> {
        let key = random_key()?;
        Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(&*key)))
    }

    pub async fn keys_ready(&self) -> Result<bool, Error> {
        Ok(self.key(false).await?.is_some())
    }

    pub async fn unlock(
        &self,
        secret: Zeroizing<String>,
        authorization: &mut Authorization,
        mode: RecoveryMode,
    ) -> Result<(), Error> {
        let Backend::Personal(replica) = &self.backend else {
            return Err(Error::Encryption);
        };
        if matches!(mode, RecoveryMode::SetPassphrase) && !valid_recovery_passphrase(&secret) {
            return Err(Error::InvalidPassphrase);
        }
        if !matches!(
            authorization
                .sync_replica(replica, false, &tokio_util::sync::CancellationToken::new())
                .await,
            Status::Synced | Status::CredentialStorage
        ) {
            return Err(Error::Offline);
        }
        let verifier_key = credential_key(Uuid::nil());
        let existing = replica.remote_document(verifier_key).await?;
        let key = if let Some(verifier) = existing {
            match self.verify_recovery(&verifier, secret).await {
                Err(Error::Encryption) if !matches!(mode, RecoveryMode::Unlock) => {
                    return Err(Error::AlreadyConfigured);
                }
                result => result?,
            }
        } else {
            let salt = match mode {
                RecoveryMode::Unlock => return Err(Error::SetupRequired),
                RecoveryMode::SetGeneratedKey => None,
                RecoveryMode::SetPassphrase => {
                    let mut salt = [0; SALT_LENGTH];
                    SystemRandom::new()
                        .fill(&mut salt)
                        .map_err(|_| Error::Encryption)?;
                    Some(salt)
                }
            };
            let key = recovery_key(secret, salt).await?;
            let document = self.seal_verifier(&key, salt)?;
            replica.edit(Mutation::put(document.clone())).await?;
            if !authorization.flush_vault(replica).await {
                return Err(Error::Offline);
            }
            if replica
                .sync_issues()
                .await?
                .iter()
                .any(|issue| issue.local.key() == verifier_key)
            {
                replica.resolve(verifier_key, Resolution::UseCloud).await?;
            }
            if replica.remote_document(verifier_key).await?.as_ref() != Some(&document) {
                return Err(Error::AlreadyConfigured);
            }
            key
        };
        let (secrets, scope) = (self.secrets.clone(), self.scope.clone());
        tokio::task::spawn_blocking(move || secrets.write(SERVICE, &scope, &key)).await??;
        Ok(())
    }

    fn seal_verifier(
        &self,
        key: &[u8],
        salt: Option<[u8; SALT_LENGTH]>,
    ) -> Result<Document, Error> {
        let mut sealed = self.seal_bytes(
            Uuid::nil(),
            &Credential::Verification {
                check: CHECK.into(),
            },
            key,
        )?;
        if let Some(salt) = salt {
            let mut envelope = Vec::from(PASSPHRASE_HEADER);
            envelope.extend_from_slice(&salt);
            envelope.append(&mut sealed);
            sealed = envelope;
        }
        Ok(Document::Credential {
            id: Uuid::nil(),
            sealed: URL_SAFE_NO_PAD.encode(sealed),
        })
    }

    async fn verify_recovery(
        &self,
        verifier: &Document,
        secret: Zeroizing<String>,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let Document::Credential { id, sealed } = verifier else {
            return Err(Error::Encryption);
        };
        let mut bytes = decode(sealed)?;
        let (salt, encrypted) = if bytes.starts_with(PASSPHRASE_HEADER) {
            let payload = &mut bytes[PASSPHRASE_HEADER.len()..];
            let (salt, encrypted) = payload
                .split_at_mut_checked(SALT_LENGTH)
                .ok_or(Error::Encryption)?;
            (
                Some(<[u8; SALT_LENGTH]>::try_from(&*salt).map_err(|_| Error::Encryption)?),
                encrypted,
            )
        } else {
            (None, bytes.as_mut_slice())
        };
        let key = recovery_key(secret, salt).await?;
        if !matches!(self.open_bytes(*id, encrypted, &key)?, Credential::Verification { check } if check == CHECK)
        {
            return Err(Error::Encryption);
        }
        Ok(key)
    }

    pub async fn records(&self) -> Result<Vec<Record>, Error> {
        let documents = self.documents().await?;
        if documents.iter().all(|doc| doc.key().id.is_nil()) {
            return Ok(Vec::new());
        }
        let key = self.key(false).await?.ok_or(Error::Encryption)?;
        documents
            .into_iter()
            .filter(|document| !document.key().id.is_nil())
            .map(|document| {
                let value = self.open(&document, &key)?;
                Ok(Record { document, value })
            })
            .collect()
    }

    pub async fn read(&self, document: &Document) -> Result<Credential, Error> {
        let key = self.key(false).await?.ok_or(Error::Encryption)?;
        self.open(document, &key)
    }

    async fn copy_in(&self, id: Uuid, value: &Credential) -> Result<Document, Error> {
        if let Some(document) = self
            .documents()
            .await?
            .into_iter()
            .find(|doc| doc.key().id == id)
        {
            if self.read(&document).await? == *value {
                return Ok(document);
            }
            return Err(Error::Conflict);
        }
        self.save(id, value, None).await
    }

    pub async fn copy_for_move(
        &self,
        id: Uuid,
        value: &Credential,
        authorization: Option<&tokio::sync::Mutex<Authorization>>,
    ) -> Result<Document, Error> {
        if matches!(self.backend, Backend::Personal(_)) && authorization.is_none() {
            return Err(Error::Offline);
        }
        let document = self.copy_in(id, value).await?;
        if let Some(authorization) = authorization {
            self.confirmed(&document, &mut *authorization.lock().await)
                .await?;
        }
        Ok(document)
    }

    pub async fn confirmed(
        &self,
        document: &Document,
        authorization: &mut Authorization,
    ) -> Result<(), Error> {
        let Backend::Personal(replica) = &self.backend else {
            return Ok(());
        };
        if !authorization.flush_vault(replica).await {
            return Err(Error::Offline);
        }
        if replica.remote_document(document.key()).await?.as_ref() != Some(document) {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    pub async fn save(
        &self,
        id: Uuid,
        value: &Credential,
        previous: Option<Document>,
    ) -> Result<Document, Error> {
        if id.is_nil()
            || previous
                .as_ref()
                .is_some_and(|previous| previous.key() != credential_key(id))
        {
            return Err(Error::Encryption);
        }
        let key = self.key(true).await?.ok_or(Error::Encryption)?;
        let document = self.seal(id, value, &key)?;
        document.validate().map_err(crate::replica::Error::from)?;
        match &self.backend {
            Backend::Local(store) => {
                let mut tx = store.begin_write().await?;
                let stored: Option<Json<Document>> = sqlx::query_scalar(
                    "SELECT state FROM replicas WHERE server = ? AND issuer = ? AND subject = ?",
                )
                .bind(LOCAL)
                .bind(SERVICE)
                .bind(id.to_string())
                .fetch_optional(&mut *tx)
                .await?;
                if stored.map(|Json(document)| document) != previous {
                    return Err(Error::Conflict);
                }
                sqlx::query("INSERT INTO replicas VALUES (?, ?, ?, ?) ON CONFLICT(server, issuer, subject) DO UPDATE SET state = excluded.state")
                    .bind(LOCAL).bind(SERVICE).bind(id.to_string()).bind(Json(&document)).execute(&mut *tx).await?;
                tx.commit().await?;
            }
            Backend::Personal(replica) => {
                replica
                    .edit_credential(previous, Mutation::put(document.clone()))
                    .await?;
            }
        }
        Ok(document)
    }

    pub async fn delete(&self, previous: Document) -> Result<(), Error> {
        let key = previous.key();
        if key.kind != EntityKind::Credential || key.id.is_nil() {
            return Err(Error::Encryption);
        }
        match &self.backend {
            Backend::Local(store) => {
                let removed = sqlx::query("DELETE FROM replicas WHERE server = ? AND issuer = ? AND subject = ? AND state = ?")
                    .bind(LOCAL).bind(SERVICE).bind(key.id.to_string()).bind(Json(previous)).execute(&store.pool).await?;
                if removed.rows_affected() != 1 {
                    return Err(Error::Conflict);
                }
            }
            Backend::Personal(replica) => {
                replica
                    .edit_credential(Some(previous), Mutation::Delete { key })
                    .await?;
            }
        }
        Ok(())
    }

    async fn documents(&self) -> Result<Vec<Document>, Error> {
        match &self.backend {
            Backend::Local(store) => {
                let rows: Vec<Json<Document>> = sqlx::query_scalar(
                    "SELECT state FROM replicas WHERE server = ? AND issuer = ? AND subject <> ?",
                )
                .bind(LOCAL)
                .bind(SERVICE)
                .bind(LOCAL_KEY_ID)
                .fetch_all(&store.pool)
                .await?;
                Ok(rows.into_iter().map(|Json(document)| document).collect())
            }
            Backend::Personal(replica) => Ok(replica.documents().await?),
        }
    }

    pub(crate) async fn key(
        &self,
        create_local: bool,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        static LOCAL_KEY: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let scope = if let Backend::Local(store) = &self.backend {
            if create_local {
                sqlx::query("INSERT INTO replicas VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING")
                    .bind(LOCAL)
                    .bind(SERVICE)
                    .bind(LOCAL_KEY_ID)
                    .bind(Json(Uuid::new_v4().to_string()))
                    .execute(&store.pool)
                    .await?;
            }
            let local_id: Option<Json<String>> = sqlx::query_scalar(
                "SELECT state FROM replicas WHERE server = ? AND issuer = ? AND subject = ?",
            )
            .bind(LOCAL)
            .bind(SERVICE)
            .bind(LOCAL_KEY_ID)
            .fetch_optional(&store.pool)
            .await?;
            let Some(Json(id)) = local_id else {
                return Ok(None);
            };
            format!("{LOCAL}/{id}")
        } else {
            self.scope.clone()
        };
        let secrets = self.secrets.clone();
        let create = create_local && matches!(self.backend, Backend::Local(_));
        tokio::task::spawn_blocking(move || {
            let _guard = LOCAL_KEY.lock().map_err(|_| Error::Encryption)?;
            match secrets.read(SERVICE, &scope) {
                Ok(key) => Ok(Some(key)),
                Err(keyring::Error::NoEntry) if create => {
                    let key = random_key()?;
                    secrets.write(SERVICE, &scope, &key)?;
                    Ok(Some(key))
                }
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(error) => Err(error.into()),
            }
        })
        .await?
    }

    pub(crate) fn seal(&self, id: Uuid, value: &Credential, key: &[u8]) -> Result<Document, Error> {
        Ok(Document::Credential {
            id,
            sealed: URL_SAFE_NO_PAD.encode(self.seal_bytes(id, value, key)?),
        })
    }

    fn seal_bytes(&self, id: Uuid, value: &Credential, key: &[u8]) -> Result<Vec<u8>, Error> {
        let nonce = crypto::random().map_err(|_| Error::Encryption)?;
        let key = self.credential_cipher_key(key)?;
        Ok(crypto::seal_framed(
            &*key,
            nonce,
            self.aad(id),
            crypto::serialize(value)?,
        )?)
    }

    pub(crate) fn open(&self, document: &Document, key: &[u8]) -> Result<Credential, Error> {
        let Document::Credential { id, sealed } = document else {
            return Err(Error::Encryption);
        };
        self.open_bytes(*id, &mut decode(sealed)?, key)
    }

    fn open_bytes(&self, id: Uuid, bytes: &mut [u8], key: &[u8]) -> Result<Credential, Error> {
        let key = self.credential_cipher_key(key)?;
        Ok(crypto::decode_framed(&*key, self.aad(id), bytes)?)
    }

    fn credential_cipher_key(&self, master: &[u8]) -> Result<crypto::Key, Error> {
        crypto::derive(
            master,
            b"alumnus private credential key v2",
            self.scope.as_bytes(),
        )
        .map_err(|_| Error::Encryption)
    }

    fn aad(&self, id: Uuid) -> String {
        format!("alumnus/private-vault/v2/{}/{id}", self.scope)
    }
}

fn credential_key(id: Uuid) -> EntityKey {
    EntityKey {
        kind: EntityKind::Credential,
        id,
    }
}

pub fn valid_recovery_passphrase(secret: &str) -> bool {
    secret.len() <= MAX_PASSPHRASE_BYTES
        && !secret.trim().is_empty()
        && secret.chars().count() >= MIN_RECOVERY_PASSPHRASE_LENGTH
}

async fn recovery_key(
    secret: Zeroizing<String>,
    salt: Option<[u8; SALT_LENGTH]>,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let Some(salt) = salt else {
        let key = decode(secret.trim())?;
        return (key.len() == AES_256_GCM.key_len())
            .then_some(key)
            .ok_or(Error::Encryption);
    };
    if !valid_recovery_passphrase(&secret) {
        return Err(Error::Encryption);
    }
    tokio::task::spawn_blocking(move || {
        // These parameters belong to the versioned verifier envelope.
        let params = Params::new(64 * 1024, 3, 1, Some(AES_256_GCM.key_len()))
            .map_err(|_| Error::Encryption)?;
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let mut key = Zeroizing::new(vec![0; AES_256_GCM.key_len()]);
        argon2
            .hash_password_into(secret.as_bytes(), &salt, &mut key)
            .map_err(|_| Error::Encryption)?;
        Ok(key)
    })
    .await?
}

fn decode(value: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
    URL_SAFE_NO_PAD
        .decode(value)
        .map(Zeroizing::new)
        .map_err(|_| Error::Encryption)
}

fn random_key() -> Result<Zeroizing<Vec<u8>>, Error> {
    crypto::random_key().map_err(|_| Error::Encryption)
}

impl From<crypto::Error> for Error {
    fn from(error: crypto::Error) -> Self {
        match error {
            crypto::Error::Crypto => Self::Encryption,
            crypto::Error::Json(error) => error.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn generated_recovery_code_unlocks_a_sealed_verifier() {
        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let vault = PrivateVault::local(store);
        let key = [42; 32];
        let verifier = vault.seal_verifier(&key, None).unwrap();
        let code = Zeroizing::new(URL_SAFE_NO_PAD.encode(key));
        assert_eq!(
            vault
                .verify_recovery(&verifier, code)
                .await
                .unwrap()
                .as_slice(),
            key
        );
    }

    #[tokio::test]
    async fn identity_ciphertext_requires_the_recovery_key_and_original_scope_and_id() {
        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let vault = PrivateVault::local(store.clone());
        let second_device = PrivateVault::local(store);
        let key = random_key().unwrap();
        let id = Uuid::new_v4();
        let identity = Credential::Identity(Identity {
            label: "Deployment".into(),
            username: "ops".into(),
            password: Some(Zeroizing::new("fixture-password".into())),
            key: Some(Uuid::new_v4()),
            links: vec![IdentityLink {
                association: "profile-binding".into(),
                label: "Web server".into(),
                fingerprint: Some("SHA256:fixture".into()),
            }],
        });
        let document = vault.seal(id, &identity, &key).unwrap();
        assert!(second_device.open(&document, &key).unwrap() == identity);
        assert!(
            second_device
                .open(&document, &random_key().unwrap())
                .is_err()
        );
        let other_vault = PrivateVault {
            scope: "different-account".into(),
            ..vault.clone()
        };
        assert!(other_vault.open(&document, &key).is_err());
        let Document::Credential { sealed, .. } = document else {
            unreachable!()
        };
        assert!(!sealed.contains("fixture-password"));
        assert!(
            vault
                .open(
                    &Document::Credential {
                        id: Uuid::new_v4(),
                        sealed
                    },
                    &key
                )
                .is_err()
        );
    }
}
