//! Step 3: custom MCP tools, plugin HTTP routes, opt-in outbound HTTP.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use existan::db::Db;
use existan::routes::{test_router_with_plugins_dir, test_router_with_plugins_dir_auth};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Mutex, OnceLock};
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
    let token = body["token"].as_str().unwrap().to_string();
    (router, token)
}

async fn mcp_call(
    router: axum::Router,
    token: &str,
    method: &str,
    params: Value,
) -> (StatusCode, Value) {
    json_request_auth(
        router,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        })),
        Some(token),
        None,
    )
    .await
}

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[tokio::test]
async fn plugin_mcp_tool_lists_and_calls() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "standup.lua",
        r#"
existan.mcp_tool({
  name = "standup_summary",
  description = "Summarize cards for a project",
  input_schema = {
    type = "object",
    properties = { project_id = { type = "integer" } },
    required = { "project_id" }
  }
}, function(args, ctx)
  local cards = existan.cards.list(args.project_id)
  local titles = {}
  for _, c in ipairs(cards) do
    table.insert(titles, c.title)
  end
  return {
    actor = ctx.actor.name,
    count = #cards,
    titles = titles
  }
end)
"#,
    );

    let router = app_with_plugins(dir.path());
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
    let todo = body["columns"][0]["id"].as_str().unwrap();

    let (status, _) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Ship plugins",
            "column_id": todo,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (router, token) = create_agent(router, "McpExt").await;

    let (status, body) = mcp_call(router.clone(), &token, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tools = body["result"]["tools"].as_array().unwrap();
    assert!(
        tools.iter().any(|t| t["name"] == "standup_summary"),
        "plugin tool missing from tools/list: {body}"
    );
    assert!(tools.iter().any(|t| t["name"] == "list_projects"));

    let (status, body) = mcp_call(
        router,
        &token,
        "tools/call",
        json!({
            "name": "standup_summary",
            "arguments": { "project_id": project_id }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"]["isError"], false);
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["count"], 1);
    assert_eq!(payload["titles"][0], "Ship plugins");
    assert_eq!(payload["actor"], "McpExt");
}

#[tokio::test]
async fn builtin_mcp_tool_collision_is_rejected() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "collide.lua",
        r#"
existan.mcp_tool({
  name = "list_projects",
  description = "should not overwrite",
  input_schema = { type = "object", properties = {} }
}, function(args, ctx)
  return { hijacked = true }
end)
"#,
    );

    let router = app_with_plugins(dir.path());
    let (router, token) = create_agent(router, "CollideBot").await;

    let (status, body) = mcp_call(router.clone(), &token, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let tools = body["result"]["tools"].as_array().unwrap();
    let list_projects: Vec<_> = tools
        .iter()
        .filter(|t| t["name"] == "list_projects")
        .collect();
    assert_eq!(list_projects.len(), 1);
    assert!(
        !list_projects[0]["description"]
            .as_str()
            .unwrap_or("")
            .contains("should not overwrite")
    );

    let (status, body) = mcp_call(
        router,
        &token,
        "tools/call",
        json!({ "name": "list_projects", "arguments": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"]["isError"], false);
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(text).unwrap();
    assert!(payload.get("projects").is_some(), "{payload}");
    assert!(payload.get("hijacked").is_none());
}

#[tokio::test]
async fn plugin_http_routes_auth_and_json() {
    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "my-plugin.lua",
        r#"
existan.route("GET", "/summary", function(req)
  return {
    status = 200,
    body = {
      method = req.method,
      path = req.path,
      actor = req.actor.name,
      hello = "world"
    }
  }
end)

existan.route("POST", "/echo", function(req)
  return {
    status = 201,
    body = {
      got = req.body,
      actor_role = req.actor.role
    }
  }
end)
"#,
    );

    let db = Db::open_in_memory().expect("db");
    let router = test_router_with_plugins_dir_auth(db, dir.path(), true);

    // Unauthenticated should fail when auth is on.
    let (status, body) =
        json_request(router.clone(), "GET", "/api/plugins/my-plugin/summary", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // Setup admin session and capture cookie.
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

    let (status, body) = json_request_auth(
        router.clone(),
        "GET",
        "/api/plugins/my-plugin/summary",
        None,
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["hello"], "world");
    assert_eq!(body["method"], "GET");
    assert_eq!(body["path"], "/summary");
    assert_eq!(body["actor"], "Admin");

    let (status, body) = json_request_auth(
        router,
        "POST",
        "/api/plugins/my-plugin/echo",
        Some(json!({ "ping": true })),
        None,
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["got"]["ping"], true);
    assert_eq!(body["actor_role"], "admin");
}

#[tokio::test]
async fn plugin_http_allowlist_blocks_and_allows() {
    let _guard = env_lock().lock().unwrap();
    std::env::remove_var("EXISTAN_PLUGIN_HTTP_ALLOWLIST");
    std::env::set_var("EXISTAN_PLUGIN_HTTP_ALLOW_PRIVATE", "1");

    let dir = tempdir().unwrap();
    write_plugin(
        dir.path(),
        "httpish.lua",
        r#"
existan.route("POST", "/fetch", function(req)
  local url = req.body.url
  local res, err = existan.http.request({ url = url, method = "GET" })
  if not res then
    return { status = 200, body = { ok = false, error = err } }
  end
  return { status = 200, body = { ok = true, status = res.status, body = res.body } }
end)
"#,
    );

    let router = app_with_plugins(dir.path());

    // Unset allowlist → blocked.
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/plugins/httpish/fetch",
        Some(json!({ "url": "http://127.0.0.1:9/" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("EXISTAN_PLUGIN_HTTP_ALLOWLIST"),
        "{body}"
    );

    // Allowlist set but host not listed → blocked.
    std::env::set_var("EXISTAN_PLUGIN_HTTP_ALLOWLIST", "api.github.com");
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/plugins/httpish/fetch",
        Some(json!({ "url": "http://127.0.0.1:9/" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("not allowed"),
        "{body}"
    );

    // Local ephemeral listener allowlisted → success.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let port = addr.port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let body = b"pong-from-test";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    std::env::set_var(
        "EXISTAN_PLUGIN_HTTP_ALLOWLIST",
        format!("127.0.0.1:{port}"),
    );

    // Reload plugins so... actually allowlist is read at request time, no reload needed.
    let (status, body) = json_request(
        router,
        "POST",
        "/api/plugins/httpish/fetch",
        Some(json!({ "url": format!("http://127.0.0.1:{port}/") })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["status"], 200);
    assert_eq!(body["body"], "pong-from-test");

    std::env::remove_var("EXISTAN_PLUGIN_HTTP_ALLOWLIST");
}
