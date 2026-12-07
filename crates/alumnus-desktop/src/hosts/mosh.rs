use gpui::{Context, Entity, FocusHandle, SharedString, Window, prelude::*};
use gpui_component::menu::PopupMenu;
use gpui_kit_assets::IconName;

use super::{Hosts, Uuid};
use crate::{tr, ui::value_menu};

pub(super) struct MoshField {
    pub(super) enabled: bool,
    pub(super) menu: Option<Entity<PopupMenu>>,
    focus: FocusHandle,
}

impl MoshField {
    pub(super) fn new(enabled: bool, cx: &mut Context<Hosts>) -> Self {
        Self {
            enabled,
            menu: None,
            focus: cx.focus_handle(),
        }
    }
}

impl Hosts {
    pub(super) fn mosh_label(&self, enabled: bool) -> SharedString {
        self.text(if enabled {
            tr!("option_enabled")
        } else {
            tr!("option_disabled")
        })
        .into()
    }

    pub(super) fn mosh_field(
        &self,
        draft: Uuid,
        field: &MoshField,
        editable: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let label: SharedString = self.text(tr!("host_mosh")).into();
        let value = self.mosh_label(field.enabled);
        let accessible_name = self.text(tr!(
            "field_value",
            label = label.as_str(),
            value = value.as_str()
        ));
        value_menu::Field {
            id: "host-mosh",
            popup_id: "mosh-menu-open",
            glyph: IconName::Zap,
            label,
            value,
            accessible_name,
            focus: &field.focus,
            menu: field.menu.clone(),
            chevron: false,
            enabled: editable,
            loading: false,
        }
        .render(cx.listener(move |hosts, _, window, cx| hosts.open_mosh_menu(draft, window, cx)))
    }

    fn open_mosh_menu(&mut self, draft: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit_mosh(draft) {
            return;
        }
        let Some(field) = self
            .mosh_editor_mut(draft)
            .filter(|field| field.menu.is_none())
        else {
            return;
        };
        let selected = field.enabled;
        let focus = field.focus.clone();
        let label: SharedString = self.text(tr!("host_mosh")).into();
        let hosts = cx.weak_entity();
        let menu = value_menu::open(
            window,
            cx,
            label.clone(),
            focus,
            |menu| {
                [true, false].into_iter().fold(menu, |menu, enabled| {
                    let hosts = hosts.clone();
                    menu.item(
                        value_menu::option(label.clone(), self.mosh_label(enabled))
                            .checked(enabled == selected)
                            .on_click(move |_, _, cx| {
                                let _ = hosts.update(cx, |hosts, cx| {
                                    if hosts.can_edit_mosh(draft)
                                        && let Some(field) = hosts.mosh_editor_mut(draft)
                                        && field.enabled != enabled
                                    {
                                        field.enabled = enabled;
                                        hosts.schedule_editor_save(cx);
                                    }
                                });
                            }),
                    )
                })
            },
            move |hosts| hosts.mosh_editor_mut(draft).map(|field| &mut field.menu),
        );
        if let Some(field) = self.mosh_editor_mut(draft) {
            field.menu = Some(menu);
            cx.notify();
        }
    }

    fn can_edit_mosh(&self, draft: Uuid) -> bool {
        self.show_details
            && self.can_edit_draft()
            && self
                .editor
                .as_ref()
                .is_some_and(|editor| editor.draft == draft && self.cloud.can_write(editor.library))
    }

    fn mosh_editor_mut(&mut self, draft: Uuid) -> Option<&mut MoshField> {
        let editor = self
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)?;
        Some(&mut editor.profile.as_mut()?.mosh)
    }
}
