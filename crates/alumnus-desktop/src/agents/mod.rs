pub(crate) mod cli;
pub(crate) mod ipc;
mod mcp;
pub(crate) mod pty;

use alumnus_client_core::ssh::{
    automation::{MAX_READ, Operation, Output},
    sftp::Kind,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) type Reply = Result<Value, String>;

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
        }
    }

    pub(crate) fn target(&self) -> Option<&str> {
        match self {
            Self::HostsList { .. } => None,
            Self::SshExec { host, .. }
            | Self::SftpList { host, .. }
            | Self::SftpRead { host, .. } => Some(host),
        }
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
}
