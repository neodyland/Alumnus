use std::{
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use alumnus_client_core::{
    cloud::TeamCredentialAccess,
    ssh::{
        self, Authentication, Command, Event, MethodKind, Target, compatibility::LegacyRsaHostKey,
    },
    store::{HostKey, Store},
};
use alumnus_sync_protocol::{
    BackspaceMode, EnvironmentVariable, TerminalEncoding, TerminalSettings,
};
use gpui::{Entity, EventEmitter, Subscription, Task, Window, prelude::*};
use gpui_component::input::{InputEvent, InputState};
use mf2::{Message, native::NativeI18n};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
};
use tokio_util::sync::DropGuard;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    appearance::{Appearance, terminal_preferences},
    credentials::ProfileCredentials,
    keychain::Keychain,
    terminal::{START_SIZE, Terminal, TerminalAppearance},
    tr,
};

use super::{
    mode::{ExportPhase, SessionMode, ShellSession},
    progress::{ConnectionProgress, Stage},
    proxy::ProxyProfile,
    startup_snippet::StartupState,
    team_credentials::TeamSessionCredentials,
};

pub(crate) struct ConnectionPlan {
    pub name: String,
    pub target: Target,
    pub proxy: Option<ProxyProfile>,
    pub hops: Result<Vec<SessionHop>, Uuid>,
    pub backspace: BackspaceMode,
    pub terminal: TerminalSettings,
}

pub(crate) struct SessionServices {
    pub runtime: Handle,
    pub ssh: ssh::Sessions,
    pub store: Store,
    pub messages: Rc<NativeI18n>,
    pub appearance: Entity<Appearance>,
    pub keychain: Entity<Keychain>,
}

pub struct Session {
    pub(super) screen_scroll: gpui::ScrollHandle,
    pub(super) log_scroll: gpui::ScrollHandle,
    pub(super) appearance_scroll: gpui::ScrollHandle,
    pub(super) profile: Option<(String, Uuid)>,
    pub(super) library: Option<crate::hosts::Library>,
    pub(super) usage: super::usage::AuthUsage,
    pub(super) cloud_connection: Option<Uuid>,
    pub(super) configured: Option<ConfiguredCredentials>,
    pub(super) destination_credentials: Option<ConfiguredCredentials>,
    pub(super) team_credentials: HashMap<usize, TeamSessionCredentials>,
    pub(super) pin_after_connect: Option<(String, ProfileCredentials)>,
    pub(super) name: String,
    pub(super) target: Target,
    proxy: Option<ProxyProfile>,
    pub(super) jumps: Vec<SessionHop>,
    pub(super) missing_jump: bool,
    pub(super) active_hop: usize,
    pub(super) backspace: BackspaceMode,
    environment: Vec<EnvironmentVariable>,
    pub(super) mode: SessionMode,
    pub(super) encoding: TerminalEncoding,
    pub(super) runtime: Handle,
    pub(super) ssh: ssh::Sessions,
    pub(super) store: Store,
    pub(super) messages: Rc<NativeI18n>,
    pub(super) font_settings: Entity<Appearance>,
    pub(super) keychain: Entity<Keychain>,
    pub(super) _keychain_observer: Subscription,
    pub(super) auth_work: Option<AuthWork>,
    pub(super) last_method: Option<MethodKind>,
    pub(super) phase: Phase,
    pub(super) progress: ConnectionProgress,
    pub(super) cancellation: Option<DropGuard>,
    pub(super) task: Option<Task<()>>,
    pub(super) copy_feedback: Option<Task<()>>,
    pub(super) compatibility: Option<crate::ui::ssh_compatibility::Editor>,
    pub(super) active: bool,
    pub(super) pending_password: Option<(String, Zeroizing<String>)>,
    /// The saved key chosen at the login prompt, with the credentials id of the host it signs in
    /// to. Saved as that host's key once the login succeeds.
    pub(super) pending_key: Option<(String, Uuid)>,
    pub(super) notice: Option<String>,
    pub(super) _username_enter: Option<Subscription>,
    pub(super) identity_search: Entity<InputState>,
    pub(super) identity_scroll: gpui::ScrollHandle,
    pub(super) identities: HashMap<usize, Uuid>,
    pub(super) show_auth_identities: bool,
    _identity_search_updates: Subscription,
    pub(super) show_log: bool,
    pub(super) history: Vec<String>,
    pub(super) recording: crate::session_logs::Recording,
    pub(super) appearance: TerminalAppearance,
    pub(super) show_font_settings: bool,
}

pub(crate) struct SessionHop {
    pub name: String,
    pub target: Target,
    pub proxy: Option<ProxyProfile>,
    pub profile: Option<(String, Uuid)>,
    pub configured: Option<ConfiguredCredentials>,
}

#[derive(Clone)]
pub(crate) struct ConfiguredCredentials {
    pub identity: Option<crate::library_usage::Item>,
    pub association: String,
    pub team: Option<TeamCredentialAccess>,
    pub host: Option<ProfileCredentials>,
    pub inherited: Option<ProfileCredentials>,
    pub prefer_group: bool,
    pub ambiguous_identity: bool,
}

pub enum SessionEvent {
    Close,
    EditHost,
    AddKey,
    ShellOpened { host_fingerprint: String },
    ConnectionEnded,
    PlatformDetected,
    KeyExported,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionTabStatus {
    Idle,
    AwaitingInput,
    Connecting,
    Failed,
}

impl EventEmitter<SessionEvent> for Session {}

pub(super) const SHELL_PROGRESS_DURATION: Duration = Duration::from_millis(340);
pub(super) const SHELL_FADE_DURATION: Duration = Duration::from_millis(180);

pub(super) struct ShellTransition {
    pub(super) started: Instant,
    pub(super) wait_for_progress: Duration,
    pub(super) _clear: Task<()>,
}

pub(super) enum Phase {
    Username(Entity<InputState>),
    Ready,
    Choose(AuthChoice),
    Connecting,
    Authenticating,
    Verify(HostKey, oneshot::Sender<bool>),
    ConfirmAdministratorKeyExport(oneshot::Sender<bool>),
    Credential(Credential),
    Connected,
    Closed(Result<Option<u32>, ssh::Error>),
}

pub(super) enum AuthWork {
    PickingFile { _task: Task<()> },
    ListingAgent { _task: Task<()> },
    Submitting { _task: Task<()> },
}

pub(super) struct AuthChoice {
    pub(super) methods: Vec<MethodKind>,
    pub(super) selected: MethodKind,
    pub(super) answer: oneshot::Sender<Authentication>,
    pub(super) password: Option<(Entity<InputState>, Subscription)>,
    pub(super) password_key: Option<String>,
    pub(super) remember: bool,
    pub(super) key: Option<KeyChoice>,
    pub(super) agent: Option<ssh::agent::Request>,
    pub(super) agent_keys: Option<ssh::agent::Identities>,
    pub(super) more_required: bool,
}

pub(super) enum KeyChoice {
    Agent(usize),
    Saved(Uuid),
    File(PathBuf),
}

impl AuthChoice {
    pub(super) fn can_continue(&self, keychain: &Keychain, cx: &gpui::App) -> bool {
        match self.selected {
            MethodKind::Password => self
                .password
                .as_ref()
                .is_some_and(|(input, _)| !input.read(cx).value().is_empty()),
            MethodKind::PublicKey => match &self.key {
                Some(KeyChoice::Saved(id)) => keychain.entries().iter().any(|key| key.id == *id),
                Some(KeyChoice::Agent(_)) => self.agent_keys.is_some(),
                Some(KeyChoice::File(_)) => true,
                None => false,
            },
            MethodKind::KeyboardInteractive => true,
            _ => false,
        }
    }
}

pub(super) struct Credential {
    pub(super) name: String,
    pub(super) instructions: String,
    pub(super) fields: Vec<(String, Entity<InputState>)>,
    pub(super) answer: Answer,
    pub(super) _submit: Option<Subscription>,
}

pub(super) enum Answer {
    Secret(oneshot::Sender<Zeroizing<String>>),
    Interactive(oneshot::Sender<Zeroizing<Vec<String>>>),
}

impl Session {
    pub(crate) fn cloud_connection(&self) -> Option<Uuid> {
        self.cloud_connection
    }

    pub(crate) fn new(
        plan: ConnectionPlan,
        services: SessionServices,
        profile: Option<(String, Uuid)>,
        library: Option<crate::hosts::Library>,
        configured: Option<ConfiguredCredentials>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ConnectionPlan {
            name,
            target,
            proxy,
            hops: jumps,
            backspace,
            terminal,
        } = plan;
        let SessionServices {
            runtime,
            ssh,
            store,
            messages,
            appearance: font_settings,
            keychain,
        } = services;
        let missing_jump = jumps.is_err();
        let jumps = jumps.unwrap_or_default();
        let checks_shared_credentials = configured
            .as_ref()
            .is_some_and(|value| value.team.is_some())
            || jumps.iter().any(|hop| {
                hop.configured
                    .as_ref()
                    .is_some_and(|value| value.team.is_some())
            });
        let active_hop = jumps
            .iter()
            .position(|hop| hop.target.username.is_empty())
            .unwrap_or(jumps.len());
        let (phase, username_enter) = if !missing_jump
            && !checks_shared_credentials
            && (active_hop < jumps.len() || target.username.is_empty())
        {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder(messages.format(&tr!("username")))
            });
            let enter = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_username(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            });
            (Phase::Username(input), Some(enter))
        } else {
            (Phase::Ready, None)
        };
        let keychain_observer = cx.observe(&keychain, |_, _, cx| cx.notify());
        let identity_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(messages.format(&tr!("search_identities")))
        });
        let identity_scroll = gpui::ScrollHandle::new();
        let identity_search_updates = cx.observe(&identity_search, |this, _, cx| {
            this.identity_scroll.set_offset(gpui::Point::default());
            cx.notify();
        });
        let preferences = terminal_preferences(cx);
        Self {
            screen_scroll: gpui::ScrollHandle::new(),
            log_scroll: gpui::ScrollHandle::new(),
            appearance_scroll: gpui::ScrollHandle::new(),
            profile,
            cloud_connection: library.and_then(crate::hosts::Library::connection),
            library,
            usage: Default::default(),
            configured: None,
            destination_credentials: configured,
            team_credentials: HashMap::new(),
            pin_after_connect: None,
            name,
            target,
            proxy,
            jumps,
            missing_jump,
            active_hop,
            backspace,
            environment: terminal.environment,
            mode: SessionMode::Shell(Box::new(ShellSession {
                mosh: terminal.mosh.unwrap_or_default(),
                ..ShellSession::default()
            })),
            encoding: if terminal.mosh.unwrap_or_default() {
                TerminalEncoding::Utf8
            } else {
                terminal.encoding.unwrap_or_default()
            },
            runtime,
            ssh,
            store,
            messages,
            font_settings,
            keychain,
            _keychain_observer: keychain_observer,
            auth_work: None,
            last_method: None,
            phase,
            progress: ConnectionProgress::default(),
            cancellation: None,
            task: None,
            copy_feedback: None,
            compatibility: None,
            active: true,
            pending_password: None,
            pending_key: None,
            notice: None,
            _username_enter: username_enter,
            identity_search,
            identity_scroll,
            identities: HashMap::new(),
            show_auth_identities: false,
            _identity_search_updates: identity_search_updates,
            show_log: false,
            history: Vec::new(),
            recording: Default::default(),
            appearance: TerminalAppearance {
                theme: terminal.theme.unwrap_or(preferences.theme),
                font_size: preferences.font_size,
            },
            show_font_settings: false,
        }
    }

    pub(super) fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    pub(crate) fn target(&self) -> &Target {
        &self.target
    }

    pub(super) fn active_target(&self) -> &Target {
        self.jumps
            .get(self.active_hop)
            .map_or(&self.target, |hop| &hop.target)
    }

    pub(super) fn legacy_rsa_host_key(
        &self,
        profile: Option<&(String, Uuid)>,
        target: &Target,
    ) -> Option<LegacyRsaHostKey> {
        profile.map(|(scope, id)| LegacyRsaHostKey::new(scope, *id, target, self.cloud_connection))
    }

    pub fn activate(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if active {
            self.start_if_ready(window, cx);
            self.focus_current(window, cx);
            self.schedule_startup_prompt(window, cx);
        }
    }

    pub fn start_if_ready(&mut self, window: &Window, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Ready) {
            self.connect(window, cx);
        }
    }

    pub(super) fn focus_current(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.phase {
            Phase::Connected | Phase::Closed(_) => {
                if let Some(terminal) = self.display_terminal() {
                    let focus = terminal.read(cx).preferred_focus(cx);
                    focus.focus(window, cx);
                }
            }
            Phase::Credential(credential) => {
                if let Some((_, input)) = credential.fields.first() {
                    cx.focus_view(input, window);
                }
            }
            Phase::Username(input) => cx.focus_view(input, window),
            Phase::Choose(choice)
                if choice.selected == MethodKind::Password && !self.is_authenticating() =>
            {
                if let Some((input, _)) = &choice.password {
                    cx.focus_view(input, window);
                }
            }
            _ => {}
        }
    }

    pub(super) fn submit_username(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Username(input) = &self.phase else {
            return;
        };
        let input = input.clone();
        let username = input.read(cx).value();
        let username = username.trim();
        if !alumnus_sync_protocol::valid_text(username, 255) {
            self.notice = Some(self.text(tr!("username_invalid")));
        } else {
            self.notice = None;
            if self.identities.get(&self.active_hop).is_some_and(|id| {
                self.keychain
                    .read(cx)
                    .connection_identity(self.cloud_connection, *id, None)
                    .is_none_or(|(selected, _)| selected != username)
            }) {
                self.identities.remove(&self.active_hop);
            }
            self.identity_search
                .update(cx, |input, cx| input.set_value("", window, cx));
            if let Some(hop) = self.jumps.get_mut(self.active_hop) {
                hop.target.username = username.to_owned();
            } else {
                self.target.username = username.to_owned();
            }
            self.active_hop = self
                .jumps
                .iter()
                .position(|hop| hop.target.username.is_empty())
                .unwrap_or(self.jumps.len());
            if self.active_target().username.is_empty() {
                input.update(cx, |input, cx| input.set_value("", window, cx));
                cx.focus_view(&input, window);
            } else {
                self._username_enter = None;
                window.blur(cx);
                self.connect_ready(window, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn snippet_terminal(&self) -> Option<&Entity<Terminal>> {
        self.shell()?.terminal.as_ref()
    }

    pub(crate) fn shows_connection_log(&self) -> bool {
        self.show_log
    }

    pub(crate) fn show_connection_log(&mut self, open: bool, cx: &mut Context<Self>) {
        self.show_log = open;
        cx.notify();
    }

    pub(super) fn is_authenticating(&self) -> bool {
        matches!(self.phase, Phase::Authenticating)
            || matches!(
                (&self.phase, &self.auth_work),
                (Phase::Choose(_), Some(AuthWork::Submitting { .. }))
            )
    }

    pub(super) fn set_appearance(
        &mut self,
        appearance: TerminalAppearance,
        cx: &mut Context<Self>,
    ) {
        self.appearance = appearance;
        if let Some(terminal) = self.snippet_terminal() {
            terminal.update(cx, |terminal, cx| terminal.set_appearance(appearance, cx));
        }
        if let Some(reconnect) = self.reconnect_state()
            && self.snippet_terminal() != Some(&reconnect.terminal)
        {
            reconnect
                .terminal
                .update(cx, |terminal, cx| terminal.set_appearance(appearance, cx));
        }
        cx.notify();
    }

    pub(crate) fn compatibility_saving(&self, cx: &gpui::App) -> bool {
        self.compatibility
            .as_ref()
            .is_some_and(|settings| settings.saving(cx))
    }

    pub(super) fn connect(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.compatibility_saving(cx) {
            return;
        }
        self.compatibility = None;
        if !self.prepare_team_credentials(window, cx) {
            self.connect_ready(window, cx);
        }
    }

    pub(super) fn connect_ready(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(shell) = self.shell() {
            let protocol = if shell.mosh { "Mosh" } else { "SSH" };
            let target = &self.target;
            let endpoint = if target.host.contains(':') {
                format!("[{}]:{}", target.host, target.port)
            } else {
                format!("{}:{}", target.host, target.port)
            };
            let address = format!("{}@{endpoint}", target.username);
            let label = if self.name == target.host || self.name.is_empty() {
                address
            } else {
                format!("{} · {address}", self.name)
            };
            self.recording = crate::session_logs::Recording::start(protocol, label, cx);
        }
        self.progress = ConnectionProgress::default();
        if let SessionMode::KeyExport { phase, .. } = &mut self.mode {
            self.progress.set_destination(Stage::KeyExport);
            *phase = ExportPhase::Waiting;
        }
        self.show_auth_identities = false;
        if self.missing_jump {
            tracing::warn!("SSH connection could not start because a jump host is missing");
            self.progress.fail();
            self.phase = Phase::Closed(Err(ssh::Error::MissingJumpHost));
            self.recording.finish(Some(self.status()));
            cx.emit(SessionEvent::ConnectionEnded);
            cx.notify();
            return;
        }
        self.notice = None;
        self.copy_feedback = None;
        self.history.clear();
        self.log_scroll.set_offset(gpui::Point::default());
        if let Some(shell) = self.shell_mut() {
            shell.reached_shell = false;
            shell.transition = None;
        }
        self.last_method = None;
        self.usage = Default::default();
        self.active_hop = 0;
        tracing::info!(jump_hosts = self.jumps.len(), "Starting SSH connection");
        self.configured = self
            .destination_credentials
            .clone()
            .filter(|_| self.jumps.is_empty());
        self.phase = Phase::Connecting;
        self.history.push(self.text(tr!(
            "connection_attempt_started",
            host = self.target.host.as_str(),
            port = self.target.port.to_string(),
        )));
        let proxies = self
            .jumps
            .iter()
            .map(|hop| hop.proxy.clone())
            .chain(std::iter::once(self.proxy.clone()))
            .collect();
        self.load_proxies(proxies, window, cx);
        cx.notify();
    }

    pub(super) fn start_ssh(
        &mut self,
        proxies: Vec<Option<ssh::proxy::Proxy>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let mosh = if self.shell().is_some_and(|shell| shell.mosh) {
            match crate::terminal::mosh::launcher() {
                Ok(launch) => Some(launch),
                Err(error) => {
                    self.progress.fail();
                    self.reset_connection_state(cx);
                    self.phase = Phase::Closed(Err(error.into()));
                    let status = self.status();
                    self.recording.finish(Some(status.clone()));
                    tracing::warn!(reason = %status, "Mosh connection could not start");
                    self.history.push(status);
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let (sender, mut receiver, cancellation) = {
            let _runtime = self.runtime.enter();
            self.ssh.spawn_hops(
                self.store.clone(),
                self.jumps
                    .iter()
                    .map(|hop| (&hop.target, hop.profile.as_ref()))
                    .chain(std::iter::once((&self.target, self.profile.as_ref())))
                    .zip(proxies)
                    .map(|((target, profile), proxy)| ssh::RouteHop {
                        target: target.clone(),
                        proxy,
                        legacy_rsa_host_key: self.legacy_rsa_host_key(profile, target),
                    })
                    .collect(),
                ssh::PtyOptions {
                    size: START_SIZE,
                    backspace: self.backspace,
                    terminal_type: crate::appearance::terminal_preferences(cx).emulation,
                    agent_forwarding_id: self
                        .profile
                        .as_ref()
                        .filter(|_| {
                            !matches!(self.mode, SessionMode::Automation { .. })
                                && !self.shell().is_some_and(|shell| shell.shared)
                                && self
                                    .team_credentials
                                    .get(&self.jumps.len())
                                    .is_none_or(TeamSessionCredentials::permits_agent_forwarding)
                        })
                        .map(|(scope, id)| {
                            ssh::agent_forwarding::preference_id(scope, *id, &self.target)
                        }),
                    environment: self.environment.clone(),
                    mosh,
                    sftp: matches!(self.mode, SessionMode::Sftp(_)),
                    forwarding: match &self.mode {
                        SessionMode::Forwarding(_, rule) => Some(rule.clone()),
                        _ => None,
                    },
                    key_export: match &self.mode {
                        SessionMode::KeyExport { config, .. } => Some(config.clone()),
                        _ => None,
                    },
                    automation: match &self.mode {
                        SessionMode::Automation { operation, .. } => Some(operation.clone()),
                        _ => None,
                    },
                    probe: matches!(self.mode, SessionMode::Probe { .. }),
                },
            )
        };
        self.cancellation = Some(cancellation);
        if let SessionMode::Shell(shell) = &mut self.mode {
            shell.terminal = Some(cx.new(|cx| {
                let mut terminal = Terminal::new(
                    sender.clone(),
                    &self.messages,
                    self.appearance,
                    self.backspace,
                    self.encoding,
                    cx,
                );
                if shell.shared {
                    terminal.share_pty(true, cx);
                }
                terminal
            }));
        }
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let mut batch = Vec::with_capacity(32);
            while let Some(event) = receiver.recv().await {
                batch.push(event);
                while batch.len() < 32 {
                    match receiver.try_recv() {
                        Ok(event) => batch.push(event),
                        Err(_) => break,
                    }
                }
                let has_backlog = batch.len() == 32 && !receiver.is_empty();
                let mut responses = Vec::new();
                let update = cx.update(|window, cx| {
                    this.update(cx, |this, cx| {
                        let mut state_changed = false;
                        for event in batch.drain(..) {
                            if let Event::Output(bytes) = event {
                                if let Some(terminal) = this.snippet_terminal().cloned() {
                                    terminal.update(cx, |terminal, cx| {
                                        state_changed |= terminal.receive(
                                            &bytes,
                                            &mut responses,
                                            Some(&mut this.recording),
                                            window,
                                            cx,
                                        );
                                        cx.notify();
                                    });
                                }
                            } else {
                                state_changed = true;
                                this.handle(event, window, cx);
                            }
                        }
                        if state_changed {
                            cx.notify();
                        }
                    })
                });
                if !matches!(update, Ok(Ok(()))) {
                    break;
                }
                if !responses.is_empty() {
                    // Terminal queries are best effort when the connection is backlogged.
                    if matches!(
                        sender.try_send(Command::Input(responses)),
                        Err(mpsc::error::TrySendError::Full(_))
                    ) {
                        tracing::debug!(
                            "Dropped terminal query replies while the SSH send queue was full"
                        );
                    }
                }
                if has_backlog {
                    cx.background_executor()
                        .timer(Duration::from_millis(1))
                        .await;
                }
            }
        }));
    }

    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.recording.finish(None);
        if !matches!(
            self.phase,
            Phase::Closed(_) | Phase::Ready | Phase::Username(_)
        ) {
            tracing::info!("SSH connection closed by the user");
        }
        if let Some(shell) = self.shell_mut()
            && let Some(reconnect) = shell.reconnect.take()
        {
            shell.terminal = Some(reconnect.terminal);
            shell.reached_shell = true;
        }
        self.task.take();
        self.reset_connection_state(cx);
        self.phase = Phase::Closed(Ok(None));
        self.history.push(self.status());
        cx.notify();
    }

    pub(super) fn reset_connection_state(&mut self, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::ConnectionEnded);
        if let Some(shell) = self.shell_mut() {
            shell.startup = StartupState::default();
            shell.transition = None;
        }
        self.cancellation.take();
        if let SessionMode::Sftp(remote) = &mut self.mode {
            *remote = None;
        }
        self.auth_work.take();
        self.notice = None;
        self.pending_password = None;
        self.pending_key = None;
        self.pin_after_connect = None;
        self.identities.clear();
        for credentials in self.team_credentials.values_mut() {
            credentials.authentication.take();
        }
        if let Some(terminal) = self.snippet_terminal() {
            terminal.update(cx, |terminal, cx| terminal.set_connected(false, cx));
        }
    }
}
