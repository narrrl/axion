//! Domain errors to Proton envelopes.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use psh_domain::Error;
use psh_wire::drive::ConflictDetails;
use psh_wire::{Code, ErrorBody};

/// An error response. Wraps a domain error or a protocol-level failure.
#[derive(Debug)]
pub enum ApiError {
    Domain(Error),
    /// The request itself is malformed: bad JSON, bad base64, missing header.
    BadRequest(String),
    /// `x-pm-appversion` is missing or malformed.
    InvalidApp,
    /// No route for this method and path.
    NotImplemented,
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        Self::Domain(error)
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    fn parts(&self) -> (StatusCode, Code, String) {
        use StatusCode as S;
        match self {
            ApiError::Domain(error) => match error {
                Error::InvalidCredentials => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::INCORRECT_LOGIN_CREDENTIALS,
                    "Incorrect login credentials. Please try again.".into(),
                ),
                Error::Unauthorized => (
                    S::UNAUTHORIZED,
                    Code::UNAUTHORIZED,
                    "Invalid access token".into(),
                ),
                Error::InsufficientScope(scope) => (
                    S::FORBIDDEN,
                    Code::INSUFFICIENT_SCOPE,
                    format!("Access token does not have the {scope} scope"),
                ),
                Error::InvalidRefreshToken => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::INVALID_REFRESH_TOKEN,
                    "Invalid refresh token".into(),
                ),
                Error::AccountDisabled => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::ACCOUNT_DISABLED,
                    "This account is disabled".into(),
                ),
                Error::NotFound(what) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::DOES_NOT_EXIST,
                    format!("The {what} does not exist"),
                ),
                Error::AlreadyExists(what) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::ALREADY_EXISTS,
                    format!("{what} already exists"),
                ),
                Error::NameConflict(_) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::ALREADY_EXISTS,
                    "A file or folder with that name already exists".into(),
                ),
                Error::DraftExists(_) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::ALREADY_EXISTS,
                    "A draft revision already exists for this file".into(),
                ),
                Error::PermissionDenied(message) => {
                    (S::FORBIDDEN, Code::NOT_ENOUGH_PERMISSIONS, message.clone())
                }
                Error::QuotaExceeded => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::INSUFFICIENT_QUOTA,
                    "Not enough storage space".into(),
                ),
                Error::StaleState(message) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::INVALID_REQUIREMENTS,
                    message.clone(),
                ),
                Error::MissingRelatedPhotos(_) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::INVALID_REQUIREMENTS,
                    "All main photos have to be sent with related photos".into(),
                ),
                Error::AlbumHoldsOwnPhotos(_) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::ALBUM_CONTAINS_PHOTOS_NOT_IN_TIMELINE,
                    "The album contains photos that are not in the timeline".into(),
                ),
                Error::IncompatibleState(message) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::INCOMPATIBLE_STATE,
                    message.clone(),
                ),
                Error::ShareNotEmpty(message) => (
                    S::UNPROCESSABLE_ENTITY,
                    Code::SHARE_NOT_EMPTY,
                    message.clone(),
                ),
                Error::InvalidValue(message) => {
                    (S::BAD_REQUEST, Code::INVALID_VALUE, message.clone())
                }
                Error::TooManyAttempts { .. } => (
                    S::TOO_MANY_REQUESTS,
                    Code::TOO_MANY_REQUESTS,
                    "Too many attempts. Please try again later.".into(),
                ),
                Error::Internal(_) => (
                    S::INTERNAL_SERVER_ERROR,
                    Code::INTERNAL,
                    "Internal server error".into(),
                ),
            },
            ApiError::BadRequest(message) => (S::BAD_REQUEST, Code::INVALID_VALUE, message.clone()),
            ApiError::InvalidApp => (
                S::BAD_REQUEST,
                Code::INVALID_APP,
                "Missing or invalid x-pm-appversion header".into(),
            ),
            ApiError::NotImplemented => (
                S::NOT_FOUND,
                Code::NOT_FOUND,
                "This endpoint is not implemented by proton-drive-selfhosted".into(),
            ),
        }
    }
    fn details(&self) -> Option<serde_json::Value> {
        match self {
            ApiError::Domain(Error::NameConflict(conflict) | Error::DraftExists(conflict)) => {
                serde_json::to_value(ConflictDetails {
                    conflict_link_id: conflict.link_id.to_string(),
                    conflict_revision_id: conflict.active_revision.as_ref().map(|r| r.to_string()),
                    conflict_draft_revision_id: conflict
                        .draft_revision
                        .as_ref()
                        .map(|r| r.to_string()),
                    conflict_draft_client_uid: conflict.draft_client_uid.clone(),
                })
                .ok()
            }
            ApiError::Domain(Error::MissingRelatedPhotos(missing)) => Some(serde_json::json!({
                "Missing": missing.iter().map(ToString::to_string).collect::<Vec<_>>(),
            })),
            // SDK `photos_only_in_album` (C# `DeleteAlbumFailureDetails`).
            ApiError::Domain(Error::AlbumHoldsOwnPhotos(photos)) => Some(serde_json::json!({
                "ChildLinkIDs": photos.iter().map(ToString::to_string).collect::<Vec<_>>(),
            })),
            _ => None,
        }
    }

    /// The HTTP status and the envelope, logging internal failures.
    pub fn into_parts(self) -> (StatusCode, ErrorBody) {
        if let ApiError::Domain(Error::Internal(source)) = &self {
            tracing::error!(error = %source, "request failed");
        }
        let (status, code, error) = self.parts();
        let details = self.details();
        (
            status,
            ErrorBody {
                code,
                error,
                details,
            },
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let retry_after = match &self {
            ApiError::Domain(Error::TooManyAttempts { retry_after }) => Some(*retry_after),
            _ => None,
        };
        let (status, body) = self.into_parts();
        let code = body.code;
        let mut response = (status, Json(body)).into_response();
        if let Some(delay) = retry_after
            && let Ok(value) = axum::http::HeaderValue::from_str(&delay.as_secs().to_string())
        {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, value);
        }
        // Lets the request log record the Proton code next to the status.
        response.extensions_mut().insert(code);
        response
    }
}
