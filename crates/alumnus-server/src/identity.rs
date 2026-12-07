use std::{
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use alumnus_sync_protocol::ClientConfiguration;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

use crate::auth::JwtVerifier;

pub(crate) fn http_client() -> reqwest::ClientBuilder {
    Client::builder()
        .tls_backend_rustls()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub issuer: String,
    pub jwks_url: Option<String>,
    pub api_audience: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub audience: Option<String>,
    pub resource: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Enter an HTTPS issuer URL without credentials, a query, or a fragment.")]
    Issuer,
    #[error("Enter an HTTPS JWKS URL without credentials or a fragment.")]
    JwksUrl,
    #[error("Enter an API audience distinct from the desktop client ID.")]
    Audience,
    #[error("Enter the public desktop client ID.")]
    ClientId,
    #[error("Enter an absolute API resource URI without credentials or a fragment.")]
    Resource,
    #[error("Enter a valid list of OIDC scopes.")]
    Scopes,
    #[error("Couldn't verify the issuer's OIDC discovery document.")]
    Discovery,
    #[error("Couldn't load the provider's signing keys.")]
    Jwks,
    #[error("Couldn't save the OIDC settings.")]
    Save,
}

pub struct ActiveIdentity {
    pub verifier: JwtVerifier,
    pub settings: Settings,
}

pub struct Identity {
    current: RwLock<Option<Arc<ActiveIdentity>>>,
    update: Mutex<()>,
    client: Client,
}

impl Settings {
    pub fn load(path: &Path) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        match fs::read(path) {
            Ok(contents) => return Ok(Some(serde_json::from_slice(&contents)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let Some(issuer) = environment("ALUMNUS_OIDC_ISSUER") else {
            return Ok(None);
        };
        Ok(Some(Self {
            issuer,
            jwks_url: environment("ALUMNUS_OIDC_JWKS_URL"),
            api_audience: environment("ALUMNUS_OIDC_AUDIENCE").unwrap_or_default(),
            client_id: environment("ALUMNUS_OIDC_CLIENT_ID").unwrap_or_default(),
            scopes: environment("ALUMNUS_OIDC_SCOPES")
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            audience: environment("ALUMNUS_OIDC_AUDIENCE_PARAM"),
            resource: environment("ALUMNUS_OIDC_RESOURCE"),
        }))
    }

    pub fn desktop(&self) -> Option<ClientConfiguration> {
        (!self.client_id.is_empty()).then(|| ClientConfiguration {
            issuer: self.issuer.clone(),
            client_id: self.client_id.clone(),
            scopes: self.scopes.clone(),
            audience: self.audience.clone(),
            resource: self.resource.clone(),
        })
    }

    async fn activate(
        self,
        client: &Client,
        verify_discovery: bool,
    ) -> Result<ActiveIdentity, Error> {
        let issuer = https_url(&self.issuer)
            .filter(|url| url.query().is_none())
            .ok_or(Error::Issuer)?;
        if self.api_audience.trim().is_empty() || self.api_audience == self.client_id {
            return Err(Error::Audience);
        }
        if self.client_id.contains(char::is_whitespace) {
            return Err(Error::ClientId);
        }
        if self
            .scopes
            .iter()
            .any(|scope| scope.is_empty() || scope.contains(char::is_whitespace))
        {
            return Err(Error::Scopes);
        }
        if let Some(resource) = &self.resource
            && (validated_uri(resource).is_none() || resource.contains(char::is_whitespace))
        {
            return Err(Error::Resource);
        }
        let discovered = if verify_discovery || self.jwks_url.is_none() {
            Some(discover(client, &self.issuer, issuer).await?)
        } else {
            None
        };
        let jwks_url = if let Some(jwks_url) = &self.jwks_url {
            https_url(jwks_url).ok_or(Error::JwksUrl)?
        } else {
            discovered.ok_or(Error::Discovery)?
        };
        let verifier = JwtVerifier::new(client.clone(), jwks_url, &self.issuer, &self.api_audience)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "Could not load the identity provider's signing keys");
                Error::Jwks
            })?;
        Ok(ActiveIdentity {
            verifier,
            settings: self,
        })
    }
}

impl Identity {
    pub async fn new(client: Client, settings: Option<Settings>) -> Result<Self, Error> {
        let active = match settings {
            Some(settings) => Some(settings.activate(&client, false).await?),
            None => None,
        };
        Ok(Self {
            current: RwLock::new(active.map(Arc::new)),
            update: Mutex::new(()),
            client,
        })
    }

    #[cfg(test)]
    pub fn with_verifier(verifier: JwtVerifier, settings: Settings) -> Self {
        Self {
            current: RwLock::new(Some(Arc::new(ActiveIdentity { verifier, settings }))),
            update: Mutex::new(()),
            client: Client::new(),
        }
    }

    pub async fn active(&self) -> Option<Arc<ActiveIdentity>> {
        self.current.read().await.clone()
    }

    pub async fn save(&self, path: PathBuf, settings: Settings) -> Result<(), Error> {
        if settings.client_id.trim().is_empty() {
            return Err(Error::ClientId);
        }
        let _guard = self.update.lock().await;
        let active = settings.activate(&self.client, true).await?;
        let settings = active.settings.clone();
        let persisted = tokio::task::spawn_blocking(move || persist(&path, &settings)).await;
        if !matches!(persisted, Ok(Ok(()))) {
            return Err(Error::Save);
        }
        *self.current.write().await = Some(Arc::new(active));
        Ok(())
    }
}

fn persist(path: &Path, settings: &Settings) -> std::io::Result<()> {
    let directory = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut file, settings)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn environment(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn validated_uri(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    alumnus_sync_protocol::valid_uri(&url).then_some(url)
}

fn https_url(value: &str) -> Option<Url> {
    Url::parse(value)
        .ok()
        .filter(alumnus_sync_protocol::valid_https_url)
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
    authorization_endpoint: String,
    token_endpoint: String,
}

async fn discover(client: &Client, expected_issuer: &str, mut issuer: Url) -> Result<Url, Error> {
    issuer
        .path_segments_mut()
        .map_err(|_| Error::Issuer)?
        .pop_if_empty()
        .extend([".well-known", "openid-configuration"]);
    let document: Discovery = crate::auth::read_identity_json(client, issuer)
        .await
        .map_err(|_| Error::Discovery)?;
    if document.issuer != expected_issuer
        || https_url(&document.authorization_endpoint).is_none()
        || https_url(&document.token_endpoint).is_none()
    {
        return Err(Error::Discovery);
    }
    https_url(&document.jwks_uri).ok_or(Error::JwksUrl)
}
