mod admin;
mod auth;
mod cursor;
mod http;
mod identity;
mod password_auth;
mod rate_limit;
mod sync;

use std::{
    env,
    error::Error,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use cursor::CursorCodec;
use sqlx::postgres::PgPoolOptions;
use sync::SyncService;
use tokio::{net::TcpListener, signal, time};
use uuid::Uuid;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        println!("alumnus-server {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let filter = tracing_subscriber::EnvFilter::builder()
        .with_default_directive(tracing::Level::INFO.into())
        .from_env()?;
    tracing_subscriber::fmt().with_env_filter(filter).init();
    let cursor_secret = STANDARD.decode(env::var("ALUMNUS_CURSOR_SECRET")?)?;
    if cursor_secret.len() < 32 {
        return Err(
            "ALUMNUS_CURSOR_SECRET must contain at least 32 base64-encoded random bytes".into(),
        );
    }
    let generation: Uuid = env::var("ALUMNUS_SYNC_GENERATION")?.parse()?;
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(5))
        .connect(&env::var("DATABASE_URL")?)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    let sync = SyncService::new(pool.clone(), CursorCodec::new(&cursor_secret, generation)?);
    let sync = configure_team_keys(sync)?;
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--rotate-team-credentials")
    {
        let changed = sync.rotate_team_credentials().await?;
        println!("Re-encrypted {changed} Team credential records");
        return Ok(());
    }
    let path = admin::Configuration::data_path();
    let settings = identity::Settings::load(&path)?;
    let admin = admin::Configuration::from_env(path)?;
    let client = identity::http_client().build()?;
    let identity = identity::Identity::new(client, settings).await?;

    let password = password_auth::PasswordAuth::new(pool.clone());
    if identity.active().await.is_none() && admin.is_none() && !password.available().await? {
        return Err(
            "Configure OIDC or enable the administration console to create a local user".into(),
        );
    }
    let state = Arc::new(http::AppState {
        password,
        sync,
        identity,
    });

    let listener = TcpListener::bind(
        env::var("ALUMNUS_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".to_owned()),
    )
    .await?;
    tracing::info!(address = %listener.local_addr()?, "Sync server listening");
    let maintenance = tokio::spawn(maintain(Arc::clone(&state)));
    let trusted_proxy = env::var("ALUMNUS_TRUSTED_PROXY_IP")
        .ok()
        .filter(|addr| !addr.is_empty())
        .map(|addr| addr.parse::<IpAddr>())
        .transpose()?;
    let router = http::router_with_proxy(state, admin, trusted_proxy.map(|ip| ip.to_canonical()));
    let result = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await;
    maintenance.abort();
    Ok(result?)
}

async fn maintain(state: Arc<http::AppState>) {
    let mut keys = time::interval(Duration::from_secs(120));
    let mut retention = time::interval(Duration::from_secs(300));
    keys.tick().await;
    loop {
        tokio::select! {
            _ = keys.tick() => if let Some(identity) = state.identity.active().await
                && let Err(error) = identity.verifier.refresh().await
            {
                tracing::warn!(%error, "Could not refresh the identity provider's signing keys");
            },
            _ = retention.tick() => {
                if let Err(error) = state.sync.prune_expired().await {
                    tracing::warn!(kind = error.kind(), database_code = ?error.database_code(), "Could not prune expired sync history");
                }
                if let Err(error) = state.sync.prune_invitations().await {
                    tracing::warn!(kind = error.kind(), database_code = ?error.database_code(), "Could not prune expired vault invitations");
                }
                if state.password.prune().await.is_err() {
                    tracing::warn!("Could not prune expired local sign-in sessions");
                }
            }
        }
    }
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut terminate) = signal::unix::signal(signal::unix::SignalKind::terminate()) {
        tokio::select! {
            _ = signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
        return;
    }
    let _ = signal::ctrl_c().await;
}

fn optional_secret(name: &str) -> Result<zeroize::Zeroizing<String>, env::VarError> {
    match env::var(name) {
        Ok(value) => Ok(zeroize::Zeroizing::new(value)),
        Err(env::VarError::NotPresent) => Ok(Default::default()),
        Err(error) => Err(error),
    }
}

fn configure_team_keys(mut sync: SyncService) -> Result<SyncService, Box<dyn Error>> {
    let active = optional_secret("ALUMNUS_TEAM_CREDENTIAL_KEY")?;
    let previous = optional_secret("ALUMNUS_TEAM_CREDENTIAL_PREVIOUS_KEYS")?;
    if active.is_empty() && !previous.is_empty() {
        return Err("Previous Team keys require ALUMNUS_TEAM_CREDENTIAL_KEY".into());
    }
    if !active.is_empty() {
        for encoded in std::iter::once(active.as_str()).chain(previous.split_terminator(',')) {
            let decoded = zeroize::Zeroizing::new(
                STANDARD
                    .decode(encoded.trim())
                    .map_err(|_| "Invalid Team credential key encoding")?,
            );
            if decoded.len() != 32 {
                return Err(
                    "Each Team credential key must contain 32 base64-encoded random bytes".into(),
                );
            }
            sync = sync.with_team_credential_key(&decoded)?;
        }
    }
    Ok(sync)
}
