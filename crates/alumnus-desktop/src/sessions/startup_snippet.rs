use std::time::Duration;

use alumnus_client_core::{snippet::SnippetTemplate, ssh::startup_snippet::Approval};
use gpui::{Div, FontWeight, Role, ScrollHandle, Task, Window, div, prelude::*, px};
use gpui_component::{
    ActiveTheme as _, Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
};
use uuid::Uuid;

use super::{Phase, Session};
use crate::{tr, ui};

pub(crate) struct StartupSnippet {
    pub id: Uuid,
    pub label: String,
    pub template: SnippetTemplate,
}

struct Request {
    id: Uuid,
    label: String,
    script: String,
    approval: Approval,
}

#[derive(Default)]
pub(super) struct StartupState {
    request: Option<Request>,
    pending_input: Option<(StartupSnippet, String)>,
    input_prompt: Option<(Uuid, ui::snippet_prompt::SnippetPrompt)>,
    task: Option<Task<()>>,
    scroll: ScrollHandle,
}

impl Session {
    pub(crate) fn prepare_startup_snippet(
        &mut self,
        snippet: Option<StartupSnippet>,
        host_fingerprint: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.shell().is_none() || !matches!(self.phase, Phase::Connected) {
            return;
        }
        let Some(snippet) = snippet.filter(|_| self.profile.is_some()) else {
            self.notice = Some(self.text(tr!("startup_snippet_missing")));
            cx.notify();
            return;
        };
        if snippet.template.inputs().is_empty() {
            self.prepare_startup_script(
                snippet.id,
                snippet.label,
                snippet.template.into_script(),
                host_fingerprint,
                window,
                cx,
            );
        } else if let Some(shell) = self.shell_mut() {
            shell.startup.pending_input = Some((snippet, host_fingerprint.to_owned()));
            self.schedule_startup_prompt(window, cx);
        }
    }

    pub(super) fn schedule_startup_prompt(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.active
            || !self.shell().is_some_and(|shell| {
                shell.startup.pending_input.is_some() && shell.startup.task.is_none()
            })
        {
            return;
        }
        let clock = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |session, cx| {
            loop {
                let waiting = session
                    .update_in(cx, |session, window, cx| {
                        if session.active && window.has_active_dialog(cx) {
                            return true;
                        }
                        if let Some(shell) = session.shell_mut() {
                            shell.startup.task = None;
                        }
                        if session.active {
                            session.open_startup_prompt(window, cx);
                        }
                        false
                    })
                    .unwrap_or(false);
                if !waiting {
                    break;
                }
                clock.timer(Duration::from_millis(100)).await;
            }
        });
        if let Some(shell) = self.shell_mut() {
            shell.startup.task = Some(task);
        }
    }

    fn open_startup_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell_mut() else {
            return;
        };
        let Some((snippet, fingerprint)) = shell.startup.pending_input.take() else {
            return;
        };
        let prompt = Uuid::new_v4();
        let session = cx.weak_entity();
        let handle = ui::snippet_prompt::prompt_for_values(
            window,
            cx,
            self.messages.clone(),
            ui::snippet_prompt::SnippetPromptOptions {
                title: self.text(tr!(
                    "startup_snippet_input_prompt",
                    host = self.target.host.as_str()
                )),
                action_label: self.text(tr!("startup_snippet_input_continue")),
                template: snippet.template.into(),
                initial_values: Vec::new(),
                on_clear: None,
            },
            move |submission, window, cx| {
                let _ = session.update(cx, |session, cx| {
                    if matches!(session.phase, Phase::Connected)
                        && let Some(shell) = session.shell_mut()
                        && shell
                            .startup
                            .input_prompt
                            .as_ref()
                            .is_some_and(|(id, _)| *id == prompt)
                    {
                        shell.startup.input_prompt = None;
                        session.prepare_startup_script(
                            snippet.id,
                            snippet.label,
                            submission.script,
                            &fingerprint,
                            window,
                            cx,
                        );
                    }
                });
            },
        );
        if let Some(shell) = self.shell_mut() {
            shell.startup.input_prompt = handle.map(|handle| (prompt, handle));
        }
    }

    pub(crate) fn cancel_startup_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(shell) = self.shell_mut()
            && let Some((_, prompt)) = shell.startup.input_prompt.take()
        {
            prompt.cancel(window, cx);
        }
    }

    fn prepare_startup_script(
        &mut self,
        id: Uuid,
        label: String,
        script: String,
        host_fingerprint: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((scope, profile)) = self.profile.as_ref() else {
            return;
        };
        let approval = Approval::new(scope, *profile, &self.target, host_fingerprint, id, &script);
        let request = Request {
            id,
            approval: approval.clone(),
            label,
            script,
        };
        let check = self.runtime.spawn_blocking(move || approval.is_approved());
        let task = cx.spawn_in(window, async move |this, cx| {
            let approved = matches!(check.await, Ok(Ok(true)));
            let _ = this.update_in(cx, |this, _, cx| {
                let connected = matches!(this.phase, Phase::Connected);
                let Some(shell) = this.shell_mut() else {
                    return;
                };
                shell.startup.task = None;
                if !connected {
                    return;
                }
                if approved {
                    this.run_startup(&request, cx);
                } else {
                    shell.startup.request = Some(request);
                }
                cx.notify();
            });
        });
        if let Some(shell) = self.shell_mut() {
            shell.startup.task = Some(task);
        }
    }

    fn approve_startup(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(startup) = self.shell().map(|shell| &shell.startup) else {
            return;
        };
        let Some(request) = &startup.request else {
            return;
        };
        if startup.task.is_some() || !matches!(self.phase, Phase::Connected) {
            return;
        }
        let approval = request.approval.clone();
        let store = self.store.clone();
        let connection = self.cloud_connection;
        let remember = self
            .runtime
            .spawn(async move { approval.remember(&store, connection).await });
        let task = cx.spawn_in(window, async move |this, cx| {
            let saved = matches!(remember.await, Ok(Ok(())));
            let _ = this.update_in(cx, |this, window, cx| {
                let connected = matches!(this.phase, Phase::Connected);
                let Some(shell) = this.shell_mut() else {
                    return;
                };
                shell.startup.task = None;
                if !connected {
                    return;
                }
                if saved {
                    if let Some(request) = shell.startup.request.take() {
                        this.notice = None;
                        this.run_startup(&request, cx);
                        if this.active {
                            this.focus_current(window, cx);
                        }
                    }
                } else {
                    this.notice = Some(this.text(tr!("startup_snippet_approval_failed")));
                }
                cx.notify();
            });
        });
        if let Some(shell) = self.shell_mut() {
            shell.startup.task = Some(task);
        }
        cx.notify();
    }

    fn run_startup(&mut self, request: &Request, cx: &mut Context<Self>) {
        let sent = self.snippet_terminal().is_some_and(|terminal| {
            terminal.update(cx, |terminal, cx| {
                terminal.run_startup_snippet(&request.script, cx)
            })
        });
        if sent {
            self.record_startup(request.id, cx);
        } else {
            self.notice = Some(self.text(tr!("startup_snippet_not_run")));
        }
    }

    pub(super) fn startup_approval(&self, cx: &Context<Self>) -> Option<Div> {
        let shell = self.shell()?;
        if shell.transition.is_some() && !cx.reduce_motion() {
            return None;
        }
        let request = shell.startup.request.as_ref()?;
        let saving = shell.startup.task.is_some();
        let port = self.target.port.to_string();
        let endpoint = self.text(tr!(
            "connection_endpoint",
            username = self.target.username.as_str(),
            host = self.target.host.as_str(),
            port = port.as_str()
        ));
        let preview = ui::visible_text(&request.script.replace("\r\n", "\n"), true);
        Some(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap_2()
                .bg(ui::CHROME.rgb())
                .px_3()
                .py_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(self.text(tr!(
                    "startup_snippet_approval_title",
                    snippet = ui::visible_text(&request.label, false)
                ))))
                .child(div().text_color(ui::MUTED.rgb()).child(self.text(tr!(
                    "startup_snippet_approval_body",
                    endpoint = endpoint.as_str()
                ))))
                .child(
                    ui::vertical_scroll(div().id("startup-snippet-preview"), &shell.startup.scroll)
                        .role(Role::Label)
                        .aria_value(preview.clone())
                        .min_h_0()
                        .max_h(px(112.))
                        .bg(ui::CONTROL.rgb())
                        .rounded(px(ui::CONTROL_RADIUS))
                        .p_2()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(px(ui::TEXT_SM))
                        .child(preview),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("allow-startup-snippet")
                                .primary()
                                .disabled(saving)
                                .label(self.text(tr!("startup_snippet_allow")))
                                .on_click(cx.listener(|session, _, window, cx| {
                                    session.approve_startup(window, cx);
                                })),
                        )
                        .child(
                            Button::new("skip-startup-snippet")
                                .ghost()
                                .disabled(saving)
                                .label(self.text(tr!("startup_snippet_skip")))
                                .on_click(cx.listener(|session, _, window, cx| {
                                    if let Some(shell) = session.shell_mut() {
                                        shell.startup.request = None;
                                    }
                                    session.notice = None;
                                    session.focus_current(window, cx);
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }
}
