use std::sync::Arc;

use alumnus_sync_protocol::{Change, EntityKey, Operation};
use tokio::sync::Mutex;
use uuid::Uuid;

use super::state::State;
use alumnus_sync_protocol::{Document, Mutation};
use aws_lc_rs::hmac;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

use super::*;
use crate::{crypto, private_vault::PrivateVault};

const SYNC_KEY: &[u8] = b"alumnus personal host vault v1";
const NONCE_KEY: &[u8] = b"alumnus personal host nonce key v2";
const CACHE_KEY: &[u8] = b"alumnus personal host cache v1";

#[derive(Clone)]
pub(crate) struct PersonalVault {
    pub(super) scope: String,
    pub(super) keyring: PrivateVault,
    key: Arc<Mutex<Option<zeroize::Zeroizing<Vec<u8>>>>>,
}

impl Replica {
    pub fn with_private_vault(mut self, scope: String, keyring: PrivateVault) -> Self {
        self.api = self.api.encrypted_personal();
        self.personal = Some(PersonalVault {
            scope,
            keyring,
            key: Arc::new(Mutex::new(None)),
        });
        self
    }

    pub(super) async fn prepare_personal(&self) -> Result<(), Error> {
        if let Some(personal) = &self.personal {
            personal.key().await?;
        }
        Ok(())
    }

    pub(super) async fn outgoing_operation(
        &self,
        operation: &Operation,
    ) -> Result<Operation, Error> {
        let Some(personal) = &self.personal else {
            return Ok(operation.clone());
        };
        let mut sent = operation.clone();
        if let Mutation::Put { document } = &operation.mutation {
            let key = personal.key().await?;
            sent.mutation = Mutation::put(personal.encrypt(document, &key, operation.id)?);
        }
        Ok(sent)
    }
}

impl PersonalVault {
    async fn key(&self) -> Result<zeroize::Zeroizing<Vec<u8>>, Error> {
        let mut cached = self.key.lock().await;
        if let Some(key) = cached.as_ref() {
            return Ok(key.clone());
        }
        let key = self
            .keyring
            .key(false)
            .await
            .map_err(|_| Error::Locked)?
            .ok_or(Error::Locked)?;
        *cached = Some(key.clone());
        Ok(key)
    }

    pub(super) async fn decode_changes(&self, changes: &mut [Change]) -> Result<(), Error> {
        let key = self.key().await?;
        for change in changes {
            if let Mutation::Put { document } = &mut change.mutation {
                **document = self.decrypt(document, &key)?;
            }
        }
        Ok(())
    }

    fn encrypt(
        &self,
        document: &Document,
        master: &[u8],
        operation: Uuid,
    ) -> Result<Document, Error> {
        if matches!(
            document,
            Document::Credential { .. } | Document::Encrypted { .. }
        ) {
            return Err(Error::Encryption);
        }
        let key = document.key();
        let cipher = self.key_for(master, SYNC_KEY)?;
        let plaintext = crypto::serialize(document).map_err(|_| Error::Encryption)?;
        let mut nonce = [0; 12];
        // A retry must resend the same ciphertext for the same persisted operation.
        let nonce_key = self.key_for(master, NONCE_KEY)?;
        let nonce_key = hmac::Key::new(hmac::HMAC_SHA256, &*nonce_key);
        let mut context = hmac::Context::with_key(&nonce_key);
        context.update(b"alumnus personal host operation nonce v1\0");
        context.update(operation.as_bytes());
        context.update(&plaintext);
        nonce.copy_from_slice(&context.sign().as_ref()[..12]);
        let bytes = crypto::seal_framed(&*cipher, nonce, self.aad(key), plaintext)
            .map_err(|_| Error::Encryption)?;
        Ok(Document::Encrypted {
            key,
            sealed: URL_SAFE_NO_PAD.encode(bytes),
        })
    }

    fn decrypt(&self, document: &Document, master: &[u8]) -> Result<Document, Error> {
        let Document::Encrypted { key, sealed } = document else {
            return Err(Error::Encryption);
        };
        document.validate()?;
        let mut bytes = zeroize::Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(sealed)
                .map_err(|_| Error::Encryption)?,
        );
        let cipher = self.key_for(master, SYNC_KEY)?;
        let result: Document = crypto::decode_framed(&*cipher, self.aad(*key), &mut bytes)
            .map_err(|_| Error::Encryption)?;
        if result.key() != *key
            || matches!(
                result,
                Document::Credential { .. } | Document::Encrypted { .. }
            )
        {
            return Err(Error::Encryption);
        }
        result.validate()?;
        Ok(result)
    }

    pub(super) async fn seal_state(&self, state: &State) -> Result<String, Error> {
        let master = self.key().await?;
        let nonce = crypto::random().map_err(|_| Error::Encryption)?;
        let cipher = self.key_for(&master, CACHE_KEY)?;
        let plain = crypto::serialize(state).map_err(|_| Error::Encryption)?;
        let sealed = crypto::seal_framed(&*cipher, nonce, self.scope.as_bytes(), plain)
            .map_err(|_| Error::Encryption)?;
        serde_json::to_string(&URL_SAFE_NO_PAD.encode(sealed)).map_err(|_| Error::Encryption)
    }

    pub(super) async fn open_state(&self, state: &str) -> Result<State, Error> {
        let master = self.key().await?;
        let sealed: &str = serde_json::from_str(state).map_err(|_| Error::Encryption)?;
        let mut bytes = zeroize::Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(sealed)
                .map_err(|_| Error::Encryption)?,
        );
        let cipher = self.key_for(&master, CACHE_KEY)?;
        crypto::decode_framed(&*cipher, self.scope.as_bytes(), &mut bytes)
            .map_err(|_| Error::Encryption)
    }

    fn key_for(&self, master: &[u8], label: &[u8]) -> Result<crypto::Key, Error> {
        crypto::derive(master, label, self.scope.as_bytes()).map_err(|_| Error::Encryption)
    }

    fn aad(&self, key: EntityKey) -> String {
        format!(
            "alumnus/personal-host/v1/{}/{}/{}",
            self.scope,
            key.kind.as_str(),
            key.id
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use alumnus_sync_protocol::{
        MAX_SNIPPET_BYTES, MAX_SNIPPET_INPUTS, MAX_SNIPPET_TARGETS, SnippetInput,
        SnippetInputEscape,
    };

    #[tokio::test]
    async fn personal_vault_accepts_encrypted_snippets_at_the_input_size_limit() {
        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let master = [42; 32];
        let vault = PersonalVault {
            scope: "provider-check".into(),
            keyring: PrivateVault::local(store),
            key: Arc::new(Mutex::new(Some(zeroize::Zeroizing::new(master.to_vec())))),
        };
        let snippet = Document::Snippet {
            id: Uuid::new_v4(),
            name: "\"".repeat(200),
            script: "\"".repeat(MAX_SNIPPET_BYTES),
            inputs: (0..MAX_SNIPPET_INPUTS)
                .map(|index| SnippetInput {
                    name: format!("field{index:059}"),
                    default_value: "\"".repeat(if index == 0 { MAX_SNIPPET_BYTES } else { 0 }),
                    optional: true,
                    escape: SnippetInputEscape::PowerShell,
                })
                .collect(),
            package_id: Some(Uuid::new_v4()),
            targets: (0..MAX_SNIPPET_TARGETS).map(|_| Uuid::new_v4()).collect(),
        };
        assert!(snippet.validate().is_ok());
        let sealed = vault.encrypt(&snippet, &master, Uuid::new_v4()).unwrap();
        assert_eq!(vault.decrypt(&sealed, &master).unwrap(), snippet);
    }

    #[tokio::test]
    async fn retries_reuse_ciphertext_and_distinct_operations_use_distinct_nonces() {
        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let master = [42; 32];
        let vault = PersonalVault {
            scope: "provider-check".into(),
            keyring: PrivateVault::local(store),
            key: Arc::new(Mutex::new(Some(zeroize::Zeroizing::new(master.to_vec())))),
        };
        let group = Document::Group {
            id: Uuid::from_u128(1),
            name: "Fixture hosts".into(),
            parent_id: None,
            settings: Default::default(),
        };
        let previous = vault.encrypt(&group, &master, Uuid::from_u128(2)).unwrap();
        assert_eq!(vault.decrypt(&previous, &master).unwrap(), group);
        assert_eq!(
            vault.encrypt(&group, &master, Uuid::from_u128(2)).unwrap(),
            previous
        );
        let other = vault.encrypt(&group, &master, Uuid::from_u128(3)).unwrap();
        let nonce = |document: &Document| {
            let Document::Encrypted { sealed, .. } = document else {
                panic!("Missing ciphertext")
            };
            URL_SAFE_NO_PAD.decode(sealed).unwrap()[..12].to_vec()
        };
        assert_ne!(nonce(&previous), nonce(&other));

        let cached = vault
            .open_state(concat!(
                "\"lN7G08OM2FemRq0lzC8D2ipqP14oWIVGr5MwXjgJN8giedAOjWgXe-JHA5Q5bY",
                "jIM0jXa8fP_Y6gux0E\"",
            ))
            .await
            .unwrap();
        assert!(cached.checkpoint.is_none());
        assert!(cached.entries.is_empty());
    }
}
