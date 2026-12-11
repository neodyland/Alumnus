use crate::{
    ssh::{Target, agent_forwarding},
    store::Store,
};

use super::{
    MoveFailure, ProfileCredentials, SshSecret,
    movement::{PasswordLoginCleanup, forget_profile_with_login},
    profile_id, remove_passwords, session_password_id, stage_password,
    storage::team_login_username,
};

pub struct ProfilePortMove {
    pub from: String,
    pub to: String,
    pub source: Target,
    pub connection: Option<uuid::Uuid>,
    source_agent: String,
    scope: String,
    host: uuid::Uuid,
    destination_port: u16,
    team: bool,
    linked_username: Option<String>,
}

impl ProfilePortMove {
    pub fn new(
        scope: &str,
        id: uuid::Uuid,
        source: Target,
        destination: &Target,
        connection: Option<uuid::Uuid>,
        team: bool,
        linked_username: Option<String>,
    ) -> Option<Self> {
        if !destination.is_port_change_from(&source) {
            return None;
        }
        Some(Self {
            from: profile_id(scope, id, &source),
            to: profile_id(scope, id, destination),
            source_agent: agent_forwarding::preference_id(scope, id, &source),
            source,
            connection,
            scope: scope.to_owned(),
            host: id,
            destination_port: destination.port,
            team,
            linked_username,
        })
    }

    pub async fn transfer_username<T, E>(
        self,
        store: &Store,
        pending_source: Option<ProfileCredentials>,
        write: impl Future<Output = Result<T, E>>,
    ) -> Result<(Result<T, E>, bool), MoveFailure> {
        let _guard = store.ssh_secret_writes.lock().await;
        let from = self.from;
        let to = self.to.clone();
        let credentials = tokio::task::spawn_blocking(move || {
            let destination =
                ProfileCredentials::load(&to).map_err(|_| MoveFailure::Credentials)?;
            if destination.is_some() {
                return Ok(None);
            }
            let source = match pending_source {
                Some(source) => Some(source),
                None => ProfileCredentials::load(&from).map_err(|_| MoveFailure::Credentials)?,
            };
            Ok(portable_username(source))
        })
        .await
        .map_err(|_| MoveFailure::Credentials)??;
        let Some(credentials) = credentials else {
            return Ok((write.await, true));
        };
        if let Some(connection) = self.connection {
            let mut tx = store.begin_write().await.map_err(|_| MoveFailure::Write)?;
            Store::track_cloud_secret(&mut tx, connection, SshSecret::Profile, &self.to)
                .await
                .map_err(|_| MoveFailure::Write)?;
            tx.commit().await.map_err(|_| MoveFailure::Write)?;
        }
        let to = self.to.clone();
        let written = tokio::task::spawn_blocking(move || credentials.save(&to))
            .await
            .map_err(|_| MoveFailure::Credentials)?;
        if !written {
            return Err(MoveFailure::Credentials);
        }
        let result = write.await;
        let cleaned = if result.is_err() {
            tokio::task::spawn_blocking(move || ProfileCredentials::default().save(&self.to))
                .await
                .unwrap_or(false)
        } else {
            true
        };
        Ok((result, cleaned))
    }

    fn remembered_password_associations(
        &self,
        profile: Option<&ProfileCredentials>,
    ) -> (String, String) {
        if self.team
            && let Some(username) = team_login_username(profile, self.linked_username.as_deref())
        {
            let mut target = self.source.clone();
            target.username = username.to_owned();
            let source = profile_id(&self.scope, self.host, &target);
            target.port = self.destination_port;
            return (source, profile_id(&self.scope, self.host, &target));
        }
        (self.from.clone(), self.to.clone())
    }

    pub async fn transfer<T, E>(
        self,
        store: &Store,
        fingerprint: Option<String>,
        write: impl Future<Output = Result<T, E>>,
    ) -> Result<(Result<T, E>, bool), MoveFailure> {
        let _guard = store.ssh_secret_writes.lock().await;
        // A password may already have followed this host to an unvisited port.
        let pins = store
            .saved_host_fingerprints(&self.source.host)
            .await
            .map_err(|_| MoveFailure::Write)?;
        let from = self.from.clone();
        let profile = tokio::task::spawn_blocking(move || ProfileCredentials::load(&from))
            .await
            .map_err(|_| MoveFailure::Credentials)?
            .map_err(|_| MoveFailure::Credentials)?;
        let (password_from, password_to) = self.remembered_password_associations(profile.as_ref());
        if let Some(connection) = self.connection {
            let mut tx = store.begin_write().await.map_err(|_| MoveFailure::Write)?;
            Store::track_cloud_secret(&mut tx, connection, SshSecret::Profile, &self.to)
                .await
                .map_err(|_| MoveFailure::Write)?;
            for pin in &pins {
                let id = session_password_id(&password_to, pin);
                Store::track_cloud_secret(&mut tx, connection, SshSecret::SessionPassword, &id)
                    .await
                    .map_err(|_| MoveFailure::Write)?;
            }
            tx.commit().await.map_err(|_| MoveFailure::Write)?;
        }
        let to = self.to.clone();
        let cleanup = PasswordLoginCleanup::Known(password_from.clone());
        let staged = tokio::task::spawn_blocking(move || {
            stage(
                profile,
                &to,
                (&password_from, &password_to),
                fingerprint.as_deref(),
                &pins,
            )
        })
        .await
        .map_err(|_| MoveFailure::Credentials)??;
        let result = write.await;
        let cleaned = if result.is_ok() {
            let agent = tokio::task::spawn_blocking(move || {
                agent_forwarding::set_enabled(&self.source_agent, false).is_ok()
            })
            .await
            .unwrap_or(false);
            forget_profile_with_login(store, self.from, self.source, cleanup).await && agent
        } else {
            tokio::task::spawn_blocking(move || staged.rollback(&self.to))
                .await
                .unwrap_or(false)
        };
        Ok((result, cleaned))
    }
}

fn portable_username(source: Option<ProfileCredentials>) -> Option<ProfileCredentials> {
    Some(ProfileCredentials {
        username: Some(source?.username?),
        ..Default::default()
    })
}

#[derive(Default)]
struct Staged {
    profile: bool,
    passwords: Vec<String>,
}

impl Staged {
    fn rollback(self, to: &str) -> bool {
        let profile = !self.profile || ProfileCredentials::default().save(to);
        let password = remove_passwords(self.passwords.into_iter());
        profile && password
    }
}

fn stage(
    profile: Option<ProfileCredentials>,
    to: &str,
    (password_from, password_to): (&str, &str),
    fingerprint: Option<&str>,
    pins: &[String],
) -> Result<Staged, MoveFailure> {
    let mut staged = Staged::default();
    if let Some(mut profile) = profile {
        if profile.host_fingerprint.is_none()
            && (profile.key.is_some() || profile.password.is_some())
        {
            profile.host_fingerprint =
                Some(fingerprint.ok_or(MoveFailure::UnverifiedSource)?.to_owned());
        }
        match ProfileCredentials::load(to).map_err(|_| MoveFailure::Credentials)? {
            Some(current) if current != profile => return Err(MoveFailure::Changed),
            Some(_) => {}
            None => {
                if !profile.save(to) {
                    return Err(MoveFailure::Credentials);
                }
                staged.profile = true;
            }
        }
    }
    for pin in pins {
        let result = stage_password(password_from, password_to, pin);
        match result {
            Ok(Some(password)) => staged.passwords.push(password),
            Ok(None) => {}
            Err(error) => {
                staged.rollback(to);
                return Err(error);
            }
        }
    }
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manual_port_edit_carries_the_personal_username_without_endpoint_credentials() {
        let old = ProfileCredentials {
            username: Some("alice".into()),
            password: Some(zeroize::Zeroizing::new("old password".into())),
            key: Some(uuid::Uuid::new_v4()),
            host_fingerprint: Some("old pin".into()),
        };
        let carried = portable_username(Some(old)).unwrap();
        assert_eq!(carried.username.as_deref(), Some("alice"));
        assert!(carried.password.is_none());
        assert!(carried.key.is_none());
        assert!(carried.host_fingerprint.is_none());
    }

    #[test]
    fn moving_a_team_host_to_an_inherited_port_uses_its_effective_personal_login() {
        let host = uuid::Uuid::new_v4();
        let source = Target {
            host: "ssh.example.test".into(),
            username: "shared".into(),
            port: 22,
        };
        let destination = Target {
            port: 2222,
            ..source.clone()
        };
        let profile = ProfileCredentials {
            username: Some("personal".into()),
            ..Default::default()
        };
        for (linked, stored, expected) in [
            (Some("identity"), None, "identity"),
            (Some("identity"), Some(&profile), "identity"),
            (None, Some(&profile), "personal"),
            (None, None, "shared"),
        ] {
            let movement = ProfilePortMove::new(
                "team",
                host,
                source.clone(),
                &destination,
                None,
                true,
                linked.map(str::to_owned),
            )
            .unwrap();
            assert_eq!(movement.from, profile_id("team", host, &source));
            assert_eq!(movement.to, profile_id("team", host, &destination));
            let login_source = Target {
                username: expected.into(),
                ..source.clone()
            };
            let login_destination = Target {
                port: destination.port,
                ..login_source.clone()
            };
            assert_eq!(
                movement.remembered_password_associations(stored),
                (
                    profile_id("team", host, &login_source),
                    profile_id("team", host, &login_destination)
                ),
            );
        }
    }
}
