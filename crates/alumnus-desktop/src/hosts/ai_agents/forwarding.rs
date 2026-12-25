use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

use alumnus_sync_protocol::{
    Document, EntityKey, EntityKind, Forwarding, ForwardingEndpoint, ForwardingMode,
};
use serde_json::{Value, json};

use super::hosts::parse_library_id;
use super::*;
use crate::{
    agents::{Reply, Request, ipc::Incoming},
    hosts::forwarding::RuleKey,
};

pub(super) struct PendingForwardingCall {
    pub(super) tool: &'static str,
    pub(super) host: Option<String>,
    pub(super) reply: tokio::sync::oneshot::Sender<Reply>,
    pub(super) state: super::PendingCommit,
}

impl PendingForwardingCall {
    pub(super) fn new(
        tool: &'static str,
        host: Option<String>,
        reply: tokio::sync::oneshot::Sender<Reply>,
    ) -> Self {
        Self {
            tool,
            host,
            reply,
            state: super::PendingCommit::new(),
        }
    }
}

struct AddArgs {
    host: String,
    name: Option<String>,
    mode: Option<ForwardingMode>,
    listen_address: Option<String>,
    listen_port: u16,
    destination_host: Option<String>,
    destination_port: Option<u16>,
}

struct UpdateArgs {
    rule: String,
    host: Option<String>,
    name: Option<String>,
    mode: Option<ForwardingMode>,
    listen_address: Option<String>,
    listen_port: Option<u16>,
    destination_host: Option<String>,
    destination_port: Option<u16>,
}

struct RuleChanges<'a> {
    host: Option<&'a str>,
    name: Option<&'a str>,
    mode: Option<ForwardingMode>,
    listen_address: Option<&'a str>,
    listen_port: Option<u16>,
    destination_host: Option<&'a str>,
    destination_port: Option<u16>,
}

fn rule_agent_id(library: Library, id: Uuid) -> String {
    format!("{}/{}", library.agent_id(), id)
}

fn parse_rule_id(value: &str) -> Result<RuleKey, String> {
    let value = value.trim();
    let Some((scope, id)) = value.rsplit_once('/') else {
        return Err("Invalid forwarding rule ID".into());
    };
    let library = parse_library_id(scope)?;
    let id = Uuid::parse_str(id).map_err(|_| "Invalid forwarding rule ID".to_owned())?;
    Ok((library, id))
}

fn mode_name(mode: ForwardingMode) -> &'static str {
    match mode {
        ForwardingMode::Local => "local",
        ForwardingMode::Remote => "remote",
        ForwardingMode::Dynamic => "dynamic",
    }
}

fn default_rule_name(mode: ForwardingMode) -> &'static str {
    match mode {
        ForwardingMode::Local => "Local rule",
        ForwardingMode::Remote => "Remote rule",
        ForwardingMode::Dynamic => "Dynamic rule",
    }
}

fn parse_bind_address(value: &str) -> Result<IpAddr, String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("localhost") {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    alumnus_sync_protocol::unbracket_host(value)
        .parse()
        .map_err(|_| "Invalid bind address. Use an IP address or localhost.".to_owned())
}

fn parse_listen(address: &str, port: u16) -> Result<SocketAddr, String> {
    if port == 0 {
        return Err("Invalid port".into());
    }
    Ok(SocketAddr::new(parse_bind_address(address)?, port))
}

fn parse_add_destination(
    mode: ForwardingMode,
    host: Option<String>,
    port: Option<u16>,
) -> Result<Option<ForwardingEndpoint>, String> {
    if mode == ForwardingMode::Dynamic {
        if host.is_some() || port.is_some() {
            return Err("Dynamic forwarding does not use a destination host or port".into());
        }
        return Ok(None);
    }
    let host = host.ok_or("Local and remote forwarding require a destination host and port")?;
    let port = port.ok_or("Local and remote forwarding require a destination host and port")?;
    let destination = ForwardingEndpoint {
        host: alumnus_sync_protocol::unbracket_host(host.trim()).to_owned(),
        port,
    };
    if destination.is_valid() {
        Ok(Some(destination))
    } else {
        Err("Invalid destination host or port".into())
    }
}

fn rule_host_agent_id(library: Library, document: &Document) -> Option<String> {
    let Document::ForwardingRule {
        ssh_host: Some(host),
        ..
    } = document
    else {
        return None;
    };
    Some(RecentHost { library, id: *host }.agent_id())
}

impl Hosts {
    pub(super) fn fail_pending_forwarding_calls(&mut self, message: &str, cx: &mut Context<Self>) {
        let mut retained = BTreeMap::new();
        for (draft, call) in std::mem::take(&mut self.agents.pending_forwarding_calls) {
            if call.state.cancel() {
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
        self.agents.pending_forwarding_calls = retained;
    }

    pub(super) fn handle_forwarding_management(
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
        if self.storage_busy()
            || self.incomplete_inspector(cx).is_some()
            || !self.agents.pending_host_calls.is_empty()
            || !self.agents.pending_forwarding_calls.is_empty()
        {
            self.send_agent_reply(
                tool,
                None,
                Err("Alumnus is busy or has unsaved changes".into()),
                reply,
                cx,
            );
            return;
        }
        match request {
            Request::ForwardingList { query } => self.forwarding_list(tool, query, reply, cx),
            Request::ForwardingAdd {
                host,
                name,
                mode,
                listen_address,
                listen_port,
                destination_host,
                destination_port,
            } => self.forwarding_add(
                tool,
                AddArgs {
                    host,
                    name,
                    mode,
                    listen_address,
                    listen_port,
                    destination_host,
                    destination_port,
                },
                reply,
                cx,
            ),
            Request::ForwardingUpdate {
                rule,
                host,
                name,
                mode,
                listen_address,
                listen_port,
                destination_host,
                destination_port,
            } => self.forwarding_update(
                tool,
                UpdateArgs {
                    rule,
                    host,
                    name,
                    mode,
                    listen_address,
                    listen_port,
                    destination_host,
                    destination_port,
                },
                reply,
                cx,
            ),
            Request::ForwardingDelete { rule } => {
                self.forwarding_delete(tool, rule, window, reply, cx)
            }
            Request::ForwardingStart { rule } => {
                self.forwarding_start(tool, rule, window, reply, cx)
            }
            Request::ForwardingStop { rule } => self.forwarding_stop(tool, rule, reply, cx),
            _ => self.send_agent_reply(
                tool,
                None,
                Err("Unsupported port forwarding operation".into()),
                reply,
                cx,
            ),
        }
    }

    fn accessible_forwarding_rules(&self) -> Vec<(Library, Document)> {
        self.library_records()
            .filter_map(|(library, document)| {
                let Document::ForwardingRule {
                    ssh_host: Some(host),
                    ..
                } = document
                else {
                    return None;
                };
                let host_id = RecentHost { library, id: *host }.agent_id();
                self.authorized_agent_host(&host_id)?;
                Some((library, document.clone()))
            })
            .collect()
    }

    fn accessible_forwarding_rule(
        &self,
        rule_id: &str,
    ) -> Result<(Library, Document, Host), String> {
        let (library, id) = parse_rule_id(rule_id)?;
        let document = self
            .library_documents(library)
            .iter()
            .find(|document| {
                matches!(document, Document::ForwardingRule { id: rule, .. } if *rule == id)
            })
            .cloned()
            .ok_or_else(|| "Forwarding rule not found".to_owned())?;
        let Document::ForwardingRule {
            ssh_host: Some(host),
            ..
        } = &document
        else {
            return Err("The forwarding rule has no SSH host".into());
        };
        let host_id = RecentHost { library, id: *host }.agent_id();
        let host = self.authorized_agent_host(&host_id).ok_or_else(|| {
            "Host unavailable or not authorized. Use hosts_list for current IDs.".to_owned()
        })?;
        Ok((library, document, host))
    }

    fn forwarding_matches_query(&self, library: Library, document: &Document, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let Document::ForwardingRule {
            name,
            ssh_host,
            forwarding,
            ..
        } = document
        else {
            return false;
        };
        let mut values = vec![
            name.to_lowercase(),
            library.agent_id().to_lowercase(),
            library.label(self).to_lowercase(),
            mode_name(forwarding.mode).to_owned(),
            forwarding.listen.to_string().to_lowercase(),
        ];
        if let Some(destination) = &forwarding.destination {
            values.push(destination.host.to_lowercase());
            values.push(
                alumnus_sync_protocol::host_port(&destination.host, destination.port)
                    .to_lowercase(),
            );
        }
        if let Some(host) = ssh_host {
            values.push(RecentHost { library, id: *host }.agent_id().to_lowercase());
            if let Some(Document::Profile {
                name,
                host: address,
                ..
            }) = self.forwarding_host(library, *host)
            {
                values.push(name.to_lowercase());
                values.push(address.to_lowercase());
            }
        }
        values.iter().any(|value| value.contains(query))
    }

    fn forwarding_rule_json(
        &self,
        library: Library,
        document: &Document,
        cx: &Context<Self>,
    ) -> Option<Value> {
        let Document::ForwardingRule {
            id,
            name,
            forwarding,
            ..
        } = document
        else {
            return None;
        };
        let key = (library, *id);
        let status = self.forwarding_status(key, cx);
        Some(json!({
            "id": rule_agent_id(library, *id),
            "library": library.agent_id(),
            "vault": library.label(self),
            "name": name,
            "host": rule_host_agent_id(library, document),
            "mode": mode_name(forwarding.mode),
            "listen_address": forwarding.listen.ip().to_string(),
            "listen_port": forwarding.listen.port(),
            "destination_host": forwarding.destination.as_ref().map(|destination| destination.host.as_str()),
            "destination_port": forwarding.destination.as_ref().map(|destination| destination.port),
            "status": status,
            "message": self.forwarding_message(key, cx),
            "writable": self.cloud.can_write(library),
        }))
    }

    fn forwarding_saved_reply(
        &self,
        library: Library,
        document: &Document,
        cx: &Context<Self>,
    ) -> Reply {
        self.forwarding_rule_json(library, document, cx)
            .map(|rule| Ok(json!({"rule": rule})))
            .unwrap_or_else(|| Err("Forwarding rule unavailable".into()))
    }

    fn validate_forwarding_rule_shape(
        &self,
        library: Library,
        document: &Document,
    ) -> Result<(), String> {
        document.validate().map_err(|error| error.to_string())?;
        let Document::ForwardingRule {
            ssh_host,
            forwarding,
            ..
        } = document
        else {
            return Err("Forwarding rule unavailable".into());
        };
        let host = ssh_host.ok_or("The forwarding rule requires an SSH host")?;
        if self.forwarding_host(library, host).is_none() {
            return Err("The selected SSH host is unavailable in this vault".into());
        }
        if forwarding.mode == ForwardingMode::Dynamic {
            if forwarding.destination.is_some() {
                return Err("Dynamic forwarding does not use a destination host or port".into());
            }
        } else if forwarding
            .destination
            .as_ref()
            .is_none_or(|destination| !destination.is_valid())
        {
            return Err("Local and remote forwarding require a destination host and port".into());
        }
        Ok(())
    }

    fn apply_rule_changes(
        &self,
        library: Library,
        document: &mut Document,
        changes: RuleChanges<'_>,
    ) -> Result<(), String> {
        let Document::ForwardingRule {
            name,
            ssh_host,
            forwarding,
            ..
        } = document
        else {
            return Err("Forwarding rule unavailable".into());
        };
        if let Some(host_id) = changes.host {
            let host_id = host_id.trim();
            let host = self.authorized_agent_host(host_id).ok_or_else(|| {
                "Host unavailable or not authorized. Use hosts_list for current IDs.".to_owned()
            })?;
            if host.profile.library != library {
                return Err("The forwarding rule SSH host must be in the same vault".into());
            }
            *ssh_host = Some(host.profile.id);
        }
        if let Some(value) = changes.name {
            let value = value.trim();
            if value.is_empty() {
                return Err("Invalid name".into());
            }
            *name = value.to_owned();
        }
        if let Some(mode) = changes.mode {
            forwarding.mode = mode;
        }
        if changes.listen_address.is_some() || changes.listen_port.is_some() {
            let address = match changes.listen_address {
                Some(address) => address.to_owned(),
                None => forwarding.listen.ip().to_string(),
            };
            let port = changes.listen_port.unwrap_or(forwarding.listen.port());
            forwarding.listen = parse_listen(&address, port)?;
        }
        if forwarding.mode == ForwardingMode::Dynamic {
            if changes.destination_host.is_some() || changes.destination_port.is_some() {
                return Err("Dynamic forwarding does not use a destination host or port".into());
            }
            forwarding.destination = None;
        } else if changes.destination_host.is_some() || changes.destination_port.is_some() {
            let destination = forwarding
                .destination
                .get_or_insert_with(|| ForwardingEndpoint {
                    host: String::new(),
                    port: 0,
                });
            if let Some(host) = changes.destination_host {
                destination.host = alumnus_sync_protocol::unbracket_host(host.trim()).to_owned();
            }
            if let Some(port) = changes.destination_port {
                destination.port = port;
            }
        }
        Ok(())
    }

    fn forwarding_list(
        &mut self,
        tool: &'static str,
        query: String,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let query = query.trim().to_lowercase();
        let mut rules = self.accessible_forwarding_rules();
        rules.sort_by_cached_key(|(_, document)| match document {
            Document::ForwardingRule { name, .. } => name.to_lowercase(),
            _ => String::new(),
        });
        let rules: Vec<_> = rules
            .into_iter()
            .filter(|(library, document)| self.forwarding_matches_query(*library, document, &query))
            .filter_map(|(library, document)| self.forwarding_rule_json(library, &document, cx))
            .collect();
        self.send_agent_reply(tool, None, Ok(json!({"rules": rules})), reply, cx);
    }

    fn forwarding_add(
        &mut self,
        tool: &'static str,
        args: AddArgs,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.authorized_agent_host(&args.host) else {
            return self.send_agent_reply(
                tool,
                None,
                Err("Host unavailable or not authorized. Use hosts_list for current IDs.".into()),
                reply,
                cx,
            );
        };
        let library = host.profile.library;
        if self.library_store.database.is_none() {
            return self.send_agent_reply(
                tool,
                Some(host.id),
                Err("Storage is unavailable".into()),
                reply,
                cx,
            );
        }
        if !self.cloud.can_write(library) {
            return self.send_agent_reply(
                tool,
                Some(host.id),
                Err("The selected storage location is read-only".into()),
                reply,
                cx,
            );
        }
        let mode = args.mode.unwrap_or(ForwardingMode::Local);
        let listen = match parse_listen(
            args.listen_address.as_deref().unwrap_or("127.0.0.1"),
            args.listen_port,
        ) {
            Ok(listen) => listen,
            Err(error) => {
                return self.send_agent_reply(tool, Some(host.id), Err(error), reply, cx);
            }
        };
        let destination =
            match parse_add_destination(mode, args.destination_host, args.destination_port) {
                Ok(destination) => destination,
                Err(error) => {
                    return self.send_agent_reply(tool, Some(host.id), Err(error), reply, cx);
                }
            };
        let name = args
            .name
            .as_ref()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| default_rule_name(mode).to_owned());
        let document = Document::ForwardingRule {
            id: Uuid::new_v4(),
            name,
            ssh_host: Some(host.profile.id),
            forwarding: Forwarding {
                mode,
                listen,
                destination,
            },
        };
        if let Err(error) = self.validate_forwarding_rule_shape(library, &document) {
            return self.send_agent_reply(tool, Some(host.id), Err(error), reply, cx);
        }
        let draft = Uuid::new_v4();
        self.agents.pending_forwarding_calls.insert(
            draft,
            PendingForwardingCall::new(tool, Some(host.id), reply),
        );
        if !self.queue_agent_forwarding_save(library, draft, None, document, cx)
            && let Some(call) = self.agents.pending_forwarding_calls.remove(&draft)
        {
            self.send_agent_reply(
                call.tool,
                call.host,
                Err("The selected storage location is unavailable".into()),
                call.reply,
                cx,
            );
        } else if let Some(call) = self.agents.pending_forwarding_calls.get(&draft) {
            call.state.commit();
        }
    }

    fn forwarding_update(
        &mut self,
        tool: &'static str,
        args: UpdateArgs,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let (library, original, host) = match self.accessible_forwarding_rule(&args.rule) {
            Ok(rule) => rule,
            Err(error) => {
                return self.send_agent_reply(tool, None, Err(error), reply, cx);
            }
        };
        if !self.cloud.can_write(library) {
            return self.send_agent_reply(
                tool,
                Some(host.id),
                Err("The forwarding rule vault is read-only".into()),
                reply,
                cx,
            );
        }
        if self.forwarding_rule_editor_open(library, original.key().id) {
            return self.send_agent_reply(
                tool,
                Some(host.id),
                Err("Close the forwarding rule editor in Alumnus before changing this rule from AI Agents.".into()),
                reply,
                cx,
            );
        }
        let mut document = original.clone();
        let changes = RuleChanges {
            host: args.host.as_deref(),
            name: args.name.as_deref(),
            mode: args.mode,
            listen_address: args.listen_address.as_deref(),
            listen_port: args.listen_port,
            destination_host: args.destination_host.as_deref(),
            destination_port: args.destination_port,
        };
        if let Err(error) = self.apply_rule_changes(library, &mut document, changes) {
            return self.send_agent_reply(tool, Some(host.id), Err(error), reply, cx);
        }
        if let Err(error) = self.validate_forwarding_rule_shape(library, &document) {
            return self.send_agent_reply(tool, Some(host.id), Err(error), reply, cx);
        }
        if document == original {
            let result = self.forwarding_saved_reply(library, &document, cx);
            return self.send_agent_reply(tool, Some(host.id), result, reply, cx);
        }
        let activity_host = rule_host_agent_id(library, &document).or(Some(host.id));
        let draft = Uuid::new_v4();
        self.agents.pending_forwarding_calls.insert(
            draft,
            PendingForwardingCall::new(tool, activity_host, reply),
        );
        if !self.queue_agent_forwarding_save(library, draft, Some(original), document, cx)
            && let Some(call) = self.agents.pending_forwarding_calls.remove(&draft)
        {
            self.send_agent_reply(
                call.tool,
                call.host,
                Err("The selected storage location is unavailable".into()),
                call.reply,
                cx,
            );
        } else if let Some(call) = self.agents.pending_forwarding_calls.get(&draft) {
            call.state.commit();
        }
    }

    fn forwarding_delete(
        &mut self,
        tool: &'static str,
        rule: String,
        window: &mut Window,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let (library, document, host) = match self.accessible_forwarding_rule(&rule) {
            Ok(rule) => rule,
            Err(error) => {
                return self.send_agent_reply(tool, None, Err(error), reply, cx);
            }
        };
        if !self.cloud.can_write(library) {
            return self.send_agent_reply(
                tool,
                Some(host.id),
                Err("The forwarding rule vault is read-only".into()),
                reply,
                cx,
            );
        }
        if self.forwarding_rule_editor_open(library, document.key().id) {
            return self.send_agent_reply(
                tool,
                Some(host.id),
                Err("Close the forwarding rule editor in Alumnus before deleting this rule from AI Agents.".into()),
                reply,
                cx,
            );
        }
        let Some(rule_json) = self.forwarding_rule_json(library, &document, cx) else {
            return self.send_agent_reply(
                tool,
                Some(host.id),
                Err("Forwarding rule unavailable".into()),
                reply,
                cx,
            );
        };
        let rule_id = document.key().id;
        let key = EntityKey {
            kind: EntityKind::ForwardingRule,
            id: rule_id,
        };
        let draft = Uuid::new_v4();
        let pending = PendingForwardingCall::new(tool, Some(host.id), reply);
        let state = pending.state.clone();
        self.agents.pending_forwarding_calls.insert(draft, pending);
        let finished = Box::new(
            move |hosts: &mut Hosts,
                  removed: Option<HashSet<EntityKey>>,
                  _: &mut Window,
                  cx: &mut Context<Hosts>| {
                let Some(call) = hosts.agents.pending_forwarding_calls.remove(&draft) else {
                    return;
                };
                let result = if removed.is_some_and(|removed| removed.contains(&key)) {
                    Ok(json!({"deleted": rule_json}))
                } else {
                    Err("Could not delete forwarding rule".into())
                };
                hosts.send_agent_reply(call.tool, call.host, result, call.reply, cx);
            },
        );
        if self.remove_forwarding_rule(library, rule_id, window, cx, Some(state), finished) {
            return;
        }
        if let Some(call) = self.agents.pending_forwarding_calls.remove(&draft) {
            self.send_agent_reply(
                call.tool,
                call.host,
                Err("Cannot delete forwarding rule right now".into()),
                call.reply,
                cx,
            );
        }
    }

    fn forwarding_start(
        &mut self,
        tool: &'static str,
        rule: String,
        window: &mut Window,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let (library, document, host) = match self.accessible_forwarding_rule(&rule) {
            Ok(rule) => rule,
            Err(error) => {
                return self.send_agent_reply(tool, None, Err(error), reply, cx);
            }
        };
        let key = (library, document.key().id);
        if let Err(error) = self.start_agent_forwarding(key, window, cx) {
            return self.send_agent_reply(tool, Some(host.id), Err(error), reply, cx);
        }
        let result = if self.forwarding_status(key, cx) == "failed" {
            Err(self
                .forwarding_message(key, cx)
                .unwrap_or_else(|| "Could not start port forwarding".into()))
        } else {
            self.forwarding_saved_reply(library, &document, cx)
        };
        self.send_agent_reply(tool, Some(host.id), result, reply, cx);
    }

    fn forwarding_stop(
        &mut self,
        tool: &'static str,
        rule: String,
        reply: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        let (library, document, host) = match self.accessible_forwarding_rule(&rule) {
            Ok(rule) => rule,
            Err(error) => {
                return self.send_agent_reply(tool, None, Err(error), reply, cx);
            }
        };
        if let Err(error) = self.stop_agent_forwarding_rule((library, document.key().id), cx) {
            return self.send_agent_reply(tool, Some(host.id), Err(error), reply, cx);
        }
        let result = self.forwarding_saved_reply(library, &document, cx);
        self.send_agent_reply(tool, Some(host.id), result, reply, cx);
    }

    pub(in crate::hosts) fn finish_agent_forwarding_save(
        &mut self,
        draft: Uuid,
        library: Library,
        previous: Option<&Document>,
        document: &Document,
        cx: &mut Context<Self>,
    ) {
        self.finish_forwarding_save(library, previous, document, cx);
        self.refresh_synced_editors = true;
        let Some(call) = self.agents.pending_forwarding_calls.remove(&draft) else {
            return;
        };
        let result = self.forwarding_saved_reply(library, document, cx);
        self.send_agent_reply(call.tool, call.host, result, call.reply, cx);
    }

    pub(in crate::hosts) fn finish_agent_forwarding_failure(
        &mut self,
        draft: Uuid,
        message: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(call) = self.agents.pending_forwarding_calls.remove(&draft) {
            self.send_agent_reply(call.tool, call.host, Err(message), call.reply, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarding_rule_ids_round_trip() {
        let connection = Uuid::new_v4();
        let team = Uuid::new_v4();
        let id = Uuid::new_v4();
        for library in [
            Library::Local,
            Library::Cloud(connection),
            Library::Team(connection, team),
        ] {
            assert_eq!(
                parse_rule_id(&rule_agent_id(library, id)),
                Ok((library, id))
            );
        }
        assert!(parse_rule_id("local/not-a-uuid").is_err());
        assert!(parse_rule_id("not-a-library").is_err());
    }

    #[test]
    fn forwarding_addresses_and_destinations_validate() {
        assert_eq!(
            parse_listen("localhost", 8080).unwrap().to_string(),
            "127.0.0.1:8080"
        );
        assert_eq!(parse_listen("[::1]", 8080).unwrap().port(), 8080);
        assert!(parse_listen("127.0.0.1", 0).is_err());
        assert!(parse_listen("not an address", 8080).is_err());
        assert_eq!(
            parse_add_destination(ForwardingMode::Dynamic, None, None).unwrap(),
            None
        );
        assert!(parse_add_destination(ForwardingMode::Dynamic, Some("host".into()), None).is_err());
        assert_eq!(
            parse_add_destination(ForwardingMode::Local, Some("db.example".into()), Some(5432))
                .unwrap(),
            Some(ForwardingEndpoint {
                host: "db.example".into(),
                port: 5432,
            })
        );
        assert!(
            parse_add_destination(ForwardingMode::Remote, Some("db.example".into()), None).is_err()
        );
        assert!(parse_add_destination(ForwardingMode::Local, None, Some(22)).is_err());
    }
}
