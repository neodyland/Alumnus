use std::{env, net::IpAddr, path::PathBuf, sync::Arc};

use alumnus_sync_protocol::PasswordLogin;
use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, put},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    http::{
        self, AppState,
        extract::{ApiJson, ApiParameter},
    },
    identity, password_auth,
    rate_limit::{self, RateLimit},
    sync,
};

pub struct Configuration {
    pub path: PathBuf,
    token: [u8; 32],
}

struct Admin {
    config: Configuration,
    app: Arc<AppState>,
    limit: RateLimit,
    trusted_proxy: Option<IpAddr>,
}

#[derive(Serialize)]
struct Overview {
    identity: identity::Settings,
    desktop_ready: bool,
    database_ready: bool,
}

impl Configuration {
    #[cfg(test)]
    pub(crate) fn for_test(path: PathBuf, token: &str) -> Self {
        Self {
            path,
            token: Sha256::digest(token).into(),
        }
    }

    pub fn data_path() -> PathBuf {
        env::var_os("ALUMNUS_ADMIN_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("alumnus-oidc.json"))
    }

    pub fn from_env(path: PathBuf) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Ok(token) = env::var("ALUMNUS_ADMIN_TOKEN") else {
            return Ok(None);
        };
        if token.is_empty() {
            return Ok(None);
        }
        if token.len() < 32 || token.chars().any(char::is_whitespace) {
            return Err(
                "ALUMNUS_ADMIN_TOKEN must contain at least 32 characters without whitespace".into(),
            );
        }
        Ok(Some(Self {
            path,
            token: Sha256::digest(token).into(),
        }))
    }
}

pub fn router(config: Configuration, app: Arc<AppState>, trusted_proxy: Option<IpAddr>) -> Router {
    let state = Arc::new(Admin {
        config,
        app,
        limit: RateLimit::default(),
        trusted_proxy,
    });
    let api = Router::new()
        .route("/admin/settings", get(overview).put(save))
        .route("/admin/directory", get(directory))
        .route("/admin/users", get(users).post(create_user))
        .route("/admin/users/{id}/password", put(reset_password))
        .route("/admin/users/{id}/disabled", put(set_user_disabled))
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));
    Router::new()
        .merge(api)
        .route(
            "/",
            get(|| async { Html(include_str!("../admin/index.html")) }),
        )
        .route(
            "/admin/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../admin/admin.js"),
                )
            }),
        )
        .layer(middleware::from_fn(headers))
        .with_state(state)
}

pub fn public_pages<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route(
            "/join",
            get(|| async { Html(include_str!("../admin/join.html")) }),
        )
        .route(
            "/admin/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../admin/admin.css"),
                )
            }),
        )
        .route(
            "/admin/icon.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../../../packaging/icons/alumnus-256.png").as_slice(),
                )
            }),
        )
        .layer(middleware::from_fn(headers))
}

async fn authenticate(State(state): State<Arc<Admin>>, request: Request, next: Next) -> Response {
    let source = rate_limit::source(&request, state.trusted_proxy);
    if state.limit.limited(source, 12) {
        return http::rate_limited();
    }
    let authorized = http::bearer(request.headers()).is_some_and(|token| {
        let digest: [u8; 32] = Sha256::digest(token).into();
        bool::from(digest.ct_eq(&state.config.token))
    });
    if authorized {
        next.run(request).await
    } else if !state.limit.allow(source, 12) {
        http::rate_limited()
    } else {
        (StatusCode::UNAUTHORIZED, "Invalid administrator key.").into_response()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserDisabled {
    disabled: bool,
}

async fn set_user_disabled(
    State(state): State<Arc<Admin>>,
    ApiParameter(Path(id)): ApiParameter<Path<Uuid>>,
    ApiJson(input): ApiJson<UserDisabled>,
) -> Result<StatusCode, password_auth::Error> {
    state.app.password.set_disabled(id, input.disabled).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; connect-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, header::HeaderValue::from_static(value));
    }
    response
}

async fn overview(State(state): State<Arc<Admin>>) -> Json<Overview> {
    let identity = state
        .app
        .identity
        .active()
        .await
        .map(|active| active.settings.clone())
        .unwrap_or_default();
    let database_ready = state.app.sync.ready().await.is_ok();
    let desktop_ready = identity.desktop().is_some()
        || (database_ready && state.app.password.available().await.unwrap_or(false));
    Json(Overview {
        identity,
        desktop_ready,
        database_ready,
    })
}

async fn directory(
    State(state): State<Arc<Admin>>,
) -> Result<Json<sync::AdminDirectory>, sync::Error> {
    Ok(Json(state.app.sync.admin_directory().await?))
}

async fn users(
    State(state): State<Arc<Admin>>,
) -> Result<Json<Vec<password_auth::User>>, password_auth::Error> {
    Ok(Json(state.app.password.users().await?))
}

async fn create_user(
    State(state): State<Arc<Admin>>,
    ApiJson(input): ApiJson<PasswordLogin<Zeroizing<String>>>,
) -> Result<(StatusCode, Json<password_auth::User>), password_auth::Error> {
    let user = state
        .app
        .password
        .create(input.username, input.password)
        .await?;
    Ok((StatusCode::CREATED, Json(user)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetPassword {
    password: Zeroizing<String>,
}

async fn reset_password(
    State(state): State<Arc<Admin>>,
    ApiParameter(Path(id)): ApiParameter<Path<Uuid>>,
    ApiJson(input): ApiJson<ResetPassword>,
) -> Result<StatusCode, password_auth::Error> {
    state.app.password.reset(id, input.password).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn save(
    State(state): State<Arc<Admin>>,
    ApiJson(settings): ApiJson<identity::Settings>,
) -> Response {
    let writer = state.clone();
    // Keep the file and live configuration in agreement if the browser closes mid-save.
    let result = tokio::spawn(async move {
        writer
            .app
            .identity
            .save(writer.config.path.clone(), settings)
            .await
    })
    .await;
    match result {
        Ok(Ok(())) => overview(State(state)).await.into_response(),
        Ok(Err(error)) => {
            let status = if matches!(error, identity::Error::Save) {
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            (status, error.to_string()).into_response()
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Couldn't save the OIDC settings.",
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use alumnus_sync_protocol::ClientConfiguration;
    use reqwest::Client;
    use sqlx::postgres::PgPoolOptions;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    use crate::{cursor::CursorCodec, http, sync::SyncService};

    use super::*;

    #[tokio::test]
    async fn console_requires_a_key_and_rejects_invalid_identity_settings() {
        let client = Client::builder().no_proxy().build().unwrap();
        let pool = PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(200))
            .connect_lazy("postgres://postgres@127.0.0.1/alumnus")
            .unwrap();
        let app = Arc::new(AppState {
            password: password_auth::PasswordAuth::new(pool.clone()),
            sync: SyncService::new(pool, CursorCodec::new(&[42; 32], Uuid::new_v4()).unwrap()),
            identity: identity::Identity::new(client.clone(), None).await.unwrap(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let key = "key-for-the-local-admin-integration-test";
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("oidc.json");
        let routes = http::router(
            app,
            Some(Configuration {
                path: path.clone(),
                token: Sha256::digest(key).into(),
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let endpoint = format!("{base}/admin/settings");
        let configuration = identity::Settings {
            issuer: "https://identity.example.test".into(),
            client_id: "desktop".into(),
            api_audience: "desktop".into(),
            ..Default::default()
        };

        let login = client.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(login.status(), StatusCode::OK);
        assert_eq!(
            client
                .get(format!("{base}/admin/directory"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client.get(&endpoint).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .put(&endpoint)
                .json(&configuration)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .put(endpoint)
                .bearer_auth(key)
                .json(&configuration)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let public = client
            .get(format!("{base}/v1/config"))
            .send()
            .await
            .unwrap();
        assert_eq!(public.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(public.json::<ClientConfiguration>().await.is_err());
        assert!(!path.exists());
        server.abort();
    }

    #[sqlx::test]
    #[ignore = "requires a PostgreSQL DATABASE_URL"]
    async fn directory_lists_only_people_and_their_team_roles(pool: sqlx::PgPool) {
        use alumnus_sync_protocol::{PASSWORD_ISSUER, VaultRole};
        use serde_json::json;

        let client = Client::builder().no_proxy().build().unwrap();
        let app = Arc::new(AppState {
            password: password_auth::PasswordAuth::new(pool.clone()),
            sync: SyncService::new(pool, CursorCodec::new(&[42; 32], Uuid::new_v4()).unwrap()),
            identity: identity::Identity::new(client.clone(), None).await.unwrap(),
        });
        let key = "directory-test-administrator-key";
        let directory = tempfile::tempdir().unwrap();
        let routes = http::router(
            app.clone(),
            Some(Configuration::for_test(
                directory.path().join("oidc.json"),
                key,
            )),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/admin/directory", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let request = || client.get(&endpoint).bearer_auth(key);
        let empty = request()
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(empty, json!({"users":[],"teams":[],"memberships":[]}));

        let sync = &app.sync;
        let issuer = "https://login.example.test";
        let owner = sync.account(issuer, "alice").await.unwrap();
        let other = sync
            .account("https://old.example.test", "alice")
            .await
            .unwrap();
        let local = app
            .password
            .create(
                "bob".into(),
                Zeroizing::new("example-local-password".into()),
            )
            .await
            .unwrap();
        let member = sync
            .account(PASSWORD_ISSUER, &local.id.to_string())
            .await
            .unwrap();
        for stream in ["alumnus:personal-vault", "alumnus:personal-credentials"] {
            sync.account(stream, &owner.to_string()).await.unwrap();
        }
        let team = sync.create_team_vault(owner, "Platform").await.unwrap();
        let invite = sync
            .invite_to_vault(owner, team.id, VaultRole::Viewer)
            .await
            .unwrap();
        sync.join_vault(member, &invite.token).await.unwrap();
        sync.set_vault_archived(owner, team.id, true).await.unwrap();
        let response = request().send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let data = response.json::<serde_json::Value>().await.unwrap();
        let users = data["users"].as_array().unwrap();
        assert_eq!(users.len(), 3);
        assert!(users.contains(&json!({
            "id": owner.to_string(),
            "issuer": issuer,
            "subject": "alice",
            "local_username": null
        })));
        assert!(users.contains(&json!({
            "id": other.to_string(),
            "issuer": "https://old.example.test",
            "subject": "alice",
            "local_username": null
        })));
        assert!(users.contains(&json!({
            "id": member.to_string(),
            "issuer": PASSWORD_ISSUER,
            "subject": local.id,
            "local_username": "bob"
        })));
        assert_eq!(
            data["teams"],
            json!([{"id":team.id,"name":"Platform","archived":true}])
        );
        assert_eq!(
            data["memberships"],
            json!([
                {"user_id":owner.to_string(),"team_id":team.id,"role":"owner"},
                {"user_id":member.to_string(),"team_id":team.id,"role":"viewer"}
            ])
        );
        server.abort();
    }
}
