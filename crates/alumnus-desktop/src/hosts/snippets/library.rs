use std::rc::Rc;

use super::run_inputs::{RecentRunInputs, RunAttempt};
use super::*;
use crate::ui::{
    self,
    confirmation_dialog::{Confirmation, confirm_action_with_detail},
};
use alumnus_client_core::snippet::SnippetTemplate;
use alumnus_sync_protocol::InvalidField;
use gpui::{div, px};
use gpui_component::{ActiveTheme as _, WindowExt as _};
use tokio::sync::oneshot;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::hosts) enum TerminalTools {
    Snippets,
    History,
}

#[derive(Clone, Copy)]
pub(super) enum SnippetAction {
    Copy,
    Paste(Uuid),
    Run(Option<Uuid>),
}

#[derive(Clone)]
struct ResolvedSnippet {
    script: String,
    attempt: Option<RunAttempt>,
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
    pending: HashMap<Uuid, ResolvedSnippet>,
    run_inputs: RecentRunInputs,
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
        self.library_records().filter(|(_, document)| {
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

    pub(super) fn active_snippet_terminal(&self, cx: &App) -> Option<Entity<Terminal>> {
        self.active_tab()?.snippet_terminal(cx)
    }

    pub(super) fn use_snippet(
        &mut self,
        library: Library,
        document: &Document,
        action: SnippetAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if document.validate().is_err() {
            return;
        }
        let Document::Snippet {
            id,
            script,
            inputs,
            targets,
            ..
        } = document
        else {
            return;
        };
        let id = *id;
        let targets = targets.clone();
        let target_count = match action {
            SnippetAction::Run(Some(_)) => 1,
            SnippetAction::Run(None) => targets.len(),
            _ => 0,
        };
        let apply = move |hosts: &mut Self,
                          resolved: ResolvedSnippet,
                          window: &mut Window,
                          cx: &mut Context<Self>| match action {
            SnippetAction::Copy => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(resolved.script));
                hosts.snippets.snippet_copy = Some((
                    library,
                    id,
                    ui::copy_feedback(cx, |hosts| hosts.snippets.snippet_copy = None),
                ));
            }
            SnippetAction::Paste(tab) => {
                hosts.paste_in_snippet_tab(tab, &resolved.script, window, cx)
            }
            SnippetAction::Run(tab) => {
                hosts.run_resolved_snippet(library, resolved, targets, tab, window, cx)
            }
        };
        let template = SnippetTemplate::new(script.clone(), inputs);
        if template.inputs().is_empty() {
            apply(
                self,
                ResolvedSnippet {
                    script: template.into_script(),
                    attempt: None,
                },
                window,
                cx,
            );
            return;
        }
        let action_label = self.text(match action {
            SnippetAction::Copy => tr!("copy"),
            SnippetAction::Paste(_) => tr!("paste"),
            SnippetAction::Run(_) => tr!("snippet_run"),
        });
        let template = Rc::new(template);
        let initial_values = if matches!(action, SnippetAction::Run(_)) {
            self.snippets
                .run_inputs
                .values_for(library, id, &template)
                .to_vec()
        } else {
            Vec::new()
        };
        let hosts = cx.weak_entity();
        let title = self.text(tr!("snippet_input_prompt"));
        let messages = self.messages.clone();
        // Menus restore their original focus when dismissed.
        window.defer(cx, move |window, cx| {
            if !window.has_active_dialog(cx) {
                let clear_owner = hosts.clone();
                ui::snippet_prompt::prompt_for_values(
                    window,
                    cx,
                    messages,
                    ui::snippet_prompt::SnippetPromptOptions {
                        title,
                        action_label,
                        template: template.clone(),
                        on_clear: if initial_values.is_empty() {
                            None
                        } else {
                            Some(Box::new(move |cx| {
                                let _ = clear_owner.update(cx, |hosts, _| {
                                    hosts.snippets.run_inputs.forget(library, id);
                                });
                            }))
                        },
                        initial_values,
                    },
                    move |submission, window, cx| {
                        let _ = hosts.update(cx, |hosts, cx| {
                            let attempt = matches!(action, SnippetAction::Run(_)).then(|| {
                                hosts.snippets.run_inputs.remember(
                                    library,
                                    id,
                                    template,
                                    submission.values,
                                    target_count,
                                )
                            });
                            apply(
                                hosts,
                                ResolvedSnippet {
                                    script: submission.script,
                                    attempt,
                                },
                                window,
                                cx,
                            );
                        });
                    },
                );
            }
        });
    }

    fn run_resolved_snippet(
        &mut self,
        library: Library,
        resolved: ResolvedSnippet,
        targets: Vec<Uuid>,
        tab: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(library, Library::Team(..))
            || needs_command_preview(&resolved.script)
            || tab.is_none() && targets.len() > 1
        {
            let description = match tab {
                Some(tab) => self.snippet_tab_description(tab),
                None => self.text(tr!("snippet_confirm_targets", count = targets.len() as u64)),
            };
            let script = resolved.script.clone();
            self.confirm_snippet_command(
                &script,
                description,
                window,
                cx,
                move |hosts, window, cx| {
                    hosts.execute_snippet(library, &resolved, &targets, tab, window, cx);
                },
            );
        } else {
            self.execute_snippet(library, &resolved, &targets, tab, window, cx);
        }
    }

    pub(super) fn run_history_command(
        &mut self,
        tab: Uuid,
        script: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if needs_command_preview(script) {
            let command = script.to_owned();
            self.confirm_snippet_command(
                script,
                self.snippet_tab_description(tab),
                window,
                cx,
                move |hosts, window, cx| {
                    hosts.run_in_snippet_tab(tab, &command, None, window, cx);
                },
            );
        } else {
            self.run_in_snippet_tab(tab, script, None, window, cx);
        }
    }

    fn snippet_tab_description(&self, id: Uuid) -> String {
        self.shell.tabs.iter().find(|tab| tab.id == id).map_or_else(
            || self.text(tr!("snippet_confirm_command")),
            |tab| {
                self.text(tr!(
                    "snippet_confirm_tab",
                    target = tab.target_label().as_str()
                ))
            },
        )
    }

    fn confirm_snippet_command(
        &self,
        script: &str,
        description: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let scroll = ScrollHandle::new();
        let font = cx.theme().mono_font_family.clone();
        let preview = ui::visible_text(&script.replace("\r\n", "\n"), true);
        confirm_action_with_detail(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("snippet_confirm_run")),
                description,
                action_id: "confirm-snippet-run",
                destructive: false,
                action_label: self.text(tr!("snippet_run")),
                enabled: true,
            },
            move || {
                Some(
                    ui::vertical_scroll(div().id("confirm-snippet-script"), &scroll)
                        .max_h(px(220.))
                        .bg(ui::CONTROL.rgb())
                        .rounded(px(ui::CONTROL_RADIUS))
                        .p_3()
                        .font_family(font.clone())
                        .text_size(px(ui::TEXT_SM))
                        .aria_value(preview.clone())
                        .child(preview.clone())
                        .into_any_element(),
                )
            },
            run,
        );
    }

    fn execute_snippet(
        &mut self,
        library: Library,
        resolved: &ResolvedSnippet,
        targets: &[Uuid],
        tab: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        if let Some(tab) = tab {
            if self.shell.active_tab != Some(tab)
                && self.shell.tabs.iter().any(|entry| entry.id == tab)
            {
                self.switch_tab(Some(tab), window, cx);
            }
            self.run_in_snippet_tab(tab, &resolved.script, resolved.attempt, window, cx);
            return;
        }
        if targets.is_empty() {
            self.error = Some(self.text(tr!("snippet_select_target")));
            cx.notify();
            return;
        }
        let mut first = None;
        for &target in targets {
            let host = RecentHost {
                library,
                id: target,
            };
            if let Some(tab) = self
                .shell
                .tabs
                .iter()
                .find(|tab| {
                    tab.matches_host(host)
                        && tab
                            .snippet_terminal(cx)
                            .is_some_and(|terminal| terminal.read(cx).can_paste_snippet())
                })
                .map(|tab| tab.id)
            {
                self.run_in_snippet_tab(tab, &resolved.script, resolved.attempt, window, cx);
                first.get_or_insert(tab);
            } else if let Some(record) = self.saved_host(host).cloned()
                && let Some(tab) = self.add_profile_tab(library, &record, window, cx)
            {
                self.snippets.pending.insert(tab, resolved.clone());
                if let Some(session) = self
                    .shell
                    .tabs
                    .iter()
                    .find(|entry| entry.id == tab)
                    .and_then(|tab| tab.session())
                {
                    session.update(cx, |session, cx| session.start_if_ready(window, cx));
                }
                first.get_or_insert(tab);
            } else {
                self.error = Some(self.text(tr!("snippet_target_missing")));
            }
        }
        if let Some(tab) = first {
            self.switch_tab(Some(tab), window, cx);
        }
        cx.notify();
    }

    pub(super) fn paste_in_snippet_tab(
        &mut self,
        tab: Uuid,
        script: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = self
            .shell
            .tabs
            .iter()
            .find(|entry| entry.id == tab)
            .and_then(|entry| entry.snippet_terminal(cx));
        let pasted = terminal.is_some_and(|terminal| {
            terminal.update(cx, |terminal, cx| {
                terminal.focus.focus(window, cx);
                terminal.paste_snippet(script, cx)
            })
        });
        self.error = (!pasted).then(|| self.text(tr!("snippet_paste_unavailable")));
        cx.notify();
    }

    fn run_in_snippet_tab(
        &mut self,
        tab: Uuid,
        script: &str,
        attempt: Option<RunAttempt>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = self
            .shell
            .tabs
            .iter()
            .find(|entry| entry.id == tab)
            .and_then(|entry| entry.snippet_terminal(cx));
        if let Some(terminal) = terminal {
            let active = self.shell.active_tab == Some(tab);
            let (written, receipt) = attempt
                .map(|attempt| {
                    let (written, receipt) = oneshot::channel();
                    (written, (attempt, receipt))
                })
                .unzip();
            let sent = terminal.update(cx, |terminal, cx| {
                let sent = terminal.run_snippet(script, written, cx);
                if active && sent {
                    terminal.focus.focus(window, cx);
                }
                sent
            });
            if !sent {
                self.error = Some(self.text(tr!("snippet_terminal_busy")));
            } else if let Some((attempt, receipt)) = receipt {
                cx.spawn(async move |hosts, cx| {
                    if receipt.await.is_ok() {
                        let _ = hosts.update(cx, |hosts, cx| {
                            let clear = crate::appearance::terminal_preferences(cx)
                                .clear_snippet_inputs_on_success;
                            hosts
                                .snippets
                                .run_inputs
                                .mark_target_succeeded(attempt, clear);
                        });
                    }
                })
                .detach();
            }
        } else {
            self.error = Some(self.text(tr!("snippet_select_target")));
        }
        cx.notify();
    }

    pub(in crate::hosts) fn run_pending_snippet(
        &mut self,
        tab: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(resolved) = self.snippets.pending.remove(&tab) else {
            return false;
        };
        self.run_in_snippet_tab(tab, &resolved.script, resolved.attempt, window, cx);
        true
    }
}

fn needs_command_preview(script: &str) -> bool {
    script.trim_end_matches(['\r', '\n']).contains(['\r', '\n'])
}
