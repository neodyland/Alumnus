use super::*;
use crate::{auth::JwtVerifier, cursor::CursorCodec};
use alumnus_client_core::{
    private_vault::PrivateVault,
    replica::{Account, Replica, Resolution},
    store::Store,
    sync_api::SyncApi,
};
use alumnus_sync_protocol::{
    Document, EnvironmentVariable, Mutation, ProxyKind, ProxySettings, TerminalEncoding,
    TerminalSettings, TerminalTheme, VaultRole,
};
use axum::body::Body;
use axum_server::{Handle, tls_rustls::RustlsConfig};
use jsonwebtoken::{
    Algorithm, EncodingKey, Header, encode, get_current_timestamp,
    jwk::{Jwk, JwkSet},
};
use rsa::{PrivateKey, pkcs1::EncodeRsaPrivateKey as _};
use serde_json::json;
use sqlx::PgPool;
use std::{
    net::{Ipv4Addr, SocketAddr, TcpListener as StdListener},
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::{net::TcpListener, sync::Notify, task::JoinHandle};

mod authentication;
mod fixture;
mod interface_theme;
mod personal_vault;
mod replicas;
mod team_credentials;
mod team_vaults;

use fixture::*;
