pub(crate) mod cli;
pub(crate) mod ipc;
mod mcp;
pub(crate) mod pty;

use alumnus_client_core::ssh::{
    automation::{MAX_READ, Operation, Output},
    sftp::Kind,
};
use alumnus_sync_protocol::{
    BackspaceMode, EnvironmentVariable, ForwardingMode, ProxySettings, TerminalEncoding,
    TerminalTheme,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::str::FromStr;
use uuid::Uuid;

pub(crate) type Reply = Result<Value, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Clearable<T> {
    Set(T),
    Clear,
}

impl<T> Clearable<T> {
    pub(crate) fn into_option(self) -> Option<T> {
        match self {
            Self::Set(value) => Some(value),
            Self::Clear => None,
        }
    }
}

impl<T: Serialize> Serialize for Clearable<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Set(value) => value.serialize(serializer),
            Self::Clear => serializer.serialize_none(),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Clearable<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Option::<T>::deserialize(deserializer)? {
            Some(value) => Self::Set(value),
            None => Self::Clear,
        })
    }
}

fn is_clear_word(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "none" | "null" | "inherit" | "unset" | "clear"
    )
}

fn deserialize_optional_clearable<'de, D, T>(
    deserializer: D,
) -> Result<Option<Clearable<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Clearable::<T>::deserialize(deserializer).map(Some)
}

impl<T: FromStr> FromStr for Clearable<T> {
    type Err = T::Err;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if is_clear_word(value) {
            Ok(Self::Clear)
        } else {
            T::from_str(value.trim()).map(Self::Set)
        }
    }
}

fn parse_clearable_enum<T: serde::de::DeserializeOwned>(
    value: &str,
    name: &str,
) -> Result<Clearable<T>, String> {
    let value = value.trim();
    if is_clear_word(value) {
        return Ok(Clearable::Clear);
    }
    let normalized = value.to_ascii_lowercase().replace('-', "_");
    serde_json::from_value(json!(normalized))
        .map(Clearable::Set)
        .map_err(|_| format!("Invalid {name}: {value}"))
}

fn parse_encoding(value: &str) -> Result<Clearable<TerminalEncoding>, String> {
    parse_clearable_enum(value, "terminal encoding")
}

fn parse_theme(value: &str) -> Result<Clearable<TerminalTheme>, String> {
    parse_clearable_enum(value, "terminal theme")
}

fn parse_backspace(value: &str) -> Result<Clearable<BackspaceMode>, String> {
    parse_clearable_enum(value, "backspace mode")
}

fn parse_forwarding_mode(value: &str) -> Result<ForwardingMode, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "local" => Ok(ForwardingMode::Local),
        "remote" => Ok(ForwardingMode::Remote),
        "dynamic" => Ok(ForwardingMode::Dynamic),
        _ => Err(format!("Invalid forwarding mode: {value}")),
    }
}

fn parse_jump_hosts(value: &str) -> Result<Clearable<Vec<Uuid>>, String> {
    if is_clear_word(value) {
        return Ok(Clearable::Clear);
    }
    value
        .split(',')
        .map(|part| {
            Uuid::parse_str(part.trim())
                .map_err(|_| format!("Invalid jump host ID: {}", part.trim()))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Clearable::Set)
}

fn parse_proxy(value: &str) -> Result<Clearable<ProxySettings>, String> {
    if is_clear_word(value) {
        return Ok(Clearable::Clear);
    }
    serde_json::from_str::<ProxySettings>(value)
        .map(Clearable::Set)
        .map_err(|error| format!("Invalid proxy JSON: {error}"))
}

fn parse_environment_variable(value: &str) -> Result<EnvironmentVariable, String> {
    let (name, value) = value
        .split_once('=')
        .ok_or_else(|| "Environment variables must use KEY=VALUE".to_owned())?;
    Ok(EnvironmentVariable {
        name: name.trim().to_owned(),
        value: value.to_owned(),
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, clap::Args)]
pub(crate) struct HostOptions {
    /// Storage vault: local, connection UUID, or connection/team UUID
    #[arg(long, value_name = "LIBRARY")]
    #[serde(default)]
    pub(crate) library: Option<String>,
    /// Display name (defaults to the address)
    #[arg(long)]
    #[serde(default)]
    pub(crate) name: Option<String>,
    /// SSH port (none inherits from the group)
    #[arg(long)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) port: Option<Clearable<u16>>,
    /// SSH username (empty clears it)
    #[arg(long)]
    #[serde(default)]
    pub(crate) username: Option<String>,
    /// Parent group ID (none removes it)
    #[arg(long)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) group_id: Option<Clearable<Uuid>>,
    /// Backspace mode: default, control_h, or none
    #[arg(long, value_parser = parse_backspace)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) backspace: Option<Clearable<BackspaceMode>>,
    /// Enable or disable SSH
    #[arg(long)]
    #[serde(default)]
    pub(crate) ssh_enabled: Option<bool>,
    /// Enable or disable Telnet
    #[arg(long)]
    #[serde(default)]
    pub(crate) telnet_enabled: Option<bool>,
    /// Telnet port
    #[arg(long)]
    #[serde(default)]
    pub(crate) telnet_port: Option<u16>,
    /// Telnet encoding (none clears it)
    #[arg(long, value_parser = parse_encoding)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) telnet_encoding: Option<Clearable<TerminalEncoding>>,
    /// Telnet theme (none clears it)
    #[arg(long, value_parser = parse_theme)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) telnet_theme: Option<Clearable<TerminalTheme>>,
    /// Terminal encoding (none inherits from the group)
    #[arg(long, value_parser = parse_encoding)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) encoding: Option<Clearable<TerminalEncoding>>,
    /// Terminal theme (none inherits from the group)
    #[arg(long, value_parser = parse_theme)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) theme: Option<Clearable<TerminalTheme>>,
    /// Startup snippet ID (none clears it)
    #[arg(long)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) startup_snippet: Option<Clearable<Uuid>>,
    /// Environment variable as KEY=VALUE (repeatable)
    #[arg(long = "env", value_name = "KEY=VALUE", value_parser = parse_environment_variable)]
    #[serde(default)]
    pub(crate) environment: Option<Vec<EnvironmentVariable>>,
    /// Clear all environment variables
    #[arg(long, visible_alias = "clear-env")]
    #[serde(skip)]
    pub(crate) clear_environment: bool,
    /// Enable Mosh (true, false, or none to inherit)
    #[arg(long)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) mosh: Option<Clearable<bool>>,
    /// Proxy settings as a JSON object, or none to remove it
    #[arg(long, value_parser = parse_proxy)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) proxy: Option<Clearable<ProxySettings>>,
    /// Host tags (repeatable)
    #[arg(long = "tag", value_name = "TAG")]
    #[serde(default)]
    pub(crate) tags: Option<Vec<String>>,
    /// Clear all host tags
    #[arg(long)]
    #[serde(skip)]
    pub(crate) clear_tags: bool,
    /// Jump host IDs separated by commas, or none to inherit
    #[arg(long, value_parser = parse_jump_hosts)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) jump_hosts: Option<Clearable<Vec<Uuid>>>,
    /// Use host-level connection defaults instead of inheriting from the parent group
    #[arg(long)]
    #[serde(default)]
    pub(crate) use_host_defaults: Option<bool>,
    /// Use host-level credentials instead of inherited group credentials
    #[arg(long)]
    #[serde(default)]
    pub(crate) use_host_credentials: Option<bool>,
    /// Prefer group credentials when a parent group has an identity
    #[arg(long)]
    #[serde(default)]
    pub(crate) prefer_group_credentials: Option<bool>,
    /// Existing SSH key ID (none removes the assigned key)
    #[arg(long)]
    #[serde(default, deserialize_with = "deserialize_optional_clearable")]
    pub(crate) key_id: Option<Clearable<Uuid>>,
}

#[derive(Serialize, Deserialize, Clone, clap::Subcommand)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    /// List authorized SSH hosts, optionally filtered by name, address or vault
    #[command(name = "hosts")]
    HostsList {
        #[arg(default_value = "", hide_default_value = true)]
        #[serde(default)]
        query: String,
    },
    /// Run a non-interactive SSH command
    #[command(name = "exec")]
    SshExec {
        #[arg(value_name = "HOST_ID")]
        host: String,
        /// Quote the entire command as one argument
        #[arg(allow_hyphen_values = true)]
        command: String,
    },
    /// List a directory over SFTP
    #[command(name = "ls")]
    SftpList {
        #[arg(value_name = "HOST_ID")]
        host: String,
        path: String,
        /// Number of directory entries to skip
        #[arg(default_value_t = 0)]
        #[serde(default)]
        offset: usize,
    },
    /// Read a file over SFTP
    #[command(name = "read")]
    SftpRead {
        #[arg(value_name = "HOST_ID")]
        host: String,
        path: String,
        /// Starting byte offset
        #[arg(default_value_t = 0)]
        #[serde(default)]
        offset: u64,
        /// Maximum bytes to read
        #[arg(
            default_value_t = MAX_READ,
            value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=MAX_READ as u64)
        )]
        #[serde(default = "read_size")]
        limit: usize,
        /// Encode the content as base64 for binary or exact byte reads
        #[arg(long)]
        #[serde(default)]
        base64: bool,
    },
    /// Add an SSH host to a writable vault
    #[command(name = "add-host")]
    HostsAdd {
        /// Hostname or IP address
        address: String,
        #[command(flatten)]
        #[serde(flatten)]
        options: Box<HostOptions>,
    },
    /// Update an authorized SSH host
    #[command(name = "update-host")]
    HostsUpdate {
        #[arg(value_name = "HOST_ID")]
        host: String,
        /// New hostname or IP address
        #[arg(long)]
        #[serde(default)]
        address: Option<String>,
        #[command(flatten)]
        #[serde(flatten)]
        options: Box<HostOptions>,
    },
    /// Delete an authorized SSH host
    #[command(name = "delete-host")]
    HostsDelete {
        #[arg(value_name = "HOST_ID")]
        host: String,
    },
    /// List authorized port forwarding rules
    #[command(name = "forwarding")]
    ForwardingList {
        #[arg(default_value = "", hide_default_value = true)]
        #[serde(default)]
        query: String,
    },
    /// Add a port forwarding rule for an authorized SSH host
    #[command(name = "add-forwarding")]
    ForwardingAdd {
        #[arg(value_name = "HOST_ID")]
        host: String,
        /// Rule label (defaults to the forwarding mode name)
        #[arg(long)]
        #[serde(default)]
        name: Option<String>,
        /// Forwarding mode: local, remote, or dynamic
        #[arg(long, value_parser = parse_forwarding_mode)]
        #[serde(default)]
        mode: Option<ForwardingMode>,
        /// Listen address (defaults to 127.0.0.1)
        #[arg(long)]
        #[serde(default)]
        listen_address: Option<String>,
        /// Listen port
        #[arg(long)]
        listen_port: u16,
        /// Destination host for local or remote forwarding
        #[arg(long)]
        #[serde(default)]
        destination_host: Option<String>,
        /// Destination port for local or remote forwarding
        #[arg(long)]
        #[serde(default)]
        destination_port: Option<u16>,
    },
    /// Update an authorized port forwarding rule
    #[command(name = "update-forwarding")]
    ForwardingUpdate {
        #[arg(value_name = "RULE_ID")]
        rule: String,
        /// New authorized SSH host ID in the same vault
        #[arg(long)]
        #[serde(default)]
        host: Option<String>,
        /// New rule label
        #[arg(long)]
        #[serde(default)]
        name: Option<String>,
        /// New forwarding mode: local, remote, or dynamic
        #[arg(long, value_parser = parse_forwarding_mode)]
        #[serde(default)]
        mode: Option<ForwardingMode>,
        /// New listen address
        #[arg(long)]
        #[serde(default)]
        listen_address: Option<String>,
        /// New listen port
        #[arg(long)]
        #[serde(default)]
        listen_port: Option<u16>,
        /// New destination host
        #[arg(long)]
        #[serde(default)]
        destination_host: Option<String>,
        /// New destination port
        #[arg(long)]
        #[serde(default)]
        destination_port: Option<u16>,
    },
    /// Delete an authorized port forwarding rule
    #[command(name = "delete-forwarding")]
    ForwardingDelete {
        #[arg(value_name = "RULE_ID")]
        rule: String,
    },
    /// Start an authorized port forwarding rule
    #[command(name = "start-forwarding")]
    ForwardingStart {
        #[arg(value_name = "RULE_ID")]
        rule: String,
    },
    /// Stop an authorized port forwarding rule
    #[command(name = "stop-forwarding")]
    ForwardingStop {
        #[arg(value_name = "RULE_ID")]
        rule: String,
    },
}

fn read_size() -> usize {
    MAX_READ
}

impl Request {
    pub(crate) fn tool(&self) -> &'static str {
        match self {
            Self::HostsList { .. } => "hosts_list",
            Self::SshExec { .. } => "ssh_exec",
            Self::SftpList { .. } => "sftp_list",
            Self::SftpRead { .. } => "sftp_read",
            Self::HostsAdd { .. } => "hosts_add",
            Self::HostsUpdate { .. } => "hosts_update",
            Self::HostsDelete { .. } => "hosts_delete",
            Self::ForwardingList { .. } => "forwarding_list",
            Self::ForwardingAdd { .. } => "forwarding_add",
            Self::ForwardingUpdate { .. } => "forwarding_update",
            Self::ForwardingDelete { .. } => "forwarding_delete",
            Self::ForwardingStart { .. } => "forwarding_start",
            Self::ForwardingStop { .. } => "forwarding_stop",
        }
    }

    pub(crate) fn target(&self) -> Option<&str> {
        match self {
            Self::HostsList { .. }
            | Self::HostsAdd { .. }
            | Self::ForwardingList { .. }
            | Self::ForwardingAdd { .. }
            | Self::ForwardingUpdate { .. }
            | Self::ForwardingDelete { .. }
            | Self::ForwardingStart { .. }
            | Self::ForwardingStop { .. } => None,
            Self::SshExec { host, .. }
            | Self::SftpList { host, .. }
            | Self::SftpRead { host, .. }
            | Self::HostsUpdate { host, .. }
            | Self::HostsDelete { host } => Some(host),
        }
    }

    pub(crate) fn is_host_management(&self) -> bool {
        matches!(
            self,
            Self::HostsAdd { .. } | Self::HostsUpdate { .. } | Self::HostsDelete { .. }
        )
    }

    pub(crate) fn is_forwarding_management(&self) -> bool {
        matches!(
            self,
            Self::ForwardingList { .. }
                | Self::ForwardingAdd { .. }
                | Self::ForwardingUpdate { .. }
                | Self::ForwardingDelete { .. }
                | Self::ForwardingStart { .. }
                | Self::ForwardingStop { .. }
        )
    }

    pub(crate) fn operation(&self) -> Result<Operation, String> {
        let op = match self {
            Self::SshExec { command, .. } if !command.is_empty() && !command.contains('\0') => {
                Operation::Exec(command.clone())
            }
            Self::SftpList { path, .. } if valid_path(path) => Operation::List(path.clone()),
            Self::SftpRead {
                path,
                offset,
                limit,
                ..
            } if valid_path(path)
                && (1..=MAX_READ).contains(limit)
                && offset.checked_add(*limit as u64).is_some() =>
            {
                Operation::Read {
                    path: path.clone(),
                    offset: *offset,
                    limit: *limit,
                }
            }
            _ => return Err("Invalid command, path or read range".into()),
        };
        Ok(op)
    }

    pub(crate) fn response(&self, output: Output) -> Reply {
        Ok(match (self, output) {
            (
                Self::SshExec { .. },
                Output::Exec {
                    stdout,
                    stderr,
                    exit_code,
                    truncated,
                },
            ) => json!({
                "stdout":String::from_utf8_lossy(&stdout), "stderr":String::from_utf8_lossy(&stderr), "exit_code": exit_code, "truncated":truncated
            }),
            (
                Self::SftpRead {
                    offset,
                    limit,
                    base64,
                    ..
                },
                Output::Read(data),
            ) => {
                let next = (data.len() == *limit).then(|| offset + data.len() as u64);
                let (encoding, content) = if *base64 {
                    ("base64", STANDARD.encode(&data))
                } else {
                    ("utf-8", String::from_utf8_lossy(&data).into_owned())
                };
                json!({"content":content, "encoding":encoding, "bytes":data.len(), "next_offset":next})
            }
            (Self::SftpList { offset, .. }, Output::List(entries)) => {
                let total = entries.len();
                let page: Vec<_> = entries
                    .into_iter()
                    .skip(*offset)
                    .take(256)
                    .map(|entry| {
                        let kind = match entry.metadata.kind {
                            Kind::Directory => "directory",
                            Kind::File => "file",
                            Kind::Link => "link",
                            Kind::Other => "other",
                        };
                        json!({
                            "name":entry.name.to_string_lossy(), "kind":kind,
                            "size":entry.metadata.size, "mode":entry.metadata.mode
                        })
                    })
                    .collect();
                let next = offset.saturating_add(page.len());
                json!({"entries":page, "next_offset":(next < total).then_some(next)})
            }
            _ => return Err("Unexpected SSH response".into()),
        })
    }
}

fn valid_path(path: &str) -> bool {
    !path.is_empty() && !path.contains('\0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_reads_are_lossless_and_use_byte_offsets() {
        let request = Request::SftpRead {
            host: "id".into(),
            path: "file".into(),
            offset: 32,
            limit: 3,
            base64: true,
        };
        let reply = request.response(Output::Read(vec![255, 0, 1])).unwrap();
        assert_eq!(reply["content"], "/wAB");
        assert_eq!(reply["next_offset"], 35);
        assert_eq!(reply["bytes"], 3);
        let last = request.response(Output::Read(vec![])).unwrap();
        assert!(last["next_offset"].is_null());
    }

    #[test]
    fn read_range_rejects_overflow_and_excessive_allocations_before_connecting() {
        for (offset, limit) in [(u64::MAX, 1), (0, 0), (0, MAX_READ + 1)] {
            let request = Request::SftpRead {
                host: "id".into(),
                path: "file".into(),
                offset,
                limit,
                base64: false,
            };
            assert!(request.operation().is_err());
        }
    }

    #[test]
    fn host_management_json_accepts_profile_options() {
        let request: Request = serde_json::from_value(json!({
            "tool":"hosts_update",
            "host":"local/id",
            "address":"new.example",
            "library":"local",
            "port":null,
            "name":"Renamed",
            "username":"",
            "group_id":null,
            "backspace":"control_h",
            "ssh_enabled":false,
            "telnet_enabled":true,
            "telnet_port":2323,
            "telnet_encoding":"shift_jis",
            "telnet_theme":"hacker",
            "encoding":"euc_jp",
            "theme":"graphite",
            "startup_snippet":null,
            "environment":[{"name":"A","value":"1"}],
            "mosh":null,
            "proxy":{"kind":"socks5","host":"proxy.example","port":1080,"requires_authentication":false},
            "tags":[],
            "jump_hosts":[],
            "use_host_defaults":true,
            "use_host_credentials":true,
            "prefer_group_credentials":true,
            "key_id":null
        }))
        .unwrap();
        let Request::HostsUpdate {
            host,
            address,
            options,
        } = request
        else {
            panic!("expected hosts_update")
        };
        assert_eq!(host, "local/id");
        assert_eq!(address.as_deref(), Some("new.example"));
        assert_eq!(options.library.as_deref(), Some("local"));
        assert_eq!(options.port, Some(Clearable::Clear));
        assert_eq!(options.group_id, Some(Clearable::Clear));
        assert_eq!(
            options.backspace,
            Some(Clearable::Set(BackspaceMode::ControlH))
        );
        assert_eq!(options.ssh_enabled, Some(false));
        assert_eq!(options.telnet_enabled, Some(true));
        assert_eq!(options.telnet_port, Some(2323));
        assert!(matches!(
            options.telnet_encoding,
            Some(Clearable::Set(TerminalEncoding::ShiftJis))
        ));
        assert!(matches!(
            options.telnet_theme,
            Some(Clearable::Set(TerminalTheme::Hacker))
        ));
        assert!(matches!(
            options.encoding,
            Some(Clearable::Set(TerminalEncoding::EucJp))
        ));
        assert!(matches!(
            options.theme,
            Some(Clearable::Set(TerminalTheme::Graphite))
        ));
        assert_eq!(options.startup_snippet, Some(Clearable::Clear));
        assert_eq!(options.environment.as_ref().map(Vec::len), Some(1));
        assert_eq!(options.mosh, Some(Clearable::Clear));
        assert!(
            options
                .proxy
                .as_ref()
                .is_some_and(|proxy| matches!(proxy, Clearable::Set(_)))
        );
        assert_eq!(options.tags, Some(Vec::new()));
        assert_eq!(options.jump_hosts, Some(Clearable::Set(Vec::new())));
        assert_eq!(options.use_host_defaults, Some(true));
        assert_eq!(options.use_host_credentials, Some(true));
        assert_eq!(options.prefer_group_credentials, Some(true));
        assert_eq!(options.key_id, Some(Clearable::Clear));
        assert!(
            serde_json::from_value::<Request>(json!({
                "tool":"hosts_add", "address":"x", "bogus":1
            }))
            .is_err()
        );
    }

    #[test]
    fn port_forwarding_json_accepts_rule_fields() {
        let request: Request = serde_json::from_value(json!({
            "tool":"forwarding_add",
            "host":"local/host-id",
            "name":"Database",
            "mode":"remote",
            "listen_address":"127.0.0.1",
            "listen_port":15432,
            "destination_host":"db.example",
            "destination_port":5432
        }))
        .unwrap();
        let Request::ForwardingAdd {
            host,
            name,
            mode,
            listen_address,
            listen_port,
            destination_host,
            destination_port,
        } = request
        else {
            panic!("expected forwarding_add")
        };
        assert_eq!(host, "local/host-id");
        assert_eq!(name.as_deref(), Some("Database"));
        assert_eq!(mode, Some(ForwardingMode::Remote));
        assert_eq!(listen_address.as_deref(), Some("127.0.0.1"));
        assert_eq!(listen_port, 15432);
        assert_eq!(destination_host.as_deref(), Some("db.example"));
        assert_eq!(destination_port, Some(5432));

        let request: Request = serde_json::from_value(json!({
            "tool":"forwarding_update",
            "rule":"local/rule-id",
            "mode":"dynamic",
            "listen_port":1080
        }))
        .unwrap();
        assert!(matches!(
            request,
            Request::ForwardingUpdate {
                rule,
                mode: Some(ForwardingMode::Dynamic),
                listen_port: Some(1080),
                ..
            } if rule == "local/rule-id"
        ));
    }
}
