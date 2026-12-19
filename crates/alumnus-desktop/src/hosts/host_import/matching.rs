use alumnus_client_core::{
    credentials::ProfileCredentials,
    host_import::{self, Mode, Reconciled},
    keychain::KeyEntry,
    ssh::Target,
};
use alumnus_sync_protocol::Document;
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

#[derive(Default)]
pub(super) struct ReviewIndex {
    documents: Vec<Document>,
    candidates: Vec<(usize, Uuid, Target)>,
    entries: Vec<KeyEntry>,
    fingerprints: Vec<Option<String>>,
    duplicate_keys: usize,
    counts: std::cell::OnceCell<(host_import::Duplicates, usize)>,
}

impl ReviewIndex {
    fn update(&mut self, source: &Source, documents: &[Document], entries: &[KeyEntry]) {
        if self.documents != documents {
            self.documents = documents.to_vec();
            self.candidates =
                host_import::matching_profile_positions(source.preview().documents(), documents)
                    .collect();
            self.counts.take();
        }
        // Unlocking an imported key can reveal its fingerprint without changing Keychain.
        let fingerprints = source.plan.keys.iter().map(|key| &key.fingerprint);
        if self.entries != entries || !fingerprints.clone().eq(self.fingerprints.iter()) {
            self.fingerprints = fingerprints.cloned().collect();
            self.entries = entries.to_vec();
            self.duplicate_keys = source.plan.existing_keys(entries).iter().flatten().count();
        }
    }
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
}

impl ImportPage {
    pub(super) fn refresh_logins(&mut self, cx: &mut Context<Self>) {
        let library = self.destination;
        let Stage::Review(source) = &self.stage else {
            self.logins = ImportLogins::default();
            self.review_index = Default::default();
            return;
        };
        let Some(owner) = self.hosts.upgrade() else {
            return;
        };
        let hosts = owner.read(cx);
        let keychain = hosts.keychain.read(cx);
        let docs = hosts.library_documents(library);
        self.review_index.update(source, docs, keychain.entries());
        if source.preview().hosts == 0
            || self.destination_required
            || !hosts.cloud.can_write(library)
        {
            if !self.logins.usernames.is_empty() {
                self.review_index.counts.take();
            }
            self.logins = Default::default();
            return;
        }
        let candidates = self
            .review_index
            .candidates
            .iter()
            .map(|(index, id, target)| (&docs[*index], *id, target.clone()));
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
            if self.logins.usernames != usernames {
                self.review_index.counts.take();
            }
            self.logins = ImportLogins {
                usernames,
                ..Default::default()
            };
            return;
        }
        let profiles: Vec<_> = candidates
            .filter_map(|(_, id, target)| {
                let association = hosts.association(library, id, &target)?;
                let linked = keychain.linked_username(&association);
                let draft = linked
                    .is_none()
                    .then(|| hosts.draft_credentials(&association, cx))
                    .flatten();
                let username =
                    alumnus_client_core::credentials::team_login_username(draft.as_ref(), linked)
                        .map(str::to_owned);
                Some((id, association, username))
            })
            .collect();
        if self.logins.profiles == profiles {
            return;
        }
        self.logins = ImportLogins::default();
        self.review_index.counts.take();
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
                page.review_index.counts.take();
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
        let &(duplicates, replaced) = self.review_index.counts.get_or_init(|| {
            host_import::duplicate_counts(
                source.preview().documents(),
                &self.review_index.documents,
                &self.logins.usernames,
            )
        });
        let duplicate_keys = self.review_index.duplicate_keys;
        match self.mode {
            Mode::Add => {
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
                        duplicate_keys,
                        tr!("import_duplicate_keys", count = duplicate_keys),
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
                let count = replaced + duplicate_keys;
                (count != 0).then(|| self.text(tr!("import_duplicates_replace", count = count)))
            }
        }
    }
}

#[test]
fn review_reuses_counts_only_for_unchanged_documents() {
    let source = Source {
        origin: super::Origin::File("sample".into()),
        plan: Default::default(),
    };
    let mut docs = [Document::SnippetPackage {
        id: Uuid::new_v4(),
        name: "scripts".into(),
    }];
    let mut index = ReviewIndex::default();
    index.update(&source, &docs, &[]);
    index.counts.set((Default::default(), 1)).unwrap();
    index.update(&source, &docs, &[]);
    assert!(index.counts.get().is_some());
    if let Document::SnippetPackage { name, .. } = &mut docs[0] {
        name.push_str(" changed");
    }
    index.update(&source, &docs, &[]);
    assert!(index.counts.get().is_none());
}
