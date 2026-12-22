//! Step 4: plugin registry status + hot-reload API.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use existan::db::Db;
use existan::routes::{test_router_with_plugins_dir, test_router_with_plugins_dir_auth};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::io::Write;
use tempfile::tempdir;
use tower::ServiceExt;

fn write_plugin(dir: &std::path::Path, name: &str, source: &str) {
    let mut f = std::fs::File::create(dir.join(name)).unwrap();
    f.write_all(source.as_bytes()).unwrap();
}

async fn json_request(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    json_request_auth(app, method, uri, body, None, None).await
}

async fn json_request_auth(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    bearer: Option<&str>,
    cookie: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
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

async fn mcp_tools_list(router: axum::Router, token: &str) -> Value {
    let (status, body) = json_request_auth(
        router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list",
            "params": {}
        })),
        Some(token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test]
async fn get_plugins_returns_metadata_including_errors() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "demo.lua",
        r#"
existan.on("before_card_move", function(ctx) return true end)
existan.on("after_card_create", function(ctx) end)
existan.mcp_tool({
  name = "demo_tool",
  description = "A demo MCP tool",
  input_schema = { type = "object", properties = {} }
}, function(args, ctx) return { ok = true } end)
existan.route("GET", "/hello", function(req)
  return { status = 200, body = { hello = true } }
end)
"#,
    );
    write_plugin(dir.path(), "broken.lua", "this is not valid lua {{{{\n");

    let router = test_router_with_plugins_dir(Db::open_in_memory().expect("db"), dir.path());
    let (status, body) = json_request(router, "GET", "/api/plugins", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["plugins_dir"].as_str().unwrap().contains(dir.path().to_str().unwrap()));
    assert!(body["http_allowlist"].is_array());

    let plugins = body["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 2);

    let broken = plugins.iter().find(|p| p["name"] == "broken").unwrap();
    assert_eq!(broken["status"], "error");
    assert!(broken["load_error"].as_str().unwrap().contains("load error"));
    assert_eq!(broken["path"], "broken.lua");

    let demo = plugins.iter().find(|p| p["name"] == "demo").unwrap();
    assert_eq!(demo["status"], "loaded");
    assert!(demo["load_error"].is_null());
    let hooks = demo["hooks"].as_array().unwrap();
    assert!(hooks.iter().any(|h| h == "before_card_move"));
    assert!(hooks.iter().any(|h| h == "after_card_create"));
    assert_eq!(demo["mcp_tools"][0]["name"], "demo_tool");
    assert_eq!(demo["mcp_tools"][0]["description"], "A demo MCP tool");
    assert_eq!(demo["routes"][0]["method"], "GET");
    assert_eq!(demo["routes"][0]["path"], "/hello");
    assert_eq!(demo["routes"][0]["full_path"], "/api/plugins/demo/hello");
    assert!(demo["recent_errors"].is_array());
}

#[tokio::test]
async fn reload_picks_up_disk_changes() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "gate.lua",
        r#"
existan.on("before_card_move", function(ctx)
  return false, "blocked before reload"
end)
existan.mcp_tool({
  name = "before_reload_tool",
  description = "vanishes after reload",
  input_schema = { type = "object", properties = {} }
}, function(args, ctx) return {} end)
existan.route("GET", "/ping", function(req)
  return { status = 200, body = { era = "before" } }
end)
"#,
    );

    let router = test_router_with_plugins_dir(Db::open_in_memory().expect("db"), dir.path());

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

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Reload me",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "blocked before reload");

    let (status, body) =
        json_request(router.clone(), "GET", "/api/plugins/gate/ping", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["era"], "before");

    let (router, token) = create_agent(router, "ReloadBot").await;
    let listed = mcp_tools_list(router.clone(), &token).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "before_reload_tool"));

    // Rewrite plugin on disk: allow moves, new MCP tool, new route body.
    write_plugin(
        dir.path(),
        "gate.lua",
        r#"
existan.on("before_card_move", function(ctx)
  return true
end)
existan.mcp_tool({
  name = "after_reload_tool",
  description = "appears after reload",
  input_schema = { type = "object", properties = {} }
}, function(args, ctx) return { reloaded = true } end)
existan.route("GET", "/ping", function(req)
  return { status = 200, body = { era = "after" } }
end)
"#,
    );
    // Add a brand-new plugin file.
    write_plugin(
        dir.path(),
        "newbie.lua",
        r#"
existan.route("GET", "/hi", function(req)
  return { status = 200, body = { newbie = true } }
end)
"#,
    );

    let (status, body) = json_request(router.clone(), "POST", "/api/plugins/reload", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<_> = body["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"gate".to_string()));
    assert!(names.contains(&"newbie".to_string()));

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["card"]["column_id"], active);

    let (status, body) =
        json_request(router.clone(), "GET", "/api/plugins/gate/ping", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["era"], "after");

    let (status, body) =
        json_request(router.clone(), "GET", "/api/plugins/newbie/hi", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["newbie"], true);

    let listed = mcp_tools_list(router, &token).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "after_reload_tool"));
    assert!(!tools.iter().any(|t| t["name"] == "before_reload_tool"));
}

#[tokio::test]
async fn reload_requires_admin_when_auth_enabled() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "noop.lua",
        r#"existan.on("before_card_create", function(ctx) return true end)"#,
    );

    let db = Db::open_in_memory().expect("db");
    let router = test_router_with_plugins_dir_auth(db, dir.path(), true);

    // Setup admin.
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/setup")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "email": "admin@example.com",
                "password": "adminpass1234",
                "display_name": "Admin"
            }))
            .unwrap(),
        ))
        .unwrap();
    let response = router.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let admin_cookie = response
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.split(';')
                .next()
                .and_then(|p| p.strip_prefix("existan_session="))
                .map(|t| t.to_string())
        })
        .expect("admin cookie");

    // Invite + accept a member.
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        "/api/admin/invites",
        Some(json!({ "email": "member@example.com", "role": "member" })),
        None,
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let code = body["code"].as_str().unwrap().to_string();

    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/accept-invite")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "code": code,
                "email": "member@example.com",
                "password": "memberpass12",
                "display_name": "Member"
            }))
            .unwrap(),
        ))
        .unwrap();
    let response = router.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED, "accept invite");
    let member_cookie = response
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

    // Member can GET but not reload.
    let (status, body) = json_request_auth(
        router.clone(),
        "GET",
        "/api/plugins",
        None,
        None,
        Some(&member_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        "/api/plugins/reload",
        None,
        None,
        Some(&member_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (status, body) = json_request_auth(
        router,
        "POST",
        "/api/plugins/reload",
        None,
        None,
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["plugins"].is_array());
}
