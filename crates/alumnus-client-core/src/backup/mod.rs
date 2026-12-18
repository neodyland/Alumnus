//! Alumnus backup files: one library's records as JSON, with the passwords and keys of its hosts
//! optionally sealed under a passphrase.

use std::{collections::HashMap, io::Write as _, path::Path, time::SystemTime};

use alumnus_sync_protocol::{Document, MAX_VAULT_RECORDS, valid_text};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    crypto,
    host_import::{self, Plan, Preview},
};

#[cfg(test)]
mod tests;

pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const FORMAT: &str = "alumnus-backup";
const VERSION: u32 = 2;
const KDF_ALGORITHM: &str = "argon2id";
const KDF_MEMORY_KIB: u32 = 64 * 1024;
const KDF_ITERATIONS: u32 = 3;
const KDF_PARALLELISM: u32 = 1;
const SALT_BYTES: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Could not read or write the backup file")]
    Io(#[from] std::io::Error),
    #[error("The backup exceeds 16 MiB")]
    FileTooLarge,
    #[error("The file is not an Alumnus backup")]
    Format,
    #[error("The backup was made by an unsupported version of Alumnus")]
    Version,
    #[error("The passphrase is wrong, or the backup was changed after export")]
    WrongPassphrase,
    #[error("The backup contains more than 1,024 records")]
    TooManyRecords,
    #[error("Could not encrypt the backup")]
    Crypto,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
    version: u32,
    created_at: String,
    library: String,
    documents: Vec<Document>,
    secrets: Option<Sealed>,
}

#[derive(Deserialize)]
struct Header {
    format: String,
    version: u32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    kdf: Kdf,
    nonce: String,
    ciphertext: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kdf {
    algorithm: String,
    m: u32,
    t: u32,
    p: u32,
    salt: String,
}

/// The passwords and keys of a backup's hosts.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secrets {
    pub keys: Vec<Key>,
    pub credentials: Vec<Credential>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub id: Uuid,
    pub label: String,
    pub secret: Zeroizing<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<Zeroizing<String>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    pub profile: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Zeroizing<String>>,
    /// The [`Key::id`] this host signs in with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Uuid>,
}

/// The records of a library that a backup carries.
pub struct Export {
    pub documents: Vec<Document>,
    /// Group identities and encrypted records that the backup leaves out.
    pub not_exported: usize,
}

/// Proxy logins are stored separately by the original host or group ID.
pub fn excluded_proxy_logins(documents: &[Document]) -> usize {
    documents
        .iter()
        .filter(|document| {
            document
                .proxy()
                .is_some_and(|proxy| proxy.requires_authentication)
        })
        .count()
}

/// Selects the records of `documents` that a backup carries. Credential and encrypted records
/// stay behind, and group identities that point at credential records are cleared.
pub fn export(documents: &[Document]) -> Export {
    let mut not_exported = 0;
    let documents = documents
        .iter()
        .filter_map(|document| match document {
            Document::Credential { .. } => None,
            Document::Encrypted { .. } => {
                not_exported += 1;
                None
            }
            Document::Group { .. } => {
                let mut document = document.clone();
                if let Document::Group { settings, .. } = &mut document
                    && settings.identity.take().is_some()
                {
                    not_exported += 1;
                }
                Some(document)
            }
            _ => Some(document.clone()),
        })
        .collect();
    Export {
        documents,
        not_exported,
    }
}

/// A backup file read back.
#[derive(Clone)]
pub struct Backup {
    pub library: String,
    pub created_at: String,
    pub documents: Vec<Document>,
    sealed: Option<Sealed>,
}

impl Backup {
    pub fn has_secrets(&self) -> bool {
        self.sealed.is_some()
    }

    /// Decrypts the backup's secrets. Runs the key derivation, so call it off the UI thread.
    pub fn open(&self, passphrase: &str) -> Result<Option<Secrets>, Error> {
        let Some(sealed) = &self.sealed else {
            return Ok(None);
        };
        let key = derive_key(passphrase, &sealed.kdf)?;
        let nonce = STANDARD.decode(&sealed.nonce).map_err(|_| Error::Format)?;
        let mut ciphertext = Zeroizing::new(
            STANDARD
                .decode(&sealed.ciphertext)
                .map_err(|_| Error::Format)?,
        );
        let aad = documents_digest(&self.documents)?;
        crypto::decode(&key[..], &nonce, aad, &mut ciphertext)
            .map(Some)
            .map_err(|_| Error::WrongPassphrase)
    }
}

/// Turns a backup and its opened secrets into an import. Every record gets a fresh id and every
/// reference follows it, so a backup never collides with the records it was made from.
/// References to records outside the backup are dropped, and so are invalid records.
pub fn plan(backup: Backup, secrets: Option<Secrets>) -> Result<Plan, Error> {
    let Secrets { keys, credentials } = secrets.unwrap_or_default();
    let by_profile: HashMap<_, _> = credentials
        .iter()
        .map(|credential| (credential.profile, credential))
        .collect();
    let mut skipped = 0;
    let mut ids = HashMap::new();
    let mut documents = Vec::new();
    for mut document in backup.documents {
        if let Document::Profile {
            id,
            username,
            prefer_group_credentials,
            ..
        } = &mut document
            && let Some(credential) = by_profile.get(id)
        {
            // The original group Identity is absent even when a destination group has the same name.
            *prefer_group_credentials = false;
            if let Some(imported) = &credential.username {
                if !imported.is_empty() && !valid_text(imported, 255) {
                    return Err(Error::Format);
                }
                username.clone_from(imported);
            }
        }
        if matches!(
            document,
            Document::Credential { .. } | Document::Encrypted { .. }
        ) || document.validate().is_err()
        {
            skipped += 1;
            continue;
        }
        if ids.insert(document.key().id, Uuid::new_v4()).is_some() {
            return Err(Error::Format);
        }
        documents.push(document);
    }
    for document in &mut documents {
        let fresh = ids[&document.key().id];
        match document {
            Document::Profile { id, .. }
            | Document::Group { id, .. }
            | Document::Snippet { id, .. }
            | Document::SnippetPackage { id, .. }
            | Document::ForwardingRule { id, .. }
            | Document::Credential { id, .. } => *id = fresh,
            Document::Encrypted { key, .. } => key.id = fresh,
        }
        host_import::map_references(document, |id| ids.get(&id).copied());
    }
    let mut preview = Preview::from_records(documents).map_err(|_| Error::TooManyRecords)?;
    preview.skipped = skipped;
    let indexes: HashMap<Uuid, usize> = keys
        .iter()
        .enumerate()
        .map(|(index, key)| (key.id, index))
        .collect();
    let keys = keys
        .into_iter()
        .map(|key| host_import::Key::new(key.label, key.secret, key.passphrase.unwrap_or_default()))
        .collect();
    let credentials = credentials
        .into_iter()
        .filter_map(|credential| {
            let key = credential.key.and_then(|key| indexes.get(&key).copied());
            (credential.password.is_some() || key.is_some()).then_some(host_import::Credential {
                profile: *ids.get(&credential.profile)?,
                host_fingerprint: credential.host_fingerprint,
                password: credential.password,
                key,
            })
        })
        .collect();
    Ok(Plan {
        preview,
        keys,
        credentials,
    })
}

/// Serializes a backup of `export`. With `secrets`, derives a key from the passphrase, so call it
/// off the UI thread.
pub fn encode(
    library: &str,
    created_at: SystemTime,
    export: &Export,
    secrets: Option<(&Secrets, &str)>,
) -> Result<Vec<u8>, Error> {
    if export.documents.len() > MAX_VAULT_RECORDS {
        return Err(Error::TooManyRecords);
    }
    let secrets = match secrets {
        None => None,
        Some((secrets, passphrase)) => {
            let kdf = Kdf {
                algorithm: KDF_ALGORITHM.to_owned(),
                m: KDF_MEMORY_KIB,
                t: KDF_ITERATIONS,
                p: KDF_PARALLELISM,
                salt: STANDARD.encode(crypto::random::<SALT_BYTES>().map_err(|_| Error::Crypto)?),
            };
            let key = derive_key(passphrase, &kdf)?;
            let nonce = crypto::random::<12>().map_err(|_| Error::Crypto)?;
            let plaintext = crypto::serialize(secrets).map_err(|_| Error::Crypto)?;
            let aad = documents_digest(&export.documents)?;
            let ciphertext =
                crypto::seal(&key[..], nonce, aad, plaintext).map_err(|_| Error::Crypto)?;
            Some(Sealed {
                kdf,
                nonce: STANDARD.encode(nonce),
                ciphertext: STANDARD.encode(ciphertext),
            })
        }
    };
    let file = File {
        format: FORMAT.to_owned(),
        // Older readers reject new encrypted fields as an incorrect passphrase.
        version: if secrets.is_some() { VERSION } else { 1 },
        created_at: rfc3339(created_at),
        library: library.to_owned(),
        documents: export.documents.clone(),
        secrets,
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(|_| Error::Crypto)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(Error::FileTooLarge);
    }
    Ok(bytes)
}

pub fn parse(bytes: &[u8]) -> Result<Backup, Error> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(Error::FileTooLarge);
    }
    let header: Header = serde_json::from_slice(bytes).map_err(|_| Error::Format)?;
    if header.format != FORMAT {
        return Err(Error::Format);
    }
    if !(1..=VERSION).contains(&header.version) {
        return Err(Error::Version);
    }
    let file: File = serde_json::from_slice(bytes).map_err(|_| Error::Format)?;
    Ok(Backup {
        library: file.library,
        created_at: file.created_at,
        documents: file.documents,
        sealed: file.secrets,
    })
}

pub fn read(path: &Path) -> Result<Backup, Error> {
    let bytes = crate::file_import::read(path, MAX_FILE_BYTES).map_err(|error| match error {
        crate::file_import::Error::Io(error) => Error::Io(error),
        crate::file_import::Error::NotFile => Error::Format,
        crate::file_import::Error::TooLarge => Error::FileTooLarge,
    })?;
    parse(&bytes)
}

/// Writes `bytes` to `path` through a private temporary file in the same directory, so the path
/// holds either its old content or the whole backup.
pub fn save(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

const PASSPHRASE_ALPHABET: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
const PASSPHRASE_GROUP: usize = 5;
const PASSPHRASE_CHARACTERS: usize = 30;

/// A random passphrase of 30 characters from an alphabet without look-alikes, about 150 bits.
pub fn generate_passphrase() -> Result<Zeroizing<String>, Error> {
    let bytes =
        Zeroizing::new(crypto::random::<PASSPHRASE_CHARACTERS>().map_err(|_| Error::Crypto)?);
    Ok(passphrase_from(&bytes))
}

fn passphrase_from(bytes: &[u8; PASSPHRASE_CHARACTERS]) -> Zeroizing<String> {
    let mut passphrase = Zeroizing::new(String::with_capacity(
        PASSPHRASE_CHARACTERS + PASSPHRASE_CHARACTERS / PASSPHRASE_GROUP,
    ));
    for (index, byte) in bytes.iter().enumerate() {
        if index != 0 && index % PASSPHRASE_GROUP == 0 {
            passphrase.push('-');
        }
        passphrase.push(char::from(
            PASSPHRASE_ALPHABET[usize::from(*byte) % PASSPHRASE_ALPHABET.len()],
        ));
    }
    passphrase
}

/// A file name for a backup of `library` made at `now`.
pub fn file_name(library: &str, now: SystemTime) -> String {
    let mut slug = String::new();
    for character in library.trim().chars().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() {
            slug.push(character);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "library" } else { slug };
    format!("alumnus-backup-{slug}-{}.alumnus.json", &rfc3339(now)[..10])
}

fn documents_digest(documents: &[Document]) -> Result<[u8; 32], Error> {
    let json = serde_json::to_vec(documents).map_err(|_| Error::Format)?;
    Ok(Sha256::digest(json).into())
}

#[test]
fn oversized_kdf_costs_are_rejected_before_hashing() {
    for (m, t, p) in [(256 * 1024 + 1, 1, 1), (64, 9, 1), (64, 1, 5)] {
        let kdf = Kdf {
            algorithm: KDF_ALGORITHM.into(),
            m,
            t,
            p,
            salt: STANDARD.encode([0; SALT_BYTES]),
        };
        assert!(matches!(derive_key("pass", &kdf), Err(Error::Format)));
    }
}

fn derive_key(passphrase: &str, kdf: &Kdf) -> Result<Zeroizing<[u8; 32]>, Error> {
    let salt = STANDARD.decode(&kdf.salt).map_err(|_| Error::Format)?;
    if kdf.algorithm != KDF_ALGORITHM
        || !(SALT_BYTES..=64).contains(&salt.len())
        || kdf.m > 256 * 1024
        || kdf.t > 8
        || kdf.p > 4
    {
        return Err(Error::Format);
    }
    let params = Params::new(kdf.m, kdf.t, kdf.p, Some(32)).map_err(|_| Error::Format)?;
    let mut key = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), &salt, &mut key[..])
        .map_err(|_| Error::Crypto)?;
    Ok(key)
}

/// `time` in UTC as `YYYY-MM-DDTHH:MM:SSZ`.
fn rfc3339(time: SystemTime) -> String {
    let seconds = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Howard Hinnant's days-from-civil inverse.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}
