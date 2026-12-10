//! `drive/*` for the trash.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use psh_domain::ids::VolumeId;
use psh_domain::model::drive::TrashedLink;
use psh_wire::Ok;
use psh_wire::drive::{LinkIdsRequest, LinkResponses};
use psh_wire::envelope::Empty;
use psh_wire::trash::{ShareTrash, TrashQuery, TrashResponse};

use super::drive::{Reply, link_ids, per_link, reply};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Authed, WireJson};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/drive/v2/volumes/{volume}/trash_multiple", post(trash))
        .route(
            "/drive/v2/volumes/{volume}/trash/restore_multiple",
            put(restore),
        )
        .route(
            "/drive/v2/volumes/{volume}/trash/delete_multiple",
            post(delete),
        )
        .route("/drive/volumes/{volume}/trash", get(listing).delete(empty))
}

type Batch = ApiResult<Json<Ok<LinkResponses>>>;

async fn trash(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<LinkIdsRequest>,
) -> Batch {
    let ids = link_ids(body.link_ids);
    let outcomes = state
        .trash
        .trash(&ctx, &VolumeId::new(volume), &ids)
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

async fn restore(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<LinkIdsRequest>,
) -> Batch {
    let ids = link_ids(body.link_ids);
    let outcomes = state
        .trash
        .restore(&ctx, &VolumeId::new(volume), &ids)
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

async fn delete(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<LinkIdsRequest>,
) -> Batch {
    let ids = link_ids(body.link_ids);
    let outcomes = state
        .trash
        .delete(&ctx, &VolumeId::new(volume), &ids)
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

async fn listing(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    query: Result<Query<TrashQuery>, QueryRejection>,
) -> Reply<TrashResponse> {
    let Query(query) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let links = state
        .trash
        .listing(
            &ctx,
            &VolumeId::new(volume),
            query.page.unwrap_or(0),
            query.page_size,
        )
        .await?;
    reply(trash_response(links))
}

/// The trash listing's body, for the Proton listing and Axion's hidden one.
pub(super) fn trash_response(links: Vec<TrashedLink>) -> TrashResponse {
    // Group by share, keeping the newest-first order within each.
    let mut trash: Vec<ShareTrash> = Vec::new();
    for link in links {
        let share = link.share_id.into_string();
        let group = match trash.iter().position(|g| g.share_id == share) {
            Some(index) => &mut trash[index],
            None => {
                trash.push(ShareTrash {
                    share_id: share,
                    link_ids: Vec::new(),
                    parent_ids: Vec::new(),
                });
                trash.last_mut().expect("just pushed")
            }
        };
        group.link_ids.push(link.link_id.into_string());
        group
            .parent_ids
            .push(link.parent_id.map(|p| p.into_string()));
    }
    TrashResponse { trash }
}

async fn empty(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
) -> Reply<Empty> {
    state.trash.empty(&ctx, &VolumeId::new(volume)).await?;
    reply(Empty {})
}
