use super::*;

pub const SSH_PASSWORD: &str = "Alumnus SSH password";
pub(crate) const PROFILE_CREDENTIALS: &str = "Alumnus SSH profile";
pub(super) static PROFILE_WRITES: Mutex<()> = Mutex::new(());

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProfileCredentials {
    pub username: Option<String>,
    pub password: Option<Zeroizing<String>>,
    pub key: Option<Uuid>,
    pub host_fingerprint: Option<String>,
}

pub fn team_login_username<'a>(
    profile: Option<&'a ProfileCredentials>,
    linked_username: Option<&'a str>,
) -> Option<&'a str> {
    linked_username.or_else(|| profile?.username.as_deref())
}

#[derive(Serialize, Deserialize)]
pub(super) struct ProfileRecord<P> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) username: Option<String>,
    pub(super) password: Option<P>,
    pub(super) key: Option<Uuid>,
    pub(super) host_fingerprint: Option<String>,
}

impl ProfileCredentials {
    /// Call off the UI thread. A preferred group must bypass even stale stored host secrets.
    pub fn resolve_host(
        association: &str,
        prefer_group: bool,
        configured: Option<Self>,
    ) -> Result<Option<Self>, CredentialError> {
        match (prefer_group, configured) {
            (true, _) => Ok(None),
            (_, Some(host)) => Ok(Some(host)),
            (_, None) => Self::load(association),
        }
    }

    pub async fn save_for_connection(
        &self,
        store: &crate::store::Store,
        connection: Option<Uuid>,
        id: String,
    ) -> Result<(), crate::store::StoreError> {
        let value = self.clone();
        store
            .write_ssh_secret(
                connection,
                crate::credentials::SshSecret::Profile,
                id,
                move |id| value.save(id),
            )
            .await
    }

    /// Makes `key` the profile's sign-in key and keeps the rest of its saved credentials.
    pub async fn save_key_for_connection(
        store: &crate::store::Store,
        connection: Option<Uuid>,
        id: String,
        key: Uuid,
        host_fingerprint: Option<String>,
    ) -> Result<(), crate::store::StoreError> {
        store
            .write_ssh_secret(
                connection,
                crate::credentials::SshSecret::Profile,
                id,
                move |id| {
                    let Ok(_guard) = PROFILE_WRITES.lock() else {
                        return false;
                    };
                    Self::load(id).is_ok_and(|current| {
                        current
                            .unwrap_or_default()
                            .with_key(key, host_fingerprint)
                            .is_none_or(|value| value.write(id))
                    })
                },
            )
            .await
    }

    /// These credentials with `key` as the sign-in key, or `None` when it already is. A
    /// pinned host fingerprint stays; an unpinned record is pinned to `host_fingerprint`.
    pub(super) fn with_key(self, key: Uuid, host_fingerprint: Option<String>) -> Option<Self> {
        (self.key != Some(key)).then(|| Self {
            key: Some(key),
            host_fingerprint: self.host_fingerprint.or(host_fingerprint),
            ..self
        })
    }

    pub fn load(id: &str) -> Result<Option<Self>, CredentialError> {
        let Some(raw) = get_optional(PROFILE_CREDENTIALS, id)? else {
            return Ok(None);
        };
        let record: ProfileRecord<Zeroizing<String>> = serde_json::from_str(&raw)?;
        Ok(Some(Self {
            username: record.username,
            password: record.password,
            key: record.key,
            host_fingerprint: record.host_fingerprint,
        }))
    }

    pub fn save(&self, id: &str) -> bool {
        let Ok(_guard) = PROFILE_WRITES.lock() else {
            return false;
        };
        self.write(id)
    }

    pub fn pin_if_unchanged(&self, id: &str, fingerprint: String) {
        let Ok(_guard) = PROFILE_WRITES.lock() else {
            return;
        };
        if self.host_fingerprint.is_none()
            && let Ok(Some(mut current)) = Self::load(id)
            && current == *self
        {
            current.host_fingerprint = Some(fingerprint);
            current.write(id);
        }
    }

    pub(super) fn write(&self, id: &str) -> bool {
        if self.username.is_none() && self.password.is_none() && self.key.is_none() {
            return forget(PROFILE_CREDENTIALS, id).is_ok();
        }
        let record = ProfileRecord {
            username: self.username.clone(),
            password: self.password.as_deref().map(String::as_str),
            key: self.key,
            host_fingerprint: self.host_fingerprint.as_deref().map(str::to_owned),
        };
        serde_json::to_string(&record)
            .ok()
            .map(Zeroizing::new)
            .is_some_and(|raw| set(PROFILE_CREDENTIALS, id, &raw).is_ok())
    }
}

pub async fn save_session_password(
    store: &crate::store::Store,
    connection: Option<Uuid>,
    id: String,
    password: Zeroizing<String>,
) -> Result<(), crate::store::StoreError> {
    store
        .write_ssh_secret(
            connection,
            crate::credentials::SshSecret::SessionPassword,
            id,
            move |id| set(SSH_PASSWORD, id, &password).is_ok(),
        )
        .await
}

#[derive(Clone, Copy)]
pub(crate) enum SshSecret {
    Profile = 0,
    SessionPassword = 1,
    AgentForwarding = 2,
    StartupSnippet = 3,
}

impl SshSecret {
    pub(crate) fn remove(
        secrets: &dyn SecretStore,
        category: i64,
        id: &str,
    ) -> keyring::Result<()> {
        let category = match category {
            0 => PROFILE_CREDENTIALS,
            1 => SSH_PASSWORD,
            2 => crate::ssh::agent_forwarding::PREFERENCE,
            3 => crate::ssh::startup_snippet::STARTUP_SNIPPET_APPROVAL,
            _ => {
                return Err(keyring::Error::Invalid(
                    "category".into(),
                    "Invalid SSH secret category".into(),
                ));
            }
        };
        secrets.remove(category, id)
    }
}

pub fn identifier(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    let bytes: [u8; 32] = hash.finalize().into();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn telnet_id(scope: &str, id: Uuid, host: &str, port: u16) -> String {
    identifier(&[
        "telnet-v1",
        scope,
        &id.to_string(),
        &canonical_host(alumnus_sync_protocol::unbracket_host(host)),
        &port.to_string(),
    ])
}

pub fn telnet_profile_id(
    scope: &str,
    document: &alumnus_sync_protocol::Document,
) -> Option<String> {
    let (host, port) = document.telnet_endpoint()?;
    Some(telnet_id(scope, document.key().id, host, port))
}

pub fn profile_id(scope: &str, id: Uuid, target: &Target) -> String {
    identifier(&[
        scope,
        &id.to_string(),
        &canonical_host(&target.host),
        &target.port.to_string(),
        &target.username,
    ])
}

pub fn session_password_id(association: &str, fingerprint: &str) -> String {
    identifier(&[association, fingerprint])
}

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("Credential store access failed")]
    Store(#[from] keyring::Error),
    #[error("Saved credentials are invalid")]
    Invalid(#[from] serde_json::Error),
}

pub fn get_optional(category: &str, id: &str) -> keyring::Result<Option<Zeroizing<String>>> {
    match get(category, id) {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn get(category: &str, id: &str) -> keyring::Result<Zeroizing<String>> {
    let mut value = SystemSecretStore.read(category, id)?;
    String::from_utf8(std::mem::take(&mut *value))
        .map(Zeroizing::new)
        .map_err(|error| {
            drop(Zeroizing::new(error.into_bytes()));
            keyring::Error::Invalid("secret".into(), "The saved secret is not text".into())
        })
}

pub fn set(category: &str, id: &str, value: &str) -> keyring::Result<()> {
    SystemSecretStore.write(category, id, value.as_bytes())
}

pub fn forget(category: &str, id: &str) -> keyring::Result<()> {
    SystemSecretStore.remove(category, id)
}

static DEVICE_PROFILE: std::sync::OnceLock<Uuid> = std::sync::OnceLock::new();

pub fn set_device_profile(profile: Uuid) {
    let _ = DEVICE_PROFILE.set(profile);
}

fn entry(category: &str, id: &str) -> keyring::Result<Entry> {
    match DEVICE_PROFILE.get() {
        Some(profile) => Entry::new(category, &format!("{profile}/{id}")),
        None => Entry::new(category, id),
    }
}

pub trait SecretStore: Send + Sync {
    fn read(&self, category: &str, id: &str) -> keyring::Result<Zeroizing<Vec<u8>>>;
    fn write(&self, category: &str, id: &str, value: &[u8]) -> keyring::Result<()>;
    fn remove(&self, category: &str, id: &str) -> keyring::Result<()>;
}

/// The secrets of this process, kept by [`use_local_secrets`].
pub struct SystemSecretStore;

impl SecretStore for SystemSecretStore {
    fn read(&self, category: &str, id: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        super::local_secrets::installed()?.read(category, id)
    }

    fn write(&self, category: &str, id: &str, value: &[u8]) -> keyring::Result<()> {
        super::local_secrets::installed()?.write(category, id, value)
    }

    fn remove(&self, category: &str, id: &str) -> keyring::Result<()> {
        super::local_secrets::installed()?.remove(category, id)
    }
}

/// The OS keychain, which holds the master key and the items written before it existed.
pub(super) struct SystemKeychain;

impl SecretStore for SystemKeychain {
    fn read(&self, category: &str, id: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        entry(category, id)?.get_secret().map(Zeroizing::new)
    }

    fn write(&self, category: &str, id: &str, value: &[u8]) -> keyring::Result<()> {
        entry(category, id)?.set_secret(value)
    }

    fn remove(&self, category: &str, id: &str) -> keyring::Result<()> {
        match entry(category, id)?.delete_credential() {
            Err(keyring::Error::NoEntry) => Ok(()),
            result => result,
        }
    }
}

pub(super) fn stage_password(
    from: &str,
    to: &str,
    pin: &str,
) -> Result<Option<String>, MoveFailure> {
    let source = session_password_id(from, pin);
    let Some(password) =
        get_optional(SSH_PASSWORD, &source).map_err(|_| MoveFailure::Credentials)?
    else {
        return Ok(None);
    };
    let destination = session_password_id(to, pin);
    match get_optional(SSH_PASSWORD, &destination).map_err(|_| MoveFailure::Credentials)? {
        Some(current) if current != password => Err(MoveFailure::Changed),
        Some(_) => Ok(None),
        None => {
            set(SSH_PASSWORD, &destination, &password).map_err(|_| MoveFailure::Credentials)?;
            Ok(Some(destination))
        }
    }
}

pub(super) fn remove_passwords(ids: impl Iterator<Item = String>) -> bool {
    let mut clean = true;
    for id in ids {
        clean &= forget(SSH_PASSWORD, &id).is_ok();
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telnet_logins_are_separate_from_ssh_and_bound_to_the_endpoint() {
        let id = Uuid::new_v4();
        let login = telnet_id("local", id, "Router.test", 23);
        assert_eq!(login, telnet_id("local", id, "router.test", 23));
        assert_ne!(login, telnet_id("local", id, "router.test", 2323));
        assert_ne!(login, telnet_id("local", id, "other.test", 23));
        assert_ne!(login, telnet_id("team", id, "router.test", 23));
        assert_ne!(
            login,
            profile_id(
                "local",
                id,
                &Target {
                    host: "router.test".into(),
                    port: 23,
                    username: String::new()
                }
            )
        );
    }

    #[test]
    fn a_chosen_key_replaces_only_the_saved_key() {
        let old = Uuid::from_u128(1);
        let chosen = Uuid::from_u128(2);
        let saved = ProfileCredentials {
            username: Some("deploy".into()),
            password: Some(Zeroizing::new("hunter2".into())),
            key: Some(old),
            host_fingerprint: Some("pinned".into()),
        };
        let updated = saved.clone().with_key(chosen, Some("current".into()));
        assert!(
            updated
                == Some(ProfileCredentials {
                    key: Some(chosen),
                    ..saved.clone()
                })
        );
        assert!(updated.unwrap().with_key(chosen, None).is_none());
    }

    #[test]
    fn a_first_saved_key_pins_the_host() {
        let chosen = Uuid::from_u128(2);
        assert!(
            ProfileCredentials::default().with_key(chosen, Some("current".into()))
                == Some(ProfileCredentials {
                    key: Some(chosen),
                    host_fingerprint: Some("current".into()),
                    ..ProfileCredentials::default()
                })
        );
    }
}

#[test]
fn preferred_group_suppresses_a_configured_host_and_linked_login_wins() {
    let host = ProfileCredentials {
        username: Some("personal".into()),
        ..Default::default()
    };
    assert_eq!(
        team_login_username(Some(&host), Some("linked")),
        Some("linked")
    );
    assert_eq!(team_login_username(Some(&host), None), Some("personal"));
    assert!(
        ProfileCredentials::resolve_host("", true, Some(host.clone()))
            .unwrap()
            .is_none()
    );
    assert!(ProfileCredentials::resolve_host("", false, Some(host.clone())).unwrap() == Some(host));
}
