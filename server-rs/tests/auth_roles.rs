use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use existan::db::Db;
use existan::routes::test_router_with_auth;
use serde_json::{json, Value};
use std::path::PathBuf;
use tower::ServiceExt;

fn auth_app() -> axum::Router {
    test_router_with_auth(Db::open_in_memory().expect("db"), true)
}

fn open_app() -> axum::Router {
    test_router_with_auth(Db::open_in_memory().expect("db"), false)
}

async fn request_raw(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: Option<&str>,
) -> (StatusCode, Value, Option<String>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header("cookie", format!("existan_session={c}"));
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

async fn setup_admin(app: axum::Router) -> (axum::Router, String) {
    let (status, body, cookie) = request_raw(
        app.clone(),
        "POST",
        "/api/auth/setup",
        Some(json!({
            "email": "admin@example.com",
            "password": "adminpass1234",
            "display_name": "Admin"
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["user"]["role"], "admin");
    let cookie = cookie.expect("session cookie");
    (app, cookie)
}

#[tokio::test]
async fn open_mode_still_local_admin() {
    let (status, body, _) = request_raw(open_app(), "GET", "/api/auth/me", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["mode"], "open");
    assert_eq!(body["needs_setup"], false);
    assert_eq!(body["user"]["email"], "local@existan.local");
}

#[tokio::test]
async fn first_run_setup_login_logout() {
    let app = auth_app();
    let (status, body, _) = request_raw(app.clone(), "GET", "/api/auth/me", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], false);
    assert_eq!(body["mode"], "auth");
    assert_eq!(body["needs_setup"], true);

    let (app, cookie) = setup_admin(app).await;

    let (status, body, _) =
        request_raw(app.clone(), "GET", "/api/auth/me", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["needs_setup"], false);
    assert_eq!(body["user"]["email"], "admin@example.com");

    // Second setup rejected
    let (status, _, _) = request_raw(
        app.clone(),
        "POST",
        "/api/auth/setup",
        Some(json!({
            "email": "other@example.com",
            "password": "adminpass1234"
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _, _) =
        request_raw(app.clone(), "POST", "/api/auth/logout", Some(json!({})), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body, _) =
        request_raw(app.clone(), "GET", "/api/auth/me", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], false);

    let (status, body, cookie2) = request_raw(
        app.clone(),
        "POST",
        "/api/auth/login",
        Some(json!({
            "email": "admin@example.com",
            "password": "adminpass1234"
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(cookie2.is_some());
}

#[tokio::test]
async fn bad_password_is_401() {
    let (app, _) = setup_admin(auth_app()).await;
    let (status, body, _) = request_raw(
        app,
        "POST",
        "/api/auth/login",
        Some(json!({
            "email": "admin@example.com",
            "password": "wrong-password"
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body["error"].as_str().unwrap().contains("Invalid"));
}

#[tokio::test]
async fn expired_session_is_logged_out() {
    let db = Db::open_in_memory().unwrap();
    let (user, _) = db
        .setup_admin("admin@example.com", "Admin", "adminpass1234")
        .unwrap();
    let expired = db.create_expired_session_for_tests(&user.id).unwrap();
    let app = test_router_with_auth(db, true);

    let (status, body, _) =
        request_raw(app, "GET", "/api/auth/me", None, Some(&expired)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], false);
}

#[tokio::test]
async fn role_enforcement_viewer_member_admin() {
    let db = Db::open_in_memory().unwrap();
    let (admin, admin_token) = db
        .setup_admin("admin@example.com", "Admin", "adminpass1234")
        .unwrap();
    let viewer = db
        .create_user_with_password("viewer@example.com", "Viewer", "viewerpass12", "viewer")
        .unwrap();
    let viewer_token = db.create_session(&viewer.id).unwrap();
    let member = db
        .create_user_with_password("member@example.com", "Member", "memberpass12", "member")
        .unwrap();
    let member_token = db.create_session(&member.id).unwrap();
    let _ = admin;
    let app = test_router_with_auth(db, true);

    // Viewer can read projects
    let (status, _, _) =
        request_raw(app.clone(), "GET", "/api/projects", None, Some(&viewer_token)).await;
    assert_eq!(status, StatusCode::OK);

    // Viewer cannot create cards
    let (status, _, _) = request_raw(
        app.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": 1,
            "title": "Nope",
            "status": "todo"
        })),
        Some(&viewer_token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Member can create cards
    let (status, body, _) = request_raw(
        app.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": 1,
            "title": "Member card",
            "status": "todo"
        })),
        Some(&member_token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Member can create projects (shared project mutations: admin + member)
    let (status, body, _) = request_raw(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "Member Project" })),
        Some(&member_token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Viewer cannot create projects
    let (status, _, _) = request_raw(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "Viewer Project" })),
        Some(&viewer_token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Member cannot list admin users
    let (status, _, _) = request_raw(
        app.clone(),
        "GET",
        "/api/admin/users",
        None,
        Some(&member_token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Admin can create projects
    let (status, body, _) = request_raw(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "Admin Project" })),
        Some(&admin_token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn invite_redeem_and_replay() {
    let (app, admin_cookie) = setup_admin(auth_app()).await;

    let (status, body, _) = request_raw(
        app.clone(),
        "POST",
        "/api/admin/invites",
        Some(json!({ "role": "member" })),
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let code = body["code"].as_str().unwrap().to_string();
    assert!(body["invite_url"].as_str().unwrap().contains(&code));

    let (status, body, member_cookie) = request_raw(
        app.clone(),
        "POST",
        "/api/auth/accept-invite",
        Some(json!({
            "code": code,
            "email": "member@example.com",
            "password": "memberpass12",
            "display_name": "Member"
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["user"]["role"], "member");
    assert!(member_cookie.is_some());

    // Replay rejected
    let (status, _, _) = request_raw(
        app.clone(),
        "POST",
        "/api/auth/accept-invite",
        Some(json!({
            "code": code,
            "email": "other@example.com",
            "password": "memberpass12"
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn password_change() {
    let (app, cookie) = setup_admin(auth_app()).await;
    let (status, body, _) = request_raw(
        app.clone(),
        "POST",
        "/api/auth/password",
        Some(json!({
            "current_password": "adminpass1234",
            "new_password": "newadminpass1"
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _, _) = request_raw(
        app.clone(),
        "POST",
        "/api/auth/login",
        Some(json!({
            "email": "admin@example.com",
            "password": "adminpass1234"
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = request_raw(
        app,
        "POST",
        "/api/auth/login",
        Some(json!({
            "email": "admin@example.com",
            "password": "newadminpass1"
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn last_admin_lockout_protected() {
    let (app, cookie) = setup_admin(auth_app()).await;
    let (status, body, _) =
        request_raw(app.clone(), "GET", "/api/admin/users", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let admin_id = body["users"][0]["id"].as_str().unwrap().to_string();

    let (status, body, _) = request_raw(
        app.clone(),
        "PATCH",
        &format!("/api/admin/users/{admin_id}"),
        Some(json!({ "role": "member" })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .to_ascii_lowercase()
        .contains("last"));

    let (status, body, _) = request_raw(
        app,
        "PATCH",
        &format!("/api/admin/users/{admin_id}"),
        Some(json!({ "is_active": false })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn existing_db_upgrade_from_local_users() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE local_users (
               id TEXT PRIMARY KEY,
               email TEXT NOT NULL UNIQUE,
               display_name TEXT NOT NULL,
               role TEXT NOT NULL DEFAULT 'admin',
               created_at TEXT NOT NULL
             );
             INSERT INTO local_users (id, email, display_name, role, created_at)
             VALUES ('aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee', 'legacy@example.com',
                     'Legacy', 'member', '2026-01-01T00:00:00Z');
             CREATE TABLE projects (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               name TEXT NOT NULL,
               created_at TEXT NOT NULL,
               key_prefix TEXT NOT NULL UNIQUE,
               next_seq INTEGER NOT NULL DEFAULT 1
             );
             INSERT INTO projects (name, created_at, key_prefix, next_seq)
             VALUES ('General', '2026-01-01T00:00:00Z', 'GEN', 1);",
        )
        .unwrap();
    }
    let db = Db::open(&path).unwrap();
    let users = db.list_users().unwrap();
    assert!(users.iter().any(|u| u.email == "legacy@example.com"));
    assert!(db.needs_setup().unwrap());
    let _ = PathBuf::from(&path);
}
