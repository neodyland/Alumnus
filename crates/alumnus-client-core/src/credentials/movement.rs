use std::collections::HashMap;

use crate::{
    replica::{self, MoveDestination, Replica, StorageMove, VaultMoveError},
    ssh::{Target, agent_forwarding, proxy::ProxyLogin, startup_snippet},
    store::Store,
};
use alumnus_sync_protocol::Document;
use uuid::Uuid;

use super::{self as credentials, ProfileCredentials, storage::team_login_username};

impl Replica {
    pub async fn move_into_vault_with_credentials(
        &self,
        source: Option<&Replica>,
        mut transfer: StorageMove,
        credentials: Vec<CredentialMove>,
        authorization: &mut crate::cloud::Authorization,
    ) -> Result<(Vec<Document>, bool), MoveFailure> {
        let (sources, copies) =
            copy_all_credentials(self.store(), &mut transfer, credentials).await?;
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
        mut transfer: StorageMove,
        credentials: Vec<CredentialMove>,
    ) -> Result<(Vec<Document>, bool), MoveFailure> {
        let (sources, copies) =
            copy_all_credentials(self.store(), &mut transfer, credentials).await?;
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

struct CredentialSource {
    profile: String,
    login_cleanup: PasswordLoginCleanup,
    target: Target,
    preferences: ProfilePreferences,
}

async fn forget_sources(store: &Store, sources: Vec<CredentialSource>) -> bool {
    let mut cleaned = true;
    for source in sources {
        cleaned &=
            forget_profile_with_login(store, source.profile, source.target, source.login_cleanup)
                .await;
        cleaned &= source.preferences.forget().await;
    }
    cleaned
}

async fn rollback(copies: Vec<CredentialCopy>) {
    if !copies.is_empty() {
        let _ = tokio::task::spawn_blocking(move || rollback_copies(copies)).await;
    }
}

pub async fn forget_profile(store: &Store, id: String, target: Target) -> bool {
    forget_profile_with_login(store, id, target, PasswordLoginCleanup::ProfileOnly).await
}

pub(super) enum PasswordLoginCleanup {
    ProfileOnly,
    Known(String),
    Stored {
        scope: String,
        host: Uuid,
        linked_username: Option<String>,
    },
}

impl PasswordLoginCleanup {
    fn associations(&self, target: &Target, profile: Option<&ProfileCredentials>) -> Vec<String> {
        match self {
            Self::ProfileOnly => Vec::new(),
            Self::Known(association) => vec![association.clone()],
            Self::Stored {
                scope,
                host,
                linked_username,
            } => linked_username
                .iter()
                .chain(profile.and_then(|profile| profile.username.as_ref()))
                .map(|username| {
                    let mut login = target.clone();
                    login.username.clone_from(username);
                    credentials::profile_id(scope, *host, &login)
                })
                .collect(),
        }
    }
}

pub(super) async fn forget_profile_with_login(
    store: &Store,
    id: String,
    target: Target,
    login: PasswordLoginCleanup,
) -> bool {
    let saved = store.saved_host_fingerprints(&target.host).await;
    let result = tokio::task::spawn_blocking(move || {
        let profile = ProfileCredentials::load(&id);
        let mut cleaned = profile.is_ok() && saved.is_ok();
        let profile = profile.ok().flatten();
        let logins = login.associations(&target, profile.as_ref());
        let pinned = profile.and_then(|profile| profile.host_fingerprint);
        let mut pins = saved.unwrap_or_default();
        if let Some(pin) = pinned
            && !pins.contains(&pin)
        {
            pins.push(pin);
        }
        cleaned &= credentials::remove_passwords(password_ids_to_forget(&id, &logins, &pins));
        cleaned & ProfileCredentials::default().save(&id)
    })
    .await;
    let cleaned = matches!(result, Ok(true));
    if !cleaned {
        tracing::warn!("Could not remove unused host credentials");
    }
    cleaned
}

fn password_ids_to_forget<'a>(
    profile: &'a str,
    logins: &'a [String],
    pins: &'a [String],
) -> impl Iterator<Item = String> + 'a {
    std::iter::once(profile)
        .chain(logins.iter().enumerate().filter_map(move |(index, login)| {
            (login != profile && !logins[..index].contains(login)).then_some(login.as_str())
        }))
        .flat_map(move |association| {
            pins.iter()
                .map(move |pin| credentials::session_password_id(association, pin))
        })
}

pub fn profile_target(document: &Document) -> Option<(Uuid, Target)> {
    profile_target_with_port(document, None)
}

pub fn profile_target_in(document: &Document, documents: &[Document]) -> Option<(Uuid, Target)> {
    profile_target_with_port(document, document.ssh_port_in(documents))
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

    fn source_login(&self, stored: Option<&ProfileCredentials>) -> Target {
        let mut target = self.source_target.clone();
        if self.source_team
            && let Some(username) = team_login_username(
                stored,
                self.linked_login
                    .as_ref()
                    .map(|login| login.username.as_str()),
            )
        {
            target.username = username.to_owned();
        }
        target
    }
}

pub struct CredentialMove {
    pub from: String,
    pub current: Option<ProfileCredentials>,
    pub password_edited: bool,
    pub same_target: bool,
    pub port_changed: bool,
    pub source_target: Target,
    pub source_id: Uuid,
    pub source_scope: String,
    pub destination_connection: Option<Uuid>,
    pub destination_id: Uuid,
    pub destination_scope: String,
    pub destination_target: Target,
    pub source_team: bool,
    pub destination_team: bool,
    pub linked_login: Option<MovedIdentityLogin>,
    pub source_preferences: ProfilePreferences,
    pub proxy_identities: Vec<Uuid>,
}

pub struct MovedIdentityLogin {
    pub username: String,
    pub retained: bool,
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
    login: PasswordLoginCleanup,
) -> bool {
    let profile = forget_profile_with_login(store, association, target, login).await;
    preferences.forget().await && profile
}

async fn copy_all_credentials(
    store: &Store,
    transfer: &mut StorageMove,
    plans: Vec<CredentialMove>,
) -> Result<(Vec<CredentialSource>, Vec<CredentialCopy>), MoveFailure> {
    if plans.is_empty() {
        return Ok((Vec::new(), Vec::new()));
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
    let (guard, snapshots) = tokio::task::spawn_blocking(move || {
        let snapshots = copies_with_passwords
            .into_iter()
            .map(|(mut plan, fingerprint, pins)| {
                let stored =
                    ProfileCredentials::load(&plan.from).map_err(|_| MoveFailure::Credentials)?;
                let source_login = plan.source_login(stored.as_ref());
                let value = credentials_for_destination(&mut plan, stored, fingerprint.as_deref())?;
                Ok((plan, pins, value, source_login))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((guard, snapshots))
    })
    .await
    .map_err(|_| MoveFailure::Credentials)??;
    let mut documents: HashMap<_, _> = transfer
        .items_mut()
        .filter_map(|item| match &mut item.destination {
            document @ Document::Profile { .. } => Some((document.key().id, document)),
            _ => None,
        })
        .collect();
    let mut prepared = Vec::with_capacity(snapshots.len());
    let mut associations = HashMap::new();
    for (plan, pins, value, source_login) in snapshots {
        let document = documents
            .remove(&plan.destination_id)
            .ok_or(MoveFailure::Changed)?;
        let move_plan = PreparedCredentialMove::new(plan, document, value, pins, source_login);
        let original = credentials::profile_id(
            &move_plan.plan.destination_scope,
            move_plan.plan.destination_id,
            &move_plan.plan.destination_target,
        );
        if original != move_plan.profile_destination {
            associations.insert(original, move_plan.profile_destination.clone());
        }
        prepared.push(move_plan);
    }
    transfer
        .rebind_identity_link_associations(&associations)
        .await
        .map_err(|_| MoveFailure::Credentials)?;
    let mut tx = store.begin_write().await.map_err(|_| MoveFailure::Write)?;
    for PreparedCredentialMove {
        plan,
        pins,
        profile_destination,
        remembered_password_destination,
        destination_preferences,
        ..
    } in &prepared
    {
        if let Some(connection) = plan.destination_connection {
            if let Some(id) = &destination_preferences.proxy {
                Store::track_cloud_secret(&mut tx, connection, credentials::SshSecret::Profile, id)
                    .await
                    .map_err(|_| MoveFailure::Credentials)?;
            }
            if plan.same_target {
                Store::track_cloud_secret(
                    &mut tx,
                    connection,
                    credentials::SshSecret::AgentForwarding,
                    &destination_preferences.agent,
                )
                .await
                .map_err(|_| MoveFailure::Credentials)?;
            }
            Store::track_cloud_secret(
                &mut tx,
                connection,
                crate::credentials::SshSecret::Profile,
                profile_destination,
            )
            .await
            .map_err(|_| MoveFailure::Credentials)?;
            for fingerprint in pins {
                let password =
                    credentials::session_password_id(remembered_password_destination, fingerprint);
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
        let mut copies = Vec::with_capacity(prepared.len());
        let mut sources = Vec::with_capacity(prepared.len());
        for move_plan in prepared {
            sources.push(move_plan.source());
            match copy_credentials(move_plan) {
                Ok(copy) => copies.push(copy),
                Err(error) => {
                    rollback_copies(copies);
                    return Err(error);
                }
            }
        }
        Ok((sources, copies))
    })
    .await
    .map_err(|_| MoveFailure::Credentials)?
}

struct PreparedCredentialMove {
    plan: CredentialMove,
    profile_destination: String,
    remembered_password_source: String,
    remembered_password_destination: String,
    destination_preferences: ProfilePreferences,
    value: Option<ProfileCredentials>,
    pins: Vec<String>,
}

impl PreparedCredentialMove {
    fn new(
        plan: CredentialMove,
        document: &mut Document,
        mut value: Option<ProfileCredentials>,
        mut pins: Vec<String>,
        source_login: Target,
    ) -> Self {
        if plan.preserves_remembered_password()
            && let Some(linked) = &plan.linked_login
            && !linked.retained
        {
            let credentials = value.get_or_insert_with(ProfileCredentials::default);
            if credentials
                .username
                .as_deref()
                .unwrap_or(&plan.destination_target.username)
                != linked.username
            {
                credentials.password = None;
                credentials.key = None;
            }
            credentials.username = Some(linked.username.clone());
        }
        let mut profile_target = plan.destination_target.clone();
        if plan.source_team != plan.destination_team
            && let Document::Profile { username, .. } = document
        {
            if plan.destination_team {
                if !username.is_empty() {
                    value
                        .get_or_insert_with(ProfileCredentials::default)
                        .username = Some(std::mem::take(username));
                }
                profile_target.username.clear();
            } else if let Some(private_username) =
                value.as_mut().and_then(|value| value.username.take())
            {
                profile_target.username.clone_from(&private_username);
                *username = private_username;
            }
        }
        let mut destination_login = profile_target.clone();
        if let Some(linked) = plan.linked_login.as_ref().filter(|login| login.retained) {
            destination_login.username.clone_from(&linked.username);
        } else if plan.destination_team
            && let Some(username) = value.as_ref().and_then(|value| value.username.as_ref())
        {
            destination_login.username.clone_from(username);
        }
        if source_login.username != destination_login.username {
            pins.clear();
        }
        Self {
            profile_destination: credentials::profile_id(
                &plan.destination_scope,
                plan.destination_id,
                &profile_target,
            ),
            remembered_password_source: credentials::profile_id(
                &plan.source_scope,
                plan.source_id,
                &source_login,
            ),
            remembered_password_destination: credentials::profile_id(
                &plan.destination_scope,
                plan.destination_id,
                &destination_login,
            ),
            destination_preferences: ProfilePreferences::new(
                &plan.destination_scope,
                document,
                &profile_target,
            ),
            plan,
            pins,
            value,
        }
    }

    fn source(&self) -> CredentialSource {
        CredentialSource {
            profile: self.plan.from.clone(),
            login_cleanup: if self.plan.source_team {
                PasswordLoginCleanup::Stored {
                    scope: self.plan.source_scope.clone(),
                    host: self.plan.source_id,
                    linked_username: self
                        .plan
                        .linked_login
                        .as_ref()
                        .map(|login| login.username.clone()),
                }
            } else {
                PasswordLoginCleanup::Known(self.remembered_password_source.clone())
            },
            target: self.plan.source_target.clone(),
            preferences: self.plan.source_preferences.clone(),
        }
    }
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
    PreparedCredentialMove {
        plan,
        profile_destination,
        remembered_password_source,
        remembered_password_destination,
        destination_preferences,
        value,
        pins,
    }: PreparedCredentialMove,
) -> Result<CredentialCopy, MoveFailure> {
    let mut copy = CredentialCopy::default();
    let proxy = match (
        &plan.source_preferences.proxy,
        &destination_preferences.proxy,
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
    if let Some(value) = value
        && (value.username.is_some() || value.password.is_some() || value.key.is_some())
    {
        if !value.save(&profile_destination) {
            return Err(MoveFailure::Credentials);
        }
        copy.profile = Some(profile_destination);
    }
    for pin in &pins {
        match credentials::stage_password(
            &remembered_password_source,
            &remembered_password_destination,
            pin,
        ) {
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
        let id = destination_preferences.agent;
        if agent_forwarding::set_enabled(&id, true).is_err() {
            copy.rollback();
            return Err(MoveFailure::Credentials);
        }
        copy.agent = Some(id);
    }
    Ok(copy)
}

fn credentials_for_destination(
    plan: &mut CredentialMove,
    stored: Option<ProfileCredentials>,
    fingerprint: Option<&str>,
) -> Result<Option<ProfileCredentials>, MoveFailure> {
    Ok(match plan.current.take() {
        Some(mut value) => {
            if plan.same_target && value.host_fingerprint.is_none() {
                value.host_fingerprint = stored.and_then(|stored| stored.host_fingerprint);
            }
            Some(value)
        }
        None if plan.same_target => stored,
        None if plan.port_changed => match stored {
            Some(mut value) => {
                if value.host_fingerprint.is_none()
                    && (value.key.is_some() || value.password.is_some())
                {
                    value.host_fingerprint =
                        Some(fingerprint.ok_or(MoveFailure::UnverifiedSource)?.to_owned());
                }
                Some(value)
            }
            None => None,
        },
        None => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_team_host_finds_passwords_for_its_linked_and_personal_logins() {
        let host = Uuid::new_v4();
        let target = Target {
            host: "example.test".into(),
            port: 2200,
            username: "shared".into(),
        };
        let association = credentials::profile_id("team", host, &target);
        let profile = ProfileCredentials {
            username: Some("alice".into()),
            ..Default::default()
        };
        let logins = PasswordLoginCleanup::Stored {
            scope: "team".into(),
            host,
            linked_username: Some("bob".into()),
        }
        .associations(&target, Some(&profile));
        let pin = "fingerprint";
        let removed: Vec<_> =
            password_ids_to_forget(&association, &logins, &[pin.into()]).collect();
        let expected = ["shared", "bob", "alice"].map(|username| {
            let login = Target {
                username: username.into(),
                ..target.clone()
            };
            credentials::session_password_id(&credentials::profile_id("team", host, &login), pin)
        });
        assert_eq!(removed, expected);
    }

    #[test]
    fn moving_a_team_host_uses_the_login_username_for_remembered_passwords() {
        let id = Uuid::new_v4();
        let destination_id = Uuid::new_v4();
        let key = Uuid::new_v4();
        let profile = profile_document(id, "");
        let (_, source_target) = profile_target(&profile).unwrap();
        for (scope, destination_team) in [("local", false), ("personal", false), ("team", true)] {
            let mut document = profile.clone();
            if let Document::Profile { id, .. } = &mut document {
                *id = destination_id;
            }
            let mut plan = CredentialMove {
                from: credentials::profile_id("source", id, &source_target),
                current: None,
                password_edited: false,
                same_target: true,
                port_changed: false,
                source_target: source_target.clone(),
                source_id: id,
                source_scope: "source".into(),
                destination_connection: None,
                destination_id,
                destination_scope: scope.into(),
                destination_target: source_target.clone(),
                source_team: true,
                destination_team,
                linked_login: None,
                source_preferences: ProfilePreferences::new("source", &profile, &source_target),
                proxy_identities: Vec::new(),
            };
            let stored = ProfileCredentials {
                username: Some("alice".into()),
                key: Some(key),
                ..ProfileCredentials::default()
            };
            let source_login = plan.source_login(Some(&stored));
            let value = credentials_for_destination(&mut plan, Some(stored.clone()), None)
                .unwrap_or_else(|_| panic!("unchanged credentials should be retained"));
            let prepared =
                PreparedCredentialMove::new(plan, &mut document, value, Vec::new(), source_login);
            let (_, target) = profile_target(&document).unwrap();
            let mut login = target.clone();
            login.username = "alice".into();
            let source = prepared.source();
            let pin = "host-key-fingerprint";
            let logins = source
                .login_cleanup
                .associations(&source.target, Some(&stored));
            let removed: Vec<_> =
                password_ids_to_forget(&source.profile, &logins, &[pin.into()]).collect();
            assert_eq!(
                removed,
                [
                    credentials::session_password_id(
                        &credentials::profile_id("source", id, &source_target),
                        pin
                    ),
                    credentials::session_password_id(
                        &credentials::profile_id("source", id, &login),
                        pin
                    ),
                ]
            );
            let value = prepared.value.unwrap();
            assert_eq!(
                prepared.profile_destination,
                credentials::profile_id(scope, destination_id, &target),
            );
            assert_eq!(
                prepared.remembered_password_source,
                credentials::profile_id("source", id, &login),
            );
            assert_eq!(
                prepared.remembered_password_destination,
                credentials::profile_id(scope, destination_id, &login),
            );
            assert_eq!(value.key, Some(key));
            if destination_team {
                assert_eq!(target.username, "");
                assert_eq!(value.username.as_deref(), Some("alice"));
            } else {
                assert_eq!(target.username, "alice");
                assert_eq!(value.username, None);
            }
        }
    }

    #[test]
    fn moving_a_personal_host_to_a_team_keeps_its_login_out_of_the_shared_document() {
        let id = Uuid::new_v4();
        let destination_id = Uuid::new_v4();
        let profile = profile_document(id, "alice");
        let (_, target) = profile_target(&profile).unwrap();
        for (source_scope, key) in [("local", None), ("personal", Some(Uuid::new_v4()))] {
            let from = credentials::profile_id(source_scope, id, &target);
            let plan = CredentialMove {
                from: from.clone(),
                current: None,
                password_edited: false,
                same_target: true,
                port_changed: false,
                source_target: target.clone(),
                source_id: id,
                source_scope: source_scope.into(),
                destination_connection: None,
                destination_id,
                destination_scope: "team".into(),
                destination_target: target.clone(),
                source_team: false,
                destination_team: true,
                linked_login: None,
                source_preferences: ProfilePreferences::new(source_scope, &profile, &target),
                proxy_identities: Vec::new(),
            };
            let stored = key.map(|key| ProfileCredentials {
                key: Some(key),
                ..Default::default()
            });
            let mut document = profile_document(destination_id, "alice");
            let source_login = plan.source_login(stored.as_ref());
            let prepared =
                PreparedCredentialMove::new(plan, &mut document, stored, Vec::new(), source_login);
            let (_, shared_target) = profile_target(&document).unwrap();
            assert!(shared_target.username.is_empty());
            let credentials = prepared.value.unwrap();
            assert_eq!(credentials.username.as_deref(), Some("alice"));
            assert_eq!(credentials.key, key);
            assert_eq!(
                prepared.profile_destination,
                credentials::profile_id("team", destination_id, &shared_target),
            );
            assert_eq!(prepared.remembered_password_source, from);
            assert_eq!(
                prepared.remembered_password_destination,
                credentials::profile_id("team", destination_id, &target),
            );
        }
    }

    #[test]
    fn moving_a_team_host_copies_the_remembered_password_for_its_linked_identity() {
        let profile = profile_document(Uuid::new_v4(), "");
        let (id, target) = profile_target(&profile).unwrap();
        let destination_id = Uuid::new_v4();
        for (destination_team, retained) in [(true, true), (true, false), (false, false)] {
            let plan = CredentialMove {
                from: credentials::profile_id("source", id, &target),
                current: None,
                password_edited: false,
                same_target: true,
                port_changed: false,
                source_target: target.clone(),
                source_id: id,
                source_scope: "source".into(),
                destination_connection: None,
                destination_id,
                destination_scope: "destination".into(),
                destination_target: target.clone(),
                source_team: true,
                destination_team,
                linked_login: Some(MovedIdentityLogin {
                    username: "alice".into(),
                    retained,
                }),
                source_preferences: ProfilePreferences::new("source", &profile, &target),
                proxy_identities: Vec::new(),
            };
            let source_login = plan.source_login(None);
            let mut document = profile_document(destination_id, "");
            let prepared = PreparedCredentialMove::new(
                plan,
                &mut document,
                None,
                vec!["pin".into()],
                source_login.clone(),
            );
            assert_eq!(source_login.username, "alice");
            assert_eq!(prepared.pins, ["pin"]);
            assert_eq!(
                prepared.remembered_password_source,
                credentials::profile_id("source", id, &source_login)
            );
            assert_eq!(
                prepared.remembered_password_destination,
                credentials::profile_id("destination", destination_id, &source_login)
            );
            let (_, saved_target) = profile_target(&document).unwrap();
            let saved_username = prepared
                .value
                .as_ref()
                .and_then(|value| value.username.as_deref());
            assert_eq!(
                saved_target.username,
                if destination_team { "" } else { "alice" }
            );
            assert_eq!(
                saved_username,
                (destination_team && !retained).then_some("alice")
            );
        }
    }

    fn profile_document(id: Uuid, username: &str) -> Document {
        Document::Profile {
            id,
            name: "Example".into(),
            host: "example.test".into(),
            port: Some(22),
            username: username.into(),
            group_id: None,
            backspace: None,
            terminal: Default::default(),
            proxy: None,
            tags: Vec::new(),
            jump_hosts: None,
            use_host_defaults: false,
            use_host_credentials: false,
            prefer_group_credentials: false,
        }
    }
}
