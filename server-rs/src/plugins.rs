//! Lua 5.4 plugin loader and flow-gate engine (Step 1).
//!
//! Plugins live under `EXISTAN_PLUGINS_DIR` (default `./plugins`). Each `*.lua`
//! file runs in a sandboxed Lua VM and may register `before_*` gate handlers
//! via `existan.on(event, fn)`.

use crate::console::emit_event;
use crate::db::{Db, DbError};
use crate::models::{
    BoardColumn, Card, CardWriteBody, Project, RequestActor, LOCAL_USER_EMAIL, LOCAL_USER_ID,
};
use mlua::{
    Function, HookTriggers, Lua, LuaOptions, LuaSerdeExt, MultiValue, StdLib, Table,
    Value as LuaValue, VmState,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Conservative per-invocation memory ceiling for plugin scripts.
pub const PLUGIN_MEMORY_LIMIT_BYTES: usize = 16 * 1024 * 1024;
/// Abort runaway scripts after this many Lua VM instructions.
pub const PLUGIN_INSTRUCTION_LIMIT: u64 = 500_000;
/// Soft wall-clock budget checked from the instruction hook (~250 ms).
pub const PLUGIN_TIMEOUT_MS: u128 = 250;

pub const EVENT_BEFORE_CARD_CREATE: &str = "before_card_create";
pub const EVENT_BEFORE_CARD_MOVE: &str = "before_card_move";
pub const EVENT_BEFORE_CARD_CLAIM: &str = "before_card_claim";

const KNOWN_EVENTS: &[&str] = &[
    EVENT_BEFORE_CARD_CREATE,
    EVENT_BEFORE_CARD_MOVE,
    EVENT_BEFORE_CARD_CLAIM,
];

/// Shared plugin engine held in [`AppState`].
pub type SharedPluginEngine = Arc<Mutex<PluginEngine>>;

#[derive(Debug, Clone)]
pub struct PluginReject {
    pub plugin: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct PluginMeta {
    pub id: String,
    pub filename: String,
    pub hooks: Vec<String>,
    pub load_error: Option<String>,
}

struct LoadedPlugin {
    id: String,
    filename: String,
    lua: Lua,
    /// event -> registered handler functions (registration order).
    hooks: HashMap<String, Vec<Function>>,
    load_error: Option<String>,
}

/// In-process Lua plugin registry.
pub struct PluginEngine {
    plugins_dir: PathBuf,
    plugins: Vec<LoadedPlugin>,
}

impl PluginEngine {
    /// Empty engine (no plugins dir / tests with zero overhead).
    pub fn empty() -> Self {
        Self {
            plugins_dir: PathBuf::from("./plugins"),
            plugins: Vec::new(),
        }
    }

    pub fn shared_empty() -> SharedPluginEngine {
        Arc::new(Mutex::new(Self::empty()))
    }

    /// Resolve `EXISTAN_PLUGINS_DIR` (default `./plugins`) and load all `*.lua`.
    pub fn load_from_env() -> Self {
        let dir = std::env::var("EXISTAN_PLUGINS_DIR").unwrap_or_else(|_| "./plugins".into());
        Self::load_from_dir(Path::new(&dir))
    }

    pub fn shared_from_env() -> SharedPluginEngine {
        Arc::new(Mutex::new(Self::load_from_env()))
    }

    pub fn shared_from_dir(dir: &Path) -> SharedPluginEngine {
        Arc::new(Mutex::new(Self::load_from_dir(dir)))
    }

    pub fn load_from_dir(dir: &Path) -> Self {
        let plugins_dir = dir.to_path_buf();
        let mut engine = Self {
            plugins_dir: plugins_dir.clone(),
            plugins: Vec::new(),
        };

        if !plugins_dir.exists() {
            emit_event(
                "[PLUGIN]",
                format!(
                    "plugins dir missing ({}); starting with zero plugins",
                    plugins_dir.display()
                ),
            );
            return engine;
        }

        let mut entries: Vec<PathBuf> = match std::fs::read_dir(&plugins_dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|ext| ext.to_str())
                        .map(|ext| ext.eq_ignore_ascii_case("lua"))
                        .unwrap_or(false)
                        && p.is_file()
                })
                .collect(),
            Err(e) => {
                emit_event(
                    "[PLUGIN]",
                    format!(
                        "cannot read plugins dir {}: {e}; starting with zero plugins",
                        plugins_dir.display()
                    ),
                );
                return engine;
            }
        };

        entries.sort();
        if entries.is_empty() {
            emit_event(
                "[PLUGIN]",
                format!(
                    "no *.lua files in {}; starting with zero plugins",
                    plugins_dir.display()
                ),
            );
            return engine;
        }

        for path in entries {
            let loaded = load_plugin_file(&path);
            let name = loaded.id.clone();
            if let Some(ref err) = loaded.load_error {
                emit_event(
                    "[PLUGIN]",
                    format!("failed to load {name}: {err}"),
                );
            } else {
                let hooks = loaded
                    .hooks
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                emit_event(
                    "[PLUGIN]",
                    format!(
                        "loaded {name} (hooks: {})",
                        if hooks.is_empty() { "none" } else { &hooks }
                    ),
                );
            }
            engine.plugins.push(loaded);
        }

        engine
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn metadata(&self) -> Vec<PluginMeta> {
        self.plugins
            .iter()
            .map(|p| PluginMeta {
                id: p.id.clone(),
                filename: p.filename.clone(),
                hooks: {
                    let mut keys: Vec<String> = p.hooks.keys().cloned().collect();
                    keys.sort();
                    keys
                },
                load_error: p.load_error.clone(),
            })
            .collect()
    }

    pub fn loaded_ok_count(&self) -> usize {
        self.plugins
            .iter()
            .filter(|p| p.load_error.is_none())
            .count()
    }

    /// Run all registered handlers for `event`. First rejection short-circuits.
    pub fn run_gates(&self, event: &str, ctx: &Value) -> Result<(), PluginReject> {
        for plugin in &self.plugins {
            if plugin.load_error.is_some() {
                continue;
            }
            let Some(handlers) = plugin.hooks.get(event) else {
                continue;
            };
            for handler in handlers {
                apply_invocation_guards(&plugin.lua).map_err(|e| PluginReject {
                    plugin: plugin.id.clone(),
                    reason: format!("plugin guard setup failed: {e}"),
                })?;
                let ctx_lua = json_to_lua(&plugin.lua, ctx).map_err(|e| PluginReject {
                    plugin: plugin.id.clone(),
                    reason: format!("failed to build plugin context: {e}"),
                })?;
                let result = handler.call::<MultiValue>(ctx_lua);
                clear_invocation_guards(&plugin.lua);
                match interpret_gate_result(&plugin.id, result) {
                    Ok(()) => {}
                    Err(reject) => return Err(reject),
                }
            }
        }
        Ok(())
    }
}

fn interpret_gate_result(
    plugin_id: &str,
    result: mlua::Result<MultiValue>,
) -> Result<(), PluginReject> {
    let values = match result {
        Ok(v) => v,
        Err(e) => {
            return Err(PluginReject {
                plugin: plugin_id.to_string(),
                reason: format!("plugin handler error: {e}"),
            });
        }
    };
    let mut iter = values.into_iter();
    let first = iter.next().unwrap_or(LuaValue::Nil);

    match first {
        LuaValue::Nil | LuaValue::Boolean(true) => Ok(()),
        LuaValue::Boolean(false) => {
            let reason = match iter.next() {
                Some(LuaValue::String(s)) => s.to_string_lossy(),
                Some(other) => match lua_to_json(&other) {
                    Ok(Value::String(s)) => s,
                    Ok(v) => v.to_string(),
                    Err(_) => "Action rejected by plugin.".into(),
                },
                None => "Action rejected by plugin.".into(),
            };
            Err(PluginReject {
                plugin: plugin_id.to_string(),
                reason,
            })
        }
        LuaValue::Table(t) => {
            let allow = t.get::<LuaValue>("allow").unwrap_or(LuaValue::Nil);
            let rejected = matches!(allow, LuaValue::Boolean(false));
            if rejected {
                let reason = match t.get::<LuaValue>("reason").unwrap_or(LuaValue::Nil) {
                    LuaValue::String(s) => {
                        let s = s.to_string_lossy();
                        if s.is_empty() {
                            "Action rejected by plugin.".into()
                        } else {
                            s
                        }
                    }
                    _ => "Action rejected by plugin.".into(),
                };
                Err(PluginReject {
                    plugin: plugin_id.to_string(),
                    reason,
                })
            } else {
                // Tables without allow=false are treated as allow (forward-compatible).
                Ok(())
            }
        }
        other => {
            // Non-false scalars (numbers, strings) do not reject.
            let _ = other;
            Ok(())
        }
    }
}

fn load_plugin_file(path: &Path) -> LoadedPlugin {
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown.lua")
        .to_string();
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    let source = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            return LoadedPlugin {
                id,
                filename,
                lua: blank_lua(),
                hooks: HashMap::new(),
                load_error: Some(format!("read error: {e}")),
            };
        }
    };

    let lua = match create_sandbox() {
        Ok(l) => l,
        Err(e) => {
            return LoadedPlugin {
                id,
                filename,
                lua: blank_lua(),
                hooks: HashMap::new(),
                load_error: Some(format!("sandbox init failed: {e}")),
            };
        }
    };

    let hooks: Arc<Mutex<HashMap<String, Vec<Function>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    if let Err(e) = install_existan_api(&lua, &id, hooks.clone()) {
        return LoadedPlugin {
            id,
            filename,
            lua,
            hooks: HashMap::new(),
            load_error: Some(format!("API install failed: {e}")),
        };
    }

    if let Err(e) = apply_invocation_guards(&lua) {
        return LoadedPlugin {
            id,
            filename,
            lua,
            hooks: HashMap::new(),
            load_error: Some(format!("guard setup failed: {e}")),
        };
    }

    let exec = lua.load(&source).set_name(format!("@{filename}")).exec();
    clear_invocation_guards(&lua);

    if let Err(e) = exec {
        return LoadedPlugin {
            id,
            filename,
            lua,
            hooks: HashMap::new(),
            load_error: Some(format!("load error: {e}")),
        };
    }

    let registered = hooks.lock().map(|g| g.clone()).unwrap_or_default();
    LoadedPlugin {
        id,
        filename,
        lua,
        hooks: registered,
        load_error: None,
    }
}

fn blank_lua() -> Lua {
    Lua::new_with(StdLib::NONE, LuaOptions::default()).unwrap_or_else(|_| Lua::new())
}

fn create_sandbox() -> mlua::Result<Lua> {
    // Safe subset: base (always) + table/string/math/utf8 + os (then stripped).
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::OS;
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    harden_globals(&lua)?;
    Ok(lua)
}

fn harden_globals(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();

    // Dangerous loaders / module system.
    for name in [
        "dofile",
        "loadfile",
        "load",
        "require",
        "collectgarbage",
        "print", // prefer existan.log
    ] {
        globals.set(name, LuaValue::Nil)?;
    }
    globals.set("io", LuaValue::Nil)?;
    globals.set("package", LuaValue::Nil)?;
    globals.set("debug", LuaValue::Nil)?;

    // Keep only safe os.* helpers.
    let safe_os = lua.create_table()?;
    if let Ok(os) = globals.get::<Table>("os") {
        for key in ["time", "date", "difftime", "clock"] {
            if let Ok(v) = os.get::<LuaValue>(key) {
                safe_os.set(key, v)?;
            }
        }
    }
    globals.set("os", safe_os)?;

    Ok(())
}

fn install_existan_api(
    lua: &Lua,
    plugin_id: &str,
    hooks: Arc<Mutex<HashMap<String, Vec<Function>>>>,
) -> mlua::Result<()> {
    let existan = lua.create_table()?;
    let plugin_name = plugin_id.to_string();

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
        let level = level.to_ascii_lowercase();
        emit_event(
            "[PLUGIN]",
            format!("[{plugin_name}] [{level}] {msg}"),
        );
        Ok(())
    })?;
    existan.set("log", log_fn)?;

    let hooks_on = hooks.clone();
    let plugin_for_on = plugin_id.to_string();
    let on_fn = lua.create_function(move |_lua, (event, handler): (String, Function)| {
        if !KNOWN_EVENTS.contains(&event.as_str()) {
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

    lua.globals().set("existan", existan)?;
    Ok(())
}

fn apply_invocation_guards(lua: &Lua) -> mlua::Result<()> {
    let _ = lua.set_memory_limit(PLUGIN_MEMORY_LIMIT_BYTES)?;
    let start = Instant::now();
    let remaining = AtomicU64::new(PLUGIN_INSTRUCTION_LIMIT);
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(64),
        move |_lua, _debug| {
            let left = remaining.fetch_sub(64, Ordering::Relaxed);
            if left <= 64 || start.elapsed().as_millis() >= PLUGIN_TIMEOUT_MS {
                return Err(mlua::Error::runtime(
                    "plugin execution aborted: instruction/timeout limit exceeded",
                ));
            }
            Ok(VmState::Continue)
        },
    )?;
    Ok(())
}

fn clear_invocation_guards(lua: &Lua) {
    let _ = lua.remove_hook();
    let _ = lua.set_memory_limit(0);
}

fn json_to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    lua.to_value(value)
}

fn lua_to_json(value: &LuaValue) -> mlua::Result<Value> {
    // Best-effort via mlua serde bridge for nested values.
    match value {
        LuaValue::Nil => Ok(Value::Null),
        LuaValue::Boolean(b) => Ok(Value::Bool(*b)),
        LuaValue::Integer(i) => Ok(json!(*i)),
        LuaValue::Number(n) => Ok(json!(*n)),
        LuaValue::String(s) => Ok(Value::String(s.to_string_lossy())),
        other => Ok(json!(format!("{other:?}"))),
    }
}

// --- Context builders ---------------------------------------------------------

pub fn actor_context(db: &Db, actor: &RequestActor) -> Value {
    let email = if actor.is_agent() {
        Value::Null
    } else if actor.id == LOCAL_USER_ID {
        json!(LOCAL_USER_EMAIL)
    } else {
        match db.get_user(&actor.id) {
            Ok(u) => json!(u.email),
            Err(_) => Value::Null,
        }
    };
    json!({
        "id": actor.id,
        "email": email,
        "name": actor.name,
        "role": actor.role,
        "is_agent": actor.is_agent(),
    })
}

pub fn project_context(project: &Project) -> Value {
    json!({
        "id": project.id,
        "name": project.name,
        "key": project.key_prefix.clone().unwrap_or_default(),
    })
}

pub fn column_context(db: &Db, col: &BoardColumn) -> Value {
    let card_count = db.count_cards_in_column(&col.id).unwrap_or(0);
    json!({
        "id": col.id,
        "name": col.name,
        "card_count": card_count,
        "wip_limit": col.wip_limit,
        "stage_type": col.stage_type,
    })
}

pub fn card_context(db: &Db, card: &Card) -> Value {
    let subtasks = db.list_subtasks(card.id).unwrap_or_default();
    let subtask_rows: Vec<Value> = subtasks
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "title": s.title,
                "done": s.is_done,
            })
        })
        .collect();
    let open_subtasks_count = subtasks.iter().filter(|s| !s.is_done).count() as i64;
    let blocked_by_open_count = count_blocked_by_open(db, card.id);

    let tags: Vec<Value> = card
        .tags
        .iter()
        .map(|t| json!({ "id": t.id, "name": t.name, "color_hex": t.color_hex }))
        .collect();

    json!({
        "id": card.id,
        "key": card.display_key,
        "title": card.title,
        "description": card.description.clone().unwrap_or_default(),
        "card_type": card.work_type.clone().unwrap_or_else(|| "feature".into()),
        "column_id": card.column_id,
        "assignee_id": card.assignee_id,
        "estimate": card.estimate,
        "tags": tags,
        "metadata": card.metadata.clone(),
        "subtasks": subtask_rows,
        "open_subtasks_count": open_subtasks_count,
        "blocked_by_open_count": blocked_by_open_count,
        "claimed_by": card.claimed_by,
        "lease_expires_at": card.lease_expires_at,
        "status": card.status,
        "is_blocked": card.is_blocked.unwrap_or(false),
    })
}

/// Context for `before_card_create` before the row exists.
pub fn incoming_card_context(db: &Db, body: &CardWriteBody, to_column: &BoardColumn) -> Value {
    let tags = match &body.tag_ids {
        Some(ids) => {
            let mut out = Vec::new();
            for id in ids {
                if let Ok(tag) = db.get_tag(id) {
                    out.push(json!({
                        "id": tag.id,
                        "name": tag.name,
                        "color_hex": tag.color_hex,
                    }));
                } else {
                    out.push(json!({ "id": id, "name": id, "color_hex": "#888888" }));
                }
            }
            out
        }
        None => Vec::new(),
    };
    let estimate = match &body.estimate {
        Some(Value::Null) | None => Value::Null,
        Some(Value::Number(n)) => json!(n.as_f64()),
        Some(Value::String(s)) if s.trim().is_empty() => Value::Null,
        Some(Value::String(s)) => json!(s.parse::<f64>().ok()),
        Some(other) => other.clone(),
    };
    json!({
        "id": Value::Null,
        "key": Value::Null,
        "title": body.title.clone().unwrap_or_default(),
        "description": body.description.clone().unwrap_or_default(),
        "card_type": body.work_type.clone().unwrap_or_else(|| "feature".into()),
        "column_id": to_column.id,
        "assignee_id": match &body.assignee_id {
            Some(Value::Null) | None => Value::Null,
            Some(Value::String(s)) => json!(s),
            Some(other) => other.clone(),
        },
        "estimate": estimate,
        "tags": tags,
        "metadata": body.metadata.clone().unwrap_or_else(|| json!({})),
        "subtasks": [],
        "open_subtasks_count": 0,
        "blocked_by_open_count": 0,
        "claimed_by": Value::Null,
        "lease_expires_at": Value::Null,
        "status": Db::status_from_column(to_column),
        "is_blocked": false,
    })
}

fn count_blocked_by_open(db: &Db, card_id: i64) -> i64 {
    let deps = db.list_dependencies(card_id).unwrap_or_default();
    deps.iter()
        .filter(|d| {
            d.relation_type == "blocks"
                && d.target_card_id == card_id
                && d.peer_status.as_deref() != Some("done")
        })
        .count() as i64
}

pub fn build_create_ctx(
    db: &Db,
    actor: &RequestActor,
    project: &Project,
    body: &CardWriteBody,
    to_column: &BoardColumn,
) -> Value {
    json!({
        "event": EVENT_BEFORE_CARD_CREATE,
        "actor": actor_context(db, actor),
        "project": project_context(project),
        "card": incoming_card_context(db, body, to_column),
        "to_column": column_context(db, to_column),
    })
}

pub fn build_move_ctx(
    db: &Db,
    actor: &RequestActor,
    project: &Project,
    card: &Card,
    from_column: &BoardColumn,
    to_column: &BoardColumn,
) -> Value {
    json!({
        "event": EVENT_BEFORE_CARD_MOVE,
        "actor": actor_context(db, actor),
        "project": project_context(project),
        "card": card_context(db, card),
        "from_column": column_context(db, from_column),
        "to_column": column_context(db, to_column),
    })
}

pub fn build_claim_ctx(
    db: &Db,
    actor: &RequestActor,
    project: &Project,
    card: &Card,
    column: &BoardColumn,
) -> Value {
    json!({
        "event": EVENT_BEFORE_CARD_CLAIM,
        "actor": actor_context(db, actor),
        "project": project_context(project),
        "card": card_context(db, card),
        "column": column_context(db, column),
    })
}

/// Map a plugin rejection into a [`DbError`] for REST/MCP.
pub fn reject_to_db_error(reject: PluginReject) -> DbError {
    DbError::PluginRejected {
        plugin: reject.plugin,
        reason: reject.reason,
    }
}

/// Run gates under the shared engine lock.
pub fn with_plugins<R, F>(engine: &SharedPluginEngine, f: F) -> Result<R, DbError>
where
    F: FnOnce(&PluginEngine) -> Result<R, DbError>,
{
    let guard = engine
        .lock()
        .map_err(|_| DbError::BadRequest("Plugin engine lock poisoned.".into()))?;
    f(&guard)
}

/// Resolve create target column the same way `create_card_as` does (for gates).
pub fn resolve_create_column(db: &Db, body: &CardWriteBody) -> Result<(Project, BoardColumn), DbError> {
    let project_id = body
        .project_id
        .ok_or_else(|| DbError::BadRequest("project_id is required.".into()))?;
    let project = db.get_project(project_id)?;
    let col = if let Some(ref cid) = body.column_id {
        let col = db.get_column(cid)?;
        if col.project_id != project_id {
            return Err(DbError::BadRequest(
                "column_id does not belong to project.".into(),
            ));
        }
        col
    } else {
        let status = body
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("todo");
        if !matches!(status, "todo" | "in_progress" | "done") {
            return Err(DbError::BadRequest("Invalid status.".into()));
        }
        db.column_for_status(project_id, status)?
    };
    Ok((project, col))
}

/// Helpers used by routes/MCP before mutations.
pub fn check_before_card_create(
    engine: &SharedPluginEngine,
    db: &Db,
    actor: &RequestActor,
    body: &CardWriteBody,
) -> Result<(), DbError> {
    let (project, to_column) = resolve_create_column(db, body)?;
    let ctx = build_create_ctx(db, actor, &project, body, &to_column);
    with_plugins(engine, |plugins| {
        plugins
            .run_gates(EVENT_BEFORE_CARD_CREATE, &ctx)
            .map_err(reject_to_db_error)
    })
}

pub fn check_before_card_move(
    engine: &SharedPluginEngine,
    db: &Db,
    actor: &RequestActor,
    card_id: i64,
    body: &CardWriteBody,
) -> Result<(), DbError> {
    let existing = db.get_card(card_id)?;
    let project_id = existing
        .project_id
        .ok_or_else(|| DbError::BadRequest("Card has no project.".into()))?;
    let project = db.get_project(project_id)?;

    let from_col_id = existing
        .column_id
        .clone()
        .ok_or_else(|| DbError::BadRequest("Card has no column.".into()))?;
    let from_column = db.get_column(&from_col_id)?;

    // Determine destination column (column_id or status), mirroring patch_card.
    let to_column = if let Some(ref cid) = body.column_id {
        let col = db.get_column(cid)?;
        if col.project_id != project_id {
            return Err(DbError::BadRequest(
                "column_id does not belong to project.".into(),
            ));
        }
        col
    } else if let Some(ref status) = body.status {
        let status = status.trim();
        if !matches!(status, "todo" | "in_progress" | "done") {
            return Err(DbError::BadRequest("Invalid status.".into()));
        }
        db.column_for_status(project_id, status)?
    } else {
        // No column change — skip move gates.
        return Ok(());
    };

    if to_column.id == from_column.id {
        return Ok(());
    }

    let ctx = build_move_ctx(db, actor, &project, &existing, &from_column, &to_column);
    with_plugins(engine, |plugins| {
        plugins
            .run_gates(EVENT_BEFORE_CARD_MOVE, &ctx)
            .map_err(reject_to_db_error)
    })
}

pub fn check_before_card_claim(
    engine: &SharedPluginEngine,
    db: &Db,
    actor: &RequestActor,
    card: &Card,
) -> Result<(), DbError> {
    let project_id = card
        .project_id
        .ok_or_else(|| DbError::BadRequest("Card has no project.".into()))?;
    let project = db.get_project(project_id)?;
    let col_id = card
        .column_id
        .as_deref()
        .ok_or_else(|| DbError::BadRequest("Card has no column.".into()))?;
    let column = db.get_column(col_id)?;
    let ctx = build_claim_ctx(db, actor, &project, card, &column);
    with_plugins(engine, |plugins| {
        plugins
            .run_gates(EVENT_BEFORE_CARD_CLAIM, &ctx)
            .map_err(reject_to_db_error)
    })
}

/// Evaluate a Lua snippet in a fresh sandbox (tests / diagnostics).
pub fn eval_sandbox_snippet(source: &str) -> Result<Value, String> {
    let lua = create_sandbox().map_err(|e| e.to_string())?;
    apply_invocation_guards(&lua).map_err(|e| e.to_string())?;
    let result = lua.load(source).eval::<LuaValue>();
    clear_invocation_guards(&lua);
    match result {
        Ok(v) => lua_to_json(&v).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn missing_dir_loads_cleanly() {
        let dir = tempdir().unwrap().path().join("nope");
        let engine = PluginEngine::load_from_dir(&dir);
        assert_eq!(engine.loaded_ok_count(), 0);
        assert!(engine.metadata().is_empty());
    }

    #[test]
    fn empty_dir_loads_cleanly() {
        let dir = tempdir().unwrap();
        let engine = PluginEngine::load_from_dir(dir.path());
        assert_eq!(engine.loaded_ok_count(), 0);
    }

    #[test]
    fn syntax_error_does_not_break_other_plugins() {
        let dir = tempdir().unwrap();
        {
            let mut bad = std::fs::File::create(dir.path().join("01_bad.lua")).unwrap();
            writeln!(bad, "this is not valid lua {{{{").unwrap();
        }
        {
            let mut good = std::fs::File::create(dir.path().join("02_good.lua")).unwrap();
            writeln!(
                good,
                r#"existan.on("before_card_create", function(ctx) return true end)"#
            )
            .unwrap();
        }
        let engine = PluginEngine::load_from_dir(dir.path());
        let meta = engine.metadata();
        assert_eq!(meta.len(), 2);
        assert!(meta[0].load_error.is_some());
        assert!(meta[1].load_error.is_none());
        assert_eq!(engine.loaded_ok_count(), 1);
    }

    #[test]
    fn sandbox_hides_io_and_os_execute() {
        let lua = create_sandbox().unwrap();
        let io_nil: bool = lua
            .load("return io == nil")
            .eval()
            .unwrap();
        assert!(io_nil);
        let exec_nil: bool = lua
            .load("return os.execute == nil")
            .eval()
            .unwrap();
        assert!(exec_nil);
        let loadfile_nil: bool = lua
            .load("return loadfile == nil")
            .eval()
            .unwrap();
        assert!(loadfile_nil);
    }

    #[test]
    fn infinite_loop_aborts() {
        let err = eval_sandbox_snippet("while true do end").unwrap_err();
        assert!(
            err.contains("instruction/timeout") || err.contains("aborted"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn gate_false_reason_rejects() {
        let dir = tempdir().unwrap();
        {
            let mut f = std::fs::File::create(dir.path().join("gate.lua")).unwrap();
            writeln!(
                f,
                r#"existan.on("before_card_move", function(ctx)
                  return false, "WIP limit reached"
                end)"#
            )
            .unwrap();
        }
        let engine = PluginEngine::load_from_dir(dir.path());
        let ctx = json!({ "event": "before_card_move" });
        let err = engine.run_gates(EVENT_BEFORE_CARD_MOVE, &ctx).unwrap_err();
        assert_eq!(err.reason, "WIP limit reached");
        assert_eq!(err.plugin, "gate");
    }
}
