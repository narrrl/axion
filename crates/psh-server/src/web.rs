//! Static same-origin browser assets. All account and Drive traffic goes
//! through the existing Proton routes with the same scope checks.

use std::collections::HashMap;
use std::path::Path as FsPath;
use std::sync::Arc;

use anyhow::Context;
use axum::Router;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use sha2::{Digest, Sha256};

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const CSP: &str = concat!(
    "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; ",
    "img-src 'self' blob:; media-src 'self' blob:; connect-src 'self'; worker-src 'self'; frame-src 'self'; ",
    "manifest-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
);

#[derive(Debug, Clone, Default)]
pub(crate) struct Assets {
    pdf_assets: Option<std::path::PathBuf>,
    bindings: Option<Bytes>,
    wasm: Option<CachedWasm>,
}

#[derive(Debug, Clone)]
struct CachedWasm {
    bytes: Bytes,
    etag: HeaderValue,
}

impl CachedWasm {
    fn new(bytes: Bytes) -> Self {
        let etag = format!("\"{}\"", hex::encode(Sha256::digest(&bytes)));
        Self {
            bytes,
            etag: HeaderValue::from_str(&etag).expect("hex is a valid ETag"),
        }
    }

    fn serve(self, headers: &HeaderMap) -> Response {
        let mut response = if etag_matches(headers, &self.etag) {
            (
                StatusCode::NOT_MODIFIED,
                [(header::CACHE_CONTROL, "no-cache")],
            )
                .into_response()
        } else {
            asset("application/wasm", self.bytes)
        };
        response.headers_mut().insert(header::ETAG, self.etag);
        response
    }
}

impl Assets {
    pub fn load(configured: Option<&FsPath>) -> anyhow::Result<Self> {
        let path = configured.unwrap_or_else(|| FsPath::new("target/web"));
        if configured.is_none() && !path.join("psh_web_bg.wasm").is_file() {
            return Ok(Self::default());
        }
        let read = |name| -> anyhow::Result<Bytes> {
            let path = path.join(name);
            std::fs::read(&path)
                .map(Bytes::from)
                .with_context(|| format!("reading web asset {}", path.display()))
        };
        Ok(Self {
            pdf_assets: Some(path.join("pdfjs")),
            bindings: Some(read("psh_web.js")?),
            wasm: Some(CachedWasm::new(read("psh_web_bg.wasm")?)),
        })
    }
}

pub(crate) fn routes(assets: Assets, modulus_signer: Option<&str>) -> Router {
    let signer = modulus_signer.map(|key| Bytes::copy_from_slice(key.as_bytes()));
    let app = Arc::new(Embedded::new(APP_ASSETS));
    let mut router = Router::new();
    if let Some(path) = assets.pdf_assets {
        router = router.nest_service("/web/pdfjs", tower_http::services::ServeDir::new(path));
    }
    let page = |name: &'static str| {
        let app = app.clone();
        get(move |headers: HeaderMap| async move { app.serve(name, &headers) })
    };
    let files = app.clone();
    let sw = app.clone();
    router
        .route("/", get(|| async { Redirect::temporary("/web/") }))
        .route("/web", get(|| async { Redirect::temporary("/web/") }))
        .route("/web/", page("index.html"))
        // An invite link. The token after # never reaches the server.
        .route("/signup", page("index.html"))
        // A public link's URL. The token is read by the page; the password
        // after # never reaches the server.
        .route("/urls/{token}", page("public.html"))
        .route(
            "/web/{*path}",
            get(move |Path(path): Path<String>, headers: HeaderMap| async move {
                files.serve(&path, &headers)
            }),
        )
        // The media service worker controls the whole origin, so public
        // link pages (`/urls/…`) stream too.
        .route(
            "/web/sw.js",
            get(move |headers: HeaderMap| async move {
                let mut response = sw.serve("sw.js", &headers);
                response
                    .headers_mut()
                    .insert("service-worker-allowed", HeaderValue::from_static("/"));
                response
            }),
        )
        .route(
            "/web/modulus.asc",
            get(move || async move {
                asset("text/plain; charset=utf-8", signer.unwrap_or_default())
            }),
        )
        .route(
            "/web/pkg/psh_web.js",
            get(move || optional("text/javascript; charset=utf-8", assets.bindings)),
        )
        .route(
            "/web/pkg/psh_web_bg.wasm",
            get(move |headers: HeaderMap| async move {
                match assets.wasm {
                    Some(wasm) => wasm.serve(&headers),
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        )
}

/// Files compiled into the binary by `build.rs`, each with a content ETag
/// so browsers revalidate instead of downloading again.
pub(crate) struct Embedded {
    files: HashMap<&'static str, (Bytes, HeaderValue)>,
}

impl Embedded {
    pub(crate) fn new(table: &'static [(&'static str, &'static [u8])]) -> Self {
        let files = table
            .iter()
            .map(|(name, bytes)| {
                let etag = format!("\"{}\"", hex::encode(&Sha256::digest(bytes)[..16]));
                let etag = HeaderValue::from_str(&etag).expect("hex is a valid ETag");
                (*name, (Bytes::from_static(bytes), etag))
            })
            .collect();
        Self { files }
    }

    pub(crate) fn serve(&self, name: &str, headers: &HeaderMap) -> Response {
        let Some((bytes, etag)) = self.files.get(name) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut response = if etag_matches(headers, etag) {
            (
                StatusCode::NOT_MODIFIED,
                [(header::CACHE_CONTROL, "no-cache")],
            )
                .into_response()
        } else {
            asset(content_type(name), bytes.clone())
        };
        response.headers_mut().insert(header::ETAG, etag.clone());
        response
    }
}

pub(crate) fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn etag_matches(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    let etag = etag.to_str().expect("ETag is ASCII");
    headers.get_all(header::IF_NONE_MATCH).iter().any(|value| {
        value.to_str().is_ok_and(|list| {
            list.split(',').map(str::trim).any(|tag| {
                let tag = tag.strip_prefix("W/").unwrap_or(tag);
                tag == etag || tag == "*"
            })
        })
    })
}

async fn optional(kind: &'static str, bytes: Option<Bytes>) -> Response {
    match bytes {
        Some(bytes) => asset(kind, bytes),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn asset(kind: &'static str, bytes: Bytes) -> Response {
    (
        [
            (header::CONTENT_TYPE, kind),
            (header::CONTENT_SECURITY_POLICY, CSP),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        bytes,
    )
        .into_response()
}
