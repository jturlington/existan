//! Embedded SPA serving: MIME types, cache headers, SPA fallback, API 404.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use existan::db::Db;
use existan::routes::test_app_router;
use existan::static_files::embedded_has;
use tower::ServiceExt;

fn app() -> axum::Router {
    test_app_router(Db::open_in_memory().expect("db"), None)
}

async fn raw_request(app: axum::Router, method: &str, uri: &str) -> (StatusCode, Vec<(String, String)>, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(req).await.unwrap();
    let status = response.status();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let bytes = response.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, bytes)
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

#[tokio::test]
async fn root_serves_embedded_index_html() {
    assert!(
        embedded_has("index.html"),
        "web/dist must be built before cargo test (cd web && npm run build)"
    );
    let (status, headers, body) = raw_request(app(), "GET", "/").await;
    assert_eq!(status, StatusCode::OK);
    let ct = header(&headers, "content-type").unwrap_or("");
    assert!(ct.contains("text/html"), "content-type={ct}");
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("<html") || text.contains("<!DOCTYPE") || text.contains("<!doctype"),
        "body should look like HTML"
    );
}

#[tokio::test]
async fn assets_served_with_mime_and_immutable_cache() {
    // Discover a real hashed asset from the embedded tree via index.html references,
    // or fall back to listing known vite outputs by probing common paths from index.
    let (_, _, index_bytes) = raw_request(app(), "GET", "/").await;
    let index = String::from_utf8_lossy(&index_bytes);
    let js_path = extract_asset_href(&index, ".js").expect("index.html should reference a JS asset");
    let css_path =
        extract_asset_href(&index, ".css").expect("index.html should reference a CSS asset");

    let (status, headers, body) = raw_request(app(), "GET", &js_path).await;
    assert_eq!(status, StatusCode::OK, "js {js_path}");
    assert!(!body.is_empty());
    let ct = header(&headers, "content-type").unwrap_or("");
    assert!(
        ct.contains("javascript") || ct.contains("ecmascript"),
        "js content-type={ct}"
    );
    let cache = header(&headers, "cache-control").unwrap_or("");
    assert!(
        cache.contains("immutable") && cache.contains("max-age=31536000"),
        "cache-control={cache}"
    );

    let (status, headers, body) = raw_request(app(), "GET", &css_path).await;
    assert_eq!(status, StatusCode::OK, "css {css_path}");
    assert!(!body.is_empty());
    let ct = header(&headers, "content-type").unwrap_or("");
    assert!(ct.contains("text/css"), "css content-type={ct}");
    let cache = header(&headers, "cache-control").unwrap_or("");
    assert!(cache.contains("immutable"), "css cache-control={cache}");
}

#[tokio::test]
async fn unknown_spa_route_falls_back_to_index() {
    let (status, headers, body) = raw_request(app(), "GET", "/board/some-project").await;
    assert_eq!(status, StatusCode::OK);
    let ct = header(&headers, "content-type").unwrap_or("");
    assert!(ct.contains("text/html"), "content-type={ct}");
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("<html") || text.contains("<!DOCTYPE") || text.contains("<!doctype"));
}

#[tokio::test]
async fn missing_asset_with_extension_is_404() {
    let (status, _, _) = raw_request(app(), "GET", "/assets/does-not-exist-xyz.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn api_unknown_route_is_404_not_spa() {
    let (status, headers, body) = raw_request(app(), "GET", "/api/nope-not-a-route").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Axum nest returns its own 404; body should not be the SPA HTML.
    let text = String::from_utf8_lossy(&body);
    assert!(
        !text.contains("<!DOCTYPE") && !text.contains("<html"),
        "API 404 must not return SPA HTML"
    );
    let _ = headers;
}

fn extract_asset_href(index_html: &str, ext: &str) -> Option<String> {
    // Match src="/assets/...." or href="/assets/...."
    for marker in ["src=\"", "href=\""] {
        let mut rest = index_html;
        while let Some(idx) = rest.find(marker) {
            rest = &rest[idx + marker.len()..];
            if let Some(end) = rest.find('"') {
                let path = &rest[..end];
                if path.starts_with("/assets/") && path.ends_with(ext) {
                    return Some(path.to_string());
                }
                rest = &rest[end + 1..];
            } else {
                break;
            }
        }
    }
    None
}
