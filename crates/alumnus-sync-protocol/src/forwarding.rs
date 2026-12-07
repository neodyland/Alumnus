use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

use crate::InvalidField;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardingMode {
    #[default]
    Local,
    Remote,
    Dynamic,
}

impl ForwardingMode {
    pub const ALL: [Self; 3] = [Self::Local, Self::Remote, Self::Dynamic];
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForwardingEndpoint {
    pub host: String,
    pub port: u16,
}

impl ForwardingEndpoint {
    pub fn is_valid(&self) -> bool {
        !self.host.is_empty()
            && self.host.len() <= 255
            && !self
                .host
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            && self.port != 0
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Forwarding {
    pub mode: ForwardingMode,
    pub listen: SocketAddr,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<ForwardingEndpoint>,
}

impl Forwarding {
    pub fn validate(&self) -> Result<(), InvalidField> {
        if self.listen.port() == 0 {
            return Err(InvalidField::Port);
        }
        match (self.mode, &self.destination) {
            (ForwardingMode::Dynamic, None) => Ok(()),
            (ForwardingMode::Local | ForwardingMode::Remote, Some(target)) if target.is_valid() => {
                Ok(())
            }
            _ => Err(InvalidField::Host),
        }
    }
}
