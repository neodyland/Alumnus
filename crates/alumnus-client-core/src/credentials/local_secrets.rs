use std::sync::{Arc, Mutex, OnceLock};

use sqlx::SqlitePool;
use tokio::runtime::Handle;
use zeroize::Zeroizing;

use super::{SecretStore, SystemKeychain, windows_text};
use crate::{crypto, store::Store};

const MASTER_SERVICE: &str = "Alumnus secrets";
const MASTER_ACCOUNT: &str = "master-key";
const MASTER_LENGTH: usize = 32;
const CIPHER_PURPOSE: &[u8] = b"alumnus local secret key v1";
const AAD_LABEL: &[u8] = b"alumnus/local-secret/v1";

static INSTALLED: OnceLock<LocalSecrets> = OnceLock::new();

/// Keeps this process's secrets in `store`, sealed with the one master key in the OS
/// keychain. Call it from the runtime that opened `store`.
pub fn use_local_secrets(store: &Store) {
    let _ = INSTALLED.set(LocalSecrets::new(
        store.pool.clone(),
        Handle::current(),
        Arc::new(SystemKeychain),
    ));
}

pub(super) fn installed() -> keyring::Result<&'static LocalSecrets> {
    INSTALLED
        .get()
        .ok_or_else(|| keyring::Error::NoStorageAccess("Local storage is not open yet".into()))
}

pub(crate) fn session_output_key(create: bool) -> keyring::Result<crypto::Key> {
    let key = installed()?
        .cipher(create)?
        .ok_or(keyring::Error::NoEntry)?;
    crypto::derive(&*key, b"alumnus session output v1", &[]).map_err(|_| failure("derive"))
}

/// Secrets sealed in the local database. The OS keychain holds only the master key, which is
/// read at most once per process, and the legacy per-secret items that reads migrate lazily.
///
/// Every method blocks on the database, so call them off the async runtime.
pub(crate) struct LocalSecrets {
    pool: SqlitePool,
    runtime: Handle,
    keychain: Arc<dyn SecretStore>,
    cipher: Mutex<Option<crypto::Key>>,
    writes: Mutex<()>,
}

impl LocalSecrets {
    pub(crate) fn new(pool: SqlitePool, runtime: Handle, keychain: Arc<dyn SecretStore>) -> Self {
        Self {
            pool,
            runtime,
            keychain,
            cipher: Mutex::new(None),
            writes: Mutex::new(()),
        }
    }

    /// A missing master is created only when `create` is set and the keychain reports no
    /// entry, so an unreadable or temporarily absent master is never replaced.
    fn cipher(&self, create: bool) -> keyring::Result<Option<crypto::Key>> {
        let mut cached = self.cipher.lock().map_err(|_| failure("lock"))?;
        if let Some(key) = &*cached {
            return Ok(Some(key.clone()));
        }
        let master = match self.keychain.read(MASTER_SERVICE, MASTER_ACCOUNT) {
            Ok(master) => master,
            Err(keyring::Error::NoEntry) if create => {
                let master = crypto::random_key().map_err(|_| failure("random"))?;
                self.keychain
                    .write(MASTER_SERVICE, MASTER_ACCOUNT, &master)?;
                master
            }
            Err(keyring::Error::NoEntry) => return Ok(None),
            Err(error) => return Err(error),
        };
        if master.len() != MASTER_LENGTH {
            return Err(keyring::Error::Invalid(
                "master key".into(),
                "The saved master key has the wrong length".into(),
            ));
        }
        let key = crypto::derive(&master, CIPHER_PURPOSE, &[]).map_err(|_| failure("derive"))?;
        *cached = Some(key.clone());
        Ok(Some(key))
    }

    fn lookup(
        &self,
        category: &str,
        id: &str,
        repair: bool,
    ) -> keyring::Result<Option<Zeroizing<Vec<u8>>>> {
        let sealed: Option<Vec<u8>> = self
            .runtime
            .block_on(
                sqlx::query_scalar(
                    "SELECT sealed FROM local_secrets WHERE category = ? AND id = ?",
                )
                .bind(category)
                .bind(id)
                .fetch_optional(&self.pool),
            )
            .map_err(database)?;
        let Some(sealed) = sealed else {
            return Ok(None);
        };
        let Some(key) = self.cipher(false)? else {
            return Ok(None);
        };
        let windows_text = windows_text::applies(category);
        let original = (repair && windows_text).then(|| sealed.clone());
        let mut sealed = Zeroizing::new(sealed);
        let Ok(plaintext) = crypto::open_framed(&*key, aad(category, id), &mut sealed) else {
            tracing::warn!("Ignoring a saved secret that could not be decrypted");
            return Ok(None);
        };
        if windows_text && windows_text::needs_repair(category, plaintext) {
            // Retry under the same write lock as first-time keychain migration.
            let Some(original) = original else {
                return Ok(None);
            };
            let repaired = windows_text::decode(category, id, plaintext)?;
            let replacement = self.seal(category, id, &repaired)?;
            // A concurrent edit or sign-out must win over this lazy repair.
            let result = self
                .runtime
                .block_on(
                    sqlx::query(
                        "UPDATE local_secrets SET sealed = ?
                         WHERE category = ? AND id = ? AND sealed = ?",
                    )
                    .bind(replacement)
                    .bind(category)
                    .bind(id)
                    .bind(original)
                    .execute(&self.pool),
                )
                .map_err(database)?;
            if result.rows_affected() == 0 {
                return Err(failure("credential changed during repair"));
            }
            return Ok(Some(repaired));
        }
        Ok(Some(Zeroizing::new(plaintext.to_vec())))
    }

    fn seal(&self, category: &str, id: &str, value: &[u8]) -> keyring::Result<Vec<u8>> {
        let key = self.cipher(true)?.ok_or_else(|| failure("master key"))?;
        let nonce = crypto::random().map_err(|_| failure("random"))?;
        crypto::seal_framed(
            &*key,
            nonce,
            aad(category, id),
            Zeroizing::new(value.to_vec()),
        )
        .map_err(|_| failure("seal"))
    }

    fn store(&self, category: &str, id: &str, value: &[u8]) -> keyring::Result<()> {
        let sealed = self.seal(category, id, value)?;
        self.runtime
            .block_on(
                sqlx::query(
                    "INSERT INTO local_secrets VALUES (?, ?, ?)
                     ON CONFLICT (category, id) DO UPDATE SET sealed = excluded.sealed",
                )
                .bind(category)
                .bind(id)
                .bind(sealed)
                .execute(&self.pool),
            )
            .map_err(database)?;
        Ok(())
    }
}

impl SecretStore for LocalSecrets {
    fn read(&self, category: &str, id: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        if let Some(value) = self.lookup(category, id, false)? {
            return Ok(value);
        }
        let _writes = self.writes.lock().map_err(|_| failure("lock"))?;
        if let Some(value) = self.lookup(category, id, true)? {
            return Ok(value);
        }
        let legacy = self.keychain.read(category, id)?;
        let legacy = if windows_text::applies(category) {
            windows_text::decode(category, id, &legacy)?
        } else {
            legacy
        };
        self.store(category, id, &legacy)?;
        if self.keychain.remove(category, id).is_err() {
            tracing::warn!("Could not remove a migrated keychain item");
        }
        Ok(legacy)
    }

    fn write(&self, category: &str, id: &str, value: &[u8]) -> keyring::Result<()> {
        let _writes = self.writes.lock().map_err(|_| failure("lock"))?;
        self.store(category, id, value)?;
        if self.keychain.remove(category, id).is_err() {
            tracing::warn!("Could not remove a replaced keychain item");
        }
        Ok(())
    }

    fn remove(&self, category: &str, id: &str) -> keyring::Result<()> {
        let _writes = self.writes.lock().map_err(|_| failure("lock"))?;
        self.runtime
            .block_on(
                sqlx::query("DELETE FROM local_secrets WHERE category = ? AND id = ?")
                    .bind(category)
                    .bind(id)
                    .execute(&self.pool),
            )
            .map_err(database)?;
        self.keychain.remove(category, id)
    }
}

fn aad(category: &str, id: &str) -> Vec<u8> {
    let mut aad = AAD_LABEL.to_vec();
    for part in [category, id] {
        aad.extend_from_slice(&(part.len() as u64).to_be_bytes());
        aad.extend_from_slice(part.as_bytes());
    }
    aad
}

fn failure(stage: &'static str) -> keyring::Error {
    keyring::Error::PlatformFailure(format!("Local secret storage failed: {stage}").into())
}

fn database(error: sqlx::Error) -> keyring::Error {
    keyring::Error::PlatformFailure(Box::new(error))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;

    use super::*;

    type Slot = (String, String);

    #[derive(Default)]
    pub(crate) struct FakeKeychain {
        pub(crate) items: Mutex<HashMap<Slot, Vec<u8>>>,
        pub(crate) reads: Mutex<Vec<Slot>>,
        pub(crate) writes: Mutex<Vec<Slot>>,
    }

    impl FakeKeychain {
        pub(crate) fn with(items: &[(&str, &str, &[u8])]) -> Arc<Self> {
            let keychain = Self::default();
            for (service, account, value) in items {
                keychain.insert(service, account, value);
            }
            Arc::new(keychain)
        }

        pub(crate) fn insert(&self, service: &str, account: &str, value: &[u8]) {
            self.items
                .lock()
                .unwrap()
                .insert((service.into(), account.into()), value.to_vec());
        }

        pub(crate) fn item(&self, service: &str, account: &str) -> Option<Vec<u8>> {
            self.items
                .lock()
                .unwrap()
                .get(&(service.into(), account.into()))
                .cloned()
        }

        fn take(&self, service: &str, account: &str) -> Option<Vec<u8>> {
            self.items
                .lock()
                .unwrap()
                .remove(&(service.into(), account.into()))
        }

        pub(crate) fn reads_of(&self, service: &str) -> usize {
            let reads = self.reads.lock().unwrap();
            reads.iter().filter(|(read, _)| read == service).count()
        }

        fn writes_of(&self, service: &str) -> usize {
            let writes = self.writes.lock().unwrap();
            writes.iter().filter(|(write, _)| write == service).count()
        }
    }

    impl SecretStore for FakeKeychain {
        fn read(&self, service: &str, account: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
            self.reads
                .lock()
                .unwrap()
                .push((service.into(), account.into()));
            self.item(service, account)
                .map(Zeroizing::new)
                .ok_or(keyring::Error::NoEntry)
        }

        fn write(&self, service: &str, account: &str, value: &[u8]) -> keyring::Result<()> {
            self.writes
                .lock()
                .unwrap()
                .push((service.into(), account.into()));
            self.insert(service, account, value);
            Ok(())
        }

        fn remove(&self, service: &str, account: &str) -> keyring::Result<()> {
            self.take(service, account);
            Ok(())
        }
    }

    pub(crate) async fn local_secrets(
        store: &Store,
        keychain: Arc<FakeKeychain>,
    ) -> Arc<LocalSecrets> {
        Arc::new(LocalSecrets::new(
            store.pool.clone(),
            Handle::current(),
            keychain,
        ))
    }

    async fn store() -> Store {
        Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap()
    }

    async fn blocking<T: Send + 'static>(
        secrets: &Arc<LocalSecrets>,
        work: impl FnOnce(&LocalSecrets) -> T + Send + 'static,
    ) -> T {
        let secrets = secrets.clone();
        tokio::task::spawn_blocking(move || work(&secrets))
            .await
            .unwrap()
    }

    fn text(value: keyring::Result<Zeroizing<Vec<u8>>>) -> Option<String> {
        match value {
            Ok(value) => Some(String::from_utf8(value.to_vec()).unwrap()),
            Err(keyring::Error::NoEntry) => None,
            Err(error) => panic!("unexpected secret error: {error}"),
        }
    }

    async fn sealed_rows(store: &Store) -> Vec<(String, String, Vec<u8>)> {
        sqlx::query_as("SELECT category, id, sealed FROM local_secrets ORDER BY category, id")
            .fetch_all(&store.pool)
            .await
            .unwrap()
    }

    const CATEGORIES: [&str; 7] = [
        "Alumnus SSH profile",
        "Alumnus SSH password",
        "Alumnus SSH agent forwarding",
        "Alumnus SSH startup snippet",
        "Alumnus SSH key encryption",
        "Alumnus private vault",
        "Alumnus OIDC refresh token",
    ];

    #[tokio::test]
    async fn every_category_round_trips_and_a_row_cannot_move_to_another_slot() {
        let store = store().await;
        let keychain = FakeKeychain::with(&[]);
        let secrets = local_secrets(&store, keychain.clone()).await;
        let read = blocking(&secrets, |secrets| {
            for category in CATEGORIES {
                secrets
                    .write(category, "slot", format!("{category} value").as_bytes())
                    .unwrap();
            }
            CATEGORIES.map(|category| text(secrets.read(category, "slot")))
        })
        .await;
        assert_eq!(
            read,
            CATEGORIES.map(|category| Some(format!("{category} value")))
        );
        let rows = sealed_rows(&store).await;
        assert_eq!(rows.len(), CATEGORIES.len());
        for (category, _, sealed) in &rows {
            let plaintext = format!("{category} value");
            assert!(
                !sealed
                    .windows(plaintext.len())
                    .any(|window| window == plaintext.as_bytes())
            );
        }
        assert_eq!(keychain.items.lock().unwrap().len(), 1);
        assert!(keychain.item("Alumnus secrets", "master-key").is_some());

        sqlx::query(
            "INSERT INTO local_secrets (category, id, sealed)
             SELECT 'Alumnus SSH password', 'slot', sealed FROM local_secrets
             WHERE category = 'Alumnus SSH profile' AND id = 'slot'
             UNION ALL
             SELECT category, 'other', sealed FROM local_secrets
             WHERE category = 'Alumnus SSH profile' AND id = 'slot'
             ON CONFLICT (category, id) DO UPDATE SET sealed = excluded.sealed",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        let moved = blocking(&secrets, |secrets| {
            (
                text(secrets.read("Alumnus SSH password", "slot")),
                text(secrets.read("Alumnus SSH profile", "other")),
                text(secrets.read("Alumnus SSH profile", "slot")),
            )
        })
        .await;
        assert_eq!(
            moved,
            (None, None, Some("Alumnus SSH profile value".into()))
        );
    }

    #[tokio::test]
    async fn a_legacy_item_moves_into_the_table_on_first_read() {
        let password = if cfg!(windows) {
            utf16le("hunter2")
        } else {
            b"hunter2".to_vec()
        };
        let store = store().await;
        let keychain = FakeKeychain::with(&[
            ("Alumnus SSH password", "migrated", &password),
            ("Alumnus SSH profile", "replaced", b"stale"),
            ("Alumnus SSH agent forwarding", "removed", b"enabled"),
        ]);
        let secrets = local_secrets(&store, keychain.clone()).await;

        let first = blocking(&secrets, |secrets| {
            text(secrets.read("Alumnus SSH password", "migrated"))
        })
        .await;
        assert_eq!(first.as_deref(), Some("hunter2"));
        assert_eq!(keychain.item("Alumnus SSH password", "migrated"), None);
        let rows = sealed_rows(&store).await;
        assert_eq!(
            rows.iter()
                .map(|(category, id, _)| (category.as_str(), id.as_str()))
                .collect::<Vec<_>>(),
            vec![("Alumnus SSH password", "migrated")]
        );
        assert_eq!(keychain.reads_of("Alumnus SSH password"), 1);

        keychain.insert("Alumnus SSH password", "migrated", b"resurrected");
        let second = blocking(&secrets, |secrets| {
            text(secrets.read("Alumnus SSH password", "migrated"))
        })
        .await;
        assert_eq!(second.as_deref(), Some("hunter2"));
        assert_eq!(keychain.reads_of("Alumnus SSH password"), 1);

        let (replaced, removed) = blocking(&secrets, |secrets| {
            secrets
                .write("Alumnus SSH profile", "replaced", b"fresh")
                .unwrap();
            secrets
                .remove("Alumnus SSH agent forwarding", "removed")
                .unwrap();
            (
                text(secrets.read("Alumnus SSH profile", "replaced")),
                text(secrets.read("Alumnus SSH agent forwarding", "removed")),
            )
        })
        .await;
        assert_eq!(replaced.as_deref(), Some("fresh"));
        assert_eq!(removed, None);
        assert_eq!(keychain.item("Alumnus SSH profile", "replaced"), None);
        assert_eq!(
            keychain.item("Alumnus SSH agent forwarding", "removed"),
            None
        );
        assert_eq!(keychain.reads_of("Alumnus SSH profile"), 0);
    }

    fn utf16le(value: &str) -> Vec<u8> {
        value.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn invalid_windows_profiles_leave_both_sources_intact() {
        use crate::credentials::PROFILE_CREDENTIALS as PROFILE;

        let store = store().await;
        let truncated = utf16le(r#"{"username":"alice""#);
        let keychain = FakeKeychain::with(&[(PROFILE, "legacy", &truncated)]);
        let secrets = local_secrets(&store, keychain.clone()).await;
        blocking(&secrets, |secrets| {
            secrets
                .store(PROFILE, "migrated", b"{\0\"\0\x00\xd8")
                .unwrap();
        })
        .await;
        let before = sealed_rows(&store).await;
        blocking(&secrets, |secrets| {
            for id in ["legacy", "migrated"] {
                assert!(matches!(
                    secrets.read(PROFILE, id),
                    Err(keyring::Error::Invalid(..))
                ));
            }
        })
        .await;
        assert_eq!(keychain.item(PROFILE, "legacy"), Some(truncated));
        assert_eq!(sealed_rows(&store).await, before);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_repairs_only_legacy_text_and_preserves_binary_keys() {
        use crate::credentials::{PROFILE_CREDENTIALS, SSH_PASSWORD};

        let store = store().await;
        let binary = utf16le("0123456789abcdef");
        let wrapping = "Alumnus SSH key encryption";
        let keychain = FakeKeychain::with(&[(wrapping, "legacy", &binary)]);
        let secrets = local_secrets(&store, keychain).await;
        blocking(&secrets, move |secrets| {
            for (category, id, value) in [
                (PROFILE_CREDENTIALS, "profile", r#"{"username":"alice"}"#),
                (
                    PROFILE_CREDENTIALS,
                    "proxy-test",
                    r#"{"direct":{"username":"bob","password":"密碼"}}"#,
                ),
                (SSH_PASSWORD, "password", "secret🔑"),
                (crate::cloud::REFRESH_TOKEN, "refresh", "abc.def"),
                (crate::ssh::agent_forwarding::PREFERENCE, "agent", "enabled"),
                (
                    crate::ssh::startup_snippet::STARTUP_SNIPPET_APPROVAL,
                    "snippet",
                    "abcdef",
                ),
            ] {
                secrets.store(category, id, &utf16le(value)).unwrap();
                assert_eq!(&*secrets.read(category, id).unwrap(), value.as_bytes());
            }
            for _ in 0..2 {
                assert_eq!(*secrets.read(wrapping, "legacy").unwrap(), binary);
            }
        })
        .await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_profiles_migrate_and_repair_once_without_losing_fields() {
        use crate::credentials::PROFILE_CREDENTIALS as PROFILE;

        let store = store().await;
        const RECORD: &str = r#"{"username":"alice","password":"秘密🔑","key":"11223344-5566-7788-99aa-bbccddeeff00","host_fingerprint":"SHA256:test"}"#;
        let keychain = FakeKeychain::with(&[(PROFILE, "legacy", &utf16le(RECORD))]);
        let secrets = local_secrets(&store, keychain.clone()).await;
        blocking(&secrets, |secrets| {
            secrets
                .store(PROFILE, "migrated", &utf16le(RECORD))
                .unwrap();
        })
        .await;
        let read = |secrets: &LocalSecrets| {
            for id in ["legacy", "migrated"] {
                assert_eq!(&*secrets.read(PROFILE, id).unwrap(), RECORD.as_bytes());
            }
        };
        tokio::join!(blocking(&secrets, read), blocking(&secrets, read));
        assert!(keychain.item(PROFILE, "legacy").is_none());
        let repaired = sealed_rows(&store).await;
        let reopened = local_secrets(&store, keychain).await;
        blocking(&reopened, read).await;
        assert_eq!(sealed_rows(&store).await, repaired);
    }

    #[tokio::test]
    async fn the_master_key_is_read_from_the_keychain_once_per_process() {
        let store = store().await;
        let keychain = FakeKeychain::with(&[]);
        let secrets = local_secrets(&store, keychain.clone()).await;
        for round in 0..5 {
            let value = format!("value {round}");
            let read = blocking(&secrets, move |secrets| {
                for category in CATEGORIES {
                    secrets.write(category, "slot", value.as_bytes()).unwrap();
                }
                CATEGORIES.map(|category| text(secrets.read(category, "slot")))
            })
            .await;
            assert_eq!(read, CATEGORIES.map(|_| Some(format!("value {round}"))));
        }
        assert_eq!(keychain.reads_of("Alumnus secrets"), 1);
        assert_eq!(keychain.writes_of("Alumnus secrets"), 1);

        let next_launch = local_secrets(&store, keychain.clone()).await;
        let read = blocking(&next_launch, |secrets| {
            CATEGORIES.map(|category| text(secrets.read(category, "slot")))
        })
        .await;
        assert_eq!(read, CATEGORIES.map(|_| Some("value 4".to_owned())));
        assert_eq!(keychain.reads_of("Alumnus secrets"), 2);
        assert_eq!(keychain.writes_of("Alumnus secrets"), 1);
    }

    #[tokio::test]
    async fn rows_without_their_master_read_as_missing_until_it_returns() {
        let store = store().await;
        let keychain = FakeKeychain::with(&[]);
        let secrets = local_secrets(&store, keychain.clone()).await;
        blocking(&secrets, |secrets| {
            secrets
                .write("Alumnus SSH password", "slot", b"hunter2")
                .unwrap()
        })
        .await;
        let master = keychain.take("Alumnus secrets", "master-key").unwrap();

        let reset = local_secrets(&store, keychain.clone()).await;
        let read = blocking(&reset, |secrets| {
            text(secrets.read("Alumnus SSH password", "slot"))
        })
        .await;
        assert_eq!(read, None);
        assert_eq!(keychain.item("Alumnus secrets", "master-key"), None);
        assert_eq!(keychain.writes_of("Alumnus secrets"), 1);
        assert_eq!(sealed_rows(&store).await.len(), 1);

        keychain.insert("Alumnus secrets", "master-key", &master);
        let read = blocking(&reset, |secrets| {
            text(secrets.read("Alumnus SSH password", "slot"))
        })
        .await;
        assert_eq!(read.as_deref(), Some("hunter2"));
        assert_eq!(
            keychain.item("Alumnus secrets", "master-key"),
            Some(master.clone())
        );

        keychain.insert("Alumnus secrets", "master-key", b"short");
        let damaged = local_secrets(&store, keychain.clone()).await;
        let written = blocking(&damaged, |secrets| {
            secrets
                .write("Alumnus SSH password", "other", b"new")
                .is_err()
        })
        .await;
        assert!(written);
        assert_eq!(
            keychain.item("Alumnus secrets", "master-key").as_deref(),
            Some(b"short".as_slice())
        );
    }
}
