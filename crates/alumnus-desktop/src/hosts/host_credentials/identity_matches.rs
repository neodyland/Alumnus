use super::form::login_username;
use super::*;
impl Hosts {
    fn current_identity_link(
        &self,
        cx: &App,
    ) -> Option<(IdentityLink, String, Library, ProfileCredentials)> {
        let editor = self.editor.as_ref()?;
        if editor.profile.as_ref()?.credentials.username_invalid() {
            return None;
        }
        let (association, target) = self.form_association(cx)?;
        let mut credentials = self.draft_credentials(&association, cx)?;
        if credentials.host_fingerprint.as_deref() == Some("") {
            credentials.host_fingerprint = None;
        }
        let document = editor.document(cx).ok()?;
        let Document::Profile { name, .. } = document else {
            return None;
        };
        let link = IdentityLink {
            association,
            label: name,
            fingerprint: credentials.host_fingerprint.clone(),
        };
        let username = login_username(
            matches!(editor.library, Library::Team(..)),
            &target.username,
            &credentials,
        )
        .to_owned();
        Some((link, username, editor.library, credentials))
    }

    pub(super) fn create_host_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending
            || self.autosave.busy()
            || self.keychain.read(cx).busy()
            || self.credentials_dirty(cx)
        {
            return;
        }
        let Some((link, username, library, credentials)) = self.current_identity_link(cx) else {
            return;
        };
        let matches = self
            .editor
            .as_ref()
            .and_then(|editor| editor.profile.as_ref())
            .map(|profile| profile.credentials.identity_matches.clone())
            .unwrap_or_default();
        let keychain = self.keychain.read(cx);
        let links: Vec<_> = matches
            .into_iter()
            .filter(|matched| !keychain.has_identity_link(&matched.association))
            .map(|matched| {
                if matched.association == link.association {
                    link.clone()
                } else {
                    matched
                }
            })
            .collect();
        if links.len() < 2
            || !links
                .iter()
                .any(|matched| matched.association == link.association)
        {
            return;
        }
        let identity = Identity {
            label: String::new(),
            username,
            password: credentials.password,
            key: credentials.key,
            links,
        };
        self.switch_workspace_then(Workspace::Keychain, window, cx, move |hosts, window, cx| {
            hosts.keychain.update(cx, |keychain, cx| {
                keychain.new_identity(Some((identity, library.connection())), window, cx)
            });
        });
    }

    pub(super) fn refresh_identity_matches(&mut self, cx: &mut Context<Self>) {
        let current = self.current_identity_link(cx);
        let matching = current.as_ref().filter(|(link, username, _, credentials)| {
            !username.is_empty()
                && (credentials.password.is_some() || credentials.key.is_some())
                && !self.keychain.read(cx).has_identity_link(&link.association)
        });
        let Some((link, username, library, credentials)) = matching else {
            if let Some(profile) = self
                .editor
                .as_mut()
                .and_then(|editor| editor.profile.as_mut())
            {
                profile.credentials.clear_identity_suggestion();
            }
            return;
        };
        let Some(editor) = &self.editor else { return };
        let draft = editor.draft;
        let key = editor.key;
        let library = *library;
        let team = matches!(library, Library::Team(..));
        let candidates = self
            .library_documents(library)
            .iter()
            .filter_map(|document| {
                if document.key() == key {
                    return None;
                }
                let (id, other) = self.effective_profile_target(library, document)?;
                if !team && other.username != *username {
                    return None;
                }
                let association = self.association(library, id, &other)?;
                if association == link.association
                    || self.keychain.read(cx).has_identity_link(&association)
                {
                    return None;
                }
                let Document::Profile { name, .. } = document else {
                    return None;
                };
                let pending = self.draft_credentials(&association, cx);
                Some((association, name.clone(), other.username, pending))
            })
            .collect::<Vec<_>>();
        let sample = credentials.clone();
        let username = username.clone();
        let link = link.clone();
        let source = link.association.clone();
        let job = self.runtime.spawn_blocking(move || {
            let mut matches = vec![link];
            for (association, label, document_username, pending) in candidates {
                let candidate =
                    pending.or_else(|| ProfileCredentials::load(&association).ok().flatten());
                if let Some(candidate) = candidate
                    && matches_identity(team, &document_username, &candidate, &username, &sample)
                {
                    matches.push(IdentityLink {
                        association,
                        label,
                        fingerprint: candidate.host_fingerprint,
                    });
                }
            }
            matches
        });
        let task = cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(matches) = result
                    && this.show_details
                    && let Some(form) = this
                        .editor
                        .as_mut()
                        .filter(|editor| editor.draft == draft)
                        .and_then(|editor| editor.profile.as_mut())
                        .map(|profile| &mut profile.credentials)
                    && form.association.as_deref() == Some(&source)
                {
                    if matches.len() > 1 {
                        form.identity_matches = matches;
                    }
                    cx.notify();
                }
            });
        });
        if let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        {
            profile.credentials.identity_matches.clear();
            profile.credentials.identity_match_task = Some(task);
        }
    }
}
fn matches_identity(
    team: bool,
    document_username: &str,
    candidate: &ProfileCredentials,
    username: &str,
    sample: &ProfileCredentials,
) -> bool {
    login_username(team, document_username, candidate) == username
        && candidate.password == sample.password
        && candidate.key == sample.key
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn team_identity_candidates_must_match_the_personal_login() {
        let sample = ProfileCredentials {
            username: Some("alice".into()),
            key: Some(Uuid::new_v4()),
            ..Default::default()
        };
        let username = login_username(true, "shared", &sample);
        assert_eq!(username, "alice");
        let mut candidate = ProfileCredentials {
            username: Some("bob".into()),
            key: sample.key,
            ..Default::default()
        };
        assert!(!matches_identity(
            true, "shared", &candidate, username, &sample
        ));
        candidate.username = Some("alice".into());
        assert!(matches_identity(true, "", &candidate, username, &sample));
    }
}
