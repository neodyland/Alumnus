use super::*;
use crate::{
    agents::{Reply, ipc::Message, pty::Pty},
    hosts::tabs::Tab,
    sessions::SessionTabStatus,
    ui::confirmation_dialog::{Confirmation, confirm_action},
};
use gpui::App;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub(super) struct Client {
    pub(super) label: String,
    closed: CancellationToken,
    _watcher: Task<()>,
}

pub(super) struct Share {
    pub(super) owner: Uuid,
    pub(super) host: Host,
    session: Uuid,
    opened: bool,
    position: std::cell::Cell<usize>,
}

impl Share {
    fn new(owner: Uuid, host: Host, opened: bool) -> Self {
        // A second grant for the same tab must not revive a stale tool call.
        Self {
            owner,
            host,
            session: Uuid::new_v4(),
            opened,
            position: Default::default(),
        }
    }

    fn matches(&self, owner: Uuid, session: Uuid) -> bool {
        self.owner == owner && self.session == session
    }

    fn describe(&self, tab: &Tab, cx: &App) -> Value {
        let status = match tab.session().map(|s| s.read(cx).tab_status()) {
            Some(SessionTabStatus::AwaitingInput) => "awaiting_user",
            Some(SessionTabStatus::Connecting) => "connecting",
            Some(SessionTabStatus::Idle)
                if tab.session().is_some_and(|s| s.read(cx).can_share_pty()) =>
            {
                "connected"
            }
            _ => "closed",
        };
        json!({"session":self.session,"host":self.host.id,"name":tab.target_label(),"status":status,"opened_by_mcp":self.opened})
    }
}

impl Agents {
    pub(super) fn at_capacity(&self) -> bool {
        self.jobs.len() + self.shared.values().filter(|s| s.opened).count() >= 4
    }

    fn client(&self, owner: Uuid) -> Option<&Client> {
        self.clients
            .get(&owner)
            .filter(|c| !c.closed.is_cancelled())
    }
}

#[test]
fn sharing_the_same_tab_again_invalidates_previous_session_ids() {
    let owner = Uuid::new_v4();
    let other = Uuid::new_v4();
    let profile = RecentHost {
        library: Library::Local,
        id: Uuid::new_v4(),
    };
    let host = || Host {
        profile,
        id: format!("local/{}", profile.id),
        name: "test".into(),
        vault: "local".into(),
        address: "example.org".into(),
        port: 22,
        ssh_enabled: true,
    };
    let original = Share::new(owner, host(), true);
    assert!(original.matches(owner, original.session));
    assert!(!original.matches(other, original.session));
    let next = Share::new(owner, host(), false);
    assert!(!next.matches(owner, original.session));
    assert!(next.matches(owner, next.session));
}

impl Hosts {
    pub(super) fn agent_message(
        &mut self,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match message {
            Message::Call(call) => self.handle_agent(call, window, cx),
            Message::Attach {
                owner,
                client,
                closed,
            } => {
                let name: String = client
                    .chars()
                    .filter(|c| !ui::unsafe_display_char(*c))
                    .take(32)
                    .collect();
                let label = format!(
                    "{} · {}",
                    if name.trim().is_empty() {
                        "MCP"
                    } else {
                        name.trim()
                    },
                    &owner.to_string()[..8]
                );
                let cancel = closed.clone();
                let watcher = cx.spawn(async move |hosts, cx| {
                    cancel.cancelled().await;
                    let _ = hosts.update(cx, |hosts, cx| {
                        hosts.detach_agent_tabs(|s| s.owner == owner, cx);
                        hosts.agents.clients.remove(&owner);
                        cx.notify();
                    });
                });
                self.agents.clients.insert(
                    owner,
                    Client {
                        label,
                        closed,
                        _watcher: watcher,
                    },
                );
                cx.notify();
            }
            Message::Terminal {
                owner,
                action,
                reply,
            } => {
                if reply.is_closed() {
                    return;
                }
                let tool = action.tool();
                let mut host_id = None;
                let result = self.handle_pty(owner, action, &mut host_id, window, cx);
                self.record_agent_action(tool, host_id, &result, cx);
                let _ = reply.send(result);
            }
        }
    }

    fn handle_pty(
        &mut self,
        owner: Uuid,
        action: Pty,
        host_id: &mut Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Reply {
        let client = self
            .agents
            .client(owner)
            .ok_or("MCP connection unavailable")?;
        if self.pending {
            return Err("MCP connection unavailable".into());
        }
        self.agents.access.as_ref().ok_or("AI Agents disabled")?;
        match action {
            Pty::List {} => {
                let tabs: Vec<_> = self
                    .shell
                    .tabs
                    .iter()
                    .filter_map(|tab| {
                        let share = self.agents.shared.get(&tab.id)?;
                        (share.owner == owner && self.share_allowed(tab, share, cx))
                            .then(|| share.describe(tab, cx))
                    })
                    .collect();
                return Ok(json!({"client":client.label,"sessions":tabs}));
            }
            Pty::Open { host } => {
                if self.agents.at_capacity() {
                    return Err("Four SSH operations are already running".into());
                }
                let host = self
                    .authorized_agent_host(&host)
                    .ok_or("Host unavailable or not authorized")?;
                *host_id = Some(host.id.clone());
                let id = self
                    .add_agent_tab(host.profile, window, cx)
                    .ok_or("SSH profile unavailable")?;
                let tab = self
                    .shell
                    .tabs
                    .iter()
                    .find(|t| t.id == id)
                    .ok_or("Tab unavailable")?;
                let session = tab.session().ok_or("SSH session unavailable")?;
                let share = Share::new(owner, host, true);
                // Don't redirect keystrokes from a user typing into another tab.
                session.update(cx, |session, cx| {
                    session.activate(false, window, cx);
                    session.share_pty(true, cx);
                    session.start_if_ready(window, cx);
                });
                let result = share.describe(tab, cx);
                self.agents.shared.insert(id, share);
                cx.notify();
                return Ok(result);
            }
            _ => {}
        }
        let session = action.session().ok_or("Missing session")?;
        let (&id, share) = self
            .agents
            .shared
            .iter()
            .find(|(_, s)| s.matches(owner, session))
            .ok_or("Unknown or unshared session")?;
        let tab = self
            .shell
            .tabs
            .iter()
            .find(|t| t.id == id)
            .ok_or("Tab closed")?;
        if !self.share_allowed(tab, share, cx) {
            self.unshare_agent_tab(id, cx);
            return Err("Host changed or access revoked".into());
        }
        *host_id = Some(share.host.id.clone());
        if matches!(action, Pty::Close { .. }) {
            let close = share.opened;
            if close {
                self.close_tab(id, window, cx);
                if self.agents.shared.contains_key(&id) {
                    return Err("Cannot close while saving settings".into());
                }
            } else {
                self.unshare_agent_tab(id, cx);
            }
            return Ok(json!({"closed":close,"shared":false}));
        }
        let session = tab.session().ok_or("SSH session unavailable")?.read(cx);
        if !session.can_share_pty() {
            return Err(
                "SSH shell not ready. Check pty_list and complete sign-in in Alumnus.".into(),
            );
        }
        let terminal = session
            .snippet_terminal()
            .cloned()
            .ok_or("Terminal unavailable")?;
        terminal.update(cx, |terminal, cx| terminal.agent_action(action, cx))
    }

    fn share_allowed(&self, tab: &Tab, share: &Share, cx: &App) -> bool {
        self.authorized_tab_at(tab, Some(&share.position), cx)
            .is_some_and(|host| {
                host.profile == share.host.profile
                    && host.address == share.host.address
                    && host.port == share.host.port
            })
    }

    fn authorized_tab(&self, tab: &Tab, cx: &App) -> Option<Host> {
        self.authorized_tab_at(tab, None, cx)
    }

    fn authorized_tab_at(
        &self,
        tab: &Tab,
        hint: Option<&std::cell::Cell<usize>>,
        cx: &App,
    ) -> Option<Host> {
        let crate::hosts::tabs::TabPane::Session {
            profile: Some(profile),
            session,
            ..
        } = &tab.pane
        else {
            return None;
        };
        let host = self.authorized_profile(*profile, hint)?;
        session
            .read(cx)
            .target()
            .matches_endpoint(&host.address, host.port)
            .then_some(host)
    }

    pub(in crate::hosts) fn sharing_clients(&self, tab: &Tab, cx: &App) -> Vec<(Uuid, String)> {
        if self.agents.clients.is_empty()
            || self.pending
            || self.agent_shared(tab.id)
            || !tab.session().is_some_and(|s| s.read(cx).can_share_pty())
            || self.authorized_tab(tab, cx).is_none()
        {
            return vec![];
        }
        self.agents
            .clients
            .iter()
            .filter(|(_, c)| !c.closed.is_cancelled())
            .map(|(&id, c)| (id, c.label.clone()))
            .collect()
    }

    pub(in crate::hosts) fn confirm_tab_share(
        &mut self,
        id: Uuid,
        owner: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.agents.client(owner) else {
            return;
        };
        let Some(tab) = self.shell.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        let Some(host) = self.authorized_tab(tab, cx) else {
            return;
        };
        let Some(terminal) = tab.snippet_terminal(cx) else {
            return;
        };
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("agents_share_title")),
                description: self.text(tr!(
                    "agents_share_detail",
                    client = client.label.as_str(),
                    host = host.summary().as_str()
                )),
                action_id: "share-agent-tab",
                action_label: self.text(tr!("agents_share_allow")),
                enabled: true,
                destructive: true,
            },
            move |hosts, _, cx| {
                let Some(tab) = hosts.shell.tabs.iter().find(|t| t.id == id) else {
                    return;
                };
                if hosts.pending
                    || hosts.agent_shared(id)
                    || hosts.agents.client(owner).is_none()
                    || tab.snippet_terminal(cx).as_ref() != Some(&terminal)
                    || !hosts
                        .authorized_tab(tab, cx)
                        .is_some_and(|h| h.id == host.id && h.endpoint() == host.endpoint())
                {
                    return;
                }
                if let Some(session) = tab.session()
                    && session.read(cx).can_share_pty()
                {
                    session.update(cx, |session, cx| session.share_pty(true, cx));
                    hosts
                        .agents
                        .shared
                        .insert(id, Share::new(owner, host, false));
                    cx.notify();
                }
            },
        );
    }

    pub(in crate::hosts) fn agent_shared(&self, id: Uuid) -> bool {
        self.agents.shared.contains_key(&id)
    }

    pub(in crate::hosts) fn unshare_agent_tab(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.agents.shared.remove(&id).is_none() {
            return;
        }
        if let Some(session) = self
            .shell
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .and_then(Tab::session)
        {
            session.update(cx, |session, cx| session.share_pty(false, cx));
        }
        cx.notify();
    }

    pub(super) fn detach_agent_tabs(
        &mut self,
        predicate: impl Fn(&Share) -> bool,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<_> = self
            .agents
            .shared
            .iter()
            .filter_map(|(&id, s)| predicate(s).then_some(id))
            .collect();
        for id in ids {
            self.unshare_agent_tab(id, cx)
        }
    }
}
