use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use existan::db::Db;
use existan::routes::test_router_with_auth;
use serde_json::{json, Value};
use tower::ServiceExt;

fn auth_app_from(db: Db) -> axum::Router {
    test_router_with_auth(db, true)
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
) -> (StatusCode, Value) {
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
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::String(
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    };
    (status, value)
}

fn project_ids(body: &Value) -> Vec<i64> {
    body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn open_mode_order_hide_archive_roundtrip() {
    let app = open_app();

    let (status, body) = request_raw(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "Alpha", "key_prefix": "ALP" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let alpha = body["project"]["id"].as_i64().unwrap();

    let (status, body) = request_raw(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "Beta", "key_prefix": "BET" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let beta = body["project"]["id"].as_i64().unwrap();

    let (status, body) = request_raw(app.clone(), "GET", "/api/projects", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let general = body["projects"][0]["id"].as_i64().unwrap();
    assert!(body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["hidden"] == false && p["archived"] == false));

    // Reorder: Beta, Alpha, General
    let (status, body) = request_raw(
        app.clone(),
        "PUT",
        "/api/projects/order",
        Some(json!({ "project_ids": [beta, alpha, general] })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(project_ids(&body), vec![beta, alpha, general]);

    let (status, body) = request_raw(app.clone(), "GET", "/api/projects", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(project_ids(&body), vec![beta, alpha, general]);

    // Hide Alpha
    let (status, body) = request_raw(
        app.clone(),
        "PATCH",
        &format!("/api/projects/{alpha}/preferences"),
        Some(json!({ "hidden": true })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["hidden"], true);

    // Rename + archive Beta
    let (status, body) = request_raw(
        app.clone(),
        "PATCH",
        &format!("/api/projects/{beta}"),
        Some(json!({
            "name": "Beta Renamed",
            "key_prefix": "BRN",
            "description": "shared notes",
            "archived": true
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["name"], "Beta Renamed");
    assert_eq!(body["project"]["key_prefix"], "BRN");
    assert_eq!(body["project"]["description"], "shared notes");
    assert_eq!(body["project"]["archived"], true);
    assert!(body["project"]["archived_at"].is_string());

    let (status, body) = request_raw(app.clone(), "GET", "/api/projects", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let by_id: std::collections::HashMap<i64, &Value> = body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["id"].as_i64().unwrap(), p))
        .collect();
    assert_eq!(by_id[&alpha]["hidden"], true);
    assert_eq!(by_id[&beta]["archived"], true);
    assert_eq!(by_id[&beta]["name"], "Beta Renamed");

    // Unarchive + unhide
    let (status, _) = request_raw(
        app.clone(),
        "PATCH",
        &format!("/api/projects/{beta}"),
        Some(json!({ "archived": false })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = request_raw(
        app.clone(),
        "PATCH",
        &format!("/api/projects/{alpha}/preferences"),
        Some(json!({ "hidden": false })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["hidden"], false);

    // Delete Alpha
    let (status, body) = request_raw(
        app.clone(),
        "DELETE",
        &format!("/api/projects/{alpha}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request_raw(app, "GET", "/api/projects", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!project_ids(&body).contains(&alpha));
}

#[tokio::test]
async fn preferences_isolated_between_users_viewer_can_reorder_and_hide() {
    let db = Db::open_in_memory().unwrap();
    let (_admin, admin_token) = db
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
    let app = auth_app_from(db);

    let (status, body) = request_raw(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "One", "key_prefix": "ONE" })),
        Some(&admin_token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let one = body["project"]["id"].as_i64().unwrap();

    let (status, body) = request_raw(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "Two", "key_prefix": "TWO" })),
        Some(&admin_token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let two = body["project"]["id"].as_i64().unwrap();

    let (status, body) = request_raw(
        app.clone(),
        "GET",
        "/api/projects",
        None,
        Some(&admin_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let general = body["projects"][0]["id"].as_i64().unwrap();

    // Viewer reorders: Two, One, General
    let (status, body) = request_raw(
        app.clone(),
        "PUT",
        "/api/projects/order",
        Some(json!({ "project_ids": [two, one, general] })),
        Some(&viewer_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(project_ids(&body), vec![two, one, general]);

    // Member keeps creation order (isolated)
    let (status, body) = request_raw(
        app.clone(),
        "GET",
        "/api/projects",
        None,
        Some(&member_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(project_ids(&body), vec![general, one, two]);

    // Viewer hides One — member still sees it unhidden
    let (status, body) = request_raw(
        app.clone(),
        "PATCH",
        &format!("/api/projects/{one}/preferences"),
        Some(json!({ "hidden": true })),
        Some(&viewer_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["hidden"], true);

    let (status, body) = request_raw(
        app.clone(),
        "GET",
        "/api/projects",
        None,
        Some(&member_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let member_one = body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == one)
        .unwrap();
    assert_eq!(member_one["hidden"], false);

    // Viewer cannot archive (shared mutation)
    let (status, _) = request_raw(
        app.clone(),
        "PATCH",
        &format!("/api/projects/{two}"),
        Some(json!({ "archived": true })),
        Some(&viewer_token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Member can archive (shared)
    let (status, body) = request_raw(
        app.clone(),
        "PATCH",
        &format!("/api/projects/{two}"),
        Some(json!({ "archived": true, "description": "parked" })),
        Some(&member_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["archived"], true);

    // Both users see shared archive
    let (status, body) = request_raw(
        app.clone(),
        "GET",
        "/api/projects",
        None,
        Some(&viewer_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let viewer_two = body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == two)
        .unwrap();
    assert_eq!(viewer_two["archived"], true);
    assert_eq!(viewer_two["description"], "parked");

    // Viewer can still unhide own preference
    let (status, body) = request_raw(
        app,
        "PATCH",
        &format!("/api/projects/{one}/preferences"),
        Some(json!({ "hidden": false })),
        Some(&viewer_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["hidden"], false);
}
