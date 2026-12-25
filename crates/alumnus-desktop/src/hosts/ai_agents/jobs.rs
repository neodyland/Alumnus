use super::*;
use crate::{
    agents::{Reply, Request, ipc::Incoming},
    hosts::tabs::ServiceSession,
    sessions::{Session, SessionEvent},
};
use serde_json::json;

pub(super) struct Job {
    pub(super) session: Entity<Session>,
    pub(super) host: Host,
    pub(super) call: Incoming,
    _subscriptions: [Subscription; 2],
    _cancel: Task<()>,
}

impl Hosts {
    pub(super) fn handle_agent(
        &mut self,
        call: Incoming,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if call.cancelled.is_cancelled() {
            return;
        }
        let Some(access) = self.agents.access.as_ref().filter(|_| !self.pending) else {
            let _ = call
                .reply
                .send(Err("Alumnus is busy or access was disabled".into()));
            return;
        };
        if let Request::HostsList { query } = &call.request {
            let query = query.trim().to_lowercase();
            let hosts: Vec<_> = self
                .agent_hosts()
                .filter(|host| access.allows(host) && host.matches(&query))
                .map(|host| Self::host_json(&host))
                .collect();
            let mut result = json!({"hosts":hosts});
            if access.manage_hosts {
                let writable: Vec<_> = self
                    .cloud
                    .libraries()
                    .filter(|library| self.cloud.can_write(*library))
                    .collect();
                result["libraries"] = json!(
                    writable
                        .iter()
                        .map(|library| json!({
                            "id": library.agent_id(),
                            "label": library.label(self)
                        }))
                        .collect::<Vec<_>>()
                );
                result["keys"] = json!(
                    self.keychain
                        .read(cx)
                        .entries()
                        .iter()
                        .map(|entry| json!({"id": entry.id, "label": entry.label}))
                        .collect::<Vec<_>>()
                );
                let mut groups = Vec::new();
                let mut snippets = Vec::new();
                for library in &writable {
                    for document in self.library_documents(*library) {
                        match document {
                            Document::Group { id, name, .. } => groups.push(json!({
                                "library": library.agent_id(),
                                "id": id,
                                "name": name
                            })),
                            Document::Snippet { id, name, .. } => snippets.push(json!({
                                "library": library.agent_id(),
                                "id": id,
                                "name": name
                            })),
                            _ => {}
                        }
                    }
                }
                result["groups"] = json!(groups);
                result["snippets"] = json!(snippets);
            }
            self.agent_reply(call, None, Ok(result), cx);
            return;
        }
        if call.request.is_forwarding_management() {
            if !access.manage_forwarding {
                self.agent_reply(
                    call,
                    None,
                    Err(
                        "Port forwarding management is disabled. Enable Manage port forwarding in Alumnus AI Agents settings."
                            .into(),
                    ),
                    cx,
                );
                return;
            }
            self.handle_forwarding_management(call, window, cx);
            return;
        }
        if call.request.is_host_management() {
            if !access.manage_hosts {
                self.agent_reply(
                    call,
                    None,
                    Err(
                        "Host management is disabled. Enable it in Alumnus AI Agents settings."
                            .into(),
                    ),
                    cx,
                );
                return;
            }
            self.handle_host_management(call, window, cx);
            return;
        }
        let host = call
            .request
            .target()
            .and_then(|id| self.authorized_agent_host(id));
        let Some(host) = host else {
            self.agent_reply(
                call,
                None,
                Err("Host unavailable or not authorized. Use hosts_list for current IDs.".into()),
                cx,
            );
            return;
        };
        if self.agents.at_capacity() {
            self.agent_reply(
                call,
                Some(host.id),
                Err("Four SSH operations are already running".into()),
                cx,
            );
            return;
        }
        let operation = match call.request.operation() {
            Ok(operation) => operation,
            Err(error) => return self.agent_reply(call, Some(host.id), Err(error), cx),
        };
        let session = self.saved_host(host.profile).and_then(|doc| {
            self.create_service_session(
                host.profile.library,
                doc,
                ServiceSession::Automation(operation),
                window,
                cx,
            )
        });
        let Some(session) = session else {
            self.agent_reply(
                call,
                Some(host.id),
                Err("SSH profile unavailable".into()),
                cx,
            );
            return;
        };
        let id = Uuid::new_v4();
        let updates = cx.observe(&session, move |hosts, session, cx| {
            if let Some(result) = session.update(cx, |session, _| session.automation_result()) {
                if let Some(job) = hosts.agents.jobs.remove(&id) {
                    let reply = result.and_then(|output| job.call.request.response(output));
                    hosts.agent_reply(job.call, Some(job.host.id), reply, cx);
                }
            } else {
                cx.notify();
            }
        });
        let close = cx.subscribe(&session, move |hosts, _, event: &SessionEvent, cx| {
            if matches!(event, SessionEvent::Close) {
                hosts.cancel_agent(id, cx);
            }
        });
        let cancel = call.cancelled.clone();
        let watcher = cx.spawn(async move |owner, cx| {
            cancel.cancelled().await;
            let _ = owner.update(cx, |hosts, cx| hosts.cancel_agent(id, cx));
        });
        self.agents.jobs.insert(
            id,
            Job {
                session: session.clone(),
                host,
                call,
                _subscriptions: [updates, close],
                _cancel: watcher,
            },
        );
        session.update(cx, |session, cx| session.start_if_ready(window, cx));
        cx.notify();
    }

    pub(super) fn host_json(host: &Host) -> serde_json::Value {
        json!({
            "id":host.id, "name":host.name, "address":host.address,
            "port":host.port, "vault":host.vault,
            "library":host.profile.library.agent_id(),
            "ssh_enabled":host.ssh_enabled
        })
    }

    fn agent_reply(
        &mut self,
        call: Incoming,
        host: Option<String>,
        reply: Reply,
        cx: &mut Context<Self>,
    ) {
        let tool = call.request.tool();
        self.send_agent_reply(tool, host, reply, call.reply, cx);
    }

    pub(super) fn send_agent_reply(
        &mut self,
        tool: &str,
        host: Option<String>,
        reply: Reply,
        sender: tokio::sync::oneshot::Sender<Reply>,
        cx: &mut Context<Self>,
    ) {
        self.record_agent_action(tool, host, &reply, cx);
        let _ = sender.send(reply);
    }

    pub(super) fn record_agent_action(
        &mut self,
        tool: &str,
        host: Option<String>,
        reply: &Reply,
        cx: &mut Context<Self>,
    ) {
        let outcome = match reply {
            Err(_) => self.text(tr!("agents_failed")),
            Ok(result) if result.get("exit_code").is_some() => result["exit_code"]
                .as_u64()
                .map(|code| self.text(tr!("agents_exit", code = code)))
                .unwrap_or_else(|| self.text(tr!("agents_no_status"))),
            Ok(_) => self.text(tr!("agents_completed")),
        };
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        self.agents.history.push_front(Activity {
            time,
            tool: tool.to_owned(),
            host,
            outcome,
        });
        self.agents.history.truncate(100);
        self.queue_activity_save(cx);
        if self.shell.workspace == crate::hosts::Workspace::AiAgents {
            cx.notify();
        }
    }

    pub(super) fn cancel_agent(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(job) = self.agents.jobs.remove(&id) {
            job.session.update(cx, |session, cx| session.disconnect(cx));
            self.agent_reply(job.call, Some(job.host.id), Err("Cancelled".into()), cx);
        }
    }

    pub(super) fn cancel_agent_jobs(&mut self, cx: &mut Context<Self>) {
        self.detach_agent_tabs(|_| true, cx);
        for id in self.agents.jobs.keys().copied().collect::<Vec<_>>() {
            self.cancel_agent(id, cx);
        }
    }

    pub(in crate::hosts) fn disconnect_cloud_agents(
        &mut self,
        connection: Uuid,
        cx: &mut Context<Self>,
    ) {
        self.detach_agent_tabs(
            |share| share.host.profile.library.connection() == Some(connection),
            cx,
        );
        let ids: Vec<_> = self
            .agents
            .jobs
            .iter()
            .filter_map(|(id, job)| {
                (job.host.profile.library.connection() == Some(connection)).then_some(*id)
            })
            .collect();
        for id in ids {
            self.cancel_agent(id, cx);
        }
    }
}
