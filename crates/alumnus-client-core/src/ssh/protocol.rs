use super::*;

#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub username: String,
}

impl Target {
    pub fn is_port_change_from(&self, previous: &Self) -> bool {
        self.port != previous.port
            && self.username == previous.username
            && self.matches_endpoint(&previous.host, self.port)
    }

    pub fn matches_endpoint(&self, host: &str, port: u16) -> bool {
        self.port == port
            && crate::store::canonical_host(&self.host) == crate::store::canonical_host(host)
    }
}

pub const DEFAULT_PORT: u16 = 22;

pub enum Authentication {
    Agent(Box<agent::Login>),
    Password {
        password: Zeroizing<String>,
        host_fingerprint: Option<String>,
    },
    PrivateKey {
        path: PathBuf,
        #[cfg(all(windows, feature = "fido2"))]
        window: Option<isize>,
    },
    StoredKey {
        label: String,
        secret: Zeroizing<String>,
        passphrase: Option<Zeroizing<String>>,
        host_fingerprint: Option<String>,
        fallback_password: Option<Zeroizing<String>>,
        #[cfg(all(windows, feature = "fido2"))]
        window: Option<isize>,
    },
    #[cfg(all(windows, feature = "windows-hello"))]
    WindowsHello {
        key: webauthn::Key,
        host_fingerprint: Option<String>,
        fallback_password: Option<Zeroizing<String>>,
    },
    #[cfg(all(target_os = "macos", feature = "touch-id"))]
    TouchId {
        key: touch_id::Key,
        host_fingerprint: Option<String>,
        fallback_password: Option<Zeroizing<String>>,
    },
    KeyboardInteractive,
}

impl Authentication {
    pub fn method(&self) -> MethodKind {
        match self {
            Self::Password { .. } => MethodKind::Password,
            Self::Agent(_) | Self::PrivateKey { .. } | Self::StoredKey { .. } => {
                MethodKind::PublicKey
            }
            #[cfg(all(windows, feature = "windows-hello"))]
            Self::WindowsHello { .. } => MethodKind::PublicKey,
            #[cfg(all(target_os = "macos", feature = "touch-id"))]
            Self::TouchId { .. } => MethodKind::PublicKey,
            Self::KeyboardInteractive => MethodKind::KeyboardInteractive,
        }
    }
}

#[derive(Clone, Copy)]
pub enum AuthNotice {
    Rejected,
    KeyUnavailable,
    AgentUnavailable,
    SecurityKeyUnavailable,
    CredentialsHostChanged,
    MoreRequired,
}

#[derive(Clone, Copy)]
pub struct TerminalSize {
    pub columns: u32,
    pub rows: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalType {
    #[default]
    #[serde(rename = "xterm-256color")]
    Xterm256Color,
    Xterm,
    Vt100,
}

impl TerminalType {
    pub const ALL: [Self; 3] = [Self::Xterm256Color, Self::Xterm, Self::Vt100];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Xterm256Color => "xterm-256color",
            Self::Xterm => "xterm",
            Self::Vt100 => "vt100",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorTerm {
    TrueColor,
    #[serde(rename = "24bit")]
    Bit24,
    #[default]
    Disabled,
}

impl ColorTerm {
    pub const ALL: [Self; 3] = [Self::Disabled, Self::TrueColor, Self::Bit24];

    pub fn as_str(self) -> Option<&'static str> {
        match self {
            Self::TrueColor => Some("truecolor"),
            Self::Bit24 => Some("24bit"),
            Self::Disabled => None,
        }
    }
}

#[derive(Clone)]
pub struct PtyOptions {
    pub size: TerminalSize,
    pub backspace: BackspaceMode,
    pub terminal_type: TerminalType,
    pub agent_forwarding_id: Option<String>,
    pub environment: Vec<EnvironmentVariable>,
    pub mosh: Option<mosh::Launch>,
    pub sftp: bool,
    pub forwarding: Option<Forwarding>,
    pub key_export: Option<key_export::KeyExport>,
    pub probe: bool,
    pub automation: Option<automation::Operation>,
}

pub enum Command {
    Input(Vec<u8>),
    InputWithReceipt {
        bytes: Vec<u8>,
        written: oneshot::Sender<()>,
    },
    Resize(TerminalSize),
}

pub enum Event {
    HopStarted(usize),
    HopAuthenticated(HostKey),
    ResolvingAddress,
    OpeningTransport,
    OpeningProxy(String),
    ConfirmHost {
        key: HostKey,
        answer: oneshot::Sender<bool>,
    },
    Authenticate {
        methods: Vec<MethodKind>,
        host_key: HostKey,
        notice: Option<AuthNotice>,
        agent: Option<agent::Request>,
        answer: oneshot::Sender<Authentication>,
    },
    AuthenticationContinues(MethodKind),
    KeyPassphrase {
        label: String,
        answer: oneshot::Sender<Zeroizing<String>>,
    },
    KeyboardInteractive {
        name: String,
        instructions: String,
        prompts: Vec<Prompt>,
        answer: oneshot::Sender<Zeroizing<Vec<String>>>,
    },
    Connected {
        host_fingerprint: String,
    },
    AgentForwardingUnavailable(AgentForwardingIssue),
    EnvironmentRejected(Vec<String>),
    StartingMosh,
    SftpReady {
        connection: Arc<sftp::Remote>,
        host_fingerprint: String,
    },
    ForwardingReady {
        host_fingerprint: String,
    },
    AutomationFinished {
        result: automation::Output,
        host_fingerprint: String,
    },
    KeyExportStarted,
    ConfirmAdministratorKeyExport {
        answer: oneshot::Sender<bool>,
    },
    KeyExported {
        host_fingerprint: String,
    },
    PlatformDetected,
    Probed {
        platform: Option<RemotePlatform>,
    },
    Output(Vec<u8>),
    Closed(Result<Option<u32>, Error>),
}

#[derive(Debug)]
pub enum AgentForwardingIssue {
    Preference,
    LocalAgent,
    ServerRejected,
    Mosh,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The server's SSH host key changed")]
    HostKeyChanged {
        saved: Box<HostKey>,
        presented: Box<HostKey>,
    },
    #[error("The server's SSH host key was not accepted")]
    HostKeyDeclined,
    #[error("The server did not provide an SSH host key")]
    MissingHostKey,
    #[error("The server offered no supported SSH authentication methods")]
    UnsupportedAuthentication,
    #[error("The remote authentication prompts exceeded the supported limits")]
    InteractiveLimit,
    #[error("Could not read the private key file")]
    KeyFile(#[source] crate::keychain::Error),
    #[error("The SSH host key does not match the saved credentials")]
    CredentialsHostChanged,
    #[error("The SSH server rejected the terminal request")]
    TerminalRequestFailed,
    #[error("The SSH environment variables are invalid")]
    InvalidEnvironment,
    #[error("Could not open the SFTP subsystem")]
    SftpUnavailable,
    #[error("Could not listen on the requested address")]
    ForwardingListen(#[source] std::io::Error),
    #[error("The SSH server did not allow remote port forwarding")]
    ForwardingRequest(#[source] russh::Error),
    #[error("The port forwarding rule is invalid")]
    InvalidForwarding,
    #[error("The public key, destination path, or export script is invalid")]
    InvalidKeyExport,
    #[error("The server did not complete the key export")]
    KeyExport(String),
    #[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
    #[error(transparent)]
    WebAuthn(#[from] webauthn::Error),
    #[cfg(all(target_os = "macos", feature = "touch-id"))]
    #[error(transparent)]
    TouchId(#[from] touch_id::Error),
    #[error(transparent)]
    Mosh(#[from] mosh::Error),
    #[error("A saved SSH jump host is unavailable")]
    MissingJumpHost,
    #[error("The operation was cancelled")]
    Cancelled,
    #[error("The SSH connection timed out")]
    Timeout,
    #[error("The server address could not be resolved")]
    AddressResolution(#[source] std::io::Error),
    #[error(transparent)]
    Proxy(#[from] proxy::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Ssh(#[from] russh::Error),
    #[error(transparent)]
    Key(#[from] keys::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("Could not load the SSH connection settings")]
    LoadPreferences(#[source] StoreError),
    #[error(transparent)]
    BlockingTask(#[from] tokio::task::JoinError),
}

impl Error {
    pub fn offers_legacy_rsa_host_key(&self) -> bool {
        matches!(
            self,
            Self::Ssh(russh::Error::NoCommonAlgo {
                kind: russh::AlgorithmKind::Key,
                theirs,
                ..
            }) if theirs.iter().any(|algorithm| algorithm == "ssh-rsa")
        )
    }

    pub fn is_transport_failure(&self) -> bool {
        matches!(
            self,
            Self::AddressResolution(_)
                | Self::Io(_)
                | Self::Timeout
                | Self::Proxy(proxy::Error::Io(_) | proxy::Error::Timeout)
                | Self::Ssh(
                    russh::Error::Disconnect
                        | russh::Error::HUP
                        | russh::Error::ConnectionTimeout
                        | russh::Error::KeepaliveTimeout
                        | russh::Error::InactivityTimeout
                        | russh::Error::IO(_)
                        | russh::Error::SendError
                        | russh::Error::ChannelOpenFailure(
                            russh::ChannelOpenFailure::ConnectFailed
                        )
                )
        )
    }
}
