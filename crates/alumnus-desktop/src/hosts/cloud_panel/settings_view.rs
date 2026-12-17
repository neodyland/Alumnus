use std::collections::HashSet;

use alumnus_client_core::{replica::SyncIssueKind, sync_api::SyncApi};

use gpui::{SharedString, px};
use gpui_component::{
    Disableable as _, Selectable as _, button::ButtonVariants as _, switch::Switch,
};
use gpui_kit_assets::IconName;

use crate::{
    cloud::Status,
    ui::{self, BORDER, ERROR, SUCCESS},
};

use crate::hosts::*;

use super::*;

impl Hosts {
    pub(in crate::hosts) fn cloud_toolbar(&self, cx: &Context<Self>) -> impl IntoElement {
        self.cloud_toolbar_for(None, cx)
    }

    fn cloud_toolbar_for(
        &self,
        account: Option<&CloudAccount>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        use Status::*;
        let keychain = self.keychain.read(cx);
        let connections = account.map_or(self.cloud.connections.as_slice(), std::slice::from_ref);
        let states = || {
            connections.iter().flat_map(|connection| {
                let hosts = if connection.sync_task.is_some()
                    && !matches!(connection.status, SignIn)
                    && !connection.status.requires_upgrade()
                {
                    Syncing
                } else {
                    connection.status
                };
                [
                    hosts,
                    keychain
                        .personal_sync_status(connection.id)
                        .unwrap_or(Locked),
                ]
            })
        };
        let any_issue = |kind| {
            connections.iter().any(|connection| {
                connection.has_issue(kind) || keychain.personal_has_issue(connection.id, kind)
            })
        };
        let (state, icon, color) = if states().any(|status| matches!(status, UpgradeServer)) {
            (
                self.text(tr!("sync_upgrade_server")),
                IconName::Cloud,
                ERROR,
            )
        } else if states().any(|status| matches!(status, UpgradeClient)) {
            (
                self.text(tr!("sync_upgrade_client")),
                IconName::Cloud,
                ERROR,
            )
        } else if states().any(|status| matches!(status, Syncing)) {
            (
                self.text(tr!("sync_working")),
                IconName::LoaderCircle,
                MUTED,
            )
        } else if account.is_none()
            && connections.len() > 1
            && states().any(|status| !matches!(status, Synced))
        {
            (
                self.text(tr!("cloud_connections_need_attention")),
                IconName::Cloud,
                ERROR,
            )
        } else if states().any(|status| matches!(status, CredentialStorage)) {
            (
                self.text(tr!("sync_credential_storage_failed")),
                IconName::Key,
                ERROR,
            )
        } else if states().any(|status| matches!(status, CreationLimit)) {
            (
                self.text(tr!("sync_creation_limit")),
                IconName::Cloud,
                ERROR,
            )
        } else if states().any(|status| matches!(status, Offline)) {
            (self.text(tr!("sync_offline")), IconName::Cloud, MUTED)
        } else if states().any(|status| matches!(status, SignIn)) {
            (
                self.text(tr!("sync_sign_in_needed")),
                IconName::Cloud,
                MUTED,
            )
        } else if states().any(|status| matches!(status, Locked)) {
            (
                self.text(tr!("personal_hosts_locked")),
                IconName::Key,
                MUTED,
            )
        } else if any_issue(SyncIssueKind::Rejected) {
            let label = if any_issue(SyncIssueKind::Conflict) {
                self.text(tr!("sync_needs_attention"))
            } else {
                self.text(tr!("sync_rejected_status"))
            };
            (label, IconName::Cloud, ERROR)
        } else if any_issue(SyncIssueKind::Conflict) {
            (self.text(tr!("conflicts")), IconName::Cloud, ERROR)
        } else {
            (self.text(tr!("sync_current")), IconName::Check, SUCCESS)
        };
        let busy = self.cloud.restoring
            || keychain.private_sync_busy()
            || connections
                .iter()
                .all(|connection| connection.sync_task.is_some());
        let connection = account.map(|connection| connection.id);
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w(px(115.))
                    .flex_1()
                    .text_size(px(crate::ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(if icon == IconName::LoaderCircle {
                        ui::loading_icon(14., cx)
                    } else {
                        ui::icon(icon, 14.)
                            .text_color(color.rgb())
                            .into_any_element()
                    })
                    .child(state),
            )
            .child(
                Button::new("sync-now")
                    .label(self.text(tr!("sync_now")))
                    .ghost()
                    .h(px(28.))
                    .disabled(busy || self.pending || self.autosave.busy())
                    .on_click(cx.listener(move |this, _, _, cx| this.sync_cloud(connection, cx))),
            )
            .when(self.shell.workspace != Workspace::CloudSync, |toolbar| {
                toolbar.child(
                    wrapping_button("sync-settings", self.text(tr!("cloud_sync")))
                        .ghost()
                        .h(px(28.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.switch_workspace(Workspace::CloudSync, window, cx)
                        })),
                )
            })
    }

    pub(in crate::hosts) fn cloud_settings_panel(&self, cx: &Context<Self>) -> impl IntoElement {
        let disabled = self.storage_busy();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(620.))
            .child(
                div()
                    .text_size(px(crate::ui::TEXT_TITLE))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.text(tr!("cloud_sync"))),
            )
            .child(self.text(tr!("sync_data_notice")));
        if self.cloud.connected() {
            panel = panel.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(self.cloud.connections.iter().map(|connection| {
                        let id = connection.id;
                        let label = self.text(tr!(
                            "cloud_account_label",
                            subject = connection.subject(),
                            server = connection.server_label()
                        ));
                        wrapping_button(SharedString::from(format!("cloud-account-{id}")), label)
                            .selected(self.cloud.selected == Some(id))
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_cloud(Some(id), window, cx);
                            }))
                    }))
                    .child(
                        wrapping_button("add-cloud", self.text(tr!("add_cloud")))
                            .icon(ui::icon(IconName::Plus, 14.))
                            .ghost()
                            .selected(self.cloud.selected.is_none())
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.select_cloud(None, window, cx);
                                if let Some(input) = &this.cloud.server_input {
                                    cx.focus_view(input, window);
                                }
                            })),
                    ),
            );
        }
        if self.cloud.signing_in() {
            if self.cloud.login_task.is_none() {
                return panel.child(ui::loading(self.text(tr!("finishing_sign_in")), cx));
            }
            let progress = if self.cloud.login_in_browser {
                self.text(tr!("waiting_for_browser"))
            } else {
                self.text(tr!("finishing_sign_in"))
            };
            return panel.child(ui::loading(progress, cx)).child(
                div().child(
                    Button::new("cancel-sign-in")
                        .label(self.text(tr!("cancel")))
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_login(cx))),
                ),
            );
        }
        if let Some(connection) = self.cloud.selected() {
            let id = connection.id;
            let needs_sign_in = matches!(connection.status, Status::SignIn);
            panel = panel
                .child(self.cloud_toolbar_for(Some(connection), cx))
                .when(matches!(connection.status, Status::Locked), |panel| {
                    panel.child(
                        Button::new("unlock-personal-hosts")
                            .label(self.text(tr!("private_vault_unlock")))
                            .disabled(self.storage_busy() || self.keychain.read(cx).busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.unlock_personal_hosts(id, window, cx)
                            })),
                    )
                })
                .when(!connection.view.issues.is_empty(), |panel| {
                    panel.child(self.sync_issues_panel(
                        Library::Cloud(id),
                        &connection.view.issues,
                        cx,
                    ))
                })
                .child(self.default_storage_setting(id, cx))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("cloud-import-start")
                                .label(self.text(tr!("cloud_import_personal")))
                                .disabled(disabled || !self.cloud.can_write(Library::Cloud(id)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cloud.import = Some(HashSet::new());
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("sign-out")
                                .label(self.text(tr!("sign_out")))
                                .danger()
                                .disabled(disabled)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_sign_out(id, window, cx)
                                })),
                        ),
                )
                .children(
                    self.cloud
                        .import
                        .as_ref()
                        .map(|selection| self.import_panel(selection, cx)),
                )
                .when(!needs_sign_in, |panel| {
                    panel.child(self.vault_settings(connection, cx))
                });
            if !needs_sign_in && self.cloud.password_form.is_none() {
                return panel;
            }
        }
        if let Some(form) = &self.cloud.password_form {
            return panel.child(self.password_form(form, cx));
        }
        if let Some(server) = SyncApi::restricted_server() {
            panel = panel
                .child(ui::labeled_field(
                    self.text(tr!("dev_sync_server")),
                    div().whitespace_normal().child(server.to_string()),
                ))
                .child(
                    div()
                        .text_color(MUTED.rgb())
                        .text_size(px(ui::TEXT_SM))
                        .child(self.text(tr!("dev_sync_help"))),
                );
        } else if let Some(input) = &self.cloud.server_input {
            panel = panel.child(field(self.text(tr!("sync_server_url")), input));
        } else {
            return panel;
        }
        panel.child(
            div().child(
                Button::new("sign-in")
                    .label(self.text(tr!("sign_in")))
                    .primary()
                    .disabled(disabled || self.library_store.database.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.discover_sign_in(window, cx))),
            ),
        )
    }

    fn default_storage_setting(&self, id: Uuid, cx: &Context<Self>) -> impl IntoElement {
        let label = self.text(tr!("default_to_personal_vault"));
        div()
            .flex()
            .items_center()
            .gap_3()
            .p_3()
            .rounded(px(crate::ui::SECTION_RADIUS))
            .border_1()
            .border_color(BORDER.rgb())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .gap_1()
                    .whitespace_normal()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(label.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(crate::ui::TEXT_SM))
                            .text_color(MUTED.rgb())
                            .child(self.text(tr!("default_storage_scope"))),
                    ),
            )
            .child(
                Switch::new("default-storage")
                    .accessibility_label(label)
                    .flex_shrink_0()
                    .checked(self.cloud.default_connection == Some(id))
                    .disabled(self.pending || self.autosave.busy() || self.cloud.signing_in())
                    .on_change(cx.listener(move |this, &personal: &bool, _, cx| {
                        this.save_default_storage(personal.then_some(id), cx);
                    })),
            )
    }

    fn save_default_storage(&mut self, connection: Option<Uuid>, cx: &mut Context<Self>) {
        if self.pending
            || self.autosave.busy()
            || self.cloud.signing_in()
            || self.cloud.default_connection == connection
        {
            return;
        }
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        self.cloud.saving_default_storage = true;
        self.pending = true;
        self.error = None;
        cx.notify();
        let save = self
            .runtime
            .spawn(async move { store.set_default_cloud_connection(connection).await });
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                this.cloud.saving_default_storage = false;
                this.pending = false;
                match result {
                    Ok(Ok(())) => {
                        this.cloud.default_connection = connection;
                        this.keychain.update(cx, |keychain, _| {
                            keychain.set_default_connection(connection)
                        });
                    }
                    _ => this.error = Some(this.text(tr!("sync_settings_failed"))),
                }
                this.finish_library_write(true, cx);
            });
        })
        .detach();
    }

    fn import_panel(&self, selected: &HashSet<EntityKey>, cx: &Context<Self>) -> impl IntoElement {
        let keychain = self.keychain.read(cx);
        let options: Vec<_> = self
            .library_store
            .local
            .iter()
            .filter(|document| {
                matches!(document, Document::Profile { .. } | Document::Group { .. })
            })
            .map(|document| (document.key(), self.document_summary(document)))
            .chain(keychain.local_copy_options())
            .collect();
        ui::section_surface()
            .gap_2()
            .children(
                options
                    .is_empty()
                    .then(|| self.text(tr!("nothing_to_import"))),
            )
            .children((!options.is_empty()).then(|| {
                div()
                    .text_size(px(crate::ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("cloud_import_details")))
            }))
            .children(options.into_iter().map(|(key, label)| {
                let button = Button::new(SharedString::from(format!("select-import-{}", key.id)))
                    .label(label)
                    .w_full()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(selected) = &mut this.cloud.import {
                            if !selected.remove(&key) {
                                selected.insert(key);
                            }
                            cx.notify();
                        }
                    }));
                if selected.contains(&key) {
                    button.secondary()
                } else {
                    button.ghost()
                }
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("import-selected")
                            .label(self.text(tr!("cloud_import")))
                            .primary()
                            .disabled(
                                selected.is_empty()
                                    || self.pending
                                    || self.autosave.busy()
                                    || keychain.busy()
                                    || self.cloud.selected().is_none_or(|connection| {
                                        !self.cloud.can_write(Library::Cloud(connection.id))
                                    }),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.import(cx))),
                    )
                    .child(
                        Button::new("cancel-import")
                            .label(self.text(tr!("cancel")))
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cloud.import = None;
                                cx.notify();
                            })),
                    ),
            )
    }

    pub(super) fn mutation_summary(&self, library: Library, mutation: Option<&Mutation>) -> String {
        match mutation {
            Some(Mutation::Put { document }) => {
                let profile = self.document_summary(document);
                let Document::Profile { group_id, .. } = document.as_ref() else {
                    return profile;
                };
                let group = group_id
                    .and_then(|id| {
                        self.library_documents(library)
                            .iter()
                            .find_map(|record| match record {
                                Document::Group {
                                    id: group, name, ..
                                } if *group == id => Some(name.clone()),
                                _ => None,
                            })
                    })
                    .unwrap_or_else(|| self.text(tr!("ungrouped")));
                self.text(tr!(
                    "profile_group_summary",
                    profile = profile.as_str(),
                    group = group.as_str()
                ))
            }
            _ => self.text(tr!("record_deleted")),
        }
    }

    pub(in crate::hosts) fn document_summary(&self, document: &Document) -> String {
        match document {
            Document::Group { name, .. } | Document::ForwardingRule { name, .. } => name.clone(),
            Document::Snippet { .. } | Document::SnippetPackage { .. } => {
                super::super::snippets::snippet_name(document).to_owned()
            }
            Document::Credential { .. } | Document::Encrypted { .. } => {
                self.text(tr!("identities"))
            }
            Document::Profile {
                name,
                host,
                port,
                username,
                ..
            } => {
                let endpoint = self.endpoint_summary(
                    host,
                    port.unwrap_or(super::super::DEFAULT_PORT),
                    username,
                );
                self.text(tr!(
                    "profile_summary",
                    name = name.as_str(),
                    endpoint = endpoint.as_str()
                ))
            }
        }
    }
}
