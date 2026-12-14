use super::{Algorithm, AuthResult, Error, HashAlg, HostVerifier, client, keys};
use russh::keys::agent::{
    AgentIdentity, AgentSessionBinding,
    client::{AgentClient, AgentStream},
};
use std::time::Duration;
use tokio::time::timeout;

type Client = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

#[cfg(unix)]
async fn local_agent() -> Result<Client, keys::Error> {
    Ok(AgentClient::connect_env().await?.dynamic())
}

#[cfg(windows)]
async fn local_agent() -> Result<Client, keys::Error> {
    let path =
        std::env::var_os("SSH_AUTH_SOCK").unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".into());
    Ok(AgentClient::connect_named_pipe(path).await?.dynamic())
}

pub(super) async fn connect(
    binding: &AgentSessionBinding,
    forwarding: bool,
) -> Result<Client, keys::Error> {
    let mut client = local_agent().await?;
    // Older agents can decline the extension while still serving unconstrained keys.
    match client.bind_session(binding, forwarding).await {
        Ok(()) | Err(keys::Error::AgentFailure) => Ok(client),
        Err(error) => Err(error),
    }
}

#[derive(Clone)]
pub struct Request(pub(super) AgentSessionBinding);

impl Request {
    pub async fn list(self) -> Result<Identities, keys::Error> {
        timeout(Duration::from_secs(3), async {
            Identities::load(connect(&self.0, false).await?).await
        })
        .await
        .map_err(|_| keys::Error::AgentFailure)?
    }
}

pub struct Identities {
    client: Client,
    keys: Vec<AgentIdentity>,
}

impl Identities {
    pub(super) async fn load(mut client: Client) -> Result<Self, keys::Error> {
        let keys = client.request_identities().await?;
        Ok(Self { client, keys })
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn labels(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.keys.iter().map(|entry| {
            let key = entry.public_key();
            let mut label = key.algorithm().to_string();
            if matches!(entry, AgentIdentity::Certificate { .. }) {
                label.push_str("-cert");
            }
            let comment: String = entry
                .comment()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(100)
                .collect();
            if !comment.trim().is_empty() {
                label.push_str(" · ");
                label.push_str(&comment);
            }
            (label, key.fingerprint(HashAlg::Sha256).to_string())
        })
    }

    pub fn select(self, index: usize) -> Option<Box<Login>> {
        // Keep the same session-bound connection and key even if the agent's list changes.
        Some(Box::new(Login {
            client: self.client,
            key: self.keys.into_iter().nth(index)?,
        }))
    }
}

pub struct Login {
    client: Client,
    key: AgentIdentity,
}

struct Signer(Client);

impl russh::Signer for Signer {
    type Error = russh::AgentAuthError;

    async fn auth_sign(
        &mut self,
        key: &AgentIdentity,
        hash: Option<HashAlg>,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        // Let russh abandon the outstanding sign request on timeout so authentication can continue.
        timeout(
            Duration::from_secs(60),
            self.0.sign_request(key, hash, data),
        )
        .await
        .map_err(|_| keys::Error::AgentFailure)?
        .map_err(Into::into)
    }
}

impl Login {
    pub(super) async fn authenticate(
        self,
        session: &mut client::Handle<HostVerifier>,
        username: &str,
    ) -> Result<AuthResult, Error> {
        let hash = if matches!(self.key.public_key().algorithm(), Algorithm::Rsa { .. }) {
            session
                .best_supported_rsa_hash()
                .await?
                .flatten()
                .or(Some(HashAlg::Sha256))
        } else {
            None
        };
        let mut signer = Signer(self.client);
        let result = match self.key {
            AgentIdentity::PublicKey { key, .. } => {
                session
                    .authenticate_publickey_with(username, key, hash, &mut signer)
                    .await
            }
            AgentIdentity::Certificate { certificate, .. } => {
                session
                    .authenticate_certificate_with(username, certificate, hash, &mut signer)
                    .await
            }
        };
        result.map_err(|error| match error {
            russh::AgentAuthError::Key(err) => Error::Key(err),
            russh::AgentAuthError::Send(_) => Error::Ssh(russh::Error::Disconnect),
        })
    }
}
