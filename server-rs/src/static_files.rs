//! Serve the SolidJS SPA from disk (`EXISTAN_WEB_DIST`) or the embedded `web/dist`.

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use include_dir::{include_dir, Dir};
use std::path::{Component, Path, PathBuf};

static EMBEDDED_WEB: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../web/dist");

/// When `Some`, serve files from this directory. When `None`, use the embedded bundle.
pub type WebDistOverride = Option<PathBuf>;

/// Resolve `EXISTAN_WEB_DIST`: only an explicitly set, existing directory wins.
/// Anything else (unset, empty, missing path) falls back to embedded assets.
pub fn resolve_web_dist(raw: Option<&str>) -> WebDistOverride {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return None;
    };
    let path = PathBuf::from(raw);
    if path.is_dir() {
        Some(path)
    } else {
        tracing::warn!(
            path = %path.display(),
            "EXISTAN_WEB_DIST is set but is not an existing directory; using embedded web/dist"
        );
        None
    }
}

pub fn web_source_label(override_dist: &WebDistOverride) -> String {
    match override_dist {
        Some(p) => format!("disk:{}", p.display()),
        None => "embedded".into(),
    }
}

fn normalize_rel_path(uri_path: &str) -> String {
    let trimmed = uri_path.trim_start_matches('/');
    if trimmed.is_empty() {
        return "index.html".into();
    }
    // Reject path traversal before joining / looking up.
    let path = Path::new(trimmed);
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return String::new();
    }
    trimmed.to_string()
}

fn looks_like_file_request(rel: &str) -> bool {
    Path::new(rel)
        .extension()
        .map(|ext| !ext.is_empty())
        .unwrap_or(false)
}

fn read_disk(root: &Path, rel: &str) -> Option<Vec<u8>> {
    if rel.is_empty() {
        return None;
    }
    let full = root.join(rel);
    let full = full.canonicalize().ok()?;
    let root_canon = root.canonicalize().ok()?;
    if !full.starts_with(&root_canon) {
        return None;
    }
    if !full.is_file() {
        return None;
    }
    std::fs::read(full).ok()
}

fn read_embedded(rel: &str) -> Option<Vec<u8>> {
    if rel.is_empty() {
        return None;
    }
    EMBEDDED_WEB
        .get_file(rel)
        .map(|f| f.contents().to_vec())
}

fn asset_response(rel: &str, bytes: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(rel).first_or_octet_stream();
    let mut res = Response::new(Body::from(bytes));
    *res.status_mut() = StatusCode::OK;
    if let Ok(val) = HeaderValue::from_str(mime.as_ref()) {
        res.headers_mut().insert(header::CONTENT_TYPE, val);
    }
    if rel.starts_with("assets/") {
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    res
}

/// Serve a static path, with SPA fallback to `index.html` for extension-less routes.
pub fn serve_spa(override_dist: &WebDistOverride, uri: &Uri) -> Response {
    let path = uri.path();
    // `/api/*` is nested on the router; if we somehow land here, 404 JSON-ish.
    if path == "/api" || path.starts_with("/api/") {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    }

    let rel = normalize_rel_path(path);
    if let Some(bytes) = load(override_dist, &rel) {
        return asset_response(&rel, bytes);
    }

    // SPA fallback for client-side routes (no file extension).
    if !looks_like_file_request(&rel) {
        if let Some(bytes) = load(override_dist, "index.html") {
            return asset_response("index.html", bytes);
        }
    }

    StatusCode::NOT_FOUND.into_response()
}

fn load(override_dist: &WebDistOverride, rel: &str) -> Option<Vec<u8>> {
    match override_dist {
        Some(root) => read_disk(root, rel),
        None => read_embedded(rel),
    }
}

/// Whether the embedded bundle has a given relative path (used by integration tests).
pub fn embedded_has(rel: &str) -> bool {
    EMBEDDED_WEB.get_file(rel).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_unset_uses_embedded() {
        assert!(resolve_web_dist(None).is_none());
        assert!(resolve_web_dist(Some("")).is_none());
        assert!(resolve_web_dist(Some("   ")).is_none());
    }

    #[test]
    fn resolve_missing_dir_falls_back() {
        assert!(resolve_web_dist(Some("/tmp/existan-definitely-missing-dist-xyz")).is_none());
    }

    #[test]
    fn normalize_rejects_traversal() {
        assert!(normalize_rel_path("/../secret").is_empty());
        assert_eq!(normalize_rel_path("/"), "index.html");
        assert_eq!(normalize_rel_path("/assets/app.js"), "assets/app.js");
    }
}
