use uuid::Uuid;

use crate::credentials;

use super::Target;

pub(crate) const STARTUP_SNIPPET_APPROVAL: &str = "Alumnus SSH startup snippet";

#[derive(Clone)]
pub struct Approval {
    profile: String,
    value: String,
}

impl Approval {
    pub fn new(
        scope: &str,
        profile: Uuid,
        target: &Target,
        host_fingerprint: &str,
        snippet: Uuid,
        script: &str,
    ) -> Self {
        Self {
            profile: profile_id(scope, profile),
            value: credentials::identifier(&[
                &credentials::profile_id(scope, profile, target),
                host_fingerprint,
                &snippet.to_string(),
                script,
            ]),
        }
    }

    pub fn is_approved(&self) -> Result<bool, credentials::CredentialError> {
        Ok(
            credentials::get_optional(STARTUP_SNIPPET_APPROVAL, &self.profile)?
                .is_some_and(|value| value.as_str() == self.value),
        )
    }

    pub async fn remember(
        self,
        store: &crate::store::Store,
        connection: Option<Uuid>,
    ) -> Result<(), crate::store::StoreError> {
        store
            .write_ssh_secret(
                connection,
                credentials::SshSecret::StartupSnippet,
                self.profile,
                move |id| credentials::set(STARTUP_SNIPPET_APPROVAL, id, &self.value).is_ok(),
            )
            .await
    }
}

pub(crate) fn profile_id(scope: &str, profile: Uuid) -> String {
    credentials::identifier(&[scope, &profile.to_string()])
}

pub(crate) fn forget(id: &str) -> keyring::Result<()> {
    credentials::forget(STARTUP_SNIPPET_APPROVAL, id)
}
