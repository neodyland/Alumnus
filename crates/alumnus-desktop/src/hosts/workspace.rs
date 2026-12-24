use super::*;

pub struct Hosts {
    pub(super) runtime: Handle,
    pub(super) ssh: Sessions,
    pub(super) messages: Rc<NativeI18n>,
    pub(super) search: Entity<InputState>,
    pub(super) tag_filter: Entity<tag_filter::TagFilter>,
    pub(super) vault_filter: Option<Library>,
    pub(super) first_host: Entity<InputState>,
    pub(super) _input_updates: [Subscription; 5],
    pub(super) appearance: Entity<Appearance>,
    pub(super) keychain: Entity<Keychain>,
    pub(super) logs: Entity<Logs>,
    pub(super) agents: ai_agents::Agents,
    pub(super) session_logs: Entity<crate::session_logs::SessionLogs>,
    pub(super) _storage_updates: [Subscription; 5],
    pub(super) key_export: Option<key_export::ExportPanel>,
    pub(super) key_export_motion: PanelMotion,
    pub(super) list_view: bool,
    pub(super) open_record_menu: Option<context_menu::OpenRecordMenu>,
    pub(super) selected_host: Option<(Library, EntityKey)>,
    pub(super) selection: Option<selection::HostSelection>,
    pub(super) scope: Scope,
    pub(super) library_store: library::LibraryStore,
    pub(super) known_hosts: Entity<known_hosts::KnownHosts>,
    pub(super) import: Entity<host_import::ImportPage>,
    pub(super) editor: Option<Editor>,
    pub(super) autosave: autosave::Autosave,
    pub(super) credential_writes: CredentialWrites,
    pub(super) show_details: bool,
    pub(super) details_motion: PanelMotion,
    pub(super) delete: Option<remove::RemoveTarget>,
    pub(super) removing_records: bool,
    pub(super) pending: bool,
    pub(super) moving_storage: bool,
    pub(super) membership_move_notice: Option<membership_move::MembershipMoveNotice>,
    pub(super) error: Option<String>,
    pub(super) focus: FocusHandle,
    pub(super) cloud: cloud_panel::Cloud,
    pub(super) refresh_synced_editors: bool,
    pub(super) shell: ShellState,
    pub(super) snippets: snippets::Snippets,
    pub(super) sftp: sftp::SftpWorkspace,
    pub(super) forwarding: forwarding::WorkspaceState,
}

pub(super) struct ShellState {
    pub(super) navigation_scroll: gpui::ScrollHandle,
    pub(super) cloud_scroll: gpui::ScrollHandle,
    pub(super) library_scroll: gpui::ScrollHandle,
    pub(super) show_sidebar: bool,
    pub(super) tabs: Vec<Tab>,
    pub(super) tab_strip: tabs::TabStrip,
    pub(super) tab_switcher: Option<tabs::TabSwitcher>,
    pub(super) active_tab: Option<Uuid>,
    pub(super) recent_hosts: VecDeque<RecentHost>,
    pub(super) workspace: Workspace,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Workspace {
    Hosts,
    CloudSync,
    Settings,
    Keychain,
    KnownHosts,
    Logs,
    SessionLogs,
    AiAgents,
    Snippets,
    ImportExport,
    Sftp,
    PortForwarding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Library {
    Local,
    Cloud(Uuid),
    Team(Uuid, Uuid),
}

impl Library {
    pub(super) fn personal_connection(self) -> Option<Uuid> {
        match self {
            Self::Cloud(connection) => Some(connection),
            _ => None,
        }
    }

    pub(crate) fn connection(self) -> Option<Uuid> {
        match self {
            Self::Local => None,
            Self::Cloud(connection) | Self::Team(connection, _) => Some(connection),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Scope {
    All,
    Group(Library, Uuid),
}
impl Hosts {
    pub(super) fn endpoint_summary(&self, host: &str, port: u16, username: &str) -> String {
        let port = port.to_string();
        if username.is_empty() {
            self.text(tr!("ssh_endpoint", host = host, port = port))
        } else {
            self.text(tr!(
                "connection_endpoint",
                username = username,
                host = host,
                port = port
            ))
        }
    }

    pub fn new(
        runtime: Handle,
        ssh: Sessions,
        data_dir: PathBuf,
        messages: NativeI18n,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let messages = Rc::new(messages);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.finish_before_close(window, cx))
                .unwrap_or(true)
        });
        let settings_owner = cx.weak_entity();
        let appearance =
            cx.new(|cx| Appearance::new(runtime.clone(), Rc::clone(&messages), settings_owner, cx));
        let keychain =
            cx.new(|_| Keychain::new(runtime.clone(), Rc::clone(&messages), appearance.clone()));
        let session_logs = cx.new(|cx| {
            crate::session_logs::SessionLogs::new(runtime.clone(), Rc::clone(&messages), window, cx)
        });
        let logs =
            cx.new(|cx| Logs::new(&data_dir, runtime.clone(), Rc::clone(&messages), window, cx));
        let known_hosts_owner = cx.weak_entity();
        let known_hosts = cx.new(|_| {
            known_hosts::KnownHosts::new(
                known_hosts_owner,
                appearance.clone(),
                runtime.clone(),
                messages.clone(),
                focus.clone(),
            )
        });
        let import_owner = cx.weak_entity();
        let import = cx.new(|cx| {
            host_import::ImportPage::new(
                import_owner,
                runtime.clone(),
                messages.clone(),
                window,
                cx,
            )
        });
        let known_hosts_write = cx.subscribe(
            &known_hosts,
            |hosts, _, result: &known_hosts::WriteFinished, cx| {
                if result.failed {
                    hosts.cancel_deferred_close();
                }
                hosts.finish_deferred_close(cx);
            },
        );
        let appearance_update = cx.observe(&appearance, |this, appearance, cx| {
            if appearance.read(cx).has_save_error() {
                this.cancel_deferred_close();
            }
            this.finish_deferred_close(cx);
            cx.notify();
        });
        let keychain_update = cx.observe_in(&keychain, window, |this, keychain, window, cx| {
            this.update_key_display(window, cx);
            this.refresh_telnet_credentials(window, cx);
            if keychain.read(cx).has_save_error() {
                this.cancel_deferred_close();
            }
            this.finish_deferred_close(cx);
            cx.notify();
        });
        let vault_unlocked = cx.subscribe(&keychain, |this, _, _: &PersonalVaultUnlocked, cx| {
            this.sync_now(cx)
        });
        let key_export_requested = cx.subscribe_in(
            &keychain,
            window,
            |this, _, event: &ExportKeyRequested, window, cx| {
                this.open_key_export(event, window, cx);
            },
        );
        let database = data_dir.join("alumnus.sqlite3");
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(messages.format(&tr!("search_connections")))
        });
        let first_host = cx.new(|cx| {
            InputState::new(window, cx).placeholder(messages.format(&tr!("first_host_placeholder")))
        });
        let tag_filter = cx.new(|cx| tag_filter::TagFilter::new(messages.clone(), window, cx));
        let input_updates = [
            cx.observe(&tag_filter, |_, _, cx| cx.notify()),
            cx.observe(&search, |_, _, cx| cx.notify()),
            cx.observe(&first_host, |_, _, cx| cx.notify()),
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } if this.selection.is_none() => {
                    this.submit_search(window, cx)
                }
                InputEvent::Change => {
                    if let Some(selection) = &mut this.selection {
                        *selection = selection::HostSelection::default();
                    }
                }
                _ => {}
            }),
            cx.subscribe_in(&first_host, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.begin_first_host(window, cx);
                }
            }),
        ];
        let load = runtime.spawn(async move {
            let store = Store::open(&database).await?;
            alumnus_client_core::credentials::use_local_secrets(&store);
            let library = library::LibraryStore {
                local: store.local_documents().await?,
                stars: store.host_stars().await?,
                database: Some(store.clone()),
                saving_stars: false,
            };
            let settings = store.cloud_preferences().await?;
            let history = store.shell_history().await?;
            let usage = store.library_usage().await.unwrap_or_else(|error| {
                tracing::warn!(%error, "Could not load library usage");
                Default::default()
            });
            Ok::<_, StoreError>((store, library, settings, history, usage))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = load.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending = false;
                let store = result
                    .as_ref()
                    .ok()
                    .and_then(|result| result.as_ref().ok())
                    .map(|(store, ..)| store.clone());
                this.keychain
                    .update(cx, |keychain, cx| keychain.load(store.clone(), cx));
                this.appearance
                    .update(cx, |appearance, cx| appearance.load(store, window, cx));
                match result {
                    Ok(Ok((store, library, settings, history, usage))) => {
                        crate::library_usage::initialize(usage, cx);
                        tracing::info!("Local storage opened");
                        crate::session_logs::initialize(store.clone(), &this.runtime, cx);
                        this.known_hosts.update(cx, |known_hosts, cx| {
                            known_hosts.set_store(store.clone(), cx)
                        });
                        this.snippets.history.update(cx, |view, cx| {
                            view.load(store.clone(), history, &this.runtime, cx);
                        });
                        this.library_store = library;
                        this.restore_agents(window, cx);
                        if this.shell.active_tab.is_none()
                            && this.shell.workspace == Workspace::Hosts
                            && !this
                                .library_store
                                .local
                                .iter()
                                .any(|record| matches!(record, Document::Profile { .. }))
                        {
                            cx.focus_view(&this.first_host, window);
                        }
                        this.restore_cloud(settings, window, cx);
                    }
                    Ok(Err(error)) => {
                        tracing::error!(%error, "Could not load local connections");
                        this.error = Some(this.text(tr!("load_failed")));
                    }
                    Err(error) => {
                        tracing::error!(%error, "Local storage task failed");
                        this.error = Some(this.text(tr!("load_failed")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        let clock = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                clock.timer(std::time::Duration::from_secs(25)).await;
                if this.update(cx, |this, cx| this.sync_now(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            agents: ai_agents::Agents::new(data_dir, window, cx),
            snippets: snippets::Snippets::new(window, cx),
            sftp: sftp::SftpWorkspace::default(),
            shell: ShellState {
                navigation_scroll: gpui::ScrollHandle::new(),
                cloud_scroll: gpui::ScrollHandle::new(),
                library_scroll: gpui::ScrollHandle::new(),
                show_sidebar: true,
                tabs: Vec::new(),
                tab_strip: tabs::TabStrip::default(),
                tab_switcher: None,
                active_tab: None,
                recent_hosts: VecDeque::new(),
                workspace: Workspace::Hosts,
            },
            runtime,
            ssh,
            messages,
            search,
            tag_filter,
            vault_filter: None,
            first_host,
            _input_updates: input_updates,
            appearance,
            keychain,
            logs,
            session_logs,
            _storage_updates: [
                keychain_update,
                appearance_update,
                vault_unlocked,
                key_export_requested,
                known_hosts_write,
            ],
            key_export: None,
            key_export_motion: PanelMotion::default(),
            list_view: false,
            open_record_menu: None,
            selected_host: None,
            selection: None,
            scope: Scope::All,
            library_store: library::LibraryStore::default(),
            known_hosts,
            import,
            editor: None,
            autosave: autosave::Autosave::default(),
            credential_writes: CredentialWrites::default(),
            show_details: false,
            details_motion: PanelMotion::default(),
            forwarding: forwarding::WorkspaceState::new(cx),
            delete: None,
            removing_records: false,
            pending: true,
            moving_storage: false,
            membership_move_notice: None,
            error: None,
            focus,
            cloud: cloud_panel::Cloud::default(),
            refresh_synced_editors: false,
        }
    }

    pub(super) fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    pub(super) fn can_edit_draft(&self) -> bool {
        !self.pending && !self.moving_storage && self.delete.is_none()
    }

    pub(super) fn groups(&self, library: Library) -> impl Iterator<Item = (Uuid, &str)> {
        self.library_documents(library)
            .iter()
            .filter_map(|document| match document {
                Document::Group { id, name, .. } => Some((*id, name.as_str())),
                _ => None,
            })
    }

    pub(super) fn group_hosts(
        &self,
        library: Library,
        id: Uuid,
    ) -> impl Iterator<Item = &Document> {
        self.library_documents(library).iter().filter(move |document| {
            matches!(document, Document::Profile { group_id: Some(group), .. } if *group == id)
        })
    }

    pub(super) fn group_members(
        &self,
        library: Library,
        id: Uuid,
    ) -> impl Iterator<Item = &Document> {
        let documents = self.library_documents(library);
        documents.iter().filter(move |document| {
            document.key().id != id
                && alumnus_sync_protocol::group_ancestors(documents, document.parent_group())
                    .any(|ancestor| ancestor.key().id == id)
        })
    }

    pub(super) fn library_documents(&self, library: Library) -> &[Document] {
        match library {
            Library::Local => &self.library_store.local,
            _ => self.cloud.documents(library),
        }
    }

    pub(super) fn library_records(&self) -> impl Iterator<Item = (Library, &Document)> {
        self.cloud.libraries().flat_map(|library| {
            self.library_documents(library)
                .iter()
                .map(move |record| (library, record))
        })
    }

    pub(super) fn documents(&self) -> impl Iterator<Item = (Library, &Document)> {
        self.library_records().filter(|(_, record)| {
            matches!(record, Document::Profile { .. } | Document::Group { .. })
        })
    }

    pub(super) fn validate_scope(&mut self) {
        if let Some(selected) = self.vault_filter
            && !self.cloud.libraries().any(|library| library == selected)
        {
            self.vault_filter = None;
        }
        if let Scope::Group(library, id) = self.scope
            && !self.groups(library).any(|(group, _)| group == id)
        {
            self.scope = Scope::All;
        }
    }

    pub(super) fn switch_workspace(
        &mut self,
        workspace: Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_workspace_then(workspace, window, cx, |_, _, _| {});
    }

    pub(super) fn switch_workspace_then(
        &mut self,
        workspace: Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
        after: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.pending || self.proxy_saving() {
            return;
        }
        if workspace == self.shell.workspace {
            self.switch_tab(None, window, cx);
            after(self, window, cx);
            return;
        }
        self.open_new_inspector(window, cx, move |hosts, window, cx| {
            hosts.apply_workspace(workspace, window, cx);
            after(hosts, window, cx);
        });
    }

    fn apply_workspace(
        &mut self,
        workspace: Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending || self.proxy_saving() {
            return;
        }
        if self.shell.workspace == Workspace::Keychain {
            if workspace != Workspace::Keychain {
                self.close_key_export(cx);
            }
            self.keychain
                .update(cx, |keychain, cx| keychain.flush(window, cx));
            if workspace == Workspace::Hosts && self.returning_to_proxy() {
                self.shell.workspace = Workspace::Hosts;
                self.switch_tab(None, window, cx);
                return;
            }
        }
        if self.shell.workspace == Workspace::Snippets {
            self.close_snippet_editor(cx);
        }
        if self.shell.workspace == Workspace::ImportExport {
            self.leave_export(window, cx);
        }
        if self.shell.workspace == Workspace::PortForwarding {
            self.close_forwarding(cx);
        }
        self.close_editor(cx);
        self.selected_host = None;
        self.selection = None;
        self.shell.workspace = workspace;
        if workspace == Workspace::ImportExport {
            self.prepare_import(window, cx);
        }
        self.scope = Scope::All;
        if workspace == Workspace::CloudSync {
            self.prepare_cloud_form(window, cx);
        }
        if workspace == Workspace::KnownHosts {
            self.known_hosts
                .update(cx, |known_hosts, cx| known_hosts.refresh_known_hosts(cx));
        }
        if workspace == Workspace::Sftp {
            self.initialize_sftp(window, cx);
        }
        self.switch_tab(None, window, cx);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn refresh_macos_menu(&self, cx: &App) {
        crate::install_macos_menu_bar(
            cx,
            &self.messages,
            self.shell.active_tab.is_none() && self.shell.show_sidebar,
        );
    }

    pub(super) fn go_to_hosts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell.workspace == Workspace::Hosts {
            self.switch_tab(None, window, cx);
        } else {
            self.switch_workspace(Workspace::Hosts, window, cx);
        }
    }

    pub(super) fn open_keychain_new_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_workspace_then(Workspace::Keychain, window, cx, |hosts, window, cx| {
            hosts
                .keychain
                .update(cx, |keychain, cx| keychain.add(window, cx));
        });
    }
}

pub(super) fn wrapping_button(id: impl Into<gpui::ElementId>, label: String) -> Button {
    Button::new(id)
        .accessibility_label(label.clone())
        .max_w_full()
        .h_auto()
        .min_h_8()
        .py_1()
        .child(
            div()
                .min_w_0()
                .text_center()
                .whitespace_normal()
                .child(label),
        )
}
