use crate::{
    replica::{self, MoveDestination, Replica, StorageMove, VaultMoveError},
    ssh::{Target, agent_forwarding, proxy::ProxyLogin, startup_snippet},
    store::Store,
};
use alumnus_sync_protocol::Document;
use uuid::Uuid;

use super::{self as credentials, ProfileCredentials};

impl Replica {
    pub async fn move_into_vault_with_credentials(
        &self,
        source: Option<&Replica>,
        transfer: StorageMove,
        credentials: Vec<CredentialMove>,
        authorization: &mut crate::cloud::Authorization,
    ) -> Result<(Vec<Document>, bool), MoveFailure> {
        let sources = credential_sources(&credentials);
        let copies = copy_all_credentials(self.store(), credentials).await?;
        match self.move_into_vault(source, transfer, authorization).await {
            Ok(document) => Ok((document, forget_sources(self.store(), sources).await)),
            Err(error) => {
                let failure = match error {
                    VaultMoveError::Offline => MoveFailure::Offline,
                    VaultMoveError::Prepare(error) => write_failure(error),
                    VaultMoveError::Unconfirmed => return Err(MoveFailure::Unconfirmed),
                };
                rollback(copies).await;
                Err(failure)
            }
        }
    }

    pub async fn move_with_credentials(
        &self,
        destination: MoveDestination,
        transfer: StorageMove,
        credentials: Vec<CredentialMove>,
    ) -> Result<(Vec<Document>, bool), MoveFailure> {
        let sources = credential_sources(&credentials);
        let copies = copy_all_credentials(self.store(), credentials).await?;
        match self.move_records(destination, transfer).await {
            Ok(moved) => Ok((moved.documents, forget_sources(self.store(), sources).await)),
            Err(error) => {
                rollback(copies).await;
                Err(write_failure(error))
            }
        }
    }
}

fn write_failure(error: replica::Error) -> MoveFailure {
    match error {
        replica::Error::Conflict => MoveFailure::Changed,
        _ => MoveFailure::Write,
    }
}

fn credential_sources(plans: &[CredentialMove]) -> Vec<(String, Target, ProfilePreferences)> {
    plans
        .iter()
        .map(|plan| {
            (
                plan.from.clone(),
                plan.source_target.clone(),
                plan.source_preferences.clone(),
            )
        })
        .collect()
}

async fn forget_sources(store: &Store, sources: Vec<(String, Target, ProfilePreferences)>) -> bool {
    let mut cleaned = true;
    for (id, target, preferences) in sources {
        cleaned &= forget_profile(store, id, target).await;
        cleaned &= tokio::task::spawn_blocking(move || preferences.remove())
            .await
            .unwrap_or(false);
    }
    cleaned
}

async fn rollback(copies: Vec<CredentialCopy>) {
    if !copies.is_empty() {
        let _ = tokio::task::spawn_blocking(move || rollback_copies(copies)).await;
    }
}

pub async fn forget_profile(store: &Store, id: String, target: Target) -> bool {
    let saved = store.saved_host_fingerprints(&target.host).await;
    let result = tokio::task::spawn_blocking(move || {
        let profile = ProfileCredentials::load(&id);
        let mut cleaned = profile.is_ok() && saved.is_ok();
        let pinned = profile
            .ok()
            .flatten()
            .and_then(|profile| profile.host_fingerprint);
        let mut pins = saved.unwrap_or_default();
        if let Some(pin) = pinned
            && !pins.contains(&pin)
        {
            pins.push(pin);
        }
        cleaned &= credentials::remove_passwords(
            pins.iter()
                .map(|pin| credentials::session_password_id(&id, pin)),
        );
        cleaned & ProfileCredentials::default().save(&id)
    })
    .await;
    let cleaned = matches!(result, Ok(true));
    if !cleaned {
        tracing::warn!("Could not remove unused host credentials");
    }
    cleaned
}

pub fn profile_target(document: &Document) -> Option<(Uuid, Target)> {
    profile_target_with_port(document, None)
}

pub fn profile_target_in(document: &Document, documents: &[Document]) -> Option<(Uuid, Target)> {
    let Document::Profile {
        port,
        group_id,
        use_host_defaults,
        ..
    } = document
    else {
        return None;
    };
    let inherited = if port.is_some() || *use_host_defaults {
        None
    } else {
        alumnus_sync_protocol::inherited_group_settings(documents, *group_id).port
    };
    profile_target_with_port(document, inherited)
}

pub fn profile_target_with_port(
    document: &Document,
    inherited: Option<u16>,
) -> Option<(Uuid, Target)> {
    let Document::Profile {
        id,
        host,
        port,
        username,
        ..
    } = document
    else {
        return None;
    };
    Some((
        *id,
        Target {
            host: host.clone(),
            port: port.or(inherited).unwrap_or(crate::ssh::DEFAULT_PORT),
            username: username.clone(),
        },
    ))
}

pub enum MoveFailure {
    Changed,
    Credentials,
    UnverifiedSource,
    Write,
    Offline,
    Unconfirmed,
}

impl CredentialMove {
    fn preserves_remembered_password(&self) -> bool {
        !self.password_edited && (self.same_target || self.port_changed)
    }
}

pub struct CredentialMove {
    pub from: String,
    pub to: String,
    pub current: Option<ProfileCredentials>,
    pub password_edited: bool,
    pub same_target: bool,
    pub port_changed: bool,
    pub source_target: Target,
    pub destination_connection: Option<Uuid>,
    pub source_preferences: ProfilePreferences,
    pub destination_preferences: ProfilePreferences,
    pub proxy_identities: Vec<Uuid>,
}

#[derive(Clone)]
pub struct ProfilePreferences {
    proxy: Option<String>,
    agent: String,
    startup: String,
}

impl ProfilePreferences {
    pub fn new(scope: &str, document: &Document, target: &Target) -> Self {
        let id = document.key().id;
        Self {
            proxy: document
                .proxy()
                .filter(|settings| settings.requires_authentication)
                .map(|settings| ProxyLogin::lookup_id(scope, id, settings)),
            agent: agent_forwarding::preference_id(scope, id, target),
            startup: startup_snippet::profile_id(scope, id),
        }
    }

    pub async fn forget(self) -> bool {
        tokio::task::spawn_blocking(move || self.remove())
            .await
            .unwrap_or(false)
    }

    fn remove(&self) -> bool {
        let proxy = self
            .proxy
            .as_ref()
            .is_none_or(|id| ProxyLogin::save(id, None).is_ok());
        let agent = agent_forwarding::set_enabled(&self.agent, false).is_ok();
        let startup = startup_snippet::forget(&self.startup).is_ok();
        proxy && agent && startup
    }
}

pub(super) async fn forget_profile_and_preferences(
    store: &Store,
    association: String,
    target: Target,
    preferences: ProfilePreferences,
) -> bool {
    let profile = forget_profile(store, association, target).await;
    preferences.forget().await && profile
}

async fn copy_all_credentials(
    store: &Store,
    plans: Vec<CredentialMove>,
) -> Result<Vec<CredentialCopy>, MoveFailure> {
    if plans.is_empty() {
        return Ok(Vec::new());
    }
    let mut copies_with_passwords = Vec::with_capacity(plans.len());
    for plan in plans {
        let fingerprint = store
            .saved_host_key(&plan.source_target.host, plan.source_target.port)
            .await
            .map_err(|_| MoveFailure::Write)?
            .map(|key| key.fingerprint);
        let pins = if plan.preserves_remembered_password() {
            store
                .saved_host_fingerprints(&plan.source_target.host)
                .await
                .map_err(|_| MoveFailure::Write)?
        } else {
            Vec::new()
        };
        copies_with_passwords.push((plan, fingerprint, pins));
    }
    let guard = store.ssh_secret_writes.clone().lock_owned().await;
    let mut tx = store.begin_write().await.map_err(|_| MoveFailure::Write)?;
    for (plan, _, pins) in &copies_with_passwords {
        if let Some(connection) = plan.destination_connection {
            if let Some(id) = &plan.destination_preferences.proxy {
                Store::track_cloud_secret(&mut tx, connection, credentials::SshSecret::Profile, id)
                    .await
                    .map_err(|_| MoveFailure::Credentials)?;
            }
            if plan.same_target {
                Store::track_cloud_secret(
                    &mut tx,
                    connection,
                    credentials::SshSecret::AgentForwarding,
                    &plan.destination_preferences.agent,
                )
                .await
                .map_err(|_| MoveFailure::Credentials)?;
            }
            Store::track_cloud_secret(
                &mut tx,
                connection,
                crate::credentials::SshSecret::Profile,
                &plan.to,
            )
            .await
            .map_err(|_| MoveFailure::Credentials)?;
            for fingerprint in pins {
                let password = credentials::session_password_id(&plan.to, fingerprint);
                Store::track_cloud_secret(
                    &mut tx,
                    connection,
                    crate::credentials::SshSecret::SessionPassword,
                    &password,
                )
                .await
                .map_err(|_| MoveFailure::Credentials)?;
            }
        }
    }
    tx.commit().await.map_err(|_| MoveFailure::Write)?;
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let mut copies = Vec::with_capacity(copies_with_passwords.len());
        for (plan, fingerprint, pins) in copies_with_passwords {
            match copy_credentials(plan, fingerprint.as_deref(), &pins) {
                Ok(copy) => copies.push(copy),
                Err(error) => {
                    rollback_copies(copies);
                    return Err(error);
                }
            }
        }
        Ok(copies)
    })
    .await
    .map_err(|_| MoveFailure::Credentials)?
}

fn rollback_copies(copies: Vec<CredentialCopy>) {
    for copy in copies {
        copy.rollback();
    }
}

#[derive(Default)]
struct CredentialCopy {
    profile: Option<String>,
    passwords: Vec<String>,
    proxy: Option<String>,
    agent: Option<String>,
}

impl CredentialCopy {
    fn rollback(self) {
        if let Some(id) = self.profile {
            ProfileCredentials::default().save(&id);
        }
        credentials::remove_passwords(self.passwords.into_iter());
        if let Some(id) = self.proxy {
            let _ = ProxyLogin::save(&id, None);
        }
        if let Some(id) = self.agent {
            let _ = agent_forwarding::set_enabled(&id, false);
        }
    }
}

fn copy_credentials(
    plan: CredentialMove,
    fingerprint: Option<&str>,
    pins: &[String],
) -> Result<CredentialCopy, MoveFailure> {
    let mut copy = CredentialCopy::default();
    let proxy = match (
        &plan.source_preferences.proxy,
        &plan.destination_preferences.proxy,
    ) {
        (Some(from), Some(to)) => {
            let login = ProxyLogin::load(from)
                .map_err(|_| MoveFailure::Credentials)?
                .ok_or(MoveFailure::Credentials)?;
            if matches!(login, ProxyLogin::Identity(id) if !plan.proxy_identities.contains(&id)) {
                return Err(MoveFailure::Changed);
            }
            Some((to, login))
        }
        (None, Some(_)) => return Err(MoveFailure::Credentials),
        _ => None,
    };
    let agent = plan.same_target
        && agent_forwarding::is_enabled(&plan.source_preferences.agent)
            .map_err(|_| MoveFailure::Credentials)?;
    let stored = ProfileCredentials::load(&plan.from).map_err(|_| MoveFailure::Credentials)?;
    let value = match plan.current {
        Some(mut value) => {
            if plan.same_target && value.host_fingerprint.is_none() {
                value.host_fingerprint = stored.and_then(|stored| stored.host_fingerprint);
            }
            Some(value)
        }
        None if plan.same_target => stored,
        None if plan.port_changed => match stored {
            Some(mut value) => {
                if value.host_fingerprint.is_none() {
                    value.host_fingerprint =
                        Some(fingerprint.ok_or(MoveFailure::UnverifiedSource)?.to_owned());
                }
                Some(value)
            }
            None => None,
        },
        None => None,
    };
    if let Some(value) = value
        && (value.password.is_some() || value.key.is_some())
    {
        if !value.save(&plan.to) {
            return Err(MoveFailure::Credentials);
        }
        copy.profile = Some(plan.to.clone());
    }
    for pin in pins {
        match credentials::stage_password(&plan.from, &plan.to, pin) {
            Ok(Some(destination)) => copy.passwords.push(destination),
            Ok(None) => {}
            Err(error) => {
                copy.rollback();
                return Err(error);
            }
        }
    }
    if let Some((id, login)) = proxy {
        if ProxyLogin::save(id, Some(&login)).is_err() {
            copy.rollback();
            return Err(MoveFailure::Credentials);
        }
        copy.proxy = Some(id.clone());
    }
    if agent {
        let id = plan.destination_preferences.agent;
        if agent_forwarding::set_enabled(&id, true).is_err() {
            copy.rollback();
            return Err(MoveFailure::Credentials);
        }
        copy.agent = Some(id);
    }
    Ok(copy)
}
