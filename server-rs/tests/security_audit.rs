//! Regression coverage for security audit findings H4/H8/H9/H11/H12/L3/L4/M11/M13.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use existan::auth::{
    clamp_invite_expiry_hours, constant_time_eq_str, validate_password, AuthConfig,
    MIN_PASSWORD_LEN,
};
use existan::db::Db;
use existan::http_security::{is_blocked_ip, validate_webhook_url};
use existan::routes::test_router_with_auth;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::Mutex;
use tower::ServiceExt;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn is_blocked_ip_str(s: &str) -> bool {
    is_blocked_ip(s.parse::<IpAddr>().unwrap())
}

async fn request_json(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
    extra: &[(&str, &str)],
) -> (StatusCode, Value, Option<String>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header("cookie", format!("existan_session={c}"));
    }
    for (k, v) in extra {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let response = app.oneshot(req).await.unwrap();
    let status = response.status();
    let set_cookie = response
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.split(';')
                .next()
                .and_then(|p| p.strip_prefix("existan_session="))
                .map(|t| t.to_string())
        })
        .filter(|t| !t.is_empty());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::String(
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    };
    (status, value, set_cookie)
}

#[test]
fn l3_auth_fail_closed_on_garbage() {
    std::env::set_var("EXISTAN_AUTH", "maybe");
    let cfg = AuthConfig::from_env("127.0.0.1");
    assert!(cfg.enabled);
    std::env::remove_var("EXISTAN_AUTH");
}

#[test]
fn l4_min_password_len_is_12() {
    assert_eq!(MIN_PASSWORD_LEN, 12);
    assert!(validate_password("12345678901").is_err());
    assert!(validate_password("123456789012").is_ok());
}

#[test]
fn m13_invite_expiry_clamped() {
    assert!(clamp_invite_expiry_hours(Some(0)).is_err());
    assert!(clamp_invite_expiry_hours(Some(721)).is_err());
    assert_eq!(clamp_invite_expiry_hours(Some(24)).unwrap(), 24 * 3600);
}

#[test]
fn h8_h9_ssrf_blocks_private_ips() {
    assert!(is_blocked_ip_str("127.0.0.1"));
    assert!(is_blocked_ip_str("10.1.2.3"));
    assert!(is_blocked_ip_str("169.254.169.254"));
    assert!(is_blocked_ip_str("100.64.0.1"));
    assert!(!is_blocked_ip_str("8.8.8.8"));
    let err = validate_webhook_url("http://example.com/h").unwrap_err();
    assert!(err.to_lowercase().contains("http"));
}

#[test]
fn h4_setup_token_constant_time() {
    assert!(constant_time_eq_str("abc", "abc"));
    assert!(!constant_time_eq_str("abc", "abd"));
    assert!(!constant_time_eq_str("abc", "abcd"));
}

#[tokio::test]
async fn h4_setup_requires_token_when_env_set() {
    // Env mutation must be serialized across tests that call /auth/setup.
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("EXISTAN_SETUP_TOKEN", "one-time-secret-token");
    let app = test_router_with_auth(Db::open_in_memory().unwrap(), true);
    let (status, body, _) = request_json(
        app.clone(),
        "POST",
        "/api/auth/setup",
        Some(json!({
            "email": "admin@example.com",
            "password": "adminpass1234",
            "display_name": "Admin"
        })),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    let (status, body, cookie) = request_json(
        app,
        "POST",
        "/api/auth/setup",
        Some(json!({
            "email": "admin@example.com",
            "password": "adminpass1234",
            "display_name": "Admin",
            "setup_token": "one-time-secret-token"
        })),
        None,
        &[],
    )
    .await;
    std::env::remove_var("EXISTAN_SETUP_TOKEN");
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(cookie.is_some());
}

#[tokio::test]
async fn auth_me_reports_setup_token_required() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // Unset: needs setup but no token required.
    std::env::remove_var("EXISTAN_SETUP_TOKEN");
    let app = test_router_with_auth(Db::open_in_memory().unwrap(), true);
    let (status, body, _) =
        request_json(app.clone(), "GET", "/api/auth/me", None, None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["needs_setup"], true, "{body}");
    assert_eq!(body["setup_token_required"], false, "{body}");

    // Set: needs setup and token required.
    std::env::set_var("EXISTAN_SETUP_TOKEN", "host-issued-setup-token");
    let (status, body, _) =
        request_json(app.clone(), "GET", "/api/auth/me", None, None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["needs_setup"], true, "{body}");
    assert_eq!(body["setup_token_required"], true, "{body}");

    let (status, body, cookie) = request_json(
        app.clone(),
        "POST",
        "/api/auth/setup",
        Some(json!({
            "email": "admin@example.com",
            "password": "adminpass1234",
            "display_name": "Admin",
            "setup_token": "host-issued-setup-token"
        })),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let cookie = cookie.expect("session cookie");

    // After setup: flag clears even if env is still set.
    let (status, body, _) = request_json(
        app,
        "GET",
        "/api/auth/me",
        None,
        Some(&cookie),
        &[],
    )
    .await;
    std::env::remove_var("EXISTAN_SETUP_TOKEN");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["needs_setup"], false, "{body}");
    assert_eq!(body["setup_token_required"], false, "{body}");
}

#[tokio::test]
async fn m11_cross_site_cookie_mutation_rejected() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("EXISTAN_SETUP_TOKEN");
    let app = test_router_with_auth(Db::open_in_memory().unwrap(), true);
    let (status, body, cookie) = request_json(
        app.clone(),
        "POST",
        "/api/auth/setup",
        Some(json!({
            "email": "admin@example.com",
            "password": "adminpass1234",
            "display_name": "Admin"
        })),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let cookie = cookie.expect("cookie");

    let (status, body, _) = request_json(
        app,
        "POST",
        "/api/projects",
        Some(json!({ "name": "Evil", "prefix": "EVIL" })),
        Some(&cookie),
        &[("sec-fetch-site", "cross-site")],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn h12_login_generic_error_for_missing_user() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("EXISTAN_SETUP_TOKEN");
    let app = test_router_with_auth(Db::open_in_memory().unwrap(), true);
    let (_s, _b, _) = request_json(
        app.clone(),
        "POST",
        "/api/auth/setup",
        Some(json!({
            "email": "admin@example.com",
            "password": "adminpass1234",
            "display_name": "Admin"
        })),
        None,
        &[],
    )
    .await;

    let (status, body, _) = request_json(
        app.clone(),
        "POST",
        "/api/auth/login",
        Some(json!({
            "email": "missing@example.com",
            "password": "adminpass1234"
        })),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let msg = body["error"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(msg.contains("invalid"), "{body}");
    assert!(!msg.contains("not found"), "{body}");

    let (status2, body2, _) = request_json(
        app,
        "POST",
        "/api/auth/login",
        Some(json!({
            "email": "admin@example.com",
            "password": "wrong-password!"
        })),
        None,
        &[],
    )
    .await;
    assert_eq!(status2, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], body2["error"]);
}

#[tokio::test]
async fn m13_health_survives_without_panic() {
    let app = test_router_with_auth(Db::open_in_memory().unwrap(), false);
    let (status, body, _) = request_json(app, "GET", "/api/health", None, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
}
