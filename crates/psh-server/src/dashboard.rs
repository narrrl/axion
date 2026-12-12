//! The operator dashboard: traffic, health, accounts, invites, the audit
//! log and the plugin store.
//!
//! It runs on the loopback metrics listener, where traffic and counters are
//! open to anyone who reaches it, and optionally at `/admin/` on the API
//! listener (`metrics.dashboard_public`), where every route needs the token.
//! Account, invite, audit, health and configuration routes always need the
//! operator token from `psh admin token` as `Authorization: Bearer …`; see
//! [`crate::admin_token`]. A header token cannot be sent by another site,
//! so no cookie or CSRF token is involved.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::{net::IpAddr, time::Instant};

use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use psh_api::{Faults, Metrics, metrics::Traffic};
use psh_domain::ids::{InviteId, SessionUid};
use psh_domain::model::{Invite, Session};
use psh_domain::services::admin::AdminService;
use psh_domain::services::diagnostics::DiagnosticsService;
use psh_domain::services::settings::{EffectiveSettings, SettingOverrides, SettingsService};
use psh_domain::time::{Clock, SystemClock};
use psh_store::SqlStore;
use serde::{Deserialize, Serialize};

use crate::admin_token::{self, Check};
use crate::config::SmtpConfig;
use crate::jobs::{JobBoard, JobRun};
use crate::web::{ADMIN_ASSETS, Embedded};

mod plugins;

/// Longest an invite made in the dashboard may stay open.
const MAX_INVITE_TTL: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// Most audit entries in one CSV export.
const MAX_AUDIT_EXPORT: usize = 50_000;

#[derive(Clone)]
pub(crate) struct Dashboard {
    pub metrics: Metrics,
    pub diagnostics: DiagnosticsService,
    /// Records its actions as the `dashboard` actor.
    pub admin: AdminService,
    pub faults: Faults,
    pub started: Instant,
    /// The operator token's hash file.
    pub token: Arc<PathBuf>,
    pub store: SqlStore,
    pub jobs: JobBoard,
    pub setup: Arc<Setup>,
    pub settings: SettingsService,
    /// The plugin store.
    pub plugins: crate::plugins::PluginService,
    /// Set by [`routes`].
    pub mount: Mount,
}

/// What the dashboard shows about, and needs from, the configuration.
#[derive(Debug)]
pub(crate) struct Setup {
    /// The effective configuration with secrets redacted, as `psh config`
    /// prints it.
    pub config: String,
    /// Where invite links point, without a trailing slash.
    pub invite_base: String,
    pub domain: String,
    pub smtp: Option<SmtpConfig>,
    pub blobs: String,
    pub database: String,
    pub lmtp: Option<String>,
    pub public_url: Option<String>,
    /// Serve the dashboard on the loopback metrics listener.
    pub local_dashboard: bool,
    /// Serve it at `/admin/` on the API listener too.
    pub public_dashboard: bool,
}

/// Where the dashboard is mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mount {
    /// The loopback metrics listener.
    Local,
    /// `/admin/` on the API listener; everything needs the token.
    Public,
}

pub(crate) fn routes(mut dashboard: Dashboard, mount: Mount) -> Router {
    dashboard.mount = mount;
    let operator = Router::new()
        .route("/admin/accounts", get(accounts))
        .route(
            "/admin/accounts/{username}",
            get(account).delete(delete_account),
        )
        .route("/admin/accounts/{username}/quota", put(set_quota))
        .route("/admin/accounts/{username}/disabled", put(set_disabled))
        .route("/admin/accounts/{username}/sign-out", post(sign_out))
        .route("/admin/accounts/{username}/totp", delete(reset_totp))
        .route(
            "/admin/accounts/{username}/sessions/{uid}",
            delete(revoke_session),
        )
        .route("/admin/invites", get(invites).post(create_invite))
        .route("/admin/invites/{id}", delete(revoke_invite))
        .route("/admin/audit", get(audit))
        .route("/admin/audit.csv", get(audit_csv))
        .route("/admin/health", get(health))
        .route("/admin/config", get(effective_config))
        .route("/admin/settings", get(settings).put(update_settings))
        .route("/admin/plugins", get(plugins::catalog))
        .route("/admin/plugins/install", post(plugins::install))
        .route("/admin/plugins/jobs/{id}", get(plugins::job))
        .route(
            "/admin/plugins/repositories",
            get(plugins::repositories)
                .post(plugins::add_repository)
                .delete(plugins::remove_repository),
        )
        .route("/admin/plugins/{id}", delete(plugins::remove))
        .route("/admin/plugins/{id}/enabled", put(plugins::set_enabled))
        .route("/admin/plugins/{id}/config", put(plugins::set_config));
    let monitoring = Router::new()
        .route("/admin/traffic", get(traffic))
        .route("/admin/diagnostics", get(diagnostics_snapshot));
    let gated = match mount {
        Mount::Local => operator,
        Mount::Public => operator.merge(monitoring.clone()),
    }
    // `route_layer`, not `layer`: an unknown path must answer 404, not ask
    // for the token.
    .route_layer(middleware::from_fn_with_state(
        dashboard.clone(),
        require_token,
    ));
    let assets = Arc::new(Embedded::new(ADMIN_ASSETS));
    let files = assets.clone();
    let router = Router::new()
        .route(
            "/admin/",
            get(move |headers: HeaderMap| async move { assets.serve("index.html", &headers) }),
        )
        .route(
            "/admin/assets/{*path}",
            get(
                move |Path(path): Path<String>, headers: HeaderMap| async move {
                    files.serve(&path, &headers)
                },
            ),
        );
    let router = match mount {
        // The listener serves nothing else at its root: send people who
        // open `http://127.0.0.1:9464` to the dashboard.
        Mount::Local => router
            .merge(monitoring)
            .route("/", get(|| async { Redirect::to("/admin/") }))
            .route("/admin", get(|| async { Redirect::to("/admin/") })),
        Mount::Public => router.route("/admin", get(|| async { Redirect::to("/admin/") })),
    }
    .merge(gated);
    match mount {
        Mount::Local => router.layer(middleware::from_fn(local_dashboard)),
        Mount::Public => router.layer(middleware::from_fn(public_dashboard)),
    }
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
            tracing::warn!("dashboard request with a wrong operator token");
            (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Bearer")],
                "The operator token is wrong or was replaced.",
            )
                .into_response()
        }
        Check::NotIssued => (
            StatusCode::FORBIDDEN,
            "Operator actions are off. Run `psh admin token` to turn them on.",
        )
            .into_response(),
    }
}

/// Requests from another site are refused: browsers mark them.
fn cross_site(request: &Request) -> bool {
    request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none")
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
    if !local || cross_site(&request) {
        return StatusCode::FORBIDDEN.into_response();
    }
    secure(next.run(request).await)
}

async fn public_dashboard(request: Request, next: Next) -> Response {
    if cross_site(&request) {
        return StatusCode::FORBIDDEN.into_response();
    }
    secure(next.run(request).await)
}

fn secure(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in [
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
    ] {
        headers.insert(name, value);
    }
    response
}

// ---- Monitoring ---------------------------------------------------------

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
struct HealthResponse {
    version: &'static str,
    uptime_seconds: f64,
    mount: &'static str,
    database: DatabaseHealth,
    blobs: String,
    domain: String,
    public_url: Option<String>,
    smtp: Option<String>,
    lmtp: Option<String>,
    public_dashboard: bool,
    faults_active: bool,
    jobs: std::collections::BTreeMap<&'static str, JobRun>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DatabaseHealth {
    label: String,
    ok: bool,
    latency_ms: f64,
}

async fn health(State(state): State<Dashboard>) -> Json<HealthResponse> {
    let started = Instant::now();
    let ok = state.store.ping().await.is_ok();
    let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
    let setup = &state.setup;
    Json(HealthResponse {
        version: env!("CARGO_PKG_VERSION"),
        uptime_seconds: state.started.elapsed().as_secs_f64(),
        mount: match state.mount {
            Mount::Local => "local",
            Mount::Public => "public",
        },
        database: DatabaseHealth {
            label: setup.database.clone(),
            ok,
            latency_ms,
        },
        blobs: setup.blobs.clone(),
        domain: setup.domain.clone(),
        public_url: setup.public_url.clone(),
        smtp: setup.smtp.as_ref().map(|smtp| smtp.host.clone()),
        lmtp: setup.lmtp.clone(),
        public_dashboard: setup.public_dashboard,
        faults_active: state.faults.is_active(),
        jobs: state.jobs.snapshot(),
    })
}

async fn effective_config(State(state): State<Dashboard>) -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        state.setup.config.clone(),
    )
        .into_response()
}

// ---- Settings -----------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsResponse {
    /// What is stored; `null` falls back to the configuration file.
    overrides: SettingsBody,
    /// What the configuration file says.
    defaults: SettingsBody,
    /// What is in force.
    effective: SettingsBody,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SettingsBody {
    name: Option<String>,
    announcement: Option<String>,
    default_quota: Option<i64>,
    /// `0` keeps items until the user deletes them.
    trash_retention_days: Option<u32>,
}

fn days(retention: Option<Duration>) -> Option<u32> {
    Some(retention.map_or(0, |r| {
        u32::try_from(r.as_secs().div_ceil(24 * 60 * 60)).unwrap_or(u32::MAX)
    }))
}

impl From<EffectiveSettings> for SettingsBody {
    fn from(settings: EffectiveSettings) -> Self {
        Self {
            name: Some(settings.name),
            announcement: settings.announcement,
            default_quota: Some(settings.default_quota),
            trash_retention_days: days(settings.trash_retention),
        }
    }
}

async fn settings_response(state: &Dashboard) -> Response {
    let (overrides, effective) =
        match tokio::try_join!(state.settings.overrides(), state.settings.effective()) {
            Ok(both) => both,
            Err(error) => return failure(error),
        };
    let defaults = state.settings.defaults();
    Json(SettingsResponse {
        overrides: SettingsBody {
            name: overrides.name,
            announcement: overrides.announcement,
            default_quota: overrides.default_quota,
            trash_retention_days: overrides.trash_retention_days,
        },
        defaults: SettingsBody {
            name: Some(defaults.name.clone()),
            announcement: None,
            default_quota: Some(defaults.default_quota),
            trash_retention_days: days(defaults.trash_retention),
        },
        effective: effective.into(),
    })
    .into_response()
}

async fn settings(State(state): State<Dashboard>) -> Response {
    settings_response(&state).await
}

async fn update_settings(
    State(state): State<Dashboard>,
    request: Result<Json<SettingsBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let request = match body(request) {
        Ok(request) => request,
        Err(rejected) => return rejected.into_response(),
    };
    let overrides = SettingOverrides {
        name: request.name,
        announcement: request.announcement,
        default_quota: request.default_quota,
        trash_retention_days: request.trash_retention_days,
    };
    match state
        .admin
        .update_settings(&state.settings, overrides)
        .await
    {
        Ok(_) => {
            tracing::info!("operator changed the instance settings");
            settings_response(&state).await
        }
        Err(error) => failure(error),
    }
}

// ---- Accounts -----------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountRow {
    username: String,
    display_name: String,
    email: String,
    created_at: i64,
    used_bytes: i64,
    max_bytes: i64,
    disabled: bool,
    totp: bool,
}

impl From<psh_domain::model::User> for AccountRow {
    fn from(user: psh_domain::model::User) -> Self {
        Self {
            totp: user.has_totp(),
            username: user.username,
            display_name: user.display_name,
            email: user.email,
            created_at: user.created_at.0,
            used_bytes: user.used_space,
            max_bytes: user.max_space,
            disabled: user.disabled,
        }
    }
}

async fn accounts(State(state): State<Dashboard>) -> Response {
    match state.admin.users().await {
        Ok(mut users) => {
            users.sort_by(|a, b| a.username.cmp(&b.username));
            Json(users.into_iter().map(AccountRow::from).collect::<Vec<_>>()).into_response()
        }
        Err(error) => failure(error),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionRow {
    uid: String,
    created_at: i64,
    last_seen_at: i64,
    app_version: String,
    user_agent: Option<String>,
    awaiting_second_factor: bool,
}

impl From<Session> for SessionRow {
    fn from(session: Session) -> Self {
        Self {
            uid: session.uid.to_string(),
            created_at: session.created_at.0,
            last_seen_at: session.last_seen_at.0,
            app_version: session.app_version,
            user_agent: session.user_agent,
            awaiting_second_factor: session.awaiting_second_factor,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountDetail {
    #[serde(flatten)]
    account: AccountRow,
    sessions: Vec<SessionRow>,
}

async fn account(State(state): State<Dashboard>, Path(username): Path<String>) -> Response {
    let detail = async {
        let user = state.admin.find(&username).await?;
        let sessions = state.admin.sessions(&username).await?;
        Ok(AccountDetail {
            account: user.into(),
            sessions: sessions.into_iter().map(SessionRow::from).collect(),
        })
    };
    match detail.await {
        Ok(detail) => Json(detail).into_response(),
        Err(error) => failure(error),
    }
}

/// Parse a JSON body, answering `400` with the reason when it is wrong.
fn body<T>(
    body: Result<Json<T>, axum::extract::rejection::JsonRejection>,
) -> Result<T, (StatusCode, String)> {
    body.map(|Json(body)| body)
        .map_err(|rejection| (StatusCode::BAD_REQUEST, rejection.body_text()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteRequest {
    /// The username again, so a stray request cannot delete an account.
    confirm: String,
}

async fn delete_account(
    State(state): State<Dashboard>,
    Path(username): Path<String>,
    request: Result<Json<DeleteRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let request = match body(request) {
        Ok(request) => request,
        Err(rejected) => return rejected.into_response(),
    };
    if request.confirm.trim().to_lowercase() != username.trim().to_lowercase() {
        return (
            StatusCode::BAD_REQUEST,
            "Type the username to confirm the deletion.",
        )
            .into_response();
    }
    match state.admin.delete(&username).await {
        Ok(()) => {
            tracing::info!("operator deleted an account");
            StatusCode::NO_CONTENT.into_response()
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
    request: Result<Json<QuotaRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let request = match body(request) {
        Ok(request) => request,
        Err(rejected) => return rejected.into_response(),
    };
    match state.admin.set_quota(&username, request.max_bytes).await {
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
    request: Result<Json<DisabledRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let request = match body(request) {
        Ok(request) => request,
        Err(rejected) => return rejected.into_response(),
    };
    match state.admin.set_disabled(&username, request.disabled).await {
        Ok(()) => {
            tracing::info!(
                disabled = request.disabled,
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

async fn reset_totp(State(state): State<Dashboard>, Path(username): Path<String>) -> Response {
    match state.admin.disable_totp(&username).await {
        Ok(()) => {
            tracing::info!("operator removed an account's second factor");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => failure(error),
    }
}

async fn revoke_session(
    State(state): State<Dashboard>,
    Path((username, uid)): Path<(String, String)>,
) -> Response {
    let uid = SessionUid::new(uid);
    match state.admin.revoke_session(&username, &uid).await {
        Ok(()) => {
            tracing::info!(session = %uid, "operator ended a session");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => failure(error),
    }
}

// ---- Invites ------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InviteRow {
    id: String,
    max_bytes: i64,
    created_at: i64,
    expires_at: i64,
    used_at: Option<i64>,
    /// The account it made, while that account exists.
    used_by: Option<String>,
    state: &'static str,
}

fn invite_row(invite: Invite, users: &[psh_domain::model::User]) -> InviteRow {
    let now = SystemClock.now();
    InviteRow {
        state: if invite.used_at.is_some() {
            "used"
        } else if invite.open(now) {
            "open"
        } else {
            "expired"
        },
        id: invite.id.to_string(),
        max_bytes: invite.max_space,
        created_at: invite.created_at.0,
        expires_at: invite.expires_at.0,
        used_at: invite.used_at.map(|at| at.0),
        used_by: invite.used_by.and_then(|id| {
            users
                .iter()
                .find(|user| user.id == id)
                .map(|user| user.username.clone())
        }),
    }
}

async fn invites(State(state): State<Dashboard>) -> Response {
    let rows = async {
        let users = state.admin.users().await?;
        let invites = state.admin.invites().await?;
        Ok(invites
            .into_iter()
            .map(|invite| invite_row(invite, &users))
            .collect::<Vec<_>>())
    };
    match rows.await {
        Ok(rows) => Json(rows).into_response(),
        Err(error) => failure(error),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InviteRequest {
    /// Quota for the new account; the instance default when unset.
    max_bytes: Option<i64>,
    /// How long the link stays open, in seconds.
    expires_in_seconds: u64,
    /// Send the link to this address instead of returning it.
    email: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InviteCreated {
    id: String,
    max_bytes: i64,
    expires_at: i64,
    /// The one-time link, unless it was emailed. Shown once.
    url: Option<String>,
    emailed: bool,
}

async fn create_invite(
    State(state): State<Dashboard>,
    request: Result<Json<InviteRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let request = match body(request) {
        Ok(request) => request,
        Err(rejected) => return rejected.into_response(),
    };
    let ttl = Duration::from_secs(request.expires_in_seconds);
    if ttl > MAX_INVITE_TTL {
        return (
            StatusCode::BAD_REQUEST,
            "An invite can stay open for at most 90 days.",
        )
            .into_response();
    }
    let email = request
        .email
        .map(|email| email.trim().to_owned())
        .filter(|email| !email.is_empty());
    let submission = match (&email, &state.setup.smtp) {
        (None, _) => None,
        (Some(_), None) => {
            return (
                StatusCode::BAD_REQUEST,
                "Configure [smtp] to send invites by email.",
            )
                .into_response();
        }
        (Some(email), Some(smtp)) => match crate::system_mail::Submission::new(smtp, email) {
            Ok(submission) => Some(submission),
            Err(error) => {
                return (StatusCode::BAD_REQUEST, format!("{error:#}")).into_response();
            }
        },
    };
    let max_space = match request.max_bytes {
        Some(bytes) => bytes,
        None => match state.settings.effective().await {
            Ok(settings) => settings.default_quota,
            Err(error) => return failure(error),
        },
    };
    let (invite, token) = match state.admin.create_invite(max_space, ttl).await {
        Ok(created) => created,
        Err(error) => return failure(error),
    };
    let url = format!("{}/signup#{}", state.setup.invite_base, token.as_str());
    let emailed = if let Some(submission) = submission {
        let link = url.clone();
        let sent = tokio::task::spawn_blocking(move || submission.send_invite(&link)).await;
        let ok = matches!(sent, Ok(Ok(())));
        state.jobs.record("invite_mail", ok.then_some(1));
        if !ok {
            tracing::warn!("sending an invite by SMTP failed");
            let _ = state.admin.revoke_invite(&invite.id).await;
            return (
                StatusCode::BAD_GATEWAY,
                "SMTP delivery failed, so the invite was revoked. Check the SMTP settings and the server log.",
            )
                .into_response();
        }
        true
    } else {
        false
    };
    tracing::info!(emailed, "operator created an invite");
    Json(InviteCreated {
        id: invite.id.to_string(),
        max_bytes: invite.max_space,
        expires_at: invite.expires_at.0,
        url: (!emailed).then_some(url),
        emailed,
    })
    .into_response()
}

async fn revoke_invite(State(state): State<Dashboard>, Path(id): Path<String>) -> Response {
    match state.admin.revoke_invite(&InviteId::new(id)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => failure(error),
    }
}

// ---- Audit log ----------------------------------------------------------

#[derive(Deserialize)]
struct AuditQuery {
    before: Option<i64>,
    limit: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditRow {
    id: i64,
    at: i64,
    actor: String,
    action: String,
    target: Option<String>,
    outcome: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditPage {
    entries: Vec<AuditRow>,
    /// Pass as `before` for older entries; absent on the last page.
    next: Option<i64>,
}

async fn audit(State(state): State<Dashboard>, Query(query): Query<AuditQuery>) -> Response {
    let limit = query.limit.unwrap_or(100);
    match state.admin.audit(query.before, limit).await {
        Ok(entries) => {
            let next = (entries.len() as u32 >= limit.max(1))
                .then(|| entries.last().map(|entry| entry.id))
                .flatten();
            Json(AuditPage {
                entries: entries
                    .into_iter()
                    .map(|entry| AuditRow {
                        id: entry.id,
                        at: entry.at.0,
                        actor: entry.actor,
                        action: entry.action,
                        target: entry.target,
                        outcome: entry.outcome,
                    })
                    .collect(),
                next,
            })
            .into_response()
        }
        Err(error) => failure(error),
    }
}

/// One CSV field, quoted, with a leading formula character neutralised for
/// spreadsheet apps.
fn csv_field(value: &str) -> String {
    let value = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    format!("\"{}\"", value.replace('"', "\"\""))
}

async fn audit_csv(State(state): State<Dashboard>) -> Response {
    let mut csv = String::from("id,time,actor,action,target,outcome\n");
    let mut before = None;
    let mut written = 0;
    loop {
        let page = match state
            .admin
            .audit(before, psh_domain::services::admin::MAX_AUDIT_PAGE)
            .await
        {
            Ok(page) => page,
            Err(error) => return failure(error),
        };
        let Some(last) = page.last() else { break };
        before = Some(last.id);
        for entry in &page {
            let time = std::time::UNIX_EPOCH
                .checked_add(Duration::from_secs(entry.at.0.max(0) as u64))
                .map(|time| humantime::format_rfc3339_seconds(time).to_string())
                .unwrap_or_default();
            csv.push_str(&format!(
                "{},{},{},{},{},{}\n",
                entry.id,
                time,
                csv_field(&entry.actor),
                csv_field(&entry.action),
                csv_field(entry.target.as_deref().unwrap_or("")),
                csv_field(&entry.outcome),
            ));
        }
        written += page.len();
        if written >= MAX_AUDIT_EXPORT
            || page.len() < psh_domain::services::admin::MAX_AUDIT_PAGE as usize
        {
            break;
        }
    }
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"psh-audit-log.csv\"",
            ),
        ],
        csv,
    )
        .into_response()
}

fn failure(error: psh_domain::Error) -> Response {
    use psh_domain::Error;
    match error {
        Error::NotFound(what) => {
            let message = match what {
                "invite" => "No such invite.",
                "session" => "No such session for this account.",
                _ => "No such account.",
            };
            (StatusCode::NOT_FOUND, message).into_response()
        }
        Error::InvalidValue(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        error => {
            tracing::error!(%error, "dashboard action failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "The action failed; see the server log.",
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::csv_field;

    #[test]
    fn csv_fields_are_quoted_and_defused() {
        assert_eq!(csv_field("alice"), "\"alice\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("=cmd()"), "\"'=cmd()\"");
    }
}
