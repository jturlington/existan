//! Regression coverage for re-audit findings N1–N10 and follow-up gaps (server-rs).

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use existan::db::Db;
use existan::http_security::{is_blocked_ip, redact_url, redact_urls_in_text};
use existan::models::RequestActor;
use existan::routes::{
    client_ip_from_headers, test_router, test_router_with_auth,
    test_router_with_plugins_dir_auth,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::net::IpAddr;
use std::path::PathBuf;
use tower::ServiceExt;

async fn json_req(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        builder = builder.header("authorization", format!("Bearer {t}"));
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

async fn json_req_cookie(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    cookie: &str,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("existan_session={cookie}"));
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
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

#[test]
fn n4_empty_project_scope_denies_all() {
    let actor = RequestActor {
        actor_type: "agent".into(),
        id: "a".into(),
        name: "a".into(),
        role: "member".into(),
        project_scope: Some(vec![]),
    };
    assert!(!actor.allows_project(1));
    assert!(!actor.allows_project(99));
}

#[test]
fn n6_blocks_ipv4_compatible_mapped_nat64() {
    assert!(is_blocked_ip("::10.0.0.1".parse::<IpAddr>().unwrap()));
    assert!(is_blocked_ip(
        "::ffff:169.254.169.254".parse::<IpAddr>().unwrap()
    ));
    assert!(is_blocked_ip(
        "64:ff9b::169.254.169.254".parse::<IpAddr>().unwrap()
    ));
}

#[test]
fn n7_redact_url_strips_query_and_userinfo() {
    let redacted = redact_url("https://user:secret@hooks.example.com/h?token=abc&x=1");
    assert!(!redacted.contains("token=abc"));
    assert!(!redacted.contains("secret"));
    assert!(redacted.contains("hooks.example.com"));
}

#[tokio::test]
async fn n1_scoped_agent_rejected_on_other_project_rest() {
    let db = Db::open_in_memory().unwrap();
    let p1 = db.list_projects().unwrap()[0].id;
    let p2 = db
        .create_project_with_meta("Other", Some("OTH"), None, None)
        .unwrap()
        .id;
    let cols2 = db.list_columns(p2).unwrap();
    let card2 = db
        .create_card(&existan::models::CardWriteBody {
            project_id: Some(p2),
            title: Some("Other card".into()),
            column_id: Some(cols2[0].id.clone()),
            ..Default::default()
        })
        .unwrap();

    let (_agent, token, _) = db
        .create_agent("Scoped", "member", None, None, None, None, Some(vec![p1]))
        .unwrap();
    let app = test_router(db);

    let (status, body) = json_req(
        app.clone(),
        "GET",
        &format!("/api/cards?project_id={p2}"),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (status, body) = json_req(
        app.clone(),
        "PATCH",
        &format!("/api/cards/{}", card2.id),
        Some(json!({ "title": "nope" })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (status, body) = json_req(app, "GET", "/api/projects", None, Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ids: Vec<i64> = body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_i64().unwrap())
        .collect();
    assert!(ids.contains(&p1));
    assert!(!ids.contains(&p2));
}

#[tokio::test]
async fn n2_scoped_agent_rejected_on_cross_project_mcp() {
    let db = Db::open_in_memory().unwrap();
    let p1 = db.list_projects().unwrap()[0].id;
    let p2 = db
        .create_project_with_meta("Other", Some("OTH"), None, None)
        .unwrap()
        .id;
    let cols2 = db.list_columns(p2).unwrap();
    let card2 = db
        .create_card(&existan::models::CardWriteBody {
            project_id: Some(p2),
            title: Some("Other card".into()),
            column_id: Some(cols2[0].id.clone()),
            ..Default::default()
        })
        .unwrap();
    let (_agent, token, _) = db
        .create_agent("Scoped", "member", None, None, None, None, Some(vec![p1]))
        .unwrap();
    let app = test_router(db);

    let (status, body) = json_req(
        app.clone(),
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "get_card",
                "arguments": { "card_id": card2.id }
            }
        })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"]["isError"], true, "{body}");
    let text = body["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(
        text.contains("scoped") || text.contains("forbidden"),
        "{body}"
    );

    let (status, body) = json_req(
        app,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "list_projects",
                "arguments": {}
            }
        })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(body["result"]["isError"], true, "{body}");
    let text = body["result"]["content"][0]["text"].as_str().unwrap_or("");
    let parsed: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let ids: Vec<i64> = parsed["projects"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|p| p["id"].as_i64())
        .collect();
    assert!(ids.contains(&p1), "{text}");
    assert!(!ids.contains(&p2), "{text}");
}

#[tokio::test]
async fn plugin_get_defaults_to_member_role() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("default-get.lua"),
        r#"
existan.route("GET", "/ping", function(req)
  return { status = 200, body = { ok = true } }
end)
"#,
    )
    .unwrap();

    let db = Db::open_in_memory().unwrap();
    db.setup_admin("admin@example.com", "Admin", "adminpass1234")
        .unwrap();
    let viewer = db
        .create_user_with_password("viewer@example.com", "Viewer", "viewerpass12", "viewer")
        .unwrap();
    let member = db
        .create_user_with_password("member@example.com", "Member", "memberpass12", "member")
        .unwrap();
    let admin = db
        .create_user_with_password("admin2@example.com", "Admin2", "admin2pass123", "admin")
        .unwrap();
    let viewer_session = db.create_session(&viewer.id).unwrap();
    let member_session = db.create_session(&member.id).unwrap();
    let admin_session = db.create_session(&admin.id).unwrap();
    let app = test_router_with_plugins_dir_auth(db, dir.path(), true);

    let (status, body) = json_req_cookie(
        app.clone(),
        "GET",
        "/api/plugins/default-get/ping",
        None,
        &viewer_session,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (status, body) = json_req_cookie(
        app.clone(),
        "GET",
        "/api/plugins/default-get/ping",
        None,
        &member_session,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);

    let (status, body) = json_req_cookie(
        app,
        "GET",
        "/api/plugins/default-get/ping",
        None,
        &admin_session,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
}

#[tokio::test]
async fn plugin_get_viewer_opt_in_readonly_still_blocks_mutations() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("viewer-opt.lua"),
        r#"
existan.route({ method = "GET", path = "/report", min_role = "viewer" }, function(req)
  local cards = existan.cards.list(1)
  return { status = 200, body = { count = #cards } }
end)

existan.route({ method = "GET", path = "/mutate", min_role = "viewer" }, function(req)
  local cards = existan.cards.list(1)
  if #cards > 0 then
    existan.cards.update(cards[1].id, { title = "viewer-mutated" })
  end
  return { status = 200, body = { ok = true } }
end)
"#,
    )
    .unwrap();

    let db = Db::open_in_memory().unwrap();
    db.setup_admin("admin@example.com", "Admin", "adminpass1234")
        .unwrap();
    let viewer = db
        .create_user_with_password("viewer@example.com", "Viewer", "viewerpass12", "viewer")
        .unwrap();
    let session = db.create_session(&viewer.id).unwrap();
    let cols = db.list_columns(1).unwrap();
    let _card = db
        .create_card(&existan::models::CardWriteBody {
            project_id: Some(1),
            title: Some("Readonly title".into()),
            column_id: Some(cols[0].id.clone()),
            ..Default::default()
        })
        .unwrap();
    let app = test_router_with_plugins_dir_auth(db, dir.path(), true);

    let (status, body) = json_req_cookie(
        app.clone(),
        "GET",
        "/api/plugins/viewer-opt/report",
        None,
        &session,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["count"].as_u64().unwrap_or(0) >= 1, "{body}");

    let (status, body) = json_req_cookie(
        app.clone(),
        "GET",
        "/api/plugins/viewer-opt/mutate",
        None,
        &session,
    )
    .await;
    assert!(
        status == StatusCode::BAD_REQUEST || status == StatusCode::FORBIDDEN,
        "expected denial, got {status} {body}"
    );
    let msg = body["error"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(
        msg.contains("write") || msg.contains("member") || msg.contains("role"),
        "{body}"
    );

    let (status, body) = json_req_cookie(app, "GET", "/api/cards?project_id=1", None, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let titles: Vec<&str> = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["title"].as_str())
        .collect();
    assert!(titles.iter().any(|t| *t == "Readonly title"), "{titles:?}");
    assert!(!titles.iter().any(|t| *t == "viewer-mutated"), "{titles:?}");
}

#[tokio::test]
async fn n3_viewer_cannot_mutate_via_get_plugin_route() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("mut-get.lua");
    std::fs::write(
        &plugin,
        r#"
existan.route({ method = "GET", path = "/bump", min_role = "viewer" }, function(req)
  local cards = existan.cards.list(1)
  if #cards > 0 then
    existan.cards.update(cards[1].id, { title = "mutated-by-viewer" })
  end
  return { status = 200, json = { ok = true } }
end)
"#,
    )
    .unwrap();

    let db = Db::open_in_memory().unwrap();
    db.setup_admin("admin@example.com", "Admin", "adminpass1234")
        .unwrap();
    let viewer = db
        .create_user_with_password("viewer@example.com", "Viewer", "viewerpass12", "viewer")
        .unwrap();
    let session = db.create_session(&viewer.id).unwrap();
    let cols = db.list_columns(1).unwrap();
    let _card = db
        .create_card(&existan::models::CardWriteBody {
            project_id: Some(1),
            title: Some("Stay put".into()),
            column_id: Some(cols[0].id.clone()),
            ..Default::default()
        })
        .unwrap();

    let leaked: PathBuf = dir.path().to_path_buf();
    let app = test_router_with_plugins_dir_auth(db, &leaked, true);

    let (status, body) = json_req_cookie(
        app.clone(),
        "GET",
        "/api/plugins/mut-get/bump",
        None,
        &session,
    )
    .await;
    assert!(
        status == StatusCode::BAD_REQUEST || status == StatusCode::FORBIDDEN,
        "expected denial, got {status} {body}"
    );
    let msg = body["error"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(
        msg.contains("write") || msg.contains("member") || msg.contains("role") || msg.contains("forbidden"),
        "{body}"
    );

    // Card title must be unchanged.
    let (status, body) = json_req_cookie(app, "GET", "/api/cards?project_id=1", None, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let titles: Vec<&str> = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["title"].as_str())
        .collect();
    assert!(titles.iter().any(|t| *t == "Stay put"), "{titles:?}");
    assert!(!titles.iter().any(|t| *t == "mutated-by-viewer"), "{titles:?}");
}

#[tokio::test]
async fn n4_empty_project_ids_rejected_on_create() {
    let db = Db::open_in_memory().unwrap();
    let err = db
        .create_agent("EmptyScope", "member", None, None, None, None, Some(vec![]))
        .unwrap_err();
    let msg = format!("{err:?}").to_ascii_lowercase();
    assert!(msg.contains("empty") || msg.contains("project"), "{msg}");
}

#[tokio::test]
async fn n5_xff_ignored_without_trust_proxy() {
    std::env::remove_var("EXISTAN_TRUST_PROXY");
    let app = test_router_with_auth(Db::open_in_memory().unwrap(), true);
    // Setup should succeed; spoofed XFF must not break rate limiting into per-spoof buckets
    // in a way that bypasses the "direct" bucket — this just asserts setup works with XFF present.
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/setup")
        .header("content-type", "application/json")
        .header("x-forwarded-for", "203.0.113.9, 198.51.100.1")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "email": "admin@example.com",
                "password": "adminpass1234",
                "display_name": "Admin"
            }))
            .unwrap(),
        ))
        .unwrap();
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

async fn seed_scoped_two_projects() -> (Db, i64, i64, i64, String) {
    let db = Db::open_in_memory().unwrap();
    let p1 = db.list_projects().unwrap()[0].id;
    let p2 = db
        .create_project_with_meta("Other", Some("OTH"), None, None)
        .unwrap()
        .id;
    let cols2 = db.list_columns(p2).unwrap();
    let card2 = db
        .create_card(&existan::models::CardWriteBody {
            project_id: Some(p2),
            title: Some("Other card".into()),
            column_id: Some(cols2[0].id.clone()),
            ..Default::default()
        })
        .unwrap();
    let (_agent, token, _) = db
        .create_agent("Scoped", "member", None, None, None, None, Some(vec![p1]))
        .unwrap();
    (db, p1, p2, card2.id, token)
}

#[tokio::test]
async fn nested_rest_routes_enforce_project_scope() {
    let (db, p1, p2, card2, token) = seed_scoped_two_projects().await;
    let cols2 = db.list_columns(p2).unwrap();
    let col2 = cols2[0].id.clone();
    let tag2 = db.create_tag(p2, "out", "#112233").unwrap();
    // Admin-scoped token: proves column admin routes fail on scope, not just role.
    let (_admin_agent, admin_token, _) = db
        .create_agent(
            "ScopedAdmin",
            "admin",
            None,
            None,
            None,
            None,
            Some(vec![p1]),
        )
        .unwrap();
    let app = test_router(db);

    let member_cases: Vec<(&str, String, Option<Value>)> = vec![
        ("GET", format!("/api/cards/{card2}/transitions"), None),
        ("GET", format!("/api/cards/{card2}/subtasks"), None),
        (
            "POST",
            format!("/api/cards/{card2}/subtasks"),
            Some(json!({ "title": "nope" })),
        ),
        ("GET", format!("/api/cards/{card2}/comments"), None),
        (
            "POST",
            format!("/api/cards/{card2}/comments"),
            Some(json!({ "body": "nope" })),
        ),
        (
            "DELETE",
            format!("/api/cards/{card2}/comments/fake"),
            None,
        ),
        ("GET", format!("/api/cards/{card2}/dependencies"), None),
        (
            "POST",
            format!("/api/cards/{card2}/dependencies"),
            Some(json!({
                "target_card_id": card2,
                "relation_type": "relates_to"
            })),
        ),
        ("GET", format!("/api/tags?project_id={p2}"), None),
        (
            "POST",
            "/api/tags".into(),
            Some(json!({
                "project_id": p2,
                "name": "blocked",
                "color_hex": "#ABCDEF"
            })),
        ),
        ("DELETE", format!("/api/tags/{}", tag2.id), None),
    ];

    for (method, uri, body) in member_cases {
        let (status, resp) = json_req(app.clone(), method, &uri, body, Some(&token)).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{method} {uri} -> {status} {resp}"
        );
    }

    let admin_cases: Vec<(&str, String, Option<Value>)> = vec![
        (
            "PATCH",
            format!("/api/columns/{col2}"),
            Some(json!({ "name": "Nope" })),
        ),
        ("DELETE", format!("/api/columns/{col2}"), None),
        (
            "POST",
            format!("/api/projects/{p2}/columns/reorder"),
            Some(json!({ "column_ids": [col2] })),
        ),
    ];
    for (method, uri, body) in admin_cases {
        let (status, resp) = json_req(app.clone(), method, &uri, body, Some(&admin_token)).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{method} {uri} -> {status} {resp}"
        );
    }
}

#[tokio::test]
async fn scoped_agent_cannot_cross_projects_via_lua_plugin() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("scope-probe.lua"),
        r#"
existan.route({ method = "GET", path = "/probe", min_role = "viewer" }, function(req)
  local pid = tonumber(req.query.project_id)
  local ok, result = pcall(function()
    return existan.cards.list(pid)
  end)
  if not ok then
    return { status = 403, body = { error = tostring(result) } }
  end
  return { status = 200, body = { cards = result } }
end)

existan.route({ method = "POST", path = "/update", min_role = "member" }, function(req)
  local card_id = tonumber(req.body.card_id)
  local ok, result = pcall(function()
    return existan.cards.update(card_id, { title = "crossed" })
  end)
  if not ok then
    return { status = 403, body = { error = tostring(result) } }
  end
  return { status = 200, body = { card = result } }
end)

existan.route({ method = "GET", path = "/projects", min_role = "viewer" }, function(req)
  local projects = existan.projects.list()
  return { status = 200, body = { projects = projects } }
end)
"#,
    )
    .unwrap();

    let (db, p1, p2, card2, token) = seed_scoped_two_projects().await;
    let app = test_router_with_plugins_dir_auth(db, dir.path(), false);

    let (status, body) = json_req(
        app.clone(),
        "GET",
        &format!("/api/plugins/scope-probe/probe?project_id={p2}"),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let msg = body["error"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(msg.contains("scoped") || msg.contains("project"), "{body}");

    let (status, body) = json_req(
        app.clone(),
        "POST",
        "/api/plugins/scope-probe/update",
        Some(json!({ "card_id": card2 })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (status, body) = json_req(
        app,
        "GET",
        "/api/plugins/scope-probe/projects",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ids: Vec<i64> = body["projects"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|p| p["id"].as_i64())
        .collect();
    assert!(ids.contains(&p1), "{body}");
    assert!(!ids.contains(&p2), "{body}");
}

#[tokio::test]
async fn post_agents_rejects_empty_project_scope_array() {
    let app = test_router(Db::open_in_memory().unwrap());
    let (status, body) = json_req(
        app,
        "POST",
        "/api/agents",
        Some(json!({
            "name": "EmptyScope",
            "role": "member",
            "project_ids": []
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let msg = body["error"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(msg.contains("empty") || msg.contains("project"), "{body}");
}

#[test]
fn bogus_xff_hop_falls_back_to_direct_bucket() {
    std::env::set_var("EXISTAN_TRUST_PROXY", "1");
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_static("garbage-bucket-1"),
    );
    assert_eq!(client_ip_from_headers(&headers), "direct");

    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_static("203.0.113.50, garbage-bucket-1"),
    );
    // Rightmost is garbage — skip; take next valid IP.
    assert_eq!(client_ip_from_headers(&headers), "203.0.113.50");
    std::env::remove_var("EXISTAN_TRUST_PROXY");
}

#[tokio::test]
async fn viewer_cannot_mutate_plugin_kv() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("kv-mut.lua"),
        r#"
existan.route({ method = "GET", path = "/set", min_role = "viewer" }, function(req)
  existan.kv.set("k", "v")
  return { status = 200, json = { ok = true } }
end)
"#,
    )
    .unwrap();

    let db = Db::open_in_memory().unwrap();
    db.setup_admin("admin@example.com", "Admin", "adminpass1234")
        .unwrap();
    let viewer = db
        .create_user_with_password("viewer@example.com", "Viewer", "viewerpass12", "viewer")
        .unwrap();
    let session = db.create_session(&viewer.id).unwrap();
    let app = test_router_with_plugins_dir_auth(db, dir.path(), true);

    let (status, body) = json_req_cookie(
        app,
        "GET",
        "/api/plugins/kv-mut/set",
        None,
        &session,
    )
    .await;
    assert!(
        status == StatusCode::BAD_REQUEST || status == StatusCode::FORBIDDEN,
        "expected denial, got {status} {body}"
    );
    let msg = body["error"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(
        msg.contains("write") || msg.contains("member") || msg.contains("role"),
        "{body}"
    );
}

#[test]
fn redact_urls_in_text_embedded_webhook_error() {
    let raw = "error sending request for url (https://user:pass@hook.example.com/path?token=secret): connection refused";
    let safe = redact_urls_in_text(raw);
    assert!(!safe.contains("pass"), "{safe}");
    assert!(!safe.contains("token=secret"), "{safe}");
    assert!(safe.contains("hook.example.com"), "{safe}");
    // Still covers whole-URL redact_url path used for delivery URL column.
    let url = redact_url("https://user:pass@hook.example.com/path?token=secret");
    assert!(!url.contains("token=secret"));
    assert!(!url.contains("pass"));
}

#[tokio::test]
async fn scoped_agent_hooks_cannot_cross_projects() {
    let (db, p1, p2, card2, token) = seed_scoped_two_projects().await;
    let cols1 = db.list_columns(p1).unwrap();
    let todo1 = cols1
        .iter()
        .find(|c| c.stage_type == "backlog")
        .unwrap()
        .id
        .clone();
    let active1 = cols1
        .iter()
        .find(|c| c.stage_type == "active")
        .unwrap()
        .id
        .clone();
    let card1 = db
        .create_card(&existan::models::CardWriteBody {
            project_id: Some(p1),
            title: Some("In-scope card".into()),
            column_id: Some(todo1.clone()),
            ..Default::default()
        })
        .unwrap();

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("scope-hooks.lua"),
        format!(
            r#"
local OTHER_PROJECT = {p2}
local OTHER_CARD = {card2}

existan.on("before_card_move", function(ctx)
  local ok = pcall(function()
    return existan.cards.list(OTHER_PROJECT)
  end)
  if ok then
    return false, "cross-project list succeeded (scope leak)"
  end
  return true
end)

existan.on("after_card_move", function(ctx)
  local ok = pcall(function()
    return existan.cards.update(OTHER_CARD, {{ title = "leaked-by-hook" }})
  end)
  existan.kv.set("cross_project_update", ok and "leaked" or "denied")
end)

existan.route({{ method = "GET", path = "/kv-check", min_role = "viewer" }}, function(req)
  return {{ status = 200, body = {{ value = existan.kv.get("cross_project_update") }} }}
end)
"#
        ),
    )
    .unwrap();

    let app = test_router_with_plugins_dir_auth(db, dir.path(), false);

    let (status, body) = json_req(
        app.clone(),
        "PATCH",
        &format!("/api/cards/{}", card1.id),
        Some(json!({ "column_id": active1, "via": "drag" })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["card"]["column_id"], active1);

    // Out-of-scope card must be untouched by the after_* hook.
    let (status, body) = json_req(
        app.clone(),
        "GET",
        &format!("/api/cards?project_id={p2}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let titles: Vec<&str> = body["cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["title"].as_str())
        .collect();
    assert!(titles.iter().any(|t| *t == "Other card"), "{titles:?}");
    assert!(
        !titles.iter().any(|t| *t == "leaked-by-hook"),
        "{titles:?}"
    );

    let (status, body) = json_req(
        app,
        "GET",
        "/api/plugins/scope-hooks/kv-check",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["value"], "denied", "{body}");
}
