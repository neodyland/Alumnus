use gpui::{App, Pixels, WeakEntity, Window, prelude::*, px};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit_assets::IconName;

use super::{Document, EntityKey, Hosts, Library, Pick, Uuid, Workspace};
use crate::{tr, ui};

const RECORD_MENU_WIDTH: Pixels = px(270.);

pub(super) type OpenRecordMenu = ui::OpenPopup<(Library, EntityKey)>;

#[derive(Clone)]
pub(super) struct RecordMenuTarget {
    hosts: WeakEntity<Hosts>,
    library: Library,
    key: EntityKey,
}

#[derive(Clone, Copy)]
enum RecordAction {
    Connect,
    Edit,
    ToggleStar,
    MoveToGroup(Option<Uuid>),
    MoveToStorage(Library),
    Remove,
}

impl RecordMenuTarget {
    pub(super) fn new(hosts: WeakEntity<Hosts>, library: Library, key: EntityKey) -> Self {
        Self {
            hosts,
            library,
            key,
        }
    }

    pub(super) fn build(
        &self,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(hosts) = self.hosts.upgrade() else {
            return menu;
        };
        let hosts = hosts.read(cx);
        let Some(record) = self.record(hosts) else {
            return menu;
        };
        let is_group = matches!(record, Document::Group { .. });
        let writable = hosts.cloud.can_write(self.library);
        let edit = if !writable {
            hosts.text(tr!("view_details"))
        } else if is_group {
            hosts.text(tr!("edit_group_details"))
        } else {
            hosts.text(tr!("edit_host_details"))
        };
        let remove = self.item(
            hosts.text(tr!("remove_record")),
            IconName::Trash,
            RecordAction::Remove,
        );
        let move_to = hosts.text(tr!("record_move_to"));
        let has_destinations = writable
            && (self.storage_destinations(hosts).next().is_some()
                || matches!(record, Document::Profile { group_id, .. }
                if group_id.is_some() || hosts.groups(self.library).next().is_some()));
        let star = matches!(record, Document::Profile { .. }).then(|| {
            let starred = hosts.library_store.is_starred(self.library, self.key.id);
            self.item(
                hosts.star_label(starred),
                if starred {
                    IconName::StarOff
                } else {
                    IconName::Star
                },
                RecordAction::ToggleStar,
            )
            .disabled(hosts.library_store.saving_stars)
        });
        let menu = menu.min_w(RECORD_MENU_WIDTH);
        let connect = hosts.text(tr!("connect"));
        let menu = if is_group
            && hosts
                .group_hosts(self.library, self.key.id)
                .next()
                .is_some()
        {
            let target = self.clone();
            let ssh = hosts.text(tr!("connect_group_ssh"));
            menu.submenu_with_icon(
                Some(ui::popup_menu_icon(IconName::PlugZap)),
                connect,
                window,
                cx,
                move |submenu, _, _| {
                    submenu.min_w(RECORD_MENU_WIDTH).item(target.item(
                        ssh.clone(),
                        IconName::PlugZap,
                        RecordAction::Connect,
                    ))
                },
            )
        } else {
            menu.item(
                self.item(connect, IconName::PlugZap, RecordAction::Connect)
                    .disabled(is_group),
            )
        };
        let menu = menu.item(self.item(edit, IconName::Pencil, RecordAction::Edit));
        let menu = if let Some(star) = star {
            menu.item(star)
        } else {
            menu
        };
        let menu = if has_destinations {
            let target = self.clone();
            menu.submenu_with_icon(
                Some(ui::popup_menu_icon(IconName::FolderInput)),
                move_to,
                window,
                cx,
                move |submenu, _, cx| target.destinations(submenu, cx),
            )
        } else {
            menu
        };
        self.track_open_menu(window, cx);
        if writable { menu.item(remove) } else { menu }
    }

    fn track_open_menu(&self, window: &mut Window, cx: &mut Context<PopupMenu>) {
        OpenRecordMenu::track(
            self.hosts.clone(),
            |hosts| &mut hosts.open_record_menu,
            (self.library, self.key),
            window,
            cx,
        );
    }

    fn destinations(&self, menu: PopupMenu, cx: &App) -> PopupMenu {
        let Some(hosts) = self.hosts.upgrade() else {
            return menu;
        };
        let hosts = hosts.read(cx);
        let Some(record) = self.record(hosts) else {
            return menu;
        };
        let profile_group = match record {
            Document::Profile { group_id, .. } => Some(*group_id),
            Document::Group { .. } => None,
            _ => return menu,
        };
        // GPUI uses the parent width to position a submenu until its first layout.
        let width = if profile_group.is_some() {
            px(190.)
        } else {
            RECORD_MENU_WIDTH
        };
        let mut menu = menu.min_w(width).max_h(px(320.)).scrollable(true);
        let mut destinations = self.storage_destinations(hosts).peekable();
        let has_storage = destinations.peek().is_some();
        for destination in destinations {
            menu = menu.item(
                self.item(
                    destination.label(hosts),
                    destination.icon(),
                    RecordAction::MoveToStorage(destination),
                )
                .disabled(!self.can_move_storage(hosts, cx)),
            );
        }
        if let Some(group_id) = profile_group {
            let mut groups: Vec<_> = hosts.groups(self.library).collect();
            if groups.is_empty() && group_id.is_none() {
                return menu;
            }
            groups.sort_by_cached_key(|(_, name)| name.to_lowercase());
            if has_storage {
                menu = menu.separator();
            }
            menu = menu.item(
                self.item(
                    hosts.text(tr!("ungrouped")),
                    IconName::LayoutGrid,
                    RecordAction::MoveToGroup(None),
                )
                .disabled(group_id.is_none()),
            );
            for (id, name) in groups {
                menu = menu.item(
                    self.item(
                        name.to_owned(),
                        IconName::Folder,
                        RecordAction::MoveToGroup(Some(id)),
                    )
                    .disabled(group_id == Some(id)),
                );
            }
        }
        menu
    }

    fn item(&self, label: String, icon: IconName, action: RecordAction) -> PopupMenuItem {
        let target = self.clone();
        ui::popup_menu_item(label, icon).on_click(move |_, window, cx| {
            let _ = target.hosts.update(cx, |hosts, cx| {
                target.run(hosts, action, window, cx);
            });
        })
    }

    fn record<'a>(&self, hosts: &'a Hosts) -> Option<&'a Document> {
        if hosts.pending
            || hosts.shell.active_tab.is_some()
            || hosts.shell.workspace != Workspace::Hosts
        {
            return None;
        }
        hosts
            .library_documents(self.library)
            .iter()
            .find(|document| document.key() == self.key)
    }

    fn storage_destinations<'a>(&self, hosts: &'a Hosts) -> impl Iterator<Item = Library> + 'a {
        let current = self.library;
        hosts.storage_destinations(current)
    }

    fn can_move_storage(&self, hosts: &Hosts, cx: &App) -> bool {
        if hosts.storage_busy() || !hosts.cloud.can_write(self.library) {
            return false;
        }
        // Switching editors flushes the old draft, which may start a save.
        hosts.editor.as_ref().is_none_or(|editor| {
            (editor.library == self.library && editor.key == self.key)
                || (!hosts.credentials_dirty(cx)
                    && !editor
                        .document(cx)
                        .is_ok_and(|document| editor.original.as_ref() != Some(&document)))
        })
    }

    fn run(
        &self,
        hosts: &mut Hosts,
        action: RecordAction,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) {
        let Some(record) = self.record(hosts).cloned() else {
            return;
        };
        match action {
            RecordAction::Connect => match record {
                Document::Profile { .. } => hosts.open_session(self.library, &record, window, cx),
                Document::Group { id, .. } => {
                    hosts.open_group_sessions(self.library, id, window, cx)
                }
                _ => {}
            },
            RecordAction::Edit => hosts.edit_record_card(self.library, &record, window, cx),
            RecordAction::ToggleStar => hosts.toggle_star(self.library, self.key.id, cx),
            RecordAction::MoveToGroup(group) => {
                if !hosts.cloud.can_write(self.library)
                    || group
                        .is_some_and(|id| !hosts.groups(self.library).any(|(group, _)| group == id))
                {
                    return;
                }
                hosts.edit_record_card(self.library, &record, window, cx);
                hosts.delete = None;
                hosts.pick(Pick::Group, group, window, cx);
            }
            RecordAction::MoveToStorage(destination) if self.can_move_storage(hosts, cx) => {
                hosts.edit_record_card(self.library, &record, window, cx);
                if let Some(editor) = &hosts.editor {
                    hosts.change_storage(editor.draft, destination, window, cx);
                }
            }
            RecordAction::MoveToStorage(_) => {}
            RecordAction::Remove => {
                hosts.request_delete(self.library, record, window, cx);
            }
        }
    }
}
