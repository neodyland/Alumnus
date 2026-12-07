use std::{future::Future, net::SocketAddr, num::NonZeroU16, pin::Pin, sync::Arc, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use russh::{Channel, ChannelMsg, client};
use tokio::{net::lookup_host, sync::mpsc, time};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::{Command, Event, Target, TerminalSize};

const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BOOTSTRAP_OUTPUT: usize = 8192;

pub type Launch = Arc<
    dyn Fn(ClientSession) -> Pin<Box<dyn Future<Output = Result<Option<u32>, super::Error>> + Send>>
        + Send
        + Sync,
>;

pub struct ClientSession {
    pub endpoint: Endpoint,
    pub host_fingerprint: String,
    pub rejected_environment: Vec<String>,
    pub size: TerminalSize,
    pub commands: mpsc::Receiver<Command>,
    pub events: mpsc::Sender<Event>,
    pub cancel: CancellationToken,
}

pub struct Endpoint {
    pub address: SocketAddr,
    pub key: Zeroizing<String>,
}

pub(super) enum Bootstrap {
    ShellExited(Option<u32>),
    Ready {
        endpoint: Endpoint,
        host_fingerprint: String,
        rejected_environment: Vec<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("mosh-client was not found")]
    ClientMissing,
    #[error("Could not run mosh-client")]
    ClientFailed,
    #[error("mosh-client exited with status {0}")]
    ClientExited(u32),
    #[error("mosh-server was not found")]
    ServerMissing,
    #[error("mosh-server did not start or returned invalid connection information")]
    ServerFailed,
    #[error("mosh-server startup timed out")]
    ServerTimeout,
    #[error("The Mosh host address could not be resolved locally")]
    Address,
}

pub(super) async fn bootstrap(
    channel: &mut Channel<client::Msg>,
    target: &Target,
    direct_address: Option<SocketAddr>,
) -> Result<Endpoint, super::Error> {
    time::timeout(BOOTSTRAP_TIMEOUT, async {
        let mut address = match direct_address {
            Some(address) => address,
            None => lookup_host((target.host.as_str(), target.port))
                .await
                .map_err(|_| Error::Address)?
                .next()
                .ok_or(Error::Address)?,
        };
        channel
            .exec(true, "mosh-server new -s -l LANG=C.UTF-8")
            .await?;
        let mut stdout = Zeroizing::new(Vec::new());
        let mut stderr_bytes = 0;
        let mut status = None;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    if data.len() > MAX_BOOTSTRAP_OUTPUT - stdout.len() {
                        return Err(Error::ServerFailed.into());
                    }
                    stdout.extend_from_slice(&data);
                }
                ChannelMsg::ExtendedData { data, .. } => {
                    stderr_bytes += data.len();
                    if stderr_bytes > MAX_BOOTSTRAP_OUTPUT {
                        return Err(Error::ServerFailed.into());
                    }
                }
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::Failure | ChannelMsg::ExitSignal { .. } => {
                    return Err(Error::ServerFailed.into());
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        match status {
            Some(127) => return Err(Error::ServerMissing.into()),
            Some(0) | None => {}
            Some(_) => return Err(Error::ServerFailed.into()),
        }
        let (port, key) = server_reply(&stdout)?;
        address.set_port(port.get());
        Ok(Endpoint { address, key })
    })
    .await
    .map_err(|_| Error::ServerTimeout)?
}

fn server_reply(output: &[u8]) -> Result<(NonZeroU16, Zeroizing<String>), Error> {
    let mut replies = output
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"MOSH CONNECT "));
    let reply = replies.next().ok_or(Error::ServerFailed)?;
    if replies.next().is_some() {
        return Err(Error::ServerFailed);
    }
    let mut parts = std::str::from_utf8(reply)
        .map_err(|_| Error::ServerFailed)?
        .split_ascii_whitespace();
    let port = parts
        .next()
        .and_then(|value| value.parse::<NonZeroU16>().ok())
        .ok_or(Error::ServerFailed)?;
    let key = parts.next().ok_or(Error::ServerFailed)?;
    let mut decoded = Zeroizing::new([0; 18]);
    if parts.next().is_some()
        || key.len() != 22
        || STANDARD_NO_PAD.decode_slice(key, &mut *decoded).ok() != Some(16)
    {
        return Err(Error::ServerFailed);
    }
    Ok((port, Zeroizing::new(key.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_reply_requires_one_valid_port_and_key() {
        let (port, key) =
            server_reply(b"Shell banner\r\nMOSH CONNECT 60001 AAAAAAAAAAAAAAAAAAAAAA\r\n").unwrap();
        assert_eq!(port.get(), 60001);
        assert_eq!(key.as_str(), "AAAAAAAAAAAAAAAAAAAAAA");

        for reply in [
            "MOSH CONNECT 0 AAAAAAAAAAAAAAAAAAAAAA",
            "MOSH CONNECT 65536 AAAAAAAAAAAAAAAAAAAAAA",
            "MOSH CONNECT 60001 invalid",
            "MOSH CONNECT 60001 AAAAAAAAAAAAAAAAAAAAAA extra",
            "MOSH CONNECT 60001 AAAAAAAAAAAAAAAAAAAAAA\nMOSH CONNECT 60002 AAAAAAAAAAAAAAAAAAAAAA",
        ] {
            assert!(matches!(
                server_reply(reply.as_bytes()),
                Err(Error::ServerFailed)
            ));
        }
    }
}
