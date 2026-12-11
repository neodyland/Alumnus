use alumnus_sync_protocol::{
    ApiError, CreateVault, EntityKind, ErrorCode, InviteToVault, Operation, PasswordLogin,
    PasswordRefresh, PasswordTokens, SetVaultArchive, SignInConfiguration,
    TeamCredentialEditRecord, TeamCredentialRecord, TeamCredentialUpdate, TeamVault,
    VaultInvitation, VaultMember,
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde::Deserialize;
use std::{
    net::IpAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;
#[cfg(test)]
mod tests;
use crate::{
    admin,
    auth::Principal,
    identity::Identity,
    password_auth::{self, PasswordAuth},
    rate_limit::{self, RateLimit},
    sync::{Error, SyncService},
};

pub(crate) mod extract;
mod router;

pub use router::*;
