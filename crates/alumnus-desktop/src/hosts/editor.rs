use super::*;

pub(super) struct Editor {
    pub(super) library: Library,
    pub(super) key: EntityKey,
    pub(super) draft: Uuid,
    pub(super) original: Option<Document>,
    pub(super) initial: Option<Document>,
    pub(super) move_group_to: Option<Library>,
    pub(super) storage_picker: storage::StoragePicker,
    pub(super) name: Entity<InputState>,
    pub(super) scroll: gpui::ScrollHandle,
    pub(super) profile: Option<ProfileFields>,
    pub(super) group: Option<group_settings::GroupFields>,
    pub(super) connection: ConnectionFields,
    pub(super) backspace: backspace::BackspacePicker,
    pub(super) terminal: terminal_options::TerminalFields,
    pub(super) save_error: Option<String>,
    pub(super) _updates: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IncompleteInspector {
    Host(Uuid),
    Snippet(Uuid),
    Forwarding(Uuid),
}

pub(super) struct ConnectionFields {
    pub(super) mosh: mosh::MoshField,
    pub(super) startup_snippet: Option<Uuid>,
    pub(super) startup_snippet_picker: Picker,
    pub(super) proxy: proxy::ProxyField,
    pub(super) environment: environment::EnvironmentEditor,
}

impl ConnectionFields {
    fn new(
        draft: Uuid,
        proxy: Option<alumnus_sync_protocol::ProxySettings>,
        terminal: alumnus_sync_protocol::TerminalSettings,
        messages: &Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        Self {
            mosh: mosh::MoshField::new(terminal.mosh, cx),
            proxy: proxy::ProxyField::new(proxy),
            environment: environment::EnvironmentEditor::new(terminal.environment),
            startup_snippet: terminal.startup_snippet,
            startup_snippet_picker: Picker::new(Pick::StartupSnippet, draft, messages, window, cx),
        }
    }
}

pub(super) struct ProfileFields {
    pub(super) ssh_enabled: bool,
    pub(super) telnet: telnet::Fields,
    pub(super) agent_forwarding: agent_forwarding::AgentForwardingField,
    pub(super) chain: host_chain::ChainEditor,
    pub(super) host: Entity<InputState>,
    pub(super) port: Entity<InputState>,
    pub(super) username: Entity<InputState>,
    pub(super) group_id: Option<Uuid>,
    pub(super) group_picker: Picker,
    pub(super) tags: tags::TagEditor,
    pub(super) credentials: CredentialForm,
    pub(super) use_host_defaults: bool,
    pub(super) use_host_credentials: bool,
    pub(super) dormant_username: Option<String>,
}

impl ProfileFields {
    pub(super) fn resume_host_username(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(username) = self.dormant_username.take() {
            self.username
                .update(cx, |input, cx| input.set_value(username, window, cx));
        }
    }
}

impl Editor {
    pub(super) fn has_invalid_personal_username(&self) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|profile| profile.credentials.username_invalid())
    }

    pub(super) fn new(
        document: Document,
        library: Library,
        has_group_identity: bool,
        existing: bool,
        messages: &Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let key = document.key();
        let draft = Uuid::new_v4();
        let original = existing.then(|| document.clone());
        let initial = (!existing).then(|| document.clone());
        let prefers_group_credentials = has_group_identity && document.prefers_group_credentials();
        let (name, profile, group, backspace, encoding, theme, connection) = match document {
            Document::Group {
                name,
                parent_id,
                mut settings,
                ..
            } => {
                let backspace = settings.backspace.take();
                let encoding = settings.encoding.take();
                let theme = settings.theme.take();
                let connection = ConnectionFields::new(
                    draft,
                    settings.proxy.take(),
                    alumnus_sync_protocol::TerminalSettings {
                        startup_snippet: settings.startup_snippet.take(),
                        environment: std::mem::take(&mut settings.environment),
                        mosh: settings.mosh.take(),
                        ..Default::default()
                    },
                    messages,
                    window,
                    cx,
                );
                (
                    name,
                    None,
                    Some(group_settings::GroupFields::new(
                        parent_id, settings, draft, messages, window, cx,
                    )),
                    backspace,
                    encoding,
                    theme,
                    connection,
                )
            }
            Document::Credential { .. }
            | Document::Encrypted { .. }
            | Document::Snippet { .. }
            | Document::SnippetPackage { .. }
            | Document::ForwardingRule { .. } => {
                unreachable!("only hosts and groups use the host editor")
            }
            Document::Profile {
                name,
                host,
                port,
                username,
                group_id,
                backspace,
                jump_hosts,
                terminal,
                proxy,
                tags,
                use_host_defaults,
                use_host_credentials,
                ..
            } => (
                name,
                Some(ProfileFields {
                    ssh_enabled: !terminal.ssh_disabled,
                    telnet: telnet::Fields::new(terminal.telnet, messages, window, cx),
                    agent_forwarding: agent_forwarding::AgentForwardingField::new(cx),
                    chain: host_chain::ChainEditor::new(jump_hosts, messages.clone(), window, cx),
                    host: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(messages.format(&tr!("host")))
                            .default_value(host)
                    }),
                    port: cx.new(|cx| {
                        let field =
                            InputState::new(window, cx).placeholder(DEFAULT_PORT.to_string());
                        field.default_value(port.map(|port| port.to_string()).unwrap_or_default())
                    }),
                    username: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(messages.format(&tr!("username")))
                            .default_value(if prefers_group_credentials {
                                ""
                            } else {
                                username.as_str()
                            })
                    }),
                    group_id,
                    group_picker: Picker::new(Pick::Group, draft, messages, window, cx),
                    tags: tags::TagEditor::new(tags, draft, messages, window, cx),
                    credentials: CredentialForm::new(draft, messages, window, cx),
                    use_host_defaults,
                    use_host_credentials,
                    dormant_username: prefers_group_credentials.then_some(username),
                }),
                None,
                backspace,
                terminal.encoding,
                terminal.theme,
                ConnectionFields::new(draft, proxy, terminal, messages, window, cx),
            ),
        };
        let name = cx.new(|cx| {
            let input = InputState::new(window, cx).default_value(name);
            if profile.is_some() {
                input.placeholder(messages.format(&tr!("display_name")))
            } else {
                input
            }
        });
        let updates = std::iter::once(&name)
            .chain(group.iter().map(|group| &group.port))
            .chain(profile.iter().flat_map(|profile| {
                [
                    &profile.host,
                    &profile.port,
                    &profile.username,
                    &profile.credentials.password,
                    &profile.telnet.port,
                    &profile.telnet.username,
                    &profile.telnet.password,
                ]
            }))
            .map(|input| {
                let is_username = profile
                    .as_ref()
                    .is_some_and(|profile| profile.username == *input);
                cx.subscribe_in(input, window, move |this, input, event, window, cx| {
                    let Some(editor) = this.editor.as_mut().filter(|editor| editor.draft == draft)
                    else {
                        return;
                    };
                    if is_username
                        && matches!(
                            event,
                            InputEvent::Change | InputEvent::Focus | InputEvent::Blur
                        )
                        && let Some(profile) = &mut editor.profile
                    {
                        profile.credentials.username_picker.reset();
                        if matches!(event, InputEvent::Change) {
                            profile.dormant_username = None;
                        }
                        cx.notify();
                    }
                    if matches!(event, InputEvent::Change) {
                        if let Some(profile) = &mut editor.profile
                            && profile.credentials.password == *input
                        {
                            profile.credentials.mark_password_edited();
                        }
                        if is_username && matches!(editor.library, Library::Team(..)) {
                            this.update_team_username(window, cx);
                        }
                        this.refresh_profile_credentials(window, cx);
                        this.schedule_editor_save(cx);
                    }
                })
            })
            .collect();
        Self {
            library,
            key,
            draft,
            original,
            initial,
            move_group_to: None,
            storage_picker: storage::StoragePicker::new(draft, window, cx),
            name,
            scroll: gpui::ScrollHandle::new(),
            profile,
            group,
            connection,
            backspace: backspace::BackspacePicker::new(backspace, cx),
            terminal: terminal_options::TerminalFields::new(
                encoding, theme, draft, messages, window, cx,
            ),
            save_error: None,
            _updates: updates,
        }
    }

    pub(super) fn document(&self, cx: &App) -> Result<Document, InvalidField> {
        let document = self.draft_document(cx)?;
        document.validate()?;
        Ok(document)
    }

    pub(super) fn draft_document(&self, cx: &App) -> Result<Document, InvalidField> {
        let id = self.key.id;
        let name = self.name.read(cx).value();
        let name = name.trim();
        let document = match &self.profile {
            Some(profile) => {
                let host = profile.host.read(cx).value();
                let host = host.trim();
                let port = profile.port.read(cx).value();
                let port = port.trim();
                let port = if port.is_empty() {
                    None
                } else {
                    Some(port.parse().map_err(|_| InvalidField::Port)?)
                };
                Document::Profile {
                    id,
                    name: if name.is_empty() {
                        &host[..host.floor_char_boundary(200)]
                    } else {
                        name
                    }
                    .to_owned(),
                    host: host.to_owned(),
                    port,
                    username: if matches!(self.library, Library::Team(..)) {
                        // Team credentials are saved separately from the shared host document.
                        match self.original.as_ref().or(self.initial.as_ref()) {
                            Some(Document::Profile { username, .. }) => username.clone(),
                            _ => String::new(),
                        }
                    } else {
                        profile
                            .dormant_username
                            .clone()
                            .unwrap_or_else(|| profile.username.read(cx).value().trim().to_owned())
                    },
                    group_id: profile.group_id,
                    backspace: self.backspace.value,
                    jump_hosts: profile.chain.saved.clone(),
                    terminal: alumnus_sync_protocol::TerminalSettings {
                        ssh_disabled: !profile.ssh_enabled,
                        telnet: profile.telnet.settings(cx)?,
                        encoding: self.terminal.encoding,
                        theme: self.terminal.theme,
                        startup_snippet: self.connection.startup_snippet,
                        environment: self.connection.environment.saved.clone(),
                        mosh: self.connection.mosh.enabled,
                    },
                    proxy: self.connection.proxy.saved.clone(),
                    tags: profile.tags.values.clone(),
                    use_host_defaults: profile.use_host_defaults,
                    use_host_credentials: profile.use_host_credentials,
                    prefer_group_credentials: profile.dormant_username.is_some(),
                }
            }
            None => {
                let group = self.group.as_ref().expect("group editor");
                let mut settings = group.value(cx)?;
                settings.backspace = self.backspace.value;
                settings.encoding = self.terminal.encoding;
                settings.theme = self.terminal.theme;
                settings.startup_snippet = self.connection.startup_snippet;
                settings
                    .environment
                    .clone_from(&self.connection.environment.saved);
                settings.mosh = self.connection.mosh.enabled;
                settings.proxy.clone_from(&self.connection.proxy.saved);
                Document::Group {
                    id,
                    name: name.to_owned(),
                    parent_id: group.parent,
                    settings,
                }
            }
        };
        Ok(document)
    }
}

impl Hosts {
    pub(super) fn refresh_synced_host_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((library, key, original, dirty)) = self
            .editor
            .as_ref()
            .filter(|_| self.show_details)
            .and_then(|editor| {
                let original = editor.original.clone()?;
                let dirty = editor.document(cx).ok().as_ref() != Some(&original);
                Some((editor.library, editor.key, original, dirty))
            })
        else {
            return;
        };
        let current = self
            .library_documents(library)
            .iter()
            .find(|record| record.key() == key)
            .cloned();
        if dirty {
            if current.as_ref() == Some(&original) {
                return;
            }
            let conflict = self.text(tr!("conflicts"));
            if let Some(editor) = &mut self.editor {
                editor.save_error.get_or_insert(conflict);
            }
            self.show_details = true;
            cx.notify();
            return;
        }
        if self.credentials_dirty(cx)
            || self.editor.as_ref().is_some_and(|editor| {
                editor.has_invalid_personal_username()
                    || editor.chain().is_some_and(|chain| chain.is_open())
                    || editor.connection.proxy.is_open()
                    || editor.connection.environment.is_open()
                    || editor
                        .profile
                        .as_ref()
                        .is_some_and(|profile| profile.agent_forwarding.saving)
            })
        {
            if current.as_ref() != Some(&original) {
                let conflict = self.text(tr!("conflicts"));
                if let Some(editor) = &mut self.editor {
                    editor.save_error.get_or_insert(conflict);
                }
                self.show_details = true;
                cx.notify();
            }
            return;
        }
        match current {
            Some(record) if record != original => {
                self.replace_editor(record, library, true, window, cx);
            }
            None => self.close_editor(cx),
            _ => {}
        }
    }

    pub(super) fn begin_edit(
        &mut self,
        document: Document,
        library: Library,
        existing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_inspector(window, cx, move |hosts, window, cx| {
            hosts.replace_editor(document, library, existing, window, cx)
        });
    }

    fn replace_editor(
        &mut self,
        document: Document,
        library: Library,
        existing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pending && !self.proxy_saving() {
            self.flush_editor(cx);
            self.selected_host = None;
            let inherited_id = self.profile_group_defaults(library, &document).identity;
            let has_group_identity = self
                .inherited_identity(library, inherited_id, "", cx)
                .is_some();
            self.editor = Some(Editor::new(
                document,
                library,
                has_group_identity,
                existing,
                &self.messages,
                window,
                cx,
            ));
            self.refresh_profile_credentials(window, cx);
            self.refresh_team_credential_storage(cx);
            self.show_details = true;
            self.delete = None;
            self.error = None;
            if !existing {
                self.schedule_editor_save(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn new_profile(
        &mut self,
        host: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_profile_at(host, None, window, cx);
    }

    pub(super) fn new_profile_at(
        &mut self,
        host: String,
        port: Option<u16>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (library, group_id) = match self.scope {
            Scope::Group(library, group) => (library, Some(group)),
            Scope::All => (self.cloud.writable_default_library(), None),
        };
        if !self.cloud.can_write(library) {
            self.error = Some(self.text(tr!("storage_read_only")));
            cx.notify();
            return;
        }
        self.request_new_record(
            Document::Profile {
                id: Uuid::new_v4(),
                name: String::new(),
                host,
                port,
                username: String::new(),
                group_id,
                backspace: None,
                terminal: Default::default(),
                proxy: None,
                tags: Vec::new(),
                jump_hosts: None,
                use_host_defaults: false,
                use_host_credentials: false,
                prefer_group_credentials: false,
            },
            library,
            window,
            cx,
        );
    }

    pub(super) fn new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending || self.shell.workspace != Workspace::Hosts {
            return;
        }
        let (library, parent) = match self.scope {
            Scope::Group(library, id) => (library, Some(id)),
            Scope::All => (self.cloud.writable_default_library(), None),
        };
        self.new_group_in(library, parent, None, window, cx);
    }

    pub(super) fn new_group_in(
        &mut self,
        library: Library,
        parent: Option<Uuid>,
        identity: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.cloud.can_write(library) {
            self.error = Some(self.text(tr!("storage_read_only")));
            cx.notify();
            return;
        }
        self.request_new_record(
            Document::Group {
                id: Uuid::new_v4(),
                name: String::new(),
                parent_id: parent,
                settings: alumnus_sync_protocol::GroupSettings {
                    identity,
                    ..Default::default()
                },
            },
            library,
            window,
            cx,
        );
    }

    pub(super) fn request_new_record(
        &mut self,
        document: Document,
        library: Library,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_inspector(window, cx, move |hosts, window, cx| {
            if !hosts.cloud.can_write(library) {
                return;
            }
            let has_host = matches!(&document, Document::Profile { host, .. } if !host.is_empty());
            let key = document.key();
            if matches!(document, Document::Group { .. }) {
                hosts.switch_tab(None, window, cx);
            }
            hosts.replace_editor(document, library, false, window, cx);
            if let Some(editor) = hosts.editor.as_ref().filter(|editor| editor.key == key) {
                let input = match &editor.profile {
                    Some(profile) if has_host => &profile.username,
                    Some(profile) => &profile.host,
                    None => &editor.name,
                };
                cx.focus_view(input, window);
            }
        });
    }

    pub(super) fn incomplete_inspector(&self, cx: &App) -> Option<IncompleteInspector> {
        match self.shell.workspace {
            Workspace::Hosts => {
                let editor = self.editor.as_ref()?;
                if editor.has_invalid_personal_username() {
                    return Some(IncompleteInspector::Host(editor.draft));
                }
                if !self.show_details
                    || (editor.document(cx).is_ok() && editor.save_error.is_none())
                {
                    return None;
                }
                let initial = editor.original.as_ref().or(editor.initial.as_ref());
                let changed = editor.draft_document(cx).as_ref().ok() != initial
                    || self.credentials_dirty(cx);
                changed.then_some(IncompleteInspector::Host(editor.draft))
            }
            Workspace::Snippets => self
                .incomplete_snippet_draft(cx)
                .map(IncompleteInspector::Snippet),
            Workspace::PortForwarding => self
                .incomplete_forwarding_draft(cx)
                .map(IncompleteInspector::Forwarding),
            _ => None,
        }
    }

    pub(super) fn open_new_inspector(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        open: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.pending || self.proxy_saving() {
            return;
        }
        let Some(draft) = self.incomplete_inspector(cx) else {
            open(self, window, cx);
            return;
        };
        crate::ui::confirmation_dialog::confirm_discard(
            window,
            cx,
            self.messages.clone(),
            move |hosts, window, cx| {
                if hosts.pending
                    || hosts.proxy_saving()
                    || hosts.incomplete_inspector(cx) != Some(draft)
                {
                    return;
                }
                match draft {
                    IncompleteInspector::Host(id) => {
                        hosts.autosave.discard_draft(id);
                        hosts.editor = None;
                        hosts.close_editor(cx);
                    }
                    IncompleteInspector::Snippet(id) => {
                        hosts.autosave.discard_draft(id);
                        hosts.discard_snippet_editor(cx);
                    }
                    IncompleteInspector::Forwarding(id) => {
                        hosts.autosave.discard_draft(id);
                        hosts.close_forwarding(cx);
                    }
                }
                open(hosts, window, cx);
            },
        );
    }

    pub(super) fn show_validation_error(&mut self, field: InvalidField, cx: &mut Context<Self>) {
        self.error = Some(self.validation_message(field));
        cx.notify();
    }

    pub(super) fn validation_message(&self, field: InvalidField) -> String {
        match field {
            InvalidField::Name => self.text(tr!("name_invalid")),
            InvalidField::Host => self.text(tr!("host_invalid")),
            InvalidField::Port => self.text(tr!("port_invalid")),
            InvalidField::Username => self.text(tr!("username_invalid")),
            InvalidField::Tags => self.text(tr!("tags_invalid")),
            InvalidField::JumpHosts => self.text(tr!("host_chain_invalid")),
            InvalidField::Proxy => self.text(tr!("proxy_endpoint_invalid")),
            InvalidField::Environment => self.text(tr!("environment_invalid")),
            InvalidField::ParentGroup => self.text(tr!("invalid_parent_group")),
            InvalidField::Credential => self.text(tr!("private_vault_error")),
            InvalidField::Script => self.text(tr!("snippet_script_invalid")),
            InvalidField::SnippetTargets => self.text(tr!("snippet_targets_invalid")),
            InvalidField::SnippetInputs => self.text(tr!("snippet_inputs_invalid")),
        }
    }
}
