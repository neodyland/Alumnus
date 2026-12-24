use crate::store::{HostKey, HostTrust, Store, StoreError, TerminalPreferences};
use alumnus_sync_protocol::{
    BackspaceMode, EnvironmentVariable, Forwarding, MAX_JUMP_HOSTS, validate_environment,
};
pub use russh::MethodKind;
use russh::{
    Channel, ChannelMsg, Disconnect, Preferred, Pty,
    client::{self, AuthResult, DisconnectReason, KeyboardInteractiveAuthResponse, Prompt},
    kex,
    keys::{self, Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate},
};
use std::{
    collections::HashSet,
    net::Shutdown,
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpStream, lookup_host},
    sync::{mpsc, oneshot},
    time,
};
use tokio_util::{
    sync::{CancellationToken, DropGuard},
    task::TaskTracker,
};
use zeroize::Zeroizing;
pub mod agent;
pub mod agent_forwarding;
pub mod automation;
pub mod compatibility;
mod forwarding;
pub mod key_export;
pub mod mosh;
mod platform;
pub mod probe;
pub mod proxy;
pub mod sftp;
#[cfg(unix)]
mod sftp_local;
mod sftp_transfer;
#[cfg(windows)]
mod sftp_windows;
mod sftp_wire;
pub mod startup_snippet;
#[cfg(all(target_os = "macos", feature = "touch-id"))]
pub mod touch_id;
#[cfg(any(test, all(target_os = "macos", feature = "touch-id")))]
mod touch_id_format;
#[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
pub mod webauthn;
pub use platform::{OsProbe, RemotePlatform};
#[cfg(test)]
mod tests;

mod authentication;
mod connection;
mod protocol;

use authentication::*;
pub use connection::*;
pub(crate) use key_export::shell_quote as posix_shell_quote;
pub use protocol::*;
