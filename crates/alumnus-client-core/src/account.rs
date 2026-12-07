use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Account {
    pub issuer: String,
    pub subject: String,
}

pub struct Tokens {
    pub account: Account,
    pub access: Zeroizing<String>,
    pub refresh: Option<Zeroizing<String>>,
    pub expires_in: Option<Duration>,
}

impl From<alumnus_sync_protocol::PasswordTokens<Zeroizing<String>>> for Tokens {
    fn from(tokens: alumnus_sync_protocol::PasswordTokens<Zeroizing<String>>) -> Self {
        Self {
            account: Account {
                issuer: alumnus_sync_protocol::PASSWORD_ISSUER.into(),
                subject: tokens.subject.to_string(),
            },
            access: tokens.access_token,
            refresh: tokens.refresh_token,
            expires_in: Some(Duration::from_secs(tokens.expires_in)),
        }
    }
}
