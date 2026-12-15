use crate::sessions::{ConnectionPlan, SessionServices};

use super::*;

pub(in crate::hosts) struct Tab {
    pub id: Uuid,
    pub(super) name: String,
    pub(super) title: actions::TabTitle,
    pub pane: TabPane,
    pub(super) width: strip::TabWidth,
    pub(in crate::hosts) terminal_panel: TerminalPanel,
}

pub(in crate::hosts) enum TabPane {
    Launcher(Launcher),
    SerialSetup {
        setup: Entity<SerialSetup>,
        _status_updates: Subscription,
    },
    Local {
        terminal: Entity<LocalTerminal>,
        _status_updates: Subscription,
    },
    Session {
        session: Entity<Session>,
        profile: Option<RecentHost>,
        _events: Subscription,
        _status_updates: Subscription,
    },
}

impl Tab {
    pub(super) fn label(&self, cx: &App) -> String {
        if let Some(title) = &self.title.custom {
            return title.clone();
        }
        self.default_label(cx)
    }

    pub(in crate::hosts) fn target_label(&self) -> String {
        match &self.title.custom {
            Some(title) => format!("{title} · {}", self.name),
            None => self.name.clone(),
        }
    }

    pub(super) fn matches_query(&self, label: &str, query: &str, cx: &App) -> bool {
        let matches = |value: &str| value.to_lowercase().contains(query);
        matches(label)
            || (self.title.custom.is_some() && matches(&self.name))
            || self
                .session()
                .is_some_and(|session| matches(&session.read(cx).target().host))
    }

    pub(super) fn default_label(&self, cx: &App) -> String {
        if let Some(terminal) = self.panel_terminal(cx)
            && let Some(title) = terminal.read(cx).shell_title()
            && title != self.name
        {
            return format!("{} · {title}", self.name);
        }
        self.name.clone()
    }

    pub(super) fn can_close(&self, cx: &App) -> bool {
        !self
            .session()
            .is_some_and(|session| session.read(cx).compatibility_saving(cx))
    }

    pub(super) fn is_serial(&self, cx: &App) -> bool {
        match &self.pane {
            TabPane::SerialSetup { .. } => true,
            TabPane::Local { terminal, .. } => terminal.read(cx).is_serial(),
            _ => false,
        }
    }

    pub(in crate::hosts) fn matches_host(&self, host: RecentHost) -> bool {
        matches!(&self.pane, TabPane::Session { profile: Some(profile), .. } if *profile == host)
    }

    pub(in crate::hosts) fn snippet_terminal(
        &self,
        cx: &App,
    ) -> Option<Entity<crate::terminal::Terminal>> {
        match &self.pane {
            TabPane::Launcher(_) | TabPane::SerialSetup { .. } => None,
            TabPane::Local { terminal, .. } => Some(terminal.read(cx).snippet_terminal().clone()),
            TabPane::Session { session, .. } => session.read(cx).snippet_terminal().cloned(),
        }
    }

    pub fn session(&self) -> Option<&Entity<Session>> {
        match &self.pane {
            TabPane::Session { session, .. } => Some(session),
            TabPane::Launcher(_) | TabPane::Local { .. } | TabPane::SerialSetup { .. } => None,
        }
    }

    pub(in crate::hosts) fn panel_terminal(
        &self,
        cx: &App,
    ) -> Option<Entity<crate::terminal::Terminal>> {
        match &self.pane {
            TabPane::Launcher(_) | TabPane::SerialSetup { .. } => None,
            TabPane::Local { terminal, .. } => Some(terminal.read(cx).snippet_terminal().clone()),
            TabPane::Session { session, .. } => session.read(cx).display_terminal().cloned(),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::hosts) struct RecentHost {
    pub library: Library,
    pub id: Uuid,
}

#[derive(Default)]
pub(super) struct GroupCredentials {
    pub(super) identity: Option<Uuid>,
    pub(super) preferred: bool,
}

struct ProfileSession {
    profile: Option<RecentHost>,
    plan: ConnectionPlan,
    credentials: GroupCredentials,
}

impl ProfileSession {
    fn direct(target: Target) -> Self {
        Self {
            profile: None,
            plan: ConnectionPlan {
                name: target.host.clone(),
                target,
                proxy: None,
                hops: Ok(Vec::new()),
                backspace: BackspaceMode::Default,
                terminal: TerminalSettings::default(),
            },
            credentials: GroupCredentials::default(),
        }
    }
}

impl GroupCredentials {
    pub(super) fn new(document: &Document, identity: Option<Uuid>) -> Self {
        Self {
            identity,
            preferred: identity.is_some() && document.prefers_group_credentials(),
        }
    }
}

impl Hosts {
    pub(in crate::hosts) fn active_tab(&self) -> Option<&Tab> {
        self.shell
            .tabs
            .iter()
            .find(|tab| Some(tab.id) == self.shell.active_tab)
    }

    pub(in crate::hosts) fn open_local_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preferences = self.appearance.read(cx);
        if !preferences.local_terminal_ready() {
            return;
        }
        let path = preferences.local_terminal_path();
        let terminal = cx.new(|cx| {
            LocalTerminal::new(
                Source::Shell(path),
                &self.runtime,
                Rc::clone(&self.messages),
                self.appearance.clone(),
                window,
                cx,
            )
        });
        let id = Uuid::new_v4();
        self.shell.tabs.push(Tab {
            id,
            name: self.text(tr!("local_terminal")),
            title: Default::default(),
            width: Default::default(),
            terminal_panel: TerminalPanel::default(),
            pane: TabPane::Local {
                _status_updates: cx.observe(&terminal, |_, _, cx| cx.notify()),
                terminal,
            },
        });
        self.switch_tab(Some(id), window, cx);
    }

    pub(in crate::hosts) fn open_serial_setup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = Uuid::new_v4();
        let owner = cx.weak_entity();
        let setup = cx.new(|cx| {
            SerialSetup::new(
                owner,
                id,
                Rc::clone(&self.messages),
                self.runtime.clone(),
                window,
                cx,
            )
        });
        setup.update(cx, |setup, cx| setup.refresh_ports(window, cx));
        self.shell.tabs.push(Tab {
            id,
            name: self.text(tr!("serial")),
            title: Default::default(),
            width: Default::default(),
            terminal_panel: TerminalPanel::default(),
            pane: TabPane::SerialSetup {
                _status_updates: cx.observe(&setup, |_, _, cx| cx.notify()),
                setup,
            },
        });
        self.switch_tab(Some(id), window, cx);
    }

    pub(in crate::hosts) fn finish_serial_open(
        &mut self,
        id: Uuid,
        port_name: &str,
        port: serial2_tokio::SerialPort,
        encoding: TerminalEncoding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .shell
            .tabs
            .iter()
            .position(|tab| tab.id == id && matches!(tab.pane, TabPane::SerialSetup { .. }))
        else {
            return;
        };
        let terminal = cx.new(|cx| {
            LocalTerminal::new(
                Source::Serial(port, encoding),
                &self.runtime,
                Rc::clone(&self.messages),
                self.appearance.clone(),
                window,
                cx,
            )
        });
        let name = self.text(tr!("serial_tab", port = port_name));
        let tab = &mut self.shell.tabs[index];
        tab.name = name;
        tab.pane = TabPane::Local {
            _status_updates: cx.observe(&terminal, |_, _, cx| cx.notify()),
            terminal: terminal.clone(),
        };
        if self.shell.active_tab == Some(id) {
            terminal.update(cx, |terminal, cx| terminal.focus(window, cx));
        }
        cx.notify();
    }

    pub(in crate::hosts) fn open_session(
        &mut self,
        library: Library,
        document: &Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.show_details
            && self.shell.active_tab.is_none()
            && self
                .editor
                .as_ref()
                .is_some_and(|editor| editor.library == library && editor.key == document.key())
        {
            self.connect_from_editor(window, cx);
        } else {
            self.open_profile_session(library, document, window, cx);
        }
    }

    pub(in crate::hosts) fn open_profile_session(
        &mut self,
        library: Library,
        document: &Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.add_profile_tab(library, document, window, cx) {
            self.switch_tab(Some(id), window, cx);
        }
    }

    pub(in crate::hosts) fn open_group_sessions(
        &mut self,
        library: Library,
        group: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shell.active_tab.is_some() {
            return;
        }
        let hosts: Vec<_> = self
            .group_members(library, group)
            .filter(|record| matches!(record, Document::Profile { .. }))
            .cloned()
            .collect();
        let first_index = self.shell.tabs.len();
        for host in &hosts {
            let _ = self.add_profile_tab(library, host, window, cx);
        }
        let Some(first) = self.shell.tabs.get(first_index) else {
            return;
        };
        self.switch_tab(Some(first.id), window, cx);
        for session in self.shell.tabs[first_index + 1..]
            .iter()
            .filter_map(Tab::session)
        {
            session.update(cx, |session, cx| session.start_if_ready(window, cx));
        }
    }

    pub(in crate::hosts) fn add_profile_tab(
        &mut self,
        library: Library,
        document: &Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Uuid> {
        let connection = self.profile_session(library, document, cx)?;
        self.add_session_tab(connection, self.active_launcher(), window, cx)
    }

    fn profile_session(
        &self,
        library: Library,
        document: &Document,
        cx: &App,
    ) -> Option<ProfileSession> {
        let Document::Profile {
            name,
            backspace,
            terminal,
            jump_hosts,
            ..
        } = document
        else {
            return None;
        };
        let (id, target) = self.effective_profile_target(library, document)?;
        let defaults = self.profile_group_defaults(library, document);
        let mut terminal = terminal.clone();
        terminal.inherit_group_defaults(&defaults);

        let jump_hosts = super::super::host_chain::effective_jump_hosts(
            jump_hosts.as_deref(),
            defaults.jump_hosts.as_deref(),
            Some(id),
        );
        let jumps = self.session_hops(library, id, jump_hosts, cx);
        Some(ProfileSession {
            profile: Some(RecentHost { library, id }),
            plan: ConnectionPlan {
                name: name.clone(),
                target,
                proxy: document
                    .proxy_in(self.library_documents(library))
                    .map(|(owner, settings)| self.proxy_profile(library, owner, settings.clone())),
                hops: jumps,
                backspace: backspace.or(defaults.backspace).unwrap_or_default(),
                terminal,
            },
            credentials: GroupCredentials::new(document, defaults.identity),
        })
    }

    pub(in crate::hosts) fn create_sftp_session(
        &self,
        library: Library,
        document: &Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Session>> {
        self.create_service_session(library, document, ServiceSession::Sftp, window, cx)
    }

    pub(in crate::hosts) fn create_service_session(
        &self,
        library: Library,
        document: &Document,
        service: ServiceSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Session>> {
        let ProfileSession {
            profile,
            mut plan,
            credentials,
        } = self.profile_session(library, document, cx)?;
        let profile = profile?;
        let configured = self.session_credentials(profile, &mut plan.target, credentials, cx);
        let services = self.session_services()?;
        let scope = self
            .credential_scope(library)
            .map(|scope| (scope, profile.id));
        Some(cx.new(|cx| {
            let mut session = Session::new(
                plan,
                services,
                scope,
                library.connection(),
                configured,
                window,
                cx,
            );
            match service {
                ServiceSession::Sftp => session.use_sftp(),
                ServiceSession::Forwarding(forwarding) => session.use_forwarding(forwarding),
                ServiceSession::KeyExport(export) => session.use_key_export(export),
                ServiceSession::Probe {
                    trust_new_host_keys,
                } => session.use_probe(trust_new_host_keys),
            }
            session
        }))
    }

    pub(in crate::hosts) fn open_target(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.add_session_tab(
            ProfileSession::direct(target),
            self.active_launcher(),
            window,
            cx,
        ) {
            self.switch_tab(Some(id), window, cx);
        }
    }

    fn active_launcher(&self) -> Option<Uuid> {
        self.active_tab()
            .filter(|tab| matches!(tab.pane, TabPane::Launcher(_)))
            .map(|tab| tab.id)
    }

    pub(super) fn duplicate_tab(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.shell.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        if !self.can_duplicate_tab(tab, cx) {
            return;
        }
        let connection = match &tab.pane {
            TabPane::Launcher(launcher) => {
                let query = launcher.input.read(cx).value().to_string();
                self.open_launcher(query, window, cx);
                return;
            }
            TabPane::Local { .. } => return self.open_local_terminal(window, cx),
            TabPane::SerialSetup { .. } => return,
            TabPane::Session {
                profile: Some(host),
                ..
            } => {
                let Some(plan) = self
                    .saved_host(*host)
                    .and_then(|doc| self.profile_session(host.library, doc, cx))
                else {
                    return;
                };
                plan
            }
            TabPane::Session {
                session,
                profile: None,
                ..
            } => ProfileSession::direct(session.read(cx).target().clone()),
        };
        // A background tab's duplicate must not replace an unrelated active launcher.
        if let Some(id) = self.add_session_tab(connection, None, window, cx) {
            self.switch_tab(Some(id), window, cx);
        }
    }

    pub(super) fn can_duplicate_tab(&self, tab: &Tab, cx: &App) -> bool {
        match &tab.pane {
            TabPane::Launcher(_) => true,
            TabPane::Local { .. } => {
                !tab.is_serial(cx) && self.appearance.read(cx).local_terminal_ready()
            }
            TabPane::SerialSetup { .. } => false,
            TabPane::Session {
                session, profile, ..
            } => {
                self.library_store.database.is_some()
                    && profile.is_none_or(|host| {
                        self.saved_host(host)
                            .and_then(|doc| self.effective_profile_target(host.library, doc))
                            .is_some_and(|(_, target)| {
                                session
                                    .read(cx)
                                    .target()
                                    .matches_endpoint(&target.host, target.port)
                            })
                    })
            }
        }
    }

    fn session_services(&self) -> Option<SessionServices> {
        Some(SessionServices {
            runtime: self.runtime.clone(),
            ssh: self.ssh.clone(),
            store: self.library_store.database.clone()?,
            messages: self.messages.clone(),
            appearance: self.appearance.clone(),
            keychain: self.keychain.clone(),
        })
    }

    fn add_session_tab(
        &mut self,
        connection: ProfileSession,
        replace: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Uuid> {
        let ProfileSession {
            profile,
            mut plan,
            credentials,
        } = connection;
        let services = self.session_services()?;
        let id = replace.unwrap_or_else(Uuid::new_v4);
        let name = plan.name.clone();
        let configured = profile.and_then(|profile| {
            self.session_credentials(profile, &mut plan.target, credentials, cx)
        });
        let mut startup_snippet = plan.terminal.startup_snippet;
        let session = cx.new(|cx| {
            Session::new(
                plan,
                services,
                profile.and_then(|profile| {
                    self.credential_scope(profile.library)
                        .map(|scope| (scope, profile.id))
                }),
                profile.and_then(|profile| profile.library.connection()),
                configured,
                window,
                cx,
            )
        });
        let events =
            cx.subscribe_in(
                &session,
                window,
                move |this, session, event, window, cx| match event {
                    SessionEvent::Close => this.close_tab(id, window, cx),
                    SessionEvent::EditHost => {
                        if let Some(profile) = profile {
                            let record = this.saved_host(profile).cloned();
                            this.switch_workspace_then(
                                Workspace::Hosts,
                                window,
                                cx,
                                move |hosts, window, cx| {
                                    if let Some(record) = record {
                                        hosts.edit_record_card(
                                            profile.library,
                                            &record,
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            );
                        }
                    }
                    SessionEvent::AddKey => {
                        this.open_keychain_new_key(window, cx);
                    }
                    SessionEvent::ShellOpened { host_fingerprint } => {
                        let startup = startup_snippet.take();
                        if !this.run_pending_snippet(id, window, cx)
                            && let (Some(profile), Some(startup)) = (profile, startup)
                        {
                            let snippet = this.startup_snippet(profile.library, startup);
                            session.update(cx, |session, cx| {
                                session.prepare_startup_snippet(
                                    snippet,
                                    host_fingerprint,
                                    window,
                                    cx,
                                );
                            });
                        }
                        if let Some(profile) = profile
                            && this.saved_host(profile).is_some()
                        {
                            this.shell.recent_hosts.retain(|recent| *recent != profile);
                            this.shell.recent_hosts.push_front(profile);
                            this.shell.recent_hosts.truncate(12);
                        }
                        cx.notify();
                    }
                    SessionEvent::ConnectionEnded => this.snippets.remove_pending_run(id),
                    SessionEvent::PlatformDetected => cx.notify(),
                    SessionEvent::KeyExported => {}
                },
            );
        let mut status = session.read(cx).tab_status();
        let mut title = None;
        let status_updates = cx.observe(&session, move |hosts, session, cx| {
            let updated = session.read(cx).tab_status();
            let next_title = session
                .read(cx)
                .display_terminal()
                .and_then(|term| term.read(cx).shell_title());
            if status != updated
                || hosts.shell.active_tab == Some(id)
                || title.as_deref() != next_title
            {
                title = next_title.map(str::to_owned);
                status = updated;
                cx.notify();
            }
        });
        let tab = Tab {
            id,
            name,
            title: Default::default(),
            width: Default::default(),
            terminal_panel: TerminalPanel::default(),
            pane: TabPane::Session {
                session,
                profile,
                _events: events,
                _status_updates: status_updates,
            },
        };
        if let Some(index) =
            replace.and_then(|id| self.shell.tabs.iter().position(|tab| tab.id == id))
        {
            let width = self.shell.tabs[index].width;
            self.shell.tabs[index] = Tab { width, ..tab };
        } else {
            self.shell.tabs.push(tab);
        }
        Some(id)
    }

    pub(super) fn session_hops(
        &self,
        library: Library,
        destination: Uuid,
        hosts: &[Uuid],
        cx: &App,
    ) -> Result<Vec<SessionHop>, Uuid> {
        let route = super::route::resolve(destination, hosts, |id| {
            let document @ Document::Profile { jump_hosts, .. } =
                self.saved_host(RecentHost { library, id })?
            else {
                return None;
            };
            let defaults = self.profile_group_defaults(library, document);
            Some(
                super::super::host_chain::effective_jump_hosts(
                    jump_hosts.as_deref(),
                    defaults.jump_hosts.as_deref(),
                    Some(id),
                )
                .to_vec(),
            )
        })?;
        route
            .iter()
            .map(|id| {
                let Some(document @ Document::Profile { name, .. }) =
                    self.saved_host(RecentHost { library, id: *id })
                else {
                    return Err(*id);
                };
                let (_, mut target) = self
                    .effective_profile_target(library, document)
                    .ok_or(*id)?;
                let configured = self.profile_session_credentials(
                    RecentHost { library, id: *id },
                    document,
                    &mut target,
                    cx,
                );
                Ok(SessionHop {
                    name: name.clone(),
                    target,
                    proxy: document.proxy_in(self.library_documents(library)).map(
                        |(owner, settings)| self.proxy_profile(library, owner, settings.clone()),
                    ),
                    profile: self.credential_scope(library).map(|scope| (scope, *id)),
                    configured,
                })
            })
            .collect()
    }

    pub(in crate::hosts) fn profile_session_credentials(
        &self,
        profile: RecentHost,
        document: &Document,
        target: &mut Target,
        cx: &App,
    ) -> Option<ConfiguredCredentials> {
        let defaults = self.profile_group_defaults(profile.library, document);
        self.session_credentials(
            profile,
            target,
            GroupCredentials::new(document, defaults.identity),
            cx,
        )
    }

    pub(super) fn session_credentials(
        &self,
        profile: RecentHost,
        target: &mut Target,
        group: GroupCredentials,
        cx: &App,
    ) -> Option<ConfiguredCredentials> {
        let preferred = group.preferred
            && self
                .inherited_identity(profile.library, group.identity, "", cx)
                .is_some();
        if preferred {
            target.username.clear();
        }
        let association = self.association(profile.library, profile.id, target)?;
        let team = self
            .cloud
            .team_credential_access(profile.library, profile.id);
        if !preferred
            && let Some((_, username, credentials)) =
                self.keychain.read(cx).identity_for(&association)
        {
            target.username = username;
            return Some(ConfiguredCredentials {
                association,
                team,
                host: Some(credentials),
                inherited: None,
                prefer_group: false,
                ambiguous_identity: false,
            });
        }
        let configured = (!preferred)
            .then(|| self.draft_credentials(&association, cx))
            .flatten();
        let inherited = self
            .inherited_identity(
                profile.library,
                group
                    .identity
                    .filter(|_| preferred || target.username.is_empty()),
                &target.username,
                cx,
            )
            .map(|identity| {
                if target.username.is_empty() {
                    target.username.clone_from(&identity.username);
                }
                crate::keychain::Keychain::identity_credentials(identity, Some(&association))
            });
        Some(ConfiguredCredentials {
            team,
            ambiguous_identity: !preferred
                && self
                    .keychain
                    .read(cx)
                    .has_ambiguous_identity_links(&association),
            association,
            host: configured,
            inherited,
            prefer_group: preferred,
        })
    }

    pub(in crate::hosts) fn profile_group_defaults(
        &self,
        library: Library,
        document: &Document,
    ) -> GroupSettings {
        match document {
            Document::Profile {
                group_id,
                use_host_defaults: false,
                use_host_credentials,
                ..
            } => {
                let mut defaults = self.group_defaults(library, *group_id);
                if *use_host_credentials {
                    defaults.identity = None;
                }
                defaults
            }
            _ => GroupSettings::default(),
        }
    }

    pub(in crate::hosts) fn switch_tab(
        &mut self,
        id: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shell.tab_switcher = None;
        if id.is_some() {
            if self.shell.active_tab.is_none() && self.shell.workspace == Workspace::ImportExport {
                self.leave_export(window, cx);
            }
            self.selection = None;
            self.flush_editor(cx);
        }
        if self.shell.active_tab != id
            && let Some(terminal) = self.active_tab().and_then(|tab| tab.panel_terminal(cx))
        {
            terminal.update(cx, |terminal, _| terminal.deactivate());
        }
        self.shell.active_tab = id;
        let logs_visible = id.is_none() && self.shell.workspace == Workspace::Logs;
        self.logs
            .update(cx, |logs, cx| logs.set_visible(logs_visible, cx));
        self.focus.focus(window, cx);
        for tab in &self.shell.tabs {
            match &tab.pane {
                TabPane::Launcher(launcher) if Some(tab.id) == id => {
                    cx.focus_view(&launcher.input, window)
                }
                TabPane::Local { terminal, .. } if Some(tab.id) == id => {
                    terminal.update(cx, |terminal, cx| terminal.focus(window, cx));
                }
                TabPane::Session { session, .. } => session.update(cx, |session, cx| {
                    session.activate(Some(tab.id) == id, window, cx);
                }),
                _ => {}
            }
        }
        self.sftp.activate(
            id.is_none() && self.shell.workspace == Workspace::Sftp,
            window,
            cx,
        );
        cx.notify();
    }

    pub(in crate::hosts) fn close_tab(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.shell.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        if !self.shell.tabs[index].can_close(cx) {
            return;
        }
        self.snippets.remove_pending_run(id);
        if let Some(session) = self.shell.tabs.remove(index).session() {
            session.update(cx, |session, cx| {
                session.cancel_startup_prompt(window, cx);
                session.disconnect(cx);
            });
        }
        if self.shell.active_tab == Some(id) {
            let next = self
                .shell
                .tabs
                .get(index)
                .or_else(|| self.shell.tabs.last())
                .map(|tab| tab.id);
            self.switch_tab(next, window, cx);
        } else {
            cx.notify();
        }
    }

    pub(in crate::hosts) fn switch_numbered_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.shell.tabs.get(index) {
            self.switch_tab(Some(tab.id), window, cx);
        }
    }

    pub(in crate::hosts) fn switch_adjacent_tab(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.shell.tabs.len();
        if count == 0 {
            return;
        }
        let index = self
            .shell
            .tabs
            .iter()
            .position(|tab| Some(tab.id) == self.shell.active_tab);
        let next = match (index, forward) {
            (Some(index), true) => (index + 1) % count,
            (Some(index), false) => (index + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        self.switch_numbered_tab(next, window, cx);
    }

    pub(in crate::hosts) fn saved_host(&self, host: RecentHost) -> Option<&Document> {
        self.library_documents(host.library)
            .iter()
            .find(|document| matches!(document, Document::Profile { id, .. } if *id == host.id))
    }

    pub(in crate::hosts) fn app_menu(&self) -> impl IntoElement {
        let focus = self.focus.clone();
        let hosts = self.text(tr!("hosts"));
        let keychain = self.text(tr!("keychain"));
        let settings = self.text(tr!("app_settings"));
        let cloud = self.text(tr!("cloud_sync"));
        let new_tab = self.text(tr!("new_tab"));
        let view = self.text(tr!("menu_view"));
        let sidebar = self.text(tr!("toggle_navigation"));
        let close = self.text(tr!("close_tab"));
        let exit = self.text(tr!("menu_exit"));
        let visible_sidebar = self.shell.active_tab.is_none() && self.shell.show_sidebar;
        let has_active_tab = self.shell.active_tab.is_some();
        ui::icon_button("app-menu", IconName::Menu, self.text(tr!("app_menu")))
            .ghost()
            .dropdown_menu(move |menu, window, cx| {
                menu.min_w(px(210.))
                    .action_context(focus.clone())
                    .item(PopupMenuItem::new(hosts.clone()).action(Box::new(OpenHosts)))
                    .item(PopupMenuItem::new(keychain.clone()).action(Box::new(OpenKeychain)))
                    .item(PopupMenuItem::new(settings.clone()).action(Box::new(OpenSettings)))
                    .item(PopupMenuItem::new(cloud.clone()).action(Box::new(OpenCloudSync)))
                    .separator()
                    .item(PopupMenuItem::new(new_tab.clone()).action(Box::new(NewTab)))
                    .when(has_active_tab, |menu| {
                        menu.item(PopupMenuItem::new(close.clone()).action(Box::new(CloseTab)))
                    })
                    .submenu(view.clone(), window, cx, {
                        let focus = focus.clone();
                        let sidebar = sidebar.clone();
                        move |menu, _, _| {
                            menu.action_context(focus.clone()).item(
                                PopupMenuItem::new(sidebar.clone())
                                    .checked(visible_sidebar)
                                    .action(Box::new(ToggleSidebar)),
                            )
                        }
                    })
                    .separator()
                    .item(PopupMenuItem::new(exit.clone()).action(Box::new(Exit)))
            })
    }
}
pub(in crate::hosts) enum ServiceSession {
    Sftp,
    Forwarding(Forwarding),
    KeyExport(alumnus_client_core::ssh::key_export::KeyExport),
    Probe { trust_new_host_keys: bool },
}
