//! Embedded static SPA assets served by `ultron ui`.

use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "frontend/"]
pub struct FrontendAssets;

fn content_type_for(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else if path.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "application/octet-stream"
    }
}

pub async fn serve_spa(uri: Uri) -> Response {
    let raw = uri.path().trim_start_matches('/');
    let rel = if raw.is_empty() { "index.html" } else { raw };

    let resolved = if FrontendAssets::get(rel).is_some() {
        rel
    } else if !rel.contains('.') {
        "index.html"
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };

    match FrontendAssets::get(resolved) {
        Some(asset) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, content_type_for(resolved))],
            asset.data,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
