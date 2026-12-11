use alumnus_sync_protocol::ProxyKind;
use gpui::{Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::Input,
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit_assets::IconName;

use super::{Hosts, ProxyField, ProxyForm};
use crate::{
    hosts::Editor,
    tr,
    ui::{self, DIVIDER, FIELD_ICON_GAP, MUTED},
};

impl Hosts {
    pub(in crate::hosts) fn proxy_field(
        &self,
        field: &ProxyField,
        inherited: Option<&alumnus_sync_protocol::ProxySettings>,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Button {
        let proxy = field.saved.as_ref().or(inherited);
        let mut label = proxy.map_or_else(|| self.text(tr!("proxy")), |proxy| proxy.address());
        if field.saved.is_none() && inherited.is_some() {
            label = self.text(tr!("inherited_setting_value", value = label.as_str()));
        }
        let accessible_name = proxy.map_or_else(
            || label.clone(),
            |_| self.text(tr!("proxy_field_value", endpoint = label.as_str())),
        );
        ui::field_frame(Button::new("host-proxy").ghost().w_full(), false)
            .disabled(!enabled)
            .accessibility_label(accessible_name)
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(px(FIELD_ICON_GAP))
                    .child(ui::icon(IconName::ArrowLeftRight, 14.).text_color(MUTED.rgb()))
                    .child(
                        div()
                            .truncate()
                            .when(field.saved.is_none(), |text| text.text_color(MUTED.rgb()))
                            .child(label),
                    ),
            )
            .on_click(cx.listener(|hosts, _, window, cx| hosts.open_proxy(window, cx)))
    }

    pub(in crate::hosts) fn proxy_panel(
        &self,
        panel: Div,
        editor: &Editor,
        proxy: &ProxyField,
        cx: &Context<Self>,
    ) -> Div {
        let Some(form) = &proxy.form else {
            return panel;
        };
        let panel = panel.capture_key_down(cx.listener(
            |hosts, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    hosts.proxy_back(window, cx);
                    cx.stop_propagation();
                }
            },
        ));
        if form.show_identities {
            return self.proxy_identities_panel(panel, editor, form, cx);
        }
        let writable = self.cloud.can_write(editor.library);
        let busy =
            self.pending || self.moving_storage || form.loading || form.saving || form.load_failed;
        let editable = writable && !busy;
        let selected_identity = form.identity.and_then(|id| {
            self.keychain
                .read(cx)
                .identity_in_scope(editor.library.personal_connection(), id)
        });
        let invalid_identity = form
            .identity
            .is_some_and(|id| !self.proxy_identity_is_valid(editor.library, id, form.kind, cx));
        let login_invalid = !form.login_is_valid(cx) || invalid_identity;
        let can_save = !busy
            && !login_invalid
            && form
                .settings(cx)
                .is_some_and(|settings| writable || proxy.saved.as_ref() == Some(&settings));
        let title = self.text(if proxy.saved.is_some() {
            tr!("edit_proxy")
        } else {
            tr!("new_proxy")
        });
        let hint = form.error.clone().or_else(|| {
            login_invalid.then(|| {
                self.text(if invalid_identity {
                    tr!("proxy_identity_password_required")
                } else {
                    tr!("proxy_credentials_invalid")
                })
            })
        });
        panel
            .child(
                self.proxy_header(title, None, form.saving, cx).child(
                    ui::library_toolbar_button("save-proxy")
                        .primary()
                        .label(self.text(tr!("save")))
                        .disabled(!can_save)
                        .loading(form.saving)
                        .on_click(cx.listener(|hosts, _, window, cx| hosts.save_proxy(window, cx))),
                ),
            )
            .child(
                ui::vertical_scroll(div().id("proxy-editor-body"), &form.scroll)
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .child(
                        ui::section_surface()
                            .gap_2p5()
                            .child(ui::labeled_field(
                                self.text(tr!("proxy_type")),
                                self.proxy_kind_picker(form, !editable, cx),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_end()
                                    .gap_2()
                                    .child(
                                        ui::FloatingField::input(
                                            &form.host,
                                            self.text(tr!("proxy_hostname")),
                                        )
                                        .flex_1()
                                        .min_w_0()
                                        .disabled(!editable),
                                    )
                                    .child(
                                        ui::FloatingField::input(
                                            &form.port,
                                            self.text(tr!("proxy_port")),
                                        )
                                        .w(px(74.))
                                        .always_raised()
                                        .disabled(!editable),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_1().min_w_0().child(
                                        if form.identity.is_some() {
                                            ui::field_frame(div(), false)
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    ui::icon(IconName::Contact, 14.)
                                                        .text_color(MUTED.rgb()),
                                                )
                                                .child(div().flex_1().truncate().child(
                                                    selected_identity.map_or_else(
                                                        || {
                                                            self.text(tr!(
                                                                "proxy_identity_unavailable"
                                                            ))
                                                        },
                                                        |identity| identity.label.clone(),
                                                    ),
                                                ))
                                                .child(
                                                    ui::icon_button(
                                                        "clear-proxy-identity",
                                                        IconName::X,
                                                        self.text(tr!("clear_proxy_identity")),
                                                    )
                                                    .ghost()
                                                    .disabled(busy)
                                                    .on_click(cx.listener(|hosts, _, _, cx| {
                                                        if let Some(form) = hosts.proxy_form_mut() {
                                                            form.identity = None;
                                                            cx.notify();
                                                        }
                                                    })),
                                                )
                                                .into_any_element()
                                        } else {
                                            ui::FloatingField::input(
                                                &form.username,
                                                self.text(tr!("username")),
                                            )
                                            .disabled(busy)
                                            .into_any_element()
                                        },
                                    ))
                                    .child(
                                        Button::new("proxy-identities")
                                            .ghost()
                                            .px_1()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ui::ACCENT.rgb())
                                            .label(self.text(tr!("proxy_identities")))
                                            .disabled(busy || self.keychain.read(cx).busy())
                                            .on_click(cx.listener(|hosts, _, window, cx| {
                                                if let Some(form) = hosts.proxy_form_mut() {
                                                    form.show_identities = true;
                                                    let search = form.identity_search.clone();
                                                    cx.focus_view(&search, window);
                                                    cx.notify();
                                                }
                                            })),
                                    ),
                            )
                            .when(form.identity.is_none(), |form_section| {
                                form_section.child(
                                    ui::FloatingField::input(
                                        &form.password,
                                        self.text(tr!("password")),
                                    )
                                    .mask_toggle()
                                    .disabled(busy),
                                )
                            })
                            .when(
                                form.missing_login
                                    || form.identity.is_some()
                                    || !form.username.read(cx).value().is_empty()
                                    || !form.password.read(cx).value().is_empty(),
                                |section| {
                                    section.child(
                                        Button::new("remove-proxy-authentication")
                                            .ghost()
                                            .label(self.text(tr!("remove_proxy_authentication")))
                                            .disabled(!editable)
                                            .on_click(cx.listener(|hosts, _, window, cx| {
                                                if let Some(form) = hosts.proxy_form_mut() {
                                                    form.identity = None;
                                                    form.missing_login = false;
                                                    form.username.update(cx, |input, cx| {
                                                        input.set_value("", window, cx)
                                                    });
                                                    form.password.update(cx, |input, cx| {
                                                        input.set_value("", window, cx)
                                                    });
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                },
                            )
                            .children(hint.map(|hint| {
                                div()
                                    .text_size(px(ui::TEXT_SM))
                                    .text_color(ui::ERROR.rgb())
                                    .child(hint)
                            })),
                    )
                    .when(proxy.saved.is_some() && writable, |body| {
                        body.child(
                            div().pt_3().px_3().child(
                                Button::new("remove-proxy")
                                    .ghost()
                                    .text_color(ui::ERROR.rgb())
                                    .label(self.text(tr!("remove_proxy")))
                                    .disabled(form.saving)
                                    .on_click(cx.listener(|hosts, _, window, cx| {
                                        ui::confirmation_dialog::confirm_action(
                                            window,
                                            cx,
                                            hosts.messages.clone(),
                                            ui::confirmation_dialog::Confirmation {
                                                title: hosts.text(tr!("remove_proxy")),
                                                description: hosts
                                                    .text(tr!("proxy_confirm_remove")),
                                                action_id: "confirm-remove-proxy",
                                                action_label: hosts.text(tr!("remove_proxy")),
                                                enabled: true,
                                                destructive: true,
                                            },
                                            Hosts::remove_proxy,
                                        );
                                    })),
                            ),
                        )
                    }),
            )
    }

    fn proxy_header(
        &self,
        title: String,
        subtitle: Option<String>,
        saving: bool,
        cx: &Context<Self>,
    ) -> Div {
        ui::inspector_header()
            .pl_3()
            .gap_2()
            .child(
                ui::icon_button(
                    "proxy-back",
                    IconName::ArrowLeft,
                    self.text(tr!("back_from_proxy")),
                )
                .ghost()
                .disabled(saving)
                .on_click(cx.listener(|hosts, _, window, cx| hosts.proxy_back(window, cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .children(subtitle.map(ui::field_label)),
            )
    }

    fn proxy_kind_picker(
        &self,
        form: &ProxyForm,
        disabled: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let weak = cx.weak_entity();
        let token = form.token;
        let current = form.kind;
        Button::new("proxy-kind")
            .ghost()
            .disabled(disabled)
            .h(px(26.))
            .w(px(96.))
            .px_1()
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(proxy_kind_label(current))
                    .child(ui::icon(IconName::ChevronDown, 13.).text_color(MUTED.rgb())),
            )
            .accessibility_label(self.text(tr!(
                "field_value",
                label = self.text(tr!("proxy_type")),
                value = proxy_kind_label(current),
            )))
            .dropdown_menu(move |menu, _, _| {
                [ProxyKind::Http, ProxyKind::Socks5].into_iter().fold(
                    menu.min_w(px(136.)),
                    |menu, kind| {
                        let weak = weak.clone();
                        menu.item(
                            PopupMenuItem::new(proxy_kind_label(kind))
                                .checked(kind == current)
                                .on_click(move |_, window, cx| {
                                    let _ = weak.update(cx, |hosts, cx| {
                                        if let Some(form) = hosts
                                            .proxy_form_mut()
                                            .filter(|form| form.token == token)
                                        {
                                            let old_default = form.kind.default_port().to_string();
                                            let new_default = kind.default_port().to_string();
                                            form.kind = kind;
                                            form.port.update(cx, |input, cx| {
                                                if input.value().is_empty()
                                                    || input.value().as_str() == old_default
                                                {
                                                    input.set_value(
                                                        new_default.as_str(),
                                                        window,
                                                        cx,
                                                    );
                                                }
                                                input.set_placeholder(new_default, window, cx);
                                            });
                                            cx.notify();
                                        }
                                    });
                                }),
                        )
                    },
                )
            })
    }

    fn proxy_identities_panel(
        &self,
        panel: Div,
        editor: &Editor,
        form: &ProxyForm,
        cx: &Context<Self>,
    ) -> Div {
        let cloud = editor.library.personal_connection();
        let keychain = self.keychain.read(cx);
        let query = form.identity_search.read(cx).value().trim().to_lowercase();
        let mut identities = keychain.connection_identities(cloud);
        identities.retain(|identity| identity.matches(&query));
        if !form.identities_ascending {
            identities.reverse();
        }
        panel
            .child(self.proxy_header(
                self.text(tr!("proxy_select_identity")),
                Some(editor.library.label(self)),
                false,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .bg(ui::SURFACE.rgb())
                    .border_b_1()
                    .border_color(DIVIDER.rgb())
                    .child(
                        ui::library_toolbar_button("proxy-new-identity")
                            .icon(ui::icon(IconName::Contact, 15.))
                            .label(self.text(tr!("new_identity")))
                            .ghost()
                            .disabled(keychain.busy())
                            .on_click(cx.listener(|hosts, _, window, cx| {
                                hosts.open_proxy_identity_editor(None, window, cx)
                            })),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&form.identity_search)
                                .aria_label(self.text(tr!("search_identities")))
                                .prefix(ui::icon(IconName::Search, 14.))
                                .h(px(ui::BUTTON_HEIGHT)),
                        ),
                    )
                    .child(
                        ui::icon_button(
                            "proxy-sort-identities",
                            IconName::ArrowDownAZ,
                            self.text(tr!("proxy_sort_identities")),
                        )
                        .ghost()
                        .on_click(cx.listener(|hosts, _, _, cx| {
                            if let Some(form) = hosts.proxy_form_mut() {
                                form.identities_ascending = !form.identities_ascending;
                                cx.notify();
                            }
                        })),
                    ),
            )
            .child(
                ui::vertical_scroll(div().id("proxy-identity-records"), &form.identity_scroll)
                    .flex_1()
                    .min_h_0()
                    .p_3()
                    .gap_1()
                    .when(identities.is_empty(), |table| {
                        table.child(ui::field_label(self.text(tr!("no_matching_identities"))))
                    })
                    .children(identities.into_iter().map(|identity| {
                        let id = identity.id;
                        let valid = self.proxy_identity_is_valid(editor.library, id, form.kind, cx);
                        let summary = if valid {
                            identity.username
                        } else {
                            self.text(tr!("proxy_identity_password_required"))
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!("proxy-identity-{id}")))
                                    .ghost()
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(54.))
                                    .disabled(!valid || keychain.busy())
                                    .accessibility_label(identity.label.clone())
                                    .child(ui::record_card_content(
                                        IconName::Contact,
                                        identity.label,
                                        Some(summary),
                                    ))
                                    .on_click(cx.listener(move |hosts, _, window, cx| {
                                        if let Some(form) = hosts.proxy_form_mut() {
                                            form.identity = Some(id);
                                            form.show_identities = false;
                                            hosts.focus.focus(window, cx);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                ui::icon_button(
                                    SharedString::from(format!("proxy-edit-identity-{id}")),
                                    IconName::Pencil,
                                    self.text(tr!("edit_identity")),
                                )
                                .ghost()
                                .disabled(keychain.busy())
                                .on_click(cx.listener(
                                    move |hosts, _, window, cx| {
                                        hosts.open_proxy_identity_editor(Some(id), window, cx)
                                    },
                                )),
                            )
                    })),
            )
    }
}

fn proxy_kind_label(kind: ProxyKind) -> &'static str {
    match kind {
        ProxyKind::Http => "HTTP",
        ProxyKind::Socks5 => "SOCKS5",
    }
}
