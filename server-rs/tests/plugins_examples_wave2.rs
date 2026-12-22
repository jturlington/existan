//! Wave 2: end-to-end tests for the 10 additional starter plugins.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use existan::db::Db;
use existan::models::LOCAL_USER_ID;
use existan::routes::test_router_with_plugins_dir;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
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
    let leaked: &'static Path = Box::leak(dir.keep().into_boxed_path());
    test_router_with_plugins_dir(Db::open_in_memory().expect("db"), leaked)
}

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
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

async fn create_agent(router: axum::Router, name: &str) -> (axum::Router, String, String) {
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/agents",
        Some(json!({ "name": name, "role": "member" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let token = body["token"].as_str().unwrap().to_string();
    let id = body["agent"]["id"].as_str().unwrap().to_string();
    (router, token, id)
}

async fn create_card(
    router: axum::Router,
    project_id: i64,
    title: &str,
    column_id: &str,
) -> (axum::Router, i64, String) {
    create_card_with(
        router,
        json!({
            "project_id": project_id,
            "title": title,
            "column_id": column_id,
        }),
    )
    .await
}

async fn create_card_with(
    router: axum::Router,
    body: Value,
) -> (axum::Router, i64, String) {
    let (status, resp) = json_request(router.clone(), "POST", "/api/cards", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{resp}");
    let id = resp["card"]["id"].as_i64().unwrap();
    let key = resp["card"]["display_key"]
        .as_str()
        .or_else(|| resp["card"]["key"].as_str())
        .unwrap_or("")
        .to_string();
    (router, id, key)
}

async fn mcp_tools_list(router: axum::Router, token: &str) -> (axum::Router, Value) {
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
        Some(token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    (router, body)
}

async fn mcp_tools_call(
    router: axum::Router,
    token: &str,
    name: &str,
    arguments: Value,
) -> (StatusCode, Value) {
    json_request_auth(
        router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })),
        Some(token),
    )
    .await
}

fn mcp_payload(body: &Value) -> Value {
    assert_eq!(body["result"]["isError"], false, "{body}");
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn wave2_duplicate_card_guard() {
    let router = router_with_example("duplicate-card-guard.lua");
    let (router, project_id, todo, _active, done) = board_fixture(router).await;

    let (router, _id, key) = create_card(router, project_id, "Fix Login Bug!!", &todo).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "  fix   login bug  ",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "duplicate-card-guard");
    assert!(
        body["error"].as_str().unwrap_or("").contains(&key),
        "{body}"
    );

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{_id}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = json_request(
        router,
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "fix login bug",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn wave2_ready_definition_gate() {
    let router = router_with_example("ready-definition-gate.lua");
    let (router, project_id, todo, active, _done) = board_fixture(router).await;

    let (router, card_id, _) = create_card(router, project_id, "Underspecified", &todo).await;

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "ready-definition-gate");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("description"),
        "{body}"
    );

    // Description must be saved before the move gate re-reads the card.
    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "description": "Enough detail to start work" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (router, short_id, _) = create_card_with(
        router,
        json!({
            "project_id": project_id,
            "title": "Short desc claim",
            "column_id": todo,
            "description": "tiny",
        }),
    )
    .await;
    let (router, token, _) = create_agent(router, "ReadyBot").await;
    let (status, body) = json_request_auth(
        router,
        "POST",
        &format!("/api/cards/{short_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "ready-definition-gate");
}

#[tokio::test]
async fn wave2_dependency_gate() {
    let router = router_with_example("dependency-gate.lua");
    let (router, project_id, todo, active, done) = board_fixture(router).await;

    let (router, card_a, _) = create_card(router, project_id, "Blocker A", &todo).await;
    let (router, card_b, _) = create_card(router, project_id, "Blocked B", &todo).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_a}/dependencies"),
        Some(json!({
            "source_card_id": card_a,
            "target_card_id": card_b,
            "relation_type": "blocks",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (router, token, _) = create_agent(router, "DepBot").await;
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_b}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "dependency-gate");

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_b}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_a}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = json_request(
        router,
        "PATCH",
        &format!("/api/cards/{card_b}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn wave2_agent_done_evidence() {
    let router = router_with_example("agent-done-evidence.lua");
    let (router, project_id, todo, _active, done) = board_fixture(router).await;
    let (router, card_id, _) = create_card(router, project_id, "Needs evidence", &todo).await;
    let (router, token, _) = create_agent(router, "EvidenceBot").await;

    let (status, body) = json_request_auth(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "agent-done-evidence");

    let (status, _) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/comments"),
        Some(json!({ "body": "working" })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, body) = json_request_auth(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (status, _) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/comments"),
        Some(json!({ "body": "Evidence: cargo test passed" })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, body) = json_request_auth(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (router, human_card, _) = create_card(router, project_id, "Human done", &todo).await;
    let (status, body) = json_request(
        router,
        "PATCH",
        &format!("/api/cards/{human_card}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn wave2_agent_claim_cap() {
    let router = router_with_example("agent-claim-cap.lua");
    let (router, project_id, todo, _a, _d) = board_fixture(router).await;
    let (router, c1, _) = create_card(router, project_id, "Claim 1", &todo).await;
    let (router, c2, _) = create_card(router, project_id, "Claim 2", &todo).await;
    let (router, c3, _) = create_card(router, project_id, "Claim 3", &todo).await;
    let (router, token, _) = create_agent(router, "CapBot").await;

    for id in [c1, c2] {
        let (status, body) = json_request_auth(
            router.clone(),
            "POST",
            &format!("/api/cards/{id}/claim"),
            Some(json!({ "ttl_seconds": 600 })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{c3}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["plugin"], "agent-claim-cap");

    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{c1}/claim"),
        Some(json!({ "ttl_seconds": 900 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (router, h1, _) = create_card(router, project_id, "Human 1", &todo).await;
    let (router, h2, _) = create_card(router, project_id, "Human 2", &todo).await;
    let (router, h3, _) = create_card(router, project_id, "Human 3", &todo).await;
    for id in [h1, h2, h3] {
        let (status, body) = json_request(
            router.clone(),
            "POST",
            &format!("/api/cards/{id}/claim"),
            Some(json!({ "ttl_seconds": 600 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "human claim {id}: {body}");
    }
}

#[tokio::test]
async fn wave2_claim_assigns_owner() {
    let router = router_with_example("claim-assigns-owner.lua");
    let (router, project_id, todo, _a, _d) = board_fixture(router).await;

    let (router, unassigned, _) = create_card(router, project_id, "Unassigned", &todo).await;
    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{unassigned}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // After-hooks run after the claim response is built — re-fetch.
    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let card = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == unassigned)
        .unwrap();
    assert_eq!(card["assignee_id"], LOCAL_USER_ID);

    let (router, preassigned, _) = create_card(router, project_id, "Preassigned", &todo).await;
    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{preassigned}"),
        Some(json!({
            "assignee_type": "user",
            "assignee_id": LOCAL_USER_ID,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{preassigned}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let card = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == preassigned)
        .unwrap();
    assert_eq!(card["assignee_id"], LOCAL_USER_ID);

    let (router, agent_card, _) = create_card(router, project_id, "Agent claim", &todo).await;
    let (router, token, _) = create_agent(router, "AssignBot").await;
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{agent_card}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = json_request(
        router,
        "GET",
        &format!("/api/cards?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let card = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == agent_card)
        .unwrap();
    assert!(
        card["assignee_id"].is_null(),
        "agent claim must not set assignee: {card}"
    );
}

#[tokio::test]
async fn wave2_reopen_tracker() {
    let router = router_with_example("reopen-tracker.lua");
    let (router, project_id, todo, active, done) = board_fixture(router).await;
    let (router, card_id, _) = create_card(router, project_id, "Reopen me", &todo).await;

    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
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
    // Tag is applied in after_card_move — re-fetch.
    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let card = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == card_id)
        .unwrap();
    let tags: Vec<String> = card["tags"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|t| t["name"].as_str().map(|s| s.to_ascii_lowercase()))
        .collect();
    assert!(tags.iter().any(|t| t == "reopened"), "{tags:?}");

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards/{card_id}/comments"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["comments"].as_array().unwrap().iter().any(|c| {
            c["body"]
                .as_str()
                .unwrap_or("")
                .contains("Reopened (count: 1)")
        }),
        "{body}"
    );

    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": todo })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/plugins/reopen-tracker/reopened?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["cards"].is_array());
    assert_eq!(body["cards"][0]["reopen_count"], 2);

    // Empty filter project with no reopens → []
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/projects",
        Some(json!({ "name": "Empty Reopen Proj", "key_prefix": "ERP" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let empty_pid = body["project"]["id"].as_i64().unwrap();
    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/plugins/reopen-tracker/reopened?project_id={empty_pid}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["cards"].is_array(), "{body}");
    assert_eq!(body["cards"].as_array().unwrap().len(), 0);

    let (router, token, _) = create_agent(router, "ReopenBot").await;
    let (router, list_body) = mcp_tools_list(router, &token).await;
    let tools = list_body["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "reopened_cards"));

    let (status, body) = mcp_tools_call(
        router,
        &token,
        "reopened_cards",
        json!({ "project_id": project_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload = mcp_payload(&body);
    assert_eq!(payload["cards"][0]["reopen_count"], 2);
}

#[tokio::test]
async fn wave2_cycle_time_metrics() {
    let router = router_with_example("cycle-time-metrics.lua");
    let (router, project_id, todo, active, done) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/plugins/cycle-time-metrics/metrics?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["completed"], 0);
    assert!(body["items"].is_array());
    assert_eq!(body["items"].as_array().unwrap().len(), 0);

    let (router, card_id, _) = create_card(router, project_id, "Timed card", &todo).await;
    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/plugins/cycle-time-metrics/metrics?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["completed"], 1);
    let avg_cycle = body["avg_cycle_seconds"].as_f64().unwrap_or(-1.0);
    let avg_lead = body["avg_lead_seconds"].as_f64().unwrap_or(-1.0);
    assert!(avg_lead >= avg_cycle, "lead {avg_lead} < cycle {avg_cycle}");

    let (router, token, _) = create_agent(router, "FlowBot").await;
    let (status, body) = mcp_tools_call(
        router,
        &token,
        "flow_metrics",
        json!({ "project_id": project_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload = mcp_payload(&body);
    assert_eq!(payload["completed"], 1);
    assert!(payload["items"].is_array());
}

#[tokio::test]
async fn wave2_aging_wip_report() {
    let router = router_with_example("aging-wip-report.lua");
    let (router, project_id, todo, active, _done) = board_fixture(router).await;
    let (router, _card_id, key) = create_card(router, project_id, "Aging WIP", &active).await;

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/plugins/aging-wip-report/aging?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["cards"].is_array());
    assert!(
        body["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["key"] == key),
        "{body}"
    );

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!(
            "/api/plugins/aging-wip-report/aging?project_id={project_id}&stale_hours=0"
        ),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stale = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["key"] == key)
        .unwrap();
    assert_eq!(stale["is_stale"], true);

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/plugins/aging-wip-report/flag-stale",
        Some(json!({ "project_id": project_id, "stale_hours": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["flagged_count"].as_i64().unwrap() >= 1);
    assert!(body["flagged_keys"].is_array());
    assert!(
        body["flagged_keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k == &key),
        "{body}"
    );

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
        .find(|c| c["display_key"] == key || c["key"] == key)
        .or_else(|| {
            body["cards"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["title"] == "Aging WIP")
        })
        .unwrap();
    let tag_names: Vec<String> = card["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_ascii_lowercase())
        .collect();
    assert!(tag_names.iter().any(|t| t == "stale"), "{tag_names:?}");

    let (router, token, _) = create_agent(router, "AgingBot").await;
    let (status, body) = mcp_tools_call(
        router,
        &token,
        "aging_wip",
        json!({ "project_id": project_id, "stale_hours": 0 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload = mcp_payload(&body);
    assert!(payload["cards"].is_array());
    let _ = todo;
}

#[tokio::test]
async fn wave2_webhook_notifier() {
    let _guard = env_lock().lock().unwrap();
    std::env::remove_var("EXISTAN_PLUGIN_HTTP_ALLOWLIST");

    let router = router_with_example("webhook-notifier.lua");
    let (router, project_id, todo, active, _done) = board_fixture(router).await;
    let (router, card_id, _) = create_card(router, project_id, "Webhook Card", &todo).await;

    // Unconfigured / no allowlist: move still succeeds; status may record error after config.
    let (status, body) = json_request(
        router.clone(),
        "PUT",
        "/api/plugins/webhook-notifier/config",
        Some(json!({
            "url": "http://127.0.0.1:9/hook",
            "format": "generic",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = json_request(
        router.clone(),
        "GET",
        "/api/plugins/webhook-notifier/status",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], true);
    assert_eq!(body["format"], "generic");
    assert!(body["last_delivery"].is_object(), "{body}");
    assert_eq!(body["last_delivery"]["ok"], false);
    let err = body["last_delivery"]["error"].as_str().unwrap_or("");
    assert!(
        err.contains("EXISTAN_PLUGIN_HTTP_ALLOWLIST") || err.contains("not allowed"),
        "{body}"
    );

    // Allowlisted local listener receives delivery (accept several events).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let port = addr.port();
    let received = std::sync::Arc::new(Mutex::new(String::new()));
    let received_bg = received.clone();
    std::thread::spawn(move || {
        listener.set_nonblocking(false).ok();
        for _ in 0..8 {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                {
                    let mut guard = received_bg.lock().unwrap();
                    guard.push_str(&req);
                    guard.push_str("\n---\n");
                }
                let body = b"{\"ok\":true}";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    std::str::from_utf8(body).unwrap()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        }
    });

    std::env::set_var("EXISTAN_PLUGIN_HTTP_ALLOW_PRIVATE", "1");
    std::env::set_var(
        "EXISTAN_PLUGIN_HTTP_ALLOWLIST",
        format!("127.0.0.1:{port}"),
    );

    let (status, body) = json_request(
        router.clone(),
        "PUT",
        "/api/plugins/webhook-notifier/config",
        Some(json!({
            "url": format!("http://127.0.0.1:{port}/hook"),
            "format": "generic",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (router, new_id, _) =
        create_card(router, project_id, "Delivered Title Unique", &todo).await;
    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{new_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for _ in 0..40 {
        if received.lock().unwrap().contains("Delivered Title Unique") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let captured = received.lock().unwrap().clone();
    assert!(
        captured.contains("Delivered Title Unique"),
        "webhook body missing title: {captured}"
    );

    let (status, body) = json_request(
        router,
        "GET",
        "/api/plugins/webhook-notifier/status",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["last_delivery"]["ok"], true, "{body}");

    std::env::remove_var("EXISTAN_PLUGIN_HTTP_ALLOWLIST");
}
