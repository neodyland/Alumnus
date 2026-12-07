use alumnus_sync_protocol::Document;
use gpui::{Anchor, Window, prelude::*, px};
use gpui_component::{
    Disableable as _, Selectable as _, Side, button::ButtonVariants as _, menu::DropdownMenu as _,
};
use gpui_kit_assets::IconName;

use super::{Hosts, Library, Scope};
use crate::{tr, ui};

impl Hosts {
    pub(super) fn filtered_documents(&self) -> impl Iterator<Item = (Library, &Document)> {
        self.documents().filter(|(library, _)| {
            self.vault_filter
                .is_none_or(|selected| selected == *library)
        })
    }

    pub(super) fn vault_filter_menu(&self, enabled: bool, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.vault_filter;
        let options: Vec<_> =
            std::iter::once((None, self.text(tr!("all_vaults")), IconName::Layers))
                .chain(self.cloud.libraries().map(|library| {
                    let label = match library {
                        Library::Local => self.text(tr!("local_vault_filter")),
                        _ => library.label(self),
                    };
                    (Some(library), label, library.icon())
                }))
                .collect();
        let hosts = cx.weak_entity();
        ui::icon_button(
            "filter-host-vaults",
            IconName::Layers,
            self.text(tr!("filter_hosts_by_vault")),
        )
        .ghost()
        .selected(selected.is_some())
        .toggled(selected.is_some())
        .when(selected.is_some(), |button| {
            button.text_color(ui::ACCENT.rgb())
        })
        .disabled(!enabled)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(
                menu.min_w(px(200.))
                    .max_h(px(320.))
                    .scrollable(true)
                    .check_side(Side::Right),
                |menu, (library, label, icon)| {
                    let library = *library;
                    let hosts = hosts.clone();
                    menu.item(
                        ui::popup_menu_item(label.clone(), *icon)
                            .checked(selected == library)
                            .on_click(move |_, window, cx| {
                                let _ = hosts.update(cx, |this, cx| {
                                    this.set_vault_filter(library, window, cx);
                                });
                            }),
                    )
                },
            )
        })
    }

    fn set_vault_filter(
        &mut self,
        selected: Option<Library>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.vault_filter == selected
            || selected.is_some_and(|library| !self.cloud.libraries().any(|item| item == library))
        {
            return;
        }
        if selected.is_some_and(|selected| {
            self.editor
                .as_ref()
                .is_some_and(|editor| editor.library != selected)
        }) {
            self.open_new_inspector(window, cx, move |hosts, window, cx| {
                hosts.close_editor(cx);
                hosts.apply_vault_filter(selected, window, cx);
            });
        } else {
            self.apply_vault_filter(selected, window, cx);
        }
    }

    fn apply_vault_filter(
        &mut self,
        selected: Option<Library>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vault_filter = selected;
        if let Some(selected) = selected
            && matches!(self.scope, Scope::Group(library, _) if library != selected)
        {
            self.scope = Scope::All;
        }
        self.shell.library_scroll.set_offset(gpui::Point::default());
        self.focus.focus(window, cx);
        cx.notify();
    }
}
