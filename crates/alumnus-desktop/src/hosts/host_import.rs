use std::rc::Rc;

use alumnus_client_core::{
    host_import::{self, Format, Preview},
    replica,
};
use alumnus_sync_protocol::Document;
use gpui::{
    App, Div, FontWeight, PathPromptOptions, ScrollHandle, WeakEntity, Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _, FocusableExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::{DialogDescription, DialogTitle},
};
use gpui_kit_assets::IconName;
use mf2::{Message, native::NativeI18n};
use tokio::runtime::Handle;

use super::{Hosts, Library, Scope, cloud_panel::ReplicaView};
use crate::{
    tr,
    ui::{
        self, CONTROL, DIVIDER, ERROR, MUTED, SUCCESS, SURFACE, TEXT_BASE, TEXT_SM, TEXT_TITLE,
        confirmation_dialog::dialog_frame, storage_select::StorageSelect,
    },
};

const SOURCES: [(Format, &str, IconName); 5] = [
    (Format::Putty, "PuTTY", IconName::SquareTerminal),
    (Format::MobaXterm, "MobaXterm", IconName::Monitor),
    (Format::Csv, "CSV", IconName::Table),
    (Format::SecureCrt, "SecureCRT", IconName::Shield),
    (Format::SshConfig, "ssh_config", IconName::FileCode),
];

struct ImportFile {
    name: String,
    preview: Preview,
}

enum WriteFailure {
    VaultFull,
    Save,
}

enum Stage {
    Format,
    Preview(ImportFile),
    Done {
        summary: String,
        destination: String,
    },
}

struct ImportDialog {
    hosts: WeakEntity<Hosts>,
    messages: Rc<NativeI18n>,
    runtime: Handle,
    scroll: ScrollHandle,
    storage: StorageSelect<Library>,
    destination: Library,
    stage: Stage,
    reading: bool,
    saving: bool,
    error: Option<String>,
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
                            move |_, window, cx| open_import(import_owner.clone(), window, cx),
                        ),
                    )
            },
        )
    }
}

fn open_import(hosts: WeakEntity<Hosts>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        if window.has_active_dialog(cx) {
            return;
        }
        let Some(owner) = hosts.upgrade() else { return };
        let owner = owner.read(cx);
        if !owner.library_ready() || owner.pending || owner.library_store.database.is_none() {
            return;
        }
        let destination = match owner.scope {
            Scope::Group(library, _) => library,
            Scope::All => owner
                .vault_filter
                .unwrap_or_else(|| owner.cloud.default_library()),
        };
        let destination = if owner.cloud.can_write(destination) {
            destination
        } else {
            Library::Local
        };
        let options = owner.writable_storage_options(destination);
        let (runtime, messages) = (owner.runtime.clone(), owner.messages.clone());
        let view = cx.new(|cx| {
            let mut storage = StorageSelect::new(
                window,
                cx,
                |dialog: &mut ImportDialog, destination, _, cx| {
                    dialog.destination = destination;
                    dialog.error = None;
                    cx.notify();
                },
            );
            storage.refresh(options, destination, window, cx);
            ImportDialog {
                hosts,
                runtime,
                messages,
                scroll: ScrollHandle::new(),
                storage,
                destination,
                stage: Stage::Format,
                reading: false,
                saving: false,
                error: None,
            }
        });
        window.open_dialog(cx, move |dialog, window, _| {
            let cancel = view.clone();
            let body = view.clone();
            dialog_frame(dialog)
                .w((window.viewport_size().width - px(40.)).min(px(720.)))
                .bg(SURFACE.rgb())
                .on_ok(|_, _, _| false)
                .on_cancel(move |_, _, cx| !cancel.read(cx).saving)
                .content(move |content, _, _| content.gap_0().child(body.clone()))
        });
    });
}

impl ImportDialog {
    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    fn choose_file(&mut self, format: Format, window: &Window, cx: &mut Context<Self>) {
        if self.reading || self.saving {
            return;
        }
        self.reading = true;
        self.error = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.text(tr!("import_hosts_choose_file")).into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |dialog, cx| {
            let result = match picker.await {
                Ok(Ok(paths)) => match paths.and_then(|paths| paths.into_iter().next()) {
                    Some(path) => runtime
                        .spawn_blocking(move || {
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned();
                            host_import::read(&path, format)
                                .map(|preview| Some(ImportFile { name, preview }))
                        })
                        .await
                        .ok(),
                    None => Some(Ok(None)),
                },
                _ => None,
            };
            let _ = dialog.update_in(cx, |dialog, _, cx| {
                dialog.reading = false;
                match result {
                    Some(Ok(Some(file))) => dialog.stage = Stage::Preview(file),
                    Some(Ok(None)) => {}
                    error => {
                        dialog.error = Some(match error {
                            Some(Err(host_import::Error::FileTooLarge)) => {
                                dialog.text(tr!("import_hosts_file_large"))
                            }
                            Some(Err(host_import::Error::TooManyRecords)) => {
                                dialog.text(tr!("import_hosts_too_many"))
                            }
                            _ => dialog.text(tr!("import_hosts_read_failed")),
                        })
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Stage::Preview(file) = &self.stage else {
            return;
        };
        if self.saving || file.preview.documents().is_empty() {
            return;
        }
        let library = self.destination;
        let summary = self.summary(&file.preview);
        let Some(target) = self
            .hosts
            .update(cx, |hosts, cx| {
                if !hosts.library_ready() || hosts.storage_busy() || !hosts.cloud.can_write(library)
                {
                    return None;
                }
                let store = hosts.library_store.database.clone()?;
                let replica = if library == Library::Local {
                    None
                } else {
                    Some(hosts.cloud.replica(library)?.clone())
                };
                let label = library.label(hosts);
                hosts.pending = true;
                cx.notify();
                Some((store, replica, label))
            })
            .ok()
            .flatten()
        else {
            self.error = Some(self.text(tr!("import_hosts_destination_unavailable")));
            cx.notify();
            return;
        };
        let (store, replica, destination) = target;
        self.error = None;
        self.saving = true;
        let documents = file.preview.documents().to_vec();
        let owner = self.hosts.clone();
        let cloud = replica.clone();
        let write = self.runtime.spawn(async move {
            match cloud {
                Some(replica) => replica
                    .import_hosts(documents)
                    .await
                    .map(|(documents, issues)| ReplicaView::cloud(documents, issues))
                    .map_err(|error| match error {
                        replica::Error::ImportExceedsVaultLimit => WriteFailure::VaultFull,
                        _ => WriteFailure::Save,
                    }),
                None => store
                    .import_local_hosts(&documents)
                    .await
                    .map(ReplicaView::local)
                    .map_err(|_| WriteFailure::Save),
            }
        });
        cx.spawn(async move |dialog, cx| {
            let result = write.await.unwrap_or(Err(WriteFailure::Save));
            let saved = result.is_ok();
            let full = matches!(result, Err(WriteFailure::VaultFull));
            let _ = owner.update(cx, |hosts, cx| {
                hosts.pending = false;
                if let Ok(view) = result
                    && replica
                        .as_ref()
                        .is_none_or(|replica| hosts.cloud.is_current(library, replica))
                {
                    hosts.publish_library(library, view);
                }
                hosts.finish_library_write(saved && replica.is_some(), cx);
            });
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.saving = false;
                if saved {
                    dialog.stage = Stage::Done {
                        summary,
                        destination,
                    };
                } else {
                    dialog.error = Some(if full {
                        dialog.text(tr!("import_hosts_vault_full"))
                    } else {
                        dialog.text(tr!("import_hosts_save_failed"))
                    });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn summary(&self, preview: &Preview) -> String {
        self.text(tr!(
            "import_hosts_counts",
            hosts = preview.hosts,
            groups = preview.groups()
        ))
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
                    .filter(|record| matches!(record, Document::Group { .. })),
            )
            .take(VISIBLE_RECORDS)
            .filter_map(|record| match record {
                Document::Profile { name, host, .. } => Some((IconName::Server, name, Some(host))),
                Document::Group { name, .. } => Some((IconName::LayoutGrid, name, None)),
                _ => None,
            });
        div()
            .w_full()
            .max_w(px(430.))
            .rounded(px(ui::CONTROL_RADIUS))
            .bg(CONTROL.rgb())
            .px_3()
            .py_2()
            .text_left()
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

    fn sources(&self, window: &Window, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap_4()
            .children(SOURCES.into_iter().map(|(format, name, icon)| {
                Button::new(name)
                    .ghost()
                    .w(px(76.))
                    .h(px(102.))
                    .p_0()
                    .accessibility_label(name)
                    .focus_ring(window.last_input_was_keyboard())
                    .disabled(self.reading)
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
                                    .rounded(px(crate::ui::SECTION_RADIUS))
                                    .border_1()
                                    .border_color(DIVIDER.rgb())
                                    .bg(CONTROL.rgb())
                                    .child(ui::icon(icon, 22.)),
                            )
                            .child(
                                div()
                                    .text_size(px(TEXT_SM))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name),
                            ),
                    )
                    .on_click(cx.listener(move |dialog, _, window, cx| {
                        dialog.choose_file(format, window, cx)
                    }))
            }))
    }

    fn description(&self, text: String) -> DialogDescription {
        DialogDescription::new()
            .text_color(MUTED.rgb())
            .text_size(px(TEXT_BASE))
            .line_height(px(21.))
            .child(text)
    }
}

impl Render for ImportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, glyph) = match self.stage {
            Stage::Format => (self.text(tr!("import_hosts_title")), IconName::Download),
            Stage::Preview(_) => (self.text(tr!("import_hosts_preview")), IconName::Download),
            Stage::Done { .. } => (self.text(tr!("import_hosts_done")), IconName::Check),
        };
        let choose = matches!(self.stage, Stage::Format);
        let body = match &self.stage {
            Stage::Format => div()
                .gap_4()
                .items_center()
                .child(self.description(self.text(tr!("import_hosts_description"))))
                .child(div().pt(px(42.)).child(self.sources(window, cx)))
                .when(self.reading, |body| {
                    body.child(ui::loading(self.text(tr!("import_hosts_reading")), cx))
                }),
            Stage::Preview(file) => div()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_color(MUTED.rgb())
                        .child(file.name.clone()),
                )
                .child(self.description(self.summary(&file.preview)))
                .when(!file.preview.documents().is_empty(), |body| {
                    body.child(self.preview_records(&file.preview))
                })
                .when(file.preview.skipped != 0, |body| {
                    body.child(self.description(
                        self.text(tr!("import_hosts_skipped", count = file.preview.skipped)),
                    ))
                })
                .when(file.preview.documents().is_empty(), |body| {
                    body.child(self.description(self.text(tr!("import_hosts_empty"))))
                })
                .when(!file.preview.documents().is_empty(), |body| {
                    body.child(
                        ui::labeled_field(
                            self.text(tr!("host_storage")),
                            self.storage.render(
                                "host-import-storage",
                                self.text(tr!("host_storage")),
                                self.saving,
                            ),
                        )
                        .w_full()
                        .max_w(px(320.)),
                    )
                }),
            Stage::Done {
                summary,
                destination,
            } => div()
                .items_center()
                .child(self.description(summary.clone()))
                .child(self.description(self.text(tr!(
                    "import_hosts_destination",
                    destination = destination.as_str()
                )))),
        };
        let preview = match &self.stage {
            Stage::Preview(file) => Some(file),
            _ => None,
        };
        let close = match self.stage {
            Stage::Format => self.text(tr!("import_hosts_later")),
            Stage::Preview(_) => self.text(tr!("cancel")),
            Stage::Done { .. } => self.text(tr!("import_hosts_finish")),
        };
        div()
            .flex()
            .flex_col()
            .child(
                ui::vertical_scroll(div().id("host-import-content"), &self.scroll)
                    .min_h_0()
                    .max_h((window.viewport_size().height - px(136.)).max(px(160.)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .text_center()
                            .min_h(px(if choose { 460. } else { 280. }))
                            .px_6()
                            .pt(px(38.))
                            .pb_6()
                            .gap_4()
                            .child(
                                ui::record_icon(glyph, 58., CONTROL)
                                    .when(matches!(self.stage, Stage::Done { .. }), |icon| {
                                        icon.text_color(SUCCESS.rgb())
                                    }),
                            )
                            .child(
                                DialogTitle::new()
                                    .text_size(px(TEXT_TITLE))
                                    .font_weight(FontWeight::BOLD)
                                    .child(title),
                            )
                            .child(body.flex().flex_col().w_full())
                            .when_some(self.error.clone(), |column, error| {
                                column.child(div().text_color(ERROR.rgb()).child(error))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .py_4()
                    .border_t_1()
                    .border_color(DIVIDER.rgb())
                    .child(
                        Button::new("close-host-import")
                            .ghost()
                            .label(close)
                            .disabled(self.saving)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .when(choose, |footer| {
                        footer.child(
                            div()
                                .text_size(px(TEXT_SM))
                                .text_color(MUTED.rgb())
                                .child(self.text(tr!("import_hosts_help"))),
                        )
                    })
                    .when_some(preview, |footer, file| {
                        footer
                            .child(
                                Button::new("host-import-back")
                                    .ghost()
                                    .label(self.text(tr!("import_hosts_another")))
                                    .disabled(self.saving)
                                    .on_click(cx.listener(|dialog, _, _, cx| {
                                        dialog.stage = Stage::Format;
                                        dialog.error = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("confirm-host-import")
                                    .primary()
                                    .label(self.text(tr!("import_hosts_action")))
                                    .loading(self.saving)
                                    .disabled(self.saving || file.preview.documents().is_empty())
                                    .on_click(cx.listener(|dialog, _, _, cx| dialog.submit(cx))),
                            )
                    }),
            )
    }
}
