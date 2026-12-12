//! Axion's own endpoints and the health probe. Paths here are relative:
//! `routes.rs` mounts them under `axion/v1`, and under the deprecated
//! `x/v1` for one release.

use axum::extract::rejection::QueryRejection;
use std::convert::Infallible;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use psh_domain::ids::{EventId, LinkId, SessionUid, VolumeId};
use psh_domain::model::SrpCredential;
use psh_domain::model::extensions::SearchIndex;
use psh_domain::services::search_indexes::{MAX_SEARCH_INDEX_SIZE, MAX_SEARCH_INDEXES};
use psh_domain::services::signup::{Signup, SignupAddressKey, SignupUserKey};
use psh_wire::Ok;
use psh_wire::auth::RefreshResponse;
use psh_wire::envelope::Empty;
use psh_wire::extensions::{
    AccountProfile, AlbumHidden, AlbumHiddenResponse, CapabilitiesResponse, DeleteSearchIndexQuery,
    EventStreamQuery, ForkSessionRequest, InstanceResponse, PutSearchIndexRequest,
    PutSearchIndexResponse, SearchIndexInfo, SearchIndexResponse, SearchIndexesResponse,
    ServerResponse, SignupCheckRequest, SignupCheckResponse, SignupRequest, SignupResponse,
    SkippedPhotoDto, VolumeEventNotice,
};
use psh_wire::photos::{AlbumListQuery, AlbumsResponse};
use psh_wire::trash::{TrashQuery, TrashResponse};
use serde::Serialize;

use super::drive::{Reply, reply};
use crate::error::{ApiError, ApiResult};
use crate::extract::{
    Authed, Client, ClientAddress, SessionUidHeader, UID_HEADER, WireJson, base64_field, header,
};
use crate::push;
use crate::state::AppState;

/// Milestones of the Proton Drive API this server implements (see
/// docs/API_COVERAGE.md).
const PROTON_FEATURES: &[&str] = &[
    "auth",
    "auth.totp",
    "core.keys",
    "drive.tree",
    "drive.events",
    "drive.files",
    "drive.trash",
    "drive.devices",
    "drive.photos",
    "drive.albums",
    "drive.sharing",
    "drive.public-links",
];

/// Axion's own features, each an `axion/v1` surface.
const AXION_FEATURES: &[&str] = &[
    "search-indexes",
    "account-profile",
    "events-stream",
    "signup",
    "mail",
    "session-fork",
    "hidden-albums",
];

/// Room for three armored keys, a token, a signature and the verifier.
const SIGNUP_BODY_LIMIT: usize = 256 * 1024;

/// Room for the largest index in base64 plus the JSON around it.
const SEARCH_INDEX_BODY_LIMIT: usize = MAX_SEARCH_INDEX_SIZE / 3 * 4 + 64 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/capabilities", get(capabilities))
        .route(
            "/account/profile",
            put(update_profile).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/events/stream", get(event_stream))
        .route(
            "/sessions/fork",
            post(fork_session).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/signup/check",
            post(signup_check).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/signup",
            post(signup).layer(DefaultBodyLimit::max(SIGNUP_BODY_LIMIT)),
        )
        .route("/photos/volumes/{volume}/albums/hidden", get(hidden_albums))
        .route(
            "/photos/volumes/{volume}/albums/{album}/hidden",
            put(set_album_hidden).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/volumes/{volume}/trash/hidden", get(hidden_trash))
        .route("/search-indexes", get(search_indexes))
        .route(
            "/search-indexes/{name}",
            get(search_index)
                .put(put_search_index)
                .delete(delete_search_index)
                .layer(DefaultBodyLimit::max(SEARCH_INDEX_BODY_LIMIT)),
        )
}

/// Outside the app-version check: probes are not Proton clients. Relative
/// like [`routes`].
pub fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/instance", get(instance))
        .route("/server", get(server))
}

/// `/healthz`, at the root.
pub fn health_routes() -> Router<AppState> {
    Router::new().route("/healthz", get(health))
}

async fn capabilities(State(state): State<AppState>) -> Json<Ok<CapabilitiesResponse>> {
    Json(Ok::new(CapabilitiesResponse {
        server: state.info.name,
        product: state.info.product,
        version: state.info.version,
        proton: PROTON_FEATURES.to_vec(),
        axion: AXION_FEATURES.to_vec(),
        features: PROTON_FEATURES
            .iter()
            .map(|feature| (*feature).to_owned())
            .chain(AXION_FEATURES.iter().map(|feature| format!("x.{feature}")))
            .collect(),
    }))
}

/// `GET axion/v1/server`: outside the app-version check, so an app can ask
/// before it signs in whether it talks to Axion, and which modulus key to
/// trust.
async fn server(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Ok<ServerResponse>>> {
    let settings = state.settings.effective().await?;
    Result::Ok(Json(Ok::new(ServerResponse {
        product: state.info.product.to_owned(),
        api: "proton-drive".to_owned(),
        version: state.info.version.to_owned(),
        name: settings.name,
        modulus_key: state.info.modulus_key.as_deref().map(str::to_owned),
        public_link_base: super::storage::public_base(&state, &headers),
    })))
}

/// `GET axion/v1/instance`: outside the app-version check, so the sign-in
/// page can ask before any client headers exist.
async fn instance(State(state): State<AppState>) -> ApiResult<Json<Ok<InstanceResponse>>> {
    let settings = state.settings.effective().await?;
    Result::Ok(Json(Ok::new(InstanceResponse {
        name: settings.name,
        announcement: settings.announcement,
        trash_retention_days: settings
            .trash_retention
            .map(|retention| retention.as_secs().div_ceil(24 * 60 * 60)),
    })))
}

/// `GET axion/v1/photos/volumes/{id}/albums/hidden`: the hidden albums, in
/// the shape of Proton's album listing.
async fn hidden_albums(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    query: Result<Query<AlbumListQuery>, QueryRejection>,
) -> Reply<AlbumsResponse> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let volume = VolumeId::new(volume);
    let anchor = query.anchor_id.filter(|id| !id.is_empty()).map(LinkId::new);
    let page = state
        .photos
        .hidden_albums(&ctx, &volume, anchor.as_ref())
        .await?;
    reply(super::photos::albums_response(&volume, page))
}

/// `PUT axion/v1/photos/volumes/{id}/albums/{id}/hidden`
async fn set_album_hidden(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, album)): Path<(String, String)>,
    WireJson(body): WireJson<AlbumHidden>,
) -> Reply<AlbumHiddenResponse> {
    let skipped = state
        .photos
        .set_album_hidden(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(album),
            body.hidden,
            body.skip_blocked,
        )
        .await?;
    reply(AlbumHiddenResponse {
        skipped: skipped
            .into_iter()
            .map(|s| SkippedPhotoDto {
                link_id: s.link_id.as_str().to_owned(),
                reason: s.reason.as_str().to_owned(),
            })
            .collect(),
    })
}

/// `GET axion/v1/volumes/{id}/trash/hidden`: trashed photos of hidden
/// albums, in the shape of Proton's trash listing.
async fn hidden_trash(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    query: Result<Query<TrashQuery>, QueryRejection>,
) -> Reply<TrashResponse> {
    let Query(query) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let links = state
        .trash
        .hidden_listing(
            &ctx,
            &VolumeId::new(volume),
            query.page.unwrap_or(0),
            query.page_size,
        )
        .await?;
    reply(super::trash::trash_response(links))
}

async fn update_profile(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    WireJson(body): WireJson<AccountProfile>,
) -> Reply<AccountProfile> {
    let display_name = state
        .accounts
        .set_display_name(&ctx, &body.display_name)
        .await?;
    reply(AccountProfile { display_name })
}

fn index_info(index: SearchIndex) -> SearchIndexInfo {
    SearchIndexInfo {
        name: index.name,
        revision: index.revision,
        size: index.size,
        modify_time: index.modify_time.0,
    }
}

async fn search_indexes(
    State(state): State<AppState>,
    Authed(ctx): Authed,
) -> Reply<SearchIndexesResponse> {
    let indexes = state.search_indexes.list(&ctx).await?;
    reply(SearchIndexesResponse {
        indexes: indexes.into_iter().map(index_info).collect(),
        max_size: MAX_SEARCH_INDEX_SIZE,
        max_count: MAX_SEARCH_INDEXES,
    })
}

async fn search_index(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(name): Path<String>,
) -> Reply<SearchIndexResponse> {
    let (index, data) = state.search_indexes.get(&ctx, &name).await?;
    reply(SearchIndexResponse {
        index: index_info(index),
        data: BASE64.encode(&data),
    })
}

async fn put_search_index(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(name): Path<String>,
    WireJson(body): WireJson<PutSearchIndexRequest>,
) -> Reply<PutSearchIndexResponse> {
    let data = BASE64
        .decode(body.data.as_bytes())
        .map_err(|_| ApiError::BadRequest("Data must be base64".into()))?;
    let index = state
        .search_indexes
        .put(&ctx, &name, body.revision, Bytes::from(data))
        .await?;
    reply(PutSearchIndexResponse {
        index: index_info(index),
    })
}

async fn delete_search_index(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(name): Path<String>,
    query: Result<Query<DeleteSearchIndexQuery>, QueryRejection>,
) -> Reply<Empty> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    state
        .search_indexes
        .delete(&ctx, &name, query.revision)
        .await?;
    reply(Empty {})
}

#[derive(Serialize)]
struct HealthBody {
    #[serde(rename = "Status")]
    status: &'static str,
}

async fn health(State(state): State<AppState>) -> Response {
    let healthy = match &state.health {
        Some(health) => health.check().await,
        None => true,
    };
    let (status, body) = if healthy {
        (StatusCode::OK, "ok")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    };
    (status, Json(Ok::new(HealthBody { status: body }))).into_response()
}

// ---- Event push -------------------------------------------------------------

/// `GET axion/v1/events/stream?Volumes=a,b`: server-sent events, one
/// `event: volume` frame per volume on connect and whenever its latest event
/// ID changes. See [`crate::push`].
async fn event_stream(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    headers: HeaderMap,
    query: Result<Query<EventStreamQuery>, QueryRejection>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let Query(query) = query.map_err(|_| psh_domain::Error::InvalidValue("Volumes".into()))?;
    let mut volumes: Vec<VolumeId> = query
        .volumes
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(VolumeId::new)
        .collect();
    volumes.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    volumes.dedup();
    if volumes.is_empty() || volumes.len() > push::MAX_VOLUMES {
        return Err(psh_domain::Error::InvalidValue(format!(
            "Volumes: 1 to {} volume IDs",
            push::MAX_VOLUMES
        ))
        .into());
    }
    // The extractor succeeded, so both headers are present.
    let uid = header(&headers, UID_HEADER).unwrap_or_default().to_owned();
    let token = header(&headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default()
        .trim()
        .to_owned();

    // Subscribe before reading, so no write falls between the two.
    let waker = state.push.subscribe();
    // Check access up front, so a bad request fails with a status code.
    let mut latest = Vec::with_capacity(volumes.len());
    for volume in &volumes {
        latest.push(state.drive.latest_event(&ctx, volume).await?);
    }

    let watch = Watch {
        state,
        waker,
        uid,
        token,
        volumes,
        sent: vec![None; latest.len()],
        first: Some(latest),
        deadline: tokio::time::Instant::now() + push::MAX_STREAM,
    };
    let stream = futures_util::stream::unfold(watch, Watch::next)
        .flat_map(futures_util::stream::iter)
        .map(Ok);
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(push::POLL_INTERVAL)))
}

/// One event stream's state between checks.
struct Watch {
    state: AppState,
    waker: push::Waker,
    uid: String,
    token: String,
    volumes: Vec<VolumeId>,
    /// The latest event ID last sent per volume.
    sent: Vec<Option<EventId>>,
    /// The IDs read when the stream opened, sent first.
    first: Option<Vec<EventId>>,
    deadline: tokio::time::Instant,
}

impl Watch {
    /// The frames of the next check that finds a change, or `None` when the
    /// stream ends.
    async fn next(mut self) -> Option<(Vec<SseEvent>, Self)> {
        if let Some(latest) = self.first.take() {
            let frames = self.frames(latest);
            return Some((frames, self));
        }
        loop {
            let now = tokio::time::Instant::now();
            if now >= self.deadline {
                return None;
            }
            self.waker
                .wait(push::POLL_INTERVAL.min(self.deadline - now))
                .await;
            tokio::time::sleep(push::COALESCE).await;
            // Signed out, expired or revoked: end the stream.
            let ctx = self
                .state
                .auth
                .authenticate_request(&self.uid, &self.token)
                .await
                .ok()?;
            let mut latest = Vec::with_capacity(self.volumes.len());
            for volume in &self.volumes {
                // Access lost (share removed, volume deleted): end too.
                latest.push(self.state.drive.latest_event(&ctx, volume).await.ok()?);
            }
            let frames = self.frames(latest);
            if !frames.is_empty() {
                return Some((frames, self));
            }
        }
    }

    fn frames(&mut self, latest: Vec<EventId>) -> Vec<SseEvent> {
        let mut frames = Vec::new();
        for ((volume, sent), id) in self.volumes.iter().zip(&mut self.sent).zip(latest) {
            if sent.as_ref() == Some(&id) {
                continue;
            }
            let notice = VolumeEventNotice {
                volume_id: volume.as_str().to_owned(),
                event_id: id.as_str().to_owned(),
            };
            if let Ok(frame) = SseEvent::default().event("volume").json_data(&notice) {
                frames.push(frame);
            }
            *sent = Some(id);
        }
        frames
    }
}

/// `POST axion/v1/sessions/fork`: a new session from another session's
/// refresh token, which stays valid. Authenticated by that token alone.
async fn fork_session(
    State(state): State<AppState>,
    SessionUidHeader(uid): SessionUidHeader,
    Client(client): Client,
    WireJson(request): WireJson<ForkSessionRequest>,
) -> Reply<RefreshResponse> {
    let outcome = state
        .auth
        .fork(&SessionUid::new(uid), &request.refresh_token, client)
        .await?;
    reply(RefreshResponse {
        uid: outcome.uid.to_string(),
        access_token: outcome.tokens.access_token.to_string(),
        refresh_token: outcome.tokens.refresh_token.to_string(),
        token_type: "Bearer",
        expires_in: outcome.tokens.expires_in.as_secs(),
        scope: outcome.scopes.join(" "),
        scopes: outcome.scopes,
    })
}

/// `POST axion/v1/signup/check`: what an invite offers. Unauthenticated.
async fn signup_check(
    State(state): State<AppState>,
    ClientAddress(address): ClientAddress,
    WireJson(request): WireJson<SignupCheckRequest>,
) -> Reply<SignupCheckResponse> {
    let offer = state.signup.check(&request.token, address).await?;
    reply(SignupCheckResponse {
        domain: offer.domain,
        max_space: offer.max_space,
        expire_time: offer.expires_at.0,
    })
}

/// `POST axion/v1/signup`: create an account with an invite. Unauthenticated.
async fn signup(
    State(state): State<AppState>,
    ClientAddress(address): ClientAddress,
    WireJson(request): WireJson<SignupRequest>,
) -> Reply<SignupResponse> {
    let signup = Signup {
        username: request.username,
        display_name: request.display_name,
        user_key: SignupUserKey {
            armored: request.user_key.private_key,
            fingerprint: request.user_key.fingerprint,
            key_salt: base64_field("UserKey.KeySalt", &request.user_key.key_salt)?,
        },
        address_key: SignupAddressKey {
            armored_private: request.address_key.private_key,
            armored_public: request.address_key.public_key,
            fingerprint: request.address_key.fingerprint,
            token: request.address_key.token,
            signature: request.address_key.signature,
        },
        srp: SrpCredential {
            version: request.auth.version,
            salt: base64_field("Auth.Salt", &request.auth.salt)?,
            verifier: base64_field("Auth.Verifier", &request.auth.verifier)?,
            modulus_id: request.auth.modulus_id,
        },
    };
    let user = state
        .signup
        .sign_up(&request.token, signup, address)
        .await?;
    reply(SignupResponse {
        user_id: user.id.into_string(),
        username: user.username,
        email: user.email,
    })
}
