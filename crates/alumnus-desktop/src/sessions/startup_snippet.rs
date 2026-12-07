use alumnus_client_core::ssh::startup_snippet::Approval;
use gpui::{Div, FontWeight, Role, ScrollHandle, Task, Window, div, prelude::*, px};
use gpui_component::{
    ActiveTheme as _, Disableable as _,
    button::{Button, ButtonVariants as _},
};
use uuid::Uuid;

use super::{Phase, Session};
use crate::{tr, ui};

pub(crate) struct StartupSnippet {
    pub id: Uuid,
    pub label: String,
    pub script: String,
}

struct Request {
    snippet: StartupSnippet,
    approval: Approval,
}

#[derive(Default)]
pub(super) struct StartupState {
    request: Option<Request>,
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
        let (Some(snippet), Some((scope, profile))) = (snippet, self.profile.as_ref()) else {
            self.notice = Some(self.text(tr!("startup_snippet_missing")));
            cx.notify();
            return;
        };
        let approval = Approval::new(
            scope,
            *profile,
            &self.target,
            host_fingerprint,
            snippet.id,
            &snippet.script,
        );
        let request = Request {
            approval: approval.clone(),
            snippet,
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
                    this.run_startup(&request.snippet.script, cx);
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
                        this.run_startup(&request.snippet.script, cx);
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

    fn run_startup(&mut self, script: &str, cx: &mut Context<Self>) {
        let sent = self.snippet_terminal().is_some_and(|terminal| {
            terminal.update(cx, |terminal, cx| terminal.run_startup_snippet(script, cx))
        });
        if !sent {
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
        let preview = ui::visible_text(&request.snippet.script.replace("\r\n", "\n"), true);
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
                    snippet = ui::visible_text(&request.snippet.label, false)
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
