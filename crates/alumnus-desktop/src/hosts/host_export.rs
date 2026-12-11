use std::{collections::HashSet, path::PathBuf, rc::Rc, time::SystemTime};

use alumnus_client_core::{
    backup::{self, Secrets},
    credentials::{self, ProfileCredentials},
};
use alumnus_sync_protocol::Document;
use gpui::{ClipboardItem, Div, Entity, WeakEntity, Window, div, prelude::*, px};
use gpui_component::{
    ActiveTheme as _, Disableable as _, FocusableExt as _,
    button::{Button, ButtonVariants as _},
    input::InputState,
    switch::Switch,
};
use gpui_kit_assets::IconName;
use mf2::{Message, native::NativeI18n};
use tokio::runtime::Handle;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Hosts, Library};
use crate::{
    keychain::KeySources,
    tr,
    ui::{
        self, ERROR, MUTED, SUCCESS, TEXT_SM,
        storage_select::{StorageChoice, StorageOptions, StorageSelect},
    },
};

/// What a finished export wrote, by kind.
#[derive(Default)]
struct Summary {
    hosts: usize,
    groups: usize,
    snippets: usize,
    rules: usize,
    keys: usize,
    credentials: usize,
    not_exported: usize,
    unreadable_secrets: usize,
}

struct Exported {
    summary: Summary,
    secrets: bool,
    path: String,
}

struct Job {
    path: PathBuf,
    library: String,
    documents: Vec<Document>,
    secrets: Option<SecretSource>,
}

struct SecretSource {
    passphrase: Zeroizing<String>,
    scope: Option<String>,
    keys: KeySources,
}

pub(super) struct ExportPanel {
    hosts: WeakEntity<Hosts>,
    messages: Rc<NativeI18n>,
    runtime: Handle,
    storage: StorageSelect<Library>,
    library: Library,
    include_secrets: bool,
    passphrase: Entity<InputState>,
    confirm: Entity<InputState>,
    generated: Option<Zeroizing<String>>,
    exporting: bool,
    done: Option<Exported>,
    error: Option<String>,
}

impl Hosts {
    fn readable_storage_options(&self) -> StorageOptions<Library> {
        let mut options = StorageOptions::for_vaults(&self.messages);
        for library in self
            .cloud
            .libraries()
            .filter(|&library| self.cloud.can_read(library))
        {
            options.sections[usize::from(library != Library::Local)].push(StorageChoice {
                id: format!("export-choice-{library:?}").into(),
                target: library,
                icon: library.icon(),
                label: library.label(self).into(),
                disabled: false,
            });
        }
        options
    }

    pub(super) fn prepare_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = self.readable_storage_options();
        let export = self.import.read(cx).export.clone();
        let current = export.read(cx).library;
        let library = if self.cloud.can_read(current) {
            current
        } else {
            Library::Local
        };
        export.update(cx, |panel, cx| {
            panel.library = library;
            panel.storage.refresh(options, library, window, cx);
            cx.notify();
        });
    }
}

impl ExportPanel {
    pub(super) fn new(
        hosts: WeakEntity<Hosts>,
        runtime: Handle,
        messages: Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = StorageSelect::new(window, cx, |panel: &mut Self, library, _, cx| {
            panel.library = library;
            panel.generated = None;
            panel.done = None;
            panel.error = None;
            cx.notify();
        });
        let passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
        let confirm = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self {
            hosts,
            messages,
            runtime,
            storage,
            library: Library::Local,
            include_secrets: false,
            passphrase,
            confirm,
            generated: None,
            exporting: false,
            done: None,
            error: None,
        }
    }

    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    fn clear_passphrases(&self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.passphrase, &self.confirm] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn generate_passphrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(passphrase) = backup::generate_passphrase() else {
            self.error = Some(self.text(tr!("export_generate_failed")));
            cx.notify();
            return;
        };
        for input in [&self.passphrase, &self.confirm] {
            input.update(cx, |input, cx| {
                input.set_value(passphrase.as_str(), window, cx)
            });
        }
        self.generated = Some(passphrase);
        self.error = None;
        cx.notify();
    }

    fn generated_passphrase(&self, cx: &Context<Self>) -> Div {
        let Some(passphrase) = &self.generated else {
            return div();
        };
        let copy = passphrase.clone();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(passphrase.to_string()),
                    )
                    .child(
                        Button::new("export-copy-passphrase")
                            .ghost()
                            .icon(IconName::Copy)
                            .label(self.text(tr!("export_copy_passphrase")))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.to_string()))
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("export_generated_help"))),
            )
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        self.done = None;
        self.error = None;
        if self.include_secrets {
            let passphrase = self.passphrase.read(cx).value();
            if passphrase.is_empty() {
                self.error = Some(self.text(tr!("export_passphrase_required")));
            } else if passphrase != self.confirm.read(cx).value() {
                self.error = Some(self.text(tr!("export_passphrase_mismatch")));
            }
            if self.error.is_some() {
                cx.notify();
                return;
            }
        }
        let library = self.library;
        let Some((label, documents, scope, keys)) = self
            .hosts
            .update(cx, |hosts, cx| {
                hosts.cloud.can_read(library).then(|| {
                    (
                        library.label(hosts),
                        hosts.library_documents(library).to_vec(),
                        hosts.credential_scope(library),
                        hosts.keychain.read(cx).key_sources(),
                    )
                })
            })
            .ok()
            .flatten()
        else {
            self.error = Some(self.text(tr!("export_unavailable")));
            cx.notify();
            return;
        };
        let directory = directories::UserDirs::new()
            .and_then(|dirs| dirs.document_dir().map(PathBuf::from))
            .or_else(|| directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf()))
            .unwrap_or_default();
        let picker = cx.prompt_for_new_path(
            &directory,
            Some(&backup::file_name(&label, SystemTime::now())),
        );
        self.exporting = true;
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |panel, cx| {
            let Ok(Ok(Some(path))) = picker.await else {
                let _ = panel.update(cx, |panel, cx| {
                    panel.exporting = false;
                    cx.notify();
                });
                return;
            };
            let Ok(Some(job)) = panel.update_in(cx, |panel, window, cx| {
                let secrets = panel.include_secrets.then(|| SecretSource {
                    passphrase: Zeroizing::new(panel.passphrase.read(cx).value().to_string()),
                    scope,
                    keys,
                });
                panel.clear_passphrases(window, cx);
                Some(Job {
                    path,
                    library: label,
                    documents,
                    secrets,
                })
            }) else {
                return;
            };
            let secrets = job.secrets.is_some();
            let shown = job.path.display().to_string();
            let result = runtime
                .spawn(write(job))
                .await
                .unwrap_or(Err(backup::Error::Crypto));
            let _ = panel.update(cx, |panel, cx| {
                panel.exporting = false;
                match result {
                    Ok(summary) => {
                        panel.done = Some(Exported {
                            summary,
                            secrets,
                            path: shown,
                        })
                    }
                    Err(error) => {
                        panel.error = Some(panel.text(match error {
                            backup::Error::FileTooLarge => tr!("export_file_large"),
                            backup::Error::TooManyRecords => tr!("export_too_many_records"),
                            _ => tr!("export_failed"),
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn done(&self, exported: &Exported) -> Div {
        let summary = &exported.summary;
        let mut lines = vec![self.text(tr!(
            "export_counts",
            hosts = summary.hosts,
            groups = summary.groups,
            snippets = summary.snippets,
            rules = summary.rules
        ))];
        if exported.secrets {
            lines.push(self.text(tr!(
                "export_secret_counts",
                keys = summary.keys,
                credentials = summary.credentials
            )));
        }
        let mut warnings = Vec::new();
        if summary.not_exported != 0 {
            warnings.push(self.text(tr!("export_not_exported", count = summary.not_exported)));
        }
        if summary.unreadable_secrets != 0 {
            warnings.push(self.text(tr!(
                "export_secrets_failed",
                count = summary.unreadable_secrets
            )));
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ui::icon(IconName::Check, 16.).text_color(SUCCESS.rgb()))
                    .child(self.text(tr!("export_done"))),
            )
            .children(lines.into_iter().map(|line| div().child(line)))
            .children(
                warnings
                    .into_iter()
                    .map(|warning| div().text_color(ERROR.rgb()).child(warning)),
            )
            .child(
                div()
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("export_path", path = exported.path.as_str()))),
            )
    }
}

/// Writes the backup that `job` describes, reading host credentials and keys only when it carries
/// a passphrase.
async fn write(job: Job) -> Result<Summary, backup::Error> {
    let export = backup::export(&job.documents);
    let mut summary = Summary {
        not_exported: export.not_exported,
        ..Summary::default()
    };
    for document in &export.documents {
        match document {
            Document::Profile { .. } => summary.hosts += 1,
            Document::Group { .. } => summary.groups += 1,
            Document::Snippet { .. } => summary.snippets += 1,
            Document::ForwardingRule { .. } => summary.rules += 1,
            _ => {}
        }
    }
    let secrets = match job.secrets {
        Some(source) => {
            let (secrets, unreadable) =
                read_secrets(&export.documents, source.scope, source.keys).await;
            summary.keys = secrets.keys.len();
            summary.credentials = secrets.credentials.len();
            summary.unreadable_secrets = unreadable;
            Some((secrets, source.passphrase))
        }
        None => None,
    };
    let path = job.path;
    let library = job.library;
    tokio::task::spawn_blocking(move || {
        let secrets = secrets
            .as_ref()
            .map(|(secrets, passphrase)| (secrets, passphrase.as_str()));
        let bytes = backup::encode(&library, SystemTime::now(), &export, secrets)?;
        backup::save(&path, &bytes)
    })
    .await
    .map_err(|_| backup::Error::Crypto)??;
    Ok(summary)
}

/// The saved credentials of the exported profiles, read the way the host editor reads them, and
/// the keys they use. Also returns how many credentials and keys could not be read.
async fn read_secrets(
    documents: &[Document],
    scope: Option<String>,
    sources: KeySources,
) -> (Secrets, usize) {
    let Some(scope) = scope else {
        return (Secrets::default(), 0);
    };
    let associations: Vec<(Uuid, String)> = documents
        .iter()
        .filter_map(|document| {
            let (id, target) = credentials::profile_target_in(document, documents)?;
            Some((id, credentials::profile_id(&scope, id, &target)))
        })
        .collect();
    let count = associations.len();
    let loaded = tokio::task::spawn_blocking(move || {
        associations
            .into_iter()
            .map(|(profile, association)| (profile, ProfileCredentials::load(&association)))
            .collect::<Vec<_>>()
    })
    .await;
    let Ok(loaded) = loaded else {
        return (Secrets::default(), count);
    };
    let mut unreadable = 0;
    let mut credentials = Vec::new();
    let mut key_ids = Vec::new();
    for (profile, result) in loaded {
        match result {
            Ok(Some(value))
                if value.username.is_some() || value.password.is_some() || value.key.is_some() =>
            {
                if let Some(key) = value.key
                    && !key_ids.contains(&key)
                {
                    key_ids.push(key);
                }
                credentials.push(backup::Credential {
                    profile,
                    username: value.username,
                    password: value.password,
                    key: value.key,
                });
            }
            Ok(_) => {}
            Err(_) => unreadable += 1,
        }
    }
    let mut keys = Vec::new();
    for id in key_ids {
        match sources.material(id).await {
            Ok((entry, material)) if !entry.is_windows_hello() => keys.push(backup::Key {
                id,
                label: entry.label,
                secret: material.secret,
                passphrase: material.passphrase,
            }),
            _ => unreadable += 1,
        }
    }
    let exported: HashSet<Uuid> = keys.iter().map(|key| key.id).collect();
    for credential in &mut credentials {
        if credential.key.is_some_and(|key| !exported.contains(&key)) {
            credential.key = None;
        }
    }
    credentials.retain(|credential| {
        credential.username.is_some() || credential.password.is_some() || credential.key.is_some()
    });
    (Secrets { keys, credentials }, unreadable)
}

impl Render for ExportPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let include = self.text(tr!("export_include_secrets"));
        ui::section(self.text(tr!("export_title")))
            .child(
                div()
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("export_description"))),
            )
            .child(
                ui::labeled_field(
                    self.text(tr!("export_library")),
                    self.storage.render(
                        "export-storage",
                        self.text(tr!("export_library")),
                        self.exporting,
                    ),
                )
                .max_w(px(320.)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Switch::new("export-include-secrets")
                            .accessibility_label(include.clone())
                            .checked(self.include_secrets)
                            .disabled(self.exporting)
                            .on_change(cx.listener(|panel, &enabled: &bool, window, cx| {
                                panel.include_secrets = enabled;
                                panel.error = None;
                                if !enabled {
                                    panel.generated = None;
                                    panel.clear_passphrases(window, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(include),
            )
            .when(self.include_secrets, |section| {
                section
                    .child(
                        div()
                            .text_size(px(TEXT_SM))
                            .text_color(MUTED.rgb())
                            .child(self.text(tr!("export_secrets_help"))),
                    )
                    .child(
                        ui::field(self.text(tr!("export_passphrase")), &self.passphrase)
                            .max_w(px(320.)),
                    )
                    .child(
                        ui::field(self.text(tr!("export_passphrase_confirm")), &self.confirm)
                            .max_w(px(320.)),
                    )
                    .child(
                        div().child(
                            Button::new("export-generate-passphrase")
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .label(self.text(tr!("export_generate_passphrase")))
                                .disabled(self.exporting)
                                .on_click(cx.listener(|panel, _, window, cx| {
                                    panel.generate_passphrase(window, cx)
                                })),
                        ),
                    )
            })
            .when(
                self.generated.as_ref().is_some_and(|generated| {
                    self.done.is_some()
                        || self.exporting
                        || self.passphrase.read(cx).value() == generated.as_str()
                }),
                |section| section.child(self.generated_passphrase(cx)),
            )
            .when_some(self.done.as_ref(), |section, exported| {
                section.child(self.done(exported))
            })
            .when_some(self.error.clone(), |section, error| {
                section.child(div().text_color(ERROR.rgb()).child(error))
            })
            .child(
                div().child(
                    Button::new("export-backup")
                        .primary()
                        .label(self.text(tr!("export_action")))
                        .loading(self.exporting)
                        .disabled(self.exporting)
                        .focus_ring(window.last_input_was_keyboard())
                        .on_click(cx.listener(|panel, _, window, cx| panel.export(window, cx))),
                ),
            )
    }
}
