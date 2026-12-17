use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const SYNC_FORMAT_HEADER: &str = "alumnus-sync-format";
pub const SYNC_FORMAT: u16 = 1;
pub const SYNC_WRITE_CONTENT_TYPE: &str = "application/vnd.alumnus.sync";

mod environment;
mod forwarding;
mod interface_theme;
mod proxy;
mod snippet;
mod team_credentials;
pub use environment::{EnvironmentVariable, MAX_ENVIRONMENT_VARIABLES, validate_environment};
pub use forwarding::{Forwarding, ForwardingEndpoint, ForwardingMode};
pub use interface_theme::{
    InterfaceColor, InterfacePalette, InterfacePaletteBase, InterfaceTheme, InterfaceThemeExchange,
    InterfaceThemeSettings,
};
pub use proxy::{ProxyKind, ProxySettings, host_port, unbracket_host, valid_proxy_host};
pub use snippet::{MAX_SNIPPET_INPUTS, SnippetInput, SnippetInputEscape};
pub use team_credentials::*;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ClientConfiguration {
    pub issuer: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub audience: Option<String>,
    pub resource: Option<String>,
}

pub const PASSWORD_ISSUER: &str = "urn:alumnus:password";

#[derive(Clone, Deserialize, Serialize)]
pub struct SignInConfiguration {
    #[serde(flatten)]
    pub oidc: Option<ClientConfiguration>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub password: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PasswordLogin<P> {
    pub username: String,
    pub password: P,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PasswordRefresh<P> {
    pub refresh_token: P,
}

#[derive(Deserialize, Serialize)]
pub struct PasswordTokens<P> {
    pub subject: Uuid,
    pub username: String,
    pub access_token: P,
    pub refresh_token: Option<P>,
    pub expires_in: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultRole {
    Owner,
    Editor,
    Viewer,
}

impl VaultRole {
    pub fn can_edit(self) -> bool {
        self != Self::Viewer
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamVault {
    pub id: Uuid,
    pub name: String,
    pub role: VaultRole,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetVaultArchive {
    pub archived: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct VaultMember {
    pub id: i64,
    pub issuer: String,
    pub subject: String,
    pub role: VaultRole,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateVault {
    pub name: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InviteToVault {
    pub role: VaultRole,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VaultInvitation {
    pub token: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Profile,
    Group,
    Credential,
    Snippet,
    SnippetPackage,
    ForwardingRule,
}

impl EntityKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Group => "group",
            Self::Credential => "credential",
            Self::Snippet => "snippet",
            Self::SnippetPackage => "snippet_package",
            Self::ForwardingRule => "forwarding_rule",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityKey {
    pub kind: EntityKind,
    pub id: Uuid,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackspaceMode {
    #[default]
    Default,
    ControlH,
}

impl BackspaceMode {
    pub fn byte(self) -> u8 {
        match self {
            Self::Default => 0x7f,
            Self::ControlH => 0x08,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalEncoding {
    #[default]
    Utf8,
    Big5,
    Cp437,
    Cp737,
    EucJp,
    EucKr,
    Gb18030,
    ShiftJis,
    Windows1251,
    Windows1252,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalTheme {
    #[default]
    Dark,
    Light,
    Graphite,
    Midnight,
    Forest,
    Hacker,
    Kankitsu,
    Shimokitazawa,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalSettings {
    #[serde(default, skip_serializing_if = "is_false")]
    pub ssh_disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telnet: Option<TelnetSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<TerminalEncoding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<TerminalTheme>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_snippet: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<EnvironmentVariable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mosh: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TelnetSettings {
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<TerminalEncoding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<TerminalTheme>,
}

impl Default for TelnetSettings {
    fn default() -> Self {
        Self {
            port: 23,
            encoding: None,
            theme: None,
        }
    }
}

impl TerminalSettings {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn inherit_group_defaults(&mut self, defaults: &GroupSettings) {
        self.encoding = self.encoding.or(defaults.encoding);
        self.theme = self.theme.or(defaults.theme);
        self.startup_snippet = self.startup_snippet.or(defaults.startup_snippet);
        self.mosh = self.mosh.or(defaults.mosh);
        if self.environment.is_empty() {
            self.environment.clone_from(&defaults.environment);
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jump_hosts: Option<Vec<Uuid>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backspace: Option<BackspaceMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<TerminalEncoding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<TerminalTheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_snippet: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<EnvironmentVariable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mosh: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<ProxySettings>,
}

impl GroupSettings {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn inherit(&mut self, parent: &Self) {
        self.port = self.port.or(parent.port);
        self.identity = self.identity.or(parent.identity);
        self.backspace = self.backspace.or(parent.backspace);
        self.encoding = self.encoding.or(parent.encoding);
        self.theme = self.theme.or(parent.theme);
        self.startup_snippet = self.startup_snippet.or(parent.startup_snippet);
        self.mosh = self.mosh.or(parent.mosh);
        if self.environment.is_empty() {
            self.environment.clone_from(&parent.environment);
        }
        if self.proxy.is_none() {
            self.proxy.clone_from(&parent.proxy);
        }
        if self.jump_hosts.is_none() {
            self.jump_hosts.clone_from(&parent.jump_hosts);
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Document {
    Profile {
        id: Uuid,
        name: String,
        host: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        username: String,
        group_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        backspace: Option<BackspaceMode>,
        #[serde(default, skip_serializing_if = "TerminalSettings::is_default")]
        terminal: TerminalSettings,
        #[serde(skip_serializing_if = "Option::is_none")]
        proxy: Option<ProxySettings>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        jump_hosts: Option<Vec<Uuid>>,
        #[serde(default, skip_serializing_if = "is_false")]
        use_host_defaults: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        use_host_credentials: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        prefer_group_credentials: bool,
    },
    Group {
        id: Uuid,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_id: Option<Uuid>,
        #[serde(default, skip_serializing_if = "GroupSettings::is_empty")]
        settings: GroupSettings,
    },
    Snippet {
        id: Uuid,
        name: String,
        script: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inputs: Vec<SnippetInput>,
        #[serde(skip_serializing_if = "Option::is_none")]
        package_id: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        targets: Vec<Uuid>,
    },
    SnippetPackage {
        id: Uuid,
        name: String,
    },
    ForwardingRule {
        id: Uuid,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        ssh_host: Option<Uuid>,
        forwarding: Forwarding,
    },
    Credential {
        id: Uuid,
        sealed: String,
    },
    Encrypted {
        key: EntityKey,
        sealed: String,
    },
}

impl Document {
    pub fn telnet_endpoint(&self) -> Option<(&str, u16)> {
        let Self::Profile { host, terminal, .. } = self else {
            return None;
        };
        Some((host, terminal.telnet?.port))
    }

    pub fn ssh_enabled(&self) -> bool {
        matches!(self, Self::Profile { terminal, .. } if !terminal.ssh_disabled)
    }

    pub fn ssh_port_in(&self, documents: &[Document]) -> Option<u16> {
        let Self::Profile {
            port,
            group_id,
            use_host_defaults,
            ..
        } = self
        else {
            return None;
        };
        Some(
            port.or_else(|| {
                if *use_host_defaults || group_id.is_none() {
                    None
                } else {
                    inherited_group_settings(documents, *group_id).port
                }
            })
            .unwrap_or(22),
        )
    }

    pub fn proxy(&self) -> Option<&ProxySettings> {
        match self {
            Self::Profile { proxy, .. } => proxy.as_ref(),
            Self::Group { settings, .. } => settings.proxy.as_ref(),
            _ => None,
        }
    }

    pub fn proxy_in<'a>(&'a self, documents: &'a [Document]) -> Option<(Uuid, &'a ProxySettings)> {
        let Self::Profile {
            id,
            proxy,
            group_id,
            use_host_defaults,
            ..
        } = self
        else {
            return None;
        };
        if let Some(proxy) = proxy {
            return Some((*id, proxy));
        }
        if *use_host_defaults {
            return None;
        }
        group_ancestors(documents, *group_id)
            .find_map(|group| group.proxy().map(|proxy| (group.key().id, proxy)))
    }

    pub fn startup_snippet(&self) -> Option<Uuid> {
        match self {
            Self::Profile { terminal, .. } => terminal.startup_snippet,
            Self::Group { settings, .. } => settings.startup_snippet,
            _ => None,
        }
    }

    pub fn startup_snippet_mut(&mut self) -> Option<&mut Option<Uuid>> {
        match self {
            Self::Profile { terminal, .. } => Some(&mut terminal.startup_snippet),
            Self::Group { settings, .. } => Some(&mut settings.startup_snippet),
            _ => None,
        }
    }

    pub fn prefers_group_credentials(&self) -> bool {
        matches!(
            self,
            Self::Profile {
                group_id: Some(_),
                use_host_defaults: false,
                use_host_credentials: false,
                prefer_group_credentials: true,
                ..
            }
        )
    }

    pub fn parent_group(&self) -> Option<Uuid> {
        match self {
            Self::Profile { group_id, .. }
            | Self::Group {
                parent_id: group_id,
                ..
            } => *group_id,
            _ => None,
        }
    }

    pub fn set_parent_group(&mut self, parent: Option<Uuid>) {
        match self {
            Self::Profile {
                group_id,
                prefer_group_credentials,
                ..
            } => {
                *group_id = parent;
                if parent.is_none() {
                    *prefer_group_credentials = false;
                }
            }
            Self::Group { parent_id, .. } => *parent_id = parent,
            _ => {}
        }
    }

    pub fn key(&self) -> EntityKey {
        match self {
            Self::Profile { id, .. } => EntityKey {
                kind: EntityKind::Profile,
                id: *id,
            },
            Self::Group { id, .. } => EntityKey {
                kind: EntityKind::Group,
                id: *id,
            },
            Self::Snippet { id, .. } => EntityKey {
                kind: EntityKind::Snippet,
                id: *id,
            },
            Self::SnippetPackage { id, .. } => EntityKey {
                kind: EntityKind::SnippetPackage,
                id: *id,
            },
            Self::ForwardingRule { id, .. } => EntityKey {
                kind: EntityKind::ForwardingRule,
                id: *id,
            },
            Self::Credential { id, .. } => EntityKey {
                kind: EntityKind::Credential,
                id: *id,
            },
            Self::Encrypted { key, .. } => *key,
        }
    }

    pub fn validate(&self) -> Result<(), InvalidField> {
        match self {
            Self::Profile {
                id,
                name,
                host,
                port,
                username,
                tags,
                jump_hosts,
                proxy,
                terminal,
                ..
            } => {
                validate_text(name, 200, InvalidField::Name)?;
                validate_text(host, 255, InvalidField::Host)?;
                if !username.is_empty() {
                    validate_text(username, 255, InvalidField::Username)?;
                }
                if *port == Some(0) || terminal.telnet.is_some_and(|settings| settings.port == 0) {
                    return Err(InvalidField::Port);
                }
                if host.chars().any(char::is_whitespace) {
                    return Err(InvalidField::Host);
                }
                if proxy.as_ref().is_some_and(|proxy| !proxy.is_valid()) {
                    return Err(InvalidField::Proxy);
                }
                let mut unique = HashSet::new();
                if tags.len() > MAX_HOST_TAGS
                    || tags
                        .iter()
                        .any(|tag| !valid_tag(tag) || !unique.insert(tag.to_lowercase()))
                {
                    return Err(InvalidField::Tags);
                }
                validate_jumps(jump_hosts.as_deref().unwrap_or_default(), Some(*id))?;
                validate_environment(&terminal.environment)
            }
            Self::Group {
                id,
                name,
                parent_id,
                settings,
            } => {
                validate_text(name, 200, InvalidField::Name)?;
                if *parent_id == Some(*id) {
                    return Err(InvalidField::ParentGroup);
                }
                if settings.port == Some(0) {
                    return Err(InvalidField::Port);
                }
                if let Some(hops) = &settings.jump_hosts {
                    validate_jumps(hops, None)?;
                }
                if settings
                    .proxy
                    .as_ref()
                    .is_some_and(|proxy| !proxy.is_valid())
                {
                    return Err(InvalidField::Proxy);
                }
                validate_environment(&settings.environment)
            }
            Self::Credential { sealed, .. } => validate_sealed(sealed, MAX_SEALED_CREDENTIAL),
            Self::Snippet {
                name,
                script,
                inputs,
                targets,
                ..
            } => {
                if !name.is_empty() {
                    validate_text(name, 200, InvalidField::Name)?;
                }
                if script.trim().is_empty()
                    || script.len() > MAX_SNIPPET_BYTES
                    || script
                        .chars()
                        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
                {
                    return Err(InvalidField::Script);
                }
                snippet::validate_inputs(inputs)?;
                let mut seen = HashSet::new();
                if targets.len() > MAX_SNIPPET_TARGETS || targets.iter().any(|id| !seen.insert(id))
                {
                    return Err(InvalidField::SnippetTargets);
                }
                Ok(())
            }
            Self::SnippetPackage { name, .. } => validate_text(name, 200, InvalidField::Name),
            Self::ForwardingRule {
                name,
                ssh_host,
                forwarding,
                ..
            } => {
                validate_text(name, 200, InvalidField::Name)?;
                if ssh_host.is_some_and(|host| host.is_nil()) {
                    return Err(InvalidField::Host);
                }
                forwarding.validate()
            }
            Self::Encrypted { key, sealed } => {
                let limit = match key.kind {
                    EntityKind::Credential => return Err(InvalidField::Credential),
                    EntityKind::Snippet => MAX_SEALED_SNIPPET,
                    _ => MAX_SEALED_HOST,
                };
                validate_sealed(sealed, limit)
            }
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn validate_jumps(jumps: &[Uuid], destination: Option<Uuid>) -> Result<(), InvalidField> {
    let mut seen = HashSet::new();
    if jumps.len() > MAX_JUMP_HOSTS
        || jumps
            .iter()
            .any(|&id| Some(id) == destination || !seen.insert(id))
    {
        return Err(InvalidField::JumpHosts);
    }
    Ok(())
}

pub fn group_ancestors(
    documents: &[Document],
    parent: Option<Uuid>,
) -> impl Iterator<Item = &Document> {
    let groups: HashMap<_, _> = documents
        .iter()
        .filter_map(|document| {
            let Document::Group { id, .. } = document else {
                return None;
            };
            Some((*id, document))
        })
        .collect();
    let mut parent = parent;
    let mut visited = HashSet::new();
    std::iter::from_fn(move || {
        let id = parent?;
        if !visited.insert(id) {
            return None;
        }
        let group = *groups.get(&id)?;
        parent = group.parent_group();
        Some(group)
    })
}

pub fn inherited_group_settings(documents: &[Document], parent: Option<Uuid>) -> GroupSettings {
    let mut result = GroupSettings::default();
    for group in group_ancestors(documents, parent) {
        if let Document::Group { settings, .. } = group {
            result.inherit(settings);
        }
    }
    result
}

/// Detach members of a removed group without changing their SSH endpoint.
pub fn detach_removed_group(document: &mut Document, group: Uuid, before: &[Document]) {
    let parent = document.parent_group();
    if parent == Some(group) {
        let port = inherited_group_settings(before, parent).port;
        match document {
            Document::Profile {
                port: explicit,
                use_host_defaults: false,
                ..
            } => {
                *explicit = explicit.or(port);
            }
            Document::Group { settings, .. } => settings.port = settings.port.or(port),
            _ => {}
        }
        document.set_parent_group(None);
    } else if let Document::Profile {
        prefer_group_credentials: true,
        ..
    } = document
    {
        let mut remaining_identity = false;
        for ancestor in group_ancestors(before, parent) {
            let Document::Group { id, settings, .. } = ancestor else {
                break;
            };
            if *id == group {
                if !remaining_identity
                    && let Document::Profile {
                        prefer_group_credentials,
                        ..
                    } = document
                {
                    *prefer_group_credentials = false;
                }
                break;
            }
            remaining_identity |= settings.identity.is_some();
        }
    }
}

pub fn normalize_group_parents(documents: &mut [Document]) {
    let parents: HashMap<_, _> = documents
        .iter()
        .filter_map(|document| {
            let Document::Group { id, parent_id, .. } = document else {
                return None;
            };
            Some((*id, *parent_id))
        })
        .collect();
    for document in documents {
        let Some(parent) = document.parent_group() else {
            continue;
        };
        if !parents.contains_key(&parent) {
            document.set_parent_group(None);
        } else if let Document::Group { id, .. } = document {
            // Two encrypted edits made offline can introduce a cycle when they meet.
            let mut next = Some(parent);
            let mut visited = HashSet::new();
            while let Some(ancestor) = next {
                if ancestor == *id {
                    document.set_parent_group(None);
                    break;
                }
                if !visited.insert(ancestor) {
                    break;
                }
                next = parents.get(&ancestor).copied().flatten();
            }
        }
    }
}

pub const MAX_HOST_TAGS: usize = 16;
pub const MAX_VAULT_RECORDS: usize = 1024;
pub const MAX_SEALED_CREDENTIAL: usize = 192 * 1024;
pub const MAX_SEALED_HOST: usize = 16 * 1024;
pub const MAX_SEALED_SNIPPET: usize = 32 * 1024;
pub const MAX_JUMP_HOSTS: usize = 8;
pub const MAX_SNIPPET_BYTES: usize = 5000;
pub const MAX_SNIPPET_TARGETS: usize = 16;
const MAX_TAG_BYTES: usize = 64;

fn validate_sealed(sealed: &str, limit: usize) -> Result<(), InvalidField> {
    if (38..=limit).contains(&sealed.len())
        && sealed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Ok(())
    } else {
        Err(InvalidField::Credential)
    }
}

pub fn valid_tag(tag: &str) -> bool {
    tag == tag.trim() && validate_text(tag, MAX_TAG_BYTES, InvalidField::Tags).is_ok()
}

fn validate_text(text: &str, max_bytes: usize, field: InvalidField) -> Result<(), InvalidField> {
    if !valid_text(text, max_bytes) {
        return Err(field);
    }
    Ok(())
}

pub fn valid_text(text: &str, max_bytes: usize) -> bool {
    !text.trim().is_empty() && text.len() <= max_bytes && !text.chars().any(char::is_control)
}

pub fn valid_uri(url: &url::Url) -> bool {
    url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
}

pub fn valid_https_url(url: &url::Url) -> bool {
    url.scheme() == "https" && url.host().is_some() && valid_uri(url)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum InvalidField {
    #[error("Invalid name")]
    Name,
    #[error("Invalid host")]
    Host,
    #[error("Invalid port")]
    Port,
    #[error("Invalid username")]
    Username,
    #[error("Invalid host tags")]
    Tags,
    #[error("Invalid SSH host chain")]
    JumpHosts,
    #[error("Invalid SSH proxy")]
    Proxy,
    #[error("Invalid SSH environment variables")]
    Environment,
    #[error("Groups cannot be nested in a cycle")]
    ParentGroup,
    #[error("Invalid encrypted credential")]
    Credential,
    #[error("Invalid snippet script")]
    Script,
    #[error("Invalid snippet targets")]
    SnippetTargets,
    #[error("Invalid snippet input fields")]
    SnippetInputs,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mutation {
    Put { document: Box<Document> },
    Delete { key: EntityKey },
}

impl Mutation {
    pub fn into_document(self) -> Option<Document> {
        match self {
            Self::Put { document } => Some(*document),
            Self::Delete { .. } => None,
        }
    }

    pub fn put(document: Document) -> Self {
        Self::Put {
            document: Box::new(document),
        }
    }

    pub fn key(&self) -> EntityKey {
        match self {
            Self::Put { document } => document.key(),
            Self::Delete { key } => *key,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Change {
    pub revision: i64,
    pub mutation: Mutation,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub id: Uuid,
    pub cursor: String,
    pub base_revision: Option<i64>,
    pub mutation: Mutation,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Snapshot {
    pub cursor: String,
    pub generation: Uuid,
    pub records: Vec<Change>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Changes {
    pub cursor: String,
    pub has_more: bool,
    pub records: Vec<Change>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    VaultLimit,
    CreationLimit,
    InvalidInvitation,
    Unauthorized,
    Forbidden,
    InvalidRequest,
    Conflict,
    CursorExpired,
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Change>,
}

#[cfg(test)]
mod tests;
