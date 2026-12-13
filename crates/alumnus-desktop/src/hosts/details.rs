use alumnus_client_core::ssh::compatibility::LegacyRsaHostKey;
use gpui::{Anchor, App, Div, FontWeight, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::Input,
    menu::DropdownMenu as _,
};
use gpui_kit_assets::IconName;

use super::{Editor, Hosts, ProfileFields};
use crate::{
    tr,
    ui::{self, BORDER, ERROR, MUTED, SURFACE},
};

impl Hosts {
    pub(super) fn close_editor(&mut self, cx: &mut Context<Self>) {
        if self.proxy_saving() {
            return;
        }
        self.hide_editor(cx);
        self.editor = None;
        self.error = None;
    }

    pub(super) fn hide_editor(&mut self, cx: &mut Context<Self>) {
        if self.proxy_saving() {
            return;
        }
        self.flush_editor(cx);
        self.show_details = false;
        self.delete = None;
        if let Some(editor) = &mut self.editor {
            editor.move_group_to = None;
            editor.backspace.menu = None;
            editor.terminal.show_theme_picker = false;
            editor.connection.proxy.close();
            editor.connection.environment.close();
            editor.connection.mosh.menu = None;
            if let Some(profile) = &mut editor.profile {
                profile.chain.close();
            }
            if let Some(group) = &mut editor.group {
                group.chain.close();
            }
        }
    }

    pub(super) fn edit_panel(
        &self,
        editor: &Editor,
        narrow: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let writable = self.cloud.can_write(editor.library);
        let panel = ui::inspector_panel(narrow);
        if editor.connection.proxy.is_open() {
            return self.proxy_panel(panel, editor, &editor.connection.proxy, cx);
        }
        if editor.connection.environment.is_open() {
            return self.environment_panel(panel, editor, writable, cx);
        }
        if let Some(chain) = editor.chain()
            && chain.is_open()
        {
            return self.chain_panel(panel, editor, chain, cx);
        }
        if editor.terminal.show_theme_picker {
            return self.terminal_theme_panel(
                panel,
                editor,
                !writable || self.pending || self.delete.is_some() || self.moving_storage,
                cx,
            );
        }
        let is_profile = editor.profile.is_some();
        let title = if !writable {
            self.text(tr!("view_details"))
        } else if is_profile {
            self.text(tr!("host_details"))
        } else if editor.original.is_some() {
            self.text(tr!("edit_group"))
        } else {
            self.text(tr!("new_group"))
        };
        let document = editor.document(cx);
        let valid = document.is_ok();
        let is_saved = valid && document.as_ref().ok() == editor.original.as_ref();
        let validation_error = document.err();
        let saved = editor.original.is_some();
        let agent_saving = editor
            .profile
            .as_ref()
            .is_some_and(|profile| profile.agent_forwarding.saving);
        let can_connect = valid && self.editor_connection_allowed(editor, cx);
        let saving = agent_saving
            || self.autosave.saving(editor, valid)
            || editor.profile.as_ref().is_some_and(|profile| {
                self.credentials_saving(profile) || profile.credentials.username_picker.linking()
            });

        panel
            .child(
                ui::inspector_header()
                    .child(ui::inspector_title(title))
                    .when(writable, |header| {
                        header.child(self.save_status(editor, saving, is_saved, cx))
                    })
                    .when(!writable, |header| {
                        header.child(
                            div()
                                .text_size(px(crate::ui::TEXT_SM))
                                .text_color(MUTED.rgb())
                                .child(self.text(tr!("vault_read_only"))),
                        )
                    })
                    .when(writable, |header| {
                        header.child(self.editor_actions(editor, can_connect, saving, cx))
                    })
                    .child(
                        ui::inspector_close("close-host-details", self.text(tr!("close_details")))
                            .disabled(self.moving_storage)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_inspector(window, cx, |this, window, cx| {
                                    this.hide_editor(cx);
                                    this.focus.focus(window, cx);
                                    cx.notify();
                                });
                            })),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .px_4()
                    .pt_4()
                    .child(self.storage_control(editor)),
            )
            .child(
                ui::vertical_scroll(div().relative().id("host-details-fields"), &editor.scroll)
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(15.))
                            .p_4()
                            .children(
                                editor.profile.as_ref().map(|profile| {
                                    self.profile_fields(editor, profile, window, cx)
                                }),
                            )
                            .children(editor.group.as_ref().map(|group| {
                                self.group_fields(editor, group, writable, window, cx)
                            }))
                            .children(
                                editor.save_error.as_ref().map(|error| {
                                    div().text_color(ERROR.rgb()).child(error.clone())
                                }),
                            )
                            .children(
                                validation_error
                                    .filter(|field| {
                                        saved
                                            || !matches!(
                                                field,
                                                alumnus_sync_protocol::InvalidField::Host
                                                    | alumnus_sync_protocol::InvalidField::Name
                                            )
                                    })
                                    .map(|field| {
                                        div()
                                            .text_color(ERROR.rgb())
                                            .child(self.validation_message(field))
                                    }),
                            ),
                    )
                    .when(self.moving_storage, |body| {
                        body.child(div().absolute().inset_0().occlude())
                    }),
            )
            .children(
                editor.move_group_to.map(|destination| {
                    self.group_storage_confirmation(editor.draft, destination, cx)
                }),
            )
            .when(is_profile, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .px_4()
                        .pb_2()
                        .pt_4()
                        .child(
                            Button::new("connect-from-details")
                                .label(self.text(tr!("connect")))
                                .primary()
                                .w_full()
                                .h(px(crate::ui::FIELD_HEIGHT))
                                .disabled(self.pending || !can_connect)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.connect_from_editor(window, cx)
                                })),
                        ),
                )
            })
    }

    fn editor_actions(
        &self,
        editor: &Editor,
        can_connect: bool,
        saving: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let draft = editor.draft;
        let saved = editor.original.is_some();
        let show_connect = editor.profile.is_some();
        let hosts = cx.entity().downgrade();
        let connect = self.text(tr!("connect"));
        let remove = if saved {
            self.text(tr!("remove_record"))
        } else {
            self.text(tr!("discard_draft"))
        };
        ui::icon_button(
            "host-actions",
            IconName::Ellipsis,
            self.text(tr!("host_actions")),
        )
        .ghost()
        .disabled(self.pending || (!saved && saving))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let menu = menu.min_w(px(140.));
            let menu = if show_connect {
                let hosts = hosts.clone();
                menu.item(
                    ui::popup_menu_item(connect.clone(), IconName::PlugZap)
                        .disabled(!can_connect)
                        .on_click(move |_, window, cx| {
                            let _ = hosts.update(cx, |this, cx| {
                                if this
                                    .editor
                                    .as_ref()
                                    .is_some_and(|editor| editor.draft == draft)
                                {
                                    this.connect_from_editor(window, cx);
                                }
                            });
                        }),
                )
            } else {
                menu
            };
            let hosts = hosts.clone();
            menu.item(
                ui::popup_menu_item(remove.clone(), IconName::Trash).on_click(
                    move |_, window, cx| {
                        let _ = hosts.update(cx, |this, cx| {
                            let Some(editor) =
                                this.editor.as_ref().filter(|editor| editor.draft == draft)
                            else {
                                return;
                            };
                            if this.pending {
                                return;
                            }
                            if let Some(record) = editor.original.clone() {
                                this.request_delete(editor.library, record, window, cx);
                            } else {
                                this.autosave.discard_draft(draft);
                                this.editor = None;
                                this.show_details = false;
                                cx.notify();
                            }
                        });
                    },
                ),
            )
        })
    }

    fn save_status(
        &self,
        editor: &Editor,
        saving: bool,
        is_saved: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        if !saving
            && (editor.save_error.is_some()
                || editor
                    .profile
                    .as_ref()
                    .is_some_and(|profile| self.credentials_save_failed(profile)))
        {
            return ui::icon_button(
                "retry-host-save",
                IconName::RotateCw,
                self.text(tr!("retry_save")),
            )
            .ghost()
            .on_click(cx.listener(|this, _, window, cx| {
                this.retry_profile_credentials(window, cx);
                this.flush_editor(cx);
            }))
            .into_any_element();
        }
        ui::save_indicator("host-save-status", saving, is_saved, &self.messages, cx)
            .into_any_element()
    }

    fn profile_fields(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let writable = self.cloud.can_write(editor.library);
        div()
            .flex()
            .flex_col()
            .gap(px(15.))
            .child(
                ui::section(self.text(tr!("address"))).px_5().child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(ui::host_icon(36., false))
                        .child(
                            Input::new(&profile.host)
                                .disabled(!writable)
                                .aria_label(self.text(tr!("host")))
                                .flex_1()
                                .min_w_0()
                                .h(px(ui::FIELD_HEIGHT))
                                .bg(SURFACE.rgb()),
                        ),
                ),
            )
            .child(
                ui::section(self.text(tr!("general")))
                    .px_5()
                    .gap(px(10.))
                    .child(
                        Input::new(&editor.name)
                            .disabled(!writable)
                            .aria_label(self.text(tr!("display_name")))
                            .h(px(ui::FIELD_HEIGHT))
                            .bg(SURFACE.rgb()),
                    )
                    .when(writable, |body| {
                        body.child(self.parent_group_picker(
                            editor.library,
                            profile.group_id,
                            &profile.group_picker,
                            window,
                            cx,
                        ))
                    })
                    .children(self.host_group_defaults_control(editor, profile, writable, cx))
                    .child(self.host_tags_field(editor, &profile.tags, writable, window, cx))
                    .when(writable, |body| {
                        body.child(self.backspace_field(editor, writable, cx))
                    }),
            )
            .child(
                ui::section_surface()
                    .gap(px(10.))
                    .px_5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("ssh_on")))
                            .child(
                                Input::new(&profile.port)
                                    .disabled(!writable)
                                    .aria_label(self.text(tr!("port")))
                                    .w(px(80.))
                                    .h(px(29.))
                                    .bg(SURFACE.rgb()),
                            )
                            .child(self.text(tr!("port_suffix"))),
                    )
                    .child(div().border_t_1().border_color(BORDER.rgb()))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("credentials"))),
                    )
                    .child(self.profile_credentials(editor, profile, writable, window, cx))
                    .when(editor.original.is_some(), |body| {
                        body.child(self.ssh_compatibility_button(editor, cx))
                    })
                    .child(self.terminal_options(editor, writable, window, cx)),
            )
    }

    fn ssh_compatibility_button(&self, editor: &Editor, cx: &Context<Self>) -> Button {
        let setting = (|| {
            let store = self.library_store.database.clone()?;
            let scope = self.credential_scope(editor.library)?;
            let (id, target) =
                self.effective_profile_target(editor.library, editor.original.as_ref()?)?;
            let (_, _, draft) = self.editor_profile_target(cx)?;
            if !target.matches_endpoint(&draft.host, draft.port) {
                return None;
            }
            let preference =
                LegacyRsaHostKey::new(&scope, id, &target, editor.library.connection());
            Some((store, target, preference))
        })();
        Button::new("host-ssh-compatibility")
            .label(self.text(tr!("ssh_compatibility")))
            .h(px(ui::FIELD_HEIGHT))
            .disabled(setting.is_none() || self.moving_storage)
            .on_click(cx.listener(move |hosts, _, window, cx| {
                if let Some((store, target, preference)) = &setting {
                    ui::ssh_compatibility::open(
                        store.clone(),
                        hosts.runtime.clone(),
                        hosts.messages.clone(),
                        preference.clone(),
                        target,
                        window,
                        cx,
                    );
                }
            }))
    }

    pub(super) fn connect_from_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self
            .editor
            .as_ref()
            .filter(|editor| self.editor_connection_allowed(editor, cx))
        else {
            return;
        };
        let library = editor.library;
        match editor.document(cx) {
            Ok(document) => {
                if self
                    .editor
                    .as_mut()
                    .and_then(|editor| editor.profile.as_mut())
                    .is_some_and(|profile| profile.credentials.username_picker.connect_after_link())
                {
                    return;
                }
                self.error = None;
                self.flush_editor(cx);
                self.open_profile_session(library, &document, window, cx);
            }
            Err(error) => self.show_validation_error(error, cx),
        }
    }

    fn editor_connection_allowed(&self, editor: &Editor, cx: &App) -> bool {
        self.can_edit_draft()
            && editor.profile.as_ref().is_some_and(|profile| {
                !profile.agent_forwarding.saving
                    && (!profile.credentials.username_invalid()
                        || self.uses_shared_team_credentials(editor, cx))
            })
    }
}
