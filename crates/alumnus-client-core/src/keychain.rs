use std::{io, path::Path, sync::Arc};

use crate::{
    credentials::{SecretStore, SystemSecretStore},
    crypto, file_import, keys,
    store::Store,
};
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, types::Json};
use uuid::Uuid;
use zeroize::Zeroizing;

const SERVICE: &str = "Alumnus SSH key encryption";
const MAX_KEY_SIZE: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
    #[error(transparent)]
    WebAuthn(#[from] crate::ssh::webauthn::Error),
    #[cfg(all(target_os = "macos", feature = "touch-id"))]
    #[error(transparent)]
    TouchId(#[from] crate::ssh::touch_id::Error),
    #[error("Key file access failed")]
    File(#[from] io::Error),
    #[error("Invalid keychain record")]
    Record(#[from] serde_json::Error),
    #[error("Keychain database access failed")]
    Database(#[from] sqlx::Error),
    #[error("Keychain task failed")]
    Task(#[from] tokio::task::JoinError),
    #[error("System credential storage is unavailable")]
    Credential(#[from] keyring::Error),
    #[error("The key could not be encrypted or decrypted")]
    Encryption,
    #[error("The key changed while it was being saved.")]
    Conflict,
    #[error("Invalid private key")]
    InvalidKey,
    #[error("A passphrase is required")]
    MissingPassphrase,
    #[error(transparent)]
    PrivateVault(#[from] crate::private_vault::Error),
}

#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyEntry {
    pub id: Uuid,
    pub label: String,
    pub algorithm: String,
    pub public_key: String,
    pub fingerprint: String,
    pub passphrase_saved: bool,
}

pub(crate) const WINDOWS_HELLO_ALGORITHM: &str = "windows-hello";
pub(crate) const TOUCH_ID_ALGORITHM: &str = "touch-id";

impl KeyEntry {
    pub fn is_windows_hello(&self) -> bool {
        self.algorithm == WINDOWS_HELLO_ALGORITHM
    }

    pub fn is_touch_id(&self) -> bool {
        self.algorithm == TOUCH_ID_ALGORITHM
    }

    pub fn is_biometric(&self) -> bool {
        self.is_windows_hello() || self.is_touch_id()
    }

    pub fn algorithm_label(&self) -> &str {
        match self.algorithm.as_str() {
            "ssh-ed25519" => "ED25519",
            "ssh-rsa" => "RSA",
            "ecdsa-sha2-nistp256" => "ECDSA P-256",
            WINDOWS_HELLO_ALGORITHM | TOUCH_ID_ALGORITHM => "ECDSA P-256",
            "sk-ecdsa-sha2-nistp256@openssh.com" => "FIDO2 ECDSA P-256",
            "ecdsa-sha2-nistp384" => "ECDSA P-384",
            "ecdsa-sha2-nistp521" => "ECDSA P-521",
            "ssh-mldsa44-ed25519" => keys::MlDsaParameterSet::MlDsa44Ed25519.label(),
            "ssh-mldsa87-p384" => keys::MlDsaParameterSet::MlDsa87P384.label(),
            other => other,
        }
    }
}

pub struct KeyUpdate {
    pub existing: Option<Uuid>,
    pub label: String,
    pub secret: Option<Zeroizing<String>>,
    pub passphrase: Option<Zeroizing<String>>,
    pub remember_passphrase: bool,
    pub comment: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct KeyMaterial {
    pub secret: Zeroizing<String>,
    pub passphrase: Option<Zeroizing<String>>,
}

struct Record {
    entry: KeyEntry,
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
    wrapping_key: Option<String>,
}

impl Record {
    fn wrapping_key_id(&self) -> String {
        self.wrapping_key
            .clone()
            .unwrap_or_else(|| self.entry.id.to_string())
    }
}

#[derive(Deserialize, Serialize)]
struct Plaintext<T> {
    secret: T,
    passphrase: Option<T>,
}

#[derive(Clone)]
pub struct Vault {
    store: Store,
    secrets: Arc<dyn SecretStore>,
}

impl Vault {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            secrets: Arc::new(SystemSecretStore),
        }
    }

    pub async fn entries(&self) -> Result<Vec<KeyEntry>, Error> {
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT id, metadata FROM ssh_keys")
            .fetch_all(&self.store.pool)
            .await?;
        let mut entries = Vec::with_capacity(rows.len());
        for (id, metadata) in rows {
            match serde_json::from_str::<KeyEntry>(&metadata) {
                Ok(entry) if id == entry.id.to_string() => entries.push(entry),
                _ => tracing::warn!("Skipping an invalid keychain record"),
            }
        }
        sort(&mut entries);
        Ok(entries)
    }

    pub async fn save(&self, update: KeyUpdate) -> Result<KeyEntry, Error> {
        let secrets = self.secrets.clone();
        if let Some(id) = update.existing {
            let previous = {
                let mut connection = self.store.pool.acquire().await?;
                read(&mut connection, id).await?
            };
            let previous_nonce = previous.nonce;
            let record = tokio::task::spawn_blocking(move || {
                update_record(secrets.as_ref(), id, update, previous)
            })
            .await??;
            let saved = sqlx::query(
                "UPDATE ssh_keys SET metadata = ?, nonce = ?, ciphertext = ? WHERE id = ? AND nonce = ?"
            )
            .bind(Json(&record.entry))
            .bind(record.nonce.as_slice())
            .bind(&record.ciphertext)
            .bind(id.to_string())
            .bind(previous_nonce.as_slice())
            .execute(&self.store.pool)
            .await?;
            if saved.rows_affected() == 0 {
                return Err(Error::Conflict);
            }
            return Ok(record.entry);
        }
        let id = Uuid::new_v4();
        let (entry, material) =
            tokio::task::spawn_blocking(move || prepare_update(id, update, None)).await??;
        let vault = self.clone();
        tokio::spawn(async move {
            if vault.insert(entry.clone(), material).await? {
                Ok(entry)
            } else {
                Err(Error::Conflict)
            }
        })
        .await?
    }

    pub async fn import_material(
        &self,
        entry: KeyEntry,
        material: KeyMaterial,
    ) -> Result<KeyEntry, Error> {
        let vault = self.clone();
        // The insertion and its keyring cleanup must finish even if the caller is dropped.
        tokio::spawn(async move { vault.import(entry, material).await }).await?
    }

    async fn import(&self, entry: KeyEntry, material: KeyMaterial) -> Result<KeyEntry, Error> {
        let present: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM ssh_keys WHERE id = ?)")
                .bind(entry.id.to_string())
                .fetch_one(&self.store.pool)
                .await?;
        if !present && self.insert(entry.clone(), material.clone()).await? {
            return Ok(entry);
        }
        let (existing_entry, existing_material) = self.named_material(entry.id).await?;
        if existing_entry == entry && existing_material == material {
            Ok(entry)
        } else {
            Err(Error::Conflict)
        }
    }

    async fn insert(&self, entry: KeyEntry, material: KeyMaterial) -> Result<bool, Error> {
        // Concurrent imports of the same UUID must never write or remove each other's key.
        let wrapping_key = format!("wrapping:{}", Uuid::new_v4());
        let secrets = self.secrets.clone();
        let key_id = wrapping_key.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let key = crypto::random_key().map_err(|_| Error::Encryption)?;
            let record = encrypt(entry, material, &key)?;
            secrets.write(SERVICE, &key_id, &key)?;
            Ok::<_, Error>(record)
        })
        .await;
        let record = match prepared {
            Ok(Ok(record)) => record,
            Ok(Err(error)) => {
                self.remove_wrapping_key(wrapping_key).await;
                return Err(error);
            }
            Err(error) => {
                self.remove_wrapping_key(wrapping_key).await;
                return Err(error.into());
            }
        };
        let result = sqlx::query(
            "INSERT INTO ssh_keys (id, metadata, nonce, ciphertext, wrapping_key)
             VALUES (?, ?, ?, ?, ?) ON CONFLICT(id) DO NOTHING",
        )
        .bind(record.entry.id.to_string())
        .bind(Json(&record.entry))
        .bind(record.nonce.as_slice())
        .bind(&record.ciphertext)
        .bind(&wrapping_key)
        .execute(&self.store.pool)
        .await;
        if !result
            .as_ref()
            .is_ok_and(|result| result.rows_affected() == 1)
        {
            self.remove_wrapping_key(wrapping_key).await;
        }
        Ok(result?.rows_affected() == 1)
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), Error> {
        let vault = self.clone();
        tokio::spawn(async move {
            let id = id.to_string();
            let deleted: Option<String> = sqlx::query_scalar(
                "DELETE FROM ssh_keys WHERE id = ? RETURNING coalesce(wrapping_key, id)",
            )
            .bind(id)
            .fetch_optional(&vault.store.pool)
            .await?;
            if let Some(key) = deleted {
                vault.remove_wrapping_key(key).await;
            }
            Ok(())
        })
        .await?
    }

    async fn remove_wrapping_key(&self, id: String) {
        let secrets = self.secrets.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || secrets.remove(SERVICE, &id)).await,
            Ok(Ok(()))
        ) {
            tracing::warn!("Could not remove an unused SSH wrapping key");
        }
    }

    pub async fn named_material(&self, id: Uuid) -> Result<(KeyEntry, KeyMaterial), Error> {
        let mut connection = self.store.pool.acquire().await?;
        let record = read(&mut connection, id).await?;
        drop(connection);
        let secrets = self.secrets.clone();
        tokio::task::spawn_blocking(move || {
            let key = secrets.read(SERVICE, &record.wrapping_key_id())?;
            let material = decrypt(&record, &key)?;
            Ok::<_, Error>((record.entry, material))
        })
        .await?
    }
}

async fn read(connection: &mut SqliteConnection, id: Uuid) -> Result<Record, Error> {
    let (Json(entry), nonce, ciphertext, wrapping_key): (
        Json<KeyEntry>,
        Vec<u8>,
        Vec<u8>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT metadata, nonce, ciphertext, wrapping_key FROM ssh_keys WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_one(connection)
    .await?;
    if entry.id != id {
        return Err(Error::Encryption);
    }
    Ok(Record {
        entry,
        nonce: nonce.try_into().map_err(|_| Error::Encryption)?,
        ciphertext,
        wrapping_key,
    })
}

fn update_record(
    secrets: &dyn SecretStore,
    id: Uuid,
    update: KeyUpdate,
    previous: Record,
) -> Result<Record, Error> {
    let key = secrets.read(SERVICE, &previous.wrapping_key_id())?;
    let material = if update.secret.is_none() {
        Some(decrypt(&previous, &key)?)
    } else {
        None
    };
    let (entry, material) = prepare_update(id, update, Some((previous.entry, material)))?;
    encrypt(entry, material, &key)
}

fn encrypt(entry: KeyEntry, material: KeyMaterial, key: &[u8]) -> Result<Record, Error> {
    let nonce = crypto::random().map_err(|_| Error::Encryption)?;
    let plaintext = crypto::serialize(&Plaintext {
        secret: material.secret.as_str(),
        passphrase: material.passphrase.as_deref().map(String::as_str),
    })?;
    let ciphertext = crypto::seal(key, nonce, serde_json::to_vec(&entry)?, plaintext)?;
    Ok(Record {
        entry,
        nonce,
        ciphertext,
        wrapping_key: None,
    })
}

fn decrypt(record: &Record, key: &[u8]) -> Result<KeyMaterial, Error> {
    let mut bytes = Zeroizing::new(record.ciphertext.clone());
    let Plaintext { secret, passphrase } = crypto::decode::<Plaintext<Zeroizing<String>>>(
        key,
        &record.nonce,
        serde_json::to_vec(&record.entry)?,
        &mut bytes,
    )?;
    if passphrase.is_some() != record.entry.passphrase_saved {
        return Err(Error::Encryption);
    }
    Ok(KeyMaterial { secret, passphrase })
}

pub fn prepare_update(
    id: Uuid,
    update: KeyUpdate,
    mut previous: Option<(KeyEntry, Option<KeyMaterial>)>,
) -> Result<(KeyEntry, KeyMaterial), Error> {
    let replacing = update.secret.is_some();
    let mut material = match (update.secret, previous.as_ref()) {
        (Some(secret), _) => KeyMaterial {
            secret,
            passphrase: None,
        },
        (None, Some(_)) => previous
            .as_mut()
            .ok_or(Error::InvalidKey)?
            .1
            .take()
            .ok_or(Error::InvalidKey)?,
        _ => return Err(Error::InvalidKey),
    };
    if material.secret.len() > MAX_KEY_SIZE {
        return Err(Error::InvalidKey);
    }
    let passphrase = update.passphrase.or(material.passphrase.take());
    let info = if replacing || passphrase.is_some() {
        keys::describe(&material.secret, passphrase.as_deref().map(String::as_str))
            .map_err(|_| Error::InvalidKey)?
    } else {
        let entry = &previous.as_ref().ok_or(Error::InvalidKey)?.0;
        keys::KeyInfo {
            algorithm: entry.algorithm.clone(),
            public_key: entry.public_key.clone(),
            fingerprint: entry.fingerprint.clone(),
        }
    };
    if update.remember_passphrase && passphrase.is_none() {
        return Err(Error::MissingPassphrase);
    }
    material.passphrase = passphrase.filter(|_| update.remember_passphrase);
    let mut entry = KeyEntry {
        id,
        label: update.label,
        algorithm: info.algorithm,
        public_key: info.public_key,
        fingerprint: info.fingerprint,
        passphrase_saved: material.passphrase.is_some(),
    };
    if let Some(comment) = update.comment {
        entry.public_key = with_comment(&entry.public_key, &comment);
    }
    Ok((entry, material))
}

pub fn public_comment(public: &str) -> &str {
    public.splitn(3, ' ').nth(2).unwrap_or("")
}

fn with_comment(public: &str, comment: &str) -> String {
    let mut public = public.split(' ').take(2).collect::<Vec<_>>().join(" ");
    let comment = comment.trim();
    if !comment.is_empty() {
        public.push(' ');
        public.push_str(comment);
    }
    public
}

pub fn sort(keys: &mut [KeyEntry]) {
    keys.sort_by_cached_key(|key| (key.label.to_lowercase(), key.id));
}

impl From<crypto::Error> for Error {
    fn from(error: crypto::Error) -> Self {
        match error {
            crypto::Error::Crypto => Self::Encryption,
            crypto::Error::Json(error) => Self::Record(error),
        }
    }
}

pub fn read_import(path: &Path) -> Result<Zeroizing<String>, Error> {
    let bytes = file_import::read(path, MAX_KEY_SIZE).map_err(|error| match error {
        file_import::Error::Io(error) => Error::File(error),
        file_import::Error::NotFile | file_import::Error::TooLarge => Error::InvalidKey,
    })?;
    let text = std::str::from_utf8(&bytes).map_err(|_| Error::InvalidKey)?;
    Ok(Zeroizing::new(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use std::{
        collections::HashMap,
        sync::{Mutex, mpsc},
        time::Duration,
    };
    use tokio::{sync::Notify, time::timeout};

    #[test]
    fn biometric_key_entries_report_algorithm_and_kind() {
        let entry = |algorithm: &str| KeyEntry {
            id: Uuid::from_u128(1),
            label: "Biometric".into(),
            algorithm: algorithm.into(),
            public_key: "ecdsa-sha2-nistp256 AAAA".into(),
            fingerprint: "SHA256:fixture".into(),
            passphrase_saved: false,
        };
        let hello = entry(WINDOWS_HELLO_ALGORITHM);
        assert!(hello.is_windows_hello());
        assert!(!hello.is_touch_id());
        assert!(hello.is_biometric());
        assert_eq!(hello.algorithm_label(), "ECDSA P-256");

        let touch_id = entry(TOUCH_ID_ALGORITHM);
        assert!(!touch_id.is_windows_hello());
        assert!(touch_id.is_touch_id());
        assert!(touch_id.is_biometric());
        assert_eq!(touch_id.algorithm_label(), "ECDSA P-256");

        let regular = entry("ssh-ed25519");
        assert!(!regular.is_biometric());
    }

    #[test]
    fn reads_a_local_key_record_written_with_ring() {
        let record = Record {
            entry: KeyEntry {
                id: Uuid::from_u128(1),
                label: "Fixture".into(),
                algorithm: "ssh-ed25519".into(),
                public_key: "fixture-public-key".into(),
                fingerprint: "SHA256:fixture".into(),
                passphrase_saved: true,
            },
            nonce: [132, 159, 4, 8, 203, 243, 141, 162, 72, 230, 154, 199],
            wrapping_key: None,
            ciphertext: URL_SAFE_NO_PAD
                .decode(concat!(
                    "vx9JBbEZ-IQEOCG-xDgKpEcgQUEQIek801P5pL2mY8XkKBCky1I0dZQK42V0zZyh",
                    "WrOkVQvxc6l1jddZ0lO-lkSQZJWE8vFtPseJhRAz-Ad0bw",
                ))
                .unwrap(),
        };
        let material = decrypt(&record, &[42; 32]).unwrap();
        assert_eq!(material.secret.as_str(), "fixture-private-key");
        assert_eq!(
            material.passphrase.as_deref().map(String::as_str),
            Some("fixture-passphrase")
        );
    }

    #[derive(Default)]
    struct TestSecrets {
        keys: Mutex<HashMap<String, Zeroizing<Vec<u8>>>>,
        reached: Notify,
        pause_next_write: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl SecretStore for TestSecrets {
        fn read(&self, _: &str, id: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
            self.keys
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .ok_or(keyring::Error::NoEntry)
        }

        fn write(&self, _: &str, id: &str, value: &[u8]) -> keyring::Result<()> {
            let pause = self.pause_next_write.lock().unwrap().take();
            if let Some(resume) = pause {
                self.reached.notify_one();
                resume.recv_timeout(Duration::from_secs(15)).unwrap();
            }
            self.keys
                .lock()
                .unwrap()
                .insert(id.to_owned(), Zeroizing::new(value.to_vec()));
            Ok(())
        }

        fn remove(&self, _: &str, id: &str) -> keyring::Result<()> {
            self.keys.lock().unwrap().remove(id);
            Ok(())
        }
    }

    #[tokio::test]
    async fn blocked_import_leaves_database_available_and_preserves_the_winning_key() {
        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let (resume, paused) = mpsc::channel();
        let secrets = Arc::new(TestSecrets {
            pause_next_write: Mutex::new(Some(paused)),
            ..TestSecrets::default()
        });
        let vault = Vault {
            store: store.clone(),
            secrets: secrets.clone(),
        };
        let id = Uuid::new_v4();
        let entry = KeyEntry {
            id,
            label: "Imported".into(),
            algorithm: "ssh-ed25519".into(),
            public_key: "fixture-public-key".into(),
            fingerprint: "SHA256:fixture".into(),
            passphrase_saved: false,
        };
        let material = KeyMaterial {
            secret: Zeroizing::new("fixture-key".into()),
            passphrase: None,
        };
        let first = {
            let vault = vault.clone();
            let entry = entry.clone();
            let material = material.clone();
            tokio::spawn(async move { vault.import_material(entry, material).await })
        };
        let deadline = Duration::from_secs(5);
        timeout(deadline, secrets.reached.notified()).await.unwrap();
        assert!(
            timeout(deadline, store.local_documents())
                .await
                .unwrap()
                .unwrap()
                .is_empty()
        );
        let saved = timeout(
            deadline,
            vault.import_material(entry.clone(), material.clone()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(saved == entry);
        resume.send(()).unwrap();
        assert!(first.await.unwrap().unwrap() == entry);
        assert!(vault.named_material(id).await.unwrap() == (entry, material));
        assert_eq!(secrets.keys.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_key_saved_with_a_legacy_wrapping_key_still_opens_and_deletes() {
        use crate::credentials::local_secrets::tests::{FakeKeychain, local_secrets};

        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let keychain = FakeKeychain::with(&[]);
        let before_update = Vault {
            store: store.clone(),
            secrets: keychain.clone(),
        };
        let secret = keys::generate(keys::KeyGeneration::Ed25519, None).unwrap();
        let saved = before_update
            .save(KeyUpdate {
                existing: None,
                label: "Deploy".into(),
                secret: Some(secret.clone()),
                passphrase: None,
                remember_passphrase: false,
                comment: None,
            })
            .await
            .unwrap();
        let wrapping: String = sqlx::query_scalar("SELECT wrapping_key FROM ssh_keys")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert!(keychain.item(SERVICE, &wrapping).is_some());

        let vault = Vault {
            store: store.clone(),
            secrets: local_secrets(&store, keychain.clone()).await,
        };
        let (entry, material) = vault.named_material(saved.id).await.unwrap();
        assert!(entry == saved);
        assert!(*material.secret == *secret);
        assert_eq!(keychain.item(SERVICE, &wrapping), None);
        let migrated: Vec<(String, String)> =
            sqlx::query_as("SELECT category, id FROM local_secrets")
                .fetch_all(&store.pool)
                .await
                .unwrap();
        assert_eq!(migrated, vec![(SERVICE.to_owned(), wrapping)]);

        vault.delete(saved.id).await.unwrap();
        let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM local_secrets")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(remaining, 0);
    }

    #[tokio::test]
    async fn encrypted_key_round_trips_and_metadata_changes_fail_authentication() {
        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let vault = Vault {
            store: store.clone(),
            secrets: secrets.clone(),
        };
        for generation in [
            keys::KeyGeneration::Ed25519,
            keys::KeyGeneration::MlDsa(keys::MlDsaParameterSet::MlDsa44Ed25519),
            keys::KeyGeneration::MlDsa(keys::MlDsaParameterSet::MlDsa87P384),
        ] {
            let passphrase = Zeroizing::new("test passphrase".to_owned());
            let secret = keys::generate(generation, Some(&passphrase)).unwrap();
            let mut saved = vault
                .save(KeyUpdate {
                    existing: None,
                    label: "Deploy".into(),
                    secret: Some(secret.clone()),
                    passphrase: Some(passphrase.clone()),
                    remember_passphrase: true,
                    comment: None,
                })
                .await
                .unwrap();
            let (entry, actual) = vault.named_material(saved.id).await.unwrap();
            assert!(entry == saved);
            assert!(*actual.secret == *secret);
            assert!(actual.passphrase == Some(passphrase));

            saved.passphrase_saved = false;
            sqlx::query("UPDATE ssh_keys SET metadata = ? WHERE id = ?")
                .bind(Json(&saved))
                .bind(saved.id.to_string())
                .execute(&store.pool)
                .await
                .unwrap();
            assert!(matches!(
                vault.named_material(saved.id).await,
                Err(Error::Encryption)
            ));
            vault.delete(saved.id).await.unwrap();
            assert!(vault.entries().await.unwrap().is_empty());
            assert!(secrets.keys.lock().unwrap().is_empty());
        }
    }
}
