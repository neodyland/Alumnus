use std::collections::HashSet;

use alumnus_client_core::{
    credentials::{
        CredentialMove, MoveFailure, MovedIdentityLogin, ProfileCredentials, ProfilePreferences,
        profile_target_in,
    },
    replica::{MoveDestination, RecordMove, StorageMove},
    store::Store,
};
use alumnus_sync_protocol::{Document, EntityKey, TelnetSettings};
use serde_json::json;

use super::*;
use crate::agents::{Clearable, HostOptions, Reply, Request, ipc::Incoming};
use crate::hosts::{
    cloud_panel,
    storage::{assign_new_id, load_detached_proxies},
};

pub(super) struct PendingHostCall {
    pub(super) tool: &'static str,
    pub(super) host: Option<String>,
    pub(super) reply: tokio::sync::oneshot::Sender<Reply>,
    pub(super) credentials: Option<HostCredentialUpdate>,
    pub(super) cancel: tokio_util::sync::CancellationToken,
    pub(super) state: super::PendingCommit,
}

impl PendingHostCall {
    pub(super) fn new(
        tool: &'static str,
        host: Option<String>,
        reply: tokio::sync::oneshot::Sender<Reply>,
        credentials: Option<HostCredentialUpdate>,
    ) -> Self {
        Self {
            tool,
            host,
            reply,
            credentials,
            cancel: tokio_util::sync::CancellationToken::new(),
            state: super::PendingCommit::new(),
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct HostCredentialUpdate {
    pub(super) username: Option<Option<String>>,
    pub(super) key: Option<Option<Uuid>>,
    pub(super) clear_login: bool,
}

impl HostCredentialUpdate {
    fn is_empty(&self) -> bool {
        self.username.is_none() && self.key.is_none() && !self.clear_login
    }

    fn from_options(options: &HostOptions, team: bool) -> Self {
        let mut update = Self::default();
        if team && let Some(input) = options.username.as_ref() {
            let username = input.trim();
            if username.is_empty() {
                update.username = Some(None);
                update.clear_login = true;
            } else {
                update.username = Some(Some(username.to_owned()));
            }
        }
        update.key = key_update(options);
        update
    }
}

fn key_update(options: &HostOptions) -> Option<Option<Uuid>> {
    match &options.key_id {
        Some(Clearable::Set(id)) => Some(Some(*id)),
        Some(Clearable::Clear) => Some(None),
        None => None,
    }
}

impl Library {
    pub(super) fn agent_id(self) -> String {
        match self {
            Self::Local => "local".to_owned(),
            Self::Cloud(connection) => connection.to_string(),
            Self::Team(connection, team) => format!("{connection}/{team}"),
        }
    }
}

pub(super) fn parse_library_id(value: &str) -> Result<Library, String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("local") {
        return Ok(Library::Local);
    }
    let parse = |value: &str| {
        Uuid::parse_str(value).map_err(|_| {
            "Invalid library. Use local, a connection UUID, or connection/team UUIDs.".to_owned()
        })
    };
    let Some((connection, rest)) = value.split_once('/') else {
        return parse(value).map(Library::Cloud);
    };
    if rest.contains('/') {
        return Err(
            "Invalid library. Use local, a connection UUID, or connection/team UUIDs.".to_owned(),
        );
    }
    Ok(Library::Team(parse(connection)?, parse(rest)?))
}

fn apply_host_options(
    document: &mut Document,
    address: Option<&str>,
    options: &HostOptions,
    update_username: bool,
) -> Result<(), String> {
    let Document::Profile {
        host: host_field,
        name: name_field,
        port: port_field,
        username: username_field,
        group_id,
        backspace,
        terminal,
        proxy,
        tags,
        jump_hosts,
        use_host_defaults,
        use_host_credentials,
        prefer_group_credentials,
        ..
    } = document
    else {
        return Err("SSH profile unavailable".into());
    };

    if let Some(address) = address {
        let address = address.trim();
        if address.is_empty() {
            return Err("Address cannot be empty".into());
        }
        *host_field = address.to_owned();
    }
    if let Some(name) = options.name.as_ref() {
        let name = name.trim();
        *name_field = if name.is_empty() {
            host_field[..host_field.floor_char_boundary(200)].to_owned()
        } else {
            name.to_owned()
        };
    }
    if update_username && let Some(username) = options.username.as_ref() {
        *username_field = username.trim().to_owned();
        if options.prefer_group_credentials.is_none() {
            *prefer_group_credentials = false;
        }
    }
    if let Some(port) = options.port.as_ref() {
        *port_field = port.clone().into_option();
    }
    if let Some(group) = options.group_id.as_ref() {
        let group = group.clone().into_option();
        *group_id = group;
        if group.is_none() && options.prefer_group_credentials.is_none() {
            *prefer_group_credentials = false;
        }
    }
    if let Some(mode) = options.backspace.as_ref() {
        *backspace = mode.clone().into_option();
    }
    if let Some(enabled) = options.ssh_enabled {
        terminal.ssh_disabled = !enabled;
    }
    if options.telnet_enabled == Some(false) {
        if options.telnet_port.is_some()
            || options.telnet_encoding.is_some()
            || options.telnet_theme.is_some()
        {
            return Err("Cannot change Telnet settings while Telnet is disabled".into());
        }
        terminal.telnet = None;
    } else {
        let ensure_telnet = options.telnet_enabled == Some(true)
            || options.telnet_port.is_some()
            || options
                .telnet_encoding
                .as_ref()
                .is_some_and(|value| matches!(value, Clearable::Set(_)))
            || options
                .telnet_theme
                .as_ref()
                .is_some_and(|value| matches!(value, Clearable::Set(_)));
        if ensure_telnet {
            terminal.telnet.get_or_insert_with(TelnetSettings::default);
        }
        if let Some(telnet) = terminal.telnet.as_mut() {
            if let Some(port) = options.telnet_port {
                telnet.port = port;
            }
            if let Some(encoding) = options.telnet_encoding.as_ref() {
                telnet.encoding = encoding.clone().into_option();
            }
            if let Some(theme) = options.telnet_theme.as_ref() {
                telnet.theme = theme.clone().into_option();
            }
        }
    }
    if let Some(encoding) = options.encoding.as_ref() {
        terminal.encoding = encoding.clone().into_option();
    }
    if let Some(theme) = options.theme.as_ref() {
        terminal.theme = theme.clone().into_option();
    }
    if let Some(snippet) = options.startup_snippet.as_ref() {
        terminal.startup_snippet = snippet.clone().into_option();
    }
    if let Some(environment) = options.environment.as_ref() {
        if options.clear_environment {
            return Err("Cannot combine environment variables with clearing them".into());
        }
        terminal.environment = environment.clone();
    } else if options.clear_environment {
        terminal.environment.clear();
    }
    if let Some(mosh) = options.mosh.as_ref() {
        terminal.mosh = mosh.clone().into_option();
    }
    if let Some(proxy_settings) = options.proxy.as_ref() {
        *proxy = proxy_settings.clone().into_option();
    }
    if let Some(values) = options.tags.as_ref() {
        if options.clear_tags {
            return Err("Cannot combine tags with clearing tags".into());
        }
        *tags = values.clone();
    } else if options.clear_tags {
        tags.clear();
    }
    if let Some(hops) = options.jump_hosts.as_ref() {
        *jump_hosts = hops.clone().into_option();
    }
    if let Some(value) = options.use_host_defaults {
        *use_host_defaults = value;
    }
    if let Some(value) = options.use_host_credentials {
        *use_host_credentials = value;
    }
    if let Some(value) = options.prefer_group_credentials {
        *prefer_group_credentials = value;
    }
    Ok(())
}

fn has_profile(records: &[Document], id: Uuid) -> bool {
    records
        .iter()
        .any(|record| matches!(record, Document::Profile { id: record_id, .. } if *record_id == id))
}

fn has_group(records: &[Document], id: Uuid) -> bool {
    records
        .iter()
        .any(|record| matches!(record, Document::Group { id: record_id, .. } if *record_id == id))
}

fn has_snippet(records: &[Document], id: Uuid) -> bool {
    records
        .iter()
        .any(|record| matches!(record, Document::Snippet { id: record_id, .. } if *record_id == id))
}

fn forbidden_selected_host_change(original: &Document, updated: &Document) -> bool {
    let (
        Document::Profile {
            username,
            group_id,
            terminal: original_terminal,
            proxy,
            jump_hosts,
            use_host_defaults,
            use_host_credentials,
            prefer_group_credentials,
            ..
        },
        Document::Profile {
            username: updated_username,
            group_id: updated_group_id,
            terminal: updated_terminal,
            proxy: updated_proxy,
            jump_hosts: updated_jump_hosts,
            use_host_defaults: updated_use_host_defaults,
            use_host_credentials: updated_use_host_credentials,
            prefer_group_credentials: updated_prefer_group_credentials,
            ..
        },
    ) = (original, updated)
    else {
        return true;
    };
    username != updated_username
        || group_id != updated_group_id
        || proxy != updated_proxy
        || jump_hosts != updated_jump_hosts
        || use_host_defaults != updated_use_host_defaults
        || use_host_credentials != updated_use_host_credentials
        || prefer_group_credentials != updated_prefer_group_credentials
        || original_terminal.telnet != updated_terminal.telnet
        || original_terminal.startup_snippet != updated_terminal.startup_snippet
        || original_terminal.environment != updated_terminal.environment
        || original_terminal.mosh != updated_terminal.mosh
}

impl Hosts {
    fn validate_jump_hosts_authorized(
        &self,
        library: Library,
        document: &Document,
    ) -> Result<(), String> {
        let Document::Profile { jump_hosts, .. } = document else {
            return Err("SSH profile unavailable".into());
        };
        let Some(hops) = jump_hosts else {
            return Ok(());
        };
        let records = self.library_documents(library);
        for hop in hops {
            if !has_profile(records, *hop) {
                return Err("Jump host not found in the selected vault".into());
            }
            let host_id = RecentHost { library, id: *hop }.agent_id();
            if self.authorized_agent_host(&host_id).is_none() {
                return Err(
                    "Jump host unavailable or not authorized. Use hosts_list for current IDs."
                        .into(),
                );
            }
        }
        Ok(())
    }

    fn validate_profile_references(
        &self,
        library: Library,
        document: &Document,
    ) -> Result<(), String> {
        let Document::Profile {
            group_id, terminal, ..
        } = document
        else {
            return Err("SSH profile unavailable".into());
        };
        let records = self.library_documents(library);
        if let Some(group) = group_id
            && !has_group(records, *group)
        {
            return Err("Group not found in the selected vault".into());
        }
        if let Some(snippet) = terminal.startup_snippet
            && !has_snippet(records, snippet)
        {
            return Err("Startup snippet not found in the selected vault".into());
        }
        self.validate_jump_hosts_authorized(library, document)
    }

    fn validate_explicit_references(
        &self,
        library: Library,
        document: &Document,
        options: &HostOptions,
    ) -> Result<(), String> {
        let Document::Profile {
            group_id,
            terminal,
            jump_hosts,
            ..
        } = document
        else {
            return Err("SSH profile unavailable".into());
        };
        let records = self.library_documents(library);
        if matches!(options.group_id, Some(Clearable::Set(_)))
            && let Some(group) = group_id
            && !has_group(records, *group)
        {
            return Err("Group not found in the selected vault".into());
        }
        if matches!(options.startup_snippet, Some(Clearable::Set(_)))
            && let Some(snippet) = terminal.startup_snippet
            && !has_snippet(records, snippet)
        {
            return Err("Startup snippet not found in the selected vault".into());
        }
        if matches!(options.jump_hosts, Some(Clearable::Set(_))) && jump_hosts.is_some() {
            self.validate_jump_hosts_authorized(library, document)?;
        }
        Ok(())
    }

    fn agent_host_editor_open(&self, library: Library, id: Uuid) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|editor| editor.library == library && editor.key.id == id)
    }
}

type MoveWorkResult = Result<
    (
        Result<(Vec<Document>, bool), MoveFailure>,
        Vec<(Library, cloud_panel::ReplicaView)>,
    ),
    MoveFailure,
>;

#[derive(Default)]
struct MoveCredentialPlan {
    username: Option<Option<String>>,
    key: Option<Option<Uuid>>,
    clear_login: bool,
}

impl MoveCredentialPlan {
    fn from_options(options: &HostOptions, source_team: bool, destination_team: bool) -> Self {
        let username = options.username.as_ref().and_then(|input| {
            let input = input.trim();
            if destination_team {
                Some((!input.is_empty()).then(|| input.to_owned()))
            } else if source_team {
                Some(None)
            } else {
                None
            }
        });
        let clear_login = destination_team
            && options
                .username
                .as_deref()
                .is_some_and(|value| value.trim().is_empty());
        Self {
            username,
            key: key_update(options),
            clear_login,
        }
    }

    fn needs_current(&self) -> bool {
        self.username.is_some() || self.key.is_some() || self.clear_login
    }
}

impl Hosts {
    pub(super) fn fail_pending_host_calls(&mut self, message: &str, cx: &mut Context<Self>) {
        let mut retained = BTreeMap::new();
        for (draft, call) in std::mem::take(&mut self.agents.pending_host_calls) {
            if call.state.cancel() {
                call.cancel.cancel();
                self.send_agent_reply(
                    call.tool,
                    call.host,
                    Err(message.to_owned()),
                    call.reply,
                    cx,
                );
            } else {
                retained.insert(draft, call);
            }
        }
        self.agents.pending_host_calls = retained;
    }

    pub(super) fn handle_host_management(
        &mut self,
        call: Incoming,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if call.cancelled.is_cancelled() {
            return;
        }
        let Incoming {
            request,
            reply,
            cancelled: _,
        } = call;
        let tool = request.tool();
        let target = request.target().map(str::to_owned);
        if self.storage_busy()
            || self.incomplete_inspector(cx).is_some()
            || !self.agents.pending_host_calls.is_empty()
            || !self.agents.pending_forwarding_calls.is_empty()
        {
            self.send_agent_reply(
                tool,
                target,
                Err("Alumnus is busy or has unsaved changes".into()),
                reply,
                cx,
            );
            return;
        }
        match request {
            Request::HostsAdd { address, options } => {
                self.agent_host_add(tool, address, *options, reply, cx)
            }
            Request::HostsUpdate {
                host,
                address,
                options,
            } => self.agent_host_update(tool, host, address, *options, reply, cx),
            Request::HostsDelete { host } => self.agent_host_delete(tool, host, window, reply, cx),
            _ => self.send_agent_reply(
                tool,
                target,
                Err("Unsupported host operation".into()),
                reply,
                cx,
            ),
        }
    }

    fn validate_agent_key(&self, options: &HostOptions, cx: &Context<Self>) -> Result<(), String> {
        let Some(Clearable::Set(id)) = &options.key_id else {
            return Ok(());
        };
        if self
            .keychain
            .read(cx)
            .entries()
            .iter()
            .any(|entry| entry.id == *id)
        {
            Ok(())
        } else {
            Err("SSH key not found".into())
        }
    }

    fn saved_host_reply(&self, library: Library, document: &Document) -> Reply {
        self.agent_host_document_json(library, document)
            .map(|host| Ok(json!({"host": host})))
            .unwrap_or_else(|| Err("SSH profile unavailable".into()))
    }

    fn agent_host_document_json(
        &self,
        library: Library,
        document: &Document,
    ) -> Option<serde_json::Value> {
        let Document::Profile {
            id, name, terminal, ..
        } = document
        else {
            return None;
        };
        if !self.cloud.can_read(library) {
            return None;
        }
        let (_, target) = self.effective_profile_target(library, document)?;
        Some(json!({
            "id": RecentHost { library, id: *id }.agent_id(),
            "name": ui::visible_text(if name.is_empty() { &target.host } else { name }, false),
            "address": target.host,
            "port": target.port,
            "vault": library.label(self),
            "library": library.agent_id(),
            "ssh_enabled": !terminal.ssh_disabled,
        }))
    }

    fn agent_host_add(
        &mut self,
        tool: &'static str,
        address: String,
        options: HostOptions,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let library = match options.library.as_deref() {
            Some(value) => match parse_library_id(value) {
                Ok(library) => library,
                Err(error) => {
                    return self.send_agent_reply(tool, None, Err(error), reply, cx);
                }
            },
            None => self.cloud.writable_default_library(),
        };
        if self.library_store.database.is_none() {
            return self.send_agent_reply(
                tool,
                None,
                Err("Storage is unavailable".into()),
                reply,
                cx,
            );
        }
        if !self.cloud.can_write(library) {
            return self.send_agent_reply(
                tool,
                None,
                Err("The selected storage location is read-only".into()),
                reply,
                cx,
            );
        }
        if let Err(error) = self.validate_agent_key(&options, cx) {
            return self.send_agent_reply(tool, None, Err(error), reply, cx);
        }
        let team = matches!(library, Library::Team(..));
        let address = address.trim();
        if address.is_empty() {
            return self.send_agent_reply(
                tool,
                None,
                Err("Address cannot be empty".into()),
                reply,
                cx,
            );
        }
        let address = address.to_owned();
        let name = options
            .name
            .as_ref()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| address[..address.floor_char_boundary(200)].to_owned());
        let mut document = Document::Profile {
            id: Uuid::new_v4(),
            name,
            host: address,
            port: None,
            username: if team {
                String::new()
            } else {
                options
                    .username
                    .as_ref()
                    .map(|username| username.trim().to_owned())
                    .unwrap_or_default()
            },
            group_id: None,
            backspace: None,
            terminal: Default::default(),
            proxy: None,
            tags: Vec::new(),
            jump_hosts: None,
            use_host_defaults: false,
            use_host_credentials: false,
            prefer_group_credentials: false,
        };
        if let Err(error) = apply_host_options(&mut document, None, &options, !team) {
            return self.send_agent_reply(tool, None, Err(error), reply, cx);
        }
        if let Err(error) = document.validate().map_err(|error| error.to_string()) {
            return self.send_agent_reply(tool, None, Err(error), reply, cx);
        }
        if let Err(error) = self.validate_profile_references(library, &document) {
            return self.send_agent_reply(tool, None, Err(error), reply, cx);
        }
        let credentials = HostCredentialUpdate::from_options(&options, team);
        let credentials = (!credentials.is_empty()).then_some(credentials);
        let host_id = RecentHost {
            library,
            id: document.key().id,
        }
        .agent_id();
        let draft = Uuid::new_v4();
        self.agents.pending_host_calls.insert(
            draft,
            PendingHostCall::new(tool, Some(host_id), reply, credentials),
        );
        if !self.queue_agent_host_save(library, draft, None, document, cx)
            && let Some(call) = self.agents.pending_host_calls.remove(&draft)
        {
            self.send_agent_reply(
                call.tool,
                call.host,
                Err("The selected storage location is unavailable".into()),
                call.reply,
                cx,
            );
        } else if let Some(call) = self.agents.pending_host_calls.get(&draft) {
            call.state.commit();
        }
    }

    fn agent_host_update(
        &mut self,
        tool: &'static str,
        host: String,
        address: Option<String>,
        options: HostOptions,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let Some(authorized) = self.authorized_management_host(&host) else {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("Host unavailable or not authorized. Use hosts_list for current IDs.".into()),
                reply,
                cx,
            );
        };
        let source = authorized.profile.library;
        let Some(original) = self.saved_host(authorized.profile).cloned() else {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("SSH profile unavailable".into()),
                reply,
                cx,
            );
        };
        if self.agent_host_editor_open(source, original.key().id) {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err(
                    "Close the host editor in Alumnus before changing this host from AI Agents."
                        .into(),
                ),
                reply,
                cx,
            );
        }
        let destination = match options.library.as_deref() {
            Some(value) => match parse_library_id(value) {
                Ok(library) => library,
                Err(error) => {
                    return self.send_agent_reply(tool, Some(host), Err(error), reply, cx);
                }
            },
            None => source,
        };
        if self.library_store.database.is_none() {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("Storage is unavailable".into()),
                reply,
                cx,
            );
        }
        if !self.cloud.can_write(source) || !self.cloud.can_write(destination) {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("The host vault is read-only".into()),
                reply,
                cx,
            );
        }
        if source != destination && self.cloud.same_vault(source, destination) {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("Source and destination storage are the same vault".into()),
                reply,
                cx,
            );
        }
        if let Err(error) = self.validate_agent_key(&options, cx) {
            return self.send_agent_reply(tool, Some(host), Err(error), reply, cx);
        }
        let selected_only = self
            .agents
            .access
            .as_ref()
            .is_some_and(Access::selected_only);
        let source_team = matches!(source, Library::Team(..));
        let destination_team = matches!(destination, Library::Team(..));
        let moving = source != destination;
        if selected_only && moving {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("Moving a selected host requires All SSH hosts, All except blocked, or reapplying the host in Alumnus AI Agents settings.".into()),
                reply,
                cx,
            );
        }
        let mut document = original.clone();
        let update_document_username = !(source_team && destination_team);
        if let Err(error) = apply_host_options(
            &mut document,
            address.as_deref(),
            &options,
            update_document_username,
        ) {
            return self.send_agent_reply(tool, Some(host), Err(error), reply, cx);
        }
        if let Err(error) = document.validate().map_err(|error| error.to_string()) {
            return self.send_agent_reply(tool, Some(host), Err(error), reply, cx);
        }

        if !moving {
            if let Err(error) = self.validate_profile_references(destination, &document) {
                return self.send_agent_reply(tool, Some(host), Err(error), reply, cx);
            }
            let credentials = HostCredentialUpdate::from_options(&options, destination_team);
            let credentials = (!credentials.is_empty()).then_some(credentials);
            if selected_only {
                if credentials.is_some() {
                    return self.send_agent_reply(
                        tool,
                        Some(host),
                        Err("Changing SSH credentials for a selected host requires All SSH hosts, All except blocked, or reapplying the host in Alumnus AI Agents settings.".into()),
                        reply,
                        cx,
                    );
                }
                if forbidden_selected_host_change(&original, &document) {
                    return self.send_agent_reply(
                        tool,
                        Some(host),
                        Err("Changing SSH username, jump hosts, proxy, group inheritance, or terminal environment settings for a selected host requires All SSH hosts, All except blocked, or reapplying the host in Alumnus AI Agents settings.".into()),
                        reply,
                        cx,
                    );
                }
            }
            let changed = document != original;
            if !changed && credentials.is_none() {
                let result = self.saved_host_reply(destination, &document);
                return self.send_agent_reply(tool, Some(host), result, reply, cx);
            }
            let draft = Uuid::new_v4();
            self.agents.pending_host_calls.insert(
                draft,
                PendingHostCall::new(tool, Some(host), reply, credentials.clone()),
            );
            if changed {
                if !self.queue_agent_host_save(destination, draft, Some(original), document, cx)
                    && let Some(call) = self.agents.pending_host_calls.remove(&draft)
                {
                    self.send_agent_reply(
                        call.tool,
                        call.host,
                        Err("The selected storage location is unavailable".into()),
                        call.reply,
                        cx,
                    );
                } else if let Some(call) = self.agents.pending_host_calls.get(&draft) {
                    call.state.commit();
                }
            } else if let Some(update) = credentials {
                if let Some(call) = self.agents.pending_host_calls.get(&draft) {
                    call.state.commit();
                }
                self.spawn_agent_credential_task(draft, destination, document, update, cx);
            }
            return;
        }

        if let Err(error) = self.validate_explicit_references(destination, &document, &options) {
            return self.send_agent_reply(tool, Some(host), Err(error), reply, cx);
        }
        let credential_plan =
            MoveCredentialPlan::from_options(&options, source_team, destination_team);
        assign_new_id(&mut document);
        let transfer = StorageMove::hosts(vec![RecordMove {
            source: original.clone(),
            destination: document,
        }]);
        self.start_agent_host_move(
            tool,
            host,
            reply,
            source,
            destination,
            original,
            transfer,
            credential_plan,
            cx,
        );
    }

    fn fail_agent_host_prepare(&mut self, draft: Uuid, message: String, cx: &mut Context<Self>) {
        self.pending = false;
        self.moving_storage = false;
        if let Some(call) = self.agents.pending_host_calls.remove(&draft) {
            self.send_agent_reply(call.tool, call.host, Err(message), call.reply, cx);
        }
        self.finish_library_write(false, cx);
        cx.notify();
    }

    fn abort_cancelled_agent_host_move(&mut self, cx: &mut Context<Self>) {
        self.pending = false;
        self.moving_storage = false;
        self.finish_library_write(false, cx);
        cx.notify();
    }

    #[expect(clippy::too_many_arguments)]
    fn start_agent_host_move(
        &mut self,
        tool: &'static str,
        host: String,
        reply: tokio::sync::oneshot::Sender<Reply>,
        source: Library,
        destination: Library,
        original: Document,
        transfer: StorageMove,
        credential_plan: MoveCredentialPlan,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.library_store.database.clone() else {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("Storage is unavailable".into()),
                reply,
                cx,
            );
        };
        let (Some(source_scope), Some(destination_scope)) = (
            self.credential_scope(source),
            self.credential_scope(destination),
        ) else {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("Could not resolve credential storage".into()),
                reply,
                cx,
            );
        };
        if self.effective_profile_target(source, &original).is_none() {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("SSH profile unavailable".into()),
                reply,
                cx,
            );
        }
        let draft = Uuid::new_v4();
        self.agents
            .pending_host_calls
            .insert(draft, PendingHostCall::new(tool, Some(host), reply, None));
        self.pending = true;
        self.moving_storage = true;
        cx.notify();

        let lookups = self.proxy_move_lookups(source, &transfer);
        let available: HashSet<_> = self
            .keychain
            .read(cx)
            .identity_options(destination.personal_connection())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        if lookups.is_empty() {
            self.prepare_agent_host_move(
                draft,
                source,
                destination,
                original,
                transfer,
                credential_plan,
                source_scope,
                destination_scope,
                store,
                Ok(Vec::new()),
                cx,
            );
            return;
        }
        let work = self.runtime.spawn_blocking(move || {
            load_detached_proxies(lookups, &available)
                .map_err(|_| "Could not load host proxy credentials".to_owned())
        });
        cx.spawn(async move |this, cx| {
            let detached = work
                .await
                .unwrap_or_else(|_| Err("Could not load host proxy credentials".into()));
            let _ = this.update(cx, |hosts, cx| {
                hosts.prepare_agent_host_move(
                    draft,
                    source,
                    destination,
                    original,
                    transfer,
                    credential_plan,
                    source_scope,
                    destination_scope,
                    store,
                    detached,
                    cx,
                );
            });
        })
        .detach();
    }

    #[expect(clippy::too_many_arguments)]
    fn prepare_agent_host_move(
        &mut self,
        draft: Uuid,
        source: Library,
        destination: Library,
        original: Document,
        mut transfer: StorageMove,
        credential_plan: MoveCredentialPlan,
        source_scope: String,
        destination_scope: String,
        store: Store,
        detached: Result<Vec<EntityKey>, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.agents.pending_host_calls.contains_key(&draft) {
            self.abort_cancelled_agent_host_move(cx);
            return;
        }
        let detached = match detached {
            Ok(detached) => detached,
            Err(error) => return self.fail_agent_host_prepare(draft, error, cx),
        };
        let references =
            self.prepare_move_references(source, destination, &mut transfer, &detached, cx);
        let Some(destination_document) =
            transfer.items().next().map(|item| item.destination.clone())
        else {
            return self.fail_agent_host_prepare(draft, "SSH profile unavailable".into(), cx);
        };
        if let Err(error) = destination_document
            .validate()
            .map_err(|error| error.to_string())
        {
            return self.fail_agent_host_prepare(draft, error, cx);
        }
        let Some((source_id, source_target)) = self.effective_profile_target(source, &original)
        else {
            return self.fail_agent_host_prepare(draft, "SSH profile unavailable".into(), cx);
        };
        let Some((destination_id, destination_target)) =
            profile_target_in(&destination_document, self.library_documents(destination))
        else {
            return self.fail_agent_host_prepare(draft, "SSH profile unavailable".into(), cx);
        };
        let (Some(from), Some(edited), Some(destination_association)) = (
            self.association(source, source_id, &source_target),
            self.association(source, source_id, &destination_target),
            self.association(destination, destination_id, &destination_target),
        ) else {
            return self.fail_agent_host_prepare(
                draft,
                "Could not resolve credential storage".into(),
                cx,
            );
        };
        let same_target = from == edited;
        let source_preferences = ProfilePreferences::new(&source_scope, &original, &source_target);
        let linked_login = if matches!(source, Library::Team(..)) {
            self.keychain
                .read(cx)
                .linked_username(&from)
                .map(|username| {
                    let username = username.to_owned();
                    let retained = references.identities.iter().any(|edit| {
                        edit.identity.username == username
                            && edit
                                .identity
                                .links
                                .iter()
                                .any(|link| link.association == destination_association)
                    });
                    MovedIdentityLogin { username, retained }
                })
        } else {
            None
        };
        let proxy_identities = self
            .keychain
            .read(cx)
            .identity_options(destination.personal_connection())
            .into_iter()
            .map(|(id, _)| id)
            .collect::<HashSet<_>>();
        let telnet_moves = match (
            crate::credentials::telnet_profile_id(&source_scope, &original),
            crate::credentials::telnet_profile_id(&destination_scope, &destination_document),
        ) {
            (Some(from), Some(to)) if from != to => {
                if original.telnet_endpoint() != destination_document.telnet_endpoint() {
                    return self.fail_agent_host_prepare(
                        draft,
                        "Telnet settings must be saved before moving the host".into(),
                        cx,
                    );
                }
                Some((from, to))
            }
            _ => None,
        };
        let login_source = self.keychain.read(cx).login_vault(source.connection());
        let login_destination = self.keychain.read(cx).login_vault(destination.connection());
        let source_replica = self.cloud.replica(source).cloned();
        let destination_replica = self.cloud.replica(destination).cloned();
        let authorization = self.cloud.move_authorization(destination);
        let Some((state, cancel)) = self
            .agents
            .pending_host_calls
            .get(&draft)
            .map(|call| (call.state.clone(), call.cancel.clone()))
        else {
            self.abort_cancelled_agent_host_move(cx);
            return;
        };
        self.cloud.cancel_library_sync(source);
        self.cloud.cancel_library_sync(destination);

        let work = self.runtime.spawn(async move {
            if cancel.is_cancelled() || state.is_cancelled() {
                return Err(MoveFailure::Write);
            }
            let mut identity_links = Vec::with_capacity(references.identities.len());
            for identity in references.identities {
                identity_links.push(
                    identity
                        .vault
                        .prepare_identity_link_edit(identity.previous, identity.identity)
                        .await
                        .map_err(|_| MoveFailure::Credentials)?,
                );
            }
            if cancel.is_cancelled() || state.is_cancelled() {
                return Err(MoveFailure::Write);
            }
            let mut transfer = transfer;
            transfer.set_identity_link_edits(identity_links);
            let telnet = if let Some((from, to)) = telnet_moves {
                Some(
                    alumnus_client_core::private_vault::TelnetTransfer::prepare(
                        login_source.ok_or(MoveFailure::Credentials)?,
                        login_destination.ok_or(MoveFailure::Credentials)?,
                        vec![(from, to)],
                    )
                    .await
                    .map_err(|_| MoveFailure::Credentials)?,
                )
            } else {
                None
            };
            if cancel.is_cancelled() || state.is_cancelled() {
                if let Some(telnet) = telnet {
                    telnet.finish(false).await;
                }
                return Err(MoveFailure::Write);
            }
            let current = if credential_plan.needs_current() {
                let fingerprint = store
                    .saved_host_key(&destination_target.host, destination_target.port)
                    .await
                    .ok()
                    .flatten()
                    .map(|key| key.fingerprint);
                let load_association = from.clone();
                let clear_login = credential_plan.clear_login;
                Some(
                    tokio::task::spawn_blocking(
                        move || -> Result<ProfileCredentials, MoveFailure> {
                            let mut credentials = if clear_login {
                                ProfileCredentials::default()
                            } else {
                                ProfileCredentials::load(&load_association)
                                    .map_err(|_| MoveFailure::Credentials)?
                                    .unwrap_or_default()
                            };
                            if let Some(username) = credential_plan.username {
                                credentials.username = username;
                            }
                            if let Some(key) = credential_plan.key {
                                credentials.key = key;
                                if key.is_some()
                                    && let Some(fingerprint) = fingerprint
                                {
                                    credentials.host_fingerprint = Some(fingerprint);
                                }
                            }
                            Ok(credentials)
                        },
                    )
                    .await
                    .map_err(|_| MoveFailure::Credentials)??,
                )
            } else {
                None
            };
            if cancel.is_cancelled() || state.is_cancelled() || !state.commit() {
                if let Some(telnet) = telnet {
                    telnet.finish(false).await;
                }
                return Err(MoveFailure::Write);
            }
            let credentials = vec![CredentialMove {
                from,
                current,
                password_edited: false,
                same_target,
                port_changed: !same_target
                    && alumnus_client_core::store::canonical_host(&source_target.host)
                        == alumnus_client_core::store::canonical_host(&destination_target.host)
                    && source_target.username == destination_target.username,
                source_target,
                source_id,
                source_scope,
                destination_connection: destination.connection(),
                destination_id,
                destination_scope,
                destination_target,
                source_team: matches!(source, Library::Team(..)),
                destination_team: matches!(destination, Library::Team(..)),
                linked_login,
                source_preferences,
                proxy_identities: proxy_identities.into_iter().collect(),
            }];
            let mut result = if let Some(replica) = &destination_replica
                && (matches!(destination, Library::Team(_, _)) || source_replica.is_some())
            {
                let Some(authorization) = authorization else {
                    if let Some(telnet) = telnet {
                        telnet.finish(false).await;
                    }
                    return Err(MoveFailure::Offline);
                };
                let mut authorization = authorization.lock().await;
                replica
                    .move_into_vault_with_credentials(
                        source_replica.as_deref(),
                        transfer,
                        credentials,
                        &mut authorization,
                    )
                    .await
            } else {
                let replica = source_replica
                    .as_ref()
                    .or(destination_replica.as_ref())
                    .ok_or(MoveFailure::Write)?;
                let direction = if destination == Library::Local {
                    MoveDestination::Local
                } else {
                    MoveDestination::Cloud
                };
                replica
                    .move_with_credentials(direction, transfer, credentials)
                    .await
            };
            if let Some(telnet) = telnet {
                match &mut result {
                    Ok((_, cleaned)) => *cleaned &= telnet.finish(true).await,
                    Err(MoveFailure::Unconfirmed) => {}
                    Err(_) => {
                        telnet.finish(false).await;
                    }
                }
            }
            let mut views = Vec::new();
            for (library, replica) in [(source, source_replica), (destination, destination_replica)]
            {
                let view = match replica {
                    Some(replica) => cloud_panel::read_replica(&replica).await.ok(),
                    None => store
                        .local_documents()
                        .await
                        .ok()
                        .map(cloud_panel::ReplicaView::local),
                };
                if let Some(view) = view {
                    views.push((library, view));
                }
            }
            Ok::<_, MoveFailure>((result, views))
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await.unwrap_or(Err(MoveFailure::Write));
            let _ = this.update(cx, |hosts, cx| {
                hosts.finish_agent_host_move(
                    draft,
                    source,
                    destination,
                    source_id,
                    destination_id,
                    destination_document,
                    outcome,
                    cx,
                );
            });
        })
        .detach();
    }

    #[expect(clippy::too_many_arguments)]
    fn finish_agent_host_move(
        &mut self,
        draft: Uuid,
        source: Library,
        destination: Library,
        source_id: Uuid,
        destination_id: Uuid,
        fallback_document: Document,
        outcome: MoveWorkResult,
        cx: &mut Context<Self>,
    ) {
        self.pending = false;
        self.moving_storage = false;
        let Some(call) = self.agents.pending_host_calls.remove(&draft) else {
            self.finish_library_write(true, cx);
            cx.notify();
            return;
        };
        let (result, views) = outcome.unwrap_or_else(|error| (Err(error), Vec::new()));
        for (library, view) in views {
            self.publish_library(library, view);
        }
        let (success, reply, activity_host) = match result {
            Ok((documents, cleaned)) => {
                self.keychain
                    .update(cx, |keychain, cx| keychain.refresh_private(cx));
                self.reconcile_forwarding_connections(cx);
                if !cleaned {
                    self.error = Some(self.text(tr!("host_credentials_remove_failed")));
                }
                let document = documents.into_iter().next().unwrap_or(fallback_document);
                if self.library_store.is_starred(source, source_id) {
                    self.save_stars(
                        vec![
                            (source.host_star(source_id), false),
                            (destination.host_star(destination_id), true),
                        ],
                        cx,
                    );
                }
                for recent in &mut self.shell.recent_hosts {
                    if recent.library == source && recent.id == source_id {
                        recent.library = destination;
                        recent.id = destination_id;
                    }
                }
                let host_id = RecentHost {
                    library: destination,
                    id: destination_id,
                }
                .agent_id();
                (
                    true,
                    self.saved_host_reply(destination, &document),
                    Some(host_id),
                )
            }
            Err(error) => {
                let message = match error {
                    MoveFailure::Changed => "The host changed while it was being moved",
                    MoveFailure::Credentials => "Could not move host credentials",
                    MoveFailure::UnverifiedSource => {
                        "Verify the source host key before moving the host"
                    }
                    MoveFailure::Write => "Could not move the host",
                    MoveFailure::Offline => "The destination vault is offline",
                    MoveFailure::Unconfirmed => "The destination vault did not confirm the move",
                };
                (false, Err(message.to_owned()), None)
            }
        };
        self.finish_library_write(success, cx);
        self.refresh_synced_editors = true;
        self.send_agent_reply(
            call.tool,
            activity_host.or(call.host),
            reply,
            call.reply,
            cx,
        );
        cx.notify();
    }

    fn agent_host_delete(
        &mut self,
        tool: &'static str,
        host: String,
        window: &mut Window,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let Some(authorized) = self.authorized_management_host(&host) else {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("Host unavailable or not authorized. Use hosts_list for current IDs.".into()),
                reply,
                cx,
            );
        };
        let library = authorized.profile.library;
        if !self.cloud.can_write(library) {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err("The host vault is read-only".into()),
                reply,
                cx,
            );
        }
        if self.agent_host_editor_open(library, authorized.profile.id) {
            return self.send_agent_reply(
                tool,
                Some(host),
                Err(
                    "Close the host editor in Alumnus before deleting this host from AI Agents."
                        .into(),
                ),
                reply,
                cx,
            );
        }
        let host_result = Self::host_json(&authorized);
        let target_id = authorized.profile.id;
        let ids = HashSet::from([target_id]);
        let draft = Uuid::new_v4();
        let pending = PendingHostCall::new(tool, Some(host), reply, None);
        let state = pending.state.clone();
        self.agents.pending_host_calls.insert(draft, pending);
        let finished = Box::new(
            move |hosts: &mut Hosts,
                  removed: Option<std::collections::HashSet<alumnus_sync_protocol::EntityKey>>,
                  _: &mut Window,
                  cx: &mut Context<Hosts>| {
                let Some(call) = hosts.agents.pending_host_calls.remove(&draft) else {
                    return;
                };
                let result = if removed.is_some_and(|removed| {
                    removed.contains(&alumnus_sync_protocol::EntityKey {
                        kind: alumnus_sync_protocol::EntityKind::Profile,
                        id: target_id,
                    })
                }) {
                    Ok(json!({"deleted": host_result}))
                } else {
                    Err("Could not delete host".into())
                };
                hosts.send_agent_reply(call.tool, call.host, result, call.reply, cx);
            },
        );
        if self.remove_hosts(library, &ids, window, cx, Some(state), finished) {
            return;
        }
        if let Some(call) = self.agents.pending_host_calls.remove(&draft) {
            self.send_agent_reply(
                call.tool,
                call.host,
                Err("Cannot delete host right now".into()),
                call.reply,
                cx,
            );
        }
    }

    pub(in crate::hosts) fn finish_agent_host_save(
        &mut self,
        draft: Uuid,
        library: Library,
        document: &Document,
        cx: &mut Context<Self>,
    ) {
        self.refresh_synced_editors = true;
        let Some(credentials) = self
            .agents
            .pending_host_calls
            .get(&draft)
            .and_then(|call| call.credentials.clone())
        else {
            let Some(call) = self.agents.pending_host_calls.remove(&draft) else {
                return;
            };
            let result = self.saved_host_reply(library, document);
            self.send_agent_reply(call.tool, call.host, result, call.reply, cx);
            return;
        };
        self.spawn_agent_credential_task(draft, library, document.clone(), credentials, cx);
    }

    pub(in crate::hosts) fn finish_agent_host_failure(
        &mut self,
        draft: Uuid,
        message: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(call) = self.agents.pending_host_calls.remove(&draft) {
            self.send_agent_reply(call.tool, call.host, Err(message), call.reply, cx);
        }
    }

    fn spawn_agent_credential_task(
        &mut self,
        draft: Uuid,
        library: Library,
        document: Document,
        update: HostCredentialUpdate,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.library_store.database.clone() else {
            self.finish_agent_host_credentials(
                draft,
                library,
                document,
                Err("Storage is unavailable".into()),
                cx,
            );
            return;
        };
        let Some((id, target)) = self.effective_profile_target(library, &document) else {
            self.finish_agent_host_credentials(
                draft,
                library,
                document,
                Err("SSH profile unavailable".into()),
                cx,
            );
            return;
        };
        let Some(association) = self.association(library, id, &target) else {
            self.finish_agent_host_credentials(
                draft,
                library,
                document,
                Err("Could not resolve credential storage".into()),
                cx,
            );
            return;
        };
        let connection = library.connection();
        let work = self.runtime.spawn(async move {
            let fingerprint = store
                .saved_host_key(&target.host, target.port)
                .await
                .ok()
                .flatten()
                .map(|key| key.fingerprint);
            let load_association = association.clone();
            let credentials =
                tokio::task::spawn_blocking(move || -> Result<ProfileCredentials, String> {
                    let mut credentials = if update.clear_login {
                        ProfileCredentials::default()
                    } else {
                        ProfileCredentials::load(&load_association)
                            .map_err(|_| "Could not load saved credentials".to_owned())?
                            .unwrap_or_default()
                    };
                    if let Some(username) = update.username {
                        credentials.username = username;
                    }
                    if let Some(key) = update.key {
                        credentials.key = key;
                        if key.is_some()
                            && let Some(fingerprint) = fingerprint
                        {
                            credentials.host_fingerprint = Some(fingerprint);
                        }
                    }
                    Ok(credentials)
                })
                .await
                .map_err(|_| "Credential task failed".to_owned())??;
            credentials
                .save_for_connection(&store, connection, association)
                .await
                .map_err(|_| "Could not save credentials".to_owned())
        });
        cx.spawn(async move |this, cx| {
            let result = work
                .await
                .unwrap_or_else(|_| Err("Credential task failed".to_owned()));
            let _ = this.update(cx, |hosts, cx| {
                hosts.finish_agent_host_credentials(draft, library, document, result, cx);
            });
        })
        .detach();
    }

    fn finish_agent_host_credentials(
        &mut self,
        draft: Uuid,
        library: Library,
        document: Document,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self.agents.pending_host_calls.remove(&draft) else {
            return;
        };
        let reply = match result {
            Ok(()) => self.saved_host_reply(library, &document),
            Err(error) => Err(format!(
                "Host saved, but credentials could not be updated: {error}"
            )),
        };
        self.send_agent_reply(call.tool, call.host, reply, call.reply, cx);
    }
}

#[cfg(test)]
mod tests {
    use alumnus_sync_protocol::{
        BackspaceMode, EnvironmentVariable, ProxyKind, ProxySettings, TerminalEncoding,
        TerminalTheme,
    };

    use super::*;

    fn profile() -> Document {
        Document::Profile {
            id: Uuid::new_v4(),
            name: "Old".into(),
            host: "old.example".into(),
            port: Some(22),
            username: "old".into(),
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
    fn agent_library_ids_round_trip() {
        let connection = Uuid::new_v4();
        let team = Uuid::new_v4();
        for library in [
            Library::Local,
            Library::Cloud(connection),
            Library::Team(connection, team),
        ] {
            assert_eq!(parse_library_id(&library.agent_id()), Ok(library));
        }
        assert!(parse_library_id("not-a-library").is_err());
        assert!(parse_library_id("local/extra").is_err());
    }

    #[test]
    fn agent_host_options_apply_to_the_profile() {
        let mut document = profile();
        let options = HostOptions {
            name: Some("Build".into()),
            port: Some(Clearable::Set(2222)),
            backspace: Some(Clearable::Set(BackspaceMode::ControlH)),
            ssh_enabled: Some(false),
            telnet_enabled: Some(true),
            telnet_port: Some(2323),
            telnet_encoding: Some(Clearable::Set(TerminalEncoding::ShiftJis)),
            telnet_theme: Some(Clearable::Set(TerminalTheme::Hacker)),
            encoding: Some(Clearable::Set(TerminalEncoding::EucJp)),
            theme: Some(Clearable::Set(TerminalTheme::Graphite)),
            environment: Some(vec![EnvironmentVariable {
                name: "A".into(),
                value: "1".into(),
            }]),
            mosh: Some(Clearable::Set(true)),
            proxy: Some(Clearable::Set(ProxySettings {
                kind: ProxyKind::Socks5,
                host: "proxy.example".into(),
                port: 1080,
                requires_authentication: false,
            })),
            tags: Some(vec!["prod".into()]),
            jump_hosts: Some(Clearable::Clear),
            use_host_defaults: Some(true),
            use_host_credentials: Some(true),
            prefer_group_credentials: Some(true),
            ..Default::default()
        };
        apply_host_options(&mut document, Some(" new.example "), &options, true).unwrap();
        document.validate().unwrap();
        let Document::Profile {
            name,
            host,
            port,
            backspace,
            terminal,
            proxy,
            tags,
            jump_hosts,
            use_host_defaults,
            use_host_credentials,
            prefer_group_credentials,
            ..
        } = document
        else {
            unreachable!()
        };
        assert_eq!(name, "Build");
        assert_eq!(host, "new.example");
        assert_eq!(port, Some(2222));
        assert_eq!(backspace, Some(BackspaceMode::ControlH));
        assert!(terminal.ssh_disabled);
        let telnet = terminal.telnet.expect("telnet settings");
        assert_eq!(telnet.port, 2323);
        assert_eq!(telnet.encoding, Some(TerminalEncoding::ShiftJis));
        assert_eq!(telnet.theme, Some(TerminalTheme::Hacker));
        assert_eq!(terminal.encoding, Some(TerminalEncoding::EucJp));
        assert_eq!(terminal.theme, Some(TerminalTheme::Graphite));
        assert_eq!(terminal.environment.len(), 1);
        assert_eq!(terminal.mosh, Some(true));
        assert!(proxy.is_some_and(|proxy| proxy.kind == ProxyKind::Socks5 && proxy.port == 1080));
        assert_eq!(tags, ["prod"]);
        assert_eq!(jump_hosts, None);
        assert!(use_host_defaults && use_host_credentials && prefer_group_credentials);
    }

    #[test]
    fn clearing_profile_options_removes_optional_values() {
        let mut document = profile();
        let options = HostOptions {
            port: Some(Clearable::Clear),
            backspace: Some(Clearable::Clear),
            telnet_enabled: Some(false),
            encoding: Some(Clearable::Clear),
            theme: Some(Clearable::Clear),
            startup_snippet: Some(Clearable::Clear),
            environment: None,
            clear_environment: true,
            mosh: Some(Clearable::Clear),
            proxy: Some(Clearable::Clear),
            tags: None,
            clear_tags: true,
            jump_hosts: Some(Clearable::Clear),
            ..Default::default()
        };
        let Document::Profile {
            terminal,
            jump_hosts,
            ..
        } = &mut document
        else {
            unreachable!()
        };
        terminal.telnet = Some(TelnetSettings::default());
        terminal.environment.push(EnvironmentVariable {
            name: "A".into(),
            value: "1".into(),
        });
        terminal.startup_snippet = Some(Uuid::new_v4());
        *jump_hosts = Some(vec![Uuid::new_v4()]);
        apply_host_options(&mut document, None, &options, true).unwrap();
        let Document::Profile {
            port,
            backspace,
            terminal,
            proxy,
            tags,
            jump_hosts,
            ..
        } = document
        else {
            unreachable!()
        };
        assert_eq!(port, None);
        assert_eq!(backspace, None);
        assert_eq!(terminal.telnet, None);
        assert_eq!(terminal.encoding, None);
        assert_eq!(terminal.theme, None);
        assert_eq!(terminal.startup_snippet, None);
        assert!(terminal.environment.is_empty());
        assert_eq!(terminal.mosh, None);
        assert_eq!(proxy, None);
        assert!(tags.is_empty());
        assert_eq!(jump_hosts, None);
    }
}
