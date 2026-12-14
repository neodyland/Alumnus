use std::{
    io,
    sync::{Arc, OnceLock},
    time::Duration,
};

use russh::{
    Channel, client,
    keys::{
        self,
        agent::{
            AgentSessionBinding,
            client::{AgentClient, AgentStream},
        },
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    sync::{Semaphore, mpsc},
    time,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{credentials, store::canonical_host};

use super::{AgentForwardingIssue, Error, Event, HostVerifier, Target, channel_reply};

pub(crate) const PREFERENCE: &str = "Alumnus SSH agent forwarding";
const ENABLED: &str = "enabled";
const MAX_FRAME_SIZE: usize = 256 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const AGENT_TIMEOUT: Duration = Duration::from_secs(60);
const REQUEST_IDENTITIES: u8 = 11;
const SIGN_REQUEST: u8 = 13;
const EXTENSION: u8 = 27;
const SESSION_BIND: &[u8] = b"session-bind@openssh.com";
const FAILURE: &[u8] = &[5];

pub fn preference_id(scope: &str, profile: Uuid, target: &Target) -> String {
    credentials::identifier(&[
        scope,
        &profile.to_string(),
        &canonical_host(&target.host),
        &target.port.to_string(),
    ])
}

pub fn is_enabled(id: &str) -> keyring::Result<bool> {
    credentials::get_optional(PREFERENCE, id).map(|entry| {
        entry
            .as_deref()
            .is_some_and(|value| value.as_str() == ENABLED)
    })
}

pub fn set_enabled(id: &str, enabled: bool) -> keyring::Result<()> {
    if enabled {
        credentials::set(PREFERENCE, id, ENABLED)
    } else {
        credentials::forget(PREFERENCE, id)
    }
}

pub async fn save_for_connection(
    store: &crate::store::Store,
    connection: Option<Uuid>,
    id: String,
    enabled: bool,
) -> Result<(), crate::store::StoreError> {
    store
        .write_ssh_secret(
            connection,
            credentials::SshSecret::AgentForwarding,
            id,
            move |id| set_enabled(id, enabled).is_ok(),
        )
        .await
}

pub(super) async fn request(
    id: String,
    session: &client::Handle<HostVerifier>,
    channel: &mut Channel<client::Msg>,
    state: &OnceLock<Forwarder>,
    cancel: &CancellationToken,
    events: &mpsc::Sender<Event>,
) -> Result<Option<AgentForwardingIssue>, Error> {
    match tokio::task::spawn_blocking(move || is_enabled(&id)).await {
        Ok(Ok(false)) => return Ok(None),
        Ok(Ok(true)) => {}
        _ => return Ok(Some(AgentForwardingIssue::Preference)),
    }
    let Some(binding) = session.agent_session_binding().cloned() else {
        return Ok(Some(AgentForwardingIssue::LocalAgent));
    };
    let Ok(forwarder) = Forwarder::prepare(binding, cancel.clone()).await else {
        return Ok(Some(AgentForwardingIssue::LocalAgent));
    };
    channel.agent_forward(true).await?;
    match time::timeout(CONNECT_TIMEOUT, channel_reply(channel, events)).await {
        Ok(Ok(())) => {
            let _ = state.set(forwarder);
            Ok(None)
        }
        Ok(Err(Error::TerminalRequestFailed)) => Ok(Some(AgentForwardingIssue::ServerRejected)),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(Error::Timeout),
    }
}

pub(super) struct Forwarder {
    binding: AgentSessionBinding,
    channels: Arc<Semaphore>,
    cancel: CancellationToken,
}

impl Forwarder {
    pub(super) async fn prepare(
        binding: AgentSessionBinding,
        cancel: CancellationToken,
    ) -> Result<Self, keys::Error> {
        // Check the local agent before asking the server to expose its forwarded socket.
        time::timeout(CONNECT_TIMEOUT, connect(&binding))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH agent did not respond"))??;
        Ok(Self {
            binding,
            channels: Arc::new(Semaphore::new(8)),
            cancel,
        })
    }

    pub(super) fn accept(&self, channel: Channel<client::Msg>, reply: client::ChannelOpenHandle) {
        let Ok(permit) = self.channels.clone().try_acquire_owned() else {
            return;
        };
        let binding = self.binding.clone();
        let cancel = self.cancel.clone();
        tokio::spawn(async move {
            let _permit = permit;
            tokio::select! {
                _ = cancel.cancelled() => {}
                () = async {
                    let agent = time::timeout(CONNECT_TIMEOUT, connect(&binding)).await;
                    let Ok(Ok(mut agent)) = agent else {
                        tracing::warn!("Could not open the local SSH agent for a forwarded channel");
                        return;
                    };
                    reply.accept().await;
                    let result = relay(&mut channel.into_stream(), &mut agent).await;
                    if let Err(error) = result {
                        tracing::debug!(%error, "SSH agent forwarding channel closed");
                    }
                } => {}
            }
        });
    }
}

#[cfg(unix)]
async fn local_agent() -> Result<AgentClient<impl AgentStream + Send + Unpin>, keys::Error> {
    AgentClient::connect_env().await
}

#[cfg(windows)]
async fn local_agent() -> Result<AgentClient<impl AgentStream + Send + Unpin>, keys::Error> {
    let path =
        std::env::var_os("SSH_AUTH_SOCK").unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".into());
    AgentClient::connect_named_pipe(path).await
}

async fn connect(
    binding: &AgentSessionBinding,
) -> Result<Box<dyn AgentStream + Send + Unpin>, keys::Error> {
    let mut agent = local_agent().await?;
    // An older agent can decline the extension while still serving unconstrained keys.
    match agent.bind_session(binding, true).await {
        Ok(()) | Err(keys::Error::AgentFailure) => Ok(agent.into_inner()),
        Err(error) => Err(error),
    }
}

async fn relay(
    remote: &mut (impl AsyncRead + AsyncWrite + Unpin),
    agent: &mut (impl AsyncRead + AsyncWrite + Unpin),
) -> io::Result<()> {
    let mut frame = Vec::new();
    loop {
        read_frame(remote, &mut frame).await?;
        if allowed(&frame) {
            time::timeout(AGENT_TIMEOUT, async {
                write_frame(agent, &frame).await?;
                read_frame(agent, &mut frame).await
            })
            .await??;
            write_frame(remote, &frame).await?;
        } else {
            write_frame(remote, FAILURE).await?;
        }
    }
}

fn allowed(frame: &[u8]) -> bool {
    match frame {
        [REQUEST_IDENTITIES] | [SIGN_REQUEST, ..] => true,
        // Nested SSH connections can provide a server-signed binding, which the local agent verifies.
        [EXTENSION, a, b, c, d, rest @ ..] => {
            u32::from_be_bytes([*a, *b, *c, *d]) as usize == SESSION_BIND.len()
                && rest.starts_with(SESSION_BIND)
        }
        _ => false,
    }
}

async fn read_frame(stream: &mut (impl AsyncRead + Unpin), buffer: &mut Vec<u8>) -> io::Result<()> {
    let len = stream.read_u32().await? as usize;
    if !(1..=MAX_FRAME_SIZE).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid SSH agent frame size",
        ));
    }
    buffer.resize(len, 0);
    stream.read_exact(buffer).await?;
    Ok(())
}

async fn write_frame(stream: &mut (impl AsyncWrite + Unpin), frame: &[u8]) -> io::Result<()> {
    stream.write_u32(frame.len() as u32).await?;
    stream.write_all(frame).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn agent_relay_allows_queries_and_signatures_but_blocks_identity_changes() {
        let (mut remote, mut client) = duplex(1024);
        let (mut agent, mut local) = duplex(1024);
        let forwarding = tokio::spawn(async move { relay(&mut client, &mut agent).await });
        let responder = tokio::spawn(async move {
            let mut frame = Vec::new();
            read_frame(&mut local, &mut frame).await.unwrap();
            assert_eq!(frame, [REQUEST_IDENTITIES]);
            write_frame(&mut local, &[12, 0, 0, 0, 0]).await.unwrap();
            read_frame(&mut local, &mut frame).await.unwrap();
            assert_eq!(frame, [SIGN_REQUEST, 0, 0]);
            write_frame(&mut local, &[14, 0, 0, 0, 0]).await.unwrap();
        });

        let mut frame = Vec::new();
        write_frame(&mut remote, &[19]).await.unwrap(); // SSH_AGENTC_REMOVE_ALL_IDENTITIES
        read_frame(&mut remote, &mut frame).await.unwrap();
        assert_eq!(frame, FAILURE);
        write_frame(&mut remote, &[REQUEST_IDENTITIES])
            .await
            .unwrap();
        read_frame(&mut remote, &mut frame).await.unwrap();
        assert_eq!(frame, [12, 0, 0, 0, 0]);
        write_frame(&mut remote, &[SIGN_REQUEST, 0, 0])
            .await
            .unwrap();
        read_frame(&mut remote, &mut frame).await.unwrap();
        assert_eq!(frame, [14, 0, 0, 0, 0]);

        responder.await.unwrap();
        drop(remote);
        assert_eq!(
            forwarding.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
