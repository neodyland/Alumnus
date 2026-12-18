use alumnus_client_core::ssh;
use alumnus_sync_protocol::Forwarding;
use gpui::{Context, Entity, Window};
use std::{sync::Arc, time::Instant};

use super::{
    Phase, Session, connection::ShellTransition, reconnect::Reconnect,
    startup_snippet::StartupState,
};
use crate::terminal::Terminal;

pub(super) enum SessionMode {
    Shell(Box<ShellSession>),
    Sftp(Option<(Arc<ssh::sftp::Remote>, String)>),
    Automation {
        operation: ssh::automation::Operation,
        output: Option<ssh::automation::Output>,
    },
    Forwarding(uuid::Uuid, Forwarding),
    KeyExport {
        config: ssh::key_export::KeyExport,
        phase: ExportPhase,
    },
    Probe {
        trust_new_host_keys: bool,
        reached: Option<Option<ssh::RemotePlatform>>,
    },
}

#[derive(Default)]
pub(super) struct ShellSession {
    pub(super) mosh: bool,
    pub(super) shared: bool,
    pub(super) terminal: Option<Entity<Terminal>>,
    pub(super) reconnect: Option<Reconnect>,
    pub(super) reached_shell: bool,
    pub(super) transition: Option<ShellTransition>,
    pub(super) startup: StartupState,
}

pub(super) enum ExportPhase {
    Waiting,
    Running,
    Completed(Instant),
}

impl Session {
    pub(crate) fn can_share_pty(&self) -> bool {
        matches!(self.phase, Phase::Connected)
            && self
                .shell()
                .is_some_and(|s| !s.mosh && s.terminal.is_some())
    }

    pub(crate) fn share_pty(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Some(shell) = self.shell_mut() {
            shell.shared = enabled;
            if let Some(terminal) = &shell.terminal {
                terminal.update(cx, |term, cx| term.share_pty(enabled, cx));
            }
        }
    }

    pub(super) fn shell(&self) -> Option<&ShellSession> {
        match &self.mode {
            SessionMode::Shell(shell) => Some(shell),
            _ => None,
        }
    }

    pub(super) fn shell_mut(&mut self) -> Option<&mut ShellSession> {
        match &mut self.mode {
            SessionMode::Shell(shell) => Some(shell),
            _ => None,
        }
    }

    pub(super) fn reached_shell(&self) -> bool {
        self.shell().is_some_and(|shell| shell.reached_shell)
    }

    pub(super) fn shell_transition(&self) -> Option<&ShellTransition> {
        self.shell()?.transition.as_ref()
    }

    pub(crate) fn use_automation(&mut self, operation: ssh::automation::Operation) {
        self.mode = SessionMode::Automation {
            operation,
            output: None,
        };
        self.active = false;
    }

    pub(crate) fn automation_result(&mut self) -> Option<Result<ssh::automation::Output, String>> {
        if let SessionMode::Automation { output, .. } = &mut self.mode
            && let Some(output) = output.take()
        {
            return Some(Ok(output));
        }
        matches!(self.phase, Phase::Closed(_)).then(|| Err(self.status()))
    }

    pub(crate) fn use_sftp(&mut self) {
        self.mode = SessionMode::Sftp(None);
    }

    pub(crate) fn use_forwarding(&mut self, id: uuid::Uuid, forwarding: Forwarding) {
        self.mode = SessionMode::Forwarding(id, forwarding);
    }

    pub(crate) fn use_key_export(&mut self, export: ssh::key_export::KeyExport) {
        self.mode = SessionMode::KeyExport {
            config: export,
            phase: ExportPhase::Waiting,
        };
    }

    pub(crate) fn use_probe(&mut self, trust_new_host_keys: bool) {
        self.mode = SessionMode::Probe {
            trust_new_host_keys,
            reached: None,
        };
        // A probe is never shown, so it must not take focus from the window.
        self.active = false;
    }

    pub(super) fn probe_host_key_answer(&self) -> Option<bool> {
        match self.mode {
            SessionMode::Probe {
                trust_new_host_keys,
                ..
            } => Some(trust_new_host_keys),
            _ => None,
        }
    }

    /// The probe result once the connection finished or stopped at a step that needs the user.
    pub(crate) fn probe_outcome(&self) -> Option<ssh::probe::Outcome> {
        use ssh::probe::Outcome;
        let SessionMode::Probe { reached, .. } = &self.mode else {
            return None;
        };
        if let Some(platform) = reached {
            return Some(Outcome::Reached(*platform));
        }
        match &self.phase {
            Phase::Closed(Err(error)) => Some(self.probe_route_outcome(Outcome::from_error(error))),
            Phase::Closed(Ok(_)) => Some(Outcome::Failed),
            Phase::Username(_) | Phase::Credential(_) => Some(Outcome::NeedsSignIn),
            Phase::Choose(_) if self.auth_work.is_none() => Some(Outcome::NeedsSignIn),
            _ => None,
        }
    }

    /// The outcome of a probe that ran out of time.
    pub(crate) fn probe_timeout_outcome(&self) -> ssh::probe::Outcome {
        self.probe_route_outcome(ssh::probe::Outcome::Unreachable)
    }

    fn probe_route_outcome(&self, outcome: ssh::probe::Outcome) -> ssh::probe::Outcome {
        if self.active_hop < self.jumps.len() {
            outcome.on_jump_host()
        } else {
            outcome
        }
    }

    pub(super) fn is_key_export(&self) -> bool {
        matches!(self.mode, SessionMode::KeyExport { .. })
    }

    pub(super) fn key_export_running(&self) -> bool {
        matches!(
            self.mode,
            SessionMode::KeyExport {
                phase: ExportPhase::Running,
                ..
            }
        )
    }

    pub(super) fn key_export_completed(&self) -> Option<Instant> {
        match self.mode {
            SessionMode::KeyExport {
                phase: ExportPhase::Completed(started),
                ..
            } => Some(started),
            _ => None,
        }
    }

    pub(crate) fn forwarding_active(&self) -> bool {
        matches!(self.mode, SessionMode::Forwarding(..)) && matches!(self.phase, Phase::Connected)
    }

    pub(crate) fn forwarding_closed(&self) -> bool {
        matches!(self.mode, SessionMode::Forwarding(..)) && matches!(self.phase, Phase::Closed(_))
    }

    pub(crate) fn sftp_remote(&self) -> Option<&(Arc<ssh::sftp::Remote>, String)> {
        match &self.mode {
            SessionMode::Sftp(remote) => remote.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn sftp_disconnected(&self) -> bool {
        matches!(self.mode, SessionMode::Sftp(_)) && matches!(self.phase, Phase::Closed(_))
    }

    pub(crate) fn retry_sftp(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.sftp_disconnected() {
            self.connect(window, cx);
        }
    }
}
