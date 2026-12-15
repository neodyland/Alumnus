use alumnus_client_core::{
    credentials::ProfileCredentials,
    host_import::{self, Mode, Reconciled},
};
use gpui::{App, prelude::*};
use std::collections::HashMap;
use uuid::Uuid;

use super::{ImportPage, Source, Stage};
use crate::{
    hosts::{Hosts, Library, tabs::RecentHost},
    tr,
};

#[derive(Default)]
pub(super) struct ImportLogins {
    profiles: Vec<(Uuid, String, Option<String>)>,
    usernames: HashMap<Uuid, String>,
    loading: Option<gpui::Task<()>>,
    failed: bool,
}

impl ImportLogins {
    pub(super) fn blocks_import(&self, mode: Mode) -> bool {
        self.loading.is_some() || (self.failed && mode == Mode::Replace)
    }
}

/// How an import lands in the destination: the reconciled documents, and for each planned key the
/// Keychain entry it duplicates.
pub(super) struct Matched {
    pub(super) reconciled: Reconciled,
    pub(super) keys: Vec<Option<Uuid>>,
}

impl Matched {
    pub(super) fn new(
        source: &Source,
        mode: Mode,
        library: Library,
        hosts: &Hosts,
        logins: &ImportLogins,
        cx: &App,
    ) -> Self {
        let documents = source.preview().documents();
        let existing = hosts.library_documents(library);
        let keychain = hosts.keychain.read(cx);
        Self {
            reconciled: host_import::reconcile_with_usernames(
                documents,
                existing,
                mode,
                &logins.usernames,
            ),
            keys: source.plan.existing_keys(keychain.entries()),
        }
    }

    fn duplicate_keys(&self) -> usize {
        self.keys.iter().flatten().count()
    }

    /// Existing records the import updates, merges into, or reuses in Replace mode.
    fn replaced(&self) -> usize {
        self.reconciled.remap.len() + self.duplicate_keys()
    }
}

impl ImportPage {
    pub(super) fn refresh_logins(&mut self, cx: &mut Context<Self>) {
        let library = self.destination;
        let Stage::Review(source) = &self.stage else {
            self.logins = ImportLogins::default();
            return;
        };
        if source.preview().hosts == 0 {
            self.logins = ImportLogins::default();
            return;
        }
        let Some(owner) = self.hosts.upgrade() else {
            return;
        };
        let hosts = owner.read(cx);
        if self.destination_required || !hosts.cloud.can_write(library) {
            self.logins = ImportLogins::default();
            return;
        }
        let keychain = hosts.keychain.read(cx);
        let candidates = host_import::matching_profiles(
            source.preview().documents(),
            hosts.library_documents(library),
        );
        if !matches!(library, Library::Team(..)) {
            let usernames = candidates
                .filter_map(|(document, id, mut target)| {
                    hosts.profile_session_credentials(
                        RecentHost { library, id },
                        document,
                        &mut target,
                        cx,
                    )?;
                    Some((id, target.username))
                })
                .collect();
            self.logins = ImportLogins {
                usernames,
                ..Default::default()
            };
            return;
        }
        let profiles: Vec<_> = candidates
            .filter_map(|(_, id, target)| {
                let association = hosts.association(library, id, &target)?;
                let username = keychain
                    .linked_username(&association)
                    .map(str::to_owned)
                    .or_else(|| hosts.draft_credentials(&association, cx)?.username);
                Some((id, association, username))
            })
            .collect();
        if self.logins.profiles == profiles {
            return;
        }
        self.logins = ImportLogins::default();
        if profiles.is_empty() {
            return;
        }
        self.logins.profiles = profiles.clone();
        let job = self.runtime.spawn_blocking(move || {
            let mut usernames = HashMap::new();
            for (id, association, known) in profiles {
                let username = match known {
                    Some(username) => Some(username),
                    None => {
                        ProfileCredentials::load(&association)?.and_then(|value| value.username)
                    }
                };
                if let Some(username) = username {
                    usernames.insert(id, username);
                }
            }
            Ok::<_, alumnus_client_core::credentials::CredentialError>(usernames)
        });
        self.logins.loading = Some(cx.spawn(async move |page, cx| {
            let result = job.await;
            let _ = page.update(cx, |page, cx| {
                page.logins.loading = None;
                match result {
                    Ok(Ok(names)) => page.logins.usernames = names,
                    _ => page.logins.failed = true,
                }
                cx.notify();
            });
        }));
    }

    /// The notice for records that already exist in the destination, if any do.
    pub(super) fn duplicates(&self, source: &Source, cx: &App) -> Option<String> {
        if self.destination_required && !source.preview().documents().is_empty() {
            return None;
        }
        let hosts = self.hosts.upgrade()?;
        let hosts = hosts.read(cx);
        if self.logins.loading.is_some() {
            return Some(self.text(tr!("team_credential_loading")));
        }
        if self.logins.failed {
            return Some(self.text(tr!("keychain_credential_error")));
        }
        let matched = Matched::new(source, self.mode, self.destination, hosts, &self.logins, cx);
        match self.mode {
            Mode::Add => {
                let duplicates = matched.reconciled.duplicates;
                let records: Vec<_> = [
                    (
                        duplicates.hosts,
                        tr!("import_duplicate_hosts", count = duplicates.hosts),
                    ),
                    (
                        duplicates.groups,
                        tr!("import_duplicate_groups", count = duplicates.groups),
                    ),
                    (
                        matched.duplicate_keys(),
                        tr!("import_duplicate_keys", count = matched.duplicate_keys()),
                    ),
                    (
                        duplicates.snippets,
                        tr!("import_duplicate_snippets", count = duplicates.snippets),
                    ),
                    (
                        duplicates.packages,
                        tr!("import_duplicate_packages", count = duplicates.packages),
                    ),
                ]
                .into_iter()
                .filter(|(count, _)| *count != 0)
                .map(|(_, message)| self.text(message))
                .collect();
                (!records.is_empty()).then(|| {
                    self.text(tr!(
                        "import_duplicates_add",
                        library = if source.preview().documents().is_empty() {
                            self.text(tr!("keychain"))
                        } else {
                            self.destination.label(hosts)
                        },
                        records = records.join(", ")
                    ))
                })
            }
            Mode::Replace => {
                let count = matched.replaced();
                (count != 0).then(|| self.text(tr!("import_duplicates_replace", count = count)))
            }
        }
    }
}
