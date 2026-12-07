use alumnus_sync_protocol::{GroupSettings, inherited_group_settings};
use gpui::{Div, Window, div, prelude::*, px};
use gpui_component::{Disableable as _, input::Input, switch::Switch};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::{
    Editor, Hosts, InputState, InvalidField, Library, ProfileFields, Uuid,
    group_picker::{Pick, Picker},
    host_chain::ChainEditor,
};
use crate::{
    tr,
    ui::{self, FIELD_HEIGHT, MUTED, SURFACE},
};

pub(super) struct GroupFields {
    pub parent: Option<Uuid>,
    pub port: gpui::Entity<InputState>,
    pub settings: GroupSettings,
    pub chain: ChainEditor,
    parent_picker: Picker,
    identity_picker: Picker,
}

impl GroupFields {
    pub(super) fn new(
        parent: Option<Uuid>,
        mut settings: GroupSettings,
        draft: Uuid,
        messages: &std::rc::Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let port = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(messages.format(&tr!("inherit_setting")))
                .default_value(
                    settings
                        .port
                        .map(|port| port.to_string())
                        .unwrap_or_default(),
                )
        });
        Self {
            parent,
            port,
            chain: ChainEditor::new(settings.jump_hosts.take(), messages.clone(), window, cx),
            settings,
            parent_picker: Picker::new(Pick::Group, draft, messages, window, cx),
            identity_picker: Picker::new(Pick::Identity, draft, messages, window, cx),
        }
    }

    pub(super) fn value(&self, cx: &gpui::App) -> Result<GroupSettings, InvalidField> {
        let mut settings = self.settings.clone();
        settings.jump_hosts.clone_from(&self.chain.saved);
        let port = self.port.read(cx).value();
        let port = port.trim();
        settings.port = if port.is_empty() {
            None
        } else {
            Some(port.parse().map_err(|_| InvalidField::Port)?)
        };
        Ok(settings)
    }
}

impl Editor {
    pub(super) fn inheritance_parent(&self) -> Option<Uuid> {
        if let Some(group) = &self.group {
            group.parent
        } else {
            self.profile
                .as_ref()
                .filter(|profile| !profile.use_host_defaults)
                .and_then(|profile| profile.group_id)
        }
    }

    pub(super) fn shows_inherit_option(&self) -> bool {
        self.group.is_some() || self.inheritance_parent().is_some()
    }

    pub(super) fn chain(&self) -> Option<&ChainEditor> {
        self.profile
            .as_ref()
            .map(|profile| &profile.chain)
            .or_else(|| self.group.as_ref().map(|group| &group.chain))
    }
}

impl Hosts {
    pub(super) fn group_defaults(&self, library: Library, parent: Option<Uuid>) -> GroupSettings {
        inherited_group_settings(self.library_documents(library), parent)
    }

    pub(super) fn group_identity_options(
        &self,
        library: Library,
        cx: &gpui::App,
    ) -> Vec<(Uuid, String)> {
        let scope = match library {
            Library::Local => None,
            Library::Cloud(id) => Some(id),
            Library::Team(..) => return Vec::new(),
        };
        self.keychain.read(cx).identity_options(scope)
    }

    pub(super) fn refresh_group_identity_picker(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor, group)) = self
            .editor
            .as_ref()
            .and_then(|editor| editor.group.as_ref().map(|group| (editor, group)))
        else {
            return;
        };
        let inherited = self.group_defaults(editor.library, group.parent).identity;
        let options = self.group_identity_options(editor.library, cx);
        let label = |id| {
            options
                .iter()
                .find(|(candidate, _)| Some(*candidate) == id)
                .map(|(_, name)| name.clone())
        };
        let placeholder = label(inherited).unwrap_or_else(|| self.text(tr!("identity_field")));
        group.identity_picker.set_display(
            label(group.settings.identity).unwrap_or_default(),
            window,
            cx,
        );
        group
            .identity_picker
            .set_placeholder(placeholder, window, cx);
    }

    pub(super) fn host_group_defaults_control(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        writable: bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        profile.group_id?;
        let draft = editor.draft;
        let label = self.text(tr!("use_group_connection_defaults"));
        Some(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().text_color(MUTED.rgb()).child(label.clone()))
                .child(
                    Switch::new("profile-inherit-defaults")
                        .accessibility_label(label)
                        .checked(!profile.use_host_defaults)
                        .disabled(
                            !writable
                                || self.pending
                                || self.moving_storage
                                || self.delete.is_some(),
                        )
                        .on_change(cx.listener(move |this, inherit: &bool, window, cx| {
                            this.set_host_group_defaults(draft, *inherit, window, cx);
                        })),
                ),
        )
    }

    fn set_host_group_defaults(
        &mut self,
        draft: Uuid,
        inherit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor.as_mut().filter(|editor| editor.draft == draft) else {
            return;
        };
        if self.pending
            || self.moving_storage
            || self.delete.is_some()
            || !self.cloud.can_write(editor.library)
        {
            return;
        }
        if let Some(profile) = editor
            .profile
            .as_mut()
            .filter(|profile| profile.group_id.is_some())
        {
            profile.use_host_defaults = !inherit;
            if !inherit {
                profile.resume_host_username(window, cx);
            }
            self.refresh_profile_credentials(window, cx);
            self.schedule_editor_save(cx);
        }
    }

    pub(super) fn group_fields(
        &self,
        editor: &Editor,
        group: &GroupFields,
        writable: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let disabled = !writable || self.pending || self.moving_storage;
        let enabled = !disabled
            && (group.settings.identity.is_some()
                || !self.group_identity_options(editor.library, cx).is_empty());
        let clear = (enabled && group.settings.identity.is_some()).then(|| {
            if self
                .group_defaults(editor.library, group.parent)
                .identity
                .is_some()
            {
                self.text(tr!("use_inherited_identity"))
            } else {
                self.text(tr!("clear_assigned_identity"))
            }
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .when(editor.original.is_none(), |body| {
                body.child(
                    ui::section_surface().child(self.text(tr!("group_defaults_explanation"))),
                )
            })
            .child(
                ui::section(self.text(tr!("general")))
                    .px_5()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(ui::record_icon(
                                IconName::LayoutGrid,
                                FIELD_HEIGHT,
                                ui::ICON_ACCENT_BG,
                            ))
                            .child(
                                ui::FloatingField::input(&editor.name, self.text(tr!("name")))
                                    .disabled(disabled)
                                    .flex_1()
                                    .min_w_0(),
                            ),
                    )
                    .when(!disabled, |body| {
                        body.child(self.parent_group_picker(
                            editor.library,
                            group.parent,
                            &group.parent_picker,
                            window,
                            cx,
                        ))
                    })
                    .child(self.backspace_field(editor, writable, cx)),
            )
            .child(
                ui::section_surface()
                    .px_5()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.text(tr!("ssh_on")))
                            .child(
                                Input::new(&group.port)
                                    .aria_label(self.text(tr!("port")))
                                    .disabled(disabled)
                                    .w(px(96.))
                                    .h(px(29.))
                                    .bg(SURFACE.rgb()),
                            )
                            .child(self.text(tr!("port_suffix"))),
                    )
                    .child(div().border_t_1().border_color(ui::BORDER.rgb()))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.text(tr!("credentials"))),
                    )
                    .when(!matches!(editor.library, Library::Team(..)), |body| {
                        body.child(self.search_picker(
                            &group.identity_picker,
                            enabled,
                            clear,
                            window,
                            cx,
                        ))
                    })
                    .child(self.terminal_options(editor, writable, window, cx)),
            )
    }
}

pub(super) fn profile_port(port: Option<u16>, defaults: &GroupSettings) -> u16 {
    port.or(defaults.port).unwrap_or(super::DEFAULT_PORT)
}
impl Hosts {
    pub(super) fn effective_profile_target(
        &self,
        library: super::Library,
        document: &alumnus_sync_protocol::Document,
    ) -> Option<(uuid::Uuid, alumnus_client_core::ssh::Target)> {
        alumnus_client_core::credentials::profile_target_in(
            document,
            self.library_documents(library),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_ssh_port_overrides_group_default_including_port_22() {
        let group = GroupSettings {
            port: Some(2222),
            ..Default::default()
        };
        assert_eq!(profile_port(Some(22), &group), 22);
        assert_eq!(profile_port(None, &group), 2222);
        assert_eq!(profile_port(None, &GroupSettings::default()), 22);
    }
}
