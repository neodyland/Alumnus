use super::run_inputs::RunAttempt;
use crate::ui::{
    self,
    confirmation_dialog::{Confirmation, confirm_action_with_detail},
};
use alumnus_client_core::snippet::SnippetTemplate;
use alumnus_client_core::ssh::Target;
use gpui::{App, Context, Entity, EntityId};
use gpui::{ScrollHandle, Window, div, prelude::*, px};
use gpui_component::{ActiveTheme as _, WindowExt as _};
use std::rc::Rc;
use tokio::sync::oneshot;

use super::{Document, EntityKind, Hosts, Library, RecentHost, Terminal, Uuid};
use crate::tr;

// Prompts, confirmations and opening an SSH connection can all outlive a sync.
struct SnippetPlan {
    library: Library,
    document: Document,
    terminal: Option<(Uuid, EntityId)>,
    hosts: Vec<(RecentHost, Target)>,
}

impl SnippetPlan {
    fn prepare(
        hosts: &mut Hosts,
        library: Library,
        document: &Document,
        action: SnippetAction,
        cx: &mut Context<Hosts>,
    ) -> Option<Self> {
        let Document::Snippet { targets, .. } = document else {
            return None;
        };
        if !hosts.current_snippet(library, document, cx) {
            hosts.snippet_changed(cx);
            return None;
        }
        let mut destinations = Vec::new();
        let terminal = match action {
            SnippetAction::Run(Some(id)) | SnippetAction::Paste(id) => {
                let Some(terminal) = hosts.snippet_terminal_for(id, cx) else {
                    hosts.snippet_changed(cx);
                    return None;
                };
                if matches!(action, SnippetAction::Run(_)) && !terminal.read(cx).can_run_snippet() {
                    hosts.error = Some(hosts.text(tr!("snippet_terminal_busy")));
                    cx.notify();
                    return None;
                }
                Some((id, terminal.entity_id()))
            }
            SnippetAction::Run(None) => {
                for &id in targets {
                    let host = RecentHost { library, id };
                    let Some(target) = hosts.saved_target(host) else {
                        hosts.error = Some(hosts.text(tr!("snippet_target_missing")));
                        cx.notify();
                        return None;
                    };
                    destinations.push((host, target));
                }
                None
            }
            SnippetAction::Copy => None,
        };
        Some(Self {
            library,
            document: document.clone(),
            terminal,
            hosts: destinations,
        })
    }

    fn check(&self, hosts: &mut Hosts, cx: &mut Context<Hosts>) -> bool {
        let current = hosts.current_snippet(self.library, &self.document, cx)
            && self.terminal.is_none_or(|(id, expected)| {
                hosts
                    .snippet_terminal_for(id, cx)
                    .is_some_and(|terminal| terminal.entity_id() == expected)
            })
            && self.hosts.iter().all(|(host, expected)| {
                hosts
                    .saved_target(*host)
                    .is_some_and(|current| same_login(expected, &current))
            });
        if !current {
            hosts.snippet_changed(cx);
        }
        current
    }
}

fn same_login(expected: &Target, current: &Target) -> bool {
    expected.username == current.username && expected.matches_endpoint(&current.host, current.port)
}

impl Hosts {
    fn snippet_terminal_for(&self, id: Uuid, cx: &App) -> Option<Entity<Terminal>> {
        self.shell
            .tabs
            .iter()
            .find(|entry| entry.id == id)?
            .snippet_terminal(cx)
    }

    fn current_snippet(&self, library: Library, document: &Document, cx: &App) -> bool {
        if !self.cloud.can_read(library) {
            return false;
        }
        let id = document.key().id;
        let saved = self.snippet_document(library, id, EntityKind::Snippet);
        saved == Some(document)
            || self.snippets.editor.as_ref().is_some_and(|editor| {
                self.snippets.show_editor
                    && editor.library == library
                    && editor.id == id
                    && editor.original.as_ref() == saved
                    && &editor.document(cx) == document
            })
    }

    pub(super) fn snippet_changed(&mut self, cx: &mut Context<Self>) {
        self.error = Some(self.text(tr!("snippet_changed")));
        cx.notify();
    }
}

#[derive(Clone, Copy)]
pub(super) enum SnippetAction {
    Copy,
    Paste(Uuid),
    Run(Option<Uuid>),
}

pub(super) struct ResolvedSnippet {
    plan: SnippetPlan,
    script: String,
    attempt: Option<RunAttempt>,
}

impl ResolvedSnippet {
    pub(super) fn connection(&self) -> Option<Uuid> {
        self.plan.library.connection()
    }
}

impl Hosts {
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
        let Some(plan) = SnippetPlan::prepare(self, library, document, action, cx) else {
            return;
        };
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
                crate::library_usage::record(
                    vec![library.usage_item(resolved.plan.document.key())],
                    cx,
                );
                hosts.snippets.snippet_copy = Some((
                    library,
                    id,
                    ui::copy_feedback(cx, |hosts| hosts.snippets.snippet_copy = None),
                ));
            }
            SnippetAction::Paste(tab) => {
                if hosts.paste_in_snippet_tab(tab, &resolved.script, window, cx) {
                    crate::library_usage::record(
                        vec![library.usage_item(resolved.plan.document.key())],
                        cx,
                    );
                }
            }
            SnippetAction::Run(tab) => hosts.run_resolved_snippet(resolved, tab, window, cx),
        };
        let template = SnippetTemplate::new(script.clone(), inputs);
        if template.inputs().is_empty() {
            apply(
                self,
                ResolvedSnippet {
                    plan,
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
                            if !plan.check(hosts, cx) {
                                return;
                            }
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
                                    plan,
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
        resolved: ResolvedSnippet,
        tab: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolved = Rc::new(resolved);
        let targets = &resolved.plan.hosts;
        if matches!(resolved.plan.library, Library::Team(..))
            || needs_command_preview(&resolved.script)
            || tab.is_none() && targets.len() > 1
        {
            let description = match tab {
                Some(tab) => self.snippet_tab_description(tab),
                None => self.text(tr!("snippet_confirm_targets", count = targets.len() as u64)),
            };
            let run = resolved.clone();
            self.confirm_snippet_command(
                &resolved.script,
                description,
                window,
                cx,
                move |hosts, window, cx| {
                    if run.plan.check(hosts, cx) {
                        hosts.execute_snippet(&run, tab, window, cx);
                    }
                },
            );
        } else {
            self.execute_snippet(&resolved, tab, window, cx);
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
        resolved: &Rc<ResolvedSnippet>,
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
            self.run_in_snippet_tab(tab, &resolved.script, Some(resolved), window, cx);
            return;
        }
        let targets = &resolved.plan.hosts;
        if targets.is_empty() {
            self.error = Some(self.text(tr!("snippet_select_target")));
            cx.notify();
            return;
        }
        let mut first = None;
        for (host, target) in targets {
            if let Some(tab) = self
                .shell
                .tabs
                .iter()
                .find(|tab| {
                    tab.matches_host(*host)
                        && tab.matches_endpoint(target, cx)
                        && tab
                            .snippet_terminal(cx)
                            .is_some_and(|terminal| terminal.read(cx).can_paste_snippet())
                })
                .map(|tab| tab.id)
            {
                self.run_in_snippet_tab(tab, &resolved.script, Some(resolved), window, cx);
                first.get_or_insert(tab);
            } else if let Some(record) = self.saved_host(*host).cloned()
                && let Some(tab) = self.add_profile_tab(host.library, &record, window, cx)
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
    ) -> bool {
        let terminal = self.snippet_terminal_for(tab, cx);
        let pasted = terminal.is_some_and(|terminal| {
            terminal.update(cx, |terminal, cx| {
                terminal.focus.focus(window, cx);
                terminal.paste_snippet(script, cx)
            })
        });
        self.error = (!pasted).then(|| self.text(tr!("snippet_paste_unavailable")));
        cx.notify();
        pasted
    }

    fn run_in_snippet_tab(
        &mut self,
        tab: Uuid,
        script: &str,
        resolved: Option<&ResolvedSnippet>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let terminal = self.snippet_terminal_for(tab, cx);
        if let Some(terminal) = terminal {
            let active = self.shell.active_tab == Some(tab);
            let (written, receipt) = resolved
                .map(|resolved| {
                    let (written, receipt) = oneshot::channel();
                    let item = resolved
                        .plan
                        .library
                        .usage_item(resolved.plan.document.key());
                    (written, (item, resolved.attempt, receipt))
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
            } else if let Some((item, attempt, receipt)) = receipt {
                cx.spawn(async move |hosts, cx| {
                    if receipt.await.is_ok() {
                        let _ = hosts.update(cx, |hosts, cx| {
                            crate::library_usage::record(vec![item], cx);
                            let Some(attempt) = attempt else { return };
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
        if resolved.plan.check(self, cx) {
            self.run_in_snippet_tab(tab, &resolved.script, Some(&resolved), window, cx);
        }
        true
    }
}

fn needs_command_preview(script: &str) -> bool {
    script.trim_end_matches(['\r', '\n']).contains(['\r', '\n'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_target_must_still_refer_to_the_same_login() {
        let target = Target {
            host: "example.org".into(),
            port: 22,
            username: "alice".into(),
        };
        let mut current = target.clone();
        current.host = "EXAMPLE.ORG".into();
        assert!(same_login(&target, &current));
        current.port = 2222;
        assert!(!same_login(&target, &current));
        current.port = 22;
        current.username = "bob".into();
        assert!(!same_login(&target, &current));
        current.username = "alice".into();
        current.host = "other.example.org".into();
        assert!(!same_login(&target, &current));
    }
}
