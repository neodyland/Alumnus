use super::*;
use crate::appearance::Appearance;

impl Session {
    pub(super) fn close_button(&self, cx: &Context<Self>) -> Button {
        Button::new("close-session-view")
            .label(self.text(tr!("close")))
            .h(px(crate::ui::FIELD_HEIGHT))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Close)))
    }

    pub(super) fn connection_flow(
        &self,
        window: &Window,
        cx: &Context<Self>,
        shell_fill: Option<f32>,
    ) -> impl IntoElement {
        let completed = shell_fill.is_some();
        let export_fill = self.key_export_completed().map(|started| {
            if cx.reduce_motion() {
                return 1.0;
            }
            let fill =
                (started.elapsed().as_secs_f32() / SHELL_PROGRESS_DURATION.as_secs_f32()).min(1.0);
            if fill < 1.0 {
                window.request_animation_frame();
            }
            ease_out_cubic(fill)
        });
        let authenticating = self.is_authenticating();
        let progress = match self.phase {
            Phase::Username(_) => ProgressState::Username {
                chained: !self.jumps.is_empty(),
            },
            Phase::Connected => ProgressState::Shell(shell_fill.or(export_fill).unwrap_or(1.0)),
            Phase::Closed(_) => ProgressState::Stopped,
            _ => ProgressState::Connecting {
                waiting: matches!(self.phase, Phase::Connecting) || authenticating,
            },
        };
        let show_logs = !completed && !self.history.is_empty();
        let mut content = div().flex().flex_col().gap_4();
        if let Some(notice) = &self.notice {
            content = content.child(div().text_color(ERROR.rgb()).child(notice.clone()));
        }
        content = content.child(match &self.phase {
            Phase::Username(input) => self.username_step(input, cx).into_any_element(),
            Phase::Choose(choice) if !authenticating => {
                self.authentication_methods(choice, cx).into_any_element()
            }
            Phase::Verify(key, _) => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .text_size(px(crate::ui::TEXT_LG))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.text(tr!("host_key_title"))),
                )
                .child(self.text(tr!(
                    "host_key_unknown",
                    host = self.active_target().host.as_str()
                )))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().text_color(MUTED.rgb()).child(self.text(tr!(
                            "host_key_fingerprint",
                            algorithm = key.algorithm.as_str()
                        ))))
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded(px(ui::CONTROL_RADIUS))
                                .bg(CONTROL.rgb())
                                .text_size(px(crate::ui::TEXT_SM))
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(key.fingerprint.clone()),
                        ),
                )
                .child(
                    div()
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("host_key_check"))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .mt_2()
                        .child(self.close_button(cx))
                        .child(
                            Button::new("trust-host")
                                .label(self.text(tr!("host_key_trust")))
                                .primary()
                                .h(px(crate::ui::FIELD_HEIGHT))
                                .on_click(cx.listener(|this, _, _, cx| this.verify(true, cx))),
                        ),
                )
                .into_any_element(),
            Phase::ConfirmAdministratorKeyExport(_) => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.text(tr!("key_export_admin_title"))),
                )
                .child(self.text(tr!(
                    "key_export_admin_warning",
                    host = self.active_target().host.as_str()
                )))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(self.close_button(cx))
                        .child(
                            Button::new("confirm-admin-key-export")
                                .label(self.text(tr!("key_export_admin_confirm")))
                                .primary()
                                .h(px(ui::FIELD_HEIGHT))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if matches!(this.phase, Phase::ConfirmAdministratorKeyExport(_))
                                        && let Phase::ConfirmAdministratorKeyExport(answer) =
                                            std::mem::replace(&mut this.phase, Phase::Connecting)
                                    {
                                        let _ = answer.send(true);
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .into_any_element(),
            Phase::Credential(credential) => {
                self.credential_prompt(credential, cx).into_any_element()
            }
            Phase::Ready | Phase::Connecting | Phase::Authenticating | Phase::Choose(_) => div()
                .flex()
                .flex_col()
                .gap_4()
                .when(
                    matches!(self.phase, Phase::Ready | Phase::Connecting),
                    |body| body.child(div().text_color(MUTED.rgb()).child(self.status())),
                )
                .child(div().flex().child(self.close_button(cx)))
                .into_any_element(),
            Phase::Closed(result) => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .text_color((if result.is_err() { ERROR } else { MUTED }).rgb())
                        .child(self.status()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(self.close_button(cx))
                        .child(
                            Button::new("retry-connection")
                                .label(self.text(tr!("retry")))
                                .h(px(crate::ui::FIELD_HEIGHT))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.connect(window, cx)),
                                ),
                        ),
                )
                .into_any_element(),
            Phase::Connected if export_fill == Some(1.0) => {
                let result = div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(ui::SUCCESS.rgb())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(ui::icon(IconName::CircleCheck, 20.))
                    .child(self.text(tr!("key_export_done")));
                if cx.reduce_motion() {
                    result.into_any_element()
                } else {
                    result
                        .with_animation(
                            "key-export-success",
                            Animation::new(Duration::from_millis(180)).with_easing(ease_out_cubic),
                            |result, progress| {
                                result.opacity(progress).mt(px(6.) * (1.0 - progress))
                            },
                        )
                        .into_any_element()
                }
            }
            Phase::Connected => div().into_any_element(),
        });

        let panel = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(420.))
            .max_w_full()
            .px_3()
            .pt(px(if self.jumps.is_empty() { 90. } else { 60. }))
            .pb_6()
            .gap_6()
            .child(self.connection_header(show_logs.then(|| {
                Button::new("toggle-connection-log")
                    .label(if self.show_log {
                        self.text(tr!("hide_logs"))
                    } else {
                        self.text(tr!("show_logs"))
                    })
                    .h(px(crate::ui::FIELD_HEIGHT))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_log = !this.show_log;
                        cx.notify();
                    }))
            })))
            .child(self.progress.render(progress, window, cx.reduce_motion()))
            .child(content)
            .when(!completed && self.library.is_none(), |panel| {
                panel.child(Appearance::save_connected_hosts_switch(
                    &self.font_settings,
                    cx,
                ))
            })
            .when(show_logs && self.show_log, |panel| {
                panel.child(self.connection_log())
            });
        div()
            .id("connection-progress")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(!completed, |screen| {
                ui::vertical_scroll(screen, &self.screen_scroll)
            })
            .items_center()
            .bg(CHROME.rgb())
            .child(if completed || cx.reduce_motion() {
                panel.into_any_element()
            } else {
                panel
                    .with_animation(
                        "connection-entry",
                        Animation::new(Duration::from_millis(150))
                            .with_easing(gpui::ease_out_quint()),
                        |panel, progress| {
                            panel
                                .relative()
                                .top(px(8.) * (1.0 - progress))
                                .opacity(progress)
                        },
                    )
                    .into_any_element()
            })
    }

    pub(super) fn connection_header(&self, action: Option<Button>) -> Div {
        let target = self.active_target();
        let address = self.text(tr!(
            "ssh_endpoint",
            host = target.host.as_str(),
            port = target.port.to_string(),
        ));
        let title = if self.jumps.is_empty() {
            self.name.clone()
        } else {
            let name = self
                .jumps
                .get(self.active_hop)
                .map_or(self.name.as_str(), |hop| hop.name.as_str());
            self.text(tr!(
                "connection_chain_header",
                step = (self.active_hop + 1) as u64,
                total = (self.jumps.len() + 1) as u64,
                host = name,
            ))
        };
        div()
            .when(!self.jumps.is_empty(), |header| header.px_2())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(ui::host_icon(40., false))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .id("connection-step-title")
                                    .role(gpui::Role::Label)
                                    .aria_value(title.clone())
                                    .w_full()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(px(crate::ui::TEXT_SM))
                                    .text_color(MUTED.rgb())
                                    .child(address),
                            ),
                    )
                    .children(action),
            )
    }

    pub(super) fn authentication_methods(
        &self,
        choice: &AuthChoice,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let keychain = self.keychain.read(cx);
        let busy = self.auth_work.is_some();
        let public_key = choice.selected == MethodKind::PublicKey;
        let methods = [
            (
                MethodKind::Password,
                "password-tab",
                self.text(tr!("password")),
            ),
            (
                MethodKind::PublicKey,
                "public-key-tab",
                self.text(tr!("public_key_tab")),
            ),
            (
                MethodKind::KeyboardInteractive,
                "interactive-tab",
                self.text(tr!("interactive_tab")),
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_4()
            .when(choice.more_required, |body| {
                body.child(
                    div()
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("authentication_more_required"))),
                )
            })
            .when(choice.methods.len() > 1, |body| {
                let available = methods
                    .into_iter()
                    .filter(|(method, _, _)| choice.methods.contains(method));
                let selected = available
                    .clone()
                    .position(|(method, _, _)| method == choice.selected)
                    .unwrap_or_default();
                let buttons = available
                    .map(|(method, id, label)| {
                        Button::new(id)
                            .label(label)
                            .when(method == MethodKind::KeyboardInteractive, |button| {
                                button.accessibility_label(self.text(tr!("interactive")))
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_method(method, window, cx)
                            }))
                    })
                    .collect();
                body.child(ui::segments(
                    "session-authentication-method",
                    buttons,
                    selected,
                    cx,
                ))
            })
            .when(
                matches!(
                    choice.selected,
                    MethodKind::Password | MethodKind::KeyboardInteractive
                ),
                |body| {
                    body.child(div().text_color(MUTED.rgb()).child(self.text(tr!(
                        "authenticate_as",
                        username = self.active_target().username.as_str()
                    ))))
                },
            )
            .when(choice.selected == MethodKind::Password, |body| {
                body.child(self.password_form(choice, busy, cx))
            })
            .when(public_key, |body| {
                body.child(self.key_choices(choice, busy, cx))
            })
            .children(self.authentication_identity_picker(choice, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.close_button(cx))
                    .child(div().flex_1())
                    .when(public_key, |actions| {
                        actions.child(
                            Button::new("add-authentication-key")
                                .label(self.text(tr!("add_authentication_key")))
                                .h(px(crate::ui::FIELD_HEIGHT))
                                .disabled(busy)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::AddKey))),
                        )
                    })
                    .child(
                        Button::new("continue-authentication")
                            .label(self.text(tr!("submit_authentication")))
                            .primary()
                            .h(px(crate::ui::FIELD_HEIGHT))
                            .loading(busy)
                            .disabled(busy || !choice.can_continue(keychain, cx))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.continue_authentication(window, cx)
                            })),
                    ),
            )
    }

    pub(super) fn password_form(&self, choice: &AuthChoice, busy: bool, cx: &Context<Self>) -> Div {
        let label = self.text(tr!("password"));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label.clone())
                    .children(choice.password.as_ref().map(|(input, _)| {
                        Input::new(input)
                            .aria_label(label)
                            .mask_toggle()
                            .h(px(crate::ui::FIELD_HEIGHT))
                            .disabled(busy)
                    })),
            )
            .when(choice.password_key.is_some(), |body| {
                body.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_2()
                        .child(
                            Switch::new("remember-password")
                                .label(self.text(tr!("save_password")))
                                .checked(choice.remember)
                                .disabled(busy)
                                .on_change(cx.listener(|this, &checked: &bool, _, cx| {
                                    if let Phase::Choose(choice) = &mut this.phase {
                                        choice.remember = checked;
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new("saved-password")
                                .label(self.text(tr!("use_saved_password")))
                                .ghost()
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.request_saved_password(window, cx)
                                })),
                        ),
                )
            })
    }

    pub(super) fn key_choices(&self, choice: &AuthChoice, busy: bool, cx: &Context<Self>) -> Div {
        let entries = self.keychain.read(cx).entries();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(choice.agent.is_some(), |list| {
                list.child(
                    Button::new("list-ssh-agent")
                        .ghost()
                        .label(self.text(tr!("ssh_agent_list")))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.list_agent_keys(cx))),
                )
            })
            .when_some(choice.agent_keys.as_ref(), |list, keys| {
                list.children(
                    keys.labels()
                        .enumerate()
                        .map(|(index, (label, fingerprint))| {
                            let selected =
                                matches!(choice.key, Some(KeyChoice::Agent(i)) if i == index);
                            key_card(
                                ("ssh-agent-key", index),
                                format!("ssh-agent · {}", ui::visible_text(&label, false)),
                                fingerprint.clone(),
                                selected,
                            )
                            .tooltip(fingerprint)
                            .disabled(busy)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Phase::Choose(choice) = &mut this.phase {
                                        choice.key = Some(KeyChoice::Agent(index));
                                        cx.notify();
                                    }
                                },
                            ))
                        }),
                )
            })
            .children(entries.iter().map(|key| {
                let id = key.id;
                let selected =
                    matches!(choice.key, Some(KeyChoice::Saved(current)) if current == id);
                key_card(
                    SharedString::from(format!("auth-key-{id}")),
                    key.label.clone(),
                    self.text(tr!("key_type_value", algorithm = key.algorithm_label())),
                    selected,
                )
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Phase::Choose(choice) = &mut this.phase {
                        choice.key = Some(KeyChoice::Saved(id));
                        cx.notify();
                    }
                }))
            }))
            .children(match &choice.key {
                Some(KeyChoice::File(path)) => Some(key_card(
                    "auth-key-file",
                    path.file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                    self.text(tr!("private_key")),
                    true,
                )),
                _ => None,
            })
            .child(
                div().flex().child(
                    Button::new("private-key-file")
                        .label(self.text(tr!("import_key_file")))
                        .ghost()
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| this.choose_key(window, cx))),
                ),
            )
    }

    pub(super) fn credential_prompt(
        &self,
        credential: &Credential,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let remote = matches!(credential.answer, super::super::Answer::Interactive(_));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .text_color((if remote { crate::ui::ERROR } else { MUTED }).rgb())
                    .child(if remote {
                        self.text(tr!(
                            "ssh_remote_prompt",
                            host = self.active_target().host.as_str()
                        ))
                    } else {
                        self.text(tr!("ssh_local_key_prompt"))
                    }),
            )
            .when(!credential.name.is_empty(), |body| {
                body.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(credential.name.clone()),
                )
            })
            .when(!credential.instructions.is_empty(), |body| {
                body.child(credential.instructions.clone())
            })
            .children(
                credential
                    .fields
                    .iter()
                    .map(|(label, input)| ui::field(label.clone(), input)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(self.close_button(cx))
                    .child(
                        Button::new("send-credentials")
                            .label(if remote {
                                self.text(tr!("ssh_send_to_server"))
                            } else {
                                self.text(tr!("ssh_unlock_local_key"))
                            })
                            .primary()
                            .h(px(crate::ui::FIELD_HEIGHT))
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                    ),
            )
    }

    pub(super) fn log_entries(&self, id: &'static str) -> Stateful<Div> {
        ui::vertical_scroll(div().id(id), &self.log_scroll)
            .flex()
            .flex_col()
            .gap_2()
            .max_h(px(208.))
            .pr_2()
    }

    pub(super) fn connection_log(&self) -> impl IntoElement {
        div()
            .id("connection-log-card")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .p_3()
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .bg(CONTROL.rgb())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.text(tr!("connection_log"))),
            )
            .child(
                self.log_entries("connection-log-entries")
                    .children(self.history.iter().map(|status| {
                        div()
                            .flex_shrink_0()
                            .text_color(MUTED.rgb())
                            .child(status.clone())
                    })),
            )
    }

    pub(crate) fn display_terminal(&self) -> Option<&Entity<crate::terminal::Terminal>> {
        if self.connection_failure().is_some() {
            return None;
        }
        self.reconnect_terminal()
            .or_else(|| self.snippet_terminal().filter(|_| self.reached_shell()))
    }

    pub(crate) fn panel_content(&self, cx: &Context<Self>) -> AnyElement {
        crate::terminal::appearance::appearance_rail_body(&self.appearance_scroll)
            .child(if self.show_log {
                self.connection_log().into_any_element()
            } else {
                self.appearance_panel(cx).into_any_element()
            })
            .into_any_element()
    }

    pub(super) fn terminal_screen(
        &self,
        terminal: &Entity<crate::terminal::Terminal>,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let connected = matches!(self.phase, Phase::Connected);
        let theme = self.appearance.colors();
        let reconnect = self.reconnect_dialog(window, cx);
        div()
            .id("terminal-screen")
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(rgb(theme.background))
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.reconnect_state().is_some()
                    && matches!(this.phase, Phase::Closed(_))
                    && event.keystroke.key == "enter"
                    && !event.keystroke.modifiers.modified()
                {
                    this.reconnect_now(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .when(!connected && reconnect.is_none(), |body| {
                        body.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_3()
                                .py_2()
                                .bg(CHROME.rgb())
                                .text_color(MUTED.rgb())
                                .child(self.status())
                                .child(
                                    Button::new("reconnect-closed-terminal")
                                        .secondary()
                                        .h(px(26.))
                                        .label(self.text(tr!("reconnect")))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.reconnect_now(window, cx);
                                        })),
                                ),
                        )
                    })
                    .children(self.notice.as_ref().map(|notice| {
                        div()
                            .px_3()
                            .py_2()
                            .bg(CHROME.rgb())
                            .text_color(ERROR.rgb())
                            .child(notice.clone())
                    }))
                    .children(self.startup_approval(cx))
                    .child(div().flex_1().min_h_0().child(terminal.clone())),
            )
            .when_some(
                self.shell_transition()
                    .filter(|_| connected && !cx.reduce_motion()),
                |body, transition| {
                    let elapsed = Instant::now()
                        .duration_since(transition.started)
                        .saturating_sub(transition.wait_for_progress);
                    let fill =
                        (elapsed.as_secs_f32() / SHELL_PROGRESS_DURATION.as_secs_f32()).min(1.0);
                    let fade = (elapsed
                        .saturating_sub(SHELL_PROGRESS_DURATION)
                        .as_secs_f32()
                        / SHELL_FADE_DURATION.as_secs_f32())
                    .min(1.0);
                    if fade < 1.0 {
                        window.request_animation_frame();
                    }
                    body.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .child(self.connection_flow(window, cx, Some(ease_out_cubic(fill))))
                            .opacity(1.0 - fade),
                    )
                },
            )
            .children(reconnect)
    }
}

fn key_card(
    id: impl Into<gpui::ElementId>,
    label: String,
    summary: String,
    selected: bool,
) -> Button {
    ui::record_card(Button::new(id), selected)
        .w_full()
        .selected(selected)
        .accessibility_label(label.clone())
        .child(ui::record_card_content(IconName::Key, label, Some(summary)))
}

impl Render for Session {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(error) = self.connection_failure() {
            return self.failure_screen(error, window, cx).into_any_element();
        }

        if let Some(terminal) = self.display_terminal() {
            self.terminal_screen(terminal, window, cx)
                .into_any_element()
        } else {
            self.connection_flow(window, cx, None).into_any_element()
        }
    }
}
