//! Public links: the owner's `shares/{id}/urls`, bookmarks, and the
//! visitor's `urls/{token}` handshake and `unauth/` reads.

use axum::Router;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post, put};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use psh_domain::ids::{
    AddressId, AddressKeyId, BlockId, HandshakeId, LinkId, RevisionId, ShareId, ShareUrlId,
    VolumeId,
};
use psh_domain::model::public_links::ShareUrl;
use psh_domain::services::files::{BlockPage, MAX_BLOCK_PAGE_SIZE};
use psh_domain::services::public_links::VisitorAttempt;
use psh_domain::services::sharing::{self as service, BookmarkRequest};
use psh_wire::drive::{ChildrenResponse, LinkIdsRequest, LinksResponse};
use psh_wire::envelope::Empty;
use psh_wire::files::{RevisionQuery, RevisionResponse, ThumbnailsRequest, ThumbnailsResponse};
use psh_wire::public_links::{
    BookmarkItem, BookmarkToken, BookmarksResponse, CreateBookmarkRequest, CreateShareUrlResponse,
    LinkAuthRequest, LinkAuthResponse, LinkAuthShare, LinkInfoResponse, ShareUrlItem,
    ShareUrlRequest, ShareUrlsResponse,
};

use super::drive::{ChildrenQuery, Reply, link_ids, links_response, reply};
use super::files::{revision_response, thumbnails_response};
use super::storage::public_base;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Authed, ClientAddress, Visitor, WireJson, base64_field};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/drive/shares/{share}/urls",
            get(share_urls).post(create_share_url),
        )
        .route(
            "/drive/shares/{share}/urls/{url}",
            put(update_share_url).delete(delete_share_url),
        )
        .route("/drive/v2/shared-bookmarks", get(bookmarks))
        .route(
            "/drive/v2/urls/{token}/bookmark",
            post(create_bookmark).delete(delete_bookmark),
        )
        .route("/drive/urls/{token}/info", get(info))
        .route("/drive/urls/{token}/auth", post(auth))
        .route("/drive/unauth/v2/volumes/{volume}/links", post(links))
        .route(
            "/drive/unauth/v2/volumes/{volume}/folders/{folder}/children",
            get(children),
        )
        .route(
            "/drive/unauth/v2/volumes/{volume}/files/{link}/revisions/{revision}",
            get(revision)
                .put(super::public_writes::seal)
                .delete(super::public_writes::delete_revision),
        )
        .route(
            "/drive/unauth/volumes/{volume}/thumbnails",
            post(thumbnails),
        )
}

// ---- Owner ----------------------------------------------------------------

/// `https://<host>/urls/{token}`, where this server is reached.
fn public_url(state: &AppState, headers: &HeaderMap, token: &str) -> String {
    format!("{}/urls/{token}", public_base(state, headers))
}

fn share_url_wire(state: &AppState, headers: &HeaderMap, url: ShareUrl) -> ShareUrlItem {
    let s = url.settings;
    ShareUrlItem {
        public_url: public_url(state, headers, &url.token),
        share_url_id: url.id.into_string(),
        share_id: url.share_id.into_string(),
        token: url.token,
        creator_email: url.creator_email,
        password: s.password,
        share_password_salt: s.share_password_salt,
        share_passphrase_key_packet: s.share_passphrase_key_packet,
        create_time: url.created_at.0,
        expiration_time: s.expires_at.map(|t| t.0),
        permissions: s.role.permissions(),
        flags: s.flags,
        max_accesses: s.max_accesses,
        num_accesses: url.num_accesses,
        url_password_salt: BASE64.encode(&s.srp_salt),
        srp_verifier: BASE64.encode(&s.srp_verifier),
        srp_modulus_id: s.srp_modulus_id,
    }
}

fn url_request(body: ShareUrlRequest) -> ApiResult<service::ShareUrlRequest> {
    Ok(service::ShareUrlRequest {
        srp_salt: base64_field("UrlPasswordSalt", &body.url_password_salt)?,
        srp_verifier: base64_field("SRPVerifier", &body.srp_verifier)?,
        permissions: body.permissions,
        flags: body.flags,
        share_password_salt: body.share_password_salt,
        share_passphrase_key_packet: body.share_passphrase_key_packet,
        password: body.password,
        srp_modulus_id: body.srp_modulus_id,
        expiration_time: body.expiration_time,
        max_accesses: body.max_accesses,
    })
}

async fn create_share_url(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    headers: HeaderMap,
    Path(share): Path<String>,
    WireJson(body): WireJson<ShareUrlRequest>,
) -> Reply<CreateShareUrlResponse> {
    let creator = body
        .creator_email
        .clone()
        .ok_or_else(|| ApiError::BadRequest("CreatorEmail is required".into()))?;
    let url = state
        .sharing
        .create_url(&ctx, &ShareId::new(share), &creator, url_request(body)?)
        .await?;
    reply(CreateShareUrlResponse {
        share_url: share_url_wire(&state, &headers, url),
    })
}

async fn share_urls(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    headers: HeaderMap,
    Path(share): Path<String>,
) -> Reply<ShareUrlsResponse> {
    let urls = state.sharing.urls(&ctx, &ShareId::new(share)).await?;
    reply(ShareUrlsResponse {
        share_urls: urls
            .into_iter()
            .map(|url| share_url_wire(&state, &headers, url))
            .collect(),
    })
}

async fn update_share_url(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((share, url)): Path<(String, String)>,
    WireJson(body): WireJson<ShareUrlRequest>,
) -> Reply<Empty> {
    state
        .sharing
        .update_url(
            &ctx,
            &ShareId::new(share),
            &ShareUrlId::new(url),
            url_request(body)?,
        )
        .await?;
    reply(Empty {})
}

async fn delete_share_url(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((share, url)): Path<(String, String)>,
) -> Reply<Empty> {
    state
        .sharing
        .delete_url(&ctx, &ShareId::new(share), &ShareUrlId::new(url))
        .await?;
    reply(Empty {})
}

// ---- Bookmarks ------------------------------------------------------------

async fn bookmarks(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<BookmarksResponse> {
    let items = state.sharing.bookmarks(&ctx).await?;
    reply(BookmarksResponse {
        bookmarks: items
            .into_iter()
            .map(|item| {
                let link = item.link;
                let file = link.file;
                BookmarkItem {
                    encrypted_url_password: item.bookmark.encrypted_url_password,
                    create_time: item.bookmark.created_at.0,
                    token: BookmarkToken {
                        token: item.url.token,
                        link_type: link.kind as u8,
                        link_id: link.id.into_string(),
                        volume_id: link.volume_id.into_string(),
                        flags: item.url.settings.flags,
                        permissions: item.url.settings.role.permissions(),
                        share_password_salt: item.url.settings.share_password_salt,
                        share_key: item.share_key,
                        share_passphrase: item.share_passphrase,
                        name: link.name,
                        node_key: link.node_key,
                        node_passphrase: link.node_passphrase,
                        media_type: file.as_ref().map(|f| f.media_type.clone()),
                        content_key_packet: file.map(|f| f.content_key_packet),
                    },
                }
            })
            .collect(),
    })
}

async fn create_bookmark(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(token): Path<String>,
    WireJson(body): WireJson<CreateBookmarkRequest>,
) -> Reply<Empty> {
    let request = body.bookmark_share_url;
    state
        .sharing
        .create_bookmark(
            &ctx,
            &token,
            BookmarkRequest {
                encrypted_url_password: request.encrypted_url_password,
                address_id: AddressId::new(request.address_id),
                address_key_id: AddressKeyId::new(request.address_key_id),
            },
        )
        .await?;
    reply(Empty {})
}

async fn delete_bookmark(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(token): Path<String>,
) -> Reply<Empty> {
    state.sharing.delete_bookmark(&ctx, &token).await?;
    reply(Empty {})
}

// ---- Visitor --------------------------------------------------------------

async fn info(
    State(state): State<AppState>,
    ClientAddress(address): ClientAddress,
    Path(token): Path<String>,
) -> Reply<LinkInfoResponse> {
    let info = state.public_links.info(&token, address).await?;
    reply(LinkInfoResponse {
        version: info.version,
        modulus: info.modulus,
        server_ephemeral: BASE64.encode(&info.server_ephemeral),
        url_password_salt: BASE64.encode(&info.srp_salt),
        srp_session: info.handshake.into_string(),
        flags: info.flags,
        vendor_type: 0,
    })
}

async fn auth(
    State(state): State<AppState>,
    ClientAddress(address): ClientAddress,
    Path(token): Path<String>,
    WireJson(body): WireJson<LinkAuthRequest>,
) -> Reply<LinkAuthResponse> {
    let outcome = state
        .public_links
        .auth(
            &token,
            VisitorAttempt {
                client_ephemeral: base64_field("ClientEphemeral", &body.client_ephemeral)?,
                client_proof: base64_field("ClientProof", &body.client_proof)?,
                handshake: HandshakeId::new(body.srp_session),
            },
            address,
        )
        .await?;
    reply(LinkAuthResponse {
        server_proof: BASE64.encode(&outcome.server_proof),
        uid: outcome.uid.to_string(),
        access_token: outcome.access_token.to_string(),
        expires_in: outcome.expires_in.as_secs(),
        share: LinkAuthShare {
            volume_id: outcome.volume_id.into_string(),
            link_id: outcome.root_link_id.into_string(),
            share_password_salt: outcome.share_password_salt,
            share_key: outcome.share_key,
            share_passphrase: outcome.share_passphrase,
            public_permissions: outcome.role.permissions(),
        },
    })
}

async fn links(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path(volume): Path<String>,
    WireJson(body): WireJson<LinkIdsRequest>,
) -> Reply<LinksResponse> {
    let listing = state
        .public_links
        .links(&visitor, &VolumeId::new(volume), &link_ids(body.link_ids))
        .await?;
    reply(links_response(listing))
}

async fn children(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path((volume, folder)): Path<(String, String)>,
    query: Result<Query<ChildrenQuery>, QueryRejection>,
) -> Reply<ChildrenResponse> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let anchor = query.anchor_id.filter(|a| !a.is_empty()).map(LinkId::new);
    let page = state
        .public_links
        .children(
            &visitor,
            &VolumeId::new(volume),
            &LinkId::new(folder),
            anchor.as_ref(),
        )
        .await?;
    reply(ChildrenResponse {
        link_ids: page.link_ids.into_iter().map(LinkId::into_string).collect(),
        anchor_id: page.anchor.map(LinkId::into_string),
        more: page.more,
    })
}

async fn revision(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    headers: HeaderMap,
    Path((volume, link, revision)): Path<(String, String, String)>,
    query: Result<Query<RevisionQuery>, QueryRejection>,
) -> Reply<RevisionResponse> {
    let Query(query) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let view = state
        .public_links
        .revision(
            &visitor,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
            BlockPage {
                from_index: query.from_block_index.unwrap_or(1),
                size: query.page_size.unwrap_or(MAX_BLOCK_PAGE_SIZE),
                with_grants: query.wants_urls(),
            },
        )
        .await?;
    reply(revision_response(&state, &headers, view))
}

async fn thumbnails(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    headers: HeaderMap,
    Path(volume): Path<String>,
    WireJson(body): WireJson<ThumbnailsRequest>,
) -> Reply<ThumbnailsResponse> {
    let ids: Vec<BlockId> = body.thumbnail_ids.into_iter().map(BlockId::new).collect();
    let (grants, missing) = state
        .public_links
        .thumbnails(&visitor, &VolumeId::new(volume), &ids)
        .await?;
    reply(thumbnails_response(&state, &headers, grants, missing))
}
