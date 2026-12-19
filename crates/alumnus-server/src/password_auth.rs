use std::sync::Arc;

use alumnus_sync_protocol::{ErrorCode, PASSWORD_ISSUER, PasswordTokens};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::Semaphore;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{auth::Principal, http};

const ACCESS_PREFIX: &str = "alumnus_access_";
const REFRESH_PREFIX: &str = "alumnus_refresh_";
const ACCESS_SECONDS: u64 = 900;
// Valid Argon2id parameters and a deliberately unusable password digest.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$YWx1bW51cy1kdW1teS1zYWx0$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

pub struct PasswordAuth {
    pool: PgPool,
    login_hashes: Arc<Semaphore>,
    admin_hashes: Arc<Semaphore>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub disabled: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("The username or password is invalid.")]
    Unauthorized,
    #[error("Use 1–64 letters, digits, dots, underscores, or hyphens for the username.")]
    Username,
    #[error("Use a password between 12 and 128 characters.")]
    Password,
    #[error("This username already exists.")]
    Duplicate,
    #[error("This user no longer exists.")]
    Missing,
    #[error("Sign-in is busy. Try again shortly.")]
    Busy,
    #[error("Local sign-in is temporarily unavailable.")]
    Hash,
    #[error("Local sign-in is temporarily unavailable.")]
    Database(#[from] sqlx::Error),
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, ErrorCode::Unauthorized),
            Self::Username | Self::Password => {
                (StatusCode::UNPROCESSABLE_ENTITY, ErrorCode::InvalidRequest)
            }
            Self::Duplicate => (StatusCode::CONFLICT, ErrorCode::Conflict),
            Self::Missing => (StatusCode::NOT_FOUND, ErrorCode::InvalidRequest),
            Self::Busy => (StatusCode::TOO_MANY_REQUESTS, ErrorCode::Unavailable),
            Self::Hash => {
                tracing::error!("Password hashing failed");
                (StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Unavailable)
            }
            Self::Database(error) => {
                tracing::error!(database_code = ?error.as_database_error().and_then(|e| e.code()), "Local authentication database request failed");
                (StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Unavailable)
            }
        };
        http::error(status, code, &self.to_string())
    }
}

impl PasswordAuth {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            login_hashes: Arc::new(Semaphore::new(4)),
            admin_hashes: Arc::new(Semaphore::new(1)),
        }
    }

    pub async fn available(&self) -> Result<bool, Error> {
        Ok(
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM local_users WHERE NOT disabled)")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn users(&self) -> Result<Vec<User>, Error> {
        Ok(sqlx::query_as::<_, User>(
            "SELECT id, username, disabled FROM local_users ORDER BY username",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn create(&self, name: String, password: Zeroizing<String>) -> Result<User, Error> {
        let username = username(&name)?;
        let password_hash = self.hash_password(password).await?;
        let id = Uuid::new_v4();
        let created = sqlx::query(
            "INSERT INTO local_users (id, username, password_hash) VALUES ($1, $2, $3)
             ON CONFLICT (username) DO NOTHING",
        )
        .bind(id)
        .bind(&username)
        .bind(password_hash)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if created == 0 {
            return Err(Error::Duplicate);
        }
        Ok(User {
            id,
            username,
            disabled: false,
        })
    }

    pub async fn reset(&self, id: Uuid, password: Zeroizing<String>) -> Result<(), Error> {
        let hash = self.hash_password(password).await?;
        let mut tx = self.pool.begin().await?;
        if sqlx::query("UPDATE local_users SET password_hash = $2, failures = 0 WHERE id = $1")
            .bind(id)
            .bind(hash)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 0
        {
            return Err(Error::Missing);
        }
        sqlx::query("DELETE FROM local_sessions WHERE user_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_disabled(&self, id: Uuid, disabled: bool) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if sqlx::query("UPDATE local_users SET disabled = $2 WHERE id = $1")
            .bind(id)
            .bind(disabled)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 0
        {
            return Err(Error::Missing);
        }
        if disabled {
            sqlx::query("DELETE FROM local_sessions WHERE user_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn login(
        &self,
        name: String,
        password: Zeroizing<String>,
    ) -> Result<PasswordTokens<Zeroizing<String>>, Error> {
        let username = username(&name).map_err(|_| Error::Unauthorized)?;
        if password.chars().count() > 128 {
            return Err(Error::Unauthorized);
        }
        let user = sqlx::query_as::<_, (Uuid, String, bool)>(
            "SELECT id, password_hash, NOT disabled AND (failures < 8 OR failures_until <= clock_timestamp())
             FROM local_users WHERE username = $1",
        )
        .bind(&username)
        .fetch_optional(&self.pool)
        .await?;
        let eligible = user.filter(|(_, _, allowed)| *allowed);
        let hash = eligible.as_ref().map(|(_, hash, _)| hash.clone());
        let permit = self
            .login_hashes
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Busy)?;
        let matched = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let hash = hash.as_deref().unwrap_or(DUMMY_HASH);
            let hash = PasswordHash::new(hash).map_err(|_| Error::Hash)?;
            Ok::<_, Error>(
                Argon2::default()
                    .verify_password(password.as_bytes(), &hash)
                    .is_ok(),
            )
        })
        .await
        .map_err(|_| Error::Hash)??;

        let (id, hash, _) = eligible.ok_or(Error::Unauthorized)?;
        let mut tx = self.pool.begin().await?;
        let still_allowed = sqlx::query_scalar::<_, bool>(
            "SELECT NOT disabled AND password_hash = $2 AND (failures < 8 OR failures_until <= clock_timestamp())
             FROM local_users WHERE id = $1 FOR UPDATE",
        ).bind(id).bind(hash).fetch_optional(&mut *tx).await?;
        if still_allowed != Some(true) {
            return Err(Error::Unauthorized);
        }
        if !matched {
            sqlx::query(
                "UPDATE local_users SET
                   failures = CASE WHEN failures_until > clock_timestamp() THEN failures + 1 ELSE 1 END,
                   failures_until = GREATEST(failures_until, clock_timestamp() + interval '5 minutes')
                 WHERE id = $1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Err(Error::Unauthorized);
        }
        sqlx::query("UPDATE local_users SET failures = 0 WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM local_sessions WHERE user_id = $1 AND
             (refresh_until <= clock_timestamp() OR refresh_hash IN (
               SELECT refresh_hash FROM local_sessions WHERE user_id = $1
               AND refresh_until > clock_timestamp()
               ORDER BY refresh_until DESC, refresh_hash OFFSET 31
             ))",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        let pair = SessionTokens::new();
        sqlx::query(
            "INSERT INTO local_sessions (refresh_hash, access_hash, user_id, access_until, refresh_until)
             VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4), clock_timestamp() + interval '30 days')",
        )
        .bind(digest_token(&pair.refresh))
        .bind(digest_token(&pair.access))
        .bind(id)
        .bind(ACCESS_SECONDS as f64)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(pair.response(id, username))
    }

    pub fn is_local(token: &str) -> bool {
        token.starts_with(ACCESS_PREFIX)
    }

    pub async fn verify(&self, token: &str) -> Result<Option<Principal>, Error> {
        let Some(hash) = token_hash(token, ACCESS_PREFIX) else {
            return Ok(None);
        };
        let id = sqlx::query_scalar::<_, Uuid>(
            "SELECT user_id FROM local_sessions WHERE access_hash = $1 AND access_until > clock_timestamp() AND refresh_until > clock_timestamp()",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(id.map(|id| Principal {
            issuer: PASSWORD_ISSUER.into(),
            subject: id.to_string(),
        }))
    }

    pub async fn refresh(&self, refresh: &str) -> Result<PasswordTokens<Zeroizing<String>>, Error> {
        let hash = token_hash(refresh, REFRESH_PREFIX).ok_or(Error::Unauthorized)?;
        let pair = SessionTokens::new();
        let mut tx = self.pool.begin().await?;
        let rotated = sqlx::query_as::<_, (i64, Uuid, String)>(
            "UPDATE local_sessions AS s SET access_hash = $2,
                access_until = clock_timestamp() + make_interval(secs => $3), refresh_hash = $4
             FROM local_users AS users WHERE s.refresh_hash = $1 AND s.user_id = users.id AND NOT users.disabled
               AND s.refresh_until > clock_timestamp() RETURNING s.session_id, users.id, users.username",
        )
        .bind(&hash)
        .bind(digest_token(&pair.access))
        .bind(ACCESS_SECONDS as f64)
        .bind(digest_token(&pair.refresh))
        .fetch_optional(&mut *tx)
        .await?;
        let Some((session, subject, username)) = rotated else {
            // A separate READ COMMITTED statement sees the winner of a concurrent rotation.
            sqlx::query(
                "DELETE FROM local_sessions WHERE session_id =
                (SELECT session_id FROM spent_refresh_tokens WHERE refresh_hash = $1)",
            )
            .bind(hash)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Err(Error::Unauthorized);
        };
        sqlx::query("INSERT INTO spent_refresh_tokens (refresh_hash, session_id) VALUES ($1, $2)")
            .bind(hash)
            .bind(session)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(pair.response(subject, username))
    }

    pub async fn revoke(&self, refresh: &str) -> Result<(), Error> {
        if let Some(hash) = token_hash(refresh, REFRESH_PREFIX) {
            sqlx::query("DELETE FROM local_sessions WHERE refresh_hash = $1")
                .bind(hash)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    pub async fn prune(&self) -> Result<(), Error> {
        sqlx::query("DELETE FROM local_sessions WHERE refresh_until <= clock_timestamp()")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn hash_password(&self, password: Zeroizing<String>) -> Result<String, Error> {
        if !(12..=128).contains(&password.chars().count()) {
            return Err(Error::Password);
        }
        let permit = self
            .admin_hashes
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Busy)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            hash_password(password.as_bytes())
        })
        .await
        .map_err(|_| Error::Hash)?
    }
}

fn hash_password(password: &[u8]) -> Result<String, Error> {
    Argon2::default()
        .hash_password(password)
        .map(|hash| hash.to_string())
        .map_err(|_| Error::Hash)
}

fn username(name: &str) -> Result<String, Error> {
    let name = name.trim();
    if (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        Ok(name.to_ascii_lowercase())
    } else {
        Err(Error::Username)
    }
}

struct SessionTokens {
    access: Zeroizing<String>,
    refresh: Zeroizing<String>,
}

impl SessionTokens {
    fn new() -> Self {
        Self {
            access: token(ACCESS_PREFIX),
            refresh: token(REFRESH_PREFIX),
        }
    }

    fn response(self, subject: Uuid, username: String) -> PasswordTokens<Zeroizing<String>> {
        PasswordTokens {
            subject,
            username,
            access_token: self.access,
            refresh_token: Some(self.refresh),
            expires_in: ACCESS_SECONDS,
        }
    }
}

fn digest_token(value: &str) -> Vec<u8> {
    Sha256::digest(value.as_bytes()).to_vec()
}

fn token(prefix: &str) -> Zeroizing<String> {
    Zeroizing::new(format!(
        "{prefix}{}",
        URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
    ))
}

fn token_hash(token: &str, prefix: &str) -> Option<Vec<u8>> {
    let secret = token.strip_prefix(prefix)?;
    (secret.len() == 43
        && secret
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)))
    .then(|| digest_token(token))
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn replay_revokes_only_the_rotated_session_even_on_concurrent_refresh(pool: PgPool) {
    let auth = PasswordAuth::new(pool);
    let password = || Zeroizing::new("fixture-passphrase-one".to_owned());
    auth.create("alice".into(), password()).await.unwrap();
    let login = || auth.login("alice".into(), password());
    let first = login().await.unwrap();
    let other = login().await.unwrap();
    let original = first.refresh_token.unwrap();
    let next = auth.refresh(&original).await.unwrap();
    let latest = auth.refresh(&next.refresh_token.unwrap()).await.unwrap();
    assert!(matches!(
        auth.refresh(&original).await,
        Err(Error::Unauthorized)
    ));
    assert!(auth.verify(&latest.access_token).await.unwrap().is_none());
    assert!(matches!(
        auth.refresh(&latest.refresh_token.unwrap()).await,
        Err(Error::Unauthorized)
    ));
    assert!(auth.verify(&other.access_token).await.unwrap().is_some());

    let secret = other.refresh_token.unwrap();
    let (a, b) = tokio::join!(auth.refresh(&secret), auth.refresh(&secret));
    assert_ne!(a.is_ok(), b.is_ok());
    let winner = a.or(b).unwrap();
    assert!(auth.verify(&winner.access_token).await.unwrap().is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM spent_refresh_tokens")
            .fetch_one(&auth.pool)
            .await
            .unwrap(),
        0
    );
}
