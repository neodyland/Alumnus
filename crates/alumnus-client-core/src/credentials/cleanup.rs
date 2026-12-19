use super::{self as credentials, ProfileCredentials};
use crate::{ssh::Target, store::Store};
use uuid::Uuid;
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
    pub(super) fn associations(
        &self,
        target: &Target,
        profile: Option<&ProfileCredentials>,
    ) -> Vec<String> {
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

pub(super) fn password_ids_to_forget<'a>(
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
}
