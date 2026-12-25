use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Instant,
};

use alumnus_sync_protocol::{
    Document, EntityKey, EntityKind, Forwarding, ForwardingEndpoint, ForwardingMode,
};
use gpui::{App, Entity, FocusHandle, ScrollHandle, Subscription, Task, Window, prelude::*};
use gpui_component::input::InputState;
use uuid::Uuid;

use super::super::{Hosts, Library, Workspace};
use crate::{
    sessions::{Session, SessionEvent, SessionTabStatus},
    tr,
    ui::{PanelMotion, storage_select::StorageSelect},
};

pub(in crate::hosts) type RuleKey = (Library, Uuid);

pub(in crate::hosts) struct WorkspaceState {
    pub(super) editor: Option<Editor>,
    pub(super) open: bool,
    pub(super) motion: PanelMotion,
    pub(super) records_scroll: ScrollHandle,
    pub(super) panel_scroll: ScrollHandle,
    pub(super) list_focus: FocusHandle,
    pub(super) connections: HashMap<RuleKey, Connection>,
    pub(super) agent_connections: HashSet<RuleKey>,
    pub(super) shown_connection: Option<RuleKey>,
    pub(super) selected: Option<RuleKey>,
    pub(super) save_timer: Option<Task<()>>,
    pub(super) error: Option<String>,
}

impl WorkspaceState {
    pub(in crate::hosts) fn new(cx: &mut App) -> Self {
        Self {
            list_focus: cx.focus_handle(),
            editor: None,
            open: false,
            motion: PanelMotion::default(),
            records_scroll: ScrollHandle::new(),
            panel_scroll: ScrollHandle::new(),
            connections: HashMap::new(),
            agent_connections: HashSet::new(),
            shown_connection: None,
            selected: None,
            save_timer: None,
            error: None,
        }
    }
}

pub(super) struct Connection {
    pub(super) session: Entity<Session>,
    pub(super) ssh_host: Uuid,
    _observe: Subscription,
    _events: Subscription,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Step {
    Type,
    Listen,
    Host,
    Destination,
    Form,
}

pub(super) struct Editor {
    pub(super) id: Uuid,
    pub(super) library: Library,
    pub(super) original: Option<Document>,
    pub(super) mode: ForwardingMode,
    pub(super) name: Entity<InputState>,
    pub(super) bind: Entity<InputState>,
    pub(super) port: Entity<InputState>,
    pub(super) destination: Entity<InputState>,
    pub(super) destination_port: Entity<InputState>,
    pub(super) search: Entity<InputState>,
    pub(super) ssh_host: Option<Uuid>,
    pub(super) storage: StorageSelect<Library>,
    pub(super) step: Step,
    pub(super) picking_host: bool,
    pub(super) wizard: bool,
    pub(super) entered: Instant,
    _inputs: Vec<Subscription>,
}

impl Editor {
    pub(super) fn listen(&self, cx: &App) -> Option<SocketAddr> {
        let bind = self.bind.read(cx).value();
        let address = match bind.trim() {
            "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
            address => alumnus_sync_protocol::unbracket_host(address)
                .parse()
                .ok()?,
        };
        let port = field_port(&self.port, cx)?;
        Some(SocketAddr::new(address, port))
    }

    pub(super) fn destination(&self, cx: &App) -> Option<ForwardingEndpoint> {
        let input = self.destination.read(cx).value();
        let host = alumnus_sync_protocol::unbracket_host(input.trim()).to_owned();
        let endpoint = ForwardingEndpoint {
            host,
            port: field_port(&self.destination_port, cx)?,
        };
        endpoint.is_valid().then_some(endpoint)
    }

    pub(super) fn document(&self, cx: &App) -> Option<Document> {
        if self.ssh_host.is_none()
            && !matches!(
                self.original,
                Some(Document::ForwardingRule { ssh_host: None, .. })
            )
        {
            return None;
        }
        let document = Document::ForwardingRule {
            id: self.id,
            name: self.name.read(cx).value().trim().to_owned(),
            ssh_host: self.ssh_host,
            forwarding: Forwarding {
                mode: self.mode,
                listen: self.listen(cx)?,
                destination: match self.mode {
                    ForwardingMode::Dynamic => None,
                    _ => Some(self.destination(cx)?),
                },
            },
        };
        document.validate().is_ok().then_some(document)
    }

    pub(super) fn advance(&mut self, step: Step) {
        self.step = step;
        self.picking_host = false;
        self.entered = Instant::now();
    }

    pub(super) fn next_step(&self) -> Step {
        match (self.mode, self.step) {
            (ForwardingMode::Remote, Step::Type) => Step::Host,
            (ForwardingMode::Remote, Step::Host) | (_, Step::Type) => Step::Listen,
            (ForwardingMode::Remote, Step::Listen) | (ForwardingMode::Local, Step::Host) => {
                Step::Destination
            }
            (_, Step::Listen) => Step::Host,
            _ => Step::Form,
        }
    }

    pub(super) fn back_step(&self) -> Step {
        match (self.mode, self.step) {
            (ForwardingMode::Remote, Step::Listen) => Step::Host,
            (ForwardingMode::Remote, Step::Destination) => Step::Listen,
            (ForwardingMode::Remote, Step::Host) => Step::Type,
            (_, Step::Destination) => Step::Host,
            (_, Step::Host) => Step::Listen,
            (ForwardingMode::Dynamic, Step::Form) => Step::Host,
            (_, Step::Form) => Step::Destination,
            _ => Step::Type,
        }
    }
}

fn field_port(field: &Entity<InputState>, cx: &App) -> Option<u16> {
    field
        .read(cx)
        .value()
        .trim()
        .parse()
        .ok()
        .filter(|port| *port != 0)
}

impl Hosts {
    pub(in crate::hosts) fn forwarding_host(
        &self,
        library: Library,
        id: Uuid,
    ) -> Option<&Document> {
        self.library_documents(library)
            .iter()
            .find(|doc| doc.ssh_enabled() && doc.key().id == id)
    }

    pub(super) fn new_forwarding(
        &mut self,
        mode: ForwardingMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_inspector(window, cx, move |hosts, window, cx| {
            let default = hosts.cloud.default_library();
            let library = if hosts.cloud.can_write(default) {
                default
            } else {
                Library::Local
            };
            hosts.edit_forwarding(library, mode, None, window, cx);
        });
    }

    pub(super) fn edit_forwarding(
        &mut self,
        library: Library,
        mode: ForwardingMode,
        original: Option<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending
            || self.library_store.database.is_none()
            || self.shell.workspace != Workspace::PortForwarding
        {
            return;
        }
        let (id, ssh_host, name, bind, port, destination, destination_port, step) = match &original
        {
            Some(Document::ForwardingRule {
                id,
                name,
                ssh_host,
                forwarding,
            }) => (
                *id,
                *ssh_host,
                name.clone(),
                forwarding.listen.ip().to_string(),
                forwarding.listen.port().to_string(),
                forwarding
                    .destination
                    .as_ref()
                    .map(|target| target.host.clone())
                    .unwrap_or_default(),
                forwarding
                    .destination
                    .as_ref()
                    .map(|target| target.port.to_string())
                    .unwrap_or_default(),
                Step::Form,
            ),
            Some(_) => return,
            None => (
                Uuid::new_v4(),
                None,
                self.forwarding_default_name(mode),
                "127.0.0.1".into(),
                String::new(),
                String::new(),
                String::new(),
                Step::Type,
            ),
        };
        let [name, bind, port, destination, destination_port, search] = [
            name,
            bind,
            port,
            destination,
            destination_port,
            String::new(),
        ]
        .map(|value| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(value, window, cx);
                input
            })
        });
        let inputs = [
            &name,
            &bind,
            &port,
            &destination,
            &destination_port,
            &search,
        ]
        .map(|input| {
            cx.observe(input, |hosts, _, cx| {
                hosts.forwarding.error = None;
                hosts.schedule_forwarding_save(cx);
                cx.notify();
            })
        })
        .into_iter()
        .collect();
        let mut storage =
            StorageSelect::new(window, cx, move |hosts: &mut Hosts, target, _, cx| {
                if let Some(editor) = &mut hosts.forwarding.editor
                    && editor.id == id
                    && editor.original.is_none()
                    && editor.library != target
                {
                    editor.library = target;
                    editor.ssh_host = None;
                    hosts.forwarding.error = None;
                    cx.notify();
                }
            });
        storage.refresh(self.writable_storage_options(library), library, window, cx);
        self.forwarding.shown_connection = None;
        self.forwarding.selected = Some((library, id));
        self.forwarding.save_timer = None;
        self.forwarding.open = true;
        self.forwarding.error = None;
        self.forwarding.panel_scroll = ScrollHandle::new();
        self.forwarding.editor = Some(Editor {
            id,
            library,
            original,
            mode,
            name,
            bind,
            port,
            destination,
            destination_port,
            search,
            ssh_host,
            storage,
            step,
            picking_host: false,
            wizard: step == Step::Type,
            entered: Instant::now(),
            _inputs: inputs,
        });
        cx.notify();
    }

    pub(in crate::hosts) fn incomplete_forwarding_draft(&self, cx: &App) -> Option<Uuid> {
        let editor = self.forwarding.editor.as_ref()?;
        let modified = if let Some(original) = &editor.original {
            editor.document(cx).as_ref() != Some(original)
        } else {
            editor.ssh_host.is_some()
                || !editor.port.read(cx).value().is_empty()
                || editor.bind.read(cx).value() != "127.0.0.1"
                || editor.name.read(cx).value() != self.forwarding_default_name(editor.mode)
                || !editor.destination.read(cx).value().is_empty()
                || !editor.destination_port.read(cx).value().is_empty()
        };
        (self.forwarding.open && modified && editor.document(cx).is_none()).then_some(editor.id)
    }

    pub(in crate::hosts) fn refresh_synced_forwarding_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((library, id, original, dirty, picking_host)) = self
            .forwarding
            .editor
            .as_ref()
            .filter(|_| self.forwarding.open)
            .and_then(|editor| {
                let original = editor.original.clone()?;
                let dirty = editor.document(cx).as_ref() != Some(&original);
                Some((
                    editor.library,
                    editor.id,
                    original,
                    dirty,
                    editor.picking_host,
                ))
            })
        else {
            return;
        };
        if picking_host {
            return;
        }
        let current = self
            .library_documents(library)
            .iter()
            .find(
                |record| matches!(record, Document::ForwardingRule { id: rule, .. } if *rule == id),
            )
            .cloned();
        if dirty {
            if current.as_ref() == Some(&original) {
                return;
            }
            let conflict = self.text(tr!("conflicts"));
            self.forwarding.error.get_or_insert(conflict);
            cx.notify();
            return;
        }
        match current {
            Some(record)
                if record != original && matches!(record, Document::ForwardingRule { .. }) =>
            {
                let Document::ForwardingRule { forwarding, .. } = &record else {
                    unreachable!()
                };
                let mode = forwarding.mode;
                self.edit_forwarding(library, mode, Some(record), window, cx);
            }
            None => {
                self.close_forwarding(cx);
                self.forwarding.editor = None;
                self.forwarding.selected = None;
            }
            _ => {}
        }
    }

    pub(in crate::hosts) fn close_forwarding(&mut self, cx: &mut Context<Self>) {
        self.flush_forwarding(cx);
        self.forwarding.open = false;
        self.forwarding.motion.set_open(false);
        cx.notify();
    }

    pub(in crate::hosts) fn flush_forwarding(&mut self, cx: &mut Context<Self>) {
        if self.forwarding.save_timer.take().is_some() {
            self.save_forwarding(cx);
        }
    }

    pub(super) fn schedule_forwarding_save(&mut self, cx: &mut Context<Self>) {
        self.forwarding.save_timer = None;
        if !self.forwarding.open
            || self.forwarding.editor.as_ref().is_none_or(|editor| {
                editor.step != Step::Form
                    || editor.picking_host
                    || editor
                        .document(cx)
                        .as_ref()
                        .is_none_or(|doc| Some(doc) == editor.original.as_ref())
            })
        {
            return;
        }
        self.forwarding.save_timer = Some(crate::ui::debounce_save(cx, |hosts, cx| {
            hosts.forwarding.save_timer = None;
            hosts.save_forwarding(cx);
        }));
    }

    pub(super) fn save_forwarding(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.forwarding.editor else {
            return;
        };
        let Some(document) = editor.document(cx) else {
            return;
        };
        let (library, id, original) = (editor.library, editor.id, editor.original.clone());
        if editor
            .ssh_host
            .is_some_and(|ssh_host| self.forwarding_host(library, ssh_host).is_none())
        {
            self.forwarding.error = Some(self.text(tr!("forwarding_host_missing")));
            cx.notify();
            return;
        }
        self.forwarding.error = None;
        self.queue_forwarding_save(library, id, original, document, cx);
    }

    pub(in crate::hosts) fn finish_forwarding_save(
        &mut self,
        library: Library,
        previous: Option<&Document>,
        document: &Document,
        cx: &mut Context<Self>,
    ) {
        let id = document.key().id;
        if matches!(
            (previous, document),
            (
                Some(Document::ForwardingRule { ssh_host: previous_host, forwarding: previous, .. }),
                Document::ForwardingRule { ssh_host, forwarding, .. }
            ) if ssh_host != previous_host || forwarding != previous
        ) {
            self.stop_forwarding((library, id), cx);
        }
        if let Some(editor) = &mut self.forwarding.editor
            && editor.library == library
            && editor.id == id
        {
            editor.original = Some(document.clone());
        }
    }

    pub(in crate::hosts) fn forwarding_save_error(&mut self, draft: Uuid, message: String) {
        if self
            .forwarding
            .editor
            .as_ref()
            .is_some_and(|editor| editor.id == draft)
        {
            self.forwarding.error = Some(message);
        } else {
            self.error = Some(message);
        }
    }

    pub(in crate::hosts) fn start_forwarding(
        &mut self,
        key: RuleKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.start_forwarding_session(key, window, cx, true);
    }

    fn disconnect_forwarding(&mut self, key: RuleKey, cx: &mut Context<Self>) {
        self.forwarding.agent_connections.remove(&key);
        if let Some(connection) = self.forwarding.connections.remove(&key) {
            connection
                .session
                .update(cx, |session, cx| session.disconnect(cx));
        }
    }

    fn start_forwarding_session(
        &mut self,
        key: RuleKey,
        window: &mut Window,
        cx: &mut Context<Self>,
        reveal: bool,
    ) -> Result<(), String> {
        let (library, id) = key;
        self.forwarding.agent_connections.remove(&key);
        let Some(Document::ForwardingRule {
            ssh_host,
            forwarding,
            ..
        }) = self
            .library_documents(library)
            .iter()
            .find(|doc| matches!(doc, Document::ForwardingRule { id: rule, .. } if *rule == id))
            .cloned()
        else {
            return Err("Forwarding rule unavailable".into());
        };
        let Some((ssh_host, profile)) = ssh_host.and_then(|id| {
            self.forwarding_host(library, id)
                .map(|profile| (id, profile))
        }) else {
            let message = self.text(tr!("forwarding_host_missing"));
            if reveal {
                self.forwarding.error = Some(message.clone());
                cx.notify();
            }
            return Err(message);
        };
        let Some(session) = self.create_service_session(
            library,
            profile,
            crate::hosts::tabs::ServiceSession::Forwarding(id, forwarding),
            window,
            cx,
        ) else {
            return Err("Could not start port forwarding".into());
        };
        if reveal {
            self.stop_forwarding(key, cx);
            self.forwarding.editor = None;
            self.forwarding.error = None;
            self.forwarding.open = true;
            self.forwarding.shown_connection = Some(key);
            self.forwarding.selected = Some(key);
        } else {
            self.disconnect_forwarding(key, cx);
        }
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        let events =
            cx.subscribe_in(
                &session,
                window,
                move |hosts, _, event, window, cx| match event {
                    SessionEvent::Close => hosts.stop_forwarding(key, cx),
                    SessionEvent::EditHost if hosts.forwarding.shown_connection == Some(key) => {
                        let profile = hosts.forwarding_host(library, ssh_host).cloned();
                        hosts.switch_workspace_then(
                            Workspace::Hosts,
                            window,
                            cx,
                            move |hosts, window, cx| {
                                if let Some(profile) = profile {
                                    hosts.edit_record_card(library, &profile, window, cx);
                                }
                            },
                        );
                    }
                    SessionEvent::AddKey if hosts.forwarding.shown_connection == Some(key) => {
                        hosts.open_keychain_new_key(window, cx);
                    }
                    _ => {}
                },
            );
        self.forwarding.connections.insert(
            key,
            Connection {
                session: session.clone(),
                ssh_host,
                _observe: observe,
                _events: events,
            },
        );
        session.update(cx, |session, cx| {
            session.activate(reveal, window, cx);
            if !reveal {
                session.start_if_ready(window, cx);
            }
        });
        cx.notify();
        Ok(())
    }

    pub(in crate::hosts) fn stop_forwarding(&mut self, key: RuleKey, cx: &mut Context<Self>) {
        self.disconnect_forwarding(key, cx);
        if self.forwarding.shown_connection == Some(key) {
            self.forwarding.shown_connection = None;
            self.close_forwarding(cx);
        }
        cx.notify();
    }

    pub(in crate::hosts) fn forwarding_rule_editor_open(&self, library: Library, id: Uuid) -> bool {
        self.forwarding
            .editor
            .as_ref()
            .is_some_and(|editor| editor.library == library && editor.id == id)
    }

    pub(in crate::hosts) fn forwarding_status(&self, key: RuleKey, cx: &App) -> &'static str {
        let Some(connection) = self.forwarding.connections.get(&key) else {
            return "stopped";
        };
        let session = connection.session.read(cx);
        if session.forwarding_active() {
            "active"
        } else if session.forwarding_closed() {
            if session.tab_status() == SessionTabStatus::Failed {
                "failed"
            } else {
                "stopped"
            }
        } else if session.tab_status() == SessionTabStatus::AwaitingInput {
            "awaiting_user"
        } else {
            "starting"
        }
    }

    pub(in crate::hosts) fn forwarding_message(&self, key: RuleKey, cx: &App) -> Option<String> {
        let status = self.forwarding_status(key, cx);
        let connection = self.forwarding.connections.get(&key)?;
        matches!(status, "failed" | "awaiting_user").then(|| connection.session.read(cx).status())
    }

    pub(in crate::hosts) fn start_agent_forwarding(
        &mut self,
        key: RuleKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(connection) = self.forwarding.connections.get(&key)
            && !connection.session.read(cx).forwarding_closed()
        {
            return Ok(());
        }
        self.start_forwarding_session(key, window, cx, false)?;
        self.forwarding.agent_connections.insert(key);
        Ok(())
    }

    pub(in crate::hosts) fn stop_agent_forwarding_rule(
        &mut self,
        key: RuleKey,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(connection) = self.forwarding.connections.get(&key)
            && !self.forwarding.agent_connections.contains(&key)
        {
            return if connection.session.read(cx).forwarding_closed() {
                Ok(())
            } else {
                Err("The forwarding tunnel was started manually in Alumnus".into())
            };
        }
        self.stop_forwarding(key, cx);
        Ok(())
    }

    pub(in crate::hosts) fn stop_agent_forwarding(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<_> = self.forwarding.agent_connections.iter().copied().collect();
        for key in keys {
            self.stop_forwarding(key, cx);
        }
    }

    pub(in crate::hosts) fn forwarding_removed(
        &mut self,
        library: Library,
        key: EntityKey,
        cx: &mut Context<Self>,
    ) {
        if key.kind == EntityKind::ForwardingRule {
            self.stop_forwarding((library, key.id), cx);
            if self.forwarding.selected == Some((library, key.id)) {
                self.forwarding.selected = None;
            }
            if self
                .forwarding
                .editor
                .as_ref()
                .is_some_and(|editor| editor.library == library && editor.id == key.id)
            {
                self.close_forwarding(cx);
            }
        } else if key.kind == EntityKind::Profile {
            let keys: Vec<_> = self
                .forwarding
                .connections
                .iter()
                .filter(|((scope, _), connection)| {
                    *scope == library && connection.ssh_host == key.id
                })
                .map(|(rule, _)| *rule)
                .collect();
            for rule in keys {
                self.stop_forwarding(rule, cx);
            }
        }
    }

    pub(in crate::hosts) fn reconcile_forwarding_connections(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<_> =
            self.forwarding
                .connections
                .iter()
                .filter_map(|(key, entry)| {
                    let rule_exists = self.library_documents(key.0).iter().any(
                        |doc| matches!(doc, Document::ForwardingRule { id, .. } if *id == key.1),
                    );
                    (!(rule_exists && self.forwarding_host(key.0, entry.ssh_host).is_some()))
                        .then_some(*key)
                })
                .collect();
        for key in missing {
            self.stop_forwarding(key, cx);
        }
    }

    pub(in crate::hosts) fn disconnect_cloud_forwarding(
        &mut self,
        connection: Uuid,
        cx: &mut Context<Self>,
    ) {
        let keys: Vec<_> = self
            .forwarding
            .connections
            .keys()
            .copied()
            .filter(|(library, _)| library.connection() == Some(connection))
            .collect();
        for key in keys {
            self.stop_forwarding(key, cx);
        }
        if self
            .forwarding
            .editor
            .as_ref()
            .is_some_and(|editor| editor.library.connection() == Some(connection))
        {
            self.close_forwarding(cx);
        }
    }
}

impl Hosts {
    pub(super) fn forwarding_default_name(&self, mode: ForwardingMode) -> String {
        match mode {
            ForwardingMode::Local => self.text(tr!("forwarding_local_rule")),
            ForwardingMode::Remote => self.text(tr!("forwarding_remote_rule")),
            ForwardingMode::Dynamic => self.text(tr!("forwarding_dynamic_rule")),
        }
    }

    pub(super) fn forwarding_title(&self, mode: ForwardingMode) -> String {
        match mode {
            ForwardingMode::Local => self.text(tr!("forwarding_local_title")),
            ForwardingMode::Remote => self.text(tr!("forwarding_remote_title")),
            ForwardingMode::Dynamic => self.text(tr!("forwarding_dynamic_title")),
        }
    }

    pub(super) fn forwarding_mode(&self, mode: ForwardingMode) -> String {
        match mode {
            ForwardingMode::Local => self.text(tr!("forwarding_local")),
            ForwardingMode::Remote => self.text(tr!("forwarding_remote")),
            ForwardingMode::Dynamic => self.text(tr!("forwarding_dynamic")),
        }
    }
}

pub(super) fn host_label(doc: &Document) -> String {
    match doc {
        Document::Profile { name, host, .. } if name.is_empty() => host.clone(),
        Document::Profile { name, .. } => name.clone(),
        _ => String::new(),
    }
}
