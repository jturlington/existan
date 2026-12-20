//! Step 2: after-hooks, board API, KV store, recursion guard.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use existan::db::Db;
use existan::plugins::PluginEngine;
use existan::routes::test_router_with_plugins_dir;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::io::Write;
use tempfile::tempdir;
use tower::ServiceExt;

fn write_plugin(dir: &std::path::Path, name: &str, source: &str) {
    let mut f = std::fs::File::create(dir.join(name)).unwrap();
    f.write_all(source.as_bytes()).unwrap();
}

fn app_with_plugins(dir: &std::path::Path) -> axum::Router {
    test_router_with_plugins_dir(Db::open_in_memory().expect("db"), dir)
}

async fn json_request(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req = if let Some(b) = body {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap()
    } else {
        Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap()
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

#[tokio::test]
async fn after_card_create_auto_tags_and_comments() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "urgent.lua",
        r#"
existan.on("after_card_create", function(ctx)
  local title = string.lower(ctx.card.title or "")
  if string.find(title, "urgent", 1, true) then
    existan.cards.add_tag(ctx.card.id, "urgent")
    existan.comments.add(ctx.card.id, "Flagged as urgent by plugin")
  end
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
            "title": "URGENT: fix prod",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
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
    let tags = card["tags"].as_array().unwrap();
    assert!(
        tags.iter().any(|t| t["name"] == "urgent"),
        "expected urgent tag, got {tags:?}"
    );

    let (status, body) = json_request(
        router,
        "GET",
        &format!("/api/cards/{card_id}/comments"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let comments = body["comments"].as_array().unwrap();
    assert!(
        comments
            .iter()
            .any(|c| c["body"] == "Flagged as urgent by plugin"),
        "expected plugin comment, got {comments:?}"
    );
}

#[tokio::test]
async fn after_card_move_persists_kv_counts_across_requests() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "counter.lua",
        r#"
existan.on("after_card_move", function(ctx)
  local key = "moves:" .. tostring(ctx.project.id)
  local n = existan.kv.get(key) or 0
  existan.kv.set(key, n + 1)
  existan.cards.set_metadata(ctx.card.id, "move_count", n + 1)
end)
"#,
    );
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, active, _done) = board_fixture(router).await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Count me",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Second request / new engine instance would lose in-memory state — KV is SQLite.
    // Same process DB: read metadata written from kv-driven counter.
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
    assert_eq!(card["metadata"]["move_count"], 1);

    let (status, _) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": todo })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = json_request(
        router,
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
    assert_eq!(card["metadata"]["move_count"], 2);
}

#[tokio::test]
async fn plugin_kv_is_isolated_between_plugins() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "alpha.lua",
        r#"
existan.on("after_card_create", function(ctx)
  existan.kv.set("secret", "alpha-value")
  existan.kv.set("shared_name", "from-alpha")
end)
"#,
    );
    write_plugin(
        dir.path(),
        "beta.lua",
        r#"
existan.on("after_card_create", function(ctx)
  -- Must not see alpha's keys
  local leaked = existan.kv.get("secret")
  if leaked ~= nil then
    error("beta saw alpha secret: " .. tostring(leaked))
  end
  existan.kv.set("secret", "beta-value")
  local keys = existan.kv.list()
  for _, k in ipairs(keys) do
    if k == "shared_name" then
      error("beta listed alpha key shared_name")
    end
  end
  existan.cards.set_metadata(ctx.card.id, "beta_secret", existan.kv.get("secret"))
end)
"#,
    );
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, _a, _d) = board_fixture(router).await;
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "KV isolation",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router,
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
    assert_eq!(card["metadata"]["beta_secret"], "beta-value");
}

#[tokio::test]
async fn after_comment_and_release_fire_with_ctx() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "observe.lua",
        r#"
existan.on("after_comment_create", function(ctx)
  assert(ctx.event == "after_comment_create")
  assert(ctx.comment ~= nil)
  assert(ctx.comment.body ~= nil)
  existan.kv.set("last_comment", ctx.comment.body)
  existan.cards.set_metadata(ctx.card.id, "last_comment_body", ctx.comment.body)
end)

existan.on("after_card_release", function(ctx)
  assert(ctx.event == "after_card_release")
  assert(ctx.column ~= nil)
  existan.cards.set_metadata(ctx.card.id, "released", true)
end)
"#,
    );
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, _a, _d) = board_fixture(router).await;
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Observe me",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, _) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/comments"),
        Some(json!({ "body": "hello from human" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/release"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = json_request(
        router,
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
    assert_eq!(card["metadata"]["last_comment_body"], "hello from human");
    assert_eq!(card["metadata"]["released"], true);
}

#[tokio::test]
async fn recursion_guard_stops_infinite_after_move() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "bounce.lua",
        r#"
existan.on("after_card_move", function(ctx)
  local cols = existan.projects.columns(ctx.project.id)
  local other = nil
  for _, col in ipairs(cols) do
    if col.id ~= ctx.to_column.id then
      other = col.id
      break
    end
  end
  if other then
    -- Would infinite-loop without recursion guard
    existan.cards.move(ctx.card.id, other)
  end
end)
"#,
    );
    let router = app_with_plugins(dir.path());
    let (router, project_id, todo, active, _done) = board_fixture(router).await;
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Bounce",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router,
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    // Request must complete (not hang) and succeed.
    assert_eq!(status, StatusCode::OK);
    assert!(body["card"]["id"].as_i64().is_some());
}

#[tokio::test]
async fn after_hook_runtime_error_does_not_fail_http() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "boom.lua",
        r#"
existan.on("after_card_create", function(ctx)
  error("intentional after-hook failure")
end)
"#,
    );
    let db = std::sync::Arc::new(std::sync::Mutex::new(Db::open_in_memory().expect("db")));
    let plugins = PluginEngine::shared_from_dir(dir.path(), db.clone());
    let router = existan::routes::app_router(existan::state::AppState {
        db,
        web_dist: None,
        auth_enabled: false,
        cookie_secure: false,
        plugins: plugins.clone(),
    });
    let (router, project_id, todo, _a, _d) = board_fixture(router).await;
    let (status, body) = json_request(
        router,
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Still created",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["card"]["title"], "Still created");

    let meta = plugins.lock().unwrap().metadata();
    let boom = meta.iter().find(|m| m.name == "boom").expect("boom plugin");
    assert!(
        boom.recent_errors
            .iter()
            .any(|e| e.message.contains("intentional after-hook failure")),
        "expected recorded error, got {:?}",
        boom.recent_errors
    );
}
