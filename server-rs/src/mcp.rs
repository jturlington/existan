//! Built-in Streamable HTTP MCP server (`POST /mcp`).
//!
//! Stateless JSON-RPC 2.0 over HTTP. Authenticate with an agent bearer token
//! (`Authorization: Bearer existan_ag_...`). Tools call domain logic directly
//! (no loopback HTTP). No Resources, Prompts, OAuth, or SSE push.

use crate::console::{actor_label, emit_event};
use crate::db::{Db, DbError};
use crate::metrics::parse_metrics_days;
use crate::models::{clamp_claim_ttl, Card, CardWriteBody, RequestActor, AGENT_TOKEN_PREFIX};
use crate::plugins::{
    build_after_claim_ctx, build_after_comment_ctx, build_after_create_ctx, build_after_move_ctx,
    build_after_release_ctx, check_before_card_claim, check_before_card_create,
    check_before_card_move, fire_after_hooks, PluginEngine, EVENT_AFTER_CARD_CLAIM,
    EVENT_AFTER_CARD_CREATE, EVENT_AFTER_CARD_MOVE, EVENT_AFTER_CARD_RELEASE,
    EVENT_AFTER_COMMENT_CREATE,
};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};
use std::sync::MutexGuard;
use std::time::Instant;

const PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";

fn with_db_mcp<T, F>(state: &AppState, f: F) -> Result<T, DbError>
where
    F: FnOnce(&Db) -> Result<T, DbError>,
{
    let db: MutexGuard<'_, Db> = state
        .db
        .lock()
        .map_err(|_| DbError::BadRequest("Database lock poisoned.".into()))?;
    f(&db)
}

fn resolve_agent(state: &AppState, headers: &HeaderMap) -> Result<RequestActor, Response> {
    let bearer = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let Some(token) = bearer else {
        return Err(unauthorized_http("Missing Authorization Bearer token."));
    };
    if !token.starts_with(AGENT_TOKEN_PREFIX) {
        return Err(unauthorized_http(
            "MCP requires an agent bearer token (existan_ag_...).",
        ));
    }
    match with_db_mcp(state, |db| db.resolve_agent_token(token)) {
        Ok(agent) => {
            let _ = with_db_mcp(state, |db| db.touch_agent_last_used(&agent.id));
            Ok(RequestActor {
                actor_type: "agent".into(),
                id: agent.id,
                name: agent.name,
                role: agent.role,
                project_scope: agent.token_project_ids,
            })
        }
        Err(_) => Err(unauthorized_http("Invalid or revoked agent token.")),
    }
}

fn unauthorized_http(message: &str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({
            "jsonrpc": "2.0",
            "error": { "code": -32001, "message": message },
            "id": null
        })),
    )
        .into_response()
}

fn rpc_result(id: Value, result: Value) -> Response {
    (StatusCode::OK, Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))).into_response()
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        })),
    )
        .into_response()
}

fn tool_text_result(id: Value, payload: Value, is_error: bool) -> Response {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    rpc_result(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "isError": is_error
        }),
    )
}

fn domain_error_payload(err: &DbError) -> (Value, bool) {
    match err {
        DbError::ClaimConflict {
            claimed_by,
            claimed_by_label,
            lease_expires_at,
        } => (
            json!({
                "error": "Card is already claimed",
                "claimed_by": claimed_by,
                "claimed_by_label": claimed_by_label,
                "lease_expires_at": lease_expires_at,
            }),
            true,
        ),
        DbError::BadRequest(m)
        | DbError::NotFound(m)
        | DbError::Conflict(m)
        | DbError::Unauthorized(m)
        | DbError::Forbidden(m) => (json!({ "error": m }), true),
        DbError::PluginRejected { plugin, reason } => (
            json!({
                "error": reason,
                "plugin": plugin,
            }),
            true,
        ),
        DbError::Sqlite(e) => {
            tracing::error!("mcp sqlite error: {e}");
            (json!({ "error": "Internal server error." }), true)
        }
    }
}

/// GET /mcp — Streamable HTTP info (stateless; no SSE stream).
pub async fn mcp_get() -> impl IntoResponse {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({
            "error": "Method Not Allowed",
            "message": "Existan MCP uses Streamable HTTP. Send JSON-RPC 2.0 requests via POST /mcp with an agent bearer token.",
            "transport": "streamable-http",
            "protocolVersions": PROTOCOL_VERSIONS,
            "serverInfo": {
                "name": "existan",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
    )
}

/// POST /mcp — JSON-RPC 2.0 Streamable HTTP (stateless).
pub async fn mcp_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match resolve_agent(&state, &headers) {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return rpc_error(Value::Null, -32700, "Parse error: invalid JSON.");
        }
    };

    // Batch not required for YAGNI; reject clearly.
    if parsed.is_array() {
        return rpc_error(
            Value::Null,
            -32600,
            "JSON-RPC batches are not supported; send one request object.",
        );
    }

    let obj = match parsed.as_object() {
        Some(o) => o,
        None => return rpc_error(Value::Null, -32600, "Invalid Request."),
    };

    let jsonrpc = obj.get("jsonrpc").and_then(|v| v.as_str()).unwrap_or("");
    if jsonrpc != "2.0" {
        return rpc_error(
            obj.get("id").cloned().unwrap_or(Value::Null),
            -32600,
            "jsonrpc must be \"2.0\".",
        );
    }

    let method = obj.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = obj.get("id").cloned();
    let params = obj.get("params").cloned().unwrap_or(Value::Object(Map::new()));

    // Notifications (no id) — accept initialized with 202 empty body.
    if id.is_none() {
        if method == "notifications/initialized" || method == "initialized" {
            return StatusCode::ACCEPTED.into_response();
        }
        return StatusCode::ACCEPTED.into_response();
    }
    let id = id.unwrap();

    match method {
        "initialize" => {
            emit_event(
                "[MCP]",
                format!(
                    "initialize agent={}",
                    actor_label(&actor.actor_type, &actor.name)
                ),
            );
            let requested = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let version = if PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                DEFAULT_PROTOCOL_VERSION
            };
            rpc_result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "existan",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => rpc_result(id, json!({})),
        "tools/list" => {
            let mut tools = tool_definitions();
            if let Ok(guard) = state.plugins.lock() {
                tools.extend(guard.plugin_mcp_tool_definitions());
            }
            rpc_result(id, json!({ "tools": tools }))
        }
        "tools/call" => handle_tools_call(&state, &actor, id, params),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        _ => rpc_error(id, -32601, &format!("Method not found: {method}")),
    }
}

fn handle_tools_call(state: &AppState, actor: &RequestActor, id: Value, params: Value) -> Response {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let started = Instant::now();
    let who = actor_label(&actor.actor_type, &actor.name);

    let outcome = dispatch_tool(state, actor, &name, arguments);
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    match outcome {
        Ok(payload) => {
            emit_event(
                "[MCP]",
                format!("tools/call name={name} agent={who} ok {ms:.1}ms"),
            );
            tool_text_result(id, payload, false)
        }
        Err(err) => {
            let (payload, is_error) = domain_error_payload(&err);
            emit_event(
                "[MCP]",
                format!("tools/call name={name} agent={who} err {ms:.1}ms"),
            );
            tool_text_result(id, payload, is_error)
        }
    }
}

fn mcp_claim_next_respecting_plugins(
    state: &AppState,
    project_id: i64,
    column_id: Option<&str>,
    work_type: Option<&str>,
    actor: &RequestActor,
    ttl: i64,
) -> Result<Option<Card>, DbError> {
    let candidates =
        with_db_mcp(state, |db| db.list_claimable_cards(project_id, column_id, work_type))?;
    for candidate in candidates {
        let allowed = match check_before_card_claim(&state.plugins, &state.db, actor, &candidate)
        {
            Ok(()) => true,
            Err(DbError::PluginRejected { .. }) => false,
            Err(e) => return Err(e),
        };
        if !allowed {
            continue;
        }
        match with_db_mcp(state, |db| db.claim_card(candidate.id, actor, ttl)) {
            Ok((card, _)) => {
                if let Ok(ctx) = with_db_mcp(state, |db| {
                    let project = db.get_project(card.project_id.unwrap_or(0))?;
                    let column = db.get_column(card.column_id.as_deref().unwrap_or(""))?;
                    Ok(build_after_claim_ctx(db, actor, &project, &card, &column))
                }) {
                    fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_CLAIM, ctx);
                }
                return Ok(Some(card));
            }
            Err(DbError::ClaimConflict { .. }) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

fn dispatch_tool(
    state: &AppState,
    actor: &RequestActor,
    name: &str,
    args: Value,
) -> Result<Value, DbError> {
    match name {
        "list_projects" => {
            let include_archived = args
                .get("include_archived")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let projects = with_db_mcp(state, |db| db.list_projects())?;
            let filtered: Vec<_> = projects
                .into_iter()
                .filter(|p| include_archived || !p.archived)
                .filter(|p| actor.allows_project(p.id))
                .collect();
            Ok(json!({ "projects": filtered }))
        }
        "list_columns" => {
            let project_id = require_i64(&args, "project_id")?;
            require_scoped_project(actor, project_id)?;
            let columns = with_db_mcp(state, |db| db.list_columns(project_id))?;
            Ok(json!({ "columns": columns }))
        }
        "list_cards" => {
            let project_id = require_i64(&args, "project_id")?;
            require_scoped_project(actor, project_id)?;
            let column_id = args.get("column_id").and_then(|v| v.as_str());
            let search = args.get("search").and_then(|v| v.as_str());
            let unclaimed_only = args
                .get("unclaimed_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let work_type = args.get("work_type").and_then(|v| v.as_str());
            let cards = with_db_mcp(state, |db| {
                db.list_cards_filtered(project_id, column_id, search, unclaimed_only, work_type)
            })?;
            Ok(json!({ "cards": cards }))
        }
        "get_card" => {
            let card_id = require_i64(&args, "card_id")?;
            require_scoped_card(state, actor, card_id)?;
            with_db_mcp(state, |db| db.get_card_detail_json(card_id))
        }
        "create_card" => {
            if !actor.can_write_board() {
                return Err(DbError::Forbidden(
                    "Write access requires member or admin role.".into(),
                ));
            }
            let body: CardWriteBody = serde_json::from_value(args).map_err(|e| {
                DbError::BadRequest(format!("Invalid create_card arguments: {e}"))
            })?;
            if let Some(pid) = body.project_id {
                require_scoped_project(actor, pid)?;
            }
            check_before_card_create(&state.plugins, &state.db, actor, &body)?;
            let card = with_db_mcp(state, |db| db.create_card_as(&body, actor))?;
            if let Ok(ctx) = with_db_mcp(state, |db| {
                let project = db.get_project(card.project_id.unwrap_or(0))?;
                let to_column = db.get_column(card.column_id.as_deref().unwrap_or(""))?;
                Ok(build_after_create_ctx(db, actor, &project, &card, &to_column))
            }) {
                fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_CREATE, ctx);
            }
            Ok(json!({ "card": card }))
        }
        "update_card" => {
            if !actor.can_write_board() {
                return Err(DbError::Forbidden(
                    "Write access requires member or admin role.".into(),
                ));
            }
            let card_id = require_i64(&args, "card_id")?;
            require_scoped_card(state, actor, card_id)?;
            let mut patch_args = args.clone();
            if let Some(obj) = patch_args.as_object_mut() {
                obj.remove("card_id");
                // Accept blocked / blocked_reason aliases from MCP clients.
                if let Some(blocked) = obj.remove("blocked") {
                    obj.insert("is_blocked".into(), blocked);
                }
                if let Some(reason) = obj.remove("blocked_reason") {
                    obj.insert("blocker_reason".into(), reason);
                }
            }
            let body: CardWriteBody = serde_json::from_value(patch_args).map_err(|e| {
                DbError::BadRequest(format!("Invalid update_card arguments: {e}"))
            })?;
            let before = with_db_mcp(state, |db| db.get_card(card_id))?;
            check_before_card_move(&state.plugins, &state.db, actor, card_id, &body)?;
            let card = with_db_mcp(state, |db| db.patch_card_as(card_id, &body, actor))?;
            if before.column_id != card.column_id {
                if let Ok(ctx) = with_db_mcp(state, |db| {
                    let project = db.get_project(card.project_id.unwrap_or(0))?;
                    let from = db.get_column(before.column_id.as_deref().unwrap_or(""))?;
                    let to = db.get_column(card.column_id.as_deref().unwrap_or(""))?;
                    Ok(build_after_move_ctx(db, actor, &project, &card, &from, &to))
                }) {
                    fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_MOVE, ctx);
                }
            }
            Ok(json!({ "card": card }))
        }
        "move_card" => {
            if !actor.can_write_board() {
                return Err(DbError::Forbidden(
                    "Write access requires member or admin role.".into(),
                ));
            }
            let card_id = require_i64(&args, "card_id")?;
            require_scoped_card(state, actor, card_id)?;
            let column_id = require_str(&args, "column_id")?.to_string();
            let position = args.get("position").and_then(|v| v.as_f64());
            let body = CardWriteBody {
                column_id: Some(column_id),
                position,
                via: Some("mcp".into()),
                ..Default::default()
            };
            let before = with_db_mcp(state, |db| db.get_card(card_id))?;
            check_before_card_move(&state.plugins, &state.db, actor, card_id, &body)?;
            let card = with_db_mcp(state, |db| db.patch_card_as(card_id, &body, actor))?;
            if before.column_id != card.column_id {
                if let Ok(ctx) = with_db_mcp(state, |db| {
                    let project = db.get_project(card.project_id.unwrap_or(0))?;
                    let from = db.get_column(before.column_id.as_deref().unwrap_or(""))?;
                    let to = db.get_column(card.column_id.as_deref().unwrap_or(""))?;
                    Ok(build_after_move_ctx(db, actor, &project, &card, &from, &to))
                }) {
                    fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_MOVE, ctx);
                }
            }
            Ok(json!({ "card": card }))
        }
        "add_comment" => {
            if !actor.can_write_board() {
                return Err(DbError::Forbidden(
                    "Write access requires member or admin role.".into(),
                ));
            }
            let card_id = require_i64(&args, "card_id")?;
            require_scoped_card(state, actor, card_id)?;
            let body_text = require_str(&args, "body")?;
            let comment =
                with_db_mcp(state, |db| db.create_comment_as(card_id, body_text, actor))?;
            if let Ok(ctx) = with_db_mcp(state, |db| {
                let card = db.get_card(card_id)?;
                let project = db.get_project(card.project_id.unwrap_or(0))?;
                Ok(build_after_comment_ctx(db, actor, &project, &card, &comment))
            }) {
                fire_after_hooks(&state.plugins, EVENT_AFTER_COMMENT_CREATE, ctx);
            }
            Ok(json!({ "comment": comment }))
        }
        "claim_card" => {
            if !actor.can_write_board() {
                return Err(DbError::Forbidden(
                    "Write access requires member or admin role.".into(),
                ));
            }
            let card_id = require_i64(&args, "card_id")?;
            let card = require_scoped_card(state, actor, card_id)?;
            let ttl = clamp_claim_ttl(args.get("ttl_seconds").and_then(|v| v.as_i64()));
            check_before_card_claim(&state.plugins, &state.db, actor, &card)?;
            let (card, renewed) =
                with_db_mcp(state, |db| db.claim_card(card_id, actor, ttl))?;
            if let Ok(ctx) = with_db_mcp(state, |db| {
                let project = db.get_project(card.project_id.unwrap_or(0))?;
                let column = db.get_column(card.column_id.as_deref().unwrap_or(""))?;
                Ok(build_after_claim_ctx(db, actor, &project, &card, &column))
            }) {
                fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_CLAIM, ctx);
            }
            Ok(json!({ "card": card, "renewed": renewed }))
        }
        "release_card" => {
            if !actor.can_write_board() {
                return Err(DbError::Forbidden(
                    "Write access requires member or admin role.".into(),
                ));
            }
            let card_id = require_i64(&args, "card_id")?;
            require_scoped_card(state, actor, card_id)?;
            let card = with_db_mcp(state, |db| db.release_card(card_id, actor))?;
            if let Ok(ctx) = with_db_mcp(state, |db| {
                let project = db.get_project(card.project_id.unwrap_or(0))?;
                let column = db.get_column(card.column_id.as_deref().unwrap_or(""))?;
                Ok(build_after_release_ctx(db, actor, &project, &card, &column))
            }) {
                fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_RELEASE, ctx);
            }
            Ok(json!({ "card": card }))
        }
        "claim_next_card" => {
            if !actor.can_write_board() {
                return Err(DbError::Forbidden(
                    "Write access requires member or admin role.".into(),
                ));
            }
            let project_id = require_i64(&args, "project_id")?;
            require_scoped_project(actor, project_id)?;
            let column_id = args.get("column_id").and_then(|v| v.as_str());
            let work_type = args.get("work_type").and_then(|v| v.as_str());
            let ttl = clamp_claim_ttl(args.get("ttl_seconds").and_then(|v| v.as_i64()));
            let card = mcp_claim_next_respecting_plugins(
                state, project_id, column_id, work_type, actor, ttl,
            )?;
            Ok(json!({
                "claimed": card.is_some(),
                "card": card
            }))
        }
        "list_custom_fields" => {
            let entity_type = args
                .get("entity_type")
                .and_then(|v| v.as_str())
                .map(|s| crate::custom_fields::parse_entity_type(s))
                .transpose()?;
            let fields = with_db_mcp(state, |db| db.list_custom_fields(entity_type, false))?;
            Ok(json!({ "fields": fields }))
        }
        "get_metrics" => {
            let project_id = require_i64(&args, "project_id")?;
            require_scoped_project(actor, project_id)?;
            let days_raw = args.get("days").map(|v| match v {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                _ => String::new(),
            });
            let days = parse_metrics_days(days_raw.as_deref()).ok_or_else(|| {
                DbError::BadRequest("days must be an integer between 7 and 90.".into())
            })?;
            with_db_mcp(state, |db| db.project_flow_metrics(project_id, days))
        }
        "" => Err(DbError::BadRequest("Tool name is required.".into())),
        other => call_plugin_mcp_tool(state, actor, other, args),
    }
}

fn call_plugin_mcp_tool(
    state: &AppState,
    actor: &RequestActor,
    name: &str,
    args: Value,
) -> Result<Value, DbError> {
    let found = state
        .plugins
        .lock()
        .map_err(|_| DbError::BadRequest("Plugin engine lock poisoned.".into()))?
        .find_plugin_mcp_tool(name);
    let Some((plugin_id, handler, lua, min_role)) = found else {
        return Err(DbError::BadRequest(format!("Unknown tool: {name}")));
    };
    // H11: plugin MCP tools default to member; honor optional min_role.
    let required = min_role.unwrap_or_else(|| "member".into());
    let rank = |r: &str| match r {
        "admin" => 3u8,
        "member" => 2,
        "viewer" => 1,
        _ => 0,
    };
    if rank(&actor.role) < rank(&required) {
        return Err(DbError::Forbidden(format!(
            "Tool '{name}' requires role '{required}' or higher."
        )));
    }
    PluginEngine::with_active_engine_shared(&state.plugins, || {
        PluginEngine::invoke_plugin_mcp_tool(&plugin_id, &lua, &handler, &args, actor)
            .map_err(DbError::BadRequest)
    })
}

fn require_i64(args: &Value, key: &str) -> Result<i64, DbError> {
    args.get(key)
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0)
        .ok_or_else(|| DbError::BadRequest(format!("{key} is required.")))
}

fn require_scoped_project(actor: &RequestActor, project_id: i64) -> Result<(), DbError> {
    if actor.allows_project(project_id) {
        Ok(())
    } else {
        Err(DbError::Forbidden(
            "Agent token is not scoped to this project.".into(),
        ))
    }
}

fn require_scoped_card(
    state: &AppState,
    actor: &RequestActor,
    card_id: i64,
) -> Result<crate::models::Card, DbError> {
    let card = with_db_mcp(state, |db| db.get_card(card_id))?;
    if let Some(pid) = card.project_id {
        require_scoped_project(actor, pid)?;
    }
    Ok(card)
}

fn require_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, DbError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DbError::BadRequest(format!("{key} is required.")))
}

fn tool_definitions() -> Vec<Value> {
    vec![
        tool(
            "list_projects",
            "List Existan projects. Optionally include archived projects.",
            json!({
                "type": "object",
                "properties": {
                    "include_archived": {
                        "type": "boolean",
                        "description": "When true, include archived projects. Default false."
                    }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "list_columns",
            "List board columns for a project (ordered by position).",
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "integer", "description": "Project id." }
                },
                "required": ["project_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "list_cards",
            "List cards in a project with optional filters (column, search, unclaimed, work type).",
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "integer" },
                    "column_id": { "type": "string" },
                    "search": { "type": "string", "description": "Case-insensitive match on title, description, or display key." },
                    "unclaimed_only": { "type": "boolean", "description": "Only cards without an active lease." },
                    "work_type": { "type": "string", "enum": ["feature", "bug", "tech_debt", "risk", "chore"] }
                },
                "required": ["project_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "get_card",
            "Fetch a fully enriched card including subtasks, comments, tags, dependencies, transitions, metadata, and lease status.",
            json!({
                "type": "object",
                "properties": {
                    "card_id": { "type": "integer" }
                },
                "required": ["card_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "create_card",
            "Create a card on a project board.",
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "integer" },
                    "column_id": { "type": "string" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "work_type": { "type": "string" },
                    "class_of_service": { "type": "string" },
                    "estimate": { "type": ["number", "null"] },
                    "due_date": { "type": ["string", "null"] },
                    "acceptance_criteria": { "type": "string" },
                    "metadata": { "type": "object" }
                },
                "required": ["project_id", "column_id", "title"],
                "additionalProperties": true
            }),
        ),
        tool(
            "update_card",
            "Patch card fields (title, description, metadata, blocked, etc.).",
            json!({
                "type": "object",
                "properties": {
                    "card_id": { "type": "integer" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "work_type": { "type": "string" },
                    "class_of_service": { "type": "string" },
                    "estimate": {},
                    "due_date": {},
                    "acceptance_criteria": { "type": "string" },
                    "metadata": { "type": "object" },
                    "blocked": { "type": "boolean" },
                    "blocked_reason": { "type": "string" },
                    "is_blocked": { "type": "boolean" },
                    "blocker_reason": { "type": "string" },
                    "assignee_type": {},
                    "assignee_id": {}
                },
                "required": ["card_id"],
                "additionalProperties": true
            }),
        ),
        tool(
            "move_card",
            "Move a card to another column (optional position).",
            json!({
                "type": "object",
                "properties": {
                    "card_id": { "type": "integer" },
                    "column_id": { "type": "string" },
                    "position": { "type": "number" }
                },
                "required": ["card_id", "column_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "add_comment",
            "Add a comment to a card (authored as the calling agent).",
            json!({
                "type": "object",
                "properties": {
                    "card_id": { "type": "integer" },
                    "body": { "type": "string" }
                },
                "required": ["card_id", "body"],
                "additionalProperties": false
            }),
        ),
        tool(
            "claim_card",
            "Atomically claim or renew a card lease. Returns 409-style error payload if another holder has an active lease.",
            json!({
                "type": "object",
                "properties": {
                    "card_id": { "type": "integer" },
                    "ttl_seconds": {
                        "type": "integer",
                        "description": "Lease TTL seconds (default 900, clamped 30..86400)."
                    }
                },
                "required": ["card_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "release_card",
            "Release your card lease (admins may release any active lease).",
            json!({
                "type": "object",
                "properties": {
                    "card_id": { "type": "integer" }
                },
                "required": ["card_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "claim_next_card",
            "Atomically select and claim the next unclaimed non-blocked card in a column (defaults to first non-done column).",
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "integer" },
                    "column_id": { "type": "string" },
                    "work_type": { "type": "string" },
                    "ttl_seconds": { "type": "integer" }
                },
                "required": ["project_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "list_custom_fields",
            "List install-level custom field definitions.",
            json!({
                "type": "object",
                "properties": {
                    "entity_type": {
                        "type": "string",
                        "enum": ["project", "card"],
                        "description": "Optional filter."
                    }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "get_metrics",
            "Flow metrics / CFD summary for a project.",
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "integer" },
                    "days": {
                        "type": "integer",
                        "description": "Window length 7..90 (default 14)."
                    }
                },
                "required": ["project_id"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema
    })
}
