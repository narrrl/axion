//! Request extractors: JSON bodies, client identity, and the session.

use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use psh_domain::services::auth::{AuthContext, ClientInfo};
use psh_domain::services::public_links::VisitorContext;
use serde::de::DeserializeOwned;

use crate::error::ApiError;
use crate::observe::SessionSlot;
use crate::state::AppState;

pub const UID_HEADER: &str = "x-pm-uid";
pub const APP_VERSION_HEADER: &str = "x-pm-appversion";

/// A JSON body whose rejections are Proton envelopes.
#[derive(Debug)]
pub struct WireJson<T>(pub T);

impl<S, T> FromRequest<S> for WireJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        axum::Json::<T>::from_request(req, state)
            .await
            .map(|axum::Json(value)| Self(value))
            .map_err(|rejection| ApiError::BadRequest(rejection.body_text()))
    }
}

/// `x-pm-appversion`, `User-Agent` and the client's address.
#[derive(Debug, Clone)]
pub struct Client(pub ClientInfo);

impl FromRequestParts<AppState> for Client {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(ClientInfo {
            app_version: app_version(&parts.headers).ok_or(ApiError::InvalidApp)?,
            user_agent: header(&parts.headers, "user-agent").map(str::to_owned),
            address: state.proxies.of(parts),
        }))
    }
}

/// The client's address, as [`TrustedProxies`](crate::TrustedProxies)
/// determines it. `None` only when the server runs without connection info
/// (in-process tests).
#[derive(Debug, Clone, Copy)]
pub struct ClientAddress(pub Option<std::net::IpAddr>);

impl FromRequestParts<AppState> for ClientAddress {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(state.proxies.of(parts)))
    }
}

/// The authenticated session: `x-pm-uid` plus `Authorization: Bearer`.
#[derive(Debug, Clone)]
pub struct Authed(pub AuthContext);

impl FromRequestParts<AppState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let uid = header(&parts.headers, UID_HEADER).ok_or(psh_domain::Error::Unauthorized)?;
        let token = header(&parts.headers, "authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or(psh_domain::Error::Unauthorized)?;
        let ctx = state.auth.authenticate_request(uid, token.trim()).await?;
        // For the request log; never the token.
        if let Some(slot) = parts.extensions.get::<SessionSlot>() {
            let _ = slot.0.set(ctx.uid().to_string());
        }
        Ok(Self(ctx))
    }
}

/// A public link's visitor: `x-pm-uid` plus `Authorization: Bearer` of a
/// session `urls/{token}/auth` opened.
#[derive(Debug, Clone)]
pub struct Visitor(pub VisitorContext);

impl FromRequestParts<AppState> for Visitor {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let uid = header(&parts.headers, UID_HEADER).ok_or(psh_domain::Error::Unauthorized)?;
        let token = header(&parts.headers, "authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or(psh_domain::Error::Unauthorized)?;
        let visitor = state
            .public_links
            .authenticate_request(uid, token.trim())
            .await?;
        if let Some(slot) = parts.extensions.get::<SessionSlot>() {
            let _ = slot.0.set(visitor.session.uid.to_string());
        }
        Ok(Self(visitor))
    }
}

/// `x-pm-uid` alone, for `auth/v4/refresh`.
#[derive(Debug, Clone)]
pub struct SessionUidHeader(pub String);

impl<S: Send + Sync> FromRequestParts<S> for SessionUidHeader {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        header(&parts.headers, UID_HEADER)
            .map(|uid| Self(uid.to_owned()))
            .ok_or(ApiError::Domain(psh_domain::Error::InvalidRefreshToken))
    }
}

pub fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// `x-pm-appversion` if it has Proton's `<client>@<version>` shape.
pub fn app_version(headers: &HeaderMap) -> Option<String> {
    let value = header(headers, APP_VERSION_HEADER)?;
    let (name, version) = value.split_once('@')?;
    let plausible = !name.is_empty()
        && !version.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_graphic());
    plausible.then(|| value.to_owned())
}

/// Decode a base64 request field.
pub fn base64_field(name: &str, value: &str) -> Result<Vec<u8>, ApiError> {
    BASE64
        .decode(value.trim())
        .map_err(|_| ApiError::BadRequest(format!("{name} is not valid base64")))
}
