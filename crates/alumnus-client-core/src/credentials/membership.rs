use crate::{
    ssh::{Target, agent_forwarding},
    store::Store,
};

use super::{
    MoveFailure, ProfileCredentials, SshSecret, forget_profile, profile_id, remove_passwords,
    session_password_id, stage_password,
};

pub struct ProfilePortMove {
    pub from: String,
    pub to: String,
    pub source: Target,
    pub connection: Option<uuid::Uuid>,
    source_agent: String,
}

impl ProfilePortMove {
    pub fn new(
        scope: &str,
        id: uuid::Uuid,
        source: Target,
        destination: &Target,
        connection: Option<uuid::Uuid>,
    ) -> Option<Self> {
        if source.port == destination.port
            || source.username != destination.username
            || crate::store::canonical_host(&source.host)
                != crate::store::canonical_host(&destination.host)
        {
            return None;
        }
        Some(Self {
            from: profile_id(scope, id, &source),
            to: profile_id(scope, id, destination),
            source_agent: agent_forwarding::preference_id(scope, id, &source),
            source,
            connection,
        })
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
        if let Some(connection) = self.connection {
            let mut tx = store.begin_write().await.map_err(|_| MoveFailure::Write)?;
            Store::track_cloud_secret(&mut tx, connection, SshSecret::Profile, &self.to)
                .await
                .map_err(|_| MoveFailure::Write)?;
            for pin in &pins {
                let id = session_password_id(&self.to, pin);
                Store::track_cloud_secret(&mut tx, connection, SshSecret::SessionPassword, &id)
                    .await
                    .map_err(|_| MoveFailure::Write)?;
            }
            tx.commit().await.map_err(|_| MoveFailure::Write)?;
        }
        let from = self.from.clone();
        let to = self.to.clone();
        let staged =
            tokio::task::spawn_blocking(move || stage(&from, &to, fingerprint.as_deref(), &pins))
                .await
                .map_err(|_| MoveFailure::Credentials)??;
        let result = write.await;
        let cleaned = if result.is_ok() {
            let agent = tokio::task::spawn_blocking(move || {
                agent_forwarding::set_enabled(&self.source_agent, false).is_ok()
            })
            .await
            .unwrap_or(false);
            forget_profile(store, self.from, self.source).await && agent
        } else {
            tokio::task::spawn_blocking(move || staged.rollback(&self.to))
                .await
                .unwrap_or(false)
        };
        Ok((result, cleaned))
    }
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
    from: &str,
    to: &str,
    fingerprint: Option<&str>,
    pins: &[String],
) -> Result<Staged, MoveFailure> {
    let mut staged = Staged::default();
    let profile = ProfileCredentials::load(from).map_err(|_| MoveFailure::Credentials)?;
    if let Some(mut profile) = profile {
        if profile.host_fingerprint.is_none() {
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
        let result = stage_password(from, to, pin);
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
