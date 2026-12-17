use std::{collections::HashSet, future::Future, sync::Arc};

use alumnus_client_core::{
    known_hosts::{ImportResult, KnownHost, read_import},
    store::{Store, StoreError},
};
use gpui::{PathPromptOptions, WeakEntity, Window, prelude::*, px};
use gpui_component::menu::PopupMenu;
use gpui_kit_assets::IconName;

use super::{KnownHosts, Notice};
use crate::{
    hosts::Workspace,
    library_usage::Item,
    tr,
    ui::{
        self,
        remove_dialog::{RemoveDialog, RemovePreview},
    },
};

enum WriteOutcome {
    Imported(ImportResult),
    Removed(bool),
}

pub(in crate::hosts) struct WriteFinished {
    pub failed: bool,
}

impl gpui::EventEmitter<WriteFinished> for KnownHosts {}

async fn load_entries(store: &Store) -> Result<Vec<(KnownHost, Item)>, StoreError> {
    Ok(store
        .known_hosts()
        .await?
        .into_iter()
        .map(|entry| {
            let item = Item::known_host(&entry.host, entry.port);
            (entry, item)
        })
        .collect())
}

impl KnownHosts {
    pub(in crate::hosts) fn refresh_known_hosts(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(store) = self.store.clone() else {
            return;
        };
        self.busy = true;
        cx.notify();
        let work = self
            .runtime
            .spawn(async move { load_entries(&store).await });
        cx.spawn(async move |session, cx| {
            let result = work.await;
            let _ = session.update(cx, |hosts, cx| {
                hosts.busy = false;
                match result {
                    Ok(Ok(entries)) => hosts.entries = entries,
                    _ => {
                        hosts.notice = Some(Notice {
                            text: hosts.text(tr!("known_hosts_load_failed")),
                            error: true,
                        })
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn choose_known_hosts_file(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.action_pending() || self.store.is_none() {
            return;
        }
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        self.busy = true;
        self.notice = None;
        cx.notify();
        let owner = owner.read(cx);
        let candidates: Vec<_> = owner
            .documents()
            .filter_map(|(library, document)| {
                let (_, target) = owner.effective_profile_target(library, document)?;
                Some((target.host, target.port))
            })
            .chain(
                self.entries
                    .iter()
                    .map(|(entry, _)| (entry.host.clone(), entry.port)),
            )
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.text(tr!("choose_known_hosts_file")).into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |session, cx| {
            let result = match picker.await {
                Ok(Ok(paths)) => {
                    if let Some(path) = paths.and_then(|paths| paths.into_iter().next()) {
                        runtime
                            .spawn_blocking(move || read_import(&path, &candidates))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .map(Some)
                            .ok_or(())
                    } else {
                        Ok(None)
                    }
                }
                _ => Err(()),
            };
            let _ = session.update_in(cx, |hosts, _, cx| {
                hosts.busy = false;
                if hosts.is_visible(cx) {
                    match result {
                        Ok(Some(preview)) => hosts.preview = Some(Arc::new(preview)),
                        Ok(None) => {}
                        Err(()) => {
                            hosts.notice = Some(Notice {
                                text: hosts.text(tr!("known_hosts_read_failed")),
                                error: true,
                            })
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn import_known_hosts(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (Some(store), Some(preview)) = (self.store.clone(), self.preview.take()) else {
            return;
        };
        if preview.entries.is_empty() {
            cx.notify();
            return;
        }
        let writer = store.clone();
        self.write_known_hosts(
            store,
            async move {
                Ok(WriteOutcome::Imported(
                    writer.import_known_hosts(&preview.entries).await?,
                ))
            },
            cx,
        );
    }

    pub(super) fn known_host_menu(
        session: &WeakEntity<KnownHosts>,
        entry: &KnownHost,
        menu: PopupMenu,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(hosts) = session.upgrade() else {
            return menu;
        };
        let hosts = hosts.read(cx);
        if !hosts.can_act_on_known_host(entry, cx) {
            return menu;
        }
        let convert = hosts.text(tr!("convert_known_host"));
        let remove = hosts.text(tr!("remove_record"));
        let entry = entry.clone();
        let convert_entry = entry.clone();
        let convert_owner = hosts.owner.clone();
        let convert_session = session.clone();
        let remove_session = session.clone();
        let _ = session.update(cx, |hosts, cx| {
            hosts.selected = Some((entry.host.clone(), entry.port));
            cx.notify();
        });
        menu.min_w(px(180.))
            .item(
                ui::popup_menu_item(convert, IconName::Server).on_click(move |_, window, cx| {
                    let owner = convert_owner.clone();
                    let session = convert_session.clone();
                    let entry = convert_entry.clone();
                    window.defer(cx, move |window, cx| {
                        let Some(view) = session.upgrade() else {
                            return;
                        };
                        if view.read(cx).can_act_on_known_host(&entry, cx) {
                            let _ = owner.update(cx, |hosts, cx| {
                                hosts.switch_workspace_then(
                                    Workspace::Hosts,
                                    window,
                                    cx,
                                    move |hosts, window, cx| {
                                        hosts.new_profile_at(
                                            entry.host,
                                            Some(entry.port),
                                            window,
                                            cx,
                                        );
                                    },
                                );
                            });
                        }
                    });
                }),
            )
            .item(
                ui::popup_menu_item(remove, IconName::Trash).on_click(move |_, window, cx| {
                    let _ = remove_session.update(cx, |hosts, cx| {
                        hosts.request_forget_known_host(&entry, window, cx);
                    });
                }),
            )
    }

    fn can_act_on_known_host(&self, entry: &KnownHost, cx: &gpui::App) -> bool {
        self.is_visible(cx)
            && !self.action_pending()
            && self.entries.iter().any(|(host, _)| host == entry)
    }

    fn request_forget_known_host(
        &mut self,
        entry: &KnownHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_act_on_known_host(entry, cx) {
            return;
        }
        self.removing = Some(entry.clone());
        let entry = entry.clone();
        let dialog_state = RemoveDialog::new(cx);
        let session = cx.entity().downgrade();
        RemoveDialog::open_deferred(window, cx, move |dialog, _, cx| {
            let Some(hosts) = session.upgrade() else {
                return dialog;
            };
            let hosts = hosts.read(cx);
            let submit = session.clone();
            let dismiss = session.clone();
            let expected = entry.clone();
            let target = entry.clone();
            dialog_state.build(
                dialog,
                RemovePreview {
                    title: hosts.text(tr!("forget_known_host_title")),
                    description: hosts.text(tr!("forget_known_host_description")),
                    name: entry.display_address(),
                    summary: entry.key.fingerprint.clone(),
                    icon: IconName::FingerprintPattern,
                },
                &hosts.messages,
                !hosts.busy && hosts.removing.as_ref() == Some(&entry),
                move |_, cx| {
                    submit
                        .update(cx, |hosts, cx| hosts.forget_known_host(&expected, cx))
                        .unwrap_or(false)
                },
                move |_, cx| {
                    let _ = dismiss.update(cx, |hosts, cx| {
                        if hosts.removing.as_ref() == Some(&target) {
                            hosts.removing = None;
                            cx.notify();
                        }
                    });
                },
            )
        });
        cx.notify();
    }

    fn forget_known_host(&mut self, entry: &KnownHost, cx: &mut Context<Self>) -> bool {
        if self.busy || self.removing.as_ref() != Some(entry) {
            return false;
        }
        let Some(store) = self.store.clone() else {
            return false;
        };
        self.removing = None;
        let entry = entry.clone();
        let writer = store.clone();
        self.write_known_hosts(
            store,
            async move {
                Ok(WriteOutcome::Removed(
                    writer.forget_known_host(&entry).await?,
                ))
            },
            cx,
        );
        true
    }

    fn write_known_hosts(
        &mut self,
        store: Store,
        write: impl Future<Output = Result<WriteOutcome, StoreError>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.writing = true;
        self.notice = None;
        cx.notify();
        let work = self.runtime.spawn(async move {
            let outcome = write.await?;
            Ok::<_, StoreError>((outcome, load_entries(&store).await?))
        });
        cx.spawn(async move |session, cx| {
            let result = work.await;
            let _ = session.update(cx, |hosts, cx| {
                hosts.busy = false;
                hosts.writing = false;
                let failed = !matches!(result, Ok(Ok(_)));
                hosts.notice = match result {
                    Ok(Ok((outcome, entries))) => {
                        hosts.entries = entries;
                        match outcome {
                            WriteOutcome::Imported(outcome) => Some(Notice {
                                text: hosts.text(tr!(
                                    "known_hosts_import_result",
                                    added = outcome.added as u64,
                                    existing = outcome.existing as u64,
                                    conflicts = outcome.conflicts as u64,
                                )),
                                error: false,
                            }),
                            WriteOutcome::Removed(true) => {
                                hosts.selected = None;
                                None
                            }
                            WriteOutcome::Removed(false) => Some(Notice {
                                text: hosts.text(tr!("known_host_changed")),
                                error: true,
                            }),
                        }
                    }
                    _ => Some(Notice {
                        text: hosts.text(tr!("known_hosts_save_failed")),
                        error: true,
                    }),
                };
                cx.emit(WriteFinished { failed });
                cx.notify();
            });
        })
        .detach();
    }
}
