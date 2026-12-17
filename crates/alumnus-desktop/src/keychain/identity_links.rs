use alumnus_client_core::private_vault::{Identity, IdentityLink, IdentityLinkEdit};

use super::{
    identities::{ConnectionIdentity, InheritedIdentityLink, MovingIdentityLink, RelinkedIdentity},
    private::StoredIdentity,
    *,
};
use crate::credentials::ProfileCredentials;

impl ConnectionIdentity {
    pub(crate) fn matches(&self, query: &str) -> bool {
        [&self.label, &self.username]
            .into_iter()
            .any(|value| value.to_lowercase().contains(query))
    }

    pub(crate) fn summary(&self, messages: &NativeI18n, key_label: Option<&str>) -> String {
        let method = key_label.map(str::to_owned).unwrap_or_else(|| {
            messages.format(&match (self.key, self.password) {
                (true, true) => tr!("identity_key_password"),
                (true, false) => tr!("identity_auth_key"),
                _ => tr!("password"),
            })
        });
        if self.label == self.username {
            method
        } else {
            messages.format(&tr!(
                "connection_identity_summary",
                username = self.username.as_str(),
                method = method.as_str()
            ))
        }
    }
}

impl Keychain {
    pub(crate) fn apply_identity_relinks(
        &mut self,
        changes: Vec<(IdentityLinkEdit, Identity)>,
        cx: &mut Context<Self>,
    ) {
        for (edit, identity) in changes {
            let (previous, updated) = edit.into_documents();
            if let Some(stored) = self
                .private
                .identities
                .iter_mut()
                .find(|stored| stored.document == previous)
            {
                stored.document = updated;
                stored.identity = identity;
            }
        }
        self.refresh_private(cx);
        cx.notify();
    }

    pub(crate) fn plan_identity_relinks(
        &self,
        moved: &[MovingIdentityLink],
        inherited: &[InheritedIdentityLink],
        target_personal: Option<Uuid>,
    ) -> (Vec<RelinkedIdentity>, Vec<(String, String)>) {
        let mut changes = Vec::new();
        let mut detached = Vec::new();
        for stored in &self.private.identities {
            let Some(target) = self.private.destination(stored.location) else {
                continue;
            };
            let visible = stored.location == PrivateLocation::Local
                || target_personal
                    .is_some_and(|id| stored.location == PrivateLocation::Personal(id));
            let mut identity = stored.identity.clone();
            let mut modified = false;
            identity.links.retain_mut(|link| {
                let Some(movement) = moved
                    .iter()
                    .find(|movement| movement.from == link.association)
                else {
                    return true;
                };
                modified = true;
                if let Some(to) = movement
                    .to
                    .as_ref()
                    .filter(|_| visible && (!movement.requires_pin || link.fingerprint.is_some()))
                {
                    link.association.clone_from(to);
                    link.label.clone_from(&movement.label);
                    true
                } else {
                    detached.push((movement.label.clone(), stored.identity.label.clone()));
                    false
                }
            });
            if visible {
                for new in inherited
                    .iter()
                    .filter(|new| new.identity == stored.document.key().id)
                {
                    if !identity
                        .links
                        .iter()
                        .any(|link| link.association == new.link.association)
                    {
                        identity.links.push(new.link.clone());
                        modified = true;
                    }
                }
            }
            if modified {
                changes.push(RelinkedIdentity {
                    vault: target.vault,
                    previous: stored.document.clone(),
                    identity,
                });
            }
        }
        (changes, detached)
    }
    pub(crate) fn pin_identity_if_unchanged(
        &mut self,
        association: &str,
        authenticated: &ProfileCredentials,
        fingerprint: String,
        cx: &mut Context<Self>,
    ) {
        if self.pending
            || self
                .identity_for(association)
                .is_none_or(|(_, _, current)| current != *authenticated)
        {
            return;
        }
        let Some(record) = self.private.identities.iter().find(|record| {
            record
                .identity
                .links
                .iter()
                .any(|link| link.association == association)
        }) else {
            return;
        };
        let mut identity = record.identity.clone();
        let Some(link) = identity
            .links
            .iter_mut()
            .find(|link| link.association == association && link.fingerprint.is_none())
        else {
            return;
        };
        link.fingerprint = Some(fingerprint);
        let (location, document) = (record.location, record.document.clone());
        let _ = self.write_identity(
            document.key().id,
            location,
            identity,
            Some((location, document)),
            None,
            cx,
        );
    }

    pub(crate) fn identity_for(
        &self,
        association: &str,
    ) -> Option<(String, String, ProfileCredentials)> {
        let (record, link) = self.linked_identity(association)?;
        let identity = &record.identity;
        Some((
            identity.label.clone(),
            identity.username.clone(),
            ProfileCredentials {
                username: None,
                password: identity.password.clone(),
                key: identity.key,
                host_fingerprint: link.fingerprint.clone(),
            },
        ))
    }

    pub(crate) fn linked_username<'a>(&'a self, association: &'a str) -> Option<&'a str> {
        self.linked_identity(association)
            .map(|(record, _)| record.identity.username.as_str())
    }

    pub(super) fn linked_identities<'a>(
        &'a self,
        association: &'a str,
    ) -> impl Iterator<Item = (&'a StoredIdentity, &'a IdentityLink)> + 'a {
        self.private.identities.iter().filter_map(move |record| {
            let link = record
                .identity
                .links
                .iter()
                .find(|link| link.association == association)?;
            Some((record, link))
        })
    }

    pub(super) fn linked_identity<'a>(
        &'a self,
        association: &'a str,
    ) -> Option<(&'a StoredIdentity, &'a IdentityLink)> {
        let mut matches = self.linked_identities(association);
        let linked = matches.next()?;
        matches.next().is_none().then_some(linked)
    }

    pub(crate) fn linked_identity_summaries<'a>(
        &'a self,
        association: &'a str,
    ) -> impl Iterator<Item = (Uuid, &'a str)> + 'a {
        self.linked_identities(association)
            .map(|(record, _)| (record.document.key().id, record.identity.label.as_str()))
    }

    pub(crate) fn has_identity_link(&self, association: &str) -> bool {
        self.linked_identities(association).next().is_some()
    }

    pub(crate) fn has_ambiguous_identity_links(&self, association: &str) -> bool {
        self.linked_identities(association).nth(1).is_some()
    }

    pub(crate) fn identity_usage(
        &self,
        cloud: Option<Uuid>,
        id: Uuid,
    ) -> Option<crate::library_usage::Item> {
        self.identities_in_scope(cloud)
            .find(|record| record.document.key().id == id)
            .map(|record| record.usage_item())
    }

    pub(crate) fn linked_identity_usage(
        &self,
        association: &str,
    ) -> Option<crate::library_usage::Item> {
        self.linked_identity(association)
            .map(|(record, _)| record.usage_item())
    }

    pub(crate) fn identity_in_scope(&self, cloud: Option<Uuid>, id: Uuid) -> Option<&Identity> {
        self.identities_in_scope(cloud)
            .find(|record| record.document.key().id == id)
            .map(|record| &record.identity)
    }

    pub(crate) fn connection_identity(
        &self,
        cloud: Option<Uuid>,
        id: Uuid,
        association: Option<&str>,
    ) -> Option<(String, ProfileCredentials)> {
        let identity = self.identity_in_scope(cloud, id)?;
        Some((
            identity.username.clone(),
            Self::identity_credentials(identity, association),
        ))
    }

    pub(crate) fn identity_credentials(
        identity: &Identity,
        association: Option<&str>,
    ) -> ProfileCredentials {
        ProfileCredentials {
            username: None,
            password: identity.password.clone(),
            key: identity.key,
            host_fingerprint: identity
                .links
                .iter()
                .find(|link| association == Some(link.association.as_str()))
                .and_then(|link| link.fingerprint.clone()),
        }
    }

    pub(crate) fn identity_options(&self, cloud: Option<Uuid>) -> Vec<(Uuid, String)> {
        let mut options = self
            .identities_in_scope(cloud)
            .map(|record| (record.document.key().id, record.identity.label.clone()))
            .collect::<Vec<_>>();
        options.sort_by_cached_key(|(_, name)| name.to_lowercase());
        options
    }

    pub(crate) fn connection_identities(&self, cloud: Option<Uuid>) -> Vec<ConnectionIdentity> {
        let mut identities: Vec<_> = self
            .identities_in_scope(cloud)
            .map(|record| {
                let identity = &record.identity;
                ConnectionIdentity {
                    id: record.document.key().id,
                    label: identity.label.clone(),
                    username: identity.username.clone(),
                    password: identity.password.is_some(),
                    key: identity.key.is_some(),
                }
            })
            .collect();
        identities.sort_by_cached_key(|identity| identity.label.to_lowercase());
        identities
    }

    pub(super) fn identities_in_scope(
        &self,
        cloud: Option<Uuid>,
    ) -> impl Iterator<Item = &StoredIdentity> {
        self.private.identities.iter().filter(move |record| {
            record.location == PrivateLocation::Local
                || cloud.is_some_and(|id| record.location == PrivateLocation::Personal(id))
        })
    }
}
