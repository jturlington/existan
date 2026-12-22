use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use existan::db::Db;
use existan::routes::{test_router, test_router_with_auth};
use serde_json::{json, Value};
use tower::ServiceExt;

fn open_app() -> axum::Router {
    test_router(Db::open_in_memory().expect("db"))
}

fn auth_app() -> axum::Router {
    test_router_with_auth(Db::open_in_memory().expect("db"), true)
}

async fn json_request(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    json_request_cookie(app, method, uri, body, None).await
}

async fn json_request_cookie(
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

async fn setup_admin(app: axum::Router) -> (axum::Router, String) {
    let builder = Request::builder()
        .method("POST")
        .uri("/api/auth/setup")
        .header("content-type", "application/json");
    let req = builder
        .body(Body::from(
            serde_json::to_vec(&json!({
                "email": "admin@example.com",
                "password": "adminpass1234",
                "display_name": "Admin"
            }))
            .unwrap(),
        ))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let cookie = response
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.split(';')
                .next()
                .and_then(|p| p.strip_prefix("existan_session="))
                .map(|t| t.to_string())
        })
        .expect("session cookie");
    (app, cookie)
}

async fn invite_and_accept(
    app: axum::Router,
    admin_cookie: &str,
    email: &str,
    role: &str,
) -> (axum::Router, String) {
    let (status, body) = json_request_cookie(
        app.clone(),
        "POST",
        "/api/admin/invites",
        Some(json!({ "email": email, "role": role })),
        Some(admin_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let code = body["code"].as_str().expect("invite code").to_string();

    let builder = Request::builder()
        .method("POST")
        .uri("/api/auth/accept-invite")
        .header("content-type", "application/json");
    let req = builder
        .body(Body::from(
            serde_json::to_vec(&json!({
                "code": code,
                "email": email,
                "password": "memberpass12",
                "display_name": email
            }))
            .unwrap(),
        ))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED, "accept invite");
    let cookie = response
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.split(';')
                .next()
                .and_then(|p| p.strip_prefix("existan_session="))
                .map(|t| t.to_string())
        })
        .expect("member cookie");
    (app, cookie)
}

#[tokio::test]
async fn custom_field_crud_and_order() {
    let app = open_app();

    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "card",
            "label": "Environment",
            "field_type": "select",
            "options": ["Dev", "Staging", "Prod"],
            "required": true,
            "show_on_card": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["field"]["key"], "environment");
    assert_eq!(body["field"]["field_type"], "select");
    assert_eq!(body["field"]["required"], true);
    assert_eq!(body["field"]["show_on_card"], true);
    let env_id = body["field"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "card",
            "label": "Docs URL",
            "field_type": "url",
            "key": "docs_url"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let url_id = body["field"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "project",
            "label": "Owner Team",
            "field_type": "text"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = json_request(app.clone(), "GET", "/api/custom-fields", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["fields"].as_array().unwrap().len(), 3);

    let (status, body) = json_request(
        app.clone(),
        "GET",
        "/api/custom-fields?entity_type=card",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["fields"].as_array().unwrap().len(), 2);

    let (status, body) = json_request(
        app.clone(),
        "PUT",
        "/api/custom-fields/order",
        Some(json!({
            "entity_type": "card",
            "field_ids": [url_id, env_id]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let fields = body["fields"].as_array().unwrap();
    let card_fields: Vec<_> = fields
        .iter()
        .filter(|f| f["entity_type"] == "card")
        .collect();
    assert_eq!(card_fields[0]["id"], url_id);
    assert_eq!(card_fields[1]["id"], env_id);

    let (status, body) = json_request(
        app.clone(),
        "PATCH",
        &format!("/api/custom-fields/{env_id}"),
        Some(json!({ "label": "Env", "archived": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["field"]["archived_at"].as_str().is_some());

    let (status, body) = json_request(
        app.clone(),
        "GET",
        "/api/custom-fields?entity_type=card",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["fields"].as_array().unwrap().len(), 1);

    let (status, body) = json_request(
        app.clone(),
        "GET",
        "/api/custom-fields?entity_type=card&include_archived=true",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["fields"].as_array().unwrap().len(), 2);

    let (status, body) = json_request(
        app.clone(),
        "DELETE",
        &format!("/api/custom-fields/{url_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"], true);
}

#[tokio::test]
async fn custom_field_writes_require_admin() {
    let app = auth_app();
    let (app, admin_cookie) = setup_admin(app).await;
    let (app, member_cookie) =
        invite_and_accept(app, &admin_cookie, "member@example.com", "member").await;
    let (app, viewer_cookie) =
        invite_and_accept(app, &admin_cookie, "viewer@example.com", "viewer").await;

    for (label, cookie) in [("member", &member_cookie), ("viewer", &viewer_cookie)] {
        let (status, body) = json_request_cookie(
            app.clone(),
            "POST",
            "/api/custom-fields",
            Some(json!({
                "entity_type": "card",
                "label": "Nope",
                "field_type": "text"
            })),
            Some(cookie),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{label}: {body}");
    }

    // Members can still read definitions.
    let (status, _) = json_request_cookie(
        app.clone(),
        "GET",
        "/api/custom-fields",
        None,
        Some(&member_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn card_and_project_metadata_validation() {
    let app = open_app();

    let (status, body) = json_request(app.clone(), "GET", "/api/projects", None).await;
    assert_eq!(status, StatusCode::OK);
    let project_id = body["projects"][0]["id"].as_i64().unwrap();
    assert_eq!(body["projects"][0]["metadata"], json!({}));

    // Project field
    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "project",
            "label": "Cost Center",
            "field_type": "text",
            "required": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Card fields
    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "card",
            "label": "Environment",
            "field_type": "select",
            "options": ["Dev", "Prod"],
            "required": true,
            "show_on_card": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, _) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "card",
            "label": "Runbook",
            "field_type": "url"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "card",
            "label": "Score",
            "field_type": "number"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "card",
            "label": "Approved",
            "field_type": "boolean"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Creating a card without required select → 400
    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Needs env",
            "status": "todo"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let err = body["error"].as_str().unwrap_or("");
    assert!(err.contains("Environment") || err.contains("environment"), "{err}");

    // Invalid URL / number / select rejected
    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Bad meta",
            "status": "todo",
            "metadata": {
                "environment": "Prod",
                "runbook": "ftp://nope",
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Good meta",
            "status": "todo",
            "metadata": {
                "environment": "Prod",
                "runbook": "https://example.com/runbook",
                "score": "9",
                "approved": true
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["card"]["metadata"]["environment"], "Prod");
    assert_eq!(body["card"]["metadata"]["runbook"], "https://example.com/runbook");
    assert_eq!(body["card"]["metadata"]["score"], 9.0);
    assert_eq!(body["card"]["metadata"]["approved"], true);
    let card_id = body["card"]["id"].as_i64().unwrap();

    // Cannot clear required field on PATCH
    let (status, body) = json_request(
        app.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({
            "metadata": { "environment": "" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Column move without metadata must succeed (legacy-safe)
    let (status, body) = json_request(
        app.clone(),
        "GET",
        &format!("/api/columns?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let active_id = body["columns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["slug"] == "in_progress")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (status, body) = json_request(
        app.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({
            "column_id": active_id,
            "via": "drag"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["card"]["column_id"], active_id);
    assert_eq!(body["card"]["metadata"]["environment"], "Prod");

    // Project metadata PATCH
    let (status, body) = json_request(
        app.clone(),
        "PATCH",
        &format!("/api/projects/{project_id}"),
        Some(json!({
            "metadata": { "cost_center": "Platform" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["metadata"]["cost_center"], "Platform");

    // New project requires cost_center
    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "No Meta" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/projects",
        Some(json!({
            "name": "With Meta",
            "metadata": { "cost_center": "Growth" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["project"]["metadata"]["cost_center"], "Growth");
}

#[tokio::test]
async fn deleting_definition_leaves_orphan_metadata_keys() {
    let app = open_app();
    let (_status, body) = json_request(app.clone(), "GET", "/api/projects", None).await;
    let project_id = body["projects"][0]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/custom-fields",
        Some(json!({
            "entity_type": "card",
            "label": "Temp",
            "field_type": "text"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let field_id = body["field"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        app.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Keep key",
            "status": "todo",
            "metadata": { "temp": "hello" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, _) = json_request(
        app.clone(),
        "DELETE",
        &format!("/api/custom-fields/{field_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = json_request(
        app.clone(),
        "GET",
        &format!("/api/cards?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let card = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == card_id)
        .unwrap();
    assert_eq!(card["metadata"]["temp"], "hello");
}
