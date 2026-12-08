use std::rc::Rc;

use alumnus_client_core::{
    credentials::{self, ProfileCredentials},
    host_import::{self, Format, Mode, Plan, Preview, Reconciled},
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
use zeroize::Zeroizing;

use super::{Hosts, Library, Scope, Workspace, cloud_panel::ReplicaView, host_export::ExportPanel};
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
}

/// How an import lands in the destination: the reconciled documents, and for each planned key the
/// Keychain entry it duplicates.
struct Matched {
    reconciled: Reconciled,
    keys: Vec<Option<Uuid>>,
}

impl Matched {
    fn new(source: &Source, mode: Mode, library: Library, hosts: &Hosts, cx: &App) -> Self {
        let documents = source.preview().documents();
        let existing = hosts.library_documents(library);
        Self {
            reconciled: host_import::reconcile(documents, existing, mode),
            keys: source.plan.existing_keys(hosts.keychain.read(cx).entries()),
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

/// A credential ready to save: the profile's credential association and its secrets.
struct CredentialWrite {
    association: String,
    password: Option<Zeroizing<String>>,
    key: Option<usize>,
}

pub(super) struct ImportPage {
    hosts: WeakEntity<Hosts>,
    messages: Rc<NativeI18n>,
    runtime: Handle,
    scroll: ScrollHandle,
    storage: StorageSelect<Library>,
    destination: Library,
    stage: Stage,
    reading: Option<Reading>,
    key_needed: bool,
    termius_open: bool,
    key_input: Entity<InputState>,
    backup: Option<backup_source::Locked>,
    backup_input: Entity<InputState>,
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
        let destination = if self.cloud.can_write(destination) {
            destination
        } else {
            Library::Local
        };
        let options = self.writable_storage_options(destination);
        self.import.update(cx, |page, cx| {
            if matches!(page.stage, Stage::Done { .. }) {
                page.stage = Stage::Choose;
            }
            page.destination = destination;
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
            stage: Stage::Choose,
            reading: None,
            key_needed: false,
            termius_open: false,
            key_input,
            backup: None,
            backup_input,
            saving: false,
            mode: Mode::Add,
            error: None,
            export,
        }
    }

    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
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
            let _ = page.update_in(cx, |page, _, cx| {
                page.reading = None;
                match result {
                    Some(Ok(Some(source))) => page.stage = Stage::Review(source),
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
                        page.stage = Stage::Review(source);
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

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Stage::Review(source) = &self.stage else {
            return;
        };
        if self.saving || source.preview().documents().is_empty() {
            return;
        }
        let library = self.destination;
        let mode = self.mode;
        let summary = self.summary(source);
        let fallback_label = self.text(match source.origin {
            Origin::Backup(_) => tr!("import_backup_key_label"),
            _ => tr!("import_termius_key_label"),
        });
        let Some(target) = self
            .hosts
            .update(cx, |hosts, cx| {
                if hosts.storage_busy() || !hosts.cloud.can_write(library) {
                    return None;
                }
                let store = hosts.library_store.database.clone()?;
                let replica = if library == Library::Local {
                    None
                } else {
                    Some(hosts.cloud.replica(library)?.clone())
                };
                let scope = hosts.credential_scope(library);
                let vault = hosts.keychain.read(cx).vault();
                let label = library.label(hosts);
                let matched = Matched::new(source, mode, library, hosts, cx);
                hosts.pending = true;
                cx.notify();
                Some((store, replica, scope, vault, label, matched))
            })
            .ok()
            .flatten()
        else {
            self.error = Some(self.text(tr!("import_hosts_destination_unavailable")));
            cx.notify();
            return;
        };
        let (store, replica, scope, vault, destination, matched) = target;
        let Matched { reconciled, keys } = matched;
        let reused = match mode {
            Mode::Add => vec![None; keys.len()],
            Mode::Replace => keys,
        };
        let keys = key_updates(&source.plan, &reused, &fallback_label);
        let writes = credential_writes(&source.plan, &reconciled, scope.as_deref());
        let unassociated = source.plan.credentials.len() - writes.len();
        let reused_keys = reused.iter().flatten().count();
        let counts = self.text(tr!(
            "import_result",
            added = reconciled.changes.added.len() + keys.iter().flatten().count(),
            updated = reconciled.remap.len() + reused_keys
        ));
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
            for write in writes {
                let value = ProfileCredentials {
                    password: write.password,
                    key: write.key.and_then(|index| {
                        reused[index].or_else(|| Some(imported.get(index)?.as_ref()?.id))
                    }),
                    host_fingerprint: None,
                };
                if value.password.is_none() && value.key.is_none()
                    || value
                        .save_for_connection(&store, connection, write.association)
                        .await
                        .is_err()
                {
                    failed_credentials += 1;
                }
            }
            let failed_keys = imported.iter().filter(|entry| entry.is_none()).count() - reused_keys;
            Ok(Written {
                view: Some(view),
                keys: imported.into_iter().flatten().collect(),
                failed_keys,
                failed_credentials,
            })
        });
        cx.spawn(async move |page, cx| {
            let mut result = write.await.unwrap_or(Err(WriteFailure::Save));
            let saved = result.is_ok();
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
                        let mut failures = Vec::new();
                        if written.failed_keys != 0 {
                            failures.push(page.text(tr!(
                                "import_termius_keys_failed",
                                count = written.failed_keys
                            )));
                        }
                        if written.failed_credentials != 0 {
                            failures.push(page.text(tr!(
                                "import_termius_credentials_failed",
                                count = written.failed_credentials
                            )));
                        }
                        page.stage = Stage::Done {
                            summary,
                            counts,
                            failures,
                            destination,
                        };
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

    fn summary(&self, source: &Source) -> String {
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
                keys = plan.keys.len(),
                credentials = plan.credentials.len(),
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
                keys = plan.keys.len(),
                credentials = plan.credentials.len()
            )),
        }
    }

    fn skipped(&self, source: &Source) -> Vec<String> {
        let mut lines = Vec::new();
        let preview = source.preview();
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
        let hosts = self.hosts.upgrade()?;
        let hosts = hosts.read(cx);
        let matched = Matched::new(source, self.mode, self.destination, hosts, cx);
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
                        library = self.destination.label(hosts),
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
        let empty = preview.documents().is_empty();
        let name = match &source.origin {
            Origin::File(name) => name.clone(),
            Origin::Termius(_) => self.text(tr!("import_termius_title")),
            Origin::Backup(name) => name.clone(),
        };
        ui::section(self.text(tr!("import_hosts_preview")))
            .child(Self::muted(name))
            .child(div().child(self.summary(source)))
            .when(!empty, |section| {
                section.child(self.preview_records(preview))
            })
            .children(self.skipped(source).into_iter().map(Self::muted))
            .when(empty, |section| {
                section.child(Self::muted(self.text(tr!("import_hosts_empty"))))
            })
            .when(!empty, |section| {
                section
                    .child(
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
                            .disabled(self.saving)
                            .on_click(cx.listener(|page, _, _, cx| {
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
                            .disabled(self.saving || empty)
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
            let remember = !key.passphrase.is_empty();
            reused.is_none().then(|| KeyUpdate {
                existing: None,
                label: if key.label.trim().is_empty() {
                    fallback_label.to_owned()
                } else {
                    key.label.trim().to_owned()
                },
                secret: Some(key.private_key.clone()),
                passphrase: remember.then(|| key.passphrase.clone()),
                remember_passphrase: remember,
                comment: None,
            })
        })
        .collect()
}

/// Credentials for the planned profiles, keyed the way the host editor keys them, under the id of
/// the existing profile when the import updates one. Credentials whose profile has no association
/// in the destination are left out.
fn credential_writes(
    plan: &Plan,
    reconciled: &Reconciled,
    scope: Option<&str>,
) -> Vec<CredentialWrite> {
    let Some(scope) = scope else {
        return Vec::new();
    };
    let changes = &reconciled.changes;
    let documents: Vec<_> = changes
        .added
        .iter()
        .chain(changes.updated.iter().map(|update| &update.document))
        .cloned()
        .collect();
    plan.credentials
        .iter()
        .filter_map(|credential| {
            let profile = reconciled
                .remap
                .get(&credential.profile)
                .unwrap_or(&credential.profile);
            let document = documents
                .iter()
                .find(|document| document.key().id == *profile)?;
            let (id, target) = credentials::profile_target_in(document, &documents)?;
            Some(CredentialWrite {
                association: credentials::profile_id(scope, id, &target),
                password: credential.password.clone(),
                key: credential.key,
            })
        })
        .collect()
}

impl Render for ImportPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
