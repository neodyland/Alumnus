use std::collections::HashSet;

use gpui::{Anchor, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    menu::DropdownMenu as _,
};
use gpui_kit_assets::IconName;

use super::{Document, Hosts, Library, Uuid};
use crate::{
    tr,
    ui::{self, BORDER},
};

#[derive(Default)]
pub(super) struct HostSelection {
    source: Option<Library>,
    ids: HashSet<Uuid>,
}

impl HostSelection {
    pub(super) fn connection(&self) -> Option<Uuid> {
        self.source.and_then(Library::connection)
    }
}

impl Hosts {
    pub(super) fn can_select_hosts(&self, source: Library) -> bool {
        self.library_store.database.is_some() && self.cloud.can_write(source)
    }

    pub(super) fn storage_destinations(
        &self,
        source: Library,
    ) -> impl Iterator<Item = Library> + '_ {
        self.cloud.libraries().filter(move |&library| {
            !self.cloud.same_vault(source, library) && self.cloud.can_write(library)
        })
    }

    pub(super) fn begin_host_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.open_new_inspector(window, cx, |hosts, window, cx| {
            hosts.close_editor(cx);
            hosts.open_record_menu = None;
            hosts.selected_host = None;
            hosts.selection = Some(HostSelection::default());
            hosts.focus.focus(window, cx);
            cx.notify();
        });
    }

    pub(super) fn exit_host_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pending || self.delete.is_some() || self.selection.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(super) fn toggle_host_selection(
        &mut self,
        library: Library,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending || !self.can_select_hosts(library) {
            return;
        }
        if self.selection.is_none() {
            self.begin_host_selection(window, cx);
        }
        let Some(selection) = &mut self.selection else {
            return;
        };
        if selection.source.is_some_and(|current| current != library) {
            return;
        }
        if !selection.ids.remove(&id) {
            selection.ids.insert(id);
        }
        selection.source = (!selection.ids.is_empty()).then_some(library);
        cx.notify();
    }

    pub(super) fn is_host_selected(&self, library: Library, id: Uuid) -> bool {
        self.selection.as_ref().is_some_and(|selection| {
            selection.source == Some(library) && selection.ids.contains(&id)
        })
    }

    pub(super) fn selection_allows(&self, library: Library) -> bool {
        self.selection.as_ref().is_none_or(|selection| {
            self.can_select_hosts(library)
                && selection.source.is_none_or(|source| source == library)
        })
    }

    pub(super) fn selection_mark(&self, selected: bool) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(17.))
            .flex_shrink_0()
            .rounded(px(4.))
            .border_1()
            .border_color((if selected { ui::PRIMARY } else { BORDER }).rgb())
            .when(selected, |mark| {
                mark.bg(ui::PRIMARY.rgb())
                    .text_color(ui::PRIMARY_TEXT.rgb())
                    .child(ui::icon(IconName::Check, 13.))
            })
    }

    pub(super) fn selection_toolbar(
        &self,
        selection: &HostSelection,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let source = selection.source;
        let destinations: Vec<_> = source
            .into_iter()
            .flat_map(|source| self.storage_destinations(source))
            .map(|library| (library, library.label(self)))
            .collect();
        let hosts = cx.entity().downgrade();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .min_h(px(58.))
            .child(
                Button::new("exit-host-selection")
                    .label(self.text(tr!("host_selection_exit")))
                    .icon(ui::icon(IconName::X, 14.))
                    .outline()
                    .h(px(crate::ui::BUTTON_HEIGHT))
                    .disabled(self.pending || self.delete.is_some())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.exit_host_selection(cx);
                    })),
            )
            .child(div().flex_1().text_size(px(crate::ui::TEXT_SM)).child(
                if selection.ids.is_empty() {
                    self.text(tr!("host_selection_hint"))
                } else {
                    self.text(tr!("hosts_selected", count = selection.ids.len() as u64))
                },
            ))
            .child(
                Button::new("remove-selected-hosts")
                    .label(self.text(tr!("remove_record")))
                    .icon(ui::icon(IconName::Trash, 14.))
                    .danger()
                    .h(px(crate::ui::BUTTON_HEIGHT))
                    .disabled(self.storage_busy() || source.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some((library, records)) = this.selected_hosts(cx) {
                            this.request_selected_removal(library, records, window, cx);
                        }
                    })),
            )
            .child(
                Button::new("move-selected-hosts")
                    .label(if self.moving_storage {
                        self.text(tr!("storage_moving"))
                    } else {
                        self.text(tr!("record_move_to"))
                    })
                    .icon(ui::icon(IconName::FolderInput, 14.))
                    .secondary()
                    .h(px(crate::ui::BUTTON_HEIGHT))
                    .loading(self.moving_storage)
                    .disabled(self.storage_busy() || destinations.is_empty())
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        destinations.iter().fold(
                            menu.max_h(px(320.)).scrollable(true),
                            |menu, (destination, label)| {
                                let hosts = hosts.clone();
                                let destination = *destination;
                                menu.item(
                                    ui::popup_menu_item(label.clone(), destination.icon())
                                        .on_click(move |_, window, cx| {
                                            let _ = hosts.update(cx, |hosts, cx| {
                                                hosts.confirm_selected_storage(
                                                    destination,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                            },
                        )
                    }),
            )
    }

    fn confirm_selected_storage(
        &mut self,
        destination: Library,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((source, records)) = self.selected_hosts(cx) {
            self.move_selected_hosts(source, destination, records, window, cx);
        }
    }

    fn selected_hosts(&mut self, cx: &mut Context<Self>) -> Option<(Library, Vec<Document>)> {
        let selection = self.selection.as_ref()?;
        let source = selection.source?;
        let records: Vec<_> = self.library_documents(source).iter().filter(|document| {
            matches!(document, Document::Profile { id, .. } if selection.ids.contains(id))
        }).cloned().collect();
        if records.is_empty() || records.len() != selection.ids.len() {
            self.error = Some(self.text(tr!("host_selection_changed")));
            cx.notify();
            return None;
        }
        Some((source, records))
    }
}
