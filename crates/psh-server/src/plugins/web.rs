//! `/web/plugins.json` tells the app which web plugins are enabled;
//! `/web/plugins/<id>/<version>/web/…` serves their files. Plugin pages
//! run sandboxed at an opaque origin: no cookies, storage or keys of the
//! app, and no network beyond their own files.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::json;

use super::PluginService;
use super::manifest::web_path;

const PAGE_CSP: &str = concat!(
    "sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; default-src 'none'; script-src 'self'; ",
    "style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; media-src 'self' blob: data:; ",
    "font-src 'self' data:; frame-ancestors 'self'; base-uri 'none'; form-action 'none'",
);

pub fn routes(service: PluginService) -> Router {
    Router::new()
        .route("/web/plugins.json", get(list))
        .route("/web/plugins/{id}/{version}/{*path}", get(file))
        .with_state(service)
}

async fn list(State(service): State<PluginService>) -> Response {
    let Ok(enabled) = service.enabled().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let plugins: Vec<_> = enabled
        .into_iter()
        .map(|(plugin, manifest)| {
            let base = format!("/web/plugins/{}/{}/", plugin.id, plugin.version);
            let web = manifest.web.unwrap_or_else(|| super::manifest::Web {
                entry: None,
                previewers: Vec::new(),
                themes: Vec::new(),
                templates: Vec::new(),
                options: Vec::new(),
            });
            json!({
                "id": plugin.id,
                "version": plugin.version,
                "name": manifest.name,
                "description": manifest.description,
                "entry": web.entry.map(|entry| format!("{base}{entry}")),
                "previewers": web.previewers,
                "themes": web.themes.iter().map(|theme| json!({
                    "name": theme.name, "css": format!("{base}{}", theme.css),
                })).collect::<Vec<_>>(),
                "templates": web.templates.iter().map(|template| json!({
                    "name": template.name,
                    "file": format!("{base}{}", template.file),
                    "extension": template.extension,
                })).collect::<Vec<_>>(),
                "options": web.options,
            })
        })
        .collect();
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        json!({ "plugins": plugins }).to_string(),
    )
        .into_response()
}

async fn file(
    State(service): State<PluginService>,
    Path((id, version, path)): Path<(String, String, String)>,
) -> Response {
    if !web_path(&path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(enabled) = service.enabled().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if !enabled
        .iter()
        .any(|(plugin, _)| plugin.id == id && plugin.version == version)
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(bytes) = tokio::fs::read(service.files(&id, &version).join(&path)).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, crate::web::content_type(&path)),
            (header::CONTENT_SECURITY_POLICY, PAGE_CSP),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        bytes,
    )
        .into_response()
}
