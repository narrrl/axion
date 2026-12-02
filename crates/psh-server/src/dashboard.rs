//! Operator data, account actions and assets on the loopback metrics
//! listener.
//!
//! Traffic and counters are open to anyone who reaches the loopback
//! listener. Account routes (`/admin/accounts…`) also need the operator
//! token from `psh admin token` as `Authorization: Bearer …`; see
//! [`crate::admin_token`].

use std::path::PathBuf;
use std::sync::Arc;
use std::{net::IpAddr, time::Instant};

use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use psh_api::{Faults, Metrics, metrics::Traffic};
use psh_domain::services::admin::AdminService;
use psh_domain::services::diagnostics::DiagnosticsService;
use psh_domain::time::{Clock, SystemClock};
use serde::{Deserialize, Serialize};

use crate::admin_token::{self, Check};

#[derive(Clone)]
pub(crate) struct Dashboard {
    pub metrics: Metrics,
    pub diagnostics: DiagnosticsService,
    pub admin: AdminService,
    pub faults: Faults,
    pub started: Instant,
    /// The operator token's hash file.
    pub token: Arc<PathBuf>,
}

pub(crate) fn routes(dashboard: Dashboard) -> Router {
    let accounts = Router::new()
        .route("/admin/accounts", get(accounts))
        .route("/admin/accounts/{username}/quota", put(set_quota))
        .route("/admin/accounts/{username}/disabled", put(set_disabled))
        .route("/admin/accounts/{username}/sign-out", post(sign_out))
        .layer(middleware::from_fn_with_state(
            dashboard.clone(),
            require_token,
        ));
    Router::new()
        .route(
            "/admin/",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    include_str!("../web/admin.html"),
                )
            }),
        )
        .route(
            "/admin/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/admin.css"),
                )
            }),
        )
        .route(
            "/admin/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/admin.js"),
                )
            }),
        )
        .route(
            "/admin/drive.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../web/drive.svg"),
                )
            }),
        )
        .route("/admin/traffic", get(traffic))
        .route("/admin/diagnostics", get(diagnostics_snapshot))
        .merge(accounts)
        .layer(middleware::from_fn(local_dashboard))
        .with_state(dashboard)
}

async fn require_token(State(state): State<Dashboard>, request: Request, next: Next) -> Response {
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim);
    match admin_token::check(&state.token, presented) {
        Check::Valid => next.run(request).await,
        Check::Invalid => {
            tracing::warn!("dashboard account action with a wrong operator token");
            (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Bearer")],
                "The operator token is wrong or was replaced.",
            )
                .into_response()
        }
        Check::NotIssued => (
            StatusCode::FORBIDDEN,
            "Account actions are off. Run `psh admin token` to turn them on.",
        )
            .into_response(),
    }
}

// Reject DNS rebinding to loopback. The listener also refuses non-loopback binds.
async fn local_dashboard(request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let host = request
        .uri()
        .authority()
        .cloned()
        .or_else(|| host.and_then(|host| host.parse::<axum::http::uri::Authority>().ok()));
    let local = host.is_some_and(|authority| {
        let host = authority.host();
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    let other_origin = request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none");
    if !local || other_origin {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().extend([
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
        (
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ),
        (
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(concat!(
                "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; ",
                "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
            )),
        ),
    ]);
    response
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TrafficResponse {
    version: &'static str,
    uptime_seconds: f64,
    faults_active: bool,
    #[serde(flatten)]
    traffic: Traffic,
}

async fn traffic(State(state): State<Dashboard>) -> Json<TrafficResponse> {
    Json(TrafficResponse {
        version: env!("CARGO_PKG_VERSION"),
        uptime_seconds: state.started.elapsed().as_secs_f64(),
        faults_active: state.faults.is_active(),
        traffic: state.metrics.snapshot(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticsResponse {
    version: &'static str,
    sampled_at: i64,
    database: String,
    schema_version: i64,
    counters: std::collections::BTreeMap<String, i64>,
}

async fn diagnostics_snapshot(State(state): State<Dashboard>) -> Response {
    match state.diagnostics.instance_stats().await {
        Ok(stats) => Json(DiagnosticsResponse {
            version: env!("CARGO_PKG_VERSION"),
            sampled_at: SystemClock.now().0,
            database: stats.database,
            schema_version: stats.schema_version,
            counters: stats.counters,
        })
        .into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Database counters are unavailable.",
        )
            .into_response(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountRow {
    username: String,
    display_name: String,
    created_at: i64,
    used_bytes: i64,
    max_bytes: i64,
    disabled: bool,
    totp: bool,
}

async fn accounts(State(state): State<Dashboard>) -> Response {
    match state.admin.users().await {
        Ok(mut users) => {
            users.sort_by(|a, b| a.username.cmp(&b.username));
            Json(
                users
                    .into_iter()
                    .map(|user| AccountRow {
                        totp: user.has_totp(),
                        username: user.username,
                        display_name: user.display_name,
                        created_at: user.created_at.0,
                        used_bytes: user.used_space,
                        max_bytes: user.max_space,
                        disabled: user.disabled,
                    })
                    .collect::<Vec<_>>(),
            )
            .into_response()
        }
        Err(error) => failure(error),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuotaRequest {
    max_bytes: i64,
}

async fn set_quota(
    State(state): State<Dashboard>,
    Path(username): Path<String>,
    body: Result<Json<QuotaRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(body) => body,
        Err(rejection) => return (StatusCode::BAD_REQUEST, rejection.body_text()).into_response(),
    };
    match state.admin.set_quota(&username, body.max_bytes).await {
        Ok(()) => {
            tracing::info!("operator changed an account quota");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => failure(error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DisabledRequest {
    disabled: bool,
}

async fn set_disabled(
    State(state): State<Dashboard>,
    Path(username): Path<String>,
    body: Result<Json<DisabledRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(body) => body,
        Err(rejection) => return (StatusCode::BAD_REQUEST, rejection.body_text()).into_response(),
    };
    match state.admin.set_disabled(&username, body.disabled).await {
        Ok(()) => {
            tracing::info!(
                disabled = body.disabled,
                "operator changed an account's status"
            );
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => failure(error),
    }
}

#[derive(Serialize)]
struct SignOutResponse {
    sessions: u64,
}

async fn sign_out(State(state): State<Dashboard>, Path(username): Path<String>) -> Response {
    match state.admin.revoke_sessions(&username).await {
        Ok(sessions) => {
            tracing::info!(sessions, "operator signed an account out");
            Json(SignOutResponse { sessions }).into_response()
        }
        Err(error) => failure(error),
    }
}

fn failure(error: psh_domain::Error) -> Response {
    use psh_domain::Error;
    match error {
        Error::NotFound(_) => (StatusCode::NOT_FOUND, "No such account.").into_response(),
        Error::InvalidValue(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        error => {
            tracing::error!(%error, "dashboard account action failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "The action failed; see the server log.",
            )
                .into_response()
        }
    }
}
