//! Atomic card claim/lease concurrency + Streamable HTTP MCP integration tests.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use existan::db::Db;
use existan::models::{CardWriteBody, RequestActor};
use existan::routes::test_router;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

fn app() -> axum::Router {
    test_router(Db::open_in_memory().expect("db"))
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

async fn seed_card(router: axum::Router) -> (axum::Router, i64, i64, String) {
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
    let todo_id = body["columns"][0]["id"].as_str().unwrap().to_string();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Claim me",
            "column_id": todo_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();
    assert_eq!(body["card"]["is_claimed"], false);
    (router, project_id, card_id, todo_id)
}

async fn create_agent(router: axum::Router, name: &str) -> (axum::Router, String, String) {
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/agents",
        Some(json!({ "name": name, "role": "member" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let token = body["token"].as_str().unwrap().to_string();
    let id = body["agent"]["id"].as_str().unwrap().to_string();
    (router, id, token)
}

#[tokio::test]
async fn concurrent_claims_exactly_one_winner() {
    let (router, _project_id, card_id, _todo) = seed_card(app()).await;
    let mut tokens = Vec::new();
    let mut router = router;
    for i in 0..10 {
        let (r, _id, token) = create_agent(router, &format!("Bot-{i}")).await;
        router = r;
        tokens.push(token);
    }

    let router = Arc::new(router);
    let mut handles = Vec::new();
    for token in tokens {
        let app = router.as_ref().clone();
        let uri = format!("/api/cards/{card_id}/claim");
        handles.push(tokio::spawn(async move {
            json_request_auth(
                app,
                "POST",
                &uri,
                Some(json!({ "ttl_seconds": 900 })),
                Some(&token),
            )
            .await
        }));
    }

    let mut ok = 0;
    let mut conflict = 0;
    for handle in handles {
        let (status, body) = handle.await.unwrap();
        if status == StatusCode::OK {
            ok += 1;
            assert_eq!(body["card"]["is_claimed"], true);
        } else if status == StatusCode::CONFLICT {
            conflict += 1;
            assert_eq!(body["error"], "Card is already claimed");
            assert!(body["claimed_by"].is_string());
            assert!(body["claimed_by_label"].is_string());
            assert!(body["lease_expires_at"].is_string());
        } else {
            panic!("unexpected status {status}: {body}");
        }
    }
    assert_eq!(ok, 1, "exactly one claim must succeed");
    assert_eq!(conflict, 9, "all other claimants must get 409");
}

#[tokio::test]
async fn claim_renew_release_and_admin_override() {
    let (router, _project_id, card_id, _todo) = seed_card(app()).await;
    let (router, _a1, token1) = create_agent(router, "Alpha").await;
    let (router, _a2, token2) = create_agent(router, "Bravo").await;

    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token1),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["card"]["claimed_by_label"], "Alpha");
    assert_eq!(body["card"]["is_claimed"], true);

    // Same holder renews.
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token1),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["card"]["claimed_by_label"], "Alpha");

    // Rival cannot steal.
    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/claim"),
        Some(json!({ "ttl_seconds": 600 })),
        Some(&token2),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["claimed_by_label"], "Alpha");

    // Rival cannot release.
    let (status, _) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/release"),
        None,
        Some(&token2),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Admin (local user) override release.
    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/release"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["card"]["is_claimed"], false);

    // Holder release is idempotent when already free.
    let (status, body) = json_request_auth(
        router,
        "POST",
        &format!("/api/cards/{card_id}/release"),
        None,
        Some(&token1),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["card"]["is_claimed"], false);
}

#[tokio::test]
async fn expired_lease_takeover() {
    let db = Db::open_in_memory().unwrap();
    let project_id = db.list_projects().unwrap()[0].id;
    let todo = db.list_columns(project_id).unwrap()[0].clone();
    let card = db
        .create_card(&CardWriteBody {
            project_id: Some(project_id),
            title: Some("Lease race".into()),
            column_id: Some(todo.id),
            ..Default::default()
        })
        .unwrap();

    let (_agent, token, _) = db
        .create_agent("First", "member", None, None, None, None, None)
        .unwrap();
    let agent_row = db.resolve_agent_token(&token).unwrap();
    let actor = RequestActor {
        actor_type: "agent".into(),
        id: agent_row.id,
        name: agent_row.name,
        role: agent_row.role,
        project_scope: agent_row.token_project_ids,
    };
    let (claimed, _) = db.claim_card(card.id, &actor, 900).unwrap();
    assert!(claimed.is_claimed);

    db.force_expire_lease(card.id).unwrap();
    let stale = db.get_card(card.id).unwrap();
    assert!(!stale.is_claimed);

    let (_agent2, token2, _) = db
        .create_agent("Second", "member", None, None, None, None, None)
        .unwrap();
    let agent2 = db.resolve_agent_token(&token2).unwrap();
    let actor2 = RequestActor {
        actor_type: "agent".into(),
        id: agent2.id,
        name: agent2.name,
        role: agent2.role,
        project_scope: agent2.token_project_ids,
    };
    let (taken, renewed) = db.claim_card(card.id, &actor2, 900).unwrap();
    assert!(!renewed);
    assert!(taken.is_claimed);
    assert_eq!(taken.claimed_by_label.as_deref(), Some("Second"));

    // Also verify via HTTP on the same db.
    let router = test_router(db);
    let (status, body) = json_request_auth(
        router,
        "POST",
        &format!("/api/cards/{}/claim", card.id),
        Some(json!({ "ttl_seconds": 60 })),
        Some(&token2),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["card"]["claimed_by_label"], "Second");
}

#[tokio::test]
async fn claim_next_atomicity_under_concurrency() {
    let router = app();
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
    let todo_id = body["columns"][0]["id"].as_str().unwrap().to_string();

    let mut router = router;
    for i in 0..5 {
        let (status, _) = json_request(
            router.clone(),
            "POST",
            "/api/cards",
            Some(json!({
                "project_id": project_id,
                "title": format!("Next-{i}"),
                "column_id": todo_id,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let mut tokens = Vec::new();
    for i in 0..5 {
        let (r, _id, token) = create_agent(router, &format!("NextBot-{i}")).await;
        router = r;
        tokens.push(token);
    }

    let router = Arc::new(router);
    let mut handles = Vec::new();
    for token in tokens {
        let app = router.as_ref().clone();
        let uri = format!("/api/projects/{project_id}/claim-next");
        let col = todo_id.clone();
        handles.push(tokio::spawn(async move {
            json_request_auth(
                app,
                "POST",
                &uri,
                Some(json!({ "column_id": col, "ttl_seconds": 900 })),
                Some(&token),
            )
            .await
        }));
    }

    let mut claimed_ids = Vec::new();
    for handle in handles {
        let (status, body) = handle.await.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["claimed"], true);
        claimed_ids.push(body["card"]["id"].as_i64().unwrap());
    }
    claimed_ids.sort_unstable();
    let before = claimed_ids.len();
    claimed_ids.dedup();
    assert_eq!(
        claimed_ids.len(),
        before,
        "each concurrent claim-next must get a distinct card"
    );
    assert_eq!(claimed_ids.len(), 5);
}

#[tokio::test]
async fn mcp_initialize_tools_and_claims() {
    let (router, project_id, card_id, todo_id) = seed_card(app()).await;
    let (router, _id, token) = create_agent(router, "McpBot").await;
    let (router, _id2, token2) = create_agent(router, "McpRival").await;

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Bearer"));

    let (status, body) = json_request(router.clone(), "GET", "/mcp", None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["serverInfo"]["name"], "existan");

    let (status, body) = mcp_call(
        router.clone(),
        &token,
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "0" }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(body["result"]["serverInfo"]["name"], "existan");
    assert!(body["result"]["capabilities"]["tools"].is_object());

    let (status, body) = mcp_call(router.clone(), &token, 2, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let tools = body["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 13);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "list_projects",
        "list_columns",
        "list_cards",
        "get_card",
        "create_card",
        "update_card",
        "move_card",
        "add_comment",
        "claim_card",
        "release_card",
        "claim_next_card",
        "list_custom_fields",
        "get_metrics",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
        let tool = tools.iter().find(|t| t["name"] == expected).unwrap();
        assert!(tool["inputSchema"].is_object());
        assert!(tool["description"].as_str().unwrap().len() > 5);
    }

    let (status, body) = mcp_tool(router.clone(), &token, 3, "list_projects", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let payload = mcp_payload(&body);
    assert!(!payload["projects"].as_array().unwrap().is_empty());

    let (status, body) = mcp_tool(
        router.clone(),
        &token,
        4,
        "create_card",
        json!({
            "project_id": project_id,
            "column_id": todo_id,
            "title": "MCP created"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payload = mcp_payload(&body);
    let new_id = payload["card"]["id"].as_i64().unwrap();

    let (status, body) = mcp_tool(
        router.clone(),
        &token,
        5,
        "claim_card",
        json!({ "card_id": card_id, "ttl_seconds": 900 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payload = mcp_payload(&body);
    assert_eq!(payload["card"]["is_claimed"], true);
    assert_eq!(payload["card"]["claimed_by_label"], "McpBot");

    let (status, body) = mcp_tool(
        router.clone(),
        &token2,
        6,
        "claim_card",
        json!({ "card_id": card_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true);
    let payload = mcp_payload(&body);
    assert_eq!(payload["error"], "Card is already claimed");

    let (status, body) = mcp_tool(
        router.clone(),
        &token,
        7,
        "add_comment",
        json!({ "card_id": new_id, "body": "hello from mcp" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payload = mcp_payload(&body);
    assert_eq!(payload["comment"]["body"], "hello from mcp");

    let (status, cols) = json_request(
        router.clone(),
        "GET",
        &format!("/api/columns?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let active_id = cols["columns"][1]["id"].as_str().unwrap();
    let (status, body) = mcp_tool(
        router.clone(),
        &token,
        8,
        "move_card",
        json!({ "card_id": new_id, "column_id": active_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payload = mcp_payload(&body);
    assert_eq!(payload["card"]["column_id"], active_id);

    let (status, body) = mcp_tool(
        router,
        &token,
        9,
        "release_card",
        json!({ "card_id": card_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payload = mcp_payload(&body);
    assert_eq!(payload["card"]["is_claimed"], false);
}

async fn mcp_call(
    app: axum::Router,
    token: &str,
    id: i64,
    method: &str,
    params: Value,
) -> (StatusCode, Value) {
    json_request_auth(
        app,
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })),
        Some(token),
    )
    .await
}

async fn mcp_tool(
    app: axum::Router,
    token: &str,
    id: i64,
    name: &str,
    arguments: Value,
) -> (StatusCode, Value) {
    mcp_call(
        app,
        token,
        id,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
    .await
}

fn mcp_payload(body: &Value) -> Value {
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}
