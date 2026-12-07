use crate::{Account, Tokens, https};
pub use alumnus_sync_protocol::ClientConfiguration as Settings;
use axum::{
    Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use openidconnect::{
    AccessTokenHash, AuthType, AuthorizationCode, ClientId, CsrfToken, EndpointMaybeSet,
    EndpointNotSet, EndpointSet, HttpRequest, HttpResponse, IssuerUrl, Nonce, OAuth2TokenResponse,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RefreshToken, RequestTokenError, Scope,
    StandardErrorResponse, TokenResponse,
    core::{
        CoreAuthenticationFlow, CoreClient, CoreErrorResponseType, CoreIdToken, CoreIdTokenClaims,
        CoreIdTokenVerifier, CoreProviderMetadata, CoreTokenResponse,
    },
};
use reqwest::{Client, Url};
use serde::Deserialize;
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
use subtle::ConstantTimeEq as _;
use tokio::{
    net::TcpListener,
    sync::{Mutex, oneshot},
    time,
};
use zeroize::Zeroizing;
#[cfg(test)]
mod tests;

mod flow;

pub use flow::*;
