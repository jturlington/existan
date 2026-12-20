//! import-supabase against a local mock PostgREST server.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use http_body_util::BodyExt;
use existan::db::Db;
use existan::import::{run_import, ImportConfig, IMPORT_TABLES};
use existan::routes::test_router;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

#[derive(Clone)]
struct MockState {
    tables: Arc<HashMap<String, Vec<Value>>>,
}

#[derive(Debug, serde::Deserialize)]
struct PageQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

async fn mock_table(
    State(state): State<MockState>,
    Path(table): Path<String>,
    Query(q): Query<PageQuery>,
    headers: HeaderMap,
) -> impl IntoResponse {
    assert!(
        headers.get("apikey").is_some(),
        "PostgREST clients must send apikey"
    );
    assert!(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("Bearer ")),
        "PostgREST clients must send Authorization Bearer"
    );

    let rows = state.tables.get(&table).cloned().unwrap_or_default();
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(1000);
    let slice: Vec<Value> = rows.into_iter().skip(offset).take(limit).collect();
    (StatusCode::OK, Json(slice))
}

fn sample_tables() -> HashMap<String, Vec<Value>> {
    let mut m = HashMap::new();
    let project_id = 42i64;
    let col_todo = "11111111-1111-4111-8111-111111111111";
    let col_doing = "22222222-2222-4222-8222-222222222222";
    let col_done = "33333333-3333-4333-8333-333333333333";
    let tag_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let card_id = 7i64;
    let card_id_2 = 8i64;
    let agent_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

    m.insert(
        "projects".into(),
        vec![json!({
            "id": project_id,
            "name": "Imported Board",
            "created_at": "2024-01-01T00:00:00.000Z",
            "key_prefix": "IMP",
            "next_seq": 3
        })],
    );
    m.insert(
        "columns".into(),
        vec![
            json!({
                "id": col_todo, "project_id": project_id, "name": "To Do", "slug": "todo",
                "position": 1000.0, "wip_limit": null, "stage_type": "backlog",
                "created_at": "2024-01-01T00:00:00.000Z"
            }),
            json!({
                "id": col_doing, "project_id": project_id, "name": "Doing", "slug": "in_progress",
                "position": 2000.0, "wip_limit": 3, "stage_type": "active",
                "created_at": "2024-01-01T00:00:00.000Z"
            }),
            json!({
                "id": col_done, "project_id": project_id, "name": "Done", "slug": "done",
                "position": 3000.0, "wip_limit": null, "stage_type": "done",
                "created_at": "2024-01-01T00:00:00.000Z"
            }),
        ],
    );
    m.insert(
        "cards".into(),
        vec![
            json!({
                "id": card_id, "project_id": project_id, "title": "Ship Step 4",
                "description": "Embed + import", "status": "todo",
                "created_at": "2024-01-02T00:00:00.000Z", "column_id": col_todo,
                "position": 1000.0, "display_key": "IMP-1", "work_type": "feature",
                "class_of_service": "standard", "estimate": 3.0, "due_date": null,
                "is_blocked": false, "blocker_reason": null, "acceptance_criteria": "done",
                "entered_column_at": "2024-01-02T00:00:00.000Z", "started_at": null,
                "completed_at": null, "updated_at": "2024-01-02T00:00:00.000Z",
                "assignee_type": null, "assignee_id": null
            }),
            json!({
                "id": card_id_2, "project_id": project_id, "title": "Peer card",
                "description": "", "status": "in_progress",
                "created_at": "2024-01-03T00:00:00.000Z", "column_id": col_doing,
                "position": 1000.0, "display_key": "IMP-2", "work_type": "bug",
                "class_of_service": "standard", "estimate": null, "due_date": null,
                "is_blocked": true, "blocker_reason": "waiting", "acceptance_criteria": null,
                "entered_column_at": "2024-01-03T00:00:00.000Z",
                "started_at": "2024-01-03T00:00:00.000Z", "completed_at": null,
                "updated_at": "2024-01-03T00:00:00.000Z",
                "assignee_type": "agent", "assignee_id": agent_id
            }),
        ],
    );
    m.insert(
        "card_transitions".into(),
        vec![json!({
            "id": "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
            "card_id": card_id_2,
            "from_column_id": col_todo,
            "to_column_id": col_doing,
            "moved_by_type": "user",
            "moved_by_id": "00000000-0000-4000-8000-000000000001",
            "moved_at": "2024-01-03T00:00:00.000Z"
        })],
    );
    m.insert(
        "tags".into(),
        vec![json!({
            "id": tag_id, "project_id": project_id, "name": "rust",
            "color_hex": "#DEA584", "created_at": "2024-01-01T00:00:00.000Z"
        })],
    );
    m.insert(
        "card_tags".into(),
        vec![json!({ "card_id": card_id, "tag_id": tag_id })],
    );
    m.insert(
        "card_subtasks".into(),
        vec![json!({
            "id": "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
            "card_id": card_id, "title": "Write tests", "is_done": true,
            "position": 1000.0, "created_at": "2024-01-02T01:00:00.000Z"
        })],
    );
    m.insert(
        "card_comments".into(),
        vec![json!({
            "id": "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
            "card_id": card_id, "author_type": "user",
            "author_id": "00000000-0000-4000-8000-000000000001",
            "body": "LGTM", "created_at": "2024-01-02T02:00:00.000Z"
        })],
    );
    m.insert(
        "card_dependencies".into(),
        vec![json!({
            "source_card_id": card_id,
            "target_card_id": card_id_2,
            "relation_type": "blocks",
            "created_at": "2024-01-02T03:00:00.000Z"
        })],
    );
    m.insert(
        "agents".into(),
        vec![json!({
            "id": agent_id,
            "name": "Importer Bot",
            "role": "member",
            "token_prefix": "existan_ag_imp",
            "token_hash": "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
            "created_by": null,
            "created_at": "2024-01-01T00:00:00.000Z",
            "last_used_at": null,
            "revoked_at": null,
            "webhook_url": null,
            "webhook_secret": null,
            "webhook_events": ["card.created"],
            "webhook_project_ids": [project_id]
        })],
    );

    // Ensure every IMPORT_TABLES key exists (empty ok).
    for t in IMPORT_TABLES {
        m.entry((*t).to_string()).or_default();
    }
    m
}

async fn start_mock() -> (String, tokio::task::JoinHandle<()>) {
    let state = MockState {
        tables: Arc::new(sample_tables()),
    };
    let app = Router::new()
        .route("/rest/v1/{table}", get(mock_table))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });
    (format!("http://{addr}"), handle)
}

async fn api_get(db_path: &std::path::Path, uri: &str) -> (StatusCode, Value) {
    let db = Db::open(db_path).unwrap();
    let app = test_router(db);
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test]
async fn dry_run_counts_without_writing_sqlite() {
    let (url, _handle) = start_mock().await;
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("dry.db");
    assert!(!db_path.exists());

    let report = run_import(ImportConfig {
        db_path: db_path.to_string_lossy().into(),
        supabase_url: url,
        service_key: "test-service-key".into(),
        dry_run: true,
    })
    .await
    .unwrap();

    assert!(report.dry_run);
    let by_table: HashMap<_, _> = report
        .tables
        .iter()
        .map(|t| (t.table.as_str(), t.rows))
        .collect();
    assert_eq!(by_table["projects"], 1);
    assert_eq!(by_table["columns"], 3);
    assert_eq!(by_table["cards"], 2);
    assert_eq!(by_table["agents"], 1);
    assert!(!db_path.exists(), "dry-run must not create the database");
}

#[tokio::test]
async fn import_writes_rows_and_is_idempotent() {
    let (url, _handle) = start_mock().await;
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("import.db");

    let cfg = ImportConfig {
        db_path: db_path.to_string_lossy().into(),
        supabase_url: url,
        service_key: "test-service-key".into(),
        dry_run: false,
    };

    let report = run_import(cfg.clone()).await.unwrap();
    assert!(!report.dry_run);
    assert_eq!(
        report.tables.iter().find(|t| t.table == "cards").unwrap().rows,
        2
    );

    // Idempotent re-run
    let report2 = run_import(cfg).await.unwrap();
    assert_eq!(
        report2.tables.iter().find(|t| t.table == "cards").unwrap().rows,
        2
    );

    // Verify via Rust API
    let (status, body) = api_get(&db_path, "/api/projects").await;
    assert_eq!(status, StatusCode::OK);
    let projects = body["projects"].as_array().unwrap();
    assert!(
        projects.iter().any(|p| p["name"] == "Imported Board" && p["id"] == 42),
        "projects={projects:?}"
    );

    let (status, body) = api_get(&db_path, "/api/cards?project_id=42").await;
    assert_eq!(status, StatusCode::OK);
    let cards = body["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    let ship = cards.iter().find(|c| c["display_key"] == "IMP-1").unwrap();
    assert_eq!(ship["title"], "Ship Step 4");
    assert_eq!(ship["id"], 7);
    let tags = ship["tags"].as_array().unwrap();
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0]["name"], "rust");

    let (status, body) = api_get(&db_path, "/api/cards/7/subtasks").await;
    assert_eq!(status, StatusCode::OK);
    let subtasks = body["subtasks"].as_array().unwrap();
    assert_eq!(subtasks.len(), 1);
    assert_eq!(subtasks[0]["title"], "Write tests");
    assert_eq!(subtasks[0]["is_done"], true);

    let (status, body) = api_get(&db_path, "/api/cards/7/comments").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["comments"].as_array().unwrap().len(), 1);

    let (status, body) = api_get(&db_path, "/api/cards/7/dependencies").await;
    assert_eq!(status, StatusCode::OK);
    let deps = body["dependencies"].as_array().unwrap();
    assert_eq!(deps.len(), 1);

    let (status, body) = api_get(&db_path, "/api/agents").await;
    assert_eq!(status, StatusCode::OK);
    let agents = body["agents"].as_array().unwrap();
    assert!(agents.iter().any(|a| a["name"] == "Importer Bot"));

    // next_seq / new card allocation should continue past imported keys
    let db = Db::open(&db_path).unwrap();
    let app = test_router(db);
    let req = Request::builder()
        .method("POST")
        .uri("/api/cards")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "project_id": 42,
                "title": "After import"
            }))
            .unwrap(),
        ))
        .unwrap();
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(created["card"]["display_key"], "IMP-3");
}

// Silence unused warning if SocketAddr import shifts.
#[allow(dead_code)]
fn _addr_ty(_: SocketAddr) {}
