use std::rc::Rc;

use gpui::{App, KeyDownEvent, WeakEntity, Window, prelude::*, px};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit_assets::IconName;

use super::{Document, EntityKind, Hosts, Library, SnippetAction, Uuid};
use crate::{
    hosts::{EntityKey, Workspace},
    tr,
    ui::{self, value_menu},
};

#[derive(Clone)]
pub(super) struct Target {
    owner: WeakEntity<Hosts>,
    library: Library,
    pub(super) document: Rc<Document>,
}

struct Destination {
    label: String,
    icon: IconName,
    library: Library,
    package: Option<Uuid>,
}

impl Destination {
    fn choice(&self, action: fn(Library, Option<Uuid>) -> Action, disabled: bool) -> Choice {
        Choice {
            label: self.label.clone(),
            icon: self.icon,
            action: action(self.library, self.package),
            disabled,
        }
    }
}

struct Choice {
    label: String,
    icon: IconName,
    action: Action,
    disabled: bool,
}

#[derive(Clone, Copy)]
enum Action {
    Run(Option<Uuid>),
    Edit,
    Manage,
    Copy(Library, Option<Uuid>),
    Move(Library, Option<Uuid>),
    Duplicate,
    Remove,
}

pub(super) fn build(
    owner: &WeakEntity<Hosts>,
    library: Library,
    key: EntityKey,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(view) = owner.upgrade() else {
        return menu;
    };
    let hosts = view.read(cx);
    let Some(document) = hosts.snippet_card_document(library, key, cx) else {
        return menu;
    };
    let target = Target::new(owner.clone(), library, document);
    let menu = target.menu(&view, menu, window, cx);
    ui::OpenPopup::track(
        owner.clone(),
        |hosts| &mut hosts.snippets.menu,
        (library, key),
        window,
        cx,
    );
    menu
}

impl Target {
    pub(super) fn new(owner: WeakEntity<Hosts>, library: Library, document: Document) -> Self {
        Self {
            owner,
            library,
            document: Rc::new(document),
        }
    }

    fn item(&self, label: String, icon: IconName, action: Action) -> PopupMenuItem {
        self.bind(ui::popup_menu_item(label, icon), action)
    }

    fn bind(&self, item: PopupMenuItem, action: Action) -> PopupMenuItem {
        let target = self.clone();
        ui::menu_action(item, self.owner.clone(), move |hosts, window, cx| {
            target.apply(hosts, action, window, cx)
        })
    }

    fn menu(
        &self,
        view: &gpui::Entity<Hosts>,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let hosts = view.read(cx);
        let writable = hosts.cloud.can_write(self.library);
        let saved = self.saved(hosts);
        let snippet = matches!(&*self.document, Document::Snippet { .. });
        let valid = self.document.validate().is_ok();
        let destinations = self.destinations(hosts);
        let share = snippet.then(|| {
            (
                hosts.text(tr!("snippet_share")),
                self.share_items(hosts, &destinations, valid),
            )
        });
        let copy = snippet.then(|| {
            (
                hosts.text(tr!("snippet_copy_to")),
                destinations
                    .iter()
                    .map(|dest| dest.choice(Action::Copy, !valid))
                    .collect(),
            )
        });
        let moves = writable.then(|| {
            let unavailable = !saved || hosts.storage_busy();
            let storage_blocked = !hosts.can_open_snippet_move(cx);
            let items = destinations
                .iter()
                .map(|dest| {
                    dest.choice(
                        Action::Move,
                        unavailable || dest.library != self.library && storage_blocked,
                    )
                })
                .collect();
            (hosts.text(tr!("record_move_to")), items)
        });
        let duplicate = self
            .item(
                hosts.text(tr!("duplicate")),
                IconName::Copy,
                Action::Duplicate,
            )
            .disabled(!valid);
        let remove = self
            .item(
                hosts.text(tr!("remove_record")),
                IconName::Trash,
                Action::Remove,
            )
            .disabled(!saved || hosts.storage_busy());
        let edit = hosts.text(if writable {
            tr!("edit")
        } else {
            tr!("view_details")
        });
        let mut menu = menu.min_w(px(230.));
        if let Document::Snippet { targets, .. } = &*self.document {
            let run = hosts.text(tr!("snippet_run"));
            let tabs = if valid && targets.is_empty() {
                hosts.snippet_run_tabs(cx)
            } else {
                Vec::new()
            };
            menu = if !tabs.is_empty() {
                let target = self.clone();
                menu.submenu_with_icon(
                    Some(ui::popup_menu_icon(IconName::Play)),
                    run,
                    window,
                    cx,
                    move |menu, _, _| target.tab_menu(menu, &tabs),
                )
            } else {
                let item = ui::popup_menu_item_with_hint(
                    run,
                    IconName::Play,
                    hosts.text(tr!("snippet_run_hint")),
                );
                menu.item(
                    self.bind(item, Action::Run(None))
                        .disabled(!valid || targets.is_empty()),
                )
            };
        }
        let edit = if snippet {
            ui::popup_menu_item_with_hint(edit, IconName::Pencil, "E".into())
        } else {
            ui::popup_menu_item(edit, IconName::Pencil)
        };
        menu = menu.item(self.bind(edit, Action::Edit));

        if let Some((label, items)) = share {
            menu = self.submenu(menu, label, IconName::Users, items, window, cx);
        }
        if let Some((label, items)) = copy {
            menu = self.submenu(menu, label, IconName::Copy, items, window, cx);
        }
        if let Some((label, items)) = moves {
            menu = self.submenu(menu, label, IconName::FolderInput, items, window, cx);
            if snippet {
                menu = menu.item(duplicate);
            }
            menu = menu.item(remove);
        }
        menu
    }

    fn submenu(
        &self,
        menu: PopupMenu,
        label: String,
        icon: IconName,
        items: Vec<Choice>,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        if items.is_empty() {
            return menu.item(ui::popup_menu_item(label, icon).disabled(true));
        }
        let target = self.clone();
        menu.submenu_with_icon(
            Some(ui::popup_menu_icon(icon)),
            label,
            window,
            cx,
            move |menu, _, _| target.choices(menu, &items),
        )
    }

    fn choices(&self, menu: PopupMenu, items: &[Choice]) -> PopupMenu {
        items.iter().fold(
            menu.min_w(px(220.)).max_h(px(320.)).scrollable(true),
            |menu, choice| {
                menu.item(
                    self.item(choice.label.clone(), choice.icon, choice.action)
                        .disabled(choice.disabled),
                )
            },
        )
    }

    pub(super) fn share_menu(&self, hosts: &Hosts, menu: PopupMenu) -> PopupMenu {
        let teams: Vec<_> = self
            .storage_choices(hosts)
            .filter(|dest| matches!(dest.library, Library::Team(..)))
            .collect();
        self.choices(menu, &self.share_items(hosts, &teams, true))
    }

    fn storage_choices<'a>(&self, hosts: &'a Hosts) -> impl Iterator<Item = Destination> + 'a {
        hosts
            .storage_destinations(self.library)
            .map(|library| Destination {
                label: library.label(hosts),
                icon: library.icon(),
                library,
                package: None,
            })
    }

    fn destinations(&self, hosts: &Hosts) -> Vec<Destination> {
        let mut destinations: Vec<_> = self.storage_choices(hosts).collect();
        if hosts.cloud.can_write(self.library)
            && let Document::Snippet { package_id, .. } = &*self.document
        {
            destinations.extend(
                hosts
                    .package_options(self.library)
                    .filter(|(id, _)| id != package_id)
                    .map(|(package, label)| Destination {
                        label,
                        icon: if package.is_some() {
                            IconName::Package
                        } else {
                            IconName::LayoutGrid
                        },
                        library: self.library,
                        package,
                    }),
            );
        }
        destinations
    }

    fn share_items(&self, hosts: &Hosts, storage: &[Destination], valid: bool) -> Vec<Choice> {
        let mut items = Vec::new();
        if matches!(self.library, Library::Team(..)) {
            items.push(Choice {
                label: hosts.text(tr!("snippet_manage_sharing")),
                icon: IconName::Users,
                action: Action::Manage,
                disabled: false,
            });
        }
        items.extend(
            storage
                .iter()
                .filter(|dest| {
                    dest.library != self.library && matches!(dest.library, Library::Team(..))
                })
                .map(|dest| dest.choice(Action::Copy, !valid)),
        );
        items
    }

    pub(super) fn tab_menu(&self, menu: PopupMenu, tabs: &[(Uuid, String)]) -> PopupMenu {
        tabs.iter().fold(
            menu.min_w(px(190.)).max_h(px(320.)).scrollable(true),
            |menu, (id, label)| {
                menu.item(self.item(
                    label.clone(),
                    IconName::SquareTerminal,
                    Action::Run(Some(*id)),
                ))
            },
        )
    }

    fn saved(&self, hosts: &Hosts) -> bool {
        let key = self.document.key();
        hosts.snippet_document(self.library, key.id, key.kind) == Some(&*self.document)
    }

    fn copy_to(
        &self,
        hosts: &mut Hosts,
        dest: Library,
        package: Option<Uuid>,
        duplicate: bool,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) {
        let target = self.clone();
        hosts.open_new_inspector(window, cx, move |hosts, window, cx| {
            if !hosts.cloud.can_write(dest)
                || hosts
                    .snippet_card_document(target.library, target.document.key(), cx)
                    .as_ref()
                    != Some(&*target.document)
                || (dest != target.library
                    && !hosts
                        .storage_destinations(target.library)
                        .any(|candidate| candidate == dest))
                || package.is_some_and(|id| {
                    hosts
                        .snippet_document(dest, id, EntityKind::SnippetPackage)
                        .is_none()
                })
            {
                return;
            }
            let copy_name = duplicate.then(|| {
                let name = ui::visible_text(super::snippet_name(&target.document), false);
                hosts.text(tr!("snippet_duplicate_name", name = name.as_str()))
            });
            let Some(document) =
                copy_document(&target.document, dest == target.library, package, copy_name)
            else {
                return;
            };
            if let Err(error) = document.validate() {
                hosts.show_validation_error(error, cx);
                return;
            }
            hosts.edit_snippet(dest, document, false, window, cx);
            hosts.flush_snippet(cx);
        });
    }

    fn apply(
        &self,
        hosts: &mut Hosts,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) {
        let key = self.document.key();
        // A sync can replace the script or its execution targets while a menu is open.
        if hosts.snippet_card_document(self.library, key, cx).as_ref() != Some(&*self.document) {
            hosts.snippet_changed(cx);
            return;
        }
        let writable = hosts.cloud.can_write(self.library);
        match action {
            Action::Run(tab) => {
                hosts.flush_snippet(cx);
                hosts.use_snippet(
                    self.library,
                    &self.document,
                    SnippetAction::Run(tab),
                    window,
                    cx,
                );
            }
            Action::Edit => hosts.edit_snippet_card(self.library, key, window, cx),
            Action::Manage => hosts.switch_workspace(Workspace::CloudSync, window, cx),
            Action::Copy(dest, package) => self.copy_to(hosts, dest, package, false, window, cx),
            Action::Duplicate if writable => {
                if let Document::Snippet { package_id, .. } = &*self.document {
                    self.copy_to(hosts, self.library, *package_id, true, window, cx);
                }
            }
            Action::Move(dest, package)
                if writable && self.saved(hosts) && !hosts.storage_busy() =>
            {
                if dest == self.library {
                    hosts.move_to_package(self.library, &self.document, package, cx);
                } else if hosts.can_open_snippet_move(cx)
                    && hosts
                        .storage_destinations(self.library)
                        .any(|lib| lib == dest)
                {
                    hosts.edit_snippet(self.library, (*self.document).clone(), true, window, cx);
                    if let Some(editor) = &hosts.snippets.editor {
                        hosts.change_snippet_storage(editor.draft, dest, window, cx);
                    }
                }
            }
            Action::Remove if writable && self.saved(hosts) && !hosts.storage_busy() => {
                hosts.request_delete(self.library, (*self.document).clone(), window, cx);
            }
            _ => {}
        }
    }
}

fn copy_document(
    source: &Document,
    same_library: bool,
    package: Option<Uuid>,
    title: Option<String>,
) -> Option<Document> {
    let Document::Snippet {
        name,
        script,
        inputs,
        targets,
        ..
    } = source
    else {
        return None;
    };
    let mut name = title.unwrap_or_else(|| name.clone());
    name.truncate(name.floor_char_boundary(200));
    Some(Document::Snippet {
        id: Uuid::new_v4(),
        name,
        script: script.clone(),
        inputs: inputs.clone(),
        package_id: if same_library { package } else { None },
        targets: if same_library {
            targets.clone()
        } else {
            Vec::new()
        },
    })
}

impl Hosts {
    fn snippet_card_document(
        &self,
        library: Library,
        key: EntityKey,
        cx: &App,
    ) -> Option<Document> {
        if self.pending
            || self.moving_storage
            || self.shell.workspace != Workspace::Snippets
            || self.shell.active_tab.is_some()
            || !self.cloud.can_read(library)
        {
            return None;
        }
        let saved = self.snippet_document(library, key.id, key.kind);
        if let Some(editor) = self.snippets.editor.as_ref().filter(|editor| {
            self.snippets.show_editor
                && editor.library == library
                && editor.id == key.id
                && editor.script.is_some() == (key.kind == EntityKind::Snippet)
        }) {
            return (editor.original.as_ref() == saved).then(|| editor.document(cx));
        }
        saved.cloned()
    }

    fn can_open_snippet_move(&self, cx: &App) -> bool {
        !self.snippets.show_editor
            || self.snippets.editor.as_ref().is_none_or(|editor| {
                editor.move_to.is_none() && editor.original.as_ref() == Some(&editor.document(cx))
            })
    }

    pub(super) fn edit_snippet_card(
        &mut self,
        library: Library,
        key: EntityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &self.snippets.editor
            && self.snippets.show_editor
            && editor.library == library
            && editor.id == key.id
        {
            cx.focus_view(&editor.name, window);
            self.snippets.clear_selection();
            cx.notify();
        } else if let Some(doc) = self.snippet_document(library, key.id, key.kind).cloned() {
            self.open_snippet_editor(library, doc, window, cx);
        }
    }

    pub(super) fn snippet_card_key(
        &mut self,
        library: Library,
        key: EntityKey,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.snippets.selection_focus.is_focused(window)
            || event.is_held
            || event.keystroke.modifiers.modified()
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" => self.run_snippet_card(library, key, window, cx),
            "e" => self.edit_snippet_card(library, key, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn run_snippet_card(
        &mut self,
        library: Library,
        key: EntityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.snippet_card_document(library, key, cx) else {
            return;
        };
        if let Err(error) = document.validate() {
            self.show_validation_error(error, cx);
            return;
        }
        if matches!(&document, Document::Snippet { targets, .. } if !targets.is_empty()) {
            self.flush_snippet(cx);
            self.use_snippet(library, &document, SnippetAction::Run(None), window, cx);
            return;
        }
        let tabs = self.snippet_run_tabs(cx);
        if tabs.is_empty() {
            self.error = Some(self.text(tr!("snippet_select_target")));
            cx.notify();
            return;
        }
        let target = Target::new(cx.weak_entity(), library, document);
        self.snippets.run_menu = Some(value_menu::open(
            window,
            cx,
            self.text(tr!("snippet_run")),
            self.snippets.selection_focus.clone(),
            |menu| target.tab_menu(menu, &tabs),
            |hosts| Some(&mut hosts.snippets.run_menu),
        ));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use alumnus_sync_protocol::SnippetInput;

    use super::*;

    fn snippet() -> Document {
        Document::Snippet {
            id: Uuid::new_v4(),
            name: "Greeting".into(),
            script: "echo {{name}}".into(),
            inputs: vec![SnippetInput {
                name: "name".into(),
                optional: false,
                default_value: "world".into(),
                escape: Default::default(),
            }],
            package_id: Some(Uuid::new_v4()),
            targets: vec![Uuid::new_v4()],
        }
    }

    #[test]
    fn duplicate_preserves_links_and_truncates_title_at_a_character_boundary() {
        let mut expected = snippet();
        let package = match &expected {
            Document::Snippet { package_id, .. } => *package_id,
            _ => unreachable!(),
        };
        let title = format!("Copy of A{}", "あ".repeat(65));
        let copy = copy_document(&expected, true, package, Some(title)).unwrap();
        assert_ne!(copy.key(), expected.key());
        assert!(copy.validate().is_ok());
        if let Document::Snippet { id, name, .. } = &mut expected {
            *id = copy.key().id;
            *name = format!("Copy of A{}", "あ".repeat(63));
        }
        assert_eq!(copy, expected);
    }

    #[test]
    fn copying_to_another_package_keeps_targets_only_within_the_same_library() {
        let source = snippet();
        let package = Some(Uuid::new_v4());
        for same_library in [true, false] {
            let copy = copy_document(&source, same_library, package, None).unwrap();
            assert_ne!(copy.key(), source.key());
            let mut expected = source.clone();
            if let Document::Snippet {
                id,
                package_id,
                targets,
                ..
            } = &mut expected
            {
                *id = copy.key().id;
                *package_id = if same_library { package } else { None };
                if !same_library {
                    targets.clear();
                }
            }
            assert_eq!(copy, expected);
        }
    }
}
