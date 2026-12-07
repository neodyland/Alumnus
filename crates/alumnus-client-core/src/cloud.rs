use std::time::{Duration, Instant};

use crate::{
    Account, Tokens,
    oidc::{self, Provider},
    replica::Replica,
    store::CloudSettings,
    sync_api,
};
use alumnus_sync_protocol::{TeamVault, VaultRole};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::credentials;

const REFRESH_TOKEN: &str = "Alumnus OIDC refresh token";
static REFRESH_TOKEN_WRITES: Mutex<()> = Mutex::const_new(());

#[derive(Clone, Copy, Default)]
pub enum Status {
    #[default]
    SignIn,
    Syncing,
    Synced,
    Offline,
    CreationLimit,
    CredentialStorage,
    Locked,
}

pub struct Authorization {
    settings: CloudSettings,
    account: Account,
    provider: Option<Provider>,
    access: Option<(Zeroizing<String>, Option<Instant>)>,
    refresh: Option<Zeroizing<String>>,
    refresh_needs_save: bool,
    closed: bool,
}

pub enum VaultAction {
    List,
    Create(String),
    Join(String),
    Invite(Uuid, VaultRole),
}

pub enum VaultResult {
    Teams(Vec<TeamVault>),
    Team(TeamVault),
    Invitation(String),
}

pub enum VaultError {
    Status(Status),
    Request(sync_api::Error),
}

enum RequestFailure<E> {
    Authorization(Status),
    Request(E),
}

impl Authorization {
    pub fn restore(settings: CloudSettings, account: Account) -> Self {
        Self {
            settings,
            account,
            provider: None,
            access: None,
            refresh: None,
            refresh_needs_save: false,
            closed: false,
        }
    }

    pub async fn forget(&mut self) -> bool {
        let id = refresh_id(&self.settings, &self.account);
        if self.settings.identity.is_none()
            && let Ok(api) = sync_api::SyncApi::new(&self.settings.server)
        {
            let mut tokens = Vec::new();
            if let Some(token) = &self.refresh {
                tokens.push(token.clone());
            }
            let token_id = id.clone();
            if let Ok(Ok(Some(token))) = tokio::task::spawn_blocking(move || {
                credentials::get_optional(REFRESH_TOKEN, &token_id)
            })
            .await
                && !tokens.contains(&token)
            {
                tokens.push(token);
            }
            for token in tokens {
                if api.password_revoke(&token).await.is_err() {
                    tracing::warn!("Could not revoke the server sign-in session");
                }
            }
        }
        let forgotten = update_refresh_token(id, None).await;
        if forgotten {
            self.close();
        }
        forgotten
    }

    fn close(&mut self) {
        self.closed = true;
        self.access = None;
        self.refresh = None;
        self.provider = None;
        self.refresh_needs_save = false;
    }

    pub async fn start(
        settings: CloudSettings,
        provider: Option<Provider>,
        tokens: Tokens,
    ) -> Self {
        let mut authorization = Self::restore(settings, tokens.account.clone());
        authorization.provider = provider;
        authorization.accept(tokens).await;
        authorization
    }

    pub async fn sync(&mut self, replica: &Replica, cancel: &CancellationToken) -> Status {
        self.sync_replica(replica, true, cancel).await
    }

    pub async fn sync_replica(
        &mut self,
        replica: &Replica,
        edit: bool,
        cancel: &CancellationToken,
    ) -> Status {
        if cancel.is_cancelled() {
            return Status::Offline;
        }
        let status = self.synchronize(replica, edit.then_some(100), cancel).await;
        if self.refresh_needs_save {
            Status::CredentialStorage
        } else {
            status
        }
    }

    async fn ready_access(&mut self) -> Result<&str, Status> {
        if self.closed {
            return Err(Status::SignIn);
        }
        if self.refresh_needs_save {
            self.persist_refresh_token().await;
        }
        if self
            .access
            .as_ref()
            .is_none_or(|(_, expiry)| expiry.is_some_and(|expiry| expiry <= Instant::now()))
        {
            self.refresh().await?;
        }
        self.access
            .as_ref()
            .map(|(access, _)| access.as_str())
            .ok_or(Status::SignIn)
    }

    pub(crate) async fn flush_vault(&mut self, replica: &Replica) -> bool {
        matches!(
            self.synchronize(replica, Some(10_000), &CancellationToken::new())
                .await,
            Status::Synced
        )
    }

    async fn synchronize(
        &mut self,
        replica: &Replica,
        limit: Option<usize>,
        cancel: &CancellationToken,
    ) -> Status {
        use crate::replica::Error;
        let result = self
            .with_access(
                |access| async move {
                    tokio::select! {
                        _ = cancel.cancelled() => Ok(false),
                        result = async {
                            if let Some(limit) = limit {
                                replica.synchronize_up_to(&access, limit).await
                            } else {
                                replica.refresh_read_only(&access).await
                            }
                        } => result.map(|()| true),
                    }
                },
                |error| matches!(error, Error::Server(error) if error.is_unauthorized()),
            )
            .await;
        match result {
            Ok(true) if limit.is_some() => match replica.has_pending_changes().await {
                Ok(true) => Status::Syncing,
                Ok(false) => Status::Synced,
                Err(_) => Status::Offline,
            },
            Ok(true) => Status::Synced,
            Err(RequestFailure::Request(Error::Locked)) => Status::Locked,
            Err(RequestFailure::Request(Error::Server(error)))
                if error.code() == Some(alumnus_sync_protocol::ErrorCode::CreationLimit) =>
            {
                Status::CreationLimit
            }
            Err(RequestFailure::Authorization(status)) => status,
            _ => Status::Offline,
        }
    }

    pub async fn vault(
        &mut self,
        personal: &Replica,
        action: VaultAction,
    ) -> Result<VaultResult, VaultError> {
        let api = personal.api();
        let action = &action;
        self.with_access(
            |access| async move {
                match action {
                    VaultAction::List => api.teams(&access).await.map(VaultResult::Teams),
                    VaultAction::Create(name) => api
                        .create_team(&access, name.clone())
                        .await
                        .map(VaultResult::Team),
                    VaultAction::Join(link) => {
                        api.join_team(&access, link).await.map(VaultResult::Team)
                    }
                    VaultAction::Invite(id, role) => api
                        .invite(&access, *id, *role)
                        .await
                        .map(|link| VaultResult::Invitation(link.to_string())),
                }
            },
            sync_api::Error::is_unauthorized,
        )
        .await
        .map_err(|failure| match failure {
            RequestFailure::Authorization(status) => VaultError::Status(status),
            RequestFailure::Request(error) => VaultError::Request(error),
        })
    }

    async fn with_access<T, E, Response>(
        &mut self,
        mut request: impl FnMut(Zeroizing<String>) -> Response,
        unauthorized: impl Fn(&E) -> bool,
    ) -> Result<T, RequestFailure<E>>
    where
        Response: Future<Output = Result<T, E>>,
    {
        for retry in [false, true] {
            let access = self
                .ready_access()
                .await
                .map_err(RequestFailure::Authorization)?;
            match request(Zeroizing::new(access.to_owned())).await {
                Err(error) if unauthorized(&error) => {
                    self.access = None;
                    if retry {
                        return Err(RequestFailure::Authorization(Status::SignIn));
                    }
                }
                result => return result.map_err(RequestFailure::Request),
            }
        }
        Err(RequestFailure::Authorization(Status::SignIn))
    }

    async fn refresh(&mut self) -> Result<(), Status> {
        if self.refresh.is_none() {
            let id = refresh_id(&self.settings, &self.account);
            self.refresh =
                tokio::task::spawn_blocking(move || credentials::get_optional(REFRESH_TOKEN, &id))
                    .await
                    .map_err(|_| Status::CredentialStorage)?
                    .map_err(|_| Status::CredentialStorage)?;
        }
        let refresh = self.refresh.as_ref().ok_or(Status::SignIn)?;
        let Some(identity) = &self.settings.identity else {
            let api = sync_api::SyncApi::new(&self.settings.server).map_err(|_| Status::SignIn)?;
            let tokens = api.password_refresh(refresh).await.map_err(|error| {
                if error.is_unauthorized() {
                    Status::SignIn
                } else {
                    Status::Offline
                }
            })?;
            let tokens = Tokens::from(tokens);
            if self.account.subject != tokens.account.subject
                || self.account.issuer != tokens.account.issuer
            {
                return Err(Status::SignIn);
            }
            self.accept(tokens).await;
            return Ok(());
        };
        if self.provider.is_none() {
            self.provider = Some(
                Provider::discover(identity.clone())
                    .await
                    .map_err(|error| match error {
                        oidc::Error::Configuration | oidc::Error::InvalidResource => Status::SignIn,
                        _ => Status::Offline,
                    })?,
            );
        }
        let provider = self.provider.as_ref().ok_or(Status::Offline)?;
        let tokens = provider
            .refresh(self.account.clone(), refresh)
            .await
            .map_err(|error| match error {
                oidc::Error::Configuration | oidc::Error::Exchange | oidc::Error::Identity => {
                    Status::SignIn
                }
                _ => Status::Offline,
            })?;
        self.accept(tokens).await;
        Ok(())
    }

    async fn accept(&mut self, tokens: Tokens) {
        let expiry = tokens.expires_in.and_then(|duration| {
            Instant::now().checked_add(duration.saturating_sub(Duration::from_secs(20)))
        });
        self.access = Some((tokens.access, expiry));
        if let Some(refresh) = tokens.refresh {
            self.refresh = Some(refresh);
            self.refresh_needs_save = true;
            self.persist_refresh_token().await;
        }
    }

    async fn persist_refresh_token(&mut self) {
        let id = refresh_id(&self.settings, &self.account);
        self.refresh_needs_save = !update_refresh_token(id, self.refresh.clone()).await;
    }
}

async fn update_refresh_token(id: String, refresh: Option<Zeroizing<String>>) -> bool {
    let guard = REFRESH_TOKEN_WRITES.lock().await;
    let result = tokio::task::spawn_blocking(move || {
        // Blocking keyring calls may outlive the cancelled sync task.
        let _guard = guard;
        match refresh {
            Some(refresh) => credentials::set(REFRESH_TOKEN, &id, &refresh),
            None => credentials::forget(REFRESH_TOKEN, &id),
        }
    })
    .await;
    if matches!(result, Ok(Ok(()))) {
        true
    } else {
        tracing::warn!("Could not update the saved sync refresh token");
        false
    }
}

fn refresh_id(settings: &CloudSettings, account: &Account) -> String {
    let Some(identity) = &settings.identity else {
        return credentials::identifier(&[&settings.server, &account.issuer, &account.subject]);
    };
    let parts = [
        settings.server.as_str(),
        account.issuer.as_str(),
        identity.client_id.as_str(),
        account.subject.as_str(),
    ];
    if let Some(resource) = identity.resource.as_deref() {
        let [server, issuer, client, subject] = parts;
        credentials::identifier(&[server, issuer, client, subject, resource])
    } else {
        credentials::identifier(&parts)
    }
}
