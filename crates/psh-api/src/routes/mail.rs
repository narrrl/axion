//! `axion/v1/mail`: received mail, encrypted to its recipient. Paths here
//! are relative; `routes.rs` mounts them under `axion/v1` (and `axion/v1`).

use axum::Router;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use psh_domain::ids::MailId;
use psh_domain::model::mail::{MailMessage, MailUpdate, Mailbox};
use psh_wire::envelope::Empty;
use psh_wire::extensions::{
    MailBodyResponse, MailMessageInfo, MailMessageResponse, MailMessagesQuery,
    MailMessagesResponse, MailboxInfo, MailboxesResponse, UpdateMailRequest,
};

use super::drive::{Reply, reply};
use crate::error::ApiError;
use crate::extract::{Authed, WireJson};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/mail/mailboxes", get(mailboxes))
        .route("/mail/messages", get(messages))
        .route(
            "/mail/messages/{id}",
            get(message).put(update).delete(delete),
        )
        .route("/mail/messages/{id}/body", get(body))
}

fn info(message: MailMessage) -> MailMessageInfo {
    MailMessageInfo {
        id: message.id.into_string(),
        address_id: message.address_id.into_string(),
        mailbox: message.mailbox.code(),
        seen: message.seen,
        flagged: message.flagged,
        receive_time: message.received_at.0,
        size: message.size,
        header: message.header,
    }
}

async fn mailboxes(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<MailboxesResponse> {
    let counts = state.mail.counts(&ctx).await?;
    reply(MailboxesResponse {
        mailboxes: counts
            .into_iter()
            .map(|count| MailboxInfo {
                mailbox: count.mailbox.code(),
                total: count.total,
                unread: count.unread,
            })
            .collect(),
    })
}

async fn messages(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    query: Result<Query<MailMessagesQuery>, QueryRejection>,
) -> Reply<MailMessagesResponse> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let mailbox = Mailbox::from_code(query.mailbox)?;
    let messages = state
        .mail
        .list(&ctx, mailbox, query.page, query.page_size)
        .await?;
    reply(MailMessagesResponse {
        messages: messages.into_iter().map(info).collect(),
    })
}

async fn message(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(id): Path<String>,
) -> Reply<MailMessageResponse> {
    let message = state.mail.get(&ctx, &MailId::new(id)).await?;
    reply(MailMessageResponse {
        message: info(message),
    })
}

/// The encrypted message, base64.
async fn body(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(id): Path<String>,
) -> Reply<MailBodyResponse> {
    let data = state.mail.body(&ctx, &MailId::new(id)).await?;
    reply(MailBodyResponse {
        data: BASE64.encode(&data),
    })
}

async fn update(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(id): Path<String>,
    WireJson(body): WireJson<UpdateMailRequest>,
) -> Reply<MailMessageResponse> {
    let update = MailUpdate {
        mailbox: body.mailbox.map(Mailbox::from_code).transpose()?,
        seen: body.seen,
        flagged: body.flagged,
    };
    let message = state.mail.update(&ctx, &MailId::new(id), &update).await?;
    reply(MailMessageResponse {
        message: info(message),
    })
}

async fn delete(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(id): Path<String>,
) -> Reply<Empty> {
    state.mail.delete(&ctx, &MailId::new(id)).await?;
    reply(Empty {})
}
