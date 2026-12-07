use alumnus_sync_protocol::ErrorCode;
use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, Request},
    http::request::Parts,
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;

use super::router::error;

pub(crate) struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|rejection| {
                error(
                    rejection.status(),
                    ErrorCode::InvalidRequest,
                    "Invalid request body",
                )
            })
    }
}

pub(crate) struct ApiParameter<T>(pub T);

impl<S: Send + Sync, T: FromRequestParts<S>> FromRequestParts<S> for ApiParameter<T> {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        T::from_request_parts(parts, state)
            .await
            .map(Self)
            .map_err(|rejection| {
                error(
                    rejection.into_response().status(),
                    ErrorCode::InvalidRequest,
                    "Invalid request parameters",
                )
            })
    }
}
