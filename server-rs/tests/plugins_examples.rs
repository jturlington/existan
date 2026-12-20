//! Step 5: end-to-end tests for every starter plugin under plugins/examples/.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use existan::db::Db;
use existan::routes::test_router_with_plugins_dir;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tempfile::tempdir;
use tower::ServiceExt;

fn examples_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/examples")
}

fn router_with_example(filename: &str) -> axum::Router {
    let src = examples_dir().join(filename);
    assert!(
        src.is_file(),
        "missing example plugin at {} (run from repo with plugins/examples/)",
        src.display()
    );
    let dir = tempdir().unwrap();
    std::fs::copy(&src, dir.path().join(filename)).unwrap();
    // Keep tempdir alive for the router lifetime by leaking (tests are short-lived).
    let leaked: &'static Path = Box::leak(dir.keep().into_boxed_path());
    test_router_with_plugins_dir(Db::open_in_memory().expect("db"), leaked)
}

async fn json_request(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    json_request_auth(app, method, uri, body, None).await
}

async fn json_request_auth(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    bearer: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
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

async fn board_fixture(router: axum::Router) -> (axum::Router, i64, String, String, String) {
    let (status, body) = json_request(router.clone(), "GET", "/api/projects", None).await;
    assert_eq!(status, StatusCode::OK);
    let project_id = body["projects"][0]["id"].as_i64().unwrap();
    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/columns?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let todo = body["columns"][0]["id"].as_str().unwrap().to_string();
    let active = body["columns"][1]["id"].as_str().unwrap().to_string();
    let done = body["columns"][2]["id"].as_str().unwrap().to_string();
    (router, project_id, todo, active, done)
}

async fn create_agent(router: axum::Router, name: &str) -> (axum::Router, String) {
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/agents",
        Some(json!({ "name": name, "role": "member" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (router, body["token"].as_str().unwrap().to_string())
}

async fn create_card(
    router: axum::Router,
    project_id: i64,
    title: &str,
    column_id: &str,
) -> (axum::Router, i64) {
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": title,
            "column_id": column_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (router, body["card"]["id"].as_i64().unwrap())
}

#[tokio::test]
async fn example_wip_limit_rejects_fourth_card() {
    let router = router_with_example("wip-limit.lua");
    let (mut router, project_id, todo, active, _done) = board_fixture(router).await;

    for i in 1..=3 {
        let (r, _id) = create_card(
            router,
            project_id,
            &format!("WIP {i}"),
            &active,
        )
        .await;
        router = r;
    }

    let (router, waiting) = create_card(router, project_id, "Waiting", &todo).await;
    let (status, body) = json_request(
        router,
        "PATCH",
        &format!("/api/cards/{waiting}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "wip-limit");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("WIP capacity"),
        "{body}"
    );
}

#[tokio::test]
async fn example_done_requires_subtasks() {
    let router = router_with_example("done-requires-subtasks.lua");
    let (router, project_id, todo, _active, done) = board_fixture(router).await;
    let (router, card_id) = create_card(router, project_id, "Has work", &todo).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/subtasks"),
        Some(json!({ "title": "Ship it" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let subtask_id = body["subtask"]["id"].as_str().unwrap().to_string();

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "done-requires-subtasks");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("open subtask"),
        "{body}"
    );

    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}/subtasks/{subtask_id}"),
        Some(json!({ "is_done": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = json_request(
        router,
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["card"]["column_id"], done);
}

#[tokio::test]
async fn example_blocked_card_guard() {
    let router = router_with_example("blocked-card-guard.lua");
    let (router, project_id, todo, active, done) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/tags",
        Some(json!({
            "project_id": project_id,
            "name": "blocked",
            "color_hex": "#BE123C"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let tag_id = body["tag"]["id"].as_str().unwrap().to_string();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Blocked work",
            "column_id": todo,
            "tag_ids": [tag_id],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (router, token) = create_agent(router, "BlockBot").await;
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "blocked-card-guard");

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "blocked-card-guard");

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // Remove blocked tag and move/claim succeed.
    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "tag_ids": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = json_request_auth(
        router,
        "POST",
        &format!("/api/cards/{card_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn example_agent_tag_gate() {
    let router = router_with_example("agent-tag-gate.lua");
    let (router, project_id, todo, _active, _done) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/tags",
        Some(json!({
            "project_id": project_id,
            "name": "agent-ready",
            "color_hex": "#0B6E4F"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let tag_id = body["tag"]["id"].as_str().unwrap().to_string();

    let (router, plain_id) = create_card(router, project_id, "Human only", &todo).await;
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Agent ready",
            "column_id": todo,
            "tag_ids": [tag_id],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let ready_id = body["card"]["id"].as_i64().unwrap();

    let (router, token) = create_agent(router, "GateBot").await;

    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{plain_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "agent-tag-gate");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("agent-ready"),
        "{body}"
    );

    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{ready_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Humans (loopback local admin) can claim freely.
    let (router, human_card) = create_card(router, project_id, "Human claim", &todo).await;
    let (status, body) = json_request(
        router,
        "POST",
        &format!("/api/cards/{human_card}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn example_auto_triage() {
    let router = router_with_example("auto-triage.lua");
    let (router, project_id, todo, _a, _d) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "URGENT bug in auth",
            "description": "security concern in login",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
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
    let tag_names: Vec<String> = card["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_ascii_lowercase())
        .collect();
    assert!(tag_names.iter().any(|t| t == "urgent"), "{tag_names:?}");
    assert!(tag_names.iter().any(|t| t == "bug"), "{tag_names:?}");
    assert!(tag_names.iter().any(|t| t == "security"), "{tag_names:?}");

    let (status, body) = json_request(
        router,
        "GET",
        &format!("/api/cards/{card_id}/comments"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let comments = body["comments"].as_array().unwrap();
    assert!(
        comments.iter().any(|c| {
            c["body"]
                .as_str()
                .unwrap_or("")
                .contains("Auto-triage")
        }),
        "{comments:?}"
    );
}

#[tokio::test]
async fn example_audit_trail_kv_empty_events_are_json_array() {
    let router = router_with_example("audit-trail-kv.lua");
    let (router, _project_id, _todo, _active, _done) = board_fixture(router).await;

    let (status, body) = json_request(
        router,
        "GET",
        "/api/plugins/audit-trail-kv/recent",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 0);
    assert!(
        body["events"].is_array(),
        "empty events must be [] not {{}}, got {body}"
    );
    assert_eq!(body["events"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn example_audit_trail_kv() {
    let router = router_with_example("audit-trail-kv.lua");
    let (router, project_id, todo, active, _done) = board_fixture(router).await;
    let (router, card_id) = create_card(router, project_id, "Audited", &todo).await;

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (router, token) = create_agent(router, "AuditBot").await;
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = json_request(
        router,
        "GET",
        "/api/plugins/audit-trail-kv/recent?limit=20",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let events = body["events"].as_array().unwrap();
    assert!(
        events.iter().any(|e| e["type"] == "create" && e["card_id"] == card_id),
        "{events:?}"
    );
    assert!(
        events.iter().any(|e| e["type"] == "move" && e["to"] == "In Progress"),
        "{events:?}"
    );
    assert!(
        events.iter().any(|e| e["type"] == "claim" && e["actor"] == "AuditBot"),
        "{events:?}"
    );
}

#[tokio::test]
async fn example_standup_empty_lists_are_json_arrays() {
    let router = router_with_example("standup-mcp.lua");
    let (router, project_id, _todo, _active, _done) = board_fixture(router).await;

    let (status, body) = json_request(
        router,
        "GET",
        &format!("/api/plugins/standup-mcp/summary?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["in_progress"].is_array(),
        "empty in_progress must be [] not {{}}, got {body}"
    );
    assert!(
        body["blocked"].is_array(),
        "empty blocked must be [] not {{}}, got {body}"
    );
    assert!(
        body["done"].is_array(),
        "empty done must be [] not {{}}, got {body}"
    );
    assert_eq!(body["in_progress"].as_array().unwrap().len(), 0);
    assert_eq!(body["blocked"].as_array().unwrap().len(), 0);
    assert_eq!(body["done"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn example_standup_mcp_and_route() {
    let router = router_with_example("standup-mcp.lua");
    let (router, project_id, todo, active, done) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/tags",
        Some(json!({
            "project_id": project_id,
            "name": "blocked",
            "color_hex": "#BE123C"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let tag_id = body["tag"]["id"].as_str().unwrap().to_string();

    let (router, _id) = create_card(router, project_id, "Active work", &active).await;
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Blocked item",
            "column_id": todo,
            "tag_ids": [tag_id],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (router, _id) = create_card(router, project_id, "Finished", &done).await;

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/plugins/standup-mcp/summary?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["counts"]["in_progress"], 1);
    assert_eq!(body["counts"]["blocked"], 1);
    assert_eq!(body["counts"]["done"], 1);

    let (router, token) = create_agent(router, "StandupBot").await;
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list",
            "params": {}
        })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tools = body["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "standup_summary"));

    let (status, body) = json_request_auth(
        router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "standup_summary",
                "arguments": { "project_id": project_id }
            }
        })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"]["isError"], false);
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["counts"]["in_progress"], 1);
    assert_eq!(payload["counts"]["blocked"], 1);
    assert_eq!(payload["counts"]["done"], 1);
    assert_eq!(payload["requested_by"], "StandupBot");
}
