use std::time::{Duration, Instant};

use alumnus_client_core::ssh::{self, AuthNotice, Event, MethodKind};
use gpui::{AppContext as _, Context, Window};
use gpui_component::{WindowExt as _, input::InputState};

use crate::tr;

use super::{
    Answer, Credential, Phase, SHELL_FADE_DURATION, SHELL_PROGRESS_DURATION, Session, SessionEvent,
    connection::ShellTransition,
    mode::{ExportPhase, SessionMode},
    progress::Stage,
};

impl Session {
    pub(super) fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        self.phase = match event {
            Event::HopStarted(index) => {
                self.active_hop = index;
                self.show_auth_identities = false;
                self.identity_search
                    .update(cx, |input, cx| input.set_value("", window, cx));
                if index > 0 {
                    self.progress.advance(Stage::Host);
                }
                self.configured = self.jumps.get(index).map_or_else(
                    || self.destination_credentials.clone(),
                    |hop| hop.configured.clone(),
                );
                self.last_method = None;
                self.notice = None;
                self.history.push(self.text(tr!(
                    "connection_chain_step",
                    host = self.active_target().host.as_str(),
                    step = (index + 1) as u64,
                    total = (self.jumps.len() + 1) as u64,
                )));
                Phase::Connecting
            }
            Event::HopAuthenticated(key) => {
                self.save_authenticated_credentials(Some(key.fingerprint), cx);
                self.history.push(self.text(tr!(
                    "connection_jump_authenticated",
                    host = self.active_target().host.as_str()
                )));
                Phase::Connecting
            }
            Event::ResolvingAddress => {
                self.history.push(self.text(tr!(
                    "connection_resolving_address",
                    host = self.active_target().host.as_str(),
                )));
                return;
            }
            Event::OpeningTransport => {
                self.history
                    .push(self.text(tr!("connection_opening_transport")));
                return;
            }
            Event::OpeningProxy(endpoint) => {
                self.history.push(self.text(tr!(
                    "connecting_through_proxy",
                    endpoint = endpoint.as_str()
                )));
                return;
            }
            Event::ConfirmHost { key, answer } => {
                // Core reports a changed key as an error, so only a new key reaches this answer.
                if let Some(trust) = self.probe_host_key_answer() {
                    let _ = answer.send(trust);
                    return;
                }
                self.progress.advance(Stage::Verify);
                Phase::Verify(key, answer)
            }
            Event::Authenticate {
                methods,
                host_key,
                notice,
                agent,
                answer,
            } => {
                self.progress.authenticate();
                let more_required = matches!(notice, Some(AuthNotice::MoreRequired));
                self.usage.finish_factor(more_required);
                if matches!(notice, Some(AuthNotice::CredentialsHostChanged))
                    && let Some(team) = self.team_credentials.get_mut(&self.active_hop)
                {
                    team.authentication = None;
                }
                if !more_required {
                    self.pin_after_connect = None;
                    self.pending_key = None;
                    if self.last_method == Some(MethodKind::Password) {
                        self.pending_password = None;
                    }
                }
                self.notice = match notice {
                    Some(AuthNotice::Rejected) => Some(self.text(tr!("authentication_failed"))),
                    Some(AuthNotice::AgentUnavailable) => {
                        Some(self.text(tr!("ssh_agent_sign_failed")))
                    }
                    Some(AuthNotice::KeyUnavailable) => Some(self.text(tr!("private_key_error"))),
                    Some(AuthNotice::SecurityKeyUnavailable) => {
                        Some(if cfg!(target_os = "macos") {
                            self.text(tr!("touch_id_auth_failed"))
                        } else {
                            self.text(tr!("security_key_auth_failed"))
                        })
                    }
                    Some(AuthNotice::CredentialsHostChanged) => {
                        Some(self.text(tr!("credentials_host_changed")))
                    }
                    Some(AuthNotice::MoreRequired) | None => None,
                };
                if let Some(notice) = &self.notice {
                    self.history.push(notice.clone());
                }
                if more_required {
                    self.history
                        .push(self.text(tr!("authentication_more_required")));
                }
                if methods.is_empty() {
                    self.progress.fail();
                    Phase::Closed(Err(ssh::Error::UnsupportedAuthentication))
                } else {
                    let mut choice =
                        self.auth_choice(methods, host_key, answer, more_required, window, cx);
                    choice.agent = agent;
                    Phase::Choose(choice)
                }
            }
            Event::AuthenticationContinues(method) => {
                self.usage.finish_factor(true);
                self.last_method = Some(method);
                self.notice = None;
                self.history
                    .push(self.text(tr!("authentication_more_required")));
                Phase::Authenticating
            }
            Event::KeyPassphrase { label, answer } => self.secret_prompt(
                self.text(tr!("key_passphrase")),
                Some(label),
                answer,
                window,
                cx,
            ),
            Event::KeyboardInteractive {
                name,
                instructions,
                prompts,
                answer,
            } => {
                let fields = prompts
                    .into_iter()
                    .map(|prompt| {
                        let field = cx.new(|cx| InputState::new(window, cx).masked(!prompt.echo));
                        (prompt.prompt, field)
                    })
                    .collect();
                Phase::Credential(Credential {
                    name,
                    instructions,
                    fields,
                    answer: Answer::Interactive(answer),
                    _submit: None,
                })
            }
            Event::Connected { host_fingerprint } => {
                tracing::info!("SSH shell opened");
                self.recording.connected();
                self.notice = None;
                self.configured = None;
                self.identities.clear();
                let animate = self.active && !cx.reduce_motion();
                let started = Instant::now();
                let wait_for_progress = self.progress.remaining_animation(started);
                let Some(shell) = self.shell_mut() else {
                    return;
                };
                let reconnected = shell.reconnect.take().is_some();
                shell.reached_shell = true;
                if animate && !reconnected {
                    let clock = cx.background_executor().clone();
                    shell.transition = Some(ShellTransition {
                        started,
                        wait_for_progress,
                        _clear: cx.spawn(async move |this, cx| {
                            clock
                                .timer(
                                    wait_for_progress
                                        + SHELL_PROGRESS_DURATION
                                        + SHELL_FADE_DURATION
                                        + Duration::from_millis(32),
                                )
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                if let Some(shell) = this.shell_mut() {
                                    shell.transition = None;
                                }
                                cx.notify();
                            });
                        }),
                    });
                }
                self.save_authenticated_credentials(None, cx);
                if let Some(terminal) = self.snippet_terminal() {
                    terminal.update(cx, |terminal, cx| terminal.set_connected(true, cx));
                }
                cx.emit(SessionEvent::ShellOpened { host_fingerprint });
                Phase::Connected
            }
            Event::AgentForwardingUnavailable(issue) => {
                let message = match issue {
                    ssh::AgentForwardingIssue::Preference => tr!("agent_forwarding_load_failed"),
                    ssh::AgentForwardingIssue::LocalAgent => {
                        tr!("agent_forwarding_agent_unavailable")
                    }
                    ssh::AgentForwardingIssue::ServerRejected => {
                        tr!("agent_forwarding_server_rejected")
                    }
                    ssh::AgentForwardingIssue::Mosh => {
                        tr!("mosh_agent_unavailable")
                    }
                };
                tracing::warn!(?issue, "SSH agent forwarding unavailable");
                self.history.push(self.text(message));
                return;
            }
            Event::EnvironmentRejected(names) => {
                let names = names.join(", ");
                let message = self.text(tr!("environment_rejected", names = names.as_str()));
                self.history.push(message.clone());
                self.notice = Some(message);
                return;
            }
            Event::StartingMosh => {
                self.history.push(self.text(tr!("mosh_starting")));
                return;
            }
            Event::SftpReady {
                connection,
                host_fingerprint,
            } => {
                let SessionMode::Sftp(remote) = &mut self.mode else {
                    return;
                };
                *remote = Some((connection, host_fingerprint.clone()));
                self.progress.advance(Stage::Shell);
                self.save_authenticated_credentials(Some(host_fingerprint), cx);
                Phase::Connected
            }
            Event::ForwardingReady { host_fingerprint } => {
                self.progress.advance(Stage::Shell);
                self.save_authenticated_credentials(Some(host_fingerprint), cx);
                Phase::Connected
            }
            Event::AutomationFinished {
                result,
                host_fingerprint,
            } => {
                if let SessionMode::Automation { output, .. } = &mut self.mode {
                    *output = Some(result);
                    self.save_authenticated_credentials(Some(host_fingerprint), cx);
                }
                Phase::Connected
            }
            Event::KeyExportStarted => {
                let SessionMode::KeyExport { phase, .. } = &mut self.mode else {
                    return;
                };
                *phase = ExportPhase::Running;
                self.notice = None;
                Phase::Connecting
            }
            Event::ConfirmAdministratorKeyExport { answer } => {
                if !self.is_key_export() {
                    return;
                }
                Phase::ConfirmAdministratorKeyExport(answer)
            }
            Event::KeyExported { host_fingerprint } => {
                let SessionMode::KeyExport { phase, .. } = &mut self.mode else {
                    return;
                };
                *phase = ExportPhase::Completed(Instant::now());
                self.save_authenticated_credentials(Some(host_fingerprint), cx);
                cx.emit(SessionEvent::KeyExported);
                Phase::Connected
            }
            Event::PlatformDetected => {
                cx.emit(SessionEvent::PlatformDetected);
                return;
            }
            Event::Probed { platform } => {
                if let SessionMode::Probe { reached, .. } = &mut self.mode {
                    *reached = Some(platform);
                }
                return;
            }
            Event::Output(_) => return,
            Event::Closed(_) if self.key_export_completed().is_some() => {
                self.cancellation.take();
                return;
            }
            Event::Closed(result) => {
                if result.is_err() {
                    self.progress.fail();
                }
                self.cancel_startup_prompt(window, cx);
                self.reset_connection_state(cx);
                self.retry_after_close(&result, window, cx);
                Phase::Closed(result)
            }
        };
        if matches!(self.phase, Phase::Closed(_)) {
            self.recording.finish(Some(self.status()));
        }
        self.try_configured(window, cx);
        let status = match &self.phase {
            Phase::Closed(Err(error)) => self.failure_reason(error),
            _ => self.status(),
        };
        match &self.phase {
            Phase::Closed(Err(ssh::Error::Cancelled)) => tracing::info!("SSH connection cancelled"),
            Phase::Closed(Err(_)) => {
                tracing::warn!(hop = self.active_hop + 1, reason = %status, "SSH connection failed");
            }
            Phase::Closed(Ok(exit_status)) => {
                tracing::info!(?exit_status, "SSH connection closed");
            }
            _ => {}
        }
        if self.history.last() != Some(&status) {
            self.history.push(status);
        }
        if self.active && (!matches!(self.phase, Phase::Closed(_)) || !window.has_active_dialog(cx))
        {
            self.focus_current(window, cx);
        }
    }
}
