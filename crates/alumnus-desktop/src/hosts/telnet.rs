use super::*;
use crate::{
    terminal::encoding,
    ui::{self, BORDER, ERROR, MUTED, SURFACE},
};
use alumnus_client_core::private_vault::TelnetLogin;
use alumnus_sync_protocol::{CredentialProtocol, TelnetSettings, TerminalEncoding, TerminalTheme};
use gpui::{Anchor, Div, FontWeight, px};
use gpui_component::{Disableable as _, button::ButtonVariants as _, menu::DropdownMenu as _};
use gpui_kit_assets::IconName;
use zeroize::Zeroizing;

pub(super) struct Fields {
    pub enabled: bool,
    pub port: Entity<InputState>,
    pub username: Entity<InputState>,
    pub password: Entity<InputState>,
    pub encoding: Option<TerminalEncoding>,
    pub theme: Option<TerminalTheme>,
    pub theme_focus: FocusHandle,
    pub association: Option<String>,
    pub ready: bool,
    pub error: bool,
    pub original: TelnetLogin,
    pub generation: u64,
    pub identity: Option<Uuid>,
}

impl Fields {
    pub(super) fn new(
        value: Option<TelnetSettings>,
        messages: &NativeI18n,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let settings = value.unwrap_or_default();
        Self {
            enabled: value.is_some(),
            port: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("23")
                    .default_value(value.map(|v| v.port.to_string()).unwrap_or_default())
            }),
            username: cx.new(|cx| {
                InputState::new(window, cx).placeholder(messages.format(&tr!("username")))
            }),
            password: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(messages.format(&tr!("password")))
            }),
            encoding: settings.encoding,
            theme: settings.theme,
            theme_focus: cx.focus_handle(),
            association: None,
            ready: false,
            error: false,
            original: Default::default(),
            generation: 0,
            identity: None,
        }
    }

    pub(super) fn settings(&self, cx: &App) -> Result<Option<TelnetSettings>, InvalidField> {
        if !self.enabled {
            return Ok(None);
        }
        let port = self.port.read(cx).value();
        let port = match port.trim() {
            "" => 23,
            s => s
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or(InvalidField::Port)?,
        };
        Ok(Some(TelnetSettings {
            port,
            encoding: self.encoding,
            theme: self.theme,
        }))
    }

    pub(super) fn fill(&mut self, value: TelnetLogin, window: &mut Window, cx: &mut App) {
        self.username.update(cx, |field, cx| {
            field.set_value(value.username.as_deref().unwrap_or(""), window, cx)
        });
        self.password.update(cx, |field, cx| {
            field.set_value(
                value.password.as_deref().map_or("", String::as_str),
                window,
                cx,
            )
        });
        self.identity = value.identity;
        self.original = value;
    }

    pub(super) fn snapshot(&self, cx: &App) -> TelnetLogin {
        let username = self.username.read(cx).value();
        let password = self.password.read(cx).value();
        TelnetLogin {
            username: (!username.is_empty()).then(|| username.to_string()),
            password: (!password.is_empty()).then(|| Zeroizing::new(password.to_string())),
            identity: self.identity,
        }
    }

    pub(super) fn dirty(&self, cx: &App) -> bool {
        self.enabled && self.ready && self.snapshot(cx) != self.original
    }
}

impl Hosts {
    fn toggle_protocol(
        &mut self,
        draft: Uuid,
        ssh: bool,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_draft() {
            return;
        }
        let Some(editor) = &mut self.editor else {
            return;
        };
        if draft != editor.draft || !self.cloud.can_write(editor.library) {
            return;
        }
        let Some(profile) = &mut editor.profile else {
            return;
        };
        if ssh {
            profile.ssh_enabled = enabled;
        } else {
            profile.telnet.enabled = enabled;
        }
        self.refresh_profile_credentials(window, cx);
        self.schedule_editor_save(cx);
    }

    pub(super) fn add_protocol(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let draft = editor.draft;
        let choices = [
            (true, !profile.ssh_enabled, self.text(tr!("ssh"))),
            (false, !profile.telnet.enabled, self.text(tr!("telnet"))),
        ];
        Button::new("add-protocol")
            .secondary()
            .w_full()
            .h(px(ui::FIELD_HEIGHT))
            .icon(ui::icon(IconName::CirclePlus, 16.))
            .label(self.text(tr!("add_protocol")))
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                for (ssh, available, label) in &choices {
                    if !available {
                        continue;
                    }
                    let owner = owner.clone();
                    let ssh = *ssh;
                    menu = menu.item(
                        ui::popup_menu_item(label.clone(), IconName::SquareTerminal).on_click(
                            move |_, window, cx| {
                                let _ = owner.update(cx, |hosts, cx| {
                                    hosts.toggle_protocol(draft, ssh, true, window, cx)
                                });
                            },
                        ),
                    );
                }
                menu
            })
    }

    pub(super) fn protocol_heading(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        ssh: bool,
        cx: &Context<Self>,
    ) -> Div {
        let draft = editor.draft;
        let owner = cx.weak_entity();
        let writable = self.cloud.can_write(editor.library);
        let label = self.text(tr!("remove_protocol"));
        let input = if ssh {
            &profile.port
        } else {
            &profile.telnet.port
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .font_weight(FontWeight::SEMIBOLD)
            .child(self.text(if ssh { tr!("ssh_on") } else { tr!("telnet_on") }))
            .child(
                Input::new(input)
                    .disabled(!writable)
                    .aria_label(self.text(tr!("port")))
                    .w(px(80.))
                    .h(px(29.))
                    .bg(SURFACE.rgb()),
            )
            .child(self.text(tr!("port_suffix")))
            .when(writable, |row| {
                row.child(div().flex_1()).child(
                    ui::icon_button(
                        if ssh {
                            "ssh-protocol-menu"
                        } else {
                            "telnet-protocol-menu"
                        },
                        IconName::Ellipsis,
                        label.clone(),
                    )
                    .ghost()
                    .dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        move |menu, _, _| {
                            let owner = owner.clone();
                            menu.item(
                                ui::popup_menu_item(label.clone(), IconName::Trash).on_click(
                                    move |_, window, cx| {
                                        let _ = owner.update(cx, |hosts, cx| {
                                            hosts.toggle_protocol(draft, ssh, false, window, cx)
                                        });
                                    },
                                ),
                            )
                        },
                    ),
                )
            })
    }

    fn telnet_identity_picker(
        &self,
        editor: &Editor,
        fields: &Fields,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let draft = editor.draft;
        let owner = cx.weak_entity();
        let mut options = self
            .keychain
            .read(cx)
            .telnet_identities(editor.library.connection())
            .map(|(id, identity)| {
                (
                    Some(id),
                    format!("{} · {}", identity.label, identity.username),
                )
            })
            .collect::<Vec<_>>();
        options.sort_by_cached_key(|(_, label)| label.to_lowercase());
        options.insert(0, (None, self.text(tr!("telnet_direct"))));
        let selected = fields.identity;
        let label = options
            .iter()
            .find(|(id, _)| *id == selected)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| self.text(tr!("telnet_identity_missing")));
        Button::new("telnet-identity")
            .outline()
            .w_full()
            .h(px(ui::FIELD_HEIGHT))
            .disabled(!fields.ready || !self.can_edit_draft())
            .accessibility_label(self.text(tr!("identity_field")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(ui::icon(IconName::Contact, 14.))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(ui::icon(IconName::ChevronDown, 14.)),
            )
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for (id, label) in &options {
                    let owner = owner.clone();
                    let id = *id;
                    menu = menu.item(
                        ui::popup_menu_item(label.clone(), IconName::Contact)
                            .checked(id == selected)
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |hosts, cx| {
                                    if let Some(editor) =
                                        hosts.editor.as_mut().filter(|editor| editor.draft == draft)
                                        && let Some(profile) = &mut editor.profile
                                        && profile.telnet.ready
                                    {
                                        profile.telnet.identity = id;
                                        hosts.schedule_editor_save(cx);
                                        cx.notify();
                                    }
                                });
                            }),
                    );
                }
                menu
            })
    }

    pub(super) fn telnet_fields(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        cx: &Context<Self>,
    ) -> Div {
        let draft = editor.draft;
        let fields = &profile.telnet;
        let writable = self.cloud.can_write(editor.library);
        let defaults = self.group_defaults(editor.library, editor.inheritance_parent());
        let encoding = fields.encoding.or(defaults.encoding).unwrap_or_default();
        let theme = fields
            .theme
            .or(defaults.theme)
            .unwrap_or_else(|| crate::appearance::terminal_preferences(cx).theme);
        let owner = cx.weak_entity();
        let inherit = self.text(tr!("inherit_setting"));
        let selected = fields.encoding;
        ui::section_surface()
            .gap(px(10.))
            .px_5()
            .child(self.protocol_heading(editor, profile, false, cx))
            .child(div().border_t_1().border_color(BORDER.rgb()))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.text(tr!("credentials"))),
            )
            .children(self.team_credential_storage(
                editor,
                profile,
                writable && self.can_edit_draft(),
                CredentialProtocol::Telnet,
                cx,
            ))
            .when(
                !self.uses_shared_credentials(editor, CredentialProtocol::Telnet, cx),
                |section| {
                    let locked = editor.library.connection().is_some()
                        && self
                            .keychain
                            .read(cx)
                            .login_vault(editor.library.connection())
                            .is_none();
                    section
                        .child(
                            div()
                                .text_size(px(ui::TEXT_SM))
                                .text_color(MUTED.rgb())
                                .child(self.text(if locked {
                                    tr!("telnet_locked")
                                } else if editor.library == Library::Local {
                                    tr!("telnet_local")
                                } else {
                                    tr!("telnet_personal")
                                })),
                        )
                        .child(self.telnet_identity_picker(editor, fields, cx))
                        .when(fields.identity.is_none(), |section| {
                            section
                                .child(
                                    Input::new(&fields.username)
                                        .aria_label(self.text(tr!("username")))
                                        .prefix(
                                            ui::icon(IconName::User, 14.).text_color(MUTED.rgb()),
                                        )
                                        .disabled(!fields.ready)
                                        .h(px(ui::FIELD_HEIGHT))
                                        .bg(SURFACE.rgb()),
                                )
                                .child(
                                    Input::new(&fields.password)
                                        .aria_label(self.text(tr!("password")))
                                        .prefix(
                                            ui::icon(IconName::LockKeyhole, 14.)
                                                .text_color(MUTED.rgb()),
                                        )
                                        .mask_toggle()
                                        .disabled(!fields.ready)
                                        .h(px(ui::FIELD_HEIGHT))
                                        .bg(SURFACE.rgb()),
                                )
                        })
                        .when(fields.error, |section| {
                            section.child(div().text_color(ERROR.rgb()).child(self.text(
                                if fields.ready {
                                    tr!("host_credentials_save_failed")
                                } else {
                                    tr!("host_credentials_load_failed")
                                },
                            )))
                        })
                },
            )
            .child(
                div()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("telnet_insecure"))),
            )
            .child(
                Button::new("telnet-encoding")
                    .ghost()
                    .w_full()
                    .disabled(!writable)
                    .accessibility_label(self.text(tr!("terminal_encoding")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .gap_2()
                            .child(ui::icon(IconName::Code, 14.))
                            .child(encoding::label(encoding))
                            .child(div().flex_1())
                            .child(ui::icon(IconName::ChevronDown, 14.)),
                    )
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                        for encoding in std::iter::once(None).chain(encoding::ENCODINGS.map(Some)) {
                            let label = encoding
                                .map_or_else(|| inherit.clone(), |e| encoding::label(e).to_owned());
                            let owner = owner.clone();
                            menu = menu.item(
                                ui::popup_menu_item(label, IconName::Code)
                                    .checked(selected == encoding)
                                    .on_click(move |_, _, cx| {
                                        let _ = owner.update(cx, |hosts, cx| {
                                            if let Some(editor) = &mut hosts.editor
                                                && editor.draft == draft
                                                && hosts.cloud.can_write(editor.library)
                                                && let Some(profile) = &mut editor.profile
                                            {
                                                profile.telnet.encoding = encoding;
                                                hosts.schedule_editor_save(cx);
                                            }
                                        });
                                    }),
                            );
                        }
                        menu
                    }),
            )
            .child(self.terminal_theme_field(editor, theme, !writable, true, cx))
    }
}
