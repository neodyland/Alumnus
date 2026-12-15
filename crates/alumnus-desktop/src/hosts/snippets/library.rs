use super::execution::ResolvedSnippet;
use super::run_inputs::RecentRunInputs;
use super::*;
use crate::ui;
use alumnus_sync_protocol::InvalidField;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::hosts) enum TerminalTools {
    Snippets,
    History,
}

pub(in crate::hosts) struct Snippets {
    pub(in crate::hosts) history: Entity<ShellHistory>,
    pub(super) menu: Option<ui::OpenPopup<(Library, super::super::EntityKey)>>,
    pub(super) selected: Option<(Library, Uuid)>,
    pub(super) selection_focus: FocusHandle,
    pub(super) run_menu: Option<Entity<PopupMenu>>,
    pub(super) search: Entity<InputState>,
    pub(super) search_open: bool,
    pub(super) list: bool,
    pub(super) scroll: ScrollHandle,
    pub(super) history_scroll: ScrollHandle,
    pub(super) history_open: bool,
    pub(super) history_copy: Option<(Uuid, Task<()>)>,
    pub(super) snippet_copy: Option<(Library, Uuid, Task<()>)>,
    pub(super) inspector_motion: PanelMotion,
    pub(super) history_motion: PanelMotion,
    pub(super) package: Option<(Library, Uuid)>,
    pub(super) rail: SnippetRail,
    pub(super) editor: Option<SnippetEditor>,
    pub(super) show_editor: bool,
    pub(super) timer: Option<Task<()>>,
    pub(super) pending: HashMap<Uuid, Rc<ResolvedSnippet>>,
    pub(super) run_inputs: RecentRunInputs,
    pub(super) _updates: [Subscription; 2],
}

pub(super) struct SnippetEditor {
    pub(super) draft: Uuid,
    pub(super) id: Uuid,
    pub(super) library: Library,
    pub(super) original: Option<Document>,
    pub(super) initial: Option<Document>,
    pub(super) name: Entity<InputState>,
    pub(super) script: Option<Entity<TextareaState>>,
    pub(super) inputs: Vec<InputEditor>,
    pub(super) package: Option<Uuid>,
    pub(super) package_focus: FocusHandle,
    pub(super) scroll: ScrollHandle,
    pub(super) package_menu: Option<Entity<PopupMenu>>,
    pub(super) storage_picker: StoragePicker,
    pub(super) move_to: Option<Library>,
    pub(super) targets: Vec<Uuid>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl Snippets {
    pub(in crate::hosts) fn new(window: &mut Window, cx: &mut Context<Hosts>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx));
        let history = cx.new(|_| ShellHistory::default());
        let rail = SnippetRail::new(window, cx);
        cx.set_global(HistoryAccess(history.clone()));
        let _updates = [
            cx.observe(&search, |_, _, cx| cx.notify()),
            cx.observe(&history, |_, _, cx| cx.notify()),
        ];
        Self {
            history,
            menu: None,
            selected: None,
            selection_focus: cx.focus_handle(),
            run_menu: None,
            search,
            search_open: false,
            list: false,
            scroll: ScrollHandle::new(),
            history_scroll: ScrollHandle::new(),
            history_open: false,
            history_copy: None,
            snippet_copy: None,
            inspector_motion: PanelMotion::default(),
            history_motion: PanelMotion::default(),
            package: None,
            rail,
            editor: None,
            show_editor: false,
            timer: None,
            pending: HashMap::new(),
            run_inputs: RecentRunInputs::default(),
            _updates,
        }
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
        self.run_menu = None;
    }

    pub(in crate::hosts) fn remove_pending_run(&mut self, tab: Uuid) {
        self.pending.remove(&tab);
    }
}

impl Hosts {
    pub(in crate::hosts) fn refresh_synced_snippet_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self
            .snippets
            .editor
            .as_ref()
            .filter(|_| self.snippets.show_editor)
        else {
            return;
        };
        let Some(original) = editor.original.as_ref() else {
            return;
        };
        let library = editor.library;
        if library == Library::Local || &editor.document(cx) != original || editor.move_to.is_some()
        {
            return;
        }
        match self
            .library_documents(library)
            .iter()
            .find(|record| record.key() == original.key())
        {
            Some(record) if record != original => {
                self.edit_snippet(library, record.clone(), true, window, cx);
            }
            None => self.discard_snippet_editor(cx),
            _ => {}
        }
    }
}

impl SnippetEditor {
    pub(super) fn document(&self, cx: &App) -> Document {
        let name = self.name.read(cx).value().trim().to_owned();
        if let Some(script) = &self.script {
            Document::Snippet {
                id: self.id,
                name,
                script: script.read(cx).value().to_string(),
                inputs: self
                    .inputs
                    .iter()
                    .map(|input| input.definition(cx))
                    .collect(),
                package_id: self.package,
                targets: self.targets.clone(),
            }
        } else {
            Document::SnippetPackage { id: self.id, name }
        }
    }
}

pub(in crate::hosts) fn snippet_name(document: &Document) -> &str {
    match document {
        Document::Snippet { name, script, .. } if name.is_empty() => script
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim(),
        Document::Snippet { name, .. } | Document::SnippetPackage { name, .. } => name,
        _ => "",
    }
}

pub(in crate::hosts) fn snippet_matches(document: &Document, query: &str) -> bool {
    query.is_empty()
        || snippet_name(document).to_lowercase().contains(query)
        || matches!(document, Document::Snippet { script, .. } if script.to_lowercase().contains(query))
}

impl Hosts {
    pub(in crate::hosts) fn is_new_snippet_draft(
        &self,
        library: Library,
        key: super::super::EntityKey,
    ) -> bool {
        self.snippets.show_editor
            && self.snippets.editor.as_ref().is_some_and(|editor| {
                editor.library == library
                    && editor.id == key.id
                    && editor.original.is_none()
                    && editor.script.is_some() == (key.kind == EntityKind::Snippet)
            })
    }

    pub(in crate::hosts) fn snippet_membership_source_available(
        &self,
        library: Library,
        record: &Document,
        cx: &App,
    ) -> bool {
        self.snippets.editor.as_ref().is_none_or(|editor| {
            editor.library != library
                || editor.id != record.key().id
                || (editor.original.as_ref() == Some(record) && &editor.document(cx) == record)
        })
    }

    pub(in crate::hosts) fn close_snippet_membership_editor(
        &mut self,
        library: Library,
        id: Uuid,
        cx: &mut Context<Self>,
    ) {
        if self
            .snippets
            .editor
            .as_ref()
            .is_some_and(|editor| editor.library == library && editor.id == id)
        {
            self.close_snippet_editor(cx);
            self.snippets.editor = None;
        }
    }

    pub(super) fn snippet_documents(&self) -> impl Iterator<Item = (Library, &Document)> {
        self.cloud
            .libraries()
            .filter(|&library| self.cloud.can_read(library))
            .flat_map(|library| {
                self.library_documents(library)
                    .iter()
                    .map(move |document| (library, document))
            })
            .filter(|(_, document)| {
                matches!(
                    document,
                    Document::Snippet { .. } | Document::SnippetPackage { .. }
                )
            })
    }

    pub(in crate::hosts) fn snippet_document(
        &self,
        scope: Library,
        id: Uuid,
        kind: EntityKind,
    ) -> Option<&Document> {
        self.library_documents(scope)
            .iter()
            .find(|record| record.key().id == id && record.key().kind == kind)
    }

    pub(super) fn package_options(
        &self,
        library: Library,
    ) -> impl Iterator<Item = (Option<Uuid>, String)> {
        let mut packages: Vec<_> = self
            .library_documents(library)
            .iter()
            .filter_map(|doc| match doc {
                Document::SnippetPackage { id, name } => {
                    Some((Some(*id), ui::visible_text(name, false)))
                }
                _ => None,
            })
            .collect();
        packages.sort_by_cached_key(|(_, name)| name.to_lowercase());
        std::iter::once((None, self.text(tr!("snippet_no_package")))).chain(packages)
    }

    pub(super) fn new_snippet(
        &mut self,
        package: bool,
        script: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.moving_storage {
            return;
        }
        let scope = self.snippets.package.filter(|(scope, id)| {
            self.cloud.can_write(*scope)
                && self
                    .snippet_document(*scope, *id, EntityKind::SnippetPackage)
                    .is_some()
        });
        let library = scope.map_or_else(
            || self.cloud.writable_default_library(),
            |(library, _)| library,
        );
        let id = Uuid::new_v4();
        let document = if package {
            Document::SnippetPackage {
                id,
                name: String::new(),
            }
        } else {
            Document::Snippet {
                id,
                name: String::new(),
                script: script.unwrap_or_default(),
                inputs: Vec::new(),
                package_id: scope.map(|(_, id)| id),
                targets: Vec::new(),
            }
        };
        self.edit_snippet(library, document, false, window, cx);
        self.schedule_snippet_save(cx);
    }

    pub(super) fn edit_snippet(
        &mut self,
        library: Library,
        document: Document,
        existing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.moving_storage {
            return;
        }
        self.flush_snippet(cx);
        self.snippets.clear_selection();
        self.snippets.history_open = false;
        self.snippets.history_motion.set_open(false);
        self.snippets.show_editor = true;
        self.snippets.inspector_motion.set_open(true);
        let original = existing.then(|| document.clone());
        let initial = (!existing).then(|| document.clone());
        let id = document.key().id;
        let (name, script, inputs, package, targets) = match document {
            Document::Snippet {
                name,
                script,
                inputs,
                package_id,
                targets,
                ..
            } => (name, Some(script), inputs, package_id, targets),
            Document::SnippetPackage { name, .. } => (name, None, Vec::new(), None, Vec::new()),
            _ => return,
        };
        let draft = Uuid::new_v4();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let script = script.map(|script| {
            cx.new(|cx| TextareaState::new(window, cx).rows(6).default_value(script))
        });
        let inputs = inputs
            .into_iter()
            .map(|input| InputEditor::new(input, draft, window, cx))
            .collect();
        let mut subscriptions = vec![cx.subscribe(&name, move |this, _, event, cx| {
            if matches!(event, InputEvent::Change)
                && this
                    .snippets
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.draft == draft)
            {
                this.schedule_snippet_save(cx);
            }
        })];
        if let Some(script) = &script {
            subscriptions.push(cx.subscribe(script, move |this, _, event, cx| {
                if matches!(event, InputEvent::Change)
                    && this
                        .snippets
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.draft == draft)
                {
                    this.schedule_snippet_save(cx);
                }
            }));
        }
        if self.cloud.can_write(library) && !existing {
            cx.focus_view(&name, window);
        }
        self.snippets.editor = Some(SnippetEditor {
            draft,
            id,
            library,
            original,
            initial,
            name,
            script,
            inputs,
            package,
            package_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            package_menu: None,
            storage_picker: StoragePicker::for_snippet(draft, window, cx),
            move_to: None,
            targets,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    pub(in crate::hosts) fn close_snippet_editor(&mut self, cx: &mut Context<Self>) {
        if self.moving_storage {
            return;
        }
        self.flush_snippet(cx);
        if let Some(editor) = &mut self.snippets.editor {
            editor.package_menu = None;
            editor.move_to = None;
        }
        self.snippets.clear_selection();
        self.snippets.show_editor = false;
        self.snippets.inspector_motion.set_open(false);
        cx.notify();
    }

    pub(in crate::hosts) fn incomplete_snippet_draft(&self, cx: &App) -> Option<Uuid> {
        let editor = self
            .snippets
            .editor
            .as_ref()
            .filter(|_| self.snippets.show_editor)?;
        let document = editor.document(cx);
        let incomplete = match &document {
            Document::Snippet { script, .. } => {
                script.trim().is_empty() || document.validate() == Err(InvalidField::SnippetInputs)
            }
            Document::SnippetPackage { name, .. } => name.is_empty(),
            _ => return None,
        };
        let changed = Some(&document) != editor.original.as_ref().or(editor.initial.as_ref());
        (incomplete && changed).then_some(editor.draft)
    }

    pub(in crate::hosts) fn discard_snippet_editor(&mut self, cx: &mut Context<Self>) {
        self.snippets.editor = None;
        self.close_snippet_editor(cx);
    }

    pub(in crate::hosts) fn discard_cloud_snippet_state(
        &mut self,
        connection: Uuid,
        cx: &mut Context<Self>,
    ) {
        self.snippets.run_inputs.forget_connection(connection);
        self.snippets
            .pending
            .retain(|_, run| run.connection() != Some(connection));
        if self
            .snippets
            .selected
            .is_some_and(|(library, _)| library.connection() == Some(connection))
        {
            self.snippets.clear_selection();
        }
        if self
            .snippets
            .editor
            .as_ref()
            .is_some_and(|editor| editor.library.connection() == Some(connection))
        {
            self.discard_snippet_editor(cx);
        }
        if self
            .snippets
            .package
            .is_some_and(|(library, _)| library.connection() == Some(connection))
        {
            self.snippets.package = None;
            cx.notify();
        }
    }

    pub(super) fn schedule_snippet_save(&mut self, cx: &mut Context<Self>) {
        self.snippets.timer = Some(ui::debounce_save(cx, Self::flush_snippet));
        cx.notify();
    }

    pub(in crate::hosts) fn flush_snippet(&mut self, cx: &mut Context<Self>) {
        if self.moving_storage {
            return;
        }
        self.snippets.timer = None;
        let Some(editor) = &self.snippets.editor else {
            return;
        };
        let document = editor.document(cx);
        if document.validate().is_ok() && self.cloud.can_write(editor.library) {
            self.queue_library_save(
                editor.library,
                editor.draft,
                editor.original.clone(),
                document,
                cx,
            );
        }
    }

    pub(in crate::hosts) fn finish_snippet_save(&mut self, draft: Uuid, document: Document) {
        if let Some(editor) = &mut self.snippets.editor
            && editor.draft == draft
        {
            editor.original = Some(document);
        }
    }

    pub(in crate::hosts) fn snippet_removed(
        &mut self,
        library: Library,
        key: super::super::EntityKey,
    ) {
        if !matches!(key.kind, EntityKind::Snippet | EntityKind::SnippetPackage) {
            return;
        }
        let id = key.id;
        if key.kind == EntityKind::Snippet {
            self.snippets.run_inputs.forget(library, id);
        }
        if self
            .snippets
            .editor
            .as_ref()
            .is_some_and(|editor| editor.library == library && editor.id == id)
        {
            self.snippets.timer = None;
            self.snippets.editor = None;
            self.snippets.show_editor = false;
        }
        if self.snippets.selected == Some((library, id)) {
            self.snippets.clear_selection();
        }
        if self.snippets.package == Some((library, id)) {
            self.snippets.package = None;
        }
        if key.kind == EntityKind::SnippetPackage {
            self.snippets.rail.forget_package((library, id));
        }
    }

    pub(super) fn set_snippet_package(
        &mut self,
        draft: Uuid,
        library: Library,
        id: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        if !self.snippets.show_editor
            || self.pending
            || !self.cloud.can_write(library)
            || id.is_some_and(|id| {
                self.snippet_document(library, id, EntityKind::SnippetPackage)
                    .is_none()
            })
        {
            return;
        }
        if let Some(editor) = &mut self.snippets.editor
            && editor.draft == draft
            && editor.library == library
            && editor.package != id
        {
            editor.package = id;
            self.schedule_snippet_save(cx);
        }
    }

    pub(super) fn toggle_snippet_target(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.snippets.editor else {
            return;
        };
        if !self.cloud.can_write(editor.library) {
            return;
        }
        if let Some(index) = editor.targets.iter().position(|host| *host == id) {
            editor.targets.remove(index);
        } else if editor.targets.len() < MAX_SNIPPET_TARGETS {
            editor.targets.push(id);
        }
        self.schedule_snippet_save(cx);
    }
}
