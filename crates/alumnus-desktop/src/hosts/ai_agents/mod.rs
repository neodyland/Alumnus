mod activity;
mod forwarding;
mod hosts;
mod jobs;
mod setup;
mod terminals;
mod view;

use super::{Hosts, Library, RecentHost, Uuid};
use crate::{agents::ipc::Bridge, tr, ui};
use alumnus_sync_protocol::Document;
use gpui::{Entity, ScrollHandle, Subscription, Task, Window, prelude::*};
use gpui_component::input::InputState;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

const ACCESS: &str = "agents-access.json";
const ACTIVITY: &str = "agents-activity.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AccessMode {
    #[default]
    Selected,
    All,
    Blocklist,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Access {
    #[serde(default)]
    all: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<AccessMode>,
    #[serde(default)]
    selected: BTreeMap<String, String>,
    #[serde(default)]
    blocked: BTreeMap<String, String>,
    #[serde(default)]
    manage_hosts: bool,
    #[serde(default)]
    manage_forwarding: bool,
}

impl Access {
    fn mode(&self) -> AccessMode {
        self.mode.unwrap_or(if self.all {
            AccessMode::All
        } else {
            AccessMode::Selected
        })
    }

    fn set_mode(&mut self, mode: AccessMode) {
        self.mode = Some(mode);
        self.all = mode == AccessMode::All;
    }

    fn blocks(&self, host: &Host) -> bool {
        self.blocked.contains_key(&host.id)
    }

    fn allows(&self, host: &Host) -> bool {
        match self.mode() {
            AccessMode::All => true,
            AccessMode::Selected => self
                .selected
                .get(&host.id)
                .is_some_and(|expected| expected == &host.endpoint()),
            AccessMode::Blocklist => !self.blocks(host),
        }
    }

    pub(super) fn selected_only(&self) -> bool {
        self.mode() == AccessMode::Selected
    }
}

const PENDING_CALL: u8 = 0;
const COMMITTED_CALL: u8 = 1;
const CANCELLED_CALL: u8 = 2;

#[derive(Clone)]
pub(super) struct PendingCommit(Arc<AtomicU8>);

impl PendingCommit {
    pub(super) fn new() -> Self {
        Self(Arc::new(AtomicU8::new(PENDING_CALL)))
    }

    pub(super) fn commit(&self) -> bool {
        self.0
            .compare_exchange(
                PENDING_CALL,
                COMMITTED_CALL,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    pub(super) fn cancel(&self) -> bool {
        self.0
            .compare_exchange(
                PENDING_CALL,
                CANCELLED_CALL,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) == CANCELLED_CALL
    }
}

struct Host {
    profile: RecentHost,
    id: String,
    name: String,
    vault: String,
    address: String,
    port: u16,
    ssh_enabled: bool,
}

impl Host {
    fn endpoint(&self) -> String {
        // A synced address or inherited port change needs a new selection.
        let bytes = format!("{}:{}", self.address, self.port);
        let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes.as_bytes());
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        URL_SAFE_NO_PAD.encode(hash)
    }

    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || [&self.name, &self.address, &self.vault]
                .iter()
                .any(|value| value.to_lowercase().contains(query))
    }

    fn summary(&self) -> String {
        format!("{}  ·  {}:{}", self.vault, self.address, self.port)
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Activity {
    time: i64,
    tool: String,
    host: Option<String>,
    outcome: String,
}

pub(super) struct Agents {
    directory: PathBuf,
    access: Option<Access>,
    draft: Access,
    editing: bool,
    service: Option<(Bridge, Task<()>)>,
    jobs: BTreeMap<Uuid, jobs::Job>,
    pending_host_calls: BTreeMap<Uuid, hosts::PendingHostCall>,
    pending_forwarding_calls: BTreeMap<Uuid, forwarding::PendingForwardingCall>,
    clients: BTreeMap<Uuid, terminals::Client>,
    shared: BTreeMap<Uuid, terminals::Share>,
    history: VecDeque<Activity>,
    history_write: Option<Task<()>>,
    history_dirty: bool,
    scroll: ScrollHandle,
    hosts_scroll: ScrollHandle,
    search: Entity<InputState>,
    _search_updates: Subscription,
    setup: setup::Setup,
    error: Option<String>,
}

impl Agents {
    pub(super) fn new(directory: PathBuf, window: &mut Window, cx: &mut Context<Hosts>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx));
        Self {
            directory,
            access: None,
            draft: Access::default(),
            editing: true,
            service: None,
            jobs: BTreeMap::new(),
            pending_host_calls: BTreeMap::new(),
            pending_forwarding_calls: BTreeMap::new(),
            clients: BTreeMap::new(),
            shared: BTreeMap::new(),
            history: VecDeque::new(),
            history_write: None,
            history_dirty: false,
            scroll: ScrollHandle::new(),
            hosts_scroll: ScrollHandle::new(),
            _search_updates: cx.observe(&search, |_, _, cx| cx.notify()),
            search,
            setup: setup::Setup::new(),
            error: None,
        }
    }

    fn save(&self, file: &str, value: &impl Serialize) -> io::Result<()> {
        save_json(&self.directory, file, value)
    }

    pub(super) fn saving_history(&self) -> bool {
        self.history_write.is_some()
    }
}

fn save_json(directory: &Path, file: &str, value: &impl Serialize) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(directory)?;
    use std::io::Write as _;
    tmp.write_all(&serde_json::to_vec(value)?)?;
    tmp.persist(directory.join(file))?;
    Ok(())
}

fn load<T: serde::de::DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match std::fs::File::open(path) {
        Ok(file) => Ok(serde_json::from_reader(io::BufReader::new(file))?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

impl RecentHost {
    fn agent_id(self) -> String {
        let id = self.id;
        match self.library {
            Library::Local => format!("local/{id}"),
            Library::Cloud(account) => format!("{account}/{id}"),
            Library::Team(account, team) => format!("{account}/{team}/{id}"),
        }
    }

    fn from_agent_id(value: &str) -> Option<Self> {
        let (scope, id) = value.rsplit_once('/')?;
        let library = match scope.split_once('/') {
            Some((account, team)) => Library::Team(account.parse().ok()?, team.parse().ok()?),
            None if scope == "local" => Library::Local,
            None => Library::Cloud(scope.parse().ok()?),
        };
        Some(Self {
            library,
            id: id.parse().ok()?,
        })
    }
}

#[test]
fn agent_ids_preserve_vault_scope() {
    let account = Uuid::new_v4();
    for library in [
        Library::Local,
        Library::Cloud(account),
        Library::Team(account, Uuid::new_v4()),
    ] {
        let profile = RecentHost {
            library,
            id: Uuid::new_v4(),
        };
        assert!(RecentHost::from_agent_id(&profile.agent_id()) == Some(profile));
    }
    assert!(RecentHost::from_agent_id("local/other/host").is_none());
}

impl Hosts {
    fn agent_hosts(&self) -> impl Iterator<Item = Host> + '_ {
        self.documents()
            .filter_map(|(library, doc)| self.agent_host_for(library, doc, false))
    }

    fn agent_host(&self, library: Library, doc: &Document) -> Option<Host> {
        self.agent_host_for(library, doc, true)
    }

    fn agent_host_for(&self, library: Library, doc: &Document, require_ssh: bool) -> Option<Host> {
        let Document::Profile { name, .. } = doc else {
            return None;
        };
        if (require_ssh && !doc.ssh_enabled()) || !self.cloud.can_read(library) {
            return None;
        }
        let (id, target) = self.effective_profile_target(library, doc)?;
        let profile = RecentHost { library, id };
        Some(Host {
            profile,
            id: profile.agent_id(),
            vault: library.label(self),
            name: ui::visible_text(if name.is_empty() { &target.host } else { name }, false),
            address: target.host,
            port: target.port,
            ssh_enabled: doc.ssh_enabled(),
        })
    }

    fn authorized_agent_host(&self, id: &str) -> Option<Host> {
        let profile = RecentHost::from_agent_id(id)?;
        let host = self.authorized_profile(profile, None)?;
        (host.id == id).then_some(host)
    }

    fn authorized_management_host(&self, id: &str) -> Option<Host> {
        let profile = RecentHost::from_agent_id(id)?;
        let access = self.agents.access.as_ref()?;
        let doc = profile.find_in(self.library_documents(profile.library), None)?;
        let host = self.agent_host_for(profile.library, doc, false)?;
        (host.id == id && access.allows(&host)).then_some(host)
    }

    fn authorized_profile(
        &self,
        profile: RecentHost,
        hint: Option<&std::cell::Cell<usize>>,
    ) -> Option<Host> {
        let access = self.agents.access.as_ref()?;
        let doc = profile.find_in(self.library_documents(profile.library), hint)?;
        self.agent_host(profile.library, doc)
            .filter(|host| access.allows(host))
    }

    pub(super) fn restore_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agents.history = load(&self.agents.directory.join(ACTIVITY)).unwrap_or_default();
        match load::<Option<Access>>(&self.agents.directory.join(ACCESS)) {
            Ok(Some(access)) => {
                self.agents.draft = access.clone();
                self.start_agents(access, false, window, cx);
            }
            Ok(None) => {}
            Err(_) => self.agents.error = Some(self.text(tr!("agents_save_error"))),
        }
    }

    fn start_agents(
        &mut self,
        access: Access,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library_store.database.is_none() {
            return;
        }
        if self.agents.service.is_none() {
            let Ok((bridge, mut incoming)) = Bridge::start(&self.agents.directory, &self.runtime)
            else {
                self.agents.error = Some(self.text(tr!("agents_start_error")));
                cx.notify();
                return;
            };
            let listener = cx.spawn_in(window, async move |owner, cx| {
                while let Some(call) = incoming.recv().await {
                    if owner
                        .update_in(cx, |hosts, window, cx| {
                            hosts.agent_message(call, window, cx)
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                let _ = owner.update(cx, |hosts, cx| {
                    hosts.stop_agents(false, cx);
                    hosts.agents.error = Some(hosts.text(tr!("agents_start_error")));
                });
            });
            self.agents.service = Some((bridge, listener));
        }
        if save && self.agents.save(ACCESS, &access).is_err() {
            if self.agents.access.is_none() {
                self.agents.service = None;
            }
            self.agents.error = Some(self.text(tr!("agents_save_error")));
            cx.notify();
            return;
        }
        self.agents.access = Some(access.clone());
        self.agents.draft = access;
        self.agents.error = None;
        self.agents.editing = false;
        self.cancel_agent_jobs(cx);
        self.fail_pending_host_calls("AI Agents access changed", cx);
        self.fail_pending_forwarding_calls("AI Agents access changed", cx);
        self.stop_agent_forwarding(cx);
        cx.notify();
    }

    fn stop_agents(&mut self, save: bool, cx: &mut Context<Self>) {
        self.agents.clients.clear();
        self.agents.access = None;
        self.agents.editing = true;
        self.cancel_agent_jobs(cx);
        self.fail_pending_host_calls("Access was disabled", cx);
        self.fail_pending_forwarding_calls("Access was disabled", cx);
        self.stop_agent_forwarding(cx);
        self.agents.error = if save && self.agents.save(ACCESS, &Option::<Access>::None).is_err() {
            Some(self.text(tr!("agents_disable_error")))
        } else {
            None
        };
        self.agents.service = None;
        cx.notify();
    }
}

#[test]
fn grants_are_scoped_to_vault_host_and_effective_endpoint() {
    let mut host = Host {
        profile: RecentHost {
            library: Library::Local,
            id: Uuid::new_v4(),
        },
        id: "local/a".into(),
        name: "test".into(),
        vault: "device".into(),
        address: "server".into(),
        port: 22,
        ssh_enabled: true,
    };
    let mut access = Access::default();
    assert!(!access.allows(&host));
    access.selected.insert(host.id.clone(), host.endpoint());
    assert!(access.allows(&host));
    host.port = 2222;
    assert!(!access.allows(&host));
    host.port = 22;
    host.id = "team/a".into();
    assert!(!access.allows(&host));
    access.all = true;
    assert!(access.allows(&host));
}

#[test]
fn existing_agent_access_defaults_host_management_off() {
    let access: Access = serde_json::from_str(r#"{"all":true,"selected":{}}"#).unwrap();
    assert!(access.all);
    assert_eq!(access.mode(), AccessMode::All);
    assert!(!access.manage_hosts);
    assert!(!access.manage_forwarding);
}

#[test]
fn blocklist_allows_unblocked_hosts_and_keeps_blocked_hosts_blocked() {
    let mut host = Host {
        profile: RecentHost {
            library: Library::Local,
            id: Uuid::new_v4(),
        },
        id: "local/blocked".into(),
        name: "blocked".into(),
        vault: "device".into(),
        address: "server".into(),
        port: 22,
        ssh_enabled: true,
    };
    let mut access = Access::default();
    access.set_mode(AccessMode::Blocklist);
    assert!(access.allows(&host));
    access.blocked.insert(host.id.clone(), host.endpoint());
    assert!(access.blocks(&host));
    assert!(!access.allows(&host));
    host.port = 2222;
    assert!(!access.allows(&host));
    access.blocked.clear();
    assert!(access.allows(&host));
    access.blocked.insert(host.id.clone(), host.endpoint());
    let restored: Access = serde_json::from_str(&serde_json::to_string(&access).unwrap()).unwrap();
    assert_eq!(restored.mode(), AccessMode::Blocklist);
    assert!(!restored.allows(&host));
}

#[test]
fn pending_commit_allows_only_one_outcome() {
    let cancelled = PendingCommit::new();
    assert!(cancelled.cancel());
    assert!(!cancelled.commit());
    assert!(cancelled.is_cancelled());

    let committed = PendingCommit::new();
    assert!(committed.commit());
    assert!(!committed.cancel());
    assert!(!committed.is_cancelled());
}
