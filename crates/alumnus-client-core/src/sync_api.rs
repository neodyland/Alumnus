use alumnus_sync_protocol::CredentialProtocol;
use std::{sync::OnceLock, time::Duration};

use alumnus_sync_protocol::{
    ApiError, Change, Changes, CreateVault, ErrorCode, InterfaceThemeExchange,
    InterfaceThemeSettings, InviteToVault, Operation, PasswordLogin, PasswordRefresh,
    PasswordTokens, SetVaultArchive, SignInConfiguration, Snapshot, TeamCredentialEditRecord,
    TeamCredentialRecord, TeamCredentialUpdate, TeamVault, VaultInvitation, VaultMember, VaultRole,
};
use alumnus_sync_protocol::{SYNC_FORMAT, SYNC_FORMAT_HEADER, SYNC_WRITE_CONTENT_TYPE};
use reqwest::{Client, RequestBuilder, StatusCode, Url};
use serde::de::DeserializeOwned;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::https;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Enter a valid HTTPS sync server URL")]
    InvalidServer,
    #[error("Invalid invitation link for this server")]
    InvalidInvitation,
    #[error("Sync request failed")]
    Transport(#[source] reqwest::Error),
    #[error("The sync server response exceeded its size limit")]
    ResponseTooLarge,
    #[error("The sync server returned invalid JSON")]
    InvalidJson(#[source] serde_json::Error),
    #[error("Update the Alumnus sync server to continue syncing")]
    UpgradeServer,
    #[error("Update the Alumnus desktop client to continue syncing")]
    UpgradeClient,
    #[error("Sync server responded with {status}")]
    Server {
        status: StatusCode,
        detail: Option<ApiError>,
    },
}

impl Error {
    pub fn is_unauthorized(&self) -> bool {
        matches!(
            self,
            Self::Server {
                status: StatusCode::UNAUTHORIZED,
                ..
            }
        ) || self.code() == Some(ErrorCode::Unauthorized)
    }

    pub fn current(&self) -> Option<&Change> {
        match self {
            Self::Server {
                detail: Some(detail),
                ..
            } => detail.current.as_ref(),
            _ => None,
        }
    }

    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Server {
                detail: Some(detail),
                ..
            } => Some(detail.code),
            _ => None,
        }
    }

    pub(crate) fn message(&self) -> Option<&str> {
        match self {
            Self::Server {
                detail: Some(detail),
                ..
            } => Some(&detail.message),
            _ => None,
        }
    }
}

static RESTRICTED_SERVER: OnceLock<Url> = OnceLock::new();

#[derive(Clone)]
pub struct SyncApi {
    http: Client,
    base: Url,
    vault: Option<Uuid>,
    credentials: bool,
    namespace: Url,
}

impl SyncApi {
    /// Pin the process to one sync server before restoring accounts or starting workers.
    pub fn restrict_to_server(server: &str) -> Result<(), Error> {
        let base = Self::parse_server(server)?;
        RESTRICTED_SERVER
            .set(base)
            .map_err(|_| Error::InvalidServer)
    }

    pub fn restricted_server() -> Option<&'static Url> {
        RESTRICTED_SERVER.get()
    }

    pub fn new(server: &str) -> Result<Self, Error> {
        Self::with_builder(server, Client::builder().tls_backend_native())
    }

    #[cfg(feature = "test-support")]
    pub fn with_test_root(server: &str, root: reqwest::Certificate) -> Result<Self, Error> {
        Self::with_builder(
            server,
            Client::builder()
                .tls_backend_native()
                .no_proxy()
                .tls_certs_merge([root]),
        )
    }

    fn parse_server(server: &str) -> Result<Url, Error> {
        let mut base = Url::parse(server).map_err(|_| Error::InvalidServer)?;
        if !https::valid_url(&base) || base.query().is_some() {
            return Err(Error::InvalidServer);
        }
        if !base.path().ends_with('/') {
            base.path_segments_mut()
                .map_err(|_| Error::InvalidServer)?
                .push("");
        }
        Ok(base)
    }

    fn with_builder(server: &str, builder: reqwest::ClientBuilder) -> Result<Self, Error> {
        let base = Self::parse_server(server)?;
        if Self::restricted_server().is_some_and(|url| url != &base) {
            return Err(Error::InvalidServer);
        }
        let http = https::restrict(builder)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(transport)?;
        Ok(Self {
            http,
            namespace: base.clone(),
            base,
            vault: None,
            credentials: false,
        })
    }

    pub fn server(&self) -> &Url {
        &self.base
    }

    pub fn in_team(&self, id: Uuid) -> Self {
        let mut api = self.clone();
        api.vault = Some(id);
        api.namespace = self.base.clone();
        api.namespace
            .query_pairs_mut()
            .append_pair("vault", &id.to_string());
        api
    }

    pub fn credentials(&self) -> Self {
        let mut api = self.clone();
        api.vault = None;
        api.credentials = true;
        api.namespace = self.base.clone();
        api.namespace.set_query(Some("credentials"));
        api
    }

    pub(crate) fn encrypted_personal(self) -> Self {
        let mut api = self;
        api.namespace.set_query(Some("personal"));
        api
    }

    pub(crate) fn namespace(&self) -> &Url {
        &self.namespace
    }

    pub(crate) fn is_team(&self) -> bool {
        self.vault.is_some()
    }

    pub(crate) fn is_credentials(&self) -> bool {
        self.credentials
    }

    pub async fn teams(&self, token: &str) -> Result<Vec<TeamVault>, Error> {
        send(self.http.get(self.url("v1/vaults")?), token).await
    }

    pub async fn teams_with_archives(&self, token: &str) -> Result<Vec<TeamVault>, Error> {
        send(
            self.http
                .get(self.url("v1/vaults")?)
                .query(&[("include_archived", true)]),
            token,
        )
        .await
    }

    pub async fn set_vault_archived(
        &self,
        token: &str,
        id: Uuid,
        archived: bool,
    ) -> Result<TeamVault, Error> {
        send(
            self.http
                .put(self.url(&format!("v1/vaults/{id}/archive"))?)
                .json(&SetVaultArchive { archived }),
            token,
        )
        .await
    }

    pub async fn create_team(&self, token: &str, name: String) -> Result<TeamVault, Error> {
        send(
            self.http
                .post(self.url("v1/vaults")?)
                .json(&CreateVault { name }),
            token,
        )
        .await
    }

    pub async fn invite(&self, token: &str, vault: Uuid, role: VaultRole) -> Result<Url, Error> {
        let invitation: VaultInvitation = send(
            self.http
                .post(self.url(&format!("v1/vaults/{vault}/invites"))?)
                .json(&InviteToVault { role }),
            token,
        )
        .await?;
        let mut link = self.url("join")?;
        link.set_fragment(Some(&invitation.token));
        Ok(link)
    }

    pub async fn join_team(&self, token: &str, link: &str) -> Result<TeamVault, Error> {
        let invitation = self.invitation_token(link)?;
        send(
            self.http
                .post(self.url("v1/vaults/join")?)
                .json(&VaultInvitation { token: invitation }),
            token,
        )
        .await
    }

    pub async fn team_host_credentials(
        &self,
        token: &str,
        vault: Uuid,
        host: Uuid,
    ) -> Result<Option<TeamCredentialRecord<Zeroizing<String>>>, Error> {
        self.team_host_credentials_for(token, vault, host, CredentialProtocol::Ssh)
            .await
    }

    pub async fn team_host_credentials_for(
        &self,
        token: &str,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
    ) -> Result<Option<TeamCredentialRecord<Zeroizing<String>>>, Error> {
        let resource = protocol.resource();
        let url = self.url(&format!(
            "v1/vaults/{vault}/hosts/{host}/{resource}/connection"
        ))?;
        let request = self.http.get(url).bearer_auth(token);
        match receive_up_to(request, alumnus_sync_protocol::MAX_TEAM_CREDENTIAL_REQUEST).await {
            // An older server cannot verify that credentials still match its host.
            Err(Error::Server {
                status: StatusCode::NOT_FOUND,
                ..
            }) => Ok(None),
            result => result,
        }
    }

    pub async fn team_host_credential_record(
        &self,
        token: &str,
        vault: Uuid,
        host: Uuid,
    ) -> Result<Option<TeamCredentialEditRecord<Zeroizing<String>>>, Error> {
        self.team_host_credential_record_for(token, vault, host, CredentialProtocol::Ssh)
            .await
    }

    pub async fn team_host_credential_record_for(
        &self,
        token: &str,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
    ) -> Result<Option<TeamCredentialEditRecord<Zeroizing<String>>>, Error> {
        let resource = protocol.resource();
        let url = self.url(&format!("v1/vaults/{vault}/hosts/{host}/{resource}/edit"))?;
        receive_up_to(
            self.http.get(url).bearer_auth(token),
            alumnus_sync_protocol::MAX_TEAM_CREDENTIAL_REQUEST,
        )
        .await
    }

    pub async fn set_team_host_credentials(
        &self,
        token: &str,
        vault: Uuid,
        host: Uuid,
        update: &TeamCredentialUpdate<Zeroizing<String>>,
    ) -> Result<Option<Uuid>, Error> {
        self.set_team_host_credentials_for(token, vault, host, CredentialProtocol::Ssh, update)
            .await
    }

    pub async fn set_team_host_credentials_for(
        &self,
        token: &str,
        vault: Uuid,
        host: Uuid,
        protocol: CredentialProtocol,
        update: &TeamCredentialUpdate<Zeroizing<String>>,
    ) -> Result<Option<Uuid>, Error> {
        let resource = protocol.resource();
        let url = self.url(&format!("v1/vaults/{vault}/hosts/{host}/{resource}"))?;
        send(self.http.put(url).json(update), token).await
    }

    pub async fn vault_members(&self, token: &str, vault: Uuid) -> Result<Vec<VaultMember>, Error> {
        send(
            self.http
                .get(self.url(&format!("v1/vaults/{vault}/members"))?),
            token,
        )
        .await
    }

    pub async fn set_vault_member_role(
        &self,
        token: &str,
        vault: Uuid,
        member: i64,
        role: VaultRole,
    ) -> Result<(), Error> {
        checked(
            self.http
                .put(self.url(&format!("v1/vaults/{vault}/members/{member}"))?)
                .bearer_auth(token)
                .json(&InviteToVault { role }),
        )
        .await?;
        Ok(())
    }

    pub async fn remove_vault_member(
        &self,
        token: &str,
        vault: Uuid,
        member: i64,
    ) -> Result<(), Error> {
        checked(
            self.http
                .delete(self.url(&format!("v1/vaults/{vault}/members/{member}"))?)
                .bearer_auth(token),
        )
        .await?;
        Ok(())
    }

    pub async fn revoke_invite(&self, token: &str, vault: Uuid, link: &str) -> Result<(), Error> {
        let invitation = self.invitation_token(link)?;
        checked(
            self.http
                .delete(self.url(&format!("v1/vaults/{vault}/invites"))?)
                .bearer_auth(token)
                .json(&VaultInvitation { token: invitation }),
        )
        .await?;
        Ok(())
    }

    fn invitation_token(&self, link: &str) -> Result<String, Error> {
        let mut link = Url::parse(link).map_err(|_| Error::InvalidInvitation)?;
        let invitation = link.fragment().ok_or(Error::InvalidInvitation)?.to_owned();
        link.set_fragment(None);
        if link != self.url("join")? || invitation.is_empty() {
            return Err(Error::InvalidInvitation);
        }
        Ok(invitation)
    }

    pub async fn sign_in_configuration(&self) -> Result<SignInConfiguration, Error> {
        receive(self.http.get(self.url("v1/config")?)).await
    }

    pub async fn password_sign_in(
        &self,
        username: String,
        password: &str,
    ) -> Result<PasswordTokens<Zeroizing<String>>, Error> {
        receive(
            self.http
                .post(self.url("v1/auth/password")?)
                .json(&PasswordLogin { username, password }),
        )
        .await
    }

    pub async fn password_refresh(
        &self,
        refresh_token: &str,
    ) -> Result<PasswordTokens<Zeroizing<String>>, Error> {
        receive(
            self.http
                .post(self.url("v1/auth/refresh")?)
                .json(&PasswordRefresh { refresh_token }),
        )
        .await
    }

    pub async fn password_revoke(&self, refresh_token: &str) -> Result<(), Error> {
        checked(
            self.http
                .post(self.url("v1/auth/logout")?)
                .json(&PasswordRefresh { refresh_token }),
        )
        .await?;
        Ok(())
    }

    pub async fn snapshot(&self, token: &str) -> Result<Snapshot, Error> {
        let url = self.endpoint("snapshot")?;
        receive_sync(self.http.get(url).bearer_auth(token), 64 * 1024 * 1024).await
    }

    pub async fn changes(&self, token: &str, after: &str) -> Result<Changes, Error> {
        let url = self.endpoint("changes")?;
        receive_sync(
            self.http
                .get(url)
                .query(&[("after", after)])
                .bearer_auth(token),
            24 * 1024 * 1024,
        )
        .await
    }

    pub async fn apply(&self, token: &str, operation: &Operation) -> Result<Change, Error> {
        let url = self.endpoint("operations")?;
        receive_sync(
            self.http
                .post(url)
                .header(reqwest::header::CONTENT_TYPE, SYNC_WRITE_CONTENT_TYPE)
                .json(operation)
                .bearer_auth(token),
            256 * 1024,
        )
        .await
    }

    pub async fn exchange_interface_theme(
        &self,
        token: &str,
        exchange: &InterfaceThemeExchange,
    ) -> Result<InterfaceThemeSettings, Error> {
        let url = self.url("v1/preferences/interface-theme")?;
        send(self.http.post(url).json(exchange), token).await
    }

    fn endpoint(&self, path: &str) -> Result<Url, Error> {
        let scope = if self.credentials {
            "credentials"
        } else {
            "sync"
        };
        let mut url = self.url(&format!("v1/{scope}/{path}"))?;
        if let Some(id) = self.vault {
            url.query_pairs_mut().append_pair("vault", &id.to_string());
        }
        Ok(url)
    }

    fn url(&self, path: &str) -> Result<Url, Error> {
        self.base.join(path).map_err(|_| Error::InvalidServer)
    }
}

async fn receive_sync<T: DeserializeOwned>(
    request: RequestBuilder,
    limit: usize,
) -> Result<T, Error> {
    let response = request
        .header(SYNC_FORMAT_HEADER, SYNC_FORMAT.to_string())
        .send()
        .await
        .map_err(transport)?;
    let status = response.status();
    if status.is_success()
        || status == StatusCode::UPGRADE_REQUIRED
        || status == StatusCode::UNSUPPORTED_MEDIA_TYPE
    {
        let supported = response
            .headers()
            .get(SYNC_FORMAT_HEADER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or_default();
        match supported.cmp(&SYNC_FORMAT) {
            std::cmp::Ordering::Less => return Err(Error::UpgradeServer),
            std::cmp::Ordering::Greater => return Err(Error::UpgradeClient),
            std::cmp::Ordering::Equal => {}
        }
    }
    decode(check_response(response).await?, limit).await
}

async fn send<T: DeserializeOwned>(request: RequestBuilder, token: &str) -> Result<T, Error> {
    receive(request.bearer_auth(token)).await
}

async fn receive<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, Error> {
    receive_up_to(request, 256 * 1024).await
}

async fn receive_up_to<T: DeserializeOwned>(
    request: RequestBuilder,
    limit: usize,
) -> Result<T, Error> {
    decode(checked(request).await?, limit).await
}

async fn decode<T: DeserializeOwned>(
    response: reqwest::Response,
    limit: usize,
) -> Result<T, Error> {
    let bytes = https::read(response, limit)
        .await
        .map_err(|error| match error {
            https::ResponseError::TooLarge => Error::ResponseTooLarge,
            https::ResponseError::Transport(error) => Error::Transport(error),
        })?;
    serde_json::from_slice(&bytes).map_err(Error::InvalidJson)
}

async fn checked(request: RequestBuilder) -> Result<reqwest::Response, Error> {
    check_response(request.send().await.map_err(transport)?).await
}

async fn check_response(response: reqwest::Response) -> Result<reqwest::Response, Error> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(Error::Server {
        status,
        detail: https::read(response, 256 * 1024)
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()),
    })
}

fn transport(error: reqwest::Error) -> Error {
    Error::Transport(error.without_url())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_server_path_prefix() {
        let api = SyncApi::new("https://sync.example.test/alumnus").unwrap();
        assert_eq!(
            api.endpoint("snapshot").unwrap().as_str(),
            "https://sync.example.test/alumnus/v1/sync/snapshot"
        );
    }

    #[test]
    fn rejects_non_https_and_credentials_in_the_server_url() {
        assert!(matches!(
            SyncApi::new("http://sync.example.test"),
            Err(Error::InvalidServer)
        ));
        assert!(matches!(
            SyncApi::new("https://user@sync.example.test"),
            Err(Error::InvalidServer)
        ));
    }
}
