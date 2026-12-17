use super::{
    extract::{ApiJson, ApiParameter},
    *,
};
use alumnus_sync_protocol::CredentialProtocol;

pub struct AppState {
    pub sync: SyncService,
    pub identity: Identity,
    pub password: PasswordAuth,
}

#[cfg(test)]
pub fn router(state: Arc<AppState>, admin: Option<admin::Configuration>) -> Router {
    router_with_proxy(state, admin, None)
}

pub fn router_with_proxy(
    state: Arc<AppState>,
    admin: Option<admin::Configuration>,
    trusted_proxy: Option<IpAddr>,
) -> Router {
    let sign_in_limits = Router::new()
        .route("/v1/auth/password", post(password_login))
        .route_layer(middleware::from_fn_with_state(
            RequestLimit::new(trusted_proxy, 6),
            throttle,
        ));
    let session_limits = Router::new()
        .route("/v1/auth/refresh", post(password_refresh))
        .route("/v1/auth/logout", post(password_logout))
        .route_layer(middleware::from_fn_with_state(
            RequestLimit::new(trusted_proxy, 60),
            throttle,
        ));
    let join = Router::new()
        .route("/vaults/join", post(join_vault))
        .route_layer(middleware::from_fn_with_state(
            RequestLimit::new(trusted_proxy, 12),
            throttle,
        ));
    let records = Router::new()
        .route("/sync/snapshot", get(snapshot))
        .route("/sync/changes", get(changes))
        .route(
            "/sync/operations",
            post(operation).layer(DefaultBodyLimit::max(
                alumnus_sync_protocol::MAX_SEALED_SNIPPET + 8192,
            )),
        )
        .route("/credentials/snapshot", get(credential_snapshot))
        .route("/credentials/changes", get(credential_changes))
        .route(
            "/credentials/operations",
            post(credential_operation).layer(DefaultBodyLimit::max(
                alumnus_sync_protocol::MAX_SEALED_CREDENTIAL + 8192,
            )),
        )
        .route_layer(middleware::from_fn(require_sync_format));
    let sync = Router::new()
        .merge(records)
        .route(
            "/preferences/interface-theme",
            post(exchange_interface_theme),
        )
        .route("/vaults", get(team_vaults).post(create_vault))
        .merge(credential_routes(CredentialProtocol::Ssh))
        .merge(credential_routes(CredentialProtocol::Telnet))
        .route("/vaults/{id}/archive", put(set_vault_archive))
        .merge(join)
        .route(
            "/vaults/{id}/invites",
            post(invite_to_vault).delete(revoke_vault_invite),
        )
        .route("/vaults/{id}/members", get(vault_members))
        .route(
            "/vaults/{id}/members/{member}",
            put(set_vault_member_role).delete(remove_vault_member),
        )
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            authenticate,
        ));

    let router = Router::new()
        .nest("/v1", sync)
        .route("/v1/config", get(client_configuration))
        .merge(sign_in_limits)
        .merge(session_limits)
        .merge(admin::public_pages())
        .route("/health/live", get(|| async { StatusCode::NO_CONTENT }))
        .route("/health/ready", get(ready))
        .with_state(state.clone());
    let router = match admin {
        Some(admin) => router.merge(admin::router(admin, state, trusted_proxy)),
        None => router,
    };
    router
        .layer(DefaultBodyLimit::max(8 * 1024))
        .route_layer(middleware::from_fn(observe))
}

#[derive(Clone)]
struct RequestLimit {
    sources: Arc<RateLimit>,
    trusted_proxy: Option<IpAddr>,
    per_minute: u16,
}

impl RequestLimit {
    fn new(trusted_proxy: Option<IpAddr>, per_minute: u16) -> Self {
        Self {
            sources: Arc::new(RateLimit::default()),
            trusted_proxy,
            per_minute,
        }
    }
}

async fn throttle(State(limit): State<RequestLimit>, request: Request, next: Next) -> Response {
    if limit.sources.allow(
        rate_limit::source(&request, limit.trusted_proxy),
        limit.per_minute,
    ) {
        next.run(request).await
    } else {
        rate_limited()
    }
}

pub(crate) fn rate_limited() -> Response {
    let mut response = error(
        StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::Unavailable,
        "Too many attempts. Try again shortly.",
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, header::HeaderValue::from_static("60"));
    response
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() && token.len() <= 8192)
        .then_some(token)
}

pub(super) async fn authenticate(
    State(state): State<Arc<AppState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let token = bearer(request.headers());
    let principal = match token {
        Some(token) if PasswordAuth::is_local(token) => match state.password.verify(token).await {
            Ok(principal) => principal,
            Err(error) => return error.into_response(),
        },
        Some(token) => match state.identity.active().await {
            Some(identity) => identity.verifier.verify(token).await,
            None => None,
        },
        None => None,
    };
    if let Some(principal) = principal {
        request.extensions_mut().insert(principal);
        return next.run(request).await;
    }
    let mut response = error(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        "A valid access token is required",
    );
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        header::HeaderValue::from_static("Bearer"),
    );
    response
}

pub(super) async fn client_configuration(State(state): State<Arc<AppState>>) -> Response {
    let oidc = state
        .identity
        .active()
        .await
        .and_then(|active| active.settings.desktop());
    let password = state.password.available().await.unwrap_or(false);
    if oidc.is_some() || password {
        Json(SignInConfiguration { oidc, password }).into_response()
    } else {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Unavailable,
            "Desktop sign-in is not configured",
        )
    }
}

pub(super) async fn password_login(
    State(state): State<Arc<AppState>>,
    ApiJson(input): ApiJson<PasswordLogin<Zeroizing<String>>>,
) -> Result<Json<PasswordTokens<Zeroizing<String>>>, password_auth::Error> {
    Ok(Json(
        state.password.login(input.username, input.password).await?,
    ))
}

pub(super) async fn password_refresh(
    State(state): State<Arc<AppState>>,
    ApiJson(input): ApiJson<PasswordRefresh<Zeroizing<String>>>,
) -> Result<Json<PasswordTokens<Zeroizing<String>>>, password_auth::Error> {
    Ok(Json(state.password.refresh(&input.refresh_token).await?))
}

pub(super) async fn password_logout(
    State(state): State<Arc<AppState>>,
    ApiJson(input): ApiJson<PasswordRefresh<Zeroizing<String>>>,
) -> Result<StatusCode, password_auth::Error> {
    state.password.revoke(&input.refresh_token).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn observe(request: Request, next: Next) -> Response {
    let request_id = Uuid::new_v4();
    let started = Instant::now();
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|path| path.as_str().to_owned());
    let mut response = tokio::time::timeout(Duration::from_secs(15), next.run(request))
        .await
        .unwrap_or_else(|_| {
            error(
                StatusCode::GATEWAY_TIMEOUT,
                ErrorCode::Unavailable,
                "Request timed out",
            )
        });
    if let Ok(value) = header::HeaderValue::from_str(&request_id.to_string()) {
        response.headers_mut().insert("x-request-id", value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    tracing::info!(%request_id, %method, route, status = response.status().as_u16(), elapsed_ms = started.elapsed().as_millis(), "HTTP response");
    response
}

pub(super) async fn ready(State(state): State<Arc<AppState>>) -> StatusCode {
    if state.identity.active().await.is_none() && !state.password.available().await.unwrap_or(false)
    {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    match state.sync.ready().await {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(error) => {
            tracing::warn!(kind = error.kind(), database_code = ?error.database_code(), "Readiness check failed");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

pub(super) async fn require_sync_format(mut request: Request, next: Next) -> Response {
    use alumnus_sync_protocol::{SYNC_FORMAT, SYNC_FORMAT_HEADER, SYNC_WRITE_CONTENT_TYPE};

    let requested = request
        .headers()
        .get(SYNC_FORMAT_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or_default();
    let mut response = if requested != SYNC_FORMAT {
        let message = if requested < SYNC_FORMAT {
            "Update the Alumnus desktop client to continue syncing"
        } else {
            "Update the Alumnus sync server to continue syncing"
        };
        error(
            StatusCode::UPGRADE_REQUIRED,
            ErrorCode::Unavailable,
            message,
        )
    } else {
        // An older server rejects this media type before it can store an opaque document.
        if request
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value == SYNC_WRITE_CONTENT_TYPE)
        {
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("application/json"),
            );
        }
        next.run(request).await
    };
    response
        .headers_mut()
        .insert(SYNC_FORMAT_HEADER, header::HeaderValue::from(SYNC_FORMAT));
    response
}

pub(super) async fn snapshot(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Query(selection)): ApiParameter<Query<VaultSelection>>,
) -> Result<Response, Error> {
    let account = personal_account(&state, &principal).await?;
    let stream = account_stream(&state, account, selection.vault, false).await?;
    let _snapshot = state.sync.snapshot_slot(account).await?;
    Ok(Json(state.sync.snapshot(stream).await?).into_response())
}

#[derive(Deserialize)]
pub(super) struct VaultSelection {
    pub(super) vault: Option<Uuid>,
}

#[derive(Deserialize)]
pub(super) struct After {
    pub(super) after: String,
    pub(super) vault: Option<Uuid>,
}

pub(super) async fn changes(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    query: Result<Query<After>, QueryRejection>,
) -> Result<Response, Error> {
    let Query(After { after, vault }) =
        query.map_err(|_| Error::Invalid("A sync cursor is required"))?;
    let stream = stream(&state, &principal, vault, false).await?;
    Ok(Json(state.sync.changes(stream, &after).await?).into_response())
}

pub(super) async fn operation(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Query(selection)): ApiParameter<Query<VaultSelection>>,
    ApiJson(operation): ApiJson<Operation>,
) -> Result<Response, Error> {
    if operation.mutation.key().kind == EntityKind::Credential
        || matches!(&operation.mutation, alumnus_sync_protocol::Mutation::Put { document } if matches!(document.as_ref(), alumnus_sync_protocol::Document::Encrypted { .. }) != selection.vault.is_none())
    {
        return Err(Error::Invalid(
            "This record is not valid for the selected sync stream",
        ));
    }
    let change = if let Some(vault) = selection.vault {
        let account = personal_account(&state, &principal).await?;
        let stream = state.sync.vault_stream(account, vault, true).await?;
        state
            .sync
            .apply_team(stream, operation, account, vault)
            .await?
    } else {
        let stream = stream(&state, &principal, None, true).await?;
        state.sync.apply(stream, operation).await?
    };
    Ok(Json(change).into_response())
}

fn credential_routes(protocol: CredentialProtocol) -> Router<Arc<AppState>> {
    let path = format!("/vaults/{{vault}}/hosts/{{host}}/{}", protocol.resource());
    Router::new()
        .route(
            &path,
            get(team_host_credentials)
                .put(set_team_host_credentials)
                .layer(DefaultBodyLimit::max(
                    alumnus_sync_protocol::MAX_TEAM_CREDENTIAL_REQUEST,
                )),
        )
        .route(&format!("{path}/connection"), get(team_host_credentials))
        .route(&format!("{path}/edit"), get(team_host_credential_record))
        .layer(Extension(protocol))
}

async fn team_host_credentials(
    State(state): State<Arc<AppState>>,
    Extension(protocol): Extension<CredentialProtocol>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path((vault, host))): ApiParameter<Path<(Uuid, Uuid)>>,
) -> Result<Json<Option<TeamCredentialRecord<Zeroizing<String>>>>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state
            .sync
            .team_host_credentials(account, vault, host, protocol)
            .await?,
    ))
}

async fn team_host_credential_record(
    State(state): State<Arc<AppState>>,
    Extension(protocol): Extension<CredentialProtocol>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path((vault, host))): ApiParameter<Path<(Uuid, Uuid)>>,
) -> Result<Json<Option<TeamCredentialEditRecord<Zeroizing<String>>>>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state
            .sync
            .team_host_credential_record(account, vault, host, protocol)
            .await?,
    ))
}

async fn set_team_host_credentials(
    State(state): State<Arc<AppState>>,
    Extension(protocol): Extension<CredentialProtocol>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path((vault, host))): ApiParameter<Path<(Uuid, Uuid)>>,
    ApiJson(update): ApiJson<TeamCredentialUpdate<Zeroizing<String>>>,
) -> Result<Json<Option<Uuid>>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state
            .sync
            .set_team_host_credentials(account, vault, host, protocol, update)
            .await?,
    ))
}

pub(super) async fn vault_members(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path(id)): ApiParameter<Path<Uuid>>,
) -> Result<Json<Vec<VaultMember>>, Error> {
    Ok(Json(
        state
            .sync
            .vault_members(personal_account(&state, &principal).await?, id)
            .await?,
    ))
}

pub(super) async fn set_vault_member_role(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path((id, member))): ApiParameter<Path<(Uuid, i64)>>,
    ApiJson(input): ApiJson<InviteToVault>,
) -> Result<StatusCode, Error> {
    state
        .sync
        .update_vault_member(
            personal_account(&state, &principal).await?,
            id,
            member,
            Some(input.role),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove_vault_member(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path((id, member))): ApiParameter<Path<(Uuid, i64)>>,
) -> Result<StatusCode, Error> {
    state
        .sync
        .update_vault_member(
            personal_account(&state, &principal).await?,
            id,
            member,
            None,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn revoke_vault_invite(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path(id)): ApiParameter<Path<Uuid>>,
    ApiJson(input): ApiJson<VaultInvitation>,
) -> Result<StatusCode, Error> {
    state
        .sync
        .revoke_vault_invite(
            personal_account(&state, &principal).await?,
            id,
            &input.token,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn credential_stream(
    state: &AppState,
    principal: &Principal,
) -> Result<i64, Error> {
    let id = personal_account(state, principal).await?;
    account_credential_stream(state, id).await
}

async fn account_credential_stream(state: &AppState, id: i64) -> Result<i64, Error> {
    // Configured OIDC issuers are HTTPS URLs and local users have a fixed issuer.
    state
        .sync
        .account("alumnus:personal-credentials", &id.to_string())
        .await
}

pub(super) async fn credential_snapshot(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
) -> Result<Response, Error> {
    let account = personal_account(&state, &principal).await?;
    let stream = account_credential_stream(&state, account).await?;
    let _snapshot = state.sync.snapshot_slot(account).await?;
    Ok(Json(state.sync.snapshot(stream).await?).into_response())
}

pub(super) async fn credential_changes(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    query: Result<Query<After>, QueryRejection>,
) -> Result<Json<alumnus_sync_protocol::Changes>, Error> {
    let Query(after) = query.map_err(|_| Error::Invalid("A sync cursor is required"))?;
    let stream = credential_stream(&state, &principal).await?;
    Ok(Json(state.sync.changes(stream, &after.after).await?))
}

pub(super) async fn credential_operation(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiJson(operation): ApiJson<Operation>,
) -> Result<Response, Error> {
    let key = operation.mutation.key();
    if key.kind != EntityKind::Credential
        || (key.id.is_nil()
            && !matches!(
                operation.mutation,
                alumnus_sync_protocol::Mutation::Put { .. }
            ))
        || (key.id.is_nil() && operation.base_revision.is_some())
    {
        return Err(Error::Invalid(
            "This record is not valid for the credential stream",
        ));
    }
    let stream = credential_stream(&state, &principal).await?;
    Ok(Json(state.sync.apply(stream, operation).await?).into_response())
}

pub(super) async fn stream(
    state: &AppState,
    principal: &Principal,
    vault: Option<Uuid>,
    edit: bool,
) -> Result<i64, Error> {
    let account = personal_account(state, principal).await?;
    account_stream(state, account, vault, edit).await
}

async fn account_stream(
    state: &AppState,
    account: i64,
    vault: Option<Uuid>,
    edit: bool,
) -> Result<i64, Error> {
    match vault {
        Some(id) => state.sync.vault_stream(account, id, edit).await,
        None => {
            state
                .sync
                .account("alumnus:personal-vault", &account.to_string())
                .await
        }
    }
}

pub(super) async fn personal_account(
    state: &AppState,
    principal: &Principal,
) -> Result<i64, Error> {
    state
        .sync
        .account(&principal.issuer, &principal.subject)
        .await
}

async fn exchange_interface_theme(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiJson(exchange): ApiJson<alumnus_sync_protocol::InterfaceThemeExchange>,
) -> Result<Json<alumnus_sync_protocol::InterfaceThemeSettings>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state
            .sync
            .exchange_interface_theme(account, exchange)
            .await?,
    ))
}

#[derive(Deserialize)]
pub(super) struct TeamVaultQuery {
    #[serde(default)]
    include_archived: bool,
}

pub(super) async fn team_vaults(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Query(query)): ApiParameter<Query<TeamVaultQuery>>,
) -> Result<Json<Vec<TeamVault>>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state
            .sync
            .team_vaults(account, query.include_archived)
            .await?,
    ))
}

pub(super) async fn set_vault_archive(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path(id)): ApiParameter<Path<Uuid>>,
    ApiJson(request): ApiJson<SetVaultArchive>,
) -> Result<Json<TeamVault>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state
            .sync
            .set_vault_archived(account, id, request.archived)
            .await?,
    ))
}

pub(super) async fn create_vault(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiJson(request): ApiJson<CreateVault>,
) -> Result<Json<TeamVault>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state.sync.create_team_vault(account, &request.name).await?,
    ))
}

pub(super) async fn invite_to_vault(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiParameter(Path(vault)): ApiParameter<Path<Uuid>>,
    ApiJson(request): ApiJson<InviteToVault>,
) -> Result<Json<VaultInvitation>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state
            .sync
            .invite_to_vault(account, vault, request.role)
            .await?,
    ))
}

pub(super) async fn join_vault(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    ApiJson(invitation): ApiJson<VaultInvitation>,
) -> Result<Json<TeamVault>, Error> {
    let account = personal_account(&state, &principal).await?;
    Ok(Json(
        state.sync.join_vault(account, &invitation.token).await?,
    ))
}

pub(crate) fn error(status: StatusCode, code: ErrorCode, message: &str) -> Response {
    (
        status,
        Json(ApiError {
            code,
            message: message.to_owned(),
            current: None,
        }),
    )
        .into_response()
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        match self {
            Error::SnapshotRateLimit => rate_limited(),
            Error::Busy => error(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Unavailable,
                "Sync is busy. Try again shortly.",
            ),
            Error::TeamCredentialsUnavailable => error(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Unavailable,
                "Team credential storage is not configured",
            ),
            Error::Forbidden => error(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "You don't have access to this vault",
            ),
            Error::CreationLimit => {
                let mut response = error(
                    StatusCode::TOO_MANY_REQUESTS,
                    ErrorCode::CreationLimit,
                    "This vault has reached its daily record creation limit",
                );
                let elapsed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    % 86_400;
                response.headers_mut().insert(
                    header::RETRY_AFTER,
                    header::HeaderValue::from(86_400 - elapsed),
                );
                response
            }
            Error::InvalidInvitation => error(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::InvalidInvitation,
                "The invitation is invalid or expired",
            ),
            Error::VaultLimit(message) => error(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::VaultLimit,
                message,
            ),
            Error::CursorExpired => error(
                StatusCode::GONE,
                ErrorCode::CursorExpired,
                "The sync cursor must be refreshed",
            ),
            Error::Conflict(current) => (
                StatusCode::CONFLICT,
                Json(ApiError {
                    code: ErrorCode::Conflict,
                    message: "The record has changed".to_owned(),
                    current,
                }),
            )
                .into_response(),
            Error::Invalid(message) => error(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::InvalidRequest,
                message,
            ),
            Error::InvalidField(field) => error(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::InvalidRequest,
                &field.to_string(),
            ),
            failure => {
                tracing::error!(kind = failure.kind(), database_code = ?failure.database_code(), "Sync request failed");
                error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Unavailable,
                    "Sync is temporarily unavailable",
                )
            }
        }
    }
}
