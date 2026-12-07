use alumnus_sync_protocol::BackspaceMode;
use gpui::{Context, Entity, FocusHandle, SharedString, Window, prelude::*};
use gpui_component::menu::PopupMenu;
use gpui_kit_assets::IconName;

use super::{Editor, Hosts, Uuid};
use crate::{tr, ui::value_menu};

pub(super) struct BackspacePicker {
    pub(super) value: Option<BackspaceMode>,
    focus: FocusHandle,
    pub(super) menu: Option<Entity<PopupMenu>>,
}

impl BackspacePicker {
    pub(super) fn new(value: Option<BackspaceMode>, cx: &mut Context<Hosts>) -> Self {
        Self {
            value,
            focus: cx.focus_handle(),
            menu: None,
        }
    }
}

impl Hosts {
    pub(super) fn backspace_label(&self, mode: BackspaceMode) -> SharedString {
        match mode {
            BackspaceMode::Default => self.text(tr!("backspace_default")),
            BackspaceMode::ControlH => self.text(tr!("backspace_control_h")),
        }
        .into()
    }

    pub(super) fn backspace_field(
        &self,
        editor: &Editor,
        writable: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let picker = &editor.backspace;
        let enabled = writable && self.can_edit_draft();
        let draft = editor.draft;
        let label: SharedString = self.text(tr!("host_backspace")).into();
        let mode = picker
            .value
            .or_else(|| {
                self.group_defaults(editor.library, editor.inheritance_parent())
                    .backspace
            })
            .unwrap_or_default();
        let shortcut = self.backspace_label(mode);
        let accessible_name = self.text(tr!(
            "host_backspace_value",
            label = label.as_str(),
            value = shortcut.as_str()
        ));
        value_menu::Field {
            id: "host-backspace",
            popup_id: "backspace-menu-open",
            glyph: IconName::Delete,
            label,
            value: shortcut,
            accessible_name,
            focus: &picker.focus,
            menu: picker.menu.clone(),
            chevron: true,
            enabled,
            loading: false,
        }
        .render(cx.listener(move |hosts, _, window, cx| {
            hosts.open_backspace_menu(draft, window, cx);
        }))
    }

    fn open_backspace_menu(&mut self, draft: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_ref().filter(|editor| editor.draft == draft) else {
            return;
        };
        if !self.can_edit_draft() || !self.cloud.can_write(editor.library) {
            return;
        }
        let picker = &editor.backspace;
        if picker.menu.is_some() {
            return;
        }

        let label: SharedString = self.text(tr!("host_backspace")).into();
        let hosts = cx.weak_entity();
        let show_inherit = editor.shows_inherit_option();
        let selected = if show_inherit {
            picker.value
        } else {
            Some(picker.value.unwrap_or_default())
        };
        let menu = value_menu::open(
            window,
            cx,
            label.clone(),
            picker.focus.clone(),
            |mut menu| {
                let choices = [BackspaceMode::ControlH, BackspaceMode::Default]
                    .into_iter()
                    .map(Some)
                    .chain(show_inherit.then_some(None));
                for mode in choices {
                    let shortcut = mode.map_or_else(
                        || self.text(tr!("inherit_setting")).into(),
                        |mode| self.backspace_label(mode),
                    );
                    let label = label.clone();
                    let hosts = hosts.clone();
                    menu = menu.item(
                        value_menu::option(label, shortcut)
                            .checked(mode == selected)
                            .on_click(move |_, _, cx| {
                                _ = hosts.update(cx, |hosts, cx| {
                                    if let Some(picker) = hosts.backspace_picker_mut(draft)
                                        && picker.value != mode
                                    {
                                        picker.value = mode;
                                        hosts.schedule_editor_save(cx);
                                    }
                                });
                            }),
                    );
                }
                menu
            },
            move |hosts| {
                hosts
                    .backspace_picker_mut(draft)
                    .map(|picker| &mut picker.menu)
            },
        );
        if let Some(picker) = self.backspace_picker_mut(draft) {
            picker.menu = Some(menu);
            cx.notify();
        }
    }

    fn backspace_picker_mut(&mut self, draft: Uuid) -> Option<&mut BackspacePicker> {
        let editor = self
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)?;
        Some(&mut editor.backspace)
    }
}
