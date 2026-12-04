//! Static same-origin browser assets. All account and Drive traffic goes
//! through the existing Proton routes with the same scope checks.

use std::path::Path;

use anyhow::Context;
use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use sha2::{Digest, Sha256};

const CSP: &str = concat!(
    "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; ",
    "img-src 'self' blob:; media-src blob:; connect-src 'self'; worker-src 'self'; ",
    "base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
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
        let etag = self.etag.to_str().expect("ETag is ASCII");
        let matches = headers.get_all(header::IF_NONE_MATCH).iter().any(|value| {
            value.to_str().is_ok_and(|list| {
                list.split(',').map(str::trim).any(|tag| {
                    let tag = tag.strip_prefix("W/").unwrap_or(tag);
                    tag == etag || tag == "*"
                })
            })
        });
        let mut response = if matches {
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
    pub fn load(configured: Option<&Path>) -> anyhow::Result<Self> {
        let path = configured.unwrap_or_else(|| Path::new("target/web"));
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
    let mut router = Router::new();
    if let Some(path) = assets.pdf_assets {
        router = router.nest_service("/web/pdfjs", tower_http::services::ServeDir::new(path));
    }
    router
        .route("/", get(|| async { Redirect::temporary("/web/") }))
        .route("/web", get(|| async { Redirect::temporary("/web/") }))
        .route(
            "/web/",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_bytes!("../web/index.html").as_slice().into(),
                )
            }),
        )
        .route(
            "/web/app.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_bytes!("../web/app.css").as_slice().into(),
                )
            }),
        )
        .route(
            "/web/app.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_bytes!("../web/app.js").as_slice().into(),
                )
            }),
        )
        .route(
            "/web/client.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_bytes!("../web/client.js").as_slice().into(),
                )
            }),
        )
        .route(
            "/web/public.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_bytes!("../web/public.js").as_slice().into(),
                )
            }),
        )
        // An invite link. The token after # never reaches the server.
        .route(
            "/signup",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_bytes!("../web/index.html").as_slice().into(),
                )
            }),
        )
        // A public link's URL. The token is read by the page; the password
        // after # never reaches the server.
        .route(
            "/urls/{token}",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_bytes!("../web/public.html").as_slice().into(),
                )
            }),
        )
        .route(
            "/web/worker.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_bytes!("../web/worker.js").as_slice().into(),
                )
            }),
        )
        .route(
            "/web/drive.svg",
            get(|| async {
                asset(
                    "image/svg+xml",
                    include_bytes!("../web/drive.svg").as_slice().into(),
                )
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
