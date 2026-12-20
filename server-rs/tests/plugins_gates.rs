//! Lua plugin flow-gate integration tests (Step 1).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use existan::db::Db;
use existan::plugins::PluginEngine;
use existan::routes::test_router_with_plugins;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::io::Write;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

fn write_plugin(dir: &std::path::Path, name: &str, source: &str) {
    let mut f = std::fs::File::create(dir.join(name)).unwrap();
    f.write_all(source.as_bytes()).unwrap();
}

fn app_with_plugins(dir: &std::path::Path) -> axum::Router {
    let plugins = PluginEngine::shared_from_dir(dir);
    test_router_with_plugins(Db::open_in_memory().expect("db"), false, plugins)
}

fn app_empty() -> axum::Router {
    test_router_with_plugins(
        Db::open_in_memory().expect("db"),
        false,
        PluginEngine::shared_empty(),
    )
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

async fn mcp_call(
    app: axum::Router,
    token: &str,
    tool: &str,
    arguments: Value,
) -> (StatusCode, Value) {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    });
    json_request_auth(app, "POST", "/mcp", Some(body), Some(token)).await
}

fn mcp_tool_error_text(body: &Value) -> String {
    let content = body["result"]["content"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|c| c["text"].as_str())
        .unwrap_or("");
    content.to_string()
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
    assert_eq!(status, StatusCode::CREATED);
    let token = body["token"].as_str().unwrap().to_string();
    (router, token)
}

#[tokio::test]
async fn missing_plugins_dir_starts_cleanly() {
    let dir = tempdir().unwrap().path().join("absent");
    let router = app_with_plugins(&dir);
    let (status, body) = json_request(router, "GET", "/api/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["engine"], "rust-sqlite");
}

#[tokio::test]
async fn empty_plugins_dir_zero_overhead() {
    let dir = tempdir().unwrap();
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, active, _done) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "No plugins",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, _) = json_request(
        router,
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active, "via": "drag" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn before_card_move_wip_limit_blocks_and_allows() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "wip.lua",
        r#"
existan.on("before_card_move", function(ctx)
  local limit = ctx.to_column.wip_limit
  if limit ~= nil and ctx.to_column.card_count >= limit then
    return false, "Column at WIP capacity (" .. tostring(limit) .. ")"
  end
  return true
end)
"#,
    );
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, active, _done) = board_fixture(router).await;

    // Set active WIP limit to 1.
    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/columns/{active}"),
        Some(json!({ "wip_limit": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Fill active to capacity.
    let (status, _) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Occupies WIP",
            "column_id": active,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Waiting",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let waiting_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{waiting_id}"),
        Some(json!({ "column_id": active, "via": "drag" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "Column at WIP capacity (1)");
    assert_eq!(body["plugin"], "wip");

    // Raise limit and allow the move.
    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/columns/{active}"),
        Some(json!({ "wip_limit": 2 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = json_request(
        router,
        "PATCH",
        &format!("/api/cards/{waiting_id}"),
        Some(json!({ "column_id": active, "via": "drag" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["card"]["column_id"], active);
}

#[tokio::test]
async fn before_card_move_subtask_gate_for_done() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "subtasks.lua",
        r#"
existan.on("before_card_move", function(ctx)
  if ctx.to_column.stage_type == "done" and ctx.card.open_subtasks_count > 0 then
    return false, "Complete open subtasks before Done"
  end
  return true
end)
"#,
    );
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, _active, done) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Has subtasks",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/subtasks"),
        Some(json!({ "title": "Do the thing" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let subtask_id = body["subtask"]["id"].as_str().unwrap().to_string();

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": done })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "Complete open subtasks before Done");
    assert_eq!(body["plugin"], "subtasks");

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
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["card"]["column_id"], done);
}

#[tokio::test]
async fn before_card_claim_requires_tag_rest_and_mcp() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "claim_tag.lua",
        r#"
existan.on("before_card_claim", function(ctx)
  if not ctx.actor.is_agent then
    return true
  end
  for _, tag in ipairs(ctx.card.tags) do
    if tag.name == "agent-ready" then
      return true
    end
  end
  return false, "Agents may only claim cards tagged agent-ready"
end)
"#,
    );
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, _active, _done) = board_fixture(router).await;
    let (router, token) = create_agent(router, "GateBot").await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/tags",
        Some(json!({
            "project_id": project_id,
            "name": "agent-ready",
            "color_hex": "#22c55e"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let tag_id = body["tag"]["id"].as_str().unwrap().to_string();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "No tag",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let blocked_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Ready",
            "column_id": todo,
            "tag_ids": [tag_id],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let ready_id = body["card"]["id"].as_i64().unwrap();

    // REST claim blocked card -> 422
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{blocked_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["error"],
        "Agents may only claim cards tagged agent-ready"
    );
    assert_eq!(body["plugin"], "claim_tag");

    // MCP claim_card blocked
    let (status, body) = mcp_call(
        router.clone(),
        &token,
        "claim_card",
        json!({ "card_id": blocked_id, "ttl_seconds": 600 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true);
    let text = mcp_tool_error_text(&body);
    assert!(
        text.contains("Agents may only claim cards tagged agent-ready"),
        "mcp error text: {text}"
    );

    // claim-next should skip blocked and claim ready
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/projects/{project_id}/claim-next"),
        Some(json!({ "column_id": todo, "ttl_seconds": 600 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["claimed"], true);
    assert_eq!(body["card"]["id"], ready_id);

    // Release and re-seed for MCP claim_next_card
    let (status, _) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{ready_id}/release"),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = mcp_call(
        router,
        &token,
        "claim_next_card",
        json!({
            "project_id": project_id,
            "column_id": todo,
            "ttl_seconds": 600
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(body["result"]["isError"], true);
    let text = mcp_tool_error_text(&body);
    assert!(text.contains(&ready_id.to_string()) || text.contains("\"claimed\":true") || text.contains("Ready"),
        "expected claim_next success payload, got: {text}");
}

#[tokio::test]
async fn before_card_create_validates_fields() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "create_gate.lua",
        r#"
existan.on("before_card_create", function(ctx)
  if not ctx.card.title or #ctx.card.title < 3 then
    return false, "Title must be at least 3 characters"
  end
  if ctx.card.card_type == "bug" and (not ctx.card.description or #ctx.card.description == 0) then
    return { allow = false, reason = "Bug cards require a description" }
  end
  return true
end)
"#,
    );
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, _active, _done) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "ab",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "Title must be at least 3 characters");
    assert_eq!(body["plugin"], "create_gate");

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Crash",
            "work_type": "bug",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "Bug cards require a description");

    let (status, body) = json_request(
        router,
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Crash",
            "description": "repro steps",
            "work_type": "bug",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["card"]["title"], "Crash");
}

#[tokio::test]
async fn sandbox_and_broken_plugin_isolation() {
    let dir = tempdir().unwrap();
    write_plugin(dir.path(), "01_broken.lua", "function (((( not lua");
    write_plugin(
        dir.path(),
        "02_sandbox.lua",
        r#"
assert(io == nil, "io should be nil")
assert(os.execute == nil, "os.execute should be nil")
assert(loadfile == nil, "loadfile should be nil")
existan.on("before_card_create", function(ctx)
  return true
end)
"#,
    );
    write_plugin(
        dir.path(),
        "03_loop.lua",
        r#"
-- Registration itself must not hang; loop is only in a handler that we invoke carefully.
existan.on("before_card_move", function(ctx)
  while true do end
end)
"#,
    );

    let engine = PluginEngine::load_from_dir(dir.path());
    assert_eq!(engine.loaded_ok_count(), 2);
    let meta = engine.metadata();
    assert!(meta.iter().any(|m| m.id == "01_broken" && m.load_error.is_some()));

    // Sandbox probe via eval helper
    assert!(existan::plugins::eval_sandbox_snippet("return io").unwrap().is_null());
    let loop_err = existan::plugins::eval_sandbox_snippet("while true do end").unwrap_err();
    assert!(
        loop_err.contains("instruction/timeout") || loop_err.contains("aborted"),
        "{loop_err}"
    );

    // Server still serves with mixed plugins; create works via 02_sandbox.
    let router = test_router_with_plugins(
        Db::open_in_memory().expect("db"),
        false,
        Arc::new(std::sync::Mutex::new(engine)),
    );
    let (router, project_id, todo, active, _done) = board_fixture(router).await;
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Still works",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    // Move hits infinite-loop handler and aborts cleanly as rejection (handler error).
    let (status, body) = json_request(
        router,
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let err = body["error"].as_str().unwrap_or("");
    assert!(
        err.contains("instruction/timeout") || err.contains("aborted") || err.contains("plugin handler error"),
        "unexpected: {err}"
    );
}

#[tokio::test]
async fn baseline_empty_engine_has_no_regressions() {
    let _ = app_empty();
    let router = app_empty();
    let (status, _) = json_request(router, "GET", "/api/projects", None).await;
    assert_eq!(status, StatusCode::OK);
}
