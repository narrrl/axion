//! Block storage: the `BareURL`s clients upload payloads to and download
//! them from.
//!
//! These requests carry a `pm-storage-token` instead of a session, and no
//! `x-pm-appversion`, so they sit outside the API's app-version gate. The
//! token is a grant from `POST blocks` or a revision listing, bound to one
//! block and one operation.
//!
//! Status codes matter to clients here: an expired or unknown block must be
//! HTTP 404 (code 2501), which makes the SDK fetch a fresh grant and retry.

use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use psh_domain::ids::BlockId;
use psh_domain::services::files::MAX_BLOCK_SIZE;
use psh_wire::envelope::Empty;
use psh_wire::{Code, Ok};

use crate::error::ApiError;
use crate::state::AppState;

const TOKEN_HEADER: &str = "pm-storage-token";
/// Room for the multipart framing around the largest block.
const MULTIPART_OVERHEAD: usize = 64 * 1024;
const STORAGE_PATH: &str = "storage/blocks/";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/storage/blocks/{block}", post(upload).get(download))
        .layer(DefaultBodyLimit::max(
            usize::try_from(MAX_BLOCK_SIZE).unwrap_or(usize::MAX) + MULTIPART_OVERHEAD,
        ))
}

/// The absolute URL of `block`'s payload.
pub(crate) fn block_url(state: &AppState, headers: &HeaderMap, block: &BlockId) -> String {
    format!("{}/{STORAGE_PATH}{block}", public_base(state, headers))
}

/// `scheme://host` of this server as clients reach it: the configured
/// public URL, or else as the request addressed it.
pub(crate) fn public_base(state: &AppState, headers: &HeaderMap) -> String {
    match &state.public_url {
        Some(base) => base.trim_end_matches('/').to_owned(),
        None => request_base(headers),
    }
}

/// `scheme://host` as the client addressed this server.
fn request_base(headers: &HeaderMap) -> String {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let scheme = header("x-forwarded-proto").unwrap_or("http");
    let host = header("x-forwarded-host")
        .or_else(|| header(header::HOST.as_str()))
        .unwrap_or("localhost");
    format!("{scheme}://{host}")
}

fn token(headers: &HeaderMap) -> Result<&str, ApiError> {
    headers
        .get(TOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| ApiError::BadRequest(format!("missing {TOKEN_HEADER} header")))
}

/// The `Block` part of an upload.
async fn block_part(mut multipart: Multipart) -> Result<Bytes, ApiError> {
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::BadRequest(e.body_text()))?
    {
        if field.name() == Some("Block") {
            return field
                .bytes()
                .await
                .map_err(|e| ApiError::BadRequest(e.body_text()));
        }
    }
    Err(ApiError::BadRequest("missing Block part".into()))
}

/// An error as the storage host reports it: "does not exist" is HTTP 404.
fn storage_error(error: ApiError) -> Response {
    let (mut status, body) = error.into_parts();
    if body.code == Code::DOES_NOT_EXIST {
        status = StatusCode::NOT_FOUND;
    }
    let code = body.code;
    let mut response = (status, Json(body)).into_response();
    response.extensions_mut().insert(code);
    response
}

async fn upload(
    State(state): State<AppState>,
    Path(block): Path<String>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    let result = async {
        let token = token(&headers)?;
        let data = block_part(multipart).await?;
        state
            .files
            .upload(&BlockId::new(block), token, data)
            .await
            .map_err(ApiError::Domain)
    }
    .await;
    match result {
        Result::Ok(()) => Json(Ok::new(Empty {})).into_response(),
        Err(error) => storage_error(error),
    }
}

async fn download(
    State(state): State<AppState>,
    Path(block): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let token = token(&headers)?;
        state
            .files
            .download(&BlockId::new(block), token)
            .await
            .map_err(ApiError::Domain)
    }
    .await;
    match result {
        Result::Ok(data) => {
            ([(header::CONTENT_TYPE, "application/octet-stream")], data).into_response()
        }
        Err(error) => storage_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_base_honours_proxy_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "internal:8080".parse().unwrap());
        assert_eq!(request_base(&headers), "http://internal:8080");
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        headers.insert(
            "x-forwarded-host",
            "drive.example.org, proxy".parse().unwrap(),
        );
        assert_eq!(request_base(&headers), "https://drive.example.org");
    }
}
