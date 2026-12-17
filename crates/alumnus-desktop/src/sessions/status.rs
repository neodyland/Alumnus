use alumnus_client_core::ssh;

use super::{Phase, Session, SessionTabStatus};
use crate::tr;

impl Session {
    pub(super) fn failure_reason(&self, error: &ssh::Error) -> String {
        match error {
            ssh::Error::AddressResolution(cause) => {
                self.text(tr!("connection_address_error", reason = cause.to_string()))
            }
            ssh::Error::Io(cause) => self.text(tr!(
                "connection_transport_error",
                reason = cause.to_string()
            )),
            ssh::Error::Proxy(ssh::proxy::Error::Io(cause)) => {
                self.text(tr!("connection_proxy_error", reason = cause.to_string()))
            }
            ssh::Error::Ssh(cause) => {
                self.text(tr!("connection_ssh_error", reason = cause.to_string()))
            }
            _ => self.status(),
        }
    }

    pub(crate) fn tab_status(&self) -> SessionTabStatus {
        match &self.phase {
            Phase::Ready | Phase::Connecting | Phase::Authenticating => {
                SessionTabStatus::Connecting
            }
            Phase::Choose(_) if self.is_authenticating() => SessionTabStatus::Connecting,
            Phase::Username(_)
            | Phase::Verify(..)
            | Phase::ConfirmAdministratorKeyExport(_)
            | Phase::Choose(_)
            | Phase::Credential(_) => SessionTabStatus::AwaitingInput,
            Phase::Closed(Err(error))
                if !matches!(error, ssh::Error::Cancelled | ssh::Error::HostKeyDeclined) =>
            {
                SessionTabStatus::Failed
            }
            Phase::Closed(_) if self.reconnect_state().is_some() => SessionTabStatus::Failed,
            Phase::Connected | Phase::Closed(_) => SessionTabStatus::Idle,
        }
    }

    pub(super) fn status(&self) -> String {
        match &self.phase {
            Phase::Username(_) => self.text(tr!("username")),
            Phase::Choose(_) if !self.is_authenticating() => {
                self.text(tr!("authentication_method"))
            }
            Phase::Connecting if self.key_export_running() => self.text(tr!("key_export_running")),
            Phase::Ready | Phase::Connecting => self.text(tr!("connecting")),
            Phase::Authenticating | Phase::Choose(_) | Phase::Credential(_) => {
                self.text(tr!("authenticating"))
            }
            Phase::Verify(..) => self.text(tr!("host_key_title")),
            Phase::ConfirmAdministratorKeyExport(_) => self.text(tr!("key_export_admin_title")),
            Phase::Connected if self.key_export_completed().is_some() => {
                self.text(tr!("key_export_done"))
            }
            Phase::Connected => self.text(tr!("connected")),
            Phase::Closed(Ok(Some(status))) => self.text(tr!("shell_exit", status = *status)),
            Phase::Closed(Ok(None) | Err(ssh::Error::Cancelled)) => self.text(tr!("disconnected")),
            Phase::Closed(Err(error)) => match error {
                ssh::Error::HostKeyChanged { .. } => self.text(tr!("host_key_changed")),
                ssh::Error::HostKeyDeclined => self.text(tr!("host_key_declined")),
                ssh::Error::MissingHostKey | ssh::Error::Store(_) => {
                    self.text(tr!("host_key_error"))
                }
                ssh::Error::LoadPreferences(_) => self.text(tr!("ssh_settings_load_failed")),
                ssh::Error::UnsupportedAuthentication => {
                    self.text(tr!("unsupported_authentication"))
                }
                ssh::Error::CredentialsHostChanged => self.text(tr!("credentials_host_changed")),
                ssh::Error::Timeout => self.text(tr!("connection_timeout")),
                ssh::Error::AddressResolution(_) => self.text(tr!("connection_address_failed")),
                ssh::Error::Proxy(error) => self.proxy_error(error),
                ssh::Error::MissingJumpHost => self.text(tr!("host_chain_missing")),
                ssh::Error::TerminalRequestFailed => self.text(tr!("terminal_request_failed")),
                ssh::Error::InvalidEnvironment => self.text(tr!("environment_invalid")),
                ssh::Error::SftpUnavailable => self.text(tr!("sftp_unavailable")),
                ssh::Error::ForwardingListen(error) => {
                    let detail = error.to_string();
                    self.text(tr!("forwarding_listen_failed", detail = detail.as_str()))
                }
                ssh::Error::ForwardingRequest(_) => self.text(tr!("forwarding_request_failed")),
                ssh::Error::InvalidForwarding => self.text(tr!("forwarding_invalid")),
                ssh::Error::InvalidKeyExport => self.text(tr!("key_export_invalid")),
                ssh::Error::KeyExport(detail) if !detail.is_empty() => {
                    self.text(tr!("key_export_failed_detail", detail = detail.as_str()))
                }
                ssh::Error::KeyExport(_) => self.text(tr!("key_export_failed")),
                ssh::Error::Mosh(error) => match error {
                    ssh::mosh::Error::ClientMissing => self.text(tr!("mosh_client_missing")),
                    ssh::mosh::Error::ClientFailed => self.text(tr!("mosh_client_failed")),
                    ssh::mosh::Error::ClientExited(status) => {
                        self.text(tr!("mosh_client_exited", status = *status))
                    }
                    ssh::mosh::Error::ServerMissing => self.text(tr!("mosh_server_missing")),
                    ssh::mosh::Error::ServerFailed => self.text(tr!("mosh_server_failed")),
                    ssh::mosh::Error::ServerTimeout => self.text(tr!("mosh_server_timeout")),
                    ssh::mosh::Error::Address => self.text(tr!("mosh_address_failed")),
                },
                ssh::Error::Key(_) | ssh::Error::KeyFile(_) => self.text(tr!("private_key_error")),
                ssh::Error::InteractiveLimit => self.text(tr!("ssh_interactive_limit")),
                _ => self.text(tr!("connection_failed")),
            },
        }
    }
}
