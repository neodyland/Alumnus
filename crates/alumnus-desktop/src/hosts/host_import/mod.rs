use std::{collections::HashMap, rc::Rc};

use alumnus_client_core::{
    credentials::ProfileCredentials,
    host_import::{self, CredentialWrite, Format, Mode, Plan, Preview, Reconciled},
    keychain::{KeyEntry, KeyUpdate},
    replica,
    termius::{self, LocalKey, Skipped},
};
use alumnus_sync_protocol::Document;
use gpui::{
    Anchor, App, Div, Entity, FontWeight, PathPromptOptions, ScrollHandle, WeakEntity, Window, div,
    prelude::*, px,
};
use gpui_component::{
    Disableable as _, FocusableExt as _,
    button::{Button, ButtonVariants as _},
    input::InputState,
    menu::DropdownMenu as _,
};
use gpui_kit_assets::IconName;
use mf2::{Message, native::NativeI18n};
use tokio::runtime::Handle;
use uuid::Uuid;

use super::{
    Hosts, Library, Scope, Workspace, cloud_panel::ReplicaView, host_export::ExportPanel,
    tabs::RecentHost,
};
use crate::{
    tr,
    ui::{
        self, CONTROL, DIVIDER, ERROR, MUTED, SUCCESS, TEXT_LG, TEXT_SM, WARNING,
        storage_select::StorageSelect,
    },
};

mod backup_source;

const TILE_WIDTH: f32 = 76.;
const TILE_LINE: f32 = 16.;

const SOURCES: [(Format, &str, IconName); 5] = [
    (Format::Putty, "PuTTY", IconName::SquareTerminal),
    (Format::MobaXterm, "MobaXterm", IconName::Monitor),
    (Format::Csv, "CSV", IconName::Table),
    (Format::SecureCrt, "SecureCRT", IconName::Shield),
    (Format::SshConfig, "ssh_config", IconName::FileCode),
];

enum Origin {
    File(String),
    Termius(Skipped),
    Backup(String),
}

struct Source {
    origin: Origin,
    plan: Plan,
}

impl Source {
    fn preview(&self) -> &Preview {
        &self.plan.preview
    }
}

enum Stage {
    Choose,
    Review(Source),
    Done {
        summary: String,
        counts: String,
        failures: Vec<String>,
        destination: String,
    },
}

fn import_destination(
    suggested: Library,
    reviewing: Option<Library>,
    writable: impl Fn(Library) -> bool,
) -> (Library, bool) {
    match reviewing {
        Some(selected) => (selected, !writable(selected)),
        None if writable(suggested) => (suggested, false),
        None => (Library::Local, false),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    File,
    Termius,
    Backup,
}

enum TermiusFailure {
    NotFound,
    NeedKey,
    WrongKey,
    TooMany,
    Read,
}

enum WriteFailure {
    VaultFull,
    Save,
}

struct Written {
    view: Option<ReplicaView>,
    keys: Vec<KeyEntry>,
    failed_keys: usize,
    failed_credentials: usize,
    saved_credentials: usize,
    pin_conflicts: usize,
}

#[derive(Default)]
struct ImportLogins {
    profiles: Vec<(Uuid, String, Option<String>)>,
    usernames: HashMap<Uuid, String>,
    loading: Option<gpui::Task<()>>,
    failed: bool,
}

impl ImportLogins {
    fn blocks_import(&self, mode: Mode) -> bool {
        self.loading.is_some() || (self.failed && mode == Mode::Replace)
    }
}

/// How an import lands in the destination: the reconciled documents, and for each planned key the
/// Keychain entry it duplicates.
struct Matched {
    reconciled: Reconciled,
    keys: Vec<Option<Uuid>>,
}

impl Matched {
    fn new(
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

pub(super) struct ImportPage {
    hosts: WeakEntity<Hosts>,
    messages: Rc<NativeI18n>,
    runtime: Handle,
    scroll: ScrollHandle,
    storage: StorageSelect<Library>,
    destination: Library,
    destination_required: bool,
    logins: ImportLogins,
    stage: Stage,
    reading: Option<Reading>,
    key_needed: bool,
    termius_open: bool,
    key_input: Entity<InputState>,
    backup: Option<backup_source::Locked>,
    backup_input: Entity<InputState>,
    key_cursor: usize,
    saving: bool,
    mode: Mode,
    error: Option<String>,
    pub(super) export: Entity<ExportPanel>,
}

impl Hosts {
    pub(super) fn new_host_actions(
        &self,
        can_create: bool,
        ready: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let owner = cx.weak_entity();
        let group = self.text(tr!("new_group"));
        let import = self.text(tr!("import_hosts_action"));
        ui::library_toolbar_split(
            ui::library_toolbar_action(
                "new-profile",
                IconName::Plus,
                self.text(tr!("new_connection")),
            )
            .disabled(!can_create)
            .on_click(
                cx.listener(|hosts, _, window, cx| hosts.new_profile(String::new(), window, cx)),
            ),
            "new-host-options",
            self.text(tr!("new_host_options")),
            !ready,
            move |menu, _, _| {
                let group_owner = owner.clone();
                let import_owner = owner.clone();
                menu.min_w(px(220.))
                    .item(
                        ui::popup_menu_item(group.clone(), IconName::LayoutGrid)
                            .disabled(!can_create)
                            .on_click(move |_, window, cx| {
                                let owner = group_owner.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ =
                                        owner.update(cx, |hosts, cx| hosts.new_group(window, cx));
                                });
                            }),
                    )
                    .item(
                        ui::popup_menu_item(import.clone(), IconName::Download).on_click(
                            move |_, window, cx| {
                                let owner = import_owner.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = owner.update(cx, |hosts, cx| {
                                        hosts.switch_workspace(Workspace::ImportExport, window, cx)
                                    });
                                });
                            },
                        ),
                    )
            },
        )
    }

    pub(super) fn prepare_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let destination = match self.scope {
            Scope::Group(library, _) => library,
            Scope::All => self
                .vault_filter
                .unwrap_or_else(|| self.cloud.default_library()),
        };
        let page = self.import.read(cx);
        let reviewing = matches!(&page.stage, Stage::Review(source) if !source.preview().documents().is_empty())
            .then_some(page.destination);
        let (destination, unavailable) = import_destination(destination, reviewing, |library| {
            self.cloud.can_write(library)
        });
        let options = self.writable_storage_options(if unavailable {
            Library::Local
        } else {
            destination
        });
        self.import.update(cx, |page, cx| {
            if matches!(page.stage, Stage::Done { .. }) {
                page.stage = Stage::Choose;
            }
            page.destination = destination;
            page.destination_required = unavailable;
            page.logins = ImportLogins::default();
            page.error = None;
            page.storage.refresh(options, destination, window, cx);
            cx.notify();
        });
        self.prepare_export(window, cx);
    }
}

impl ImportPage {
    pub(super) fn new(
        hosts: WeakEntity<Hosts>,
        runtime: Handle,
        messages: Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = StorageSelect::new(window, cx, |page: &mut Self, destination, _, cx| {
            page.destination = destination;
            page.destination_required = false;
            page.error = None;
            cx.notify();
        });
        let export = cx.new(|cx| {
            ExportPanel::new(hosts.clone(), runtime.clone(), messages.clone(), window, cx)
        });
        let backup_input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(messages.format(&tr!("import_termius_key_placeholder")))
        });
        Self {
            hosts,
            messages,
            runtime,
            scroll: ScrollHandle::new(),
            storage,
            destination: Library::Local,
            destination_required: false,
            logins: ImportLogins::default(),
            stage: Stage::Choose,
            reading: None,
            key_needed: false,
            termius_open: false,
            key_input,
            backup: None,
            backup_input,
            key_cursor: 0,
            saving: false,
            mode: Mode::Add,
            error: None,
            export,
        }
    }

    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    fn start_review(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        self.export.update(cx, |panel, cx| panel.reset(window, cx));
        self.stage = Stage::Review(source);
    }

    fn choose_file(&mut self, format: Format, window: &Window, cx: &mut Context<Self>) {
        if self.reading.is_some() || self.saving {
            return;
        }
        self.reading = Some(Reading::File);
        self.error = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.text(tr!("import_hosts_choose_file")).into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |page, cx| {
            let result = match picker.await {
                Ok(Ok(paths)) => match paths.and_then(|paths| paths.into_iter().next()) {
                    Some(path) => runtime
                        .spawn_blocking(move || {
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            host_import::read(&path, format).map(|preview| {
                                Some(Source {
                                    origin: Origin::File(name),
                                    plan: Plan {
                                        preview,
                                        ..Default::default()
                                    },
                                })
                            })
                        })
                        .await
                        .ok(),
                    None => Some(Ok(None)),
                },
                _ => None,
            };
            let _ = page.update_in(cx, |page, window, cx| {
                page.reading = None;
                match result {
                    Some(Ok(Some(source))) => page.start_review(source, window, cx),
                    Some(Ok(None)) => {}
                    error => {
                        page.error = Some(match error {
                            Some(Err(host_import::Error::FileTooLarge)) => {
                                page.text(tr!("import_hosts_file_large"))
                            }
                            Some(Err(host_import::Error::TooManyRecords)) => {
                                page.text(tr!("import_hosts_too_many"))
                            }
                            _ => page.text(tr!("import_hosts_read_failed")),
                        })
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn read_termius(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reading.is_some() || self.saving {
            return;
        }
        let pasted = if self.key_needed {
            let Some(key) = termius::parse_key(&self.key_input.read(cx).value()) else {
                self.error = Some(self.text(tr!("import_termius_key_invalid")));
                cx.notify();
                return;
            };
            Some(key)
        } else {
            None
        };
        self.reading = Some(Reading::Termius);
        self.error = None;
        let job = self.runtime.spawn_blocking(move || read_termius(pasted));
        cx.spawn_in(window, async move |page, cx| {
            let result = job.await.unwrap_or(Err(TermiusFailure::Read));
            let _ = page.update_in(cx, |page, window, cx| {
                page.reading = None;
                match result {
                    Ok(source) => {
                        page.key_needed = false;
                        page.key_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        page.start_review(source, window, cx);
                    }
                    Err(TermiusFailure::NeedKey) => page.key_needed = true,
                    Err(TermiusFailure::WrongKey) => {
                        page.key_needed = true;
                        page.error = Some(page.text(tr!("import_termius_key_wrong")));
                    }
                    Err(TermiusFailure::NotFound) => {
                        page.error = Some(page.text(tr!("import_termius_not_found")))
                    }
                    Err(TermiusFailure::TooMany) => {
                        page.error = Some(page.text(tr!("import_hosts_too_many")))
                    }
                    Err(TermiusFailure::Read) => {
                        page.error = Some(page.text(tr!("import_termius_read_failed")))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_logins(&mut self, cx: &mut Context<Self>) {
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

    fn submit(&mut self, cx: &mut Context<Self>) {
        self.refresh_logins(cx);
        let Stage::Review(source) = &self.stage else {
            return;
        };
        if self.saving
            || self.reading.is_some()
            || self.locked_key(source).is_some()
            || source.plan.is_empty()
            || self.logins.blocks_import(self.mode)
        {
            return;
        }
        let has_documents = !source.preview().documents().is_empty();
        if has_documents && self.destination_required {
            return;
        }
        let library = self.destination;
        let mode = self.mode;
        let fallback_label = self.text(match source.origin {
            Origin::Backup(_) => tr!("import_backup_key_label"),
            _ => tr!("import_termius_key_label"),
        });
        let Some(target) = self
            .hosts
            .update(cx, |hosts, cx| {
                if hosts.storage_busy()
                    || (has_documents && !hosts.cloud.can_write(library))
                    || (!source.plan.keys.is_empty() && hosts.keychain.read(cx).busy())
                {
                    return None;
                }
                let store = if has_documents {
                    Some(hosts.library_store.database.clone()?)
                } else {
                    None
                };
                let replica = if !has_documents || library == Library::Local {
                    None
                } else {
                    Some(hosts.cloud.replica(library)?.clone())
                };
                let vault = hosts.keychain.read(cx).vault();
                let label = if has_documents {
                    library.label(hosts)
                } else {
                    self.text(tr!("keychain"))
                };
                let mut matched = Matched::new(source, mode, library, hosts, &self.logins, cx);
                let scope = if has_documents {
                    Some(hosts.credential_scope(library)?)
                } else {
                    None
                };
                let mut prepared = if let Some(scope) = scope.as_deref() {
                    source.plan.prepare_credentials(
                        &mut matched.reconciled,
                        hosts.library_documents(library),
                        scope,
                        matches!(library, Library::Team(..)),
                    )
                } else {
                    host_import::PreparedCredentials::default()
                };
                let linked = if mode == Mode::Replace
                    && let Some(scope) = scope.as_deref()
                {
                    let keychain = hosts.keychain.read(cx);
                    if source.preview().hosts != 0 && keychain.private_sync_busy() {
                        return None;
                    }
                    prepared.skip_linked(
                        &mut matched.reconciled,
                        hosts.library_documents(library),
                        scope,
                        |association| keychain.has_identity_link(association),
                    )
                } else {
                    0
                };
                hosts.pending = true;
                cx.notify();
                Some((store, replica, vault, label, matched, prepared, linked))
            })
            .ok()
            .flatten()
        else {
            self.error = Some(self.text(tr!("import_hosts_destination_unavailable")));
            cx.notify();
            return;
        };
        let (store, replica, vault, destination, matched, prepared, linked) = target;
        let host_import::PreparedCredentials {
            writes,
            unassociated,
            skipped_passwords,
        } = prepared;
        let Matched { reconciled, keys } = matched;
        let reused = match mode {
            Mode::Add => vec![None; keys.len()],
            Mode::Replace => keys,
        };
        let keys = key_updates(&source.plan, &reused, &fallback_label);
        let reused_keys = reused.iter().flatten().count();
        let added = reconciled.changes.added.len();
        let updated = reconciled.remap.len() + reused_keys;
        let changes = reconciled.changes;
        self.error = None;
        self.saving = true;
        let owner = self.hosts.clone();
        let cloud = replica.clone();
        let connection = library.connection();
        let write = self.runtime.spawn(async move {
            let mut imported = Vec::new();
            for update in keys {
                imported.push(match (update, &vault) {
                    (Some(update), Some(vault)) => vault.save(update).await.ok(),
                    _ => None,
                });
            }
            let failed_keys = imported.iter().filter(|entry| entry.is_none()).count() - reused_keys;
            let Some(store) = store else {
                return Ok(Written {
                    view: None,
                    keys: imported.into_iter().flatten().collect(),
                    failed_keys,
                    failed_credentials: 0,
                    saved_credentials: 0,
                    pin_conflicts: 0,
                });
            };
            let view = match cloud {
                Some(replica) => replica
                    .import_hosts(changes)
                    .await
                    .map(|(documents, issues)| ReplicaView::cloud(documents, issues))
                    .map_err(|error| match error {
                        replica::Error::ImportExceedsVaultLimit => WriteFailure::VaultFull,
                        _ => WriteFailure::Save,
                    }),
                None => store
                    .import_local_hosts(&changes)
                    .await
                    .map(ReplicaView::local)
                    .map_err(|_| WriteFailure::Save),
            };
            let view = match view {
                Ok(view) => view,
                Err(error) => {
                    if let Some(vault) = &vault {
                        for entry in imported.iter().flatten() {
                            let _ = vault.delete(entry.id).await;
                        }
                    }
                    return Err(error);
                }
            };
            let mut failed_credentials = unassociated;
            let mut saved_credentials = 0;
            let mut pin_conflicts = 0;
            for write in writes {
                let key = write.key.and_then(|index| {
                    reused
                        .get(index)?
                        .or_else(|| Some(imported.get(index)?.as_ref()?.id))
                });
                if !write.matches_destination(&view.documents) {
                    failed_credentials += 1;
                    continue;
                }
                let has_secret = key.is_some() || write.password.is_some();
                match save_credentials(&store, connection, write, key).await {
                    Ok(()) => saved_credentials += usize::from(has_secret),
                    Err(CredentialFailure::PinConflict) => pin_conflicts += 1,
                    Err(CredentialFailure::Storage) => failed_credentials += 1,
                }
            }
            Ok(Written {
                view: Some(view),
                keys: imported.into_iter().flatten().collect(),
                failed_keys,
                failed_credentials,
                saved_credentials,
                pin_conflicts,
            })
        });
        cx.spawn(async move |page, cx| {
            let mut result = write.await.unwrap_or(Err(WriteFailure::Save));
            let saved = result.is_ok();
            let saved_keys = result.as_ref().map_or(0, |written| written.keys.len());
            let _ = owner.update(cx, |hosts, cx| {
                hosts.pending = false;
                if let Ok(written) = &mut result {
                    if let Some(view) = written.view.take()
                        && replica
                            .as_ref()
                            .is_none_or(|replica| hosts.cloud.is_current(library, replica))
                    {
                        hosts.publish_library(library, view);
                    }
                    let keys = std::mem::take(&mut written.keys);
                    if !keys.is_empty() {
                        hosts
                            .keychain
                            .update(cx, |keychain, cx| keychain.add_imported(keys, cx));
                    }
                }
                hosts.finish_library_write(saved && replica.is_some(), cx);
            });
            let _ = page.update(cx, |page, cx| {
                page.saving = false;
                match result {
                    Ok(written) => {
                        let Stage::Review(source) = &page.stage else {
                            return;
                        };
                        let summary = page.summary(
                            source,
                            saved_keys + reused_keys,
                            written.saved_credentials,
                        );
                        let counts = page.text(tr!(
                            "import_result",
                            added = added + saved_keys,
                            updated = updated
                        ));
                        let mut failures = Vec::new();
                        if written.failed_keys != 0 {
                            let warning = page.text(tr!(
                                "import_termius_keys_failed",
                                count = written.failed_keys
                            ));
                            if !has_documents && saved_keys + reused_keys == 0 {
                                page.error = Some(warning);
                                cx.notify();
                                return;
                            }
                            failures.push(warning);
                        }
                        if written.failed_credentials != 0 {
                            failures.push(page.text(tr!(
                                "import_termius_credentials_failed",
                                count = written.failed_credentials
                            )));
                        }
                        if skipped_passwords != 0 {
                            failures.push(page.text(tr!(
                                "import_passwords_without_username",
                                count = skipped_passwords
                            )));
                        }
                        if linked != 0 {
                            failures
                                .push(page.text(tr!("import_linked_credentials", count = linked)));
                        }
                        if written.pin_conflicts != 0 {
                            failures.push(
                                page.text(tr!(
                                    "import_pin_conflicts",
                                    count = written.pin_conflicts
                                )),
                            );
                        }
                        page.stage = Stage::Done {
                            summary,
                            counts,
                            failures,
                            destination,
                        };
                        page.key_cursor = 0;
                    }
                    Err(error) => {
                        page.error = Some(match error {
                            WriteFailure::VaultFull => page.text(tr!("import_hosts_vault_full")),
                            WriteFailure::Save => page.text(tr!("import_hosts_save_failed")),
                        })
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn summary(&self, source: &Source, keys: usize, credentials: usize) -> String {
        let plan = &source.plan;
        match source.origin {
            Origin::File(_) => self.text(tr!(
                "import_hosts_counts",
                hosts = plan.preview.hosts,
                groups = plan.preview.groups()
            )),
            Origin::Termius(_) => self.text(tr!(
                "import_termius_counts",
                hosts = plan.preview.hosts,
                groups = plan.preview.groups(),
                keys = keys,
                credentials = credentials,
                snippets = plan.preview.snippets
            )),
            Origin::Backup(_) => self.text(tr!(
                "import_backup_counts",
                hosts = plan.preview.hosts,
                groups = plan.preview.groups(),
                snippets = plan.preview.snippets,
                rules = plan
                    .preview
                    .documents()
                    .iter()
                    .filter(|document| matches!(document, Document::ForwardingRule { .. }))
                    .count(),
                keys = keys,
                credentials = credentials
            )),
        }
    }

    fn skipped(&self, source: &Source) -> Vec<String> {
        let mut lines = Vec::new();
        let preview = source.preview();
        if matches!(source.origin, Origin::Backup(_)) {
            let count = alumnus_client_core::backup::excluded_proxy_logins(preview.documents());
            if count != 0 {
                lines.push(self.text(tr!("backup_proxy_logins_excluded", count = count)));
            }
        }
        if preview.skipped != 0 {
            lines.push(self.text(tr!("import_hosts_skipped", count = preview.skipped)));
        }
        if let Origin::Termius(skipped) = source.origin {
            for (count, line) in [
                (
                    skipped.shared,
                    self.text(tr!("import_termius_shared", count = skipped.shared)),
                ),
                (
                    skipped.not_ssh,
                    self.text(tr!("import_termius_not_ssh", count = skipped.not_ssh)),
                ),
                (
                    skipped.undecryptable,
                    self.text(tr!(
                        "import_termius_undecryptable",
                        count = skipped.undecryptable
                    )),
                ),
                (
                    skipped.unreadable,
                    self.text(tr!("import_termius_unreadable", count = skipped.unreadable)),
                ),
                (
                    skipped.unresolved,
                    self.text(tr!("import_termius_unresolved", count = skipped.unresolved)),
                ),
            ] {
                if count != 0 {
                    lines.push(line);
                }
            }
        }
        lines
    }

    fn muted(text: String) -> Div {
        div().text_color(MUTED.rgb()).child(text)
    }

    fn preview_records(&self, preview: &Preview) -> Div {
        const VISIBLE_RECORDS: usize = 4;
        let records = preview.documents();
        let remaining = records.len().saturating_sub(VISIBLE_RECORDS);
        let rows = records
            .iter()
            .filter(|record| matches!(record, Document::Profile { .. }))
            .chain(
                records
                    .iter()
                    .filter(|record| !matches!(record, Document::Profile { .. })),
            )
            .filter_map(|record| match record {
                Document::Profile { name, host, .. } => Some((IconName::Server, name, Some(host))),
                Document::Group { name, .. } => Some((IconName::LayoutGrid, name, None)),
                Document::Snippet { name, .. } => Some((IconName::Braces, name, None)),
                Document::SnippetPackage { name, .. } => Some((IconName::Package, name, None)),
                Document::ForwardingRule { name, .. } => {
                    Some((IconName::ArrowLeftRight, name, None))
                }
                _ => None,
            })
            .take(VISIBLE_RECORDS);
        div()
            .w_full()
            .rounded(px(ui::CONTROL_RADIUS))
            .bg(CONTROL.rgb())
            .px_3()
            .py_2()
            .children(rows.map(|(icon, name, host)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.))
                    .child(ui::icon(icon, 14.).text_color(MUTED.rgb()))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(name.clone()),
                    )
                    .when_some(host.filter(|host| *host != name), |row, host| {
                        row.child(div().text_color(MUTED.rgb()).truncate().child(host.clone()))
                    })
            }))
            .when(remaining > 0, |body| {
                body.child(
                    div()
                        .text_size(px(TEXT_SM))
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("import_hosts_more", count = remaining))),
                )
            })
    }

    fn tile(&self, id: &'static str, name: String, icon: IconName, window: &Window) -> Button {
        Button::new(id)
            .ghost()
            .w(px(TILE_WIDTH))
            .h(px(112.))
            .p_0()
            .accessibility_label(name.clone())
            .focus_ring(window.last_input_was_keyboard())
            .disabled(self.reading.is_some() || self.saving)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(68.))
                            .rounded(px(ui::SECTION_RADIUS))
                            .border_1()
                            .border_color(DIVIDER.rgb())
                            .bg(CONTROL.rgb())
                            .child(ui::icon(icon, 22.)),
                    )
                    .child(
                        div()
                            .w(px(TILE_WIDTH))
                            .h(px(2. * TILE_LINE))
                            .line_height(px(TILE_LINE))
                            .text_center()
                            .whitespace_normal()
                            .text_size(px(TEXT_SM))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    ),
            )
    }

    fn sources(&self, window: &Window, cx: &Context<Self>) -> Div {
        let page = cx.weak_entity();
        let termius = self.text(tr!("import_termius_title"));
        div()
            .flex()
            .flex_wrap()
            .gap_4()
            .children(SOURCES.into_iter().map(|(format, name, icon)| {
                self.tile(name, name.to_owned(), icon, window).on_click(
                    cx.listener(move |page, _, window, cx| page.choose_file(format, window, cx)),
                )
            }))
            .child(
                self.tile(
                    "import-other-terminals",
                    self.text(tr!("import_other_terminals")),
                    IconName::Ellipsis,
                    window,
                )
                .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                    let page = page.clone();
                    menu.item(
                        ui::popup_menu_item(termius.clone(), IconName::SquareTerminal).on_click(
                            move |_, window, cx| {
                                let page = page.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = page.update(cx, |page, cx| {
                                        page.termius_open = true;
                                        page.read_termius(window, cx);
                                    });
                                });
                            },
                        ),
                    )
                }),
            )
    }

    fn choose(&self, window: &Window, cx: &Context<Self>) -> Div {
        let termius = ui::section(self.text(tr!("import_termius_title")))
            .child(Self::muted(self.text(tr!("import_termius_description"))))
            .child(
                div()
                    .text_size(px(TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("import_termius_trademark"))),
            )
            .when(self.key_needed, |section| {
                section
                    .child(Self::muted(self.text(tr!("import_termius_key_help"))))
                    .child(ui::field(
                        self.text(tr!("import_termius_key")),
                        &self.key_input,
                    ))
            })
            .child(
                div().child(
                    Button::new("import-termius")
                        .primary()
                        .label(self.text(if self.key_needed {
                            tr!("import_termius_unlock")
                        } else {
                            tr!("import_termius_action")
                        }))
                        .loading(self.reading == Some(Reading::Termius))
                        .disabled(self.reading.is_some() || self.saving)
                        .on_click(cx.listener(|page, _, window, cx| page.read_termius(window, cx))),
                ),
            );
        let files = ui::section(self.text(tr!("import_files_title")))
            .child(Self::muted(self.text(tr!("import_hosts_description"))))
            .child(self.sources(window, cx))
            .child(
                div()
                    .text_size(px(TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("import_hosts_help"))),
            )
            .when(self.reading == Some(Reading::File), |section| {
                section.child(ui::loading(self.text(tr!("import_hosts_reading")), cx))
            });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(files)
            .when(self.termius_open, |page| page.child(termius))
            .child(self.backup_section(cx))
            .child(self.export.clone())
    }

    fn mode_choice(&self, cx: &Context<Self>) -> Div {
        let buttons = [
            (Mode::Add, tr!("import_mode_add")),
            (Mode::Replace, tr!("import_mode_replace")),
        ]
        .into_iter()
        .map(|(mode, label)| {
            Button::new(match mode {
                Mode::Add => "import-mode-add",
                Mode::Replace => "import-mode-replace",
            })
            .label(self.text(label))
            .disabled(self.saving)
            .on_click(cx.listener(move |page, _, _, cx| {
                page.mode = mode;
                cx.notify();
            }))
        })
        .collect();
        let selected = match self.mode {
            Mode::Add => 0,
            Mode::Replace => 1,
        };
        ui::labeled_field(
            self.text(tr!("import_mode")),
            ui::segments("import-mode", buttons, selected, cx),
        )
        .max_w(px(320.))
    }

    /// The notice for records that already exist in the destination, if any do.
    fn duplicates(&self, source: &Source, cx: &App) -> Option<String> {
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

    fn review(&self, source: &Source, cx: &Context<Self>) -> Div {
        let preview = source.preview();
        let empty = source.plan.is_empty();
        let has_documents = !preview.documents().is_empty();
        let locked = self.locked_key(source);
        let busy = self.saving || self.reading.is_some();
        let name = match &source.origin {
            Origin::File(name) => name.clone(),
            Origin::Termius(_) => self.text(tr!("import_termius_title")),
            Origin::Backup(name) => name.clone(),
        };
        ui::section(self.text(tr!("import_hosts_preview")))
            .child(Self::muted(name))
            .child(div().child(self.summary(
                source,
                source.plan.keys.len(),
                source.plan.credentials.len(),
            )))
            .when(has_documents, |section| {
                section.child(self.preview_records(preview))
            })
            .children(self.skipped(source).into_iter().map(Self::muted))
            .when_some(locked, |section, (index, key)| {
                section.child(self.key_prompt(index, key, cx))
            })
            .when(empty, |section| {
                section.child(Self::muted(self.text(tr!("import_hosts_empty"))))
            })
            .when(!empty, |section| {
                section
                    .when(has_documents, |section| {
                        section.child(
                            ui::labeled_field(
                                self.text(tr!("host_storage")),
                                self.storage.render(
                                    "host-import-storage",
                                    self.text(tr!("host_storage")),
                                    self.saving,
                                ),
                            )
                            .max_w(px(320.)),
                        )
                    })
                    .when(has_documents && self.destination_required, |section| {
                        section.child(
                            div()
                                .text_color(ERROR.rgb())
                                .child(self.text(tr!("import_hosts_destination_unavailable"))),
                        )
                    })
                    .child(self.mode_choice(cx))
                    .when_some(self.duplicates(source, cx), |section, notice| {
                        section.child(div().text_color(WARNING.rgb()).child(notice))
                    })
            })
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        Button::new("host-import-back")
                            .ghost()
                            .label(self.text(tr!("import_hosts_another")))
                            .disabled(busy)
                            .on_click(cx.listener(|page, _, window, cx| {
                                page.clear_key_input(window, cx);
                                page.key_cursor = 0;
                                page.stage = Stage::Choose;
                                page.error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("confirm-host-import")
                            .primary()
                            .label(self.text(tr!("import_hosts_action")))
                            .loading(self.saving)
                            .disabled(
                                busy || empty
                                    || locked.is_some()
                                    || (has_documents && self.destination_required)
                                    || self.logins.blocks_import(self.mode),
                            )
                            .on_click(cx.listener(|page, _, _, cx| page.submit(cx))),
                    ),
            )
    }
}

fn read_termius(pasted: Option<LocalKey>) -> Result<Source, TermiusFailure> {
    let dir = termius::locate().ok_or(TermiusFailure::NotFound)?;
    let key = match pasted {
        Some(key) => key,
        None => termius::keychain_key().ok_or(TermiusFailure::NeedKey)?,
    };
    let export = termius::read(&dir, &key).map_err(|error| match error {
        termius::Error::WrongKey => TermiusFailure::WrongKey,
        _ => TermiusFailure::Read,
    })?;
    let (plan, skipped) = termius::plan(export).map_err(|error| match error {
        termius::Error::Import(host_import::Error::TooManyRecords) => TermiusFailure::TooMany,
        _ => TermiusFailure::Read,
    })?;
    Ok(Source {
        origin: Origin::Termius(skipped),
        plan,
    })
}

/// Keychain entries to add, or `None` for keys that reuse an existing entry.
fn key_updates(
    plan: &Plan,
    reused: &[Option<Uuid>],
    fallback_label: &str,
) -> Vec<Option<KeyUpdate>> {
    plan.keys
        .iter()
        .zip(reused)
        .map(|(key, reused)| {
            if reused.is_none() {
                key.update(fallback_label)
            } else {
                None
            }
        })
        .collect()
}

enum CredentialFailure {
    Storage,
    PinConflict,
}

async fn save_credentials(
    store: &alumnus_client_core::store::Store,
    connection: Option<Uuid>,
    write: CredentialWrite,
    key: Option<Uuid>,
) -> Result<(), CredentialFailure> {
    if write.username.is_none() && write.password.is_none() && key.is_none() {
        return Err(CredentialFailure::Storage);
    }
    let association = write.association.clone();
    let Ok(Ok(saved)) =
        tokio::task::spawn_blocking(move || ProfileCredentials::load(&association)).await
    else {
        return Err(CredentialFailure::Storage);
    };
    let mut value = write
        .merge(saved.unwrap_or_default(), key)
        .ok_or(CredentialFailure::PinConflict)?;
    if value.host_fingerprint.is_none() {
        let Ok(saved) = store
            .saved_host_key(&write.target.host, write.target.port)
            .await
        else {
            return Err(CredentialFailure::Storage);
        };
        value.host_fingerprint = saved.map(|host_key| host_key.fingerprint);
    }
    value
        .save_for_connection(store, connection, write.association)
        .await
        .map_err(|_| CredentialFailure::Storage)
}

impl Render for ImportPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_logins(cx);
        let body = match &self.stage {
            Stage::Choose => self.choose(window, cx),
            Stage::Review(source) => self.review(source, cx),
            Stage::Done {
                summary,
                counts,
                failures,
                destination,
            } => ui::section(self.text(tr!("import_hosts_done")))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(ui::icon(IconName::Check, 16.).text_color(SUCCESS.rgb()))
                        .child(summary.clone()),
                )
                .child(div().child(counts.clone()))
                .children(
                    failures
                        .iter()
                        .map(|failure| div().text_color(ERROR.rgb()).child(failure.clone())),
                )
                .child(Self::muted(self.text(tr!(
                    "import_hosts_destination",
                    destination = destination.as_str()
                ))))
                .child(
                    div().child(
                        Button::new("import-more")
                            .ghost()
                            .label(self.text(tr!("import_more")))
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.stage = Stage::Choose;
                                cx.notify();
                            })),
                    ),
                ),
        };
        ui::vertical_scroll(div().id("import-page"), &self.scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .px_6()
            .py_5()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(TEXT_LG))
                            .font_weight(FontWeight::BOLD)
                            .child(self.text(tr!("import_export"))),
                    )
                    .child(Self::muted(self.text(tr!("import_page_description")))),
            )
            .child(body.w_full().max_w(px(720.)))
            .when_some(self.error.clone(), |page, error| {
                page.child(div().text_color(ERROR.rgb()).child(error))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_keeps_the_selected_library_or_requires_reselection() {
        let default = Library::Cloud(Uuid::from_u128(1));
        let team = Library::Team(Uuid::from_u128(1), Uuid::from_u128(2));
        let writable = |library| library != team;
        assert_eq!(
            import_destination(default, Some(Library::Local), writable),
            (Library::Local, false)
        );
        assert_eq!(
            import_destination(default, Some(team), writable),
            (team, true)
        );
        assert_eq!(
            import_destination(team, None, writable),
            (Library::Local, false)
        );
    }
}
