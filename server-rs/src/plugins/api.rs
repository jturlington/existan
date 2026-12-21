//! `existan.*` Lua API: log/on, cards, comments, projects, kv, mcp_tool, route, http.

use super::context::{
    build_after_comment_ctx, build_after_move_ctx, card_context, column_context, plugin_actor_for,
    project_context,
};
use super::{
    current_caller_project_scope, current_caller_role, is_builtin_mcp_tool, json_to_lua,
    known_events, lua_to_json_full, normalize_plugin_route_path, push_plugin_error,
    schedule_after_from_mutation, with_paused_guards, McpToolSpec, PluginErrorEntry,
    RegisteredHttpRoute, RegisteredMcpTool, SharedDb, SharedPluginEngine, EVENT_AFTER_CARD_MOVE,
    EVENT_AFTER_COMMENT_CREATE, PLUGIN_HTTP_MAX_BODY_BYTES, PLUGIN_HTTP_TIMEOUT_SECS,
};
use crate::console::emit_event;
use crate::db::Db;
use crate::models::{CardWriteBody, RequestActor};
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value as LuaValue};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// N3: viewers must not mutate via Lua even from GET plugin routes.
fn require_lua_write() -> mlua::Result<()> {
    let role = current_caller_role();
    let actor = RequestActor {
        actor_type: "user".into(),
        id: "plugin-caller".into(),
        name: "plugin-caller".into(),
        role,
        project_scope: current_caller_project_scope(),
    };
    if !actor.can_write_board() {
        return Err(mlua::Error::runtime(
            "Write access requires member or admin role.",
        ));
    }
    Ok(())
}

fn lua_scope_actor() -> RequestActor {
    RequestActor {
        actor_type: "agent".into(),
        id: "plugin-caller".into(),
        name: "plugin-caller".into(),
        role: current_caller_role(),
        project_scope: current_caller_project_scope(),
    }
}

fn require_lua_project(project_id: i64) -> mlua::Result<()> {
    if lua_scope_actor().allows_project(project_id) {
        Ok(())
    } else {
        Err(mlua::Error::runtime(
            "Agent token is not scoped to this project.",
        ))
    }
}

fn require_lua_card_project(db: &Db, card_id: i64) -> mlua::Result<i64> {
    let card = db
        .get_card(card_id)
        .map_err(|e| mlua::Error::runtime(e.to_string()))?;
    let project_id = card
        .project_id
        .ok_or_else(|| mlua::Error::runtime("Card has no project.".to_string()))?;
    require_lua_project(project_id)?;
    Ok(project_id)
}

pub fn install_existan_api(
    lua: &Lua,
    plugin_id: &str,
    hooks: Arc<Mutex<HashMap<String, Vec<Function>>>>,
    mcp_tools: Arc<Mutex<HashMap<String, RegisteredMcpTool>>>,
    http_routes: Arc<Mutex<Vec<RegisteredHttpRoute>>>,
    load_warnings: Arc<Mutex<VecDeque<PluginErrorEntry>>>,
    db: Option<SharedDb>,
    _engine: Option<SharedPluginEngine>,
) -> mlua::Result<()> {
    let existan = lua.create_table()?;
    let plugin_name = plugin_id.to_string();

    // existan.log
    {
        let plugin_name = plugin_name.clone();
        let log_fn = lua.create_function(move |_lua, (a, b): (LuaValue, Option<LuaValue>)| {
            let (level, msg) = match b {
                Some(msg_v) => {
                    let level = match a {
                        LuaValue::String(s) => s.to_string_lossy(),
                        other => format!("{other:?}"),
                    };
                    let msg = match msg_v {
                        LuaValue::String(s) => s.to_string_lossy(),
                        other => format!("{other:?}"),
                    };
                    (level, msg)
                }
                None => {
                    let msg = match a {
                        LuaValue::String(s) => s.to_string_lossy(),
                        other => format!("{other:?}"),
                    };
                    ("info".into(), msg)
                }
            };
            emit_event(
                "[PLUGIN]",
                format!("[{plugin_name}] [{}] {msg}", level.to_ascii_lowercase()),
            );
            Ok(())
        })?;
        existan.set("log", log_fn)?;
    }

    // existan.on
    {
        let hooks_on = hooks.clone();
        let plugin_for_on = plugin_id.to_string();
        let on_fn = lua.create_function(move |_lua, (event, handler): (String, Function)| {
            if !known_events().contains(&event.as_str()) {
                return Err(mlua::Error::runtime(format!(
                    "unknown event '{event}' (plugin {plugin_for_on})"
                )));
            }
            let mut guard = hooks_on
                .lock()
                .map_err(|_| mlua::Error::runtime("plugin hook registry poisoned"))?;
            guard.entry(event).or_default().push(handler);
            Ok(())
        })?;
        existan.set("on", on_fn)?;
    }

    // existan.mcp_tool
    install_mcp_tool_api(lua, &existan, plugin_id, mcp_tools, load_warnings.clone())?;

    // existan.route
    install_route_api(lua, &existan, plugin_id, http_routes, load_warnings)?;

    // existan.http.request (always available; gated by allowlist at call time)
    install_http_api(lua, &existan)?;

    // existan.array(t?) — mark a table as a JSON array (empty tables serialize as [])
    {
        let array_fn = lua.create_function(|lua, t: Option<Table>| {
            let table = match t {
                Some(existing) => existing,
                None => lua.create_table()?,
            };
            table.set_metatable(Some(lua.array_metatable()))?;
            Ok(table)
        })?;
        existan.set("array", array_fn)?;
    }

    if let Some(db) = db {
        install_cards_api(lua, &existan, plugin_id, db.clone())?;
        install_comments_api(lua, &existan, plugin_id, db.clone())?;
        install_projects_api(lua, &existan, db.clone())?;
        install_kv_api(lua, &existan, plugin_id, db)?;
    }

    lua.globals().set("existan", existan)?;
    Ok(())
}

fn with_db_lua<R, F>(db: &SharedDb, f: F) -> mlua::Result<R>
where
    F: FnOnce(&Db) -> Result<R, String>,
{
    let guard = db
        .lock()
        .map_err(|_| mlua::Error::runtime("database lock poisoned"))?;
    f(&guard).map_err(mlua::Error::runtime)
}

fn install_mcp_tool_api(
    lua: &Lua,
    existan: &Table,
    plugin_id: &str,
    mcp_tools: Arc<Mutex<HashMap<String, RegisteredMcpTool>>>,
    load_warnings: Arc<Mutex<VecDeque<PluginErrorEntry>>>,
) -> mlua::Result<()> {
    let plugin_id = plugin_id.to_string();
    let mcp_tool = lua.create_function(move |lua, (spec, handler): (Table, Function)| {
        let name: String = spec
            .get::<Option<String>>("name")?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| mlua::Error::runtime("mcp_tool requires spec.name"))?;
        let name = name.trim().to_string();
        let description: String = spec
            .get::<Option<String>>("description")?
            .unwrap_or_default();
        let input_schema = match spec.get::<LuaValue>("input_schema")? {
            LuaValue::Nil => json!({"type": "object", "properties": {}}),
            other => lua_to_json_full(lua, other)?,
        };
        let min_role = spec
            .get::<Option<String>>("min_role")?
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| matches!(s.as_str(), "viewer" | "member" | "admin"));

        if is_builtin_mcp_tool(&name) {
            let msg = format!(
                "mcp_tool '{name}' collides with a built-in MCP tool; registration ignored"
            );
            emit_event("[PLUGIN]", format!("[{plugin_id}] [error] {msg}"));
            if let Ok(mut w) = load_warnings.lock() {
                push_plugin_error(&mut w, "mcp_tool", &msg);
            }
            return Ok(());
        }

        let mut guard = mcp_tools
            .lock()
            .map_err(|_| mlua::Error::runtime("plugin mcp tool registry poisoned"))?;
        if guard.contains_key(&name) {
            let msg = format!("mcp_tool '{name}' already registered; ignoring duplicate");
            emit_event("[PLUGIN]", format!("[{plugin_id}] [error] {msg}"));
            if let Ok(mut w) = load_warnings.lock() {
                push_plugin_error(&mut w, "mcp_tool", &msg);
            }
            return Ok(());
        }
        guard.insert(
            name.clone(),
            RegisteredMcpTool {
                spec: McpToolSpec {
                    name,
                    description,
                    input_schema,
                    min_role,
                },
                handler,
            },
        );
        Ok(())
    })?;
    existan.set("mcp_tool", mcp_tool)?;
    Ok(())
}

fn install_route_api(
    lua: &Lua,
    existan: &Table,
    plugin_id: &str,
    http_routes: Arc<Mutex<Vec<RegisteredHttpRoute>>>,
    load_warnings: Arc<Mutex<VecDeque<PluginErrorEntry>>>,
) -> mlua::Result<()> {
    let plugin_id = plugin_id.to_string();
    // Support existan.route(method, path, handler) and
    // existan.route({ method=, path=, min_role= }, handler).
    let route_fn = lua.create_function(
        move |lua, (a, b, c): (LuaValue, LuaValue, Option<Function>)| {
            let (method, path, handler, min_role) = match (a, b, c) {
                (LuaValue::Table(spec), LuaValue::Function(handler), None) => {
                    let method: String = spec
                        .get::<Option<String>>("method")?
                        .ok_or_else(|| mlua::Error::runtime("route requires method"))?;
                    let path: String = spec
                        .get::<Option<String>>("path")?
                        .ok_or_else(|| mlua::Error::runtime("route requires path"))?;
                    let min_role = spec
                        .get::<Option<String>>("min_role")?
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| matches!(s.as_str(), "viewer" | "member" | "admin"));
                    (method, path, handler, min_role)
                }
                (LuaValue::String(method), LuaValue::String(path), Some(handler)) => {
                    (method.to_string_lossy(), path.to_string_lossy(), handler, None)
                }
                _ => {
                    return Err(mlua::Error::runtime(
                        "route expects (method, path, handler) or (spec_table, handler)",
                    ));
                }
            };
            let _ = lua;
            let method = method.trim().to_ascii_uppercase();
            if !matches!(
                method.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
            ) {
                return Err(mlua::Error::runtime(format!(
                    "unsupported HTTP method '{method}' (plugin {plugin_id})"
                )));
            }
            let path = normalize_plugin_route_path(&path).map_err(mlua::Error::runtime)?;
            let mut guard = http_routes
                .lock()
                .map_err(|_| mlua::Error::runtime("plugin route registry poisoned"))?;
            if guard
                .iter()
                .any(|r| r.method == method && r.path == path)
            {
                let msg = format!("route {method} {path} already registered; ignoring duplicate");
                emit_event("[PLUGIN]", format!("[{plugin_id}] [error] {msg}"));
                if let Ok(mut w) = load_warnings.lock() {
                    push_plugin_error(&mut w, "route", &msg);
                }
                return Ok(());
            }
            guard.push(RegisteredHttpRoute {
                method,
                path,
                handler,
                min_role,
            });
            Ok(())
        },
    )?;
    existan.set("route", route_fn)?;
    Ok(())
}

fn install_http_api(lua: &Lua, existan: &Table) -> mlua::Result<()> {
    let http = lua.create_table()?;
    let request = lua.create_function(|lua, opts: Table| -> mlua::Result<MultiValue> {
        let url: String = match opts.get::<Option<String>>("url")? {
            Some(s) if !s.trim().is_empty() => s,
            _ => {
                return dual_nil_err(lua, "http.request requires opts.url");
            }
        };
        let method = opts
            .get::<Option<String>>("method")?
            .unwrap_or_else(|| "GET".into())
            .trim()
            .to_ascii_uppercase();
        if !matches!(
            method.as_str(),
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
        ) {
            return dual_nil_err(lua, &format!("unsupported HTTP method '{method}'"));
        }

        let headers = match opts.get::<LuaValue>("headers")? {
            LuaValue::Nil => Map::new(),
            other => match lua_to_json_full(lua, other)? {
                Value::Object(m) => m,
                _ => Map::new(),
            },
        };

        let body = match opts.get::<LuaValue>("body")? {
            LuaValue::Nil => None,
            LuaValue::String(s) => Some(s.to_string_lossy().into_bytes()),
            other => {
                let v = lua_to_json_full(lua, other)?;
                Some(serde_json::to_vec(&v).unwrap_or_default())
            }
        };

        with_paused_guards(lua, || {
            match perform_plugin_http_request(&url, &method, &headers, body.as_deref()) {
                Ok(resp) => {
                    let v = json_to_lua(lua, &resp)?;
                    Ok(MultiValue::from_vec(vec![v]))
                }
                Err(msg) => dual_nil_err(lua, &msg),
            }
        })
    })?;
    http.set("request", request)?;
    existan.set("http", http)?;
    Ok(())
}

fn dual_nil_err(lua: &Lua, msg: &str) -> mlua::Result<MultiValue> {
    let s = lua.create_string(msg)?;
    Ok(MultiValue::from_vec(vec![
        LuaValue::Nil,
        LuaValue::String(s),
    ]))
}

fn perform_plugin_http_request(
    url: &str,
    method: &str,
    headers: &Map<String, Value>,
    body: Option<&[u8]>,
) -> Result<Value, String> {
    let method = method.to_string();
    let url = url.to_string();
    let header_pairs: Vec<(String, String)> = headers
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
        .collect();
    let body = body.map(|b| b.to_vec());
    let mut policy = crate::http_security::OutboundHttpPolicy::for_plugins();
    policy.timeout = Duration::from_secs(PLUGIN_HTTP_TIMEOUT_SECS);
    policy.max_body_bytes = PLUGIN_HTTP_MAX_BODY_BYTES;

    let handle = std::thread::spawn(move || -> Result<Value, String> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        rt.block_on(async move {
            let (status, resp_headers, bytes) = crate::http_security::hardened_request(
                &method,
                &url,
                &header_pairs,
                body,
                &policy,
            )
            .await?;
            let body_str = String::from_utf8_lossy(&bytes).into_owned();
            Ok(json!({
                "status": status,
                "body": body_str,
                "headers": resp_headers,
            }))
        })
    });

    handle
        .join()
        .map_err(|_| "HTTP request thread panicked".to_string())?
}

fn install_cards_api(
    lua: &Lua,
    existan: &Table,
    plugin_id: &str,
    db: SharedDb,
) -> mlua::Result<()> {
    let cards = lua.create_table()?;

    // get
    {
        let db = db.clone();
        let get = lua.create_function(move |lua, card_id: i64| {
            with_db_lua(&db, |db| match db.get_card(card_id) {
                Ok(card) => {
                    if let Some(pid) = card.project_id {
                        if !lua_scope_actor().allows_project(pid) {
                            return Err("Agent token is not scoped to this project.".into());
                        }
                    }
                    let v = card_context(db, &card);
                    Ok(Some(v))
                }
                Err(_) => Ok(None),
            })
            .and_then(|opt| match opt {
                Some(v) => json_to_lua(lua, &v),
                None => Ok(LuaValue::Nil),
            })
        })?;
        cards.set("get", get)?;
    }

    // list
    {
        let db = db.clone();
        let list = lua.create_function(
            move |lua, (project_id, opts): (i64, Option<Table>)| {
                require_lua_project(project_id)?;
                let column_id = opts
                    .as_ref()
                    .and_then(|t| t.get::<Option<String>>("column_id").ok())
                    .flatten();
                let tag = opts
                    .as_ref()
                    .and_then(|t| t.get::<Option<String>>("tag").ok())
                    .flatten();
                let claimed_by = opts
                    .as_ref()
                    .and_then(|t| t.get::<Option<String>>("claimed_by").ok())
                    .flatten();

                let values = with_db_lua(&db, |db| {
                    let mut cards = db
                        .list_cards(Some(project_id))
                        .map_err(|e| e.to_string())?;
                    if let Some(ref cid) = column_id {
                        cards.retain(|c| c.column_id.as_deref() == Some(cid.as_str()));
                    }
                    if let Some(ref tag_name) = tag {
                        cards.retain(|c| {
                            c.tags
                                .iter()
                                .any(|t| t.name.eq_ignore_ascii_case(tag_name))
                        });
                    }
                    if let Some(ref holder) = claimed_by {
                        cards.retain(|c| c.claimed_by.as_deref() == Some(holder.as_str()));
                    }
                    Ok(cards
                        .iter()
                        .map(|c| card_context(db, c))
                        .collect::<Vec<_>>())
                })?;
                json_to_lua(lua, &Value::Array(values))
            },
        )?;
        cards.set("list", list)?;
    }

    // update
    {
        let db = db.clone();
        let plugin_id = plugin_id.to_string();
        let update = lua.create_function(move |lua, (card_id, patch): (i64, Table)| {
            require_lua_write()?;
            let actor = plugin_actor_for(&plugin_id, &current_caller_role());
            let mut body = table_to_card_patch(lua, &patch)?;
            let card_json = with_db_lua(&db, |db| {
                let project_id = require_lua_card_project(db, card_id)
                    .map_err(|e| e.to_string())?;
                if let Some(ref names) = body.tag_ids.clone() {
                    body.tag_ids = Some(resolve_tag_names_for_patch(db, project_id, names)?);
                }
                let card = db
                    .patch_card_as(card_id, &body, &actor)
                    .map_err(|e| e.to_string())?;
                Ok(card_context(db, &card))
            })?;
            json_to_lua(lua, &card_json)
        })?;
        cards.set("update", update)?;
    }

    // add_tag
    {
        let db = db.clone();
        let add_tag = lua.create_function(move |lua, (card_id, tag): (i64, String)| {
            require_lua_write()?;
            let card_json = with_db_lua(&db, |db| {
                require_lua_card_project(db, card_id).map_err(|e| e.to_string())?;
                let card = db
                    .add_card_tag_by_name(card_id, &tag, None)
                    .map_err(|e| e.to_string())?;
                Ok(card_context(db, &card))
            })?;
            json_to_lua(lua, &card_json)
        })?;
        cards.set("add_tag", add_tag)?;
    }

    // remove_tag
    {
        let db = db.clone();
        let remove_tag = lua.create_function(move |lua, (card_id, tag): (i64, String)| {
            require_lua_write()?;
            let card_json = with_db_lua(&db, |db| {
                require_lua_card_project(db, card_id).map_err(|e| e.to_string())?;
                let card = db
                    .remove_card_tag_by_name(card_id, &tag)
                    .map_err(|e| e.to_string())?;
                Ok(card_context(db, &card))
            })?;
            json_to_lua(lua, &card_json)
        })?;
        cards.set("remove_tag", remove_tag)?;
    }

    // set_metadata
    {
        let db = db.clone();
        let set_meta = lua.create_function(
            move |lua, (card_id, key, value): (i64, String, LuaValue)| {
                require_lua_write()?;
                let json_val = lua_to_json_full(lua, value)?;
                let card_json = with_db_lua(&db, |db| {
                    require_lua_card_project(db, card_id).map_err(|e| e.to_string())?;
                    let card = db
                        .set_card_metadata_key(card_id, &key, json_val)
                        .map_err(|e| e.to_string())?;
                    Ok(card_context(db, &card))
                })?;
                json_to_lua(lua, &card_json)
            },
        )?;
        cards.set("set_metadata", set_meta)?;
    }

    // move
    {
        let db = db.clone();
        let plugin_id = plugin_id.to_string();
        let move_fn = lua.create_function(move |lua, (card_id, column): (i64, String)| {
            require_lua_write()?;
            let actor = plugin_actor_for(&plugin_id, &current_caller_role());
            let (card_json, after_ctx) = with_db_lua(&db, |db| {
                let project_id = require_lua_card_project(db, card_id)
                    .map_err(|e| e.to_string())?;
                let existing = db.get_card(card_id).map_err(|e| e.to_string())?;
                let project = db.get_project(project_id).map_err(|e| e.to_string())?;
                let from_col_id = existing
                    .column_id
                    .clone()
                    .ok_or_else(|| "Card has no column.".to_string())?;
                let from_column = db.get_column(&from_col_id).map_err(|e| e.to_string())?;
                let to_column = db
                    .find_column_id_or_name(project_id, &column)
                    .map_err(|e| e.to_string())?;
                if to_column.id == from_column.id {
                    return Ok((card_context(db, &existing), None));
                }
                let body = CardWriteBody {
                    column_id: Some(to_column.id.clone()),
                    via: Some("plugin".into()),
                    ..Default::default()
                };
                let card = db
                    .patch_card_as(card_id, &body, &actor)
                    .map_err(|e| e.to_string())?;
                let ctx = build_after_move_ctx(db, &actor, &project, &card, &from_column, &to_column);
                Ok((card_context(db, &card), Some(ctx)))
            })?;
            if let Some(ctx) = after_ctx {
                schedule_after_from_mutation(EVENT_AFTER_CARD_MOVE, ctx);
            }
            json_to_lua(lua, &card_json)
        })?;
        cards.set("move", move_fn)?;
    }

    existan.set("cards", cards)?;
    Ok(())
}

fn table_to_card_patch(lua: &Lua, patch: &Table) -> mlua::Result<CardWriteBody> {
    let mut body = CardWriteBody::default();
    if let Ok(Some(v)) = patch.get::<Option<String>>("title") {
        body.title = Some(v);
    }
    if let Ok(Some(v)) = patch.get::<Option<String>>("description") {
        body.description = Some(v);
    }
    if let Ok(Some(v)) = patch.get::<Option<String>>("assignee_id") {
        body.assignee_id = Some(Value::String(v));
        if body.assignee_type.is_none() {
            body.assignee_type = Some(Value::String("user".into()));
        }
    }
    if let Ok(v) = patch.get::<LuaValue>("estimate") {
        if !matches!(v, LuaValue::Nil) {
            body.estimate = Some(lua_to_json_full(lua, v)?);
        }
    }
    if let Ok(v) = patch.get::<LuaValue>("metadata") {
        if !matches!(v, LuaValue::Nil) {
            body.metadata = Some(lua_to_json_full(lua, v)?);
        }
    }
    if let Ok(v) = patch.get::<LuaValue>("tags") {
        if let LuaValue::Table(t) = v {
            let mut tag_ids = Vec::new();
            let len = t.raw_len();
            if len > 0 {
                for i in 1..=len {
                    if let Ok(s) = t.get::<String>(i) {
                        tag_ids.push(s);
                    }
                }
                body.tag_ids = Some(tag_ids);
            }
        }
    }
    body.via = Some("plugin".into());
    Ok(body)
}

fn install_comments_api(
    lua: &Lua,
    existan: &Table,
    plugin_id: &str,
    db: SharedDb,
) -> mlua::Result<()> {
    let comments = lua.create_table()?;
    let plugin_id = plugin_id.to_string();
    let add = lua.create_function(move |lua, (card_id, body): (i64, String)| {
        require_lua_write()?;
        let actor = plugin_actor_for(&plugin_id, &current_caller_role());
        let (comment_json, after_ctx) = with_db_lua(&db, |db| {
            let project_id = require_lua_card_project(db, card_id)
                .map_err(|e| e.to_string())?;
            let comment = db
                .create_comment_as(card_id, &body, &actor)
                .map_err(|e| e.to_string())?;
            let card = db.get_card(card_id).map_err(|e| e.to_string())?;
            let project = db.get_project(project_id).map_err(|e| e.to_string())?;
            let ctx = build_after_comment_ctx(db, &actor, &project, &card, &comment);
            Ok((
                json!({
                    "id": comment.id,
                    "card_id": comment.card_id,
                    "body": comment.body,
                    "author_id": comment.author_id,
                    "created_at": comment.created_at,
                }),
                ctx,
            ))
        })?;
        schedule_after_from_mutation(EVENT_AFTER_COMMENT_CREATE, after_ctx);
        json_to_lua(lua, &comment_json)
    })?;
    comments.set("add", add)?;
    existan.set("comments", comments)?;
    Ok(())
}

fn install_projects_api(lua: &Lua, existan: &Table, db: SharedDb) -> mlua::Result<()> {
    let projects = lua.create_table()?;

    {
        let db = db.clone();
        let list = lua.create_function(move |lua, ()| {
            let actor = lua_scope_actor();
            let values = with_db_lua(&db, |db| {
                let projects = db.list_projects().map_err(|e| e.to_string())?;
                Ok(projects
                    .iter()
                    .filter(|p| actor.allows_project(p.id))
                    .map(project_context)
                    .collect::<Vec<_>>())
            })?;
            json_to_lua(lua, &Value::Array(values))
        })?;
        projects.set("list", list)?;
    }

    {
        let db = db.clone();
        let columns = lua.create_function(move |lua, project_id: i64| {
            require_lua_project(project_id)?;
            let values = with_db_lua(&db, |db| {
                let cols = db.list_columns(project_id).map_err(|e| e.to_string())?;
                Ok(cols
                    .iter()
                    .map(|c| column_context(db, c))
                    .collect::<Vec<_>>())
            })?;
            json_to_lua(lua, &Value::Array(values))
        })?;
        projects.set("columns", columns)?;
    }

    existan.set("projects", projects)?;
    Ok(())
}

fn install_kv_api(
    lua: &Lua,
    existan: &Table,
    plugin_id: &str,
    db: SharedDb,
) -> mlua::Result<()> {
    let kv = lua.create_table()?;
    let plugin = plugin_id.to_string();

    {
        let db = db.clone();
        let plugin = plugin.clone();
        let get = lua.create_function(move |lua, key: String| {
            let value = with_db_lua(&db, |db| {
                db.plugin_kv_get(&plugin, &key).map_err(|e| e.to_string())
            })?;
            match value {
                Some(v) => json_to_lua(lua, &v),
                None => Ok(LuaValue::Nil),
            }
        })?;
        kv.set("get", get)?;
    }

    {
        let db = db.clone();
        let plugin = plugin.clone();
        let set = lua.create_function(move |lua, (key, value): (String, LuaValue)| {
            require_lua_write()?;
            let json_val = lua_to_json_full(lua, value)?;
            with_db_lua(&db, |db| {
                db.plugin_kv_set(&plugin, &key, &json_val)
                    .map_err(|e| e.to_string())
            })?;
            Ok(())
        })?;
        kv.set("set", set)?;
    }

    {
        let db = db.clone();
        let plugin = plugin.clone();
        let delete = lua.create_function(move |_lua, key: String| {
            require_lua_write()?;
            with_db_lua(&db, |db| {
                db.plugin_kv_delete(&plugin, &key)
                    .map_err(|e| e.to_string())
            })?;
            Ok(())
        })?;
        kv.set("delete", delete)?;
    }

    {
        let db = db.clone();
        let plugin = plugin.clone();
        let list = lua.create_function(move |lua, prefix: Option<String>| {
            let keys = with_db_lua(&db, |db| {
                db.plugin_kv_list(&plugin, prefix.as_deref())
                    .map_err(|e| e.to_string())
            })?;
            json_to_lua(
                lua,
                &Value::Array(keys.into_iter().map(Value::String).collect()),
            )
        })?;
        kv.set("list", list)?;
    }

    existan.set("kv", kv)?;
    Ok(())
}

/// Resolve tag names to ids when updating cards from plugins.
pub fn resolve_tag_names_for_patch(
    db: &Db,
    project_id: i64,
    names_or_ids: &[String],
) -> Result<Vec<String>, String> {
    let tags = db.list_tags(project_id).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in names_or_ids {
        if let Some(t) = tags.iter().find(|t| t.id == *item || t.name.eq_ignore_ascii_case(item))
        {
            out.push(t.id.clone());
        } else {
            let created = db
                .create_tag(project_id, item, "#64748b")
                .map_err(|e| e.to_string())?;
            out.push(created.id);
        }
    }
    Ok(out)
}
