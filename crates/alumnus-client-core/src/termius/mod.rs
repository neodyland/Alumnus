//! Reads the hosts, groups, keys, and snippets of a local Termius installation straight from its
//! IndexedDB (Chromium's LevelDB-backed storage), decrypting each field with the local key.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use crypto_secretbox::{KeyInit as _, Nonce, XSalsa20Poly1305, aead::Aead as _};
use zeroize::Zeroizing;

use crate::{host_import::Key, ssh::DEFAULT_PORT};
use indexeddb::Value;

mod indexeddb;
mod leveldb;
mod plan;

pub use plan::plan;

const STORES: [&str; 6] = [
    "hosts",
    "groups",
    "ssh_configs",
    "ssh_identities",
    "keys",
    "snippets",
];
const DATABASE: &str = "IndexedDB/file__0.indexeddb.leveldb";
const KEY_SERVICES: [&str; 2] = ["Termius", "com.termius.mac"];
const KEY_ACCOUNTS: [&str; 4] = ["localKey", "TermiusKey", "key", "masterKey"];
const ENCRYPTION_VERSION: u8 = 4;
const NONCE_OFFSET: usize = 2;
const BOX_OFFSET: usize = NONCE_OFFSET + 24;
const MAX_GROUP_DEPTH: usize = 32;
const MAX_TOTAL_BYTES: usize = 256 * 1024 * 1024;

pub type LocalKey = Zeroizing<[u8; 32]>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Could not read the Termius data")]
    Read(#[from] std::io::Error),
    #[error("The Termius data is too large")]
    TooLarge,
    #[error("The Termius data is damaged or in an unsupported format")]
    Format,
    #[error("The key does not unlock this Termius data")]
    WrongKey,
    #[error(transparent)]
    Import(#[from] crate::host_import::Error),
}

pub struct Export {
    pub hosts: Vec<Host>,
    pub groups: Vec<Group>,
    pub keys: Vec<Key>,
    pub snippets: Vec<Snippet>,
    pub skipped: Skipped,
}

pub struct Host {
    pub label: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub password: Zeroizing<String>,
    /// Index into [`Export::keys`].
    pub key: Option<usize>,
    /// Index into [`Export::groups`].
    pub group: Option<usize>,
}

pub struct Group {
    pub label: String,
    /// Index into [`Export::groups`].
    pub parent: Option<usize>,
}

pub struct Snippet {
    pub label: String,
    pub script: String,
}

/// Records left out of the export, by reason.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Hosts without SSH settings, such as Telnet-only hosts.
    pub not_ssh: usize,
    /// Records encrypted for a Termius team rather than with the local key.
    pub shared: usize,
    /// Records whose fields the local key could not decrypt.
    pub undecryptable: usize,
    /// Rows that could not be decoded, and keys without a private key.
    pub unreadable: usize,
    /// SSH configuration, identity, or key references that could not be resolved.
    pub unresolved: usize,
}

/// The Termius database directory of this user, when Termius is installed.
pub fn locate() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".config")));
    [
        home.as_ref()
            .map(|home| home.join("Library/Application Support/Termius")),
        home.as_ref().map(|home| {
            home.join("Library/Containers/com.termius.mac/Data/Library/Application Support/Termius")
        }),
        std::env::var_os("APPDATA").map(|data| PathBuf::from(data).join("Termius")),
        config.map(|config| config.join("Termius")),
    ]
    .into_iter()
    .flatten()
    .map(|root| root.join(DATABASE))
    .find(|path| path.is_dir())
}

/// The local key Termius keeps in the system credential store. This can block on a system prompt.
pub fn keychain_key() -> Option<LocalKey> {
    KEY_SERVICES.iter().find_map(|service| {
        KEY_ACCOUNTS.iter().find_map(|account| {
            let secret = Zeroizing::new(
                keyring::Entry::new(service, account)
                    .ok()?
                    .get_password()
                    .ok()?,
            );
            parse_key(&secret)
        })
    })
}

/// Parses a pasted local key: base64 of 32 bytes, or 64 hexadecimal digits.
pub fn parse_key(text: &str) -> Option<LocalKey> {
    let text = text.trim();
    let bytes = if text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Zeroizing::new(
            (0..64)
                .step_by(2)
                .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
                .collect::<Option<Vec<_>>>()?,
        )
    } else {
        Zeroizing::new(STANDARD.decode(text).ok()?)
    };
    let mut key = Zeroizing::new([0; 32]);
    if bytes.len() != key.len() {
        return None;
    }
    key.copy_from_slice(&bytes);
    Some(key)
}

/// Reads and decrypts a Termius database directory.
pub fn read(dir: &Path, key: &[u8; 32]) -> Result<Export, Error> {
    let mut budget = MAX_TOTAL_BYTES;
    let entries = leveldb::read(dir, &mut budget)?;
    let mut stores = indexeddb::stores(&entries, &STORES, &mut budget)?;
    if !stores.contains_key("hosts") && !stores.contains_key("keys") {
        return Err(Error::Format);
    }
    let mut take = |name| stores.remove(name).unwrap_or_default();
    let records = Records {
        hosts: take("hosts"),
        groups: take("groups"),
        configs: take("ssh_configs"),
        identities: take("ssh_identities"),
        keys: take("keys"),
        snippets: take("snippets"),
    };
    let reader = Reader {
        cipher: XSalsa20Poly1305::new(key.into()),
        skipped: Skipped::default(),
        opened: false,
    };
    reader.export(&records)
}

fn decompress(raw: &[u8], budget: &mut usize) -> Result<Vec<u8>, Error> {
    let length = snap::raw::decompress_len(raw).map_err(|_| Error::Format)?;
    *budget = budget.checked_sub(length).ok_or(Error::TooLarge)?;
    snap::raw::Decoder::new()
        .decompress_vec(raw)
        .map_err(|_| Error::Format)
}

struct Records {
    hosts: indexeddb::Store,
    groups: indexeddb::Store,
    configs: indexeddb::Store,
    identities: indexeddb::Store,
    keys: indexeddb::Store,
    snippets: indexeddb::Store,
}

struct Reader {
    cipher: XSalsa20Poly1305,
    skipped: Skipped,
    opened: bool,
}

struct Undecryptable;

/// Rows of one store by their `local_id`, the field Termius references resolve through.
fn by_local_id(rows: &[Value]) -> HashMap<u64, usize> {
    rows.iter()
        .enumerate()
        .filter_map(|(index, row)| Some((row.get("local_id")?.as_f64()?.to_bits(), index)))
        .collect()
}

fn reference(row: &Value, field: &str) -> Option<u64> {
    Some(row.get(field)?.get("local_id")?.as_f64()?.to_bits())
}

fn resolve(row: &Value, field: &str, index: &HashMap<u64, usize>) -> Result<Option<usize>, ()> {
    if matches!(row.get(field), None | Some(Value::Null | Value::Undefined)) {
        return Ok(None);
    }
    reference(row, field)
        .and_then(|id| index.get(&id).copied())
        .map(Some)
        .ok_or(())
}

fn is_shared(row: &Value) -> bool {
    row.get("encrypted_with")
        .is_some_and(|value| !matches!(value, Value::Null | Value::Undefined))
}

impl Reader {
    fn decrypt(&mut self, row: &Value, field: &str) -> Result<Zeroizing<String>, Undecryptable> {
        let text = match row.get(field) {
            None | Some(Value::Null | Value::Undefined) => return Ok(Zeroizing::default()),
            Some(Value::String(text)) if text.is_empty() => return Ok(Zeroizing::default()),
            Some(Value::String(text)) => text,
            Some(_) => return Err(Undecryptable),
        };
        let bytes = Zeroizing::new(STANDARD.decode(text).map_err(|_| Undecryptable)?);
        if bytes.len() < BOX_OFFSET || bytes[0] != ENCRYPTION_VERSION {
            return Err(Undecryptable);
        }
        let plain = self
            .cipher
            .decrypt(
                Nonce::from_slice(&bytes[NONCE_OFFSET..BOX_OFFSET]),
                &bytes[BOX_OFFSET..],
            )
            .map_err(|_| Undecryptable)?;
        self.opened = true;
        String::from_utf8(plain)
            .map(Zeroizing::new)
            .map_err(|error| {
                drop(Zeroizing::new(error.into_bytes()));
                Undecryptable
            })
    }

    fn decrypt_all<const N: usize>(
        &mut self,
        row: &Value,
        fields: [&str; N],
    ) -> Option<[Zeroizing<String>; N]> {
        if is_shared(row) {
            self.skipped.shared += 1;
            return None;
        }
        let mut result: [Zeroizing<String>; N] = std::array::from_fn(|_| Zeroizing::default());
        for (slot, field) in result.iter_mut().zip(fields) {
            match self.decrypt(row, field) {
                Ok(value) => *slot = value,
                Err(Undecryptable) => {
                    self.skipped.undecryptable += 1;
                    return None;
                }
            }
        }
        Some(result)
    }

    fn export(mut self, records: &Records) -> Result<Export, Error> {
        self.skipped.unreadable = records.hosts.unreadable
            + records.groups.unreadable
            + records.configs.unreadable
            + records.identities.unreadable
            + records.keys.unreadable
            + records.snippets.unreadable;
        let (groups, group_index) = self.groups(&records.groups.rows);
        let (keys, key_index) = self.keys(&records.keys.rows);
        let identities = by_local_id(&records.identities.rows);
        let configs = by_local_id(&records.configs.rows);
        let mut hosts = Vec::new();
        for row in &records.hosts.rows {
            let config = match resolve(row, "ssh_config", &configs) {
                Ok(Some(index)) => &records.configs.rows[index],
                Ok(None) => {
                    self.skipped.not_ssh += 1;
                    continue;
                }
                Err(()) => {
                    self.skipped.unresolved += 1;
                    continue;
                }
            };
            let identity = match resolve(config, "identity", &identities) {
                Ok(index) => index.map(|index| &records.identities.rows[index]),
                Err(()) => {
                    self.skipped.unresolved += 1;
                    None
                }
            };
            let Some([label, address]) = self.decrypt_all(row, ["label", "address"]) else {
                continue;
            };
            let [username, password] = match identity {
                Some(identity) => {
                    let Some(fields) = self.decrypt_all(identity, ["username", "password"]) else {
                        continue;
                    };
                    fields
                }
                None => Default::default(),
            };
            let port = match config.get("port") {
                None | Some(Value::Null | Value::Undefined) => DEFAULT_PORT,
                Some(Value::Number(port))
                    if (1.0..=65535.0).contains(port) && port.fract() == 0.0 =>
                {
                    *port as u16
                }
                Some(_) => {
                    self.skipped.unreadable += 1;
                    continue;
                }
            };
            hosts.push(Host {
                label: label.to_string(),
                address: address.to_string(),
                port,
                username: username.to_string(),
                password,
                key: identity.and_then(|identity| {
                    resolve(identity, "ssh_key", &key_index).unwrap_or_else(|()| {
                        self.skipped.unresolved += 1;
                        None
                    })
                }),
                group: reference(row, "group").and_then(|id| group_index.get(&id).copied()),
            });
        }
        let snippets = records
            .snippets
            .rows
            .iter()
            .filter_map(|row| {
                let [label, script] = self.decrypt_all(row, ["label", "script"])?;
                Some(Snippet {
                    label: label.to_string(),
                    script: script.to_string(),
                })
            })
            .collect();
        if !self.opened && self.skipped.undecryptable != 0 {
            return Err(Error::WrongKey);
        }
        Ok(Export {
            hosts,
            groups,
            keys,
            snippets,
            skipped: self.skipped,
        })
    }

    fn groups(&mut self, rows: &[Value]) -> (Vec<Group>, HashMap<u64, usize>) {
        let mut labels = HashMap::new();
        for row in rows {
            if let Some(id) = row.get("local_id").and_then(Value::as_f64)
                && let Some([label]) = self.decrypt_all(row, ["label"])
            {
                labels.insert(id.to_bits(), (label.to_string(), row));
            }
        }
        let mut index = HashMap::new();
        let mut groups = Vec::new();
        let mut ids: Vec<u64> = labels.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            self.group(id, &labels, &mut index, &mut groups, &mut HashSet::new());
        }
        (groups, index)
    }

    fn group(
        &mut self,
        id: u64,
        labels: &HashMap<u64, (String, &Value)>,
        index: &mut HashMap<u64, usize>,
        groups: &mut Vec<Group>,
        visiting: &mut HashSet<u64>,
    ) -> Option<usize> {
        if let Some(&position) = index.get(&id) {
            return Some(position);
        }
        let (label, row) = labels.get(&id)?;
        if visiting.len() == MAX_GROUP_DEPTH || !visiting.insert(id) {
            return None;
        }
        let parent = reference(row, "parent_group")
            .or_else(|| reference(row, "group"))
            .and_then(|parent| self.group(parent, labels, index, groups, visiting));
        groups.push(Group {
            label: label.clone(),
            parent,
        });
        index.insert(id, groups.len() - 1);
        Some(groups.len() - 1)
    }

    fn keys(&mut self, rows: &[Value]) -> (Vec<Key>, HashMap<u64, usize>) {
        let mut keys = Vec::new();
        let mut index = HashMap::new();
        for row in rows {
            let Some(id) = row.get("local_id").and_then(Value::as_f64) else {
                self.skipped.unreadable += 1;
                continue;
            };
            let Some([label, private_key, passphrase]) =
                self.decrypt_all(row, ["label", "private_key", "passphrase"])
            else {
                continue;
            };
            if private_key.trim().is_empty() {
                self.skipped.unreadable += 1;
                continue;
            }
            index.insert(id.to_bits(), keys.len());
            keys.push(Key::new(label.to_string(), private_key, passphrase));
        }
        (keys, index)
    }
}

#[cfg(test)]
mod tests;
