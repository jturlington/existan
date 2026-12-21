//! HTTP routes matching the `kanban.py` / `web` JSON contract.

use crate::auth::{
    argon2_semaphore, clamp_invite_expiry_hours, constant_time_eq_str, dummy_password_verify,
    global_auth_limiter, json_with_cookie, parse_session_cookie, request_wants_secure_cookie,
    same_origin_ok, session_clear_cookie, session_set_cookie, verify_password, SESSION_TTL_SECS,
};
use crate::console::{actor_label, emit_access, emit_event};
use crate::db::{Db, DbError};
use crate::metrics::parse_metrics_days;
use crate::custom_fields::parse_entity_type;
use crate::models::{
    clamp_claim_ttl, local_user_json, AuthBody, Card, CardWriteBody, ClaimCardBody, ClaimNextBody,
    CreateAgentBody, CreateColumnBody, CreateCommentBody, CreateCustomFieldBody, CreateInviteBody,
    CreateProjectBody, CreateSubtaskBody, CreateTagBody, DependencyBody, PatchAgentWebhookBody,
    PatchColumnBody, PatchCustomFieldBody, PatchProjectBody, PatchProjectPreferencesBody,
    PatchSubtaskBody, PatchUserBody, ReorderColumnsBody, ReorderCustomFieldsBody,
    ReorderProjectsBody, RequestActor, AGENT_TOKEN_PREFIX, LOCAL_USER_EMAIL, LOCAL_USER_ID,
};
use crate::plugins::{
    actor_context, build_after_claim_ctx, build_after_comment_ctx, build_after_create_ctx,
    build_after_move_ctx, build_after_release_ctx, check_before_card_claim,
    check_before_card_create, check_before_card_move, fire_after_hooks, PluginEngine,
    SharedPluginEngine, EVENT_AFTER_CARD_CLAIM, EVENT_AFTER_CARD_CREATE, EVENT_AFTER_CARD_MOVE,
    EVENT_AFTER_CARD_RELEASE, EVENT_AFTER_COMMENT_CREATE,
};
use crate::webhooks::{
    agent_matches_webhook_filters, build_webhook_payload, compact_json_bytes,
    deliver_webhook_with_retries, is_known_webhook_event,
};
use axum::extract::{FromRequestParts, Path, Query, Request, State};
use axum::http::header::{AUTHORIZATION, HeaderMap};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::body::Bytes;
use axum::routing::{any, delete, get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::path::Path as FsPath;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use uuid::Uuid;

use crate::mcp::{mcp_get, mcp_post};
use crate::static_files::{serve_spa, WebDistOverride};

pub use crate::state::AppState;

fn api_router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/auth/me", get(auth_me))
        .route("/auth/mode", get(auth_mode))
        .route("/auth/setup", post(auth_setup))
        .route("/auth/login", post(auth_login))
        .route("/auth/signin", post(auth_login))
        .route("/auth/logout", post(auth_logout))
        .route("/auth/signout", post(auth_logout))
        .route("/auth/password", post(auth_password))
        .route("/auth/accept-invite", post(auth_accept_invite))
        .route("/auth/signup", post(auth_signup_legacy))
        .route("/admin/users", get(admin_list_users))
        .route("/admin/users/{id}", patch(admin_patch_user))
        .route("/admin/invites", get(admin_list_invites).post(admin_create_invite))
        .route("/admin/invites/{id}", delete(admin_delete_invite))
        .route("/projects", get(list_projects).post(create_project))
        .route("/projects/order", put(reorder_projects))
        .route(
            "/projects/{id}",
            patch(patch_project).delete(delete_project),
        )
        .route(
            "/projects/{id}/preferences",
            patch(patch_project_preferences),
        )
        .route(
            "/projects/{id}/columns",
            get(list_project_columns).post(create_project_column),
        )
        .route(
            "/projects/{id}/columns/reorder",
            post(reorder_project_columns),
        )
        .route("/projects/{id}/metrics", get(project_metrics))
        .route("/columns", get(list_columns_query).post(create_column_query))
        .route(
            "/columns/{id}",
            patch(patch_column).delete(delete_column),
        )
        .route("/cards", get(list_cards).post(create_card))
        .route(
            "/cards/{id}",
            patch(patch_card).delete(delete_card),
        )
        .route("/cards/{id}/claim", post(claim_card))
        .route("/cards/{id}/release", post(release_card))
        .route("/projects/{id}/claim-next", post(claim_next_card))
        .route("/cards/{id}/transitions", get(list_transitions))
        .route(
            "/cards/{id}/subtasks",
            get(list_subtasks).post(create_subtask),
        )
        .route(
            "/cards/{id}/subtasks/{subtask_id}",
            patch(patch_subtask).delete(delete_subtask),
        )
        .route(
            "/cards/{id}/comments",
            get(list_comments).post(create_comment),
        )
        .route(
            "/cards/{id}/comments/{comment_id}",
            delete(delete_comment),
        )
        .route(
            "/cards/{id}/dependencies",
            get(list_dependencies)
                .post(create_dependency)
                .delete(delete_dependency),
        )
        .route("/tags", get(list_tags).post(create_tag))
        .route("/tags/{id}", delete(delete_tag))
        .route("/actors", get(list_actors))
        .route("/agents", get(list_agents).post(create_agent))
        .route("/agents/{id}", delete(revoke_agent))
        .route("/agents/{id}/revoke", post(revoke_agent_post))
        .route("/agents/{id}/webhook", patch(patch_agent_webhook))
        .route("/agents/{id}/deliveries", get(list_agent_deliveries))
        .route(
            "/custom-fields",
            get(list_custom_fields).post(create_custom_field),
        )
        .route(
            "/custom-fields/order",
            put(reorder_custom_fields),
        )
        .route(
            "/custom-fields/{id}",
            patch(patch_custom_field).delete(delete_custom_field),
        )
        .route("/plugins", get(list_plugins))
        .route("/plugins/reload", post(reload_plugins))
        .route(
            "/plugins/{plugin}/{*path}",
            any(plugin_http_route),
        )
        .route("/plugins/{plugin}", any(plugin_http_route_root))
}

pub fn app_router(state: AppState) -> Router {
    let log_state = state.clone();
    Router::new()
        .nest("/api", api_router())
        .route("/mcp", axum::routing::get(mcp_get).post(mcp_post))
        .fallback(axum::routing::any(spa_fallback))
        .with_state(state)
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            let state = log_state.clone();
            async move { access_log_middleware(state, req, next).await }
        }))
}

async fn spa_fallback(State(state): State<AppState>, req: Request) -> axum::response::Response {
    serve_spa(&state.web_dist, req.uri())
}

/// Fast per-request access log (ANSI colors; static assets dimmed unless error).
async fn access_log_middleware(state: AppState, req: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let path_q = format!("{path}{query}");
    // Copy bearer before awaiting so we never hold `&Request` across an await.
    let bearer = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    let actor = resolve_actor_label(&state, bearer.as_deref(), &method);
    let res = next.run(req).await;
    emit_access(
        method.as_str(),
        &path_q,
        res.status().as_u16(),
        start.elapsed(),
        &actor,
    );
    res
}

fn resolve_actor_label(state: &AppState, bearer: Option<&str>, method: &Method) -> String {
    if let Some(token) = bearer {
        if token.starts_with(AGENT_TOKEN_PREFIX) {
            match with_db(state, |db| db.resolve_agent_token(token)) {
                Ok(agent) => {
                    if !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
                        emit_event(
                            "[AGENT]",
                            format!("auth ok name={} role={}", agent.name, agent.role),
                        );
                    }
                    return actor_label("agent", &agent.name);
                }
                Err(_) => return "agent:?".into(),
            }
        }
    }
    actor_label("user", LOCAL_USER_EMAIL)
}

struct ApiError(DbError);

impl From<DbError> for ApiError {
    fn from(value: DbError) -> Self {
        Self(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match &self.0 {
            DbError::ClaimConflict {
                claimed_by,
                claimed_by_label,
                lease_expires_at,
            } => (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "Card is already claimed",
                    "claimed_by": claimed_by,
                    "claimed_by_label": claimed_by_label,
                    "lease_expires_at": lease_expires_at,
                })),
            )
                .into_response(),
            DbError::PluginRejected { plugin, reason } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "error": reason,
                    "plugin": plugin,
                })),
            )
                .into_response(),
            other => {
                let (status, msg) = match other {
                    DbError::BadRequest(m) => (StatusCode::BAD_REQUEST, m.clone()),
                    DbError::NotFound(m) => (StatusCode::NOT_FOUND, m.clone()),
                    DbError::Conflict(m) => (StatusCode::CONFLICT, m.clone()),
                    DbError::Unauthorized(m) => (StatusCode::UNAUTHORIZED, m.clone()),
                    DbError::Forbidden(m) => (StatusCode::FORBIDDEN, m.clone()),
                    DbError::PluginRejected { .. } => unreachable!(),
                    DbError::ClaimConflict { .. } => unreachable!(),
                    DbError::Sqlite(e) => {
                        tracing::error!("sqlite error: {e}");
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Internal server error.".into(),
                        )
                    }
                };
                (status, Json(json!({ "error": msg }))).into_response()
            }
        }
    }
}

fn with_db<T, F>(state: &AppState, f: F) -> Result<T, ApiError>
where
    F: FnOnce(&Db) -> Result<T, DbError>,
{
    let db = state
        .db
        .lock()
        .map_err(|_| ApiError(DbError::BadRequest("Database lock poisoned.".into())))?;
    f(&db).map_err(ApiError::from)
}

/// Claim-next that skips cards rejected by `before_card_claim` and tries the next candidate.
fn claim_next_respecting_plugins(
    state: &AppState,
    project_id: i64,
    column_id: Option<&str>,
    work_type: Option<&str>,
    actor: &RequestActor,
    ttl: i64,
) -> Result<Option<Card>, ApiError> {
    let candidates = with_db(state, |db| {
        db.list_claimable_cards(project_id, column_id, work_type)
    })?;
    for candidate in candidates {
        let allowed = match check_before_card_claim(&state.plugins, &state.db, actor, &candidate)
        {
            Ok(()) => true,
            Err(DbError::PluginRejected { .. }) => false,
            Err(e) => return Err(ApiError::from(e)),
        };
        if !allowed {
            continue;
        }
        match with_db(state, |db| db.claim_card(candidate.id, actor, ttl)) {
            Ok((card, _)) => {
                if let Ok(ctx) = with_db(state, |db| {
                    let project_id = card.project_id.ok_or_else(|| {
                        DbError::BadRequest("Card has no project.".into())
                    })?;
                    let project = db.get_project(project_id)?;
                    let col_id = card
                        .column_id
                        .as_deref()
                        .ok_or_else(|| DbError::BadRequest("Card has no column.".into()))?;
                    let column = db.get_column(col_id)?;
                    Ok(build_after_claim_ctx(db, actor, &project, &card, &column))
                }) {
                    fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_CLAIM, ctx);
                }
                return Ok(Some(card));
            }
            Err(ApiError(DbError::ClaimConflict { .. })) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Resolve agent bearer, session cookie (auth mode), or open-mode local admin.
async fn resolve_actor_optional(
    state: &AppState,
    parts: &Parts,
) -> Result<Option<RequestActor>, ApiError> {
    let bearer = parts
        .headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|v| !v.is_empty());

    if let Some(token) = bearer {
        if token.starts_with(AGENT_TOKEN_PREFIX) {
            let agent = with_db(state, |db| db.resolve_agent_token(token))?;
            with_db(state, |db| db.touch_agent_last_used(&agent.id))?;
            return Ok(Some(RequestActor {
                actor_type: "agent".into(),
                id: agent.id,
                name: agent.name,
                role: agent.role,
                project_scope: agent.token_project_ids,
            }));
        }
    }

    if !state.auth_enabled {
        return Ok(Some(RequestActor::local_user()));
    }

    if let Some(raw) = parse_session_cookie(&parts.headers) {
        if let Some(user) = with_db(state, |db| db.resolve_session_token(raw))? {
            return Ok(Some(RequestActor::from_user(&user)));
        }
    }
    Ok(None)
}

async fn resolve_actor(state: &AppState, parts: &Parts) -> Result<RequestActor, ApiError> {
    resolve_actor_optional(state, parts)
        .await?
        .ok_or_else(|| ApiError(DbError::Unauthorized("Authentication required.".into())))
}

struct AuthActor(RequestActor);

impl FromRequestParts<AppState> for AuthActor {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let actor = resolve_actor(state, parts).await?;
        // M11: cookie-authenticated mutating requests must be same-origin.
        // Bearer/agent tokens are not subject to browser CSRF via cookies.
        let method = &parts.method;
        let is_mutating = !matches!(
            *method,
            axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
        );
        if is_mutating && !actor.is_agent() {
            let has_bearer = parts
                .headers
                .get(AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.starts_with("Bearer "))
                .unwrap_or(false);
            let has_cookie = parse_session_cookie(&parts.headers).is_some();
            if has_cookie && !has_bearer && !same_origin_ok(&parts.headers) {
                return Err(ApiError(DbError::Forbidden(
                    "Cross-site requests are not allowed for cookie sessions.".into(),
                )));
            }
        }
        Ok(AuthActor(actor))
    }
}

/// Optional actor for endpoints that work unauthenticated (e.g. /auth/me).
struct MaybeAuth(Option<RequestActor>);

impl FromRequestParts<AppState> for MaybeAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(MaybeAuth(resolve_actor_optional(state, parts).await?))
    }
}

fn require_admin_user(actor: &RequestActor) -> Result<(), ApiError> {
    if actor.is_agent() {
        return Err(ApiError(DbError::Forbidden(
            "Agent management requires a signed-in admin user.".into(),
        )));
    }
    if !actor.is_admin() {
        return Err(ApiError(DbError::Forbidden(
            "Admin role required.".into(),
        )));
    }
    Ok(())
}

fn require_admin_role(actor: &RequestActor) -> Result<(), ApiError> {
    if !actor.is_admin() {
        return Err(ApiError(DbError::Forbidden(
            "Admin role required.".into(),
        )));
    }
    Ok(())
}

fn require_write(actor: &RequestActor) -> Result<(), ApiError> {
    if !actor.can_write_board() {
        return Err(ApiError(DbError::Forbidden(
            "Write access requires member or admin role.".into(),
        )));
    }
    Ok(())
}

fn require_scoped_project(actor: &RequestActor, project_id: i64) -> Result<(), ApiError> {
    if actor.allows_project(project_id) {
        Ok(())
    } else {
        Err(ApiError(DbError::Forbidden(
            "Agent token is not scoped to this project.".into(),
        )))
    }
}

fn require_card_in_scope(
    state: &AppState,
    actor: &RequestActor,
    card_id: i64,
) -> Result<crate::models::Card, ApiError> {
    let card = with_db(state, |db| db.get_card(card_id))?;
    if let Some(pid) = card.project_id {
        require_scoped_project(actor, pid)?;
    }
    Ok(card)
}

fn require_column_in_scope(
    state: &AppState,
    actor: &RequestActor,
    column_id: &str,
) -> Result<crate::models::BoardColumn, ApiError> {
    let column = with_db(state, |db| db.get_column(column_id))?;
    require_scoped_project(actor, column.project_id)?;
    Ok(column)
}

fn require_tag_in_scope(
    state: &AppState,
    actor: &RequestActor,
    tag_id: &str,
) -> Result<crate::models::ProjectTag, ApiError> {
    let tag = with_db(state, |db| db.get_tag(tag_id))?;
    require_scoped_project(actor, tag.project_id)?;
    Ok(tag)
}

/// Shared project create/edit/archive/delete: admin or member (not viewer).
fn require_project_mutator(actor: &RequestActor) -> Result<(), ApiError> {
    if !actor.is_member_or_admin() {
        return Err(ApiError(DbError::Forbidden(
            "Project changes require member or admin role.".into(),
        )));
    }
    Ok(())
}

/// Preference user id for humans (session or loopback local user). Agents have none.
fn preference_user_id(actor: &RequestActor) -> Option<&str> {
    if actor.is_agent() {
        None
    } else {
        Some(actor.id.as_str())
    }
}

fn cookie_secure_for(state: &AppState, headers: &HeaderMap) -> bool {
    request_wants_secure_cookie(headers, state.cookie_secure)
}

fn card_to_value(card: &Card) -> Value {
    serde_json::to_value(card).unwrap_or(Value::Null)
}

fn spawn_card_webhooks(
    state: AppState,
    event: &str,
    card: Card,
    actor: RequestActor,
    previous_status: Option<String>,
) {
    if !is_known_webhook_event(event) {
        return;
    }
    let event = event.to_string();
    tokio::spawn(async move {
        let targets = match state.db.lock() {
            Ok(db) => match db.list_active_agent_webhooks() {
                Ok(t) => t,
                Err(e) => {
                    tracing::warn!("webhook lookup failed: {e}");
                    return;
                }
            },
            Err(_) => return,
        };
        let project_id = card.project_id.unwrap_or(0);
        let card_id = card.id;
        let card_json = card_to_value(&card);
        for target in targets {
            if actor.is_agent() && actor.id == target.id {
                continue;
            }
            if !agent_matches_webhook_filters(
                &target.webhook_events,
                &target.webhook_project_ids,
                &event,
                project_id,
            ) {
                continue;
            }
            let Some(url) = target.webhook_url.as_ref().map(|u| u.trim().to_string()) else {
                continue;
            };
            let Some(secret) = target
                .webhook_secret
                .as_ref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if url.is_empty() {
                continue;
            }
            let delivery_id = Uuid::new_v4().to_string();
            let payload = build_webhook_payload(
                &event,
                &card_json,
                &actor.actor_type,
                &actor.id,
                &actor.name,
                &delivery_id,
                previous_status.as_deref(),
            );
            let body = compact_json_bytes(&payload);
            let started = Instant::now();
            let (ok, status, err, attempts) =
                deliver_webhook_with_retries(&url, &secret, &event, &delivery_id, &body).await;
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            if ok {
                emit_event(
                    "[WEBHOOK]",
                    format!(
                        "dispatched {event} agent={} http={} {:.1}ms attempts={attempts}",
                        target.name,
                        status.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
                        elapsed_ms
                    ),
                );
            } else {
                emit_event(
                    "[WEBHOOK]",
                    format!(
                        "error {event} agent={} http={} {:.1}ms attempts={attempts} err={}",
                        target.name,
                        status.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
                        elapsed_ms,
                        err.as_deref().unwrap_or("unknown")
                    ),
                );
            }
            if let Ok(db) = state.db.lock() {
                let _ = db.record_webhook_delivery(
                    &target.id,
                    &delivery_id,
                    &event,
                    &url,
                    status,
                    ok,
                    attempts,
                    err.as_deref(),
                    card.project_id,
                    Some(card_id),
                );
            }
        }
    });
}

fn normalize_webhook_events(value: Option<&Value>) -> Result<Option<Vec<String>>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) if arr.is_empty() => Ok(None),
        Some(Value::Array(arr)) => {
            let mut out = Vec::new();
            for item in arr {
                let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    return Err(ApiError(DbError::BadRequest(
                        "webhook_events must be an array of event names.".into(),
                    )));
                };
                if !is_known_webhook_event(s) {
                    return Err(ApiError(DbError::BadRequest(format!(
                        "Unknown webhook event: {s}"
                    ))));
                }
                out.push(s.to_string());
            }
            Ok(if out.is_empty() { None } else { Some(out) })
        }
        _ => Err(ApiError(DbError::BadRequest(
            "webhook_events must be an array of event names.".into(),
        ))),
    }
}

fn normalize_webhook_project_ids(value: Option<&Value>) -> Result<Option<Vec<i64>>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) if arr.is_empty() => Ok(None),
        Some(Value::Array(arr)) => {
            let mut out = Vec::new();
            for item in arr {
                let Some(n) = item.as_i64().filter(|n| *n > 0) else {
                    return Err(ApiError(DbError::BadRequest(
                        "webhook_project_ids must be an array of positive integers.".into(),
                    )));
                };
                if !out.contains(&n) {
                    out.push(n);
                }
            }
            out.sort_unstable();
            Ok(if out.is_empty() { None } else { Some(out) })
        }
        _ => Err(ApiError(DbError::BadRequest(
            "webhook_project_ids must be an array of positive integers.".into(),
        ))),
    }
}

/// Agent token `project_ids`: empty array is reject (deny-all is never useful at create).
fn normalize_agent_token_project_ids(value: Option<&Value>) -> Result<Option<Vec<i64>>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) if arr.is_empty() => Err(ApiError(DbError::BadRequest(
            "project_ids must not be an empty array.".into(),
        ))),
        Some(Value::Array(arr)) => {
            let mut out = Vec::new();
            for item in arr {
                let Some(n) = item.as_i64().filter(|n| *n > 0) else {
                    return Err(ApiError(DbError::BadRequest(
                        "project_ids must be an array of positive integers.".into(),
                    )));
                };
                if !out.contains(&n) {
                    out.push(n);
                }
            }
            out.sort_unstable();
            Ok(if out.is_empty() { None } else { Some(out) })
        }
        _ => Err(ApiError(DbError::BadRequest(
            "project_ids must be an array of positive integers.".into(),
        ))),
    }
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    // Never panic on a poisoned lock — report degraded health instead (M13).
    let journal = match state.db.lock() {
        Ok(db) => db.journal_mode().unwrap_or_else(|_| "unknown".into()),
        Err(_) => "lock-poisoned".to_string(),
    };
    let ok = journal != "lock-poisoned";
    (
        if ok {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(json!({
            "ok": ok,
            "engine": "rust-sqlite",
            "journal_mode": journal,
        })),
    )
}

/// GET /api/plugins — plugin registry status (any authenticated actor).
async fn list_plugins(
    State(state): State<AppState>,
    AuthActor(_actor): AuthActor,
) -> Result<impl IntoResponse, ApiError> {
    let guard = state
        .plugins
        .lock()
        .map_err(|_| ApiError(DbError::BadRequest("Plugin engine lock poisoned.".into())))?;
    Ok(Json(crate::plugins::plugins_status_json(&guard)))
}

/// POST /api/plugins/reload — hot-reload Lua plugins (admin user only).
async fn reload_plugins(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    emit_event(
        "[PLUGIN]",
        format!(
            "reload requested by {}",
            actor_label(&actor.actor_type, &actor.name)
        ),
    );
    let meta = PluginEngine::reload(&state.plugins, state.db.clone())
        .map_err(|e| ApiError(DbError::BadRequest(e)))?;
    let guard = state
        .plugins
        .lock()
        .map_err(|_| ApiError(DbError::BadRequest("Plugin engine lock poisoned.".into())))?;
    let mut payload = crate::plugins::plugins_status_json(&guard);
    // Ensure response reflects the just-reloaded metadata even if lock races.
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("plugins".into(), serde_json::to_value(meta).unwrap_or(json!([])));
    }
    Ok(Json(payload))
}

async fn plugin_http_route_root(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(plugin): Path<String>,
    method: Method,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
) -> Result<Response, ApiError> {
    dispatch_plugin_http(
        &state,
        &actor,
        &plugin,
        "/",
        &method,
        &headers,
        uri.query(),
        &body,
    )
}

async fn plugin_http_route(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path((plugin, path)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
) -> Result<Response, ApiError> {
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    dispatch_plugin_http(
        &state,
        &actor,
        &plugin,
        &path,
        &method,
        &headers,
        uri.query(),
        &body,
    )
}

fn role_rank(role: &str) -> u8 {
    match role {
        "admin" => 3,
        "member" => 2,
        "viewer" => 1,
        _ => 0,
    }
}

fn dispatch_plugin_http(
    state: &AppState,
    actor: &RequestActor,
    plugin: &str,
    path: &str,
    method: &Method,
    headers: &HeaderMap,
    query: Option<&str>,
    body: &Bytes,
) -> Result<Response, ApiError> {
    if !plugin
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(ApiError(DbError::BadRequest("Invalid plugin name.".into())));
    }

    let found = {
        let guard = state
            .plugins
            .lock()
            .map_err(|_| ApiError(DbError::BadRequest("Plugin engine lock poisoned.".into())))?;
        if !guard.has_http_route(plugin, method.as_str(), path) {
            return Err(ApiError(DbError::NotFound(format!(
                "Plugin route not found: {method} /api/plugins/{plugin}{path}"
            ))));
        }
        guard
            .find_http_route(plugin, method.as_str(), path)
            .map_err(|e| ApiError(DbError::NotFound(e)))?
    };

    let (handler, lua, min_role) = found;
    // H11: non-GET/HEAD require write by default; honor optional min_role.
    let required = min_role.unwrap_or_else(|| {
        if matches!(*method, Method::GET | Method::HEAD) {
            "viewer".into()
        } else {
            "member".into()
        }
    });
    if role_rank(&actor.role) < role_rank(&required) {
        return Err(ApiError(DbError::Forbidden(format!(
            "Plugin route requires role '{required}' or higher."
        ))));
    }

    let actor_json = with_db(state, |db| Ok(actor_context(db, actor)))?;
    let query_map = parse_query_map(query);
    let header_map = header_map_to_json_stripped(headers);
    let body_value = parse_plugin_request_body(headers, body);

    let req = json!({
        "method": method.as_str(),
        "path": path,
        "query": query_map,
        "body": body_value,
        "headers": header_map,
        "actor": actor_json,
    });

    crate::plugins::set_caller_context(actor);
    let result = PluginEngine::with_active_engine_shared(&state.plugins, || {
        PluginEngine::invoke_http_route(plugin, &lua, &handler, &req)
    });
    crate::plugins::clear_caller_context();

    match result {
        Ok(resp) => Ok(plugin_http_response_to_axum(resp)),
        Err(msg) => {
            if let Ok(mut guard) = state.plugins.lock() {
                guard.record_error(plugin, &format!("http_route error: {msg}"));
            }
            Err(ApiError(DbError::BadRequest(msg)))
        }
    }
}

fn parse_query_map(query: Option<&str>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(q) = query else {
        return out;
    };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut parts = pair.splitn(2, '=');
        let key = parts.next().unwrap_or("");
        let val = parts.next().unwrap_or("");
        let key = urlencoding_decode(key);
        let val = urlencoding_decode(val);
        out.insert(key, Value::String(val));
    }
    out
}

fn urlencoding_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = &s[i + 1..i + 3];
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn header_map_to_json_stripped(headers: &HeaderMap) -> Map<String, Value> {
    // M10: never forward Cookie / Authorization into plugin handlers.
    let mut out = Map::new();
    for (k, v) in headers.iter() {
        let name = k.as_str();
        if name.eq_ignore_ascii_case("cookie")
            || name.eq_ignore_ascii_case("authorization")
            || name.eq_ignore_ascii_case("proxy-authorization")
        {
            continue;
        }
        if let Ok(s) = v.to_str() {
            out.insert(k.to_string(), Value::String(s.to_string()));
        }
    }
    out
}

fn parse_plugin_request_body(headers: &HeaderMap, body: &Bytes) -> Value {
    if body.is_empty() {
        return Value::Null;
    }
    let is_json = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| ct.to_ascii_lowercase().contains("application/json"))
        .unwrap_or(false);
    if is_json {
        serde_json::from_slice(body).unwrap_or_else(|_| {
            Value::String(String::from_utf8_lossy(body).into_owned())
        })
    } else {
        Value::String(String::from_utf8_lossy(body).into_owned())
    }
}

fn plugin_response_header_allowed(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    // M10: block Set-Cookie and other sensitive hop-by-hop / privilege headers.
    !matches!(
        n.as_str(),
        "set-cookie"
            | "set-cookie2"
            | "authorization"
            | "proxy-authenticate"
            | "www-authenticate"
            | "cookie"
            | "content-security-policy"
            | "x-frame-options"
            | "location"
    )
}

fn plugin_http_response_to_axum(resp: crate::plugins::PluginHttpResponse) -> Response {
    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::OK);
    let mut builder = Response::builder()
        .status(status)
        .header("Content-Security-Policy", "sandbox")
        .header("X-Content-Type-Options", "nosniff");
    for (k, v) in &resp.headers {
        if !plugin_response_header_allowed(k) {
            continue;
        }
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::try_from(k.as_str()),
            axum::http::HeaderValue::try_from(v.as_str()),
        ) {
            builder = builder.header(name, value);
        }
    }
    if resp.is_json {
        if builder
            .headers_ref()
            .and_then(|h| h.get(axum::http::header::CONTENT_TYPE))
            .is_none()
        {
            builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
        }
        let bytes = serde_json::to_vec(&resp.body).unwrap_or_else(|_| b"{}".to_vec());
        builder.body(axum::body::Body::from(bytes)).unwrap_or_else(|_| {
            (StatusCode::INTERNAL_SERVER_ERROR, "response build failed").into_response()
        })
    } else {
        let text = match resp.body {
            Value::String(s) => s,
            other => other.to_string(),
        };
        if builder
            .headers_ref()
            .and_then(|h| h.get(axum::http::header::CONTENT_TYPE))
            .is_none()
        {
            builder = builder.header(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8");
        }
        builder.body(axum::body::Body::from(text)).unwrap_or_else(|_| {
            (StatusCode::INTERNAL_SERVER_ERROR, "response build failed").into_response()
        })
    }
}

/// True when first-admin setup is still required AND `EXISTAN_SETUP_TOKEN` is configured.
fn setup_token_required(needs_setup: bool) -> bool {
    if !needs_setup {
        return false;
    }
    match std::env::var("EXISTAN_SETUP_TOKEN") {
        Ok(t) if !t.trim().is_empty() => true,
        _ => false,
    }
}

async fn auth_me(
    State(state): State<AppState>,
    MaybeAuth(actor): MaybeAuth,
) -> Result<impl IntoResponse, ApiError> {
    let mode = if state.auth_enabled { "auth" } else { "open" };
    let needs_setup = if state.auth_enabled {
        with_db(&state, |db| db.needs_setup())?
    } else {
        false
    };
    let setup_token_required = setup_token_required(needs_setup);

    if let Some(actor) = actor {
        if actor.is_agent() {
            return Ok(Json(json!({
                "authenticated": true,
                "auth_type": "agent",
                "actor_type": "agent",
                "role": actor.role,
                "agent": {
                    "id": actor.id,
                    "name": actor.name,
                    "role": actor.role,
                },
                "user": Value::Null,
                "mode": mode,
                "needs_setup": needs_setup,
                "setup_token_required": setup_token_required,
            })));
        }
        let user = if state.auth_enabled {
            with_db(&state, |db| db.get_user(&actor.id))
                .ok()
                .map(|u| u.to_public_json())
                .unwrap_or_else(|| {
                    json!({
                        "id": actor.id,
                        "email": actor.name,
                        "display_name": actor.name,
                        "role": actor.role,
                        "is_active": true,
                    })
                })
        } else {
            local_user_json()
        };
        return Ok(Json(json!({
            "authenticated": true,
            "auth_type": "user",
            "actor_type": "user",
            "role": actor.role,
            "user": user,
            "mode": mode,
            "needs_setup": false,
            "setup_token_required": false,
        })));
    }

    Ok(Json(json!({
        "authenticated": false,
        "auth_type": Value::Null,
        "actor_type": Value::Null,
        "role": Value::Null,
        "user": Value::Null,
        "mode": mode,
        "needs_setup": needs_setup,
        "setup_token_required": setup_token_required,
    })))
}

async fn auth_mode(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let mode = if state.auth_enabled { "auth" } else { "open" };
    let needs_setup = if state.auth_enabled {
        with_db(&state, |db| db.needs_setup())?
    } else {
        false
    };
    Ok(Json(json!({
        "mode": mode,
        "engine": "rust-sqlite",
        "needs_setup": needs_setup,
        "setup_token_required": setup_token_required(needs_setup),
        "auth_enabled": state.auth_enabled,
    })))
}

/// N5: ignore XFF unless EXISTAN_TRUST_PROXY=1 (trusted reverse proxy).
/// When trusted, take the rightmost non-loopback *valid* IP hop and bucket IPv6 by /64.
/// Invalid (non-IP) hops are skipped — never used as rate-limit bucket keys.
pub fn client_ip_from_headers(headers: &HeaderMap) -> String {
    let trust_proxy = crate::http_security::env_truthy("EXISTAN_TRUST_PROXY");
    if !trust_proxy {
        // Fail closed: untrusted peers cannot spoof XFF.
        return "direct".into();
    }
    let xff = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if xff.is_empty() {
        return "direct".into();
    }
    let mut chosen = None;
    for hop in xff.split(',').map(str::trim).rev() {
        if hop.is_empty() {
            continue;
        }
        let Ok(addr) = hop.parse::<std::net::IpAddr>() else {
            // Skip garbage / non-IP entries; do not use as bucket key.
            continue;
        };
        if addr.is_loopback() {
            continue;
        }
        chosen = Some(addr);
        break;
    }
    match chosen {
        Some(std::net::IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped().or_else(|| v6.to_ipv4()) {
                return v4.to_string();
            }
            // Bucket IPv6 by /64.
            let seg = v6.segments();
            format!(
                "{:x}:{:x}:{:x}:{:x}::/64",
                seg[0], seg[1], seg[2], seg[3]
            )
        }
        Some(v4) => v4.to_string(),
        None => "direct".into(),
    }
}

fn auth_rate_limit_or_err(headers: &HeaderMap, account: &str) -> Result<(), ApiError> {
    let ip = client_ip_from_headers(headers);
    let limiter = global_auth_limiter();
    if !limiter.check_and_hit(&format!("ip:{ip}"))
        || !limiter.check_and_hit(&format!("acct:{}", account.to_ascii_lowercase()))
    {
        return Err(ApiError(DbError::BadRequest(
            "Too many auth attempts. Try again shortly.".into(),
        )));
    }
    Ok(())
}

async fn auth_setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AuthBody>,
) -> Result<Response, ApiError> {
    if !state.auth_enabled {
        return Err(ApiError(DbError::BadRequest(
            "Setup is only available when auth is enabled.".into(),
        )));
    }
    let email = body
        .email
        .as_deref()
        .ok_or_else(|| ApiError(DbError::BadRequest("Email is required.".into())))?;
    auth_rate_limit_or_err(&headers, email)?;
    // H4: when EXISTAN_SETUP_TOKEN is set, require matching setup_token (constant-time).
    if let Ok(expected) = std::env::var("EXISTAN_SETUP_TOKEN") {
        let expected = expected.trim();
        if !expected.is_empty() {
            let provided = body.setup_token.as_deref().unwrap_or("");
            if !constant_time_eq_str(expected, provided) {
                return Err(ApiError(DbError::Unauthorized(
                    "Invalid or missing setup token.".into(),
                )));
            }
        }
    }
    let password = body
        .password
        .as_deref()
        .ok_or_else(|| ApiError(DbError::BadRequest("Password is required.".into())))?;
    let display = body.display_name.as_deref().unwrap_or("");
    let (user, token) = with_db(&state, |db| db.setup_admin(email, display, password))?;
    let secure = cookie_secure_for(&state, &headers);
    Ok(json_with_cookie(
        StatusCode::CREATED,
        json!({
            "authenticated": true,
            "actor_type": "user",
            "user": user.to_public_json(),
        }),
        session_set_cookie(&token, SESSION_TTL_SECS, secure),
    ))
}

async fn auth_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AuthBody>,
) -> Result<Response, ApiError> {
    if !state.auth_enabled {
        let email = body
            .email
            .unwrap_or_else(|| LOCAL_USER_EMAIL.to_string());
        return Ok((
            StatusCode::OK,
            Json(json!({
                "authenticated": true,
                "actor_type": "user",
                "user": {
                    "id": LOCAL_USER_ID,
                    "email": email,
                    "display_name": email,
                    "role": "admin",
                    "is_active": true,
                }
            })),
        )
            .into_response());
    }
    let email = body
        .email
        .as_deref()
        .ok_or_else(|| ApiError(DbError::BadRequest("Email is required.".into())))?;
    let password = body
        .password
        .as_deref()
        .ok_or_else(|| ApiError(DbError::BadRequest("Password is required.".into())))?
        .to_string();
    auth_rate_limit_or_err(&headers, email)?;

    // H12: load hash under DB lock, verify Argon2 outside via spawn_blocking + semaphore.
    let loaded = with_db(&state, |db| db.load_user_for_login(email))?;
    let (user, hash) = match loaded {
        Some(v) => v,
        None => {
            let _permit = argon2_semaphore()
                .acquire()
                .await
                .map_err(|_| ApiError(DbError::BadRequest("auth overloaded".into())))?;
            let pw = password.clone();
            let _ = tokio::task::spawn_blocking(move || dummy_password_verify(&pw))
                .await
                .map_err(|_| ApiError(DbError::BadRequest("auth worker failed".into())))?;
            return Err(ApiError(DbError::Unauthorized(
                "Invalid email or password.".into(),
            )));
        }
    };
    {
        let _permit = argon2_semaphore()
            .acquire()
            .await
            .map_err(|_| ApiError(DbError::BadRequest("auth overloaded".into())))?;
        let pw = password.clone();
        let hash_c = hash.clone();
        let ok = tokio::task::spawn_blocking(move || verify_password(&pw, &hash_c))
            .await
            .map_err(|_| ApiError(DbError::BadRequest("auth worker failed".into())))?;
        if !ok {
            return Err(ApiError(DbError::Unauthorized(
                "Invalid email or password.".into(),
            )));
        }
    }
    let token = with_db(&state, |db| db.create_session_for_user(&user.id))?;
    let secure = cookie_secure_for(&state, &headers);
    Ok(json_with_cookie(
        StatusCode::OK,
        json!({
            "authenticated": true,
            "actor_type": "user",
            "user": user.to_public_json(),
        }),
        session_set_cookie(&token, SESSION_TTL_SECS, secure),
    ))
}

async fn auth_logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(raw) = parse_session_cookie(&headers) {
        let _ = with_db(&state, |db| db.delete_session_by_token(raw));
    }
    let secure = cookie_secure_for(&state, &headers);
    Ok(json_with_cookie(
        StatusCode::OK,
        json!({ "ok": true }),
        session_clear_cookie(secure),
    ))
}

async fn auth_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    AuthActor(actor): AuthActor,
    Json(body): Json<AuthBody>,
) -> Result<impl IntoResponse, ApiError> {
    if actor.is_agent() {
        return Err(ApiError(DbError::Forbidden(
            "Agents cannot change passwords.".into(),
        )));
    }
    if !same_origin_ok(&headers) {
        return Err(ApiError(DbError::Forbidden(
            "Cross-site password changes are not allowed.".into(),
        )));
    }
    auth_rate_limit_or_err(&headers, &actor.id)?;
    if !state.auth_enabled {
        return Err(ApiError(DbError::BadRequest(
            "Password changes require auth mode.".into(),
        )));
    }
    let current = body.current_password.as_deref().ok_or_else(|| {
        ApiError(DbError::BadRequest("current_password is required.".into()))
    })?;
    let new_password = body
        .new_password
        .as_deref()
        .or(body.password.as_deref())
        .ok_or_else(|| ApiError(DbError::BadRequest("new_password is required.".into())))?;
    let keep = parse_session_cookie(&headers);
    with_db(&state, |db| {
        db.change_password(&actor.id, current, new_password, keep)
    })?;
    Ok(Json(json!({ "ok": true })))
}

async fn auth_accept_invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AuthBody>,
) -> Result<Response, ApiError> {
    if !state.auth_enabled {
        return Err(ApiError(DbError::BadRequest(
            "Invites require auth mode.".into(),
        )));
    }
    let code = body
        .code
        .as_deref()
        .ok_or_else(|| ApiError(DbError::BadRequest("Invite code is required.".into())))?;
    let email = body
        .email
        .as_deref()
        .ok_or_else(|| ApiError(DbError::BadRequest("Email is required.".into())))?;
    auth_rate_limit_or_err(&headers, email)?;
    let password = body
        .password
        .as_deref()
        .ok_or_else(|| ApiError(DbError::BadRequest("Password is required.".into())))?;
    let display = body.display_name.as_deref().unwrap_or("");
    let (user, token) =
        with_db(&state, |db| db.accept_invite(code, email, display, password))?;
    let secure = cookie_secure_for(&state, &headers);
    Ok(json_with_cookie(
        StatusCode::CREATED,
        json!({
            "authenticated": true,
            "actor_type": "user",
            "user": user.to_public_json(),
        }),
        session_set_cookie(&token, SESSION_TTL_SECS, secure),
    ))
}

/// Legacy open-mode signup stub (auth mode rejects public signup).
async fn auth_signup_legacy(
    State(state): State<AppState>,
    Json(body): Json<AuthBody>,
) -> Result<impl IntoResponse, ApiError> {
    if state.auth_enabled {
        return Err(ApiError(DbError::Forbidden(
            "Public signup is disabled. Use an invite link or first-run setup.".into(),
        )));
    }
    let email = body
        .email
        .unwrap_or_else(|| LOCAL_USER_EMAIL.to_string());
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "authenticated": true,
            "actor_type": "user",
            "user": {
                "id": LOCAL_USER_ID,
                "email": email,
                "display_name": email,
                "role": "admin",
                "is_active": true,
            },
            "needs_confirmation": false,
        })),
    ))
}

async fn admin_list_users(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let users = with_db(&state, |db| db.list_users())?;
    let users: Vec<_> = users
        .into_iter()
        .filter(|u| {
            u.password_hash
                .as_deref()
                .map(|h| !h.is_empty())
                .unwrap_or(false)
        })
        .map(|u| u.to_public_json())
        .collect();
    Ok(Json(json!({ "users": users })))
}

async fn admin_patch_user(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
    Json(body): Json<PatchUserBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let user = with_db(&state, |db| {
        db.patch_user(
            &id,
            body.role.as_deref(),
            body.is_active,
            body.display_name.as_deref(),
        )
    })?;
    Ok(Json(json!({ "user": user.to_public_json() })))
}

async fn admin_list_invites(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let invites = with_db(&state, |db| db.list_invites())?;
    Ok(Json(json!({ "invites": invites })))
}

async fn admin_create_invite(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<CreateInviteBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let role = body.role.as_deref().unwrap_or("member");
    let expires_secs = Some(
        clamp_invite_expiry_hours(body.expires_in_hours)
            .map_err(|e| ApiError(DbError::BadRequest(e)))?,
    );
    let (invite, code) = with_db(&state, |db| {
        db.create_invite(&actor.id, body.email.as_deref(), role, expires_secs)
    })?;
    let invite_url = format!("/?invite={code}");
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "invite": invite,
            "code": code,
            "invite_url": invite_url,
            "message": "Store this invite link now. The raw code will not be shown again.",
        })),
    ))
}

async fn admin_delete_invite(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    with_db(&state, |db| db.delete_invite(&id))?;
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn list_projects(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
) -> Result<impl IntoResponse, ApiError> {
    let uid = preference_user_id(&actor).map(|s| s.to_string());
    let projects = with_db(&state, |db| {
        db.list_projects_for_user(uid.as_deref())
    })?;
    let projects: Vec<_> = projects
        .into_iter()
        .filter(|p| actor.allows_project(p.id))
        .collect();
    Ok(Json(json!({ "projects": projects })))
}

async fn create_project(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<CreateProjectBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_project_mutator(&actor)?;
    let project = with_db(&state, |db| {
        db.create_project_with_meta(
            &body.name,
            body.key_prefix.as_deref(),
            body.description.as_deref(),
            body.metadata.as_ref(),
        )
    })?;
    emit_event(
        "[PROJECT]",
        format!(
            "created id={} name='{}' prefix={}",
            project.id,
            project.name,
            project.key_prefix.as_deref().unwrap_or("-")
        ),
    );
    Ok((StatusCode::CREATED, Json(json!({ "project": project }))))
}

async fn patch_project(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<PatchProjectBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_project_mutator(&actor)?;
    require_scoped_project(&actor, id)?;
    let before = with_db(&state, |db| db.get_project(id))?;
    let project = with_db(&state, |db| {
        db.patch_project(
            id,
            body.name.as_deref(),
            body.key_prefix.as_deref(),
            body.description.as_deref(),
            body.archived,
            body.metadata.as_ref(),
        )
    })?;
    if body.archived == Some(true) && !before.archived {
        emit_event(
            "[PROJECT]",
            format!("archived id={} name='{}'", project.id, project.name),
        );
    } else if body.archived == Some(false) && before.archived {
        emit_event(
            "[PROJECT]",
            format!("unarchived id={} name='{}'", project.id, project.name),
        );
    } else {
        emit_event(
            "[PROJECT]",
            format!(
                "updated id={} name='{}' prefix={}",
                project.id,
                project.name,
                project.key_prefix.as_deref().unwrap_or("-")
            ),
        );
    }
    Ok(Json(json!({ "project": project })))
}

async fn delete_project(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    require_project_mutator(&actor)?;
    require_scoped_project(&actor, id)?;
    let name = with_db(&state, |db| db.get_project(id)).map(|p| p.name)?;
    with_db(&state, |db| db.delete_project(id))?;
    emit_event("[PROJECT]", format!("deleted id={id} name='{name}'"));
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn reorder_projects(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<ReorderProjectsBody>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = preference_user_id(&actor).ok_or_else(|| {
        ApiError(DbError::Forbidden(
            "Project ordering requires a signed-in user.".into(),
        ))
    })?;
    let projects = with_db(&state, |db| {
        db.set_project_order(user_id, &body.project_ids)
    })?;
    emit_event(
        "[PROJECT]",
        format!(
            "reordered user={} count={}",
            actor.name,
            body.project_ids.len()
        ),
    );
    Ok(Json(json!({ "projects": projects })))
}

async fn patch_project_preferences(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<PatchProjectPreferencesBody>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = preference_user_id(&actor).ok_or_else(|| {
        ApiError(DbError::Forbidden(
            "Project preferences require a signed-in user.".into(),
        ))
    })?;
    let hidden = body.hidden.ok_or_else(|| {
        ApiError(DbError::BadRequest(
            "hidden boolean is required.".into(),
        ))
    })?;
    let project = with_db(&state, |db| db.set_project_hidden(user_id, id, hidden))?;
    emit_event(
        "[PROJECT]",
        format!(
            "{} id={} name='{}' user={}",
            if hidden { "hidden" } else { "unhidden" },
            project.id,
            project.name,
            actor.name
        ),
    );
    Ok(Json(json!({ "project": project })))
}

#[derive(Debug, Deserialize)]
struct ProjectIdQuery {
    project_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct MetricsQuery {
    days: Option<String>,
}

async fn project_metrics(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Query(q): Query<MetricsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    require_scoped_project(&actor, id)?;
    let days = parse_metrics_days(q.days.as_deref()).ok_or_else(|| {
        ApiError(DbError::BadRequest(
            "days must be an integer between 7 and 90.".into(),
        ))
    })?;
    let metrics = with_db(&state, |db| db.project_flow_metrics(id, days))?;
    Ok(Json(metrics))
}

async fn list_columns_query(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Query(q): Query<ProjectIdQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let project_id = q
        .project_id
        .ok_or_else(|| ApiError(DbError::BadRequest("project_id is required.".into())))?;
    if project_id < 1 {
        return Err(ApiError(DbError::BadRequest("project_id is required.".into())));
    }
    require_scoped_project(&actor, project_id)?;
    let columns = with_db(&state, |db| db.list_columns(project_id))?;
    Ok(Json(json!({ "columns": columns })))
}

async fn list_project_columns(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    require_scoped_project(&actor, id)?;
    let columns = with_db(&state, |db| db.list_columns(id))?;
    Ok(Json(json!({ "columns": columns })))
}

async fn create_project_column(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<CreateColumnBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    require_scoped_project(&actor, id)?;
    let stage = body.stage_type.as_deref().unwrap_or("active");
    let column = with_db(&state, |db| {
        db.create_column(
            id,
            &body.name,
            stage,
            body.slug.as_deref(),
            body.position,
            body.wip_limit,
        )
    })?;
    emit_event(
        "[COLUMN]",
        format!(
            "created {} '{}' stage={} project={}",
            column.id, column.name, column.stage_type, id
        ),
    );
    Ok((StatusCode::CREATED, Json(json!({ "column": column }))))
}

async fn create_column_query(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<Value>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    let project_id = body
        .get("project_id")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| ApiError(DbError::BadRequest("project_id is required.".into())))?;
    require_scoped_project(&actor, project_id)?;
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError(DbError::BadRequest("Name is required.".into())))?;
    let stage = body
        .get("stage_type")
        .and_then(|v| v.as_str())
        .unwrap_or("active");
    let slug = body.get("slug").and_then(|v| v.as_str());
    let position = body.get("position").and_then(|v| v.as_f64());
    let wip_limit = body.get("wip_limit").and_then(|v| v.as_i64());
    let column = with_db(&state, |db| {
        db.create_column(project_id, name, stage, slug, position, wip_limit)
    })?;
    emit_event(
        "[COLUMN]",
        format!(
            "created {} '{}' stage={} project={}",
            column.id, column.name, column.stage_type, project_id
        ),
    );
    Ok((StatusCode::CREATED, Json(json!({ "column": column }))))
}

async fn patch_column(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
    Json(body): Json<PatchColumnBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    let _ = require_column_in_scope(&state, &actor, &id)?;
    let wip = match body.wip_limit {
        Some(Value::Null) => Some(None),
        Some(Value::Number(n)) => Some(n.as_i64()),
        Some(_) => {
            return Err(ApiError(DbError::BadRequest(
                "wip_limit must be a number or null.".into(),
            )));
        }
        None => None,
    };
    let column = with_db(&state, |db| {
        db.patch_column(
            &id,
            body.name.as_deref(),
            body.stage_type.as_deref(),
            body.slug.as_deref(),
            body.position,
            wip,
        )
    })?;
    emit_event(
        "[COLUMN]",
        format!("updated {} '{}'", column.id, column.name),
    );
    Ok(Json(json!({ "column": column })))
}

async fn reorder_project_columns(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<ReorderColumnsBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    require_scoped_project(&actor, id)?;
    let columns = with_db(&state, |db| db.reorder_columns(id, &body.column_ids))?;
    emit_event(
        "[COLUMN]",
        format!("reordered project={} count={}", id, columns.len()),
    );
    Ok(Json(json!({ "columns": columns })))
}

async fn delete_column(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    let _ = require_column_in_scope(&state, &actor, &id)?;
    with_db(&state, |db| db.delete_column(&id))?;
    emit_event("[COLUMN]", format!("deleted {id}"));
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn list_cards(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Query(q): Query<ProjectIdQuery>,
) -> Result<impl IntoResponse, ApiError> {
    if let Some(pid) = q.project_id {
        if pid < 1 {
            return Err(ApiError(DbError::BadRequest("Invalid project_id.".into())));
        }
        require_scoped_project(&actor, pid)?;
    }
    let cards = with_db(&state, |db| db.list_cards(q.project_id))?;
    let cards: Vec<_> = cards
        .into_iter()
        .filter(|c| c.project_id.map(|pid| actor.allows_project(pid)).unwrap_or(true))
        .collect();
    Ok(Json(json!({ "cards": cards })))
}

async fn create_card(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<CardWriteBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    if let Some(pid) = body.project_id {
        require_scoped_project(&actor, pid)?;
    }
    check_before_card_create(&state.plugins, &state.db, &actor, &body)
        .map_err(ApiError::from)?;
    let card = with_db(&state, |db| db.create_card_as(&body, &actor))?;
    let key = card.display_key.as_deref().unwrap_or("?");
    emit_event(
        "[CARD]",
        format!(
            "created {key} '{}' by {}",
            card.title,
            actor_label(&actor.actor_type, &actor.name)
        ),
    );
    if let Ok(ctx) = with_db(&state, |db| {
        let project_id = card.project_id.ok_or_else(|| {
            DbError::BadRequest("Card has no project.".into())
        })?;
        let project = db.get_project(project_id)?;
        let col_id = card
            .column_id
            .as_deref()
            .ok_or_else(|| DbError::BadRequest("Card has no column.".into()))?;
        let to_column = db.get_column(col_id)?;
        Ok(build_after_create_ctx(db, &actor, &project, &card, &to_column))
    }) {
        fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_CREATE, ctx);
    }
    spawn_card_webhooks(state.clone(), "card.created", card.clone(), actor, None);
    Ok((StatusCode::CREATED, Json(json!({ "card": card }))))
}

async fn patch_card(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<CardWriteBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    if id < 1 {
        return Err(ApiError(DbError::BadRequest("Invalid card id.".into())));
    }
    let before = require_card_in_scope(&state, &actor, id)?;
    check_before_card_move(&state.plugins, &state.db, &actor, id, &body)
        .map_err(ApiError::from)?;
    let previous_status = before.status.clone();
    let from_column = before
        .column_id
        .as_ref()
        .and_then(|cid| with_db(&state, |db| db.get_column(cid)).ok());
    let card = with_db(&state, |db| db.patch_card_as(id, &body, &actor))?;
    let key = card.display_key.as_deref().unwrap_or("?");
    let moved = before.column_id != card.column_id;
    if moved {
        let from = before.status.as_str();
        let to = card.status.as_str();
        emit_event(
            "[CARD]",
            format!(
                "moved {key} {from} -> {to} by {}",
                actor_label(&actor.actor_type, &actor.name)
            ),
        );
        if let (Some(from_col), Some(to_id)) = (from_column.as_ref(), card.column_id.as_ref()) {
            if let Ok(ctx) = with_db(&state, |db| {
                let project_id = card.project_id.ok_or_else(|| {
                    DbError::BadRequest("Card has no project.".into())
                })?;
                let project = db.get_project(project_id)?;
                let to_column = db.get_column(to_id)?;
                Ok(build_after_move_ctx(
                    db, &actor, &project, &card, from_col, &to_column,
                ))
            }) {
                fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_MOVE, ctx);
            }
        }
        spawn_card_webhooks(
            state.clone(),
            "card.moved",
            card.clone(),
            actor.clone(),
            Some(previous_status),
        );
    } else {
        emit_event(
            "[CARD]",
            format!(
                "updated {key} '{}' by {}",
                card.title,
                actor_label(&actor.actor_type, &actor.name)
            ),
        );
        spawn_card_webhooks(state.clone(), "card.updated", card.clone(), actor, None);
    }
    Ok(Json(json!({ "card": card })))
}

async fn delete_card(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    if id < 1 {
        return Err(ApiError(DbError::BadRequest("Invalid card id.".into())));
    }
    let _ = require_card_in_scope(&state, &actor, id)?;
    let card = with_db(&state, |db| db.take_card(id))?;
    let key = card.display_key.as_deref().unwrap_or("?");
    emit_event(
        "[CARD]",
        format!(
            "deleted {key} '{}' by {}",
            card.title,
            actor_label(&actor.actor_type, &actor.name)
        ),
    );
    spawn_card_webhooks(state, "card.deleted", card, actor, None);
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn claim_card(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    body: Result<Json<ClaimCardBody>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    if id < 1 {
        return Err(ApiError(DbError::BadRequest("Invalid card id.".into())));
    }
    let ttl = clamp_claim_ttl(body.ok().and_then(|Json(b)| b.ttl_seconds));
    let who = actor_label(&actor.actor_type, &actor.name);
    let card = require_card_in_scope(&state, &actor, id)?;
    check_before_card_claim(&state.plugins, &state.db, &actor, &card)
        .map_err(ApiError::from)?;
    match with_db(&state, |db| db.claim_card(id, &actor, ttl)) {
        Ok((card, renewed)) => {
            let key = card.display_key.as_deref().unwrap_or("?");
            if renewed {
                emit_event(
                    "[CLAIM]",
                    format!("renew card={key} holder={who} ttl={ttl}s"),
                );
            } else {
                emit_event(
                    "[CLAIM]",
                    format!("claim card={key} holder={who} ttl={ttl}s"),
                );
            }
            if let Ok(ctx) = with_db(&state, |db| {
                let project_id = card.project_id.ok_or_else(|| {
                    DbError::BadRequest("Card has no project.".into())
                })?;
                let project = db.get_project(project_id)?;
                let col_id = card
                    .column_id
                    .as_deref()
                    .ok_or_else(|| DbError::BadRequest("Card has no column.".into()))?;
                let column = db.get_column(col_id)?;
                Ok(build_after_claim_ctx(db, &actor, &project, &card, &column))
            }) {
                fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_CLAIM, ctx);
            }
            Ok(Json(json!({ "card": card })))
        }
        Err(ApiError(DbError::ClaimConflict {
            claimed_by,
            claimed_by_label,
            lease_expires_at,
        })) => {
            emit_event(
                "[CLAIM]",
                format!(
                    "conflict card={id} by={who} held_by={}",
                    claimed_by_label.as_deref().unwrap_or("?")
                ),
            );
            Err(ApiError(DbError::ClaimConflict {
                claimed_by,
                claimed_by_label,
                lease_expires_at,
            }))
        }
        Err(e) => Err(e),
    }
}

async fn release_card(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    if id < 1 {
        return Err(ApiError(DbError::BadRequest("Invalid card id.".into())));
    }
    let _ = require_card_in_scope(&state, &actor, id)?;
    let card = with_db(&state, |db| db.release_card(id, &actor))?;
    let key = card.display_key.as_deref().unwrap_or("?");
    emit_event(
        "[CLAIM]",
        format!(
            "release card={key} by {}",
            actor_label(&actor.actor_type, &actor.name)
        ),
    );
    if let Ok(ctx) = with_db(&state, |db| {
        let project_id = card.project_id.ok_or_else(|| {
            DbError::BadRequest("Card has no project.".into())
        })?;
        let project = db.get_project(project_id)?;
        let col_id = card
            .column_id
            .as_deref()
            .ok_or_else(|| DbError::BadRequest("Card has no column.".into()))?;
        let column = db.get_column(col_id)?;
        Ok(build_after_release_ctx(db, &actor, &project, &card, &column))
    }) {
        fire_after_hooks(&state.plugins, EVENT_AFTER_CARD_RELEASE, ctx);
    }
    Ok(Json(json!({ "card": card })))
}

async fn claim_next_card(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    body: Result<Json<ClaimNextBody>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    if id < 1 {
        return Err(ApiError(DbError::BadRequest("Invalid project id.".into())));
    }
    require_scoped_project(&actor, id)?;
    let body = body.ok().map(|Json(b)| b).unwrap_or_default();
    let ttl = clamp_claim_ttl(body.ttl_seconds);
    let card = claim_next_respecting_plugins(
        &state,
        id,
        body.column_id.as_deref(),
        body.work_type.as_deref(),
        &actor,
        ttl,
    )?;
    match card {
        Some(card) => {
            let key = card.display_key.as_deref().unwrap_or("?");
            emit_event(
                "[CLAIM]",
                format!(
                    "claim-next card={key} project={id} holder={} ttl={ttl}s",
                    actor_label(&actor.actor_type, &actor.name)
                ),
            );
            Ok(Json(json!({ "claimed": true, "card": card })))
        }
        None => {
            emit_event(
                "[CLAIM]",
                format!(
                    "claim-next empty project={id} by {}",
                    actor_label(&actor.actor_type, &actor.name)
                ),
            );
            Ok(Json(json!({ "claimed": false, "card": null })))
        }
    }
}

async fn list_transitions(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    if id < 1 {
        return Err(ApiError(DbError::BadRequest("Invalid card id.".into())));
    }
    let _ = require_card_in_scope(&state, &actor, id)?;
    let transitions = with_db(&state, |db| db.list_transitions(id))?;
    Ok(Json(json!({ "transitions": transitions })))
}

async fn list_subtasks(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = require_card_in_scope(&state, &actor, id)?;
    let subtasks = with_db(&state, |db| db.list_subtasks(id))?;
    Ok(Json(json!({ "subtasks": subtasks })))
}

async fn create_subtask(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<CreateSubtaskBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    let _ = require_card_in_scope(&state, &actor, id)?;
    let subtask = with_db(&state, |db| {
        db.create_subtask(id, &body.title, body.position)
    })?;
    Ok((StatusCode::CREATED, Json(json!({ "subtask": subtask }))))
}

async fn patch_subtask(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path((id, subtask_id)): Path<(i64, String)>,
    Json(body): Json<PatchSubtaskBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    let _ = require_card_in_scope(&state, &actor, id)?;
    let subtask = with_db(&state, |db| {
        db.patch_subtask(
            id,
            &subtask_id,
            body.title.as_deref(),
            body.is_done,
            body.position,
        )
    })?;
    Ok(Json(json!({ "subtask": subtask })))
}

async fn delete_subtask(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path((id, subtask_id)): Path<(i64, String)>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    let _ = require_card_in_scope(&state, &actor, id)?;
    with_db(&state, |db| db.delete_subtask(id, &subtask_id))?;
    Ok(Json(json!({ "deleted": true, "id": subtask_id })))
}

async fn list_comments(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = require_card_in_scope(&state, &actor, id)?;
    let comments = with_db(&state, |db| db.list_comments(id))?;
    Ok(Json(json!({ "comments": comments })))
}

async fn create_comment(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<CreateCommentBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    let _ = require_card_in_scope(&state, &actor, id)?;
    let comment = with_db(&state, |db| {
        db.create_comment_as(id, &body.body, &actor)
    })?;
    if let Ok(ctx) = with_db(&state, |db| {
        let card = db.get_card(id)?;
        let project_id = card.project_id.ok_or_else(|| {
            DbError::BadRequest("Card has no project.".into())
        })?;
        let project = db.get_project(project_id)?;
        Ok(build_after_comment_ctx(db, &actor, &project, &card, &comment))
    }) {
        fire_after_hooks(&state.plugins, EVENT_AFTER_COMMENT_CREATE, ctx);
    }
    Ok((StatusCode::CREATED, Json(json!({ "comment": comment }))))
}

async fn delete_comment(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path((id, comment_id)): Path<(i64, String)>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    let _ = require_card_in_scope(&state, &actor, id)?;
    with_db(&state, |db| db.delete_comment(id, &comment_id))?;
    Ok(Json(json!({ "deleted": true, "id": comment_id })))
}

async fn list_dependencies(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = require_card_in_scope(&state, &actor, id)?;
    let dependencies = with_db(&state, |db| db.list_dependencies(id))?;
    Ok(Json(json!({ "dependencies": dependencies })))
}

async fn create_dependency(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<DependencyBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    let _ = require_card_in_scope(&state, &actor, id)?;
    let relation = body
        .relation_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError(DbError::BadRequest(
                "relation_type must be blocks, parent_of, or relates_to.".into(),
            ))
        })?;
    let source = body.source_card_id.unwrap_or(id);
    let target = body.target_card_id.ok_or_else(|| {
        ApiError(DbError::BadRequest(
            "source_card_id, target_card_id, and relation_type are required.".into(),
        ))
    })?;
    let _ = require_card_in_scope(&state, &actor, source)?;
    let _ = require_card_in_scope(&state, &actor, target)?;
    let dependency = with_db(&state, |db| {
        db.create_dependency(id, source, target, relation)
    })?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "dependency": dependency })),
    ))
}

async fn delete_dependency(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<DependencyBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    let _ = require_card_in_scope(&state, &actor, id)?;
    let relation = body
        .relation_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError(DbError::BadRequest(
                "relation_type must be blocks, parent_of, or relates_to.".into(),
            ))
        })?;
    let source = body.source_card_id.ok_or_else(|| {
        ApiError(DbError::BadRequest(
            "source_card_id, target_card_id, and relation_type are required.".into(),
        ))
    })?;
    let target = body.target_card_id.ok_or_else(|| {
        ApiError(DbError::BadRequest(
            "source_card_id, target_card_id, and relation_type are required.".into(),
        ))
    })?;
    let _ = require_card_in_scope(&state, &actor, source)?;
    let _ = require_card_in_scope(&state, &actor, target)?;
    with_db(&state, |db| {
        db.delete_dependency(id, source, target, relation)
    })?;
    Ok(Json(json!({
        "deleted": true,
        "source_card_id": source,
        "target_card_id": target,
        "relation_type": relation,
    })))
}

async fn list_tags(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Query(q): Query<ProjectIdQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let project_id = q
        .project_id
        .ok_or_else(|| ApiError(DbError::BadRequest("project_id is required.".into())))?;
    if project_id < 1 {
        return Err(ApiError(DbError::BadRequest("project_id is required.".into())));
    }
    require_scoped_project(&actor, project_id)?;
    let tags = with_db(&state, |db| db.list_tags(project_id))?;
    Ok(Json(json!({ "tags": tags })))
}

async fn create_tag(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<CreateTagBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    if body.project_id < 1 {
        return Err(ApiError(DbError::BadRequest("project_id is required.".into())));
    }
    require_scoped_project(&actor, body.project_id)?;
    let tag = with_db(&state, |db| {
        db.create_tag(body.project_id, &body.name, &body.color_hex)
    })?;
    Ok((StatusCode::CREATED, Json(json!({ "tag": tag }))))
}

async fn delete_tag(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(&actor)?;
    let _ = require_tag_in_scope(&state, &actor, &id)?;
    with_db(&state, |db| db.delete_tag(&id))?;
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn list_actors(
    State(state): State<AppState>,
    AuthActor(_actor): AuthActor,
) -> Result<impl IntoResponse, ApiError> {
    let actors = with_db(&state, |db| db.list_actors())?;
    Ok(Json(json!({ "actors": actors })))
}

async fn list_agents(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let agents = with_db(&state, |db| db.list_agents())?;
    Ok(Json(json!({ "agents": agents })))
}

async fn create_agent(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<CreateAgentBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let events = normalize_webhook_events(body.webhook_events.as_ref())?;
    let project_ids = normalize_webhook_project_ids(body.webhook_project_ids.as_ref())?;
    let role = body.role.as_deref().unwrap_or("member");
    let token_project_ids = normalize_agent_token_project_ids(body.project_ids.as_ref())?;
    let (agent, token, webhook_secret) = with_db(&state, |db| {
        db.create_agent(
            &body.name,
            role,
            body.webhook_url.as_deref(),
            events,
            project_ids,
            body.expires_in_hours,
            token_project_ids,
        )
    })?;
    emit_event(
        "[AGENT]",
        format!("created name={} role={} id={}", agent.name, agent.role, agent.id),
    );
    let mut resp = json!({
        "agent": agent,
        "token": token,
        "message": if webhook_secret.is_some() {
            "Store this token and webhook secret now. They will not be shown again."
        } else {
            "Store this token now. It will not be shown again."
        },
    });
    if let Some(secret) = webhook_secret {
        resp.as_object_mut()
            .unwrap()
            .insert("webhook_secret".into(), json!(secret));
    }
    Ok((StatusCode::CREATED, Json(resp)))
}

async fn patch_agent_webhook(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
    Json(body): Json<PatchAgentWebhookBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let clear = body.clear.unwrap_or(false) || body.clear_webhook.unwrap_or(false);
    let rotate = body.rotate_secret.unwrap_or(false) || body.rotate.unwrap_or(false);
    let has_events = body.webhook_events.is_some();
    let has_projects = body.webhook_project_ids.is_some();
    let has_url = body.webhook_url.is_some();
    if !clear && !rotate && !has_events && !has_projects && !has_url {
        return Err(ApiError(DbError::BadRequest(
            "Provide webhook_url, clear, rotate_secret, webhook_events, or webhook_project_ids."
                .into(),
        )));
    }
    let events = if has_events {
        Some(normalize_webhook_events(body.webhook_events.as_ref())?)
    } else {
        None
    };
    let project_ids = if has_projects {
        Some(normalize_webhook_project_ids(
            body.webhook_project_ids.as_ref(),
        )?)
    } else {
        None
    };
    let (agent, secret) = with_db(&state, |db| {
        db.update_agent_webhook(
            &id,
            body.webhook_url.as_deref(),
            clear,
            rotate,
            events,
            project_ids,
        )
    })?;
    let mut resp = json!({ "agent": agent });
    if let Some(secret) = secret {
        let obj = resp.as_object_mut().unwrap();
        obj.insert("webhook_secret".into(), json!(secret));
        obj.insert(
            "message".into(),
            json!("Store this webhook secret now. It will not be shown again."),
        );
    }
    Ok(Json(resp))
}

async fn revoke_agent(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let agent = with_db(&state, |db| db.revoke_agent(&id))?;
    emit_event(
        "[AGENT]",
        format!("revoked name={} id={}", agent.name, agent.id),
    );
    Ok(Json(json!({ "agent": agent, "revoked": true })))
}

async fn revoke_agent_post(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    // Alias: POST /api/agents/{id}/revoke
    require_admin_user(&actor)?;
    let agent = with_db(&state, |db| db.revoke_agent(&id))?;
    emit_event(
        "[AGENT]",
        format!("revoked name={} id={}", agent.name, agent.id),
    );
    Ok(Json(json!({ "agent": agent, "revoked": true })))
}

#[derive(Debug, Deserialize)]
struct DeliveriesQuery {
    limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct CustomFieldsQuery {
    entity_type: Option<String>,
    include_archived: Option<String>,
}

fn parse_include_archived(raw: Option<&str>) -> bool {
    match raw.map(str::trim).map(|s| s.to_ascii_lowercase()) {
        Some(s) if s == "1" || s == "true" || s == "yes" => true,
        _ => false,
    }
}

async fn list_custom_fields(
    State(state): State<AppState>,
    AuthActor(_actor): AuthActor,
    Query(q): Query<CustomFieldsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let entity = match q.entity_type.as_deref() {
        Some(raw) => Some(parse_entity_type(raw)?),
        None => None,
    };
    let include_archived = parse_include_archived(q.include_archived.as_deref());
    let fields = with_db(&state, |db| {
        db.list_custom_fields(entity, include_archived)
    })?;
    Ok(Json(json!({ "fields": fields })))
}

async fn create_custom_field(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<CreateCustomFieldBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    let field = with_db(&state, |db| db.create_custom_field(&body))?;
    emit_event(
        "[FIELD]",
        format!(
            "created id={} entity={} key={} type={}",
            field.id,
            field.entity_type.as_str(),
            field.key,
            field.field_type.as_str()
        ),
    );
    Ok((StatusCode::CREATED, Json(json!({ "field": field }))))
}

async fn patch_custom_field(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
    Json(body): Json<PatchCustomFieldBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    let before = with_db(&state, |db| db.get_custom_field(id))?;
    let field = with_db(&state, |db| db.patch_custom_field(id, &body))?;
    let action = if body.archived == Some(true) && before.archived_at.is_none() {
        "archived"
    } else if body.archived == Some(false) && before.archived_at.is_some() {
        "unarchived"
    } else {
        "updated"
    };
    emit_event(
        "[FIELD]",
        format!(
            "{action} id={} entity={} key={}",
            field.id,
            field.entity_type.as_str(),
            field.key
        ),
    );
    Ok(Json(json!({ "field": field })))
}

async fn reorder_custom_fields(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Json(body): Json<ReorderCustomFieldsBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    let entity = parse_entity_type(&body.entity_type)?;
    let fields = with_db(&state, |db| {
        db.reorder_custom_fields(entity, &body.field_ids)
    })?;
    emit_event(
        "[FIELD]",
        format!(
            "reordered entity={} count={}",
            entity.as_str(),
            body.field_ids.len()
        ),
    );
    Ok(Json(json!({ "fields": fields })))
}

async fn delete_custom_field(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_role(&actor)?;
    let before = with_db(&state, |db| db.get_custom_field(id))?;
    with_db(&state, |db| db.delete_custom_field(id))?;
    emit_event(
        "[FIELD]",
        format!(
            "deleted id={} entity={} key={}",
            before.id,
            before.entity_type.as_str(),
            before.key
        ),
    );
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn list_agent_deliveries(
    State(state): State<AppState>,
    AuthActor(actor): AuthActor,
    Path(id): Path<String>,
    Query(q): Query<DeliveriesQuery>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin_user(&actor)?;
    let limit = q.limit.unwrap_or(20);
    let deliveries = with_db(&state, |db| db.list_webhook_deliveries(&id, limit))?;
    Ok(Json(json!({ "deliveries": deliveries })))
}

pub use crate::static_files::resolve_web_dist;

pub fn open_db(path: &FsPath) -> Result<Db, DbError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).ok();
        }
    }
    Db::open(path)
}

/// Used by integration tests: API router (open/auth-disabled by default).
pub fn test_router(db: Db) -> Router {
    test_router_with_auth(db, false)
}

pub fn test_router_with_auth(db: Db, auth_enabled: bool) -> Router {
    test_router_with_plugins(db, auth_enabled, PluginEngine::shared_empty())
}

pub fn test_router_with_plugins(
    db: Db,
    auth_enabled: bool,
    plugins: SharedPluginEngine,
) -> Router {
    let state = AppState {
        db: Arc::new(Mutex::new(db)),
        web_dist: None,
        auth_enabled,
        cookie_secure: false,
        plugins,
    };
    Router::new()
        .nest("/api", api_router())
        .route("/mcp", axum::routing::get(mcp_get).post(mcp_post))
        .with_state(state)
}

/// Build a test router that loads Lua plugins from `plugins_dir` against a shared DB.
pub fn test_router_with_plugins_dir(db: Db, plugins_dir: &std::path::Path) -> Router {
    test_router_with_plugins_dir_auth(db, plugins_dir, false)
}

/// Same as [`test_router_with_plugins_dir`] with optional auth enforcement.
pub fn test_router_with_plugins_dir_auth(
    db: Db,
    plugins_dir: &std::path::Path,
    auth_enabled: bool,
) -> Router {
    let db = Arc::new(Mutex::new(db));
    let plugins = PluginEngine::shared_from_dir(plugins_dir, db.clone());
    let state = AppState {
        db,
        web_dist: None,
        auth_enabled,
        cookie_secure: false,
        plugins,
    };
    Router::new()
        .nest("/api", api_router())
        .route("/mcp", axum::routing::get(mcp_get).post(mcp_post))
        .with_state(state)
}

/// Full app router with embedded (or override) static assets — for SPA tests.
pub fn test_app_router(db: Db, web_dist: WebDistOverride) -> Router {
    let db = Arc::new(Mutex::new(db));
    app_router(AppState {
        db: db.clone(),
        web_dist,
        auth_enabled: false,
        cookie_secure: false,
        plugins: PluginEngine::shared_empty(),
    })
}
