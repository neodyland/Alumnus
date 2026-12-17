use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::valid_text;

pub const MAX_TEAM_PRIVATE_KEY: usize = 64 * 1024;
pub const MAX_TEAM_CREDENTIAL_REQUEST: usize = 512 * 1024;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamHostCredentials<Secret> {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Option<Secret>,
    pub key: Option<TeamPrivateKey<Secret>>,
    pub host_fingerprint: Option<String>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamPrivateKey<Secret> {
    pub secret: Secret,
    pub passphrase: Option<Secret>,
}

impl<Secret> TeamHostCredentials<Secret> {
    pub fn is_valid(&self, plaintext: impl Fn(&Secret) -> &str) -> bool {
        let valid_password = |password: &Secret| {
            let password = plaintext(password);
            !password.is_empty() && password.len() <= 4096 && !password.contains('\0')
        };
        valid_text(&self.host, 255)
            && self.port != 0
            && valid_text(&self.username, 255)
            && self.password.as_ref().is_none_or(valid_password)
            && self.key.as_ref().is_none_or(|key| {
                let secret = plaintext(&key.secret);
                !secret.is_empty()
                    && secret.len() <= MAX_TEAM_PRIVATE_KEY
                    && !secret.contains('\0')
                    && key.passphrase.as_ref().is_none_or(valid_password)
            })
            && (self.password.is_some() || self.key.is_some())
            && self
                .host_fingerprint
                .as_ref()
                .is_none_or(|value| valid_text(value, 128))
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamCredentialRecord<Secret> {
    pub revision: Uuid,
    pub credentials: TeamHostCredentials<Secret>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TeamCredentialEditRecord<Secret> {
    Active {
        revision: Uuid,
        credentials: TeamHostCredentials<Secret>,
    },
    PreviousEndpoint {
        revision: Uuid,
    },
    Unreadable {
        revision: Uuid,
    },
}

impl<Secret> TeamCredentialEditRecord<Secret> {
    pub fn revision(&self) -> Uuid {
        match self {
            Self::Active { revision, .. }
            | Self::PreviousEndpoint { revision }
            | Self::Unreadable { revision } => *revision,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamCredentialUpdate<Secret> {
    pub revision: Option<Uuid>,
    pub credentials: Option<TeamHostCredentials<Secret>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialProtocol {
    Ssh,
    Telnet,
}

impl CredentialProtocol {
    pub fn resource(self) -> &'static str {
        match self {
            Self::Ssh => "credentials",
            Self::Telnet => "telnet-credentials",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Telnet => "telnet",
        }
    }
}

impl<Secret> TeamHostCredentials<Secret> {
    pub fn valid_for(
        &self,
        protocol: CredentialProtocol,
        plaintext: impl Fn(&Secret) -> &str + Copy,
    ) -> bool {
        self.is_valid(plaintext)
            && (protocol == CredentialProtocol::Ssh
                || (self.key.is_none()
                    && self.host_fingerprint.is_none()
                    && self
                        .password
                        .as_ref()
                        .is_some_and(|password| !plaintext(password).contains(['\r', '\n']))))
    }
}
