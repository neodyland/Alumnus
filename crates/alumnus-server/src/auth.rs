use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    jwk::{JwkSet, KeyOperations, PublicKeyUse},
};
use reqwest::{Client, Url};
use serde::Deserialize;
use tokio::sync::{Mutex, RwLock};

const MAX_JWKS_BYTES: usize = 256 * 1024;
const MAX_SIGNING_KEYS: usize = 64;
const SIGNING_ALGORITHMS: &[Algorithm] = &[
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

#[derive(Clone)]
pub struct Principal {
    pub issuer: String,
    pub subject: String,
}

pub struct JwtVerifier {
    client: Client,
    jwks_url: Url,
    keys: RwLock<JwkSet>,
    refreshing: Mutex<()>,
    validation: Validation,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
}

#[derive(Debug, thiserror::Error)]
pub enum KeyLoadError {
    #[error("Could not fetch signing keys")]
    Transport(#[source] reqwest::Error),
    #[error("Signing key response exceeded its limit")]
    TooLarge,
    #[error("The identity provider returned an invalid signing key set")]
    Invalid,
}

impl JwtVerifier {
    pub async fn new(
        client: Client,
        jwks_url: Url,
        issuer: &str,
        audience: &str,
    ) -> Result<Self, KeyLoadError> {
        let keys = load_keys(&client, &jwks_url).await?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.set_issuer(&[issuer]);
        validation.set_audience(&[audience]);
        validation.validate_nbf = true;
        Ok(Self {
            client,
            jwks_url,
            keys: RwLock::new(keys),
            refreshing: Mutex::new(()),
            validation,
        })
    }

    pub async fn refresh(&self) -> Result<(), KeyLoadError> {
        let _guard = self.refreshing.lock().await;
        let keys = load_keys(&self.client, &self.jwks_url).await?;
        *self.keys.write().await = keys;
        Ok(())
    }

    pub async fn verify(&self, token: &str) -> Option<Principal> {
        if token.len() > 8192 {
            return None;
        }
        let header = decode_header(token).ok()?;
        if !SIGNING_ALGORITHMS.contains(&header.alg) {
            return None;
        }
        let kid = header.kid?;
        if !alumnus_sync_protocol::valid_text(&kid, 255) {
            return None;
        }
        let key = self.signing_key(&kid, header.alg).await?;
        let mut validation = self.validation.clone();
        validation.algorithms = vec![header.alg];
        let claims = match decode::<Claims>(token, &key, &validation) {
            Ok(token) => token.claims,
            Err(_) => {
                tracing::debug!("Bearer token claims or signature failed validation");
                return None;
            }
        };
        if !alumnus_sync_protocol::valid_text(&claims.sub, 255) {
            return None;
        }
        Some(Principal {
            issuer: claims.iss,
            subject: claims.sub,
        })
    }

    async fn signing_key(&self, kid: &str, algorithm: Algorithm) -> Option<DecodingKey> {
        if let Some(key) = self.cached_key(kid, algorithm).await {
            return Some(key);
        }
        // Only scheduled refreshes contact the provider. Join an in-flight rotation.
        let _guard = self.refreshing.lock().await;
        self.cached_key(kid, algorithm).await
    }

    async fn cached_key(&self, kid: &str, algorithm: Algorithm) -> Option<DecodingKey> {
        self.keys
            .read()
            .await
            .keys
            .iter()
            .filter(|jwk| {
                let common = &jwk.common;
                common.key_id.as_deref() == Some(kid)
                    && common
                        .public_key_use
                        .as_ref()
                        .is_none_or(|usage| *usage == PublicKeyUse::Signature)
                    && common
                        .key_operations
                        .as_ref()
                        .is_none_or(|operations| operations.contains(&KeyOperations::Verify))
                    && common
                        .key_algorithm
                        .is_none_or(|declared| declared == algorithm.into())
            })
            .find_map(|jwk| DecodingKey::from_jwk(jwk).ok())
    }
}

async fn load_keys(client: &Client, url: &Url) -> Result<JwkSet, KeyLoadError> {
    let keys: JwkSet = read_identity_json(client, url.clone()).await?;
    if keys.keys.len() > MAX_SIGNING_KEYS {
        return Err(KeyLoadError::TooLarge);
    }
    Ok(keys)
}

pub(crate) async fn read_identity_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    url: Url,
) -> Result<T, KeyLoadError> {
    let transport = |error: reqwest::Error| KeyLoadError::Transport(error.without_url());
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(transport)?
        .error_for_status()
        .map_err(transport)?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_JWKS_BYTES as u64)
    {
        return Err(KeyLoadError::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport)? {
        if chunk.len() > MAX_JWKS_BYTES - bytes.len() {
            return Err(KeyLoadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| KeyLoadError::Invalid)
}
