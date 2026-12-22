use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use existan::db::Db;
use existan::models::LOCAL_USER_ID;
use existan::routes::test_router;
use existan::webhooks::sign_webhook_body;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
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

#[tokio::test]
async fn health_reports_rust_sqlite() {
    let (status, body) = json_request(app(), "GET", "/api/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["engine"], "rust-sqlite");
}

#[tokio::test]
async fn auth_me_is_local_admin() {
    let (status, body) = json_request(app(), "GET", "/api/auth/me", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["user"]["email"], "local@existan.local");
    assert_eq!(body["role"], "admin");
}

#[tokio::test]
async fn projects_columns_cards_flow() {
    let router = app();

    let (status, body) = json_request(router.clone(), "GET", "/api/projects", None).await;
    assert_eq!(status, StatusCode::OK);
    let projects = body["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["name"], "General");
    assert_eq!(projects[0]["key_prefix"], "GEN");
    let project_id = projects[0]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/columns?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let columns = body["columns"].as_array().unwrap();
    assert_eq!(columns.len(), 3);
    let todo_id = columns[0]["id"].as_str().unwrap().to_string();
    let active_id = columns[1]["id"].as_str().unwrap().to_string();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "First card",
            "description": "hello",
            "status": "todo"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["card"]["display_key"], "GEN-1");
    assert_eq!(body["card"]["column_id"], todo_id);
    assert_eq!(body["card"]["subtask_done_count"], 0);
    assert_eq!(body["card"]["tags"], json!([]));
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": active_id, "via": "drag" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["card"]["status"], "in_progress");
    assert!(body["card"]["started_at"].is_string());

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards/{card_id}/transitions"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["transitions"].as_array().unwrap().len(), 2);

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cards"].as_array().unwrap().len(), 1);

    let ids: Vec<Value> = columns.iter().rev().map(|c| c["id"].clone()).collect();
    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/projects/{project_id}/columns/reorder"),
        Some(json!({ "column_ids": ids })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["columns"].as_array().unwrap().len(), 3);

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/tags?project_id={project_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["tags"], json!([]));

    let (status, body) = json_request(router.clone(), "GET", "/api/actors", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["actors"].as_array().unwrap().len(), 1);

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards/{card_id}/subtasks"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["subtasks"], json!([]));

    let (status, body) = json_request(
        router.clone(),
        "DELETE",
        &format!("/api/columns/{active_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["error"].as_str().unwrap().contains("cards"));

    let (status, _) =
        json_request(router, "DELETE", &format!("/api/cards/{card_id}"), None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn card_detail_tags_assignees_subtasks_comments_deps() {
    let router = app();

    let (status, body) = json_request(router.clone(), "GET", "/api/projects", None).await;
    assert_eq!(status, StatusCode::OK);
    let project_id = body["projects"][0]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/tags",
        Some(json!({
            "project_id": project_id,
            "name": "backend",
            "color_hex": "#0B6E4F"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["tag"]["name"], "backend");
    let tag_id = body["tag"]["id"].as_str().unwrap().to_string();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Ship API",
            "assignee_type": "user",
            "assignee_id": LOCAL_USER_ID,
            "tag_ids": [tag_id]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["card"]["assignee_name"], "local@existan.local");
    assert_eq!(body["card"]["tags"][0]["color_hex"], "#0B6E4F");
    let card_a = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({
            "project_id": project_id,
            "title": "Peer card"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_b = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_a}/subtasks"),
        Some(json!({ "title": "Write tests" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let subtask_id = body["subtask"]["id"].as_str().unwrap().to_string();

    let (status, _) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_a}/subtasks"),
        Some(json!({ "title": "Docs" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_a}/subtasks/{subtask_id}"),
        Some(json!({ "is_done": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["subtask"]["is_done"], true);

    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_a}/comments"),
        Some(json!({ "body": "Ready for review" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["comment"]["author_name"], "local@existan.local");

    let (status, body) = json_request(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_a}/dependencies"),
        Some(json!({
            "source_card_id": card_a,
            "target_card_id": card_b,
            "relation_type": "blocks"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["dependency"]["relation_type"], "blocks");
    assert!(body["dependency"].get("direction").is_none());

    let (status, body) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards/{card_a}/dependencies"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["dependencies"][0]["direction"], "outgoing");
    assert_eq!(body["dependencies"][0]["peer_display_key"], "GEN-2");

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
        .find(|c| c["id"] == card_a)
        .unwrap();
    assert_eq!(card["subtask_done_count"], 1);
    assert_eq!(card["subtask_total_count"], 2);
    assert_eq!(card["comment_count"], 1);
    assert_eq!(card["tags"].as_array().unwrap().len(), 1);

    let (status, body) = json_request(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_a}"),
        Some(json!({
            "assignee_type": null,
            "assignee_id": null,
            "tag_ids": []
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["card"]["assignee_type"].is_null());
    assert_eq!(body["card"]["tags"], json!([]));

    let (status, _) = json_request(
        router.clone(),
        "DELETE",
        &format!("/api/cards/{card_a}/dependencies"),
        Some(json!({
            "source_card_id": card_a,
            "target_card_id": card_b,
            "relation_type": "blocks"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = json_request(
        router,
        "DELETE",
        &format!("/api/tags/{tag_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn latency_list_cards_under_budget() {
    let router = app();
    let (status, body) = json_request(router.clone(), "GET", "/api/projects", None).await;
    assert_eq!(status, StatusCode::OK);
    let project_id = body["projects"][0]["id"].as_i64().unwrap();

    for i in 0..50 {
        let (status, _) = json_request(
            router.clone(),
            "POST",
            "/api/cards",
            Some(json!({
                "project_id": project_id,
                "title": format!("Card {i}"),
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let start = std::time::Instant::now();
    let (status, body) = json_request(
        router,
        "GET",
        &format!("/api/cards?project_id={project_id}"),
        None,
    )
    .await;
    let elapsed = start.elapsed();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["cards"].as_array().unwrap().len(), 50);
    assert!(
        elapsed.as_millis() < 50,
        "list cards took {:?} (want < 50ms)",
        elapsed
    );
}

#[tokio::test]
async fn project_metrics_endpoint() {
    let router = app();
    let (_, body) = json_request(router.clone(), "GET", "/api/projects", None).await;
    let project_id = body["projects"][0]["id"].as_i64().unwrap();

    let (_, cols) = json_request(
        router.clone(),
        "GET",
        &format!("/api/columns?project_id={project_id}"),
        None,
    )
    .await;
    let todo = cols["columns"][0]["id"].as_str().unwrap().to_string();
    let doing = cols["columns"][1]["id"].as_str().unwrap().to_string();
    let done = cols["columns"][2]["id"].as_str().unwrap().to_string();

    let (_, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({ "project_id": project_id, "title": "WIP", "column_id": doing, "is_blocked": true })),
    )
    .await;
    assert_eq!(body["card"]["status"], "in_progress");

    let (_, body) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({ "project_id": project_id, "title": "Done card", "column_id": done })),
    )
    .await;
    assert_eq!(body["card"]["status"], "done");

    let (status, metrics) = json_request(
        router.clone(),
        "GET",
        &format!("/api/projects/{project_id}/metrics?days=30"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(metrics["days"], 30);
    assert!(metrics["summary"]["wip_count"].as_i64().unwrap() >= 1);
    assert!(metrics["summary"]["blocked_count"].as_i64().unwrap() >= 1);
    assert!(metrics["summary"]["completed_count"].as_i64().unwrap() >= 1);
    assert_eq!(metrics["cfd"].as_array().unwrap().len(), 30);
    assert!(metrics["columns"].as_array().unwrap().len() >= 3);
    assert!(todo.len() > 1);

    let (status, bad) = json_request(
        router,
        "GET",
        &format!("/api/projects/{project_id}/metrics?days=3"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(bad["error"].as_str().unwrap().contains("days"));
}

#[tokio::test]
async fn agents_crud_bearer_auth_and_actors() {
    let router = app();

    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/agents",
        Some(json!({ "name": "Codey", "role": "member" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let token = body["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("existan_ag_"));
    let agent_id = body["agent"]["id"].as_str().unwrap().to_string();
    assert!(body["agent"].get("token_hash").is_none());
    assert_eq!(body["agent"]["token_prefix"].as_str().unwrap().len(), 16);

    let (status, body) = json_request(router.clone(), "GET", "/api/agents", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["agents"].as_array().unwrap().len(), 1);

    let (status, me) = json_request_auth(
        router.clone(),
        "GET",
        "/api/auth/me",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["auth_type"], "agent");
    assert_eq!(me["agent"]["id"], agent_id);

    let (status, _) = json_request_auth(
        router.clone(),
        "GET",
        "/api/agents",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, projects) = json_request(router.clone(), "GET", "/api/projects", None).await;
    let project_id = projects["projects"][0]["id"].as_i64().unwrap();

    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({ "project_id": project_id, "title": "Agent card" })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let card_id = body["card"]["id"].as_i64().unwrap();

    let (status, body) = json_request_auth(
        router.clone(),
        "POST",
        &format!("/api/cards/{card_id}/comments"),
        Some(json!({ "body": "From agent" })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["comment"]["author_type"], "agent");
    assert_eq!(body["comment"]["author_id"], agent_id);
    assert_eq!(body["comment"]["author_name"], "Codey");

    let (_, cols) = json_request(
        router.clone(),
        "GET",
        &format!("/api/columns?project_id={project_id}"),
        None,
    )
    .await;
    let doing = cols["columns"][1]["id"].as_str().unwrap().to_string();
    let (status, _) = json_request_auth(
        router.clone(),
        "PATCH",
        &format!("/api/cards/{card_id}"),
        Some(json!({ "column_id": doing })),
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, transitions) = json_request(
        router.clone(),
        "GET",
        &format!("/api/cards/{card_id}/transitions"),
        None,
    )
    .await;
    let last = transitions["transitions"].as_array().unwrap().last().unwrap();
    assert_eq!(last["moved_by_type"], "agent");
    assert_eq!(last["moved_by_id"], agent_id);

    let (status, actors) = json_request(router.clone(), "GET", "/api/actors", None).await;
    assert_eq!(status, StatusCode::OK);
    let actors = actors["actors"].as_array().unwrap();
    assert!(actors.iter().any(|a| a["actor_type"] == "agent" && a["actor_id"] == agent_id));

    let (status, body) = json_request(
        router.clone(),
        "DELETE",
        &format!("/api/agents/{agent_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["revoked"], true);

    let (status, _) = json_request_auth(
        router,
        "GET",
        "/api/auth/me",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn async_hmac_webhook_delivery_logged() {
    std::env::set_var("EXISTAN_WEBHOOK_ALLOW_PRIVATE", "1");
    let hits: Arc<Mutex<Vec<(String, String, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
    let hits_clone = hits.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        hyper_util_serve_once(stream, hits_clone).await;
    });

    let router = app();
    let hook_url = format!("http://{addr}/hook");
    let (status, body) = json_request(
        router.clone(),
        "POST",
        "/api/agents",
        Some(json!({
            "name": "Hook Bot",
            "webhook_url": hook_url,
            "webhook_events": ["card.created", "card.moved"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let agent_id = body["agent"]["id"].as_str().unwrap().to_string();
    let secret = body["webhook_secret"].as_str().unwrap().to_string();
    assert!(secret.starts_with("whsec_"));

    let (_, projects) = json_request(router.clone(), "GET", "/api/projects", None).await;
    let project_id = projects["projects"][0]["id"].as_i64().unwrap();

    let (status, _) = json_request(
        router.clone(),
        "POST",
        "/api/cards",
        Some(json!({ "project_id": project_id, "title": "Webhook card" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Wait for async delivery
    for _ in 0..50 {
        if !hits.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let captured = hits.lock().unwrap().clone();
    assert_eq!(captured.len(), 1);
    let (event, signature, raw) = &captured[0];
    assert_eq!(event, "card.created");
    assert_eq!(signature, &sign_webhook_body(&secret, raw));

    // Allow delivery log write to finish
    for _ in 0..50 {
        let (status, body) = json_request(
            router.clone(),
            "GET",
            &format!("/api/agents/{agent_id}/deliveries?limit=5"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        if body["deliveries"].as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            let d = &body["deliveries"][0];
            assert_eq!(d["event"], "card.created");
            assert_eq!(d["ok"], true);
            assert_eq!(d["status_code"], 200);
            assert!(d["attempts"].as_i64().unwrap() >= 1);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let _ = server.await;
}

/// Minimal HTTP/1.1 server for a single webhook POST (no hyper dependency in tests).
async fn hyper_util_serve_once(
    mut stream: tokio::net::TcpStream,
    hits: Arc<Mutex<Vec<(String, String, Vec<u8>)>>>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = vec![0u8; 65536];
    let mut total = 0usize;
    loop {
        let n = stream.read(&mut buf[total..]).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        total += n;
        if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
            // If Content-Length present, wait for body
            let header_end = buf[..total]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .unwrap()
                + 4;
            let headers = String::from_utf8_lossy(&buf[..header_end]).into_owned();
            let content_length = headers
                .lines()
                .find_map(|l| {
                    let lower = l.to_ascii_lowercase();
                    lower
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            while total < header_end + content_length {
                let n = stream.read(&mut buf[total..]).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                total += n;
            }
            let body = buf[header_end..header_end + content_length].to_vec();
            let event = headers
                .lines()
                .find_map(|l| {
                    l.strip_prefix("x-existan-event:")
                        .or_else(|| l.strip_prefix("X-Existan-Event:"))
                })
                .map(|v| v.trim().to_string())
                .unwrap_or_default();
            let signature = headers
                .lines()
                .find_map(|l| {
                    l.strip_prefix("x-existan-signature:")
                        .or_else(|| l.strip_prefix("X-Existan-Signature:"))
                })
                .map(|v| v.trim().to_string())
                .unwrap_or_default();
            hits.lock().unwrap().push((event, signature, body));
            let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            let _ = stream.write_all(resp).await;
            break;
        }
        if total >= buf.len() {
            break;
        }
    }
}
