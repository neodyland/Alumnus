use crate::sessions::{ConnectionPlan, SessionServices};

use super::*;

#[derive(Default)]
struct GroupCredentials {
    identity: Option<Uuid>,
    preferred: bool,
}

pub(super) struct ProfileSession {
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
    fn new(document: &Document, identity: Option<Uuid>) -> Self {
        Self {
            identity,
            preferred: identity.is_some() && document.prefers_group_credentials(),
        }
    }
}

impl Hosts {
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
        if self.choose_protocol(library, document, window, cx) {
            return;
        }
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

    pub(in crate::hosts) fn add_agent_tab(
        &mut self,
        host: RecentHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Uuid> {
        let mut connection = self.profile_session(host.library, self.saved_host(host)?, cx)?;
        connection.plan.terminal.mosh = Some(false);
        connection.plan.terminal.startup_snippet = None;
        self.add_session_tab(connection, None, window, cx)
    }

    pub(super) fn profile_session(
        &self,
        library: Library,
        document: &Document,
        cx: &App,
    ) -> Option<ProfileSession> {
        if !document.ssh_enabled() {
            return None;
        }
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
            let mut session =
                Session::new(plan, services, scope, Some(library), configured, window, cx);
            match service {
                ServiceSession::Sftp => session.use_sftp(),
                ServiceSession::Automation(operation) => session.use_automation(operation),
                ServiceSession::Forwarding(id, forwarding) => {
                    session.use_forwarding(id, forwarding)
                }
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

    /// Finds or adds the saved host for a connection that was typed into search.
    fn save_connected_host(
        &mut self,
        target: &Target,
        cx: &mut Context<Self>,
    ) -> Option<RecentHost> {
        if !crate::appearance::terminal_preferences(cx).save_connected_hosts {
            return None;
        }
        let saved = self
            .documents()
            .filter(|(_, document)| document.ssh_enabled())
            .find_map(|(library, document)| {
                let (id, saved) = self.effective_profile_target(library, document)?;
                same_endpoint(&saved, target).then_some(RecentHost { library, id })
            });
        if let Some(host) = saved {
            self.link_connected_host(host, target, cx);
            return Some(host);
        }
        let library = self.cloud.writable_default_library();
        let pending =
            self.autosave
                .pending_connected_hosts()
                .find_map(|(pending_library, document)| {
                    if pending_library != library {
                        return None;
                    }
                    let saved = target_from_document(document)?;
                    same_endpoint(&saved, target).then_some(RecentHost {
                        library,
                        id: document.key().id,
                    })
                });
        if pending.is_some() {
            return pending;
        }
        let document = connected_host(target);
        let host = RecentHost {
            library,
            id: document.key().id,
        };
        self.queue_connected_host_save(library, document, cx);
        Some(host)
    }

    pub(in crate::hosts) fn finish_connected_host_save(
        &mut self,
        library: Library,
        document: &Document,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = target_from_document(document) else {
            return;
        };
        let host = RecentHost {
            library,
            id: document.key().id,
        };
        self.link_connected_host(host, &target, cx);
    }

    fn link_connected_host(&mut self, host: RecentHost, target: &Target, cx: &mut Context<Self>) {
        self.remember_recent(host);
        let scope = self.credential_scope(host.library);
        for tab in &mut self.shell.tabs {
            let TabPane::Session {
                session, profile, ..
            } = &mut tab.pane
            else {
                continue;
            };
            if profile.is_some() || !same_endpoint(&session.read(cx).target(), target) {
                continue;
            }
            *profile = Some(host);
            let scope = scope.clone();
            session.update(cx, |session, cx| {
                session.attach_saved_profile(host.library, host.id, scope, cx);
            });
        }
    }

    pub(super) fn active_launcher(&self) -> Option<Uuid> {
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
            TabPane::Protocol(_) => return,
            TabPane::Local { terminal, .. } => {
                if let Some(target) = terminal.read(cx).telnet.clone() {
                    return self.duplicate_telnet(target, window, cx);
                }
                return self.open_local_terminal(window, cx);
            }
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
            TabPane::Protocol(_) => false,
            TabPane::Local { terminal, .. } => {
                if let Some(target) = &terminal.read(cx).telnet {
                    self.telnet_source(target).is_some()
                } else {
                    !tab.is_serial(cx) && self.appearance.read(cx).local_terminal_ready()
                }
            }
            TabPane::SerialSetup { .. } => false,
            TabPane::Session { profile, .. } => {
                self.library_store.database.is_some()
                    && profile.is_none_or(|host| {
                        self.saved_target(host)
                            .is_some_and(|target| tab.matches_endpoint(&target, cx))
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

    pub(super) fn add_session_tab(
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
        let name = ui::visible_text(&plan.name, false);
        let configured = profile.and_then(|profile| {
            self.session_credentials(profile, &mut plan.target, credentials, cx)
        });
        let mut opened = profile;
        let mut startup_snippet = plan.terminal.startup_snippet;
        let session = cx.new(|cx| {
            Session::new(
                plan,
                services,
                profile.and_then(|profile| {
                    self.credential_scope(profile.library)
                        .map(|scope| (scope, profile.id))
                }),
                profile.map(|profile| profile.library),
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
                        let profile =
                            this.shell
                                .tabs
                                .iter()
                                .find(|tab| tab.id == id)
                                .and_then(|tab| match &tab.pane {
                                    TabPane::Session { profile, .. } => *profile,
                                    _ => None,
                                });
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
                        if opened.is_none() {
                            let target = session.read(cx).target().clone();
                            opened = this.save_connected_host(&target, cx);
                        }
                        if let Some(profile) = opened {
                            this.remember_recent(profile);
                        }
                        cx.notify();
                    }
                    SessionEvent::ConnectionEnded => {
                        this.snippets.remove_pending_run(id);
                        this.unshare_agent_tab(id, cx);
                    }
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
        self.install_tab(tab);
        Some(id)
    }

    pub(super) fn install_tab(&mut self, tab: Tab) {
        if let Some(index) = self
            .shell
            .tabs
            .iter()
            .position(|current| current.id == tab.id)
        {
            let width = self.shell.tabs[index].width;
            self.shell.tabs[index] = Tab { width, ..tab };
        } else {
            self.shell.tabs.push(tab);
        }
    }

    fn session_hops(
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
                if !document.ssh_enabled() {
                    return Err(*id);
                }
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

    fn session_credentials(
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
                identity: self.keychain.read(cx).linked_identity_usage(&association),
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
            identity: inherited.as_ref().and(group.identity).and_then(|id| {
                self.keychain
                    .read(cx)
                    .identity_usage(profile.library.connection(), id)
            }),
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

    pub(in crate::hosts) fn saved_target(&self, host: RecentHost) -> Option<Target> {
        if !self.cloud.can_read(host.library) {
            return None;
        }
        self.effective_profile_target(
            host.library,
            self.saved_host(host).filter(|doc| doc.ssh_enabled())?,
        )
        .map(|(_, target)| target)
    }

    pub(in crate::hosts) fn saved_host(&self, host: RecentHost) -> Option<&Document> {
        host.find_in(self.library_documents(host.library), None)
    }
}

impl RecentHost {
    pub(in crate::hosts) fn find_in<'a>(
        self,
        docs: &'a [Document],
        hint: Option<&std::cell::Cell<usize>>,
    ) -> Option<&'a Document> {
        // Positions can move after a sync. Only the profile ID identifies a host.
        let matches =
            |doc: &Document| matches!(doc, Document::Profile { id, .. } if *id == self.id);
        if let Some(doc) = hint
            .and_then(|i| docs.get(i.get()))
            .filter(|doc| matches(doc))
        {
            return Some(doc);
        }
        let index = docs.iter().position(matches)?;
        if let Some(hint) = hint {
            hint.set(index);
        }
        docs.get(index)
    }
}

fn same_endpoint(saved: &Target, target: &Target) -> bool {
    use alumnus_client_core::store::canonical_host;

    saved.port == target.port
        && saved.username == target.username
        && canonical_host(&saved.host) == canonical_host(&target.host)
}

fn target_from_document(document: &Document) -> Option<Target> {
    let Document::Profile {
        host,
        port,
        username,
        ..
    } = document
    else {
        return None;
    };
    Some(Target {
        host: host.clone(),
        port: port.unwrap_or(alumnus_client_core::ssh::DEFAULT_PORT),
        username: username.clone(),
    })
}

fn connected_host(target: &Target) -> Document {
    Document::Profile {
        id: Uuid::new_v4(),
        name: target.host[..target.host.floor_char_boundary(200)].to_owned(),
        host: target.host.clone(),
        port: (target.port != alumnus_client_core::ssh::DEFAULT_PORT).then_some(target.port),
        username: target.username.clone(),
        group_id: None,
        backspace: None,
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
    }
}

#[test]
fn cached_positions_follow_reordered_profiles_and_reject_deleted_hosts() {
    let id = Uuid::new_v4();
    let profile = RecentHost {
        library: Library::Local,
        id,
    };
    let make = |id: Uuid| {
        serde_json::from_value::<Document>(serde_json::json!({
            "kind":"profile","id":id,"name":"Build","host":"build.example.test","username":"alice"
        }))
        .unwrap()
    };
    let mut docs = [make(Uuid::new_v4()), make(id)];
    let hint = std::cell::Cell::new(0);
    assert_eq!(profile.find_in(&docs, Some(&hint)), Some(&docs[1]));
    assert_eq!(hint.get(), 1);
    docs.swap(0, 1);
    assert_eq!(profile.find_in(&docs, Some(&hint)), Some(&docs[0]));
    assert!(profile.find_in(&docs[1..], Some(&hint)).is_none());
}

pub(in crate::hosts) enum ServiceSession {
    Automation(alumnus_client_core::ssh::automation::Operation),
    Sftp,
    Forwarding(Uuid, Forwarding),
    KeyExport(alumnus_client_core::ssh::key_export::KeyExport),
    Probe { trust_new_host_keys: bool },
}
