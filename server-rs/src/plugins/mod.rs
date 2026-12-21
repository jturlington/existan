//! Lua 5.4 plugin loader, flow gates, after-hooks, board API, KV, MCP tools, routes, HTTP.
//!
//! Plugins live under `EXISTAN_PLUGINS_DIR` (default `./plugins`).

mod api;
mod context;

pub use context::*;

use crate::console::emit_event;
use crate::db::{Db, DbError};
use crate::models::{CardWriteBody, RequestActor};
use api::install_existan_api;
use mlua::{
    Function, HookTriggers, Lua, LuaOptions, LuaSerdeExt, MultiValue, StdLib, Table,
    Value as LuaValue, VmState,
};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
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
/// Longer budget for MCP tools / HTTP routes (may call outbound HTTP).
pub const PLUGIN_EXT_INSTRUCTION_LIMIT: u64 = 2_000_000;
pub const PLUGIN_EXT_TIMEOUT_MS: u128 = 15_000;
/// Max nested after-hook depth (plugin mutations scheduling further after_*).
pub const MAX_AFTER_HOOK_DEPTH: u32 = 3;
/// Cap recent runtime errors retained per plugin (API returns these).
pub const MAX_RECENT_ERRORS: usize = 20;
/// Outbound HTTP response body cap for `existan.http.request`.
pub const PLUGIN_HTTP_MAX_BODY_BYTES: usize = 256 * 1024;
/// Outbound HTTP request timeout.
pub const PLUGIN_HTTP_TIMEOUT_SECS: u64 = 5;

pub const EVENT_BEFORE_CARD_CREATE: &str = "before_card_create";
pub const EVENT_BEFORE_CARD_MOVE: &str = "before_card_move";
pub const EVENT_BEFORE_CARD_CLAIM: &str = "before_card_claim";
pub const EVENT_AFTER_CARD_CREATE: &str = "after_card_create";
pub const EVENT_AFTER_CARD_MOVE: &str = "after_card_move";
pub const EVENT_AFTER_CARD_CLAIM: &str = "after_card_claim";
pub const EVENT_AFTER_CARD_RELEASE: &str = "after_card_release";
pub const EVENT_AFTER_COMMENT_CREATE: &str = "after_comment_create";

const KNOWN_EVENTS: &[&str] = &[
    EVENT_BEFORE_CARD_CREATE,
    EVENT_BEFORE_CARD_MOVE,
    EVENT_BEFORE_CARD_CLAIM,
    EVENT_AFTER_CARD_CREATE,
    EVENT_AFTER_CARD_MOVE,
    EVENT_AFTER_CARD_CLAIM,
    EVENT_AFTER_CARD_RELEASE,
    EVENT_AFTER_COMMENT_CREATE,
];

/// Shared plugin engine held in [`AppState`].
pub type SharedPluginEngine = Arc<Mutex<PluginEngine>>;
pub type SharedDb = Arc<Mutex<Db>>;

thread_local! {
    static AFTER_DEPTH: Cell<u32> = const { Cell::new(0) };
    static IN_AFTER_HOOK: Cell<bool> = const { Cell::new(false) };
    static DEFERRED_AFTER: RefCell<Vec<(String, Value)>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_ENGINE: RefCell<Option<SharedPluginEngine>> = const { RefCell::new(None) };
    static INVOCATION_TIMEOUT_MS: Cell<u128> = const { Cell::new(PLUGIN_TIMEOUT_MS) };
    static INVOCATION_INSTRUCTION_LIMIT: Cell<u64> = const { Cell::new(PLUGIN_INSTRUCTION_LIMIT) };
    /// Absolute wall-clock deadline for the current invocation (never reset by HTTP pauses).
    static INVOCATION_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Sticky abort flag — once set, host callbacks re-raise even through Lua pcall.
    static INVOCATION_ABORTED: Cell<bool> = const { Cell::new(false) };
    /// Caller's role for capping plugin_actor privilege (H11).
    static CALLER_ROLE: RefCell<String> = const { RefCell::new(String::new()) };
    /// Caller's project allowlist (None = unrestricted). Propagated into plugin_actor.
    static CALLER_PROJECT_SCOPE: RefCell<Option<Vec<i64>>> = const { RefCell::new(None) };
}

pub(crate) fn current_caller_role() -> String {
    CALLER_ROLE.with(|r| {
        let s = r.borrow();
        if s.is_empty() {
            "member".into()
        } else {
            s.clone()
        }
    })
}

pub(crate) fn current_caller_project_scope() -> Option<Vec<i64>> {
    CALLER_PROJECT_SCOPE.with(|s| s.borrow().clone())
}

pub fn set_caller_role(role: &str) {
    CALLER_ROLE.with(|r| *r.borrow_mut() = role.to_string());
}

pub fn clear_caller_role() {
    CALLER_ROLE.with(|r| r.borrow_mut().clear());
}

pub fn set_caller_project_scope(scope: Option<Vec<i64>>) {
    CALLER_PROJECT_SCOPE.with(|s| *s.borrow_mut() = scope);
}

pub fn clear_caller_project_scope() {
    CALLER_PROJECT_SCOPE.with(|s| *s.borrow_mut() = None);
}

/// Bind role + project_scope for the duration of a plugin HTTP/MCP invocation.
pub fn set_caller_context(actor: &RequestActor) {
    set_caller_role(&actor.role);
    set_caller_project_scope(actor.project_scope.clone());
}

pub fn clear_caller_context() {
    clear_caller_role();
    clear_caller_project_scope();
}

/// RAII binder for caller role + project_scope. Restores the previous values on drop
/// so nested hook / HTTP / MCP invocations cannot leak context across calls.
pub struct CallerContextGuard {
    prev_role: String,
    prev_scope: Option<Vec<i64>>,
}

impl CallerContextGuard {
    pub fn bind(actor: &RequestActor) -> Self {
        let prev_role = CALLER_ROLE.with(|r| r.borrow().clone());
        let prev_scope = CALLER_PROJECT_SCOPE.with(|s| s.borrow().clone());
        set_caller_context(actor);
        Self {
            prev_role,
            prev_scope,
        }
    }
}

impl Drop for CallerContextGuard {
    fn drop(&mut self) {
        CALLER_ROLE.with(|r| *r.borrow_mut() = std::mem::take(&mut self.prev_role));
        CALLER_PROJECT_SCOPE.with(|s| *s.borrow_mut() = self.prev_scope.take());
    }
}

/// Rebuild a RequestActor from a before_*/after_* event context (includes project_scope).
fn actor_from_event_ctx(ctx: &Value) -> RequestActor {
    let a = ctx.get("actor").cloned().unwrap_or(Value::Null);
    let is_agent = a.get("is_agent").and_then(|v| v.as_bool()).unwrap_or(false);
    let project_scope = match a.get("project_scope") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => Some(arr.iter().filter_map(|v| v.as_i64()).collect()),
        _ => None,
    };
    RequestActor {
        actor_type: if is_agent {
            "agent".into()
        } else {
            "user".into()
        },
        id: a
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
        name: a
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string(),
        role: a
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("member")
            .to_string(),
        project_scope,
    }
}

#[allow(dead_code)] // used by host callbacks / future abort propagation
pub(crate) fn invocation_was_aborted() -> bool {
    INVOCATION_ABORTED.with(|c| c.get())
}

/// Built-in MCP tool names — plugin tools must not collide with these.
pub const BUILTIN_MCP_TOOL_NAMES: &[&str] = &[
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
];

#[derive(Debug, Clone)]
pub struct PluginReject {
    pub plugin: String,
    pub reason: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginErrorEntry {
    pub timestamp: String,
    pub context: String,
    pub message: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginMcpToolMeta {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginRouteMeta {
    pub method: String,
    pub path: String,
    pub full_path: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginMeta {
    pub name: String,
    pub path: String,
    pub status: String,
    pub hooks: Vec<String>,
    pub mcp_tools: Vec<PluginMcpToolMeta>,
    pub routes: Vec<PluginRouteMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_error: Option<String>,
    pub recent_errors: Vec<PluginErrorEntry>,
}

#[derive(Clone)]
pub struct McpToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    /// Minimum actor role: viewer | member | admin (default member for mutating tools).
    pub min_role: Option<String>,
}

#[derive(Clone)]
pub(crate) struct RegisteredMcpTool {
    pub(crate) spec: McpToolSpec,
    pub(crate) handler: Function,
}

#[derive(Clone)]
pub(crate) struct RegisteredHttpRoute {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) handler: Function,
    pub(crate) min_role: Option<String>,
}

/// Result of dispatching a plugin HTTP route.
#[derive(Debug, Clone)]
pub struct PluginHttpResponse {
    pub status: u16,
    pub body: Value,
    pub headers: HashMap<String, String>,
    pub is_json: bool,
}

struct LoadedPlugin {
    id: String,
    filename: String,
    lua: Lua,
    hooks: HashMap<String, Vec<Function>>,
    mcp_tools: HashMap<String, RegisteredMcpTool>,
    http_routes: Vec<RegisteredHttpRoute>,
    load_error: Option<String>,
    recent_errors: VecDeque<PluginErrorEntry>,
}

/// In-process Lua plugin registry.
pub struct PluginEngine {
    plugins_dir: PathBuf,
    plugins: Vec<LoadedPlugin>,
}

impl PluginEngine {
    pub fn empty() -> Self {
        Self {
            plugins_dir: PathBuf::from("./plugins"),
            plugins: Vec::new(),
        }
    }

    pub fn shared_empty() -> SharedPluginEngine {
        Arc::new(Mutex::new(Self::empty()))
    }

    pub fn shared_from_env(db: SharedDb) -> SharedPluginEngine {
        let dir = std::env::var("EXISTAN_PLUGINS_DIR").unwrap_or_else(|_| "./plugins".into());
        Self::shared_from_dir(Path::new(&dir), db)
    }

    pub fn shared_from_dir(dir: &Path, db: SharedDb) -> SharedPluginEngine {
        let engine = Arc::new(Mutex::new(Self::empty()));
        let loaded = Self::load_from_dir(dir, Some(db), Some(engine.clone()));
        *engine.lock().expect("plugin engine lock") = loaded;
        engine
    }

    /// Load without a live DB (unit tests for sandbox / syntax only).
    pub fn load_from_dir_no_db(dir: &Path) -> Self {
        Self::load_from_dir(dir, None, None)
    }

    pub fn load_from_dir(
        dir: &Path,
        db: Option<SharedDb>,
        engine: Option<SharedPluginEngine>,
    ) -> Self {
        let plugins_dir = dir.to_path_buf();
        let mut out = Self {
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
            return out;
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
                return out;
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
            return out;
        }

        for path in entries {
            let loaded = load_plugin_file(&path, db.clone(), engine.clone());
            let name = loaded.id.clone();
            if let Some(ref err) = loaded.load_error {
                emit_event("[PLUGIN]", format!("failed to load {name}: {err}"));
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
            out.plugins.push(loaded);
        }

        // Deduplicate MCP tool names across plugins (first loaded wins).
        let mut claimed: std::collections::HashSet<String> = BUILTIN_MCP_TOOL_NAMES
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        for plugin in &mut out.plugins {
            let names: Vec<String> = plugin.mcp_tools.keys().cloned().collect();
            for name in names {
                if !claimed.insert(name.clone()) {
                    plugin.mcp_tools.remove(&name);
                    let msg = format!(
                        "mcp_tool '{name}' already registered by another plugin; ignored"
                    );
                    emit_event("[PLUGIN]", format!("[{}] [error] {msg}", plugin.id));
                    push_plugin_error(
                        &mut plugin.recent_errors,
                        "mcp_tool",
                        &msg,
                    );
                }
            }
        }

        out
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn metadata(&self) -> Vec<PluginMeta> {
        self.plugins.iter().map(|p| plugin_to_meta(p)).collect()
    }

    /// Atomically replace the engine contents by reloading `plugins_dir`.
    pub fn reload(engine: &SharedPluginEngine, db: SharedDb) -> Result<Vec<PluginMeta>, String> {
        let dir = {
            let guard = engine
                .lock()
                .map_err(|_| "Plugin engine lock poisoned.".to_string())?;
            guard.plugins_dir.clone()
        };
        let loaded = Self::load_from_dir(&dir, Some(db), Some(engine.clone()));
        let meta = loaded.metadata();
        let mut guard = engine
            .lock()
            .map_err(|_| "Plugin engine lock poisoned.".to_string())?;
        *guard = loaded;
        Ok(meta)
    }

    pub fn plugins_dir_display(&self) -> String {
        self.plugins_dir.display().to_string()
    }

    /// MCP tool definitions contributed by plugins (excludes built-ins).
    pub fn plugin_mcp_tool_definitions(&self) -> Vec<Value> {
        let mut tools = Vec::new();
        for plugin in &self.plugins {
            if plugin.load_error.is_some() {
                continue;
            }
            let mut names: Vec<_> = plugin.mcp_tools.keys().cloned().collect();
            names.sort();
            for name in names {
                if let Some(tool) = plugin.mcp_tools.get(&name) {
                    tools.push(json!({
                        "name": tool.spec.name,
                        "description": tool.spec.description,
                        "inputSchema": tool.spec.input_schema,
                    }));
                }
            }
        }
        tools
    }

    /// Whether any plugin registered this MCP tool name.
    pub fn has_plugin_mcp_tool(&self, name: &str) -> bool {
        self.plugins.iter().any(|p| {
            p.load_error.is_none() && p.mcp_tools.contains_key(name)
        })
    }

    /// Look up a plugin MCP tool handler (clone) without invoking it.
    pub fn find_plugin_mcp_tool(
        &self,
        name: &str,
    ) -> Option<(String, Function, Lua, Option<String>)> {
        for plugin in &self.plugins {
            if plugin.load_error.is_some() {
                continue;
            }
            if let Some(tool) = plugin.mcp_tools.get(name) {
                return Some((
                    plugin.id.clone(),
                    tool.handler.clone(),
                    plugin.lua.clone(),
                    tool.spec.min_role.clone(),
                ));
            }
        }
        None
    }

    /// Invoke a previously looked-up plugin MCP tool. Do not hold the engine lock.
    pub fn invoke_plugin_mcp_tool(
        plugin_id: &str,
        lua: &Lua,
        handler: &Function,
        args: &Value,
        actor: &RequestActor,
    ) -> Result<Value, String> {
        set_caller_context(actor);
        let ctx = json!({
            "actor": {
                "id": actor.id,
                "name": actor.name,
                "role": actor.role,
                "is_agent": actor.is_agent(),
            }
        });
        let out = with_ext_invocation_limits(|| {
            invoke_lua_handler_two_args(lua, handler, args, &ctx, plugin_id, "mcp_tool")
        });
        clear_caller_context();
        out
    }

    /// Look up a plugin HTTP route handler without invoking it.
    pub fn find_http_route(
        &self,
        plugin_id: &str,
        method: &str,
        path: &str,
    ) -> Result<(Function, Lua, Option<String>), String> {
        let method = method.to_ascii_uppercase();
        let path = normalize_plugin_route_path(path)?;
        let plugin = self
            .plugins
            .iter()
            .find(|p| p.id == plugin_id && p.load_error.is_none())
            .ok_or_else(|| format!("Unknown plugin '{plugin_id}'"))?;
        let route = plugin
            .http_routes
            .iter()
            .find(|r| r.method == method && r.path == path)
            .ok_or_else(|| format!("No route {method} {path} on plugin '{plugin_id}'"))?;
        Ok((
            route.handler.clone(),
            plugin.lua.clone(),
            route.min_role.clone(),
        ))
    }

    /// Invoke a previously looked-up HTTP route. Do not hold the engine lock.
    pub fn invoke_http_route(
        plugin_id: &str,
        lua: &Lua,
        handler: &Function,
        req: &Value,
    ) -> Result<PluginHttpResponse, String> {
        let result = with_ext_invocation_limits(|| {
            invoke_lua_handler_one_arg(lua, handler, req, plugin_id, "http_route")
        })?;
        Ok(interpret_http_handler_result(result))
    }

    /// Run `f` with this engine marked active (for nested after-hooks from board APIs).
    pub fn with_active_engine_shared<R, F>(engine: &SharedPluginEngine, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        ACTIVE_ENGINE.with(|slot| {
            *slot.borrow_mut() = Some(engine.clone());
        });
        let out = f();
        ACTIVE_ENGINE.with(|slot| {
            *slot.borrow_mut() = None;
        });
        out
    }

    pub fn has_http_route(&self, plugin_id: &str, method: &str, path: &str) -> bool {
        let Ok(path) = normalize_plugin_route_path(path) else {
            return false;
        };
        let method = method.to_ascii_uppercase();
        self.plugins.iter().any(|p| {
            p.id == plugin_id
                && p.load_error.is_none()
                && p.http_routes
                    .iter()
                    .any(|r| r.method == method && r.path == path)
        })
    }

    pub fn loaded_ok_count(&self) -> usize {
        self.plugins
            .iter()
            .filter(|p| p.load_error.is_none())
            .count()
    }

    pub fn record_error(&mut self, plugin_id: &str, message: &str) {
        self.record_error_ctx(plugin_id, "runtime", message);
    }

    pub fn record_error_ctx(&mut self, plugin_id: &str, context: &str, message: &str) {
        emit_event(
            "[PLUGIN]",
            format!("[{plugin_id}] [error] [{context}] {message}"),
        );
        if let Some(p) = self.plugins.iter_mut().find(|p| p.id == plugin_id) {
            push_plugin_error(&mut p.recent_errors, context, message);
        }
    }

    /// Run before_* gate handlers. First rejection short-circuits.
    /// Binds the triggering actor's role + project_scope for the duration of the gates.
    pub fn run_gates(&self, event: &str, ctx: &Value) -> Result<(), PluginReject> {
        let actor = actor_from_event_ctx(ctx);
        let _guard = CallerContextGuard::bind(&actor);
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

    /// Dispatch after_* handlers; errors are recorded and do not propagate.
    /// Binds the triggering actor's role + project_scope for the duration of the hooks.
    pub fn dispatch_after(&mut self, event: &str, ctx: &Value) {
        let actor = actor_from_event_ctx(ctx);
        let _guard = CallerContextGuard::bind(&actor);
        let plugin_ids: Vec<String> = self
            .plugins
            .iter()
            .filter(|p| p.load_error.is_none() && p.hooks.contains_key(event))
            .map(|p| p.id.clone())
            .collect();

        for plugin_id in plugin_ids {
            let handlers = {
                let Some(plugin) = self.plugins.iter().find(|p| p.id == plugin_id) else {
                    continue;
                };
                plugin.hooks.get(event).cloned().unwrap_or_default()
            };
            for handler in handlers {
                let call_result = {
                    let Some(plugin) = self.plugins.iter().find(|p| p.id == plugin_id) else {
                        continue;
                    };
                    if let Err(e) = apply_invocation_guards(&plugin.lua) {
                        Err(format!("guard setup failed: {e}"))
                    } else {
                        match json_to_lua(&plugin.lua, ctx) {
                            Ok(ctx_lua) => {
                                let r = handler.call::<MultiValue>(ctx_lua);
                                clear_invocation_guards(&plugin.lua);
                                r.map(|_| ()).map_err(|e| e.to_string())
                            }
                            Err(e) => {
                                clear_invocation_guards(&plugin.lua);
                                Err(format!("failed to build plugin context: {e}"))
                            }
                        }
                    }
                };
                if let Err(msg) = call_result {
                    self.record_error(
                        &plugin_id,
                        &format!("after-hook '{event}' error: {msg}"),
                    );
                }
            }
        }
    }
}

/// Fire after_* hooks after the DB mutation has committed. Never fails the caller.
pub fn fire_after_hooks(engine: &SharedPluginEngine, event: &str, ctx: Value) {
    ACTIVE_ENGINE.with(|slot| {
        *slot.borrow_mut() = Some(engine.clone());
    });
    run_after_level(engine, event, ctx, 1);
    // Drain any leftover deferred at top level.
    loop {
        let next = DEFERRED_AFTER.with(|q| q.borrow_mut().pop());
        let Some((ev, c)) = next else { break };
        let depth = AFTER_DEPTH.get().saturating_add(1).max(1);
        run_after_level(engine, &ev, c, depth);
    }
    ACTIVE_ENGINE.with(|slot| {
        *slot.borrow_mut() = None;
    });
    AFTER_DEPTH.set(0);
    IN_AFTER_HOOK.set(false);
}

fn run_after_level(engine: &SharedPluginEngine, event: &str, ctx: Value, depth: u32) {
    if depth > MAX_AFTER_HOOK_DEPTH {
        emit_event(
            "[PLUGIN]",
            format!(
                "after-hook recursion limit ({MAX_AFTER_HOOK_DEPTH}) reached; skipping '{event}'"
            ),
        );
        return;
    }
    AFTER_DEPTH.set(depth);
    IN_AFTER_HOOK.set(true);
    if let Ok(mut guard) = engine.lock() {
        guard.dispatch_after(event, &ctx);
    }
    let nested = DEFERRED_AFTER.with(|q| std::mem::take(&mut *q.borrow_mut()));
    for (ev, c) in nested {
        run_after_level(engine, &ev, c, depth + 1);
    }
    AFTER_DEPTH.set(depth.saturating_sub(1));
}

/// Schedule or immediately fire an after_* event from a plugin board mutation.
pub fn schedule_after_from_mutation(event: &str, ctx: Value) {
    if IN_AFTER_HOOK.get() {
        let depth = AFTER_DEPTH.get();
        if depth >= MAX_AFTER_HOOK_DEPTH {
            emit_event(
                "[PLUGIN]",
                format!(
                    "after-hook recursion limit ({MAX_AFTER_HOOK_DEPTH}) reached; skipping nested '{event}'"
                ),
            );
            return;
        }
        DEFERRED_AFTER.with(|q| q.borrow_mut().push((event.to_string(), ctx)));
        return;
    }
    ACTIVE_ENGINE.with(|slot| {
        if let Some(engine) = slot.borrow().as_ref() {
            fire_after_hooks(engine, event, ctx);
        }
    });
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
                Some(other) => match lua_to_json_simple(&other) {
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
            if matches!(allow, LuaValue::Boolean(false)) {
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
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

fn load_plugin_file(
    path: &Path,
    db: Option<SharedDb>,
    engine: Option<SharedPluginEngine>,
) -> LoadedPlugin {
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

    let fail = |id: String, filename: String, lua: Lua, err: String| LoadedPlugin {
        id,
        filename,
        lua,
        hooks: HashMap::new(),
        mcp_tools: HashMap::new(),
        http_routes: Vec::new(),
        load_error: Some(err),
        recent_errors: VecDeque::new(),
    };

    let source = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            return fail(id, filename, blank_lua(), format!("read error: {e}"));
        }
    };

    let lua = match create_sandbox() {
        Ok(l) => l,
        Err(e) => {
            return fail(
                id,
                filename,
                blank_lua(),
                format!("sandbox init failed: {e}"),
            );
        }
    };

    let hooks: Arc<Mutex<HashMap<String, Vec<Function>>>> = Arc::new(Mutex::new(HashMap::new()));
    let mcp_tools: Arc<Mutex<HashMap<String, RegisteredMcpTool>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let http_routes: Arc<Mutex<Vec<RegisteredHttpRoute>>> = Arc::new(Mutex::new(Vec::new()));
    let load_warnings: Arc<Mutex<VecDeque<PluginErrorEntry>>> =
        Arc::new(Mutex::new(VecDeque::new()));

    if let Err(e) = install_existan_api(
        &lua,
        &id,
        hooks.clone(),
        mcp_tools.clone(),
        http_routes.clone(),
        load_warnings.clone(),
        db,
        engine,
    ) {
        return fail(id, filename, lua, format!("API install failed: {e}"));
    }

    if let Err(e) = apply_invocation_guards(&lua) {
        return fail(id, filename, lua, format!("guard setup failed: {e}"));
    }

    let exec = lua.load(&source).set_name(format!("@{filename}")).exec();
    clear_invocation_guards(&lua);

    if let Err(e) = exec {
        return fail(id, filename, lua, format!("load error: {e}"));
    }

    let registered = hooks.lock().map(|g| g.clone()).unwrap_or_default();
    let registered_mcp = mcp_tools.lock().map(|g| g.clone()).unwrap_or_default();
    let registered_routes = http_routes.lock().map(|g| g.clone()).unwrap_or_default();
    let recent_errors = load_warnings
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    LoadedPlugin {
        id,
        filename,
        lua,
        hooks: registered,
        mcp_tools: registered_mcp,
        http_routes: registered_routes,
        load_error: None,
        recent_errors,
    }
}

fn blank_lua() -> Lua {
    Lua::new_with(StdLib::NONE, LuaOptions::default()).unwrap_or_else(|_| Lua::new())
}

fn create_sandbox() -> mlua::Result<Lua> {
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::OS;
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    harden_globals(&lua)?;
    Ok(lua)
}

fn harden_globals(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    for name in [
        "dofile",
        "loadfile",
        "load",
        "require",
        "collectgarbage",
        "print",
    ] {
        globals.set(name, LuaValue::Nil)?;
    }
    globals.set("io", LuaValue::Nil)?;
    globals.set("package", LuaValue::Nil)?;
    globals.set("debug", LuaValue::Nil)?;

    let safe_os = lua.create_table()?;
    if let Ok(os) = globals.get::<Table>("os") {
        for key in ["time", "date", "difftime", "clock"] {
            if let Ok(v) = os.get::<LuaValue>(key) {
                safe_os.set(key, v)?;
            }
        }
    }
    globals.set("os", safe_os)?;

    // Cap Lua string pattern length/complexity (H10).
    const MAX_PATTERN_LEN: usize = 256;
    if let Ok(string_tbl) = globals.get::<Table>("string") {
        for fname in ["find", "match", "gmatch", "gsub"] {
            if let Ok(orig) = string_tbl.get::<Function>(fname) {
                let wrapped = lua.create_function(move |_lua, args: MultiValue| {
                    // Pattern is typically the 2nd argument (after the subject string).
                    let vals: Vec<LuaValue> = args.into_vec();
                    if vals.len() >= 2 {
                        if let LuaValue::String(pat) = &vals[1] {
                            if pat.as_bytes().len() > MAX_PATTERN_LEN {
                                return Err(mlua::Error::runtime(format!(
                                    "string pattern exceeds {MAX_PATTERN_LEN} bytes"
                                )));
                            }
                        }
                    }
                    orig.call::<MultiValue>(MultiValue::from_vec(vals))
                })?;
                string_tbl.set(fname, wrapped)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn known_events() -> &'static [&'static str] {
    KNOWN_EVENTS
}

fn apply_invocation_guards(lua: &Lua) -> mlua::Result<()> {
    let timeout_ms = INVOCATION_TIMEOUT_MS.get();
    let instruction_limit = INVOCATION_INSTRUCTION_LIMIT.get();
    let _ = lua.set_memory_limit(PLUGIN_MEMORY_LIMIT_BYTES)?;
    // Absolute deadline is set once per invocation and never reset across HTTP pauses (H10).
    let fresh = INVOCATION_DEADLINE.with(|d| {
        if d.get().is_none() {
            d.set(Some(
                Instant::now() + std::time::Duration::from_millis(timeout_ms as u64),
            ));
            true
        } else {
            false
        }
    });
    if fresh {
        INVOCATION_ABORTED.with(|a| a.set(false));
    }
    let remaining = AtomicU64::new(instruction_limit);
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(64),
        move |_lua, _debug| {
            if INVOCATION_ABORTED.with(|a| a.get()) {
                return Err(mlua::Error::runtime(
                    "plugin execution aborted: instruction/timeout limit exceeded",
                ));
            }
            let left = remaining.fetch_sub(64, Ordering::Relaxed);
            let deadline_hit = INVOCATION_DEADLINE.with(|d| {
                d.get()
                    .map(|deadline| Instant::now() >= deadline)
                    .unwrap_or(false)
            });
            if left <= 64 || deadline_hit {
                INVOCATION_ABORTED.with(|a| a.set(true));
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
    INVOCATION_DEADLINE.with(|d| d.set(None));
    // Keep ABORTED sticky until the next apply_invocation_guards so host callbacks can re-raise.
}

/// Temporarily pause Lua instruction hooks (e.g. during blocking outbound HTTP).
/// Absolute wall-clock deadline is NOT reset (H10).
pub(crate) fn with_paused_guards<R, F>(lua: &Lua, f: F) -> mlua::Result<R>
where
    F: FnOnce() -> mlua::Result<R>,
{
    if INVOCATION_ABORTED.with(|a| a.get()) {
        return Err(mlua::Error::runtime(
            "plugin execution aborted: instruction/timeout limit exceeded",
        ));
    }
    // Remove instruction hook but keep absolute deadline intact.
    let _ = lua.remove_hook();
    let _ = lua.set_memory_limit(0);
    // Check deadline before and after the host call.
    let deadline_hit = || {
        INVOCATION_DEADLINE.with(|d| {
            d.get()
                .map(|deadline| Instant::now() >= deadline)
                .unwrap_or(false)
        })
    };
    if deadline_hit() {
        INVOCATION_ABORTED.with(|a| a.set(true));
        return Err(mlua::Error::runtime(
            "plugin execution aborted: instruction/timeout limit exceeded",
        ));
    }
    let result = f();
    if deadline_hit() {
        INVOCATION_ABORTED.with(|a| a.set(true));
        let _ = apply_invocation_guards(lua);
        return Err(mlua::Error::runtime(
            "plugin execution aborted: instruction/timeout limit exceeded",
        ));
    }
    let _ = apply_invocation_guards(lua);
    if INVOCATION_ABORTED.with(|a| a.get()) {
        return Err(mlua::Error::runtime(
            "plugin execution aborted: instruction/timeout limit exceeded",
        ));
    }
    result
}

fn with_ext_invocation_limits<R, F>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let prev_timeout = INVOCATION_TIMEOUT_MS.get();
    let prev_instr = INVOCATION_INSTRUCTION_LIMIT.get();
    INVOCATION_TIMEOUT_MS.set(PLUGIN_EXT_TIMEOUT_MS);
    INVOCATION_INSTRUCTION_LIMIT.set(PLUGIN_EXT_INSTRUCTION_LIMIT);
    let out = f();
    INVOCATION_TIMEOUT_MS.set(prev_timeout);
    INVOCATION_INSTRUCTION_LIMIT.set(prev_instr);
    out
}

fn invoke_lua_handler_two_args(
    lua: &Lua,
    handler: &Function,
    args: &Value,
    ctx: &Value,
    plugin_id: &str,
    kind: &str,
) -> Result<Value, String> {
    apply_invocation_guards(lua).map_err(|e| format!("guard setup failed: {e}"))?;
    let args_lua = json_to_lua(lua, args).map_err(|e| e.to_string())?;
    let ctx_lua = json_to_lua(lua, ctx).map_err(|e| e.to_string())?;
    let result = handler.call::<MultiValue>((args_lua, ctx_lua));
    clear_invocation_guards(lua);
    interpret_handler_result(lua, plugin_id, kind, result)
}

fn invoke_lua_handler_one_arg(
    lua: &Lua,
    handler: &Function,
    arg: &Value,
    plugin_id: &str,
    kind: &str,
) -> Result<Value, String> {
    apply_invocation_guards(lua).map_err(|e| format!("guard setup failed: {e}"))?;
    let arg_lua = json_to_lua(lua, arg).map_err(|e| e.to_string())?;
    let result = handler.call::<MultiValue>(arg_lua);
    clear_invocation_guards(lua);
    interpret_handler_result(lua, plugin_id, kind, result)
}

fn interpret_handler_result(
    lua: &Lua,
    plugin_id: &str,
    kind: &str,
    result: mlua::Result<MultiValue>,
) -> Result<Value, String> {
    let values = match result {
        Ok(v) => v,
        Err(e) => {
            return Err(format!("{kind} error in plugin '{plugin_id}': {e}"));
        }
    };
    let mut iter = values.into_iter();
    let first = iter.next().unwrap_or(LuaValue::Nil);
    match first {
        LuaValue::Nil => {
            let err = match iter.next() {
                Some(LuaValue::String(s)) => s.to_string_lossy(),
                Some(other) => match lua_to_json_full(lua, other) {
                    Ok(Value::String(s)) => s,
                    Ok(v) => v.to_string(),
                    Err(_) => "plugin handler returned nil".into(),
                },
                None => "plugin handler returned nil".into(),
            };
            Err(err)
        }
        other => lua_to_json_full(lua, other).map_err(|e| e.to_string()),
    }
}

fn interpret_http_handler_result(body: Value) -> PluginHttpResponse {
    match body {
        Value::Object(mut map) => {
            let status = map
                .remove("status")
                .and_then(|v| v.as_u64())
                .unwrap_or(200)
                .min(999) as u16;
            let headers = match map.remove("headers") {
                Some(Value::Object(h)) => h
                    .into_iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                    .collect(),
                _ => HashMap::new(),
            };
            let (body, is_json) = match map.remove("body") {
                Some(Value::String(s)) => (Value::String(s), false),
                Some(other) => (other, true),
                None => {
                    // Treat remaining object fields as body if no explicit body key,
                    // otherwise empty object.
                    if map.is_empty() {
                        (Value::Object(serde_json::Map::new()), true)
                    } else {
                        (Value::Object(map), true)
                    }
                }
            };
            PluginHttpResponse {
                status,
                body,
                headers,
                is_json,
            }
        }
        Value::String(s) => PluginHttpResponse {
            status: 200,
            body: Value::String(s),
            headers: HashMap::new(),
            is_json: false,
        },
        other => PluginHttpResponse {
            status: 200,
            body: other,
            headers: HashMap::new(),
            is_json: true,
        },
    }
}

pub(crate) fn normalize_plugin_route_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Ok("/".into());
    }
    let with_slash = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    if with_slash.contains("..") || with_slash.contains('\\') {
        return Err("invalid plugin route path".into());
    }
    Ok(with_slash)
}

pub(crate) fn is_builtin_mcp_tool(name: &str) -> bool {
    BUILTIN_MCP_TOOL_NAMES.contains(&name)
}

pub(crate) fn push_plugin_error(
    errors: &mut VecDeque<PluginErrorEntry>,
    context: &str,
    message: &str,
) {
    if errors.len() >= MAX_RECENT_ERRORS {
        errors.pop_front();
    }
    errors.push_back(PluginErrorEntry {
        timestamp: chrono::Utc::now().to_rfc3339(),
        context: context.to_string(),
        message: message.to_string(),
    });
}

fn plugin_to_meta(p: &LoadedPlugin) -> PluginMeta {
    let mut hooks: Vec<String> = p.hooks.keys().cloned().collect();
    hooks.sort();

    let mut mcp_tools: Vec<PluginMcpToolMeta> = p
        .mcp_tools
        .values()
        .map(|t| PluginMcpToolMeta {
            name: t.spec.name.clone(),
            description: t.spec.description.clone(),
        })
        .collect();
    mcp_tools.sort_by(|a, b| a.name.cmp(&b.name));

    let mut routes: Vec<PluginRouteMeta> = p
        .http_routes
        .iter()
        .map(|r| PluginRouteMeta {
            method: r.method.clone(),
            path: r.path.clone(),
            full_path: format!("/api/plugins/{}/{}", p.id, r.path.trim_start_matches('/')),
        })
        .collect();
    routes.sort_by(|a, b| (&a.method, &a.path).cmp(&(&b.method, &b.path)));

    // Normalize root route full_path (avoid trailing slash duplication).
    for route in &mut routes {
        if route.path == "/" {
            route.full_path = format!("/api/plugins/{}", p.id);
        }
    }

    PluginMeta {
        name: p.id.clone(),
        path: p.filename.clone(),
        status: if p.load_error.is_some() {
            "error".into()
        } else {
            "loaded".into()
        },
        hooks,
        mcp_tools,
        routes,
        load_error: p.load_error.clone(),
        recent_errors: p.recent_errors.iter().cloned().collect(),
    }
}

/// Parse `EXISTAN_PLUGIN_HTTP_ALLOWLIST` into host entries (empty = disabled).
pub fn http_allowlist_from_env() -> Vec<String> {
    match std::env::var("EXISTAN_PLUGIN_HTTP_ALLOWLIST") {
        Ok(v) if !v.trim().is_empty() => v
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

/// Full `GET /api/plugins` payload.
pub fn plugins_status_json(engine: &PluginEngine) -> Value {
    let dir = engine.plugins_dir_display();
    json!({
        "plugins_dir": dir,
        "http_allowlist": http_allowlist_from_env(),
        "plugins": engine.metadata(),
    })
}

pub(crate) fn json_to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    lua.to_value(value)
}

const LUA_JSON_MAX_DEPTH: usize = 64;
const LUA_JSON_MAX_NODES: usize = 10_000;

pub(crate) fn lua_to_json_full(lua: &Lua, value: LuaValue) -> mlua::Result<Value> {
    // M14: bound recursion/nodes so deeply nested tables cannot stack-overflow.
    // Keep mlua's serde path so `existan.array` empty tables stay `[]`.
    fn check_bounds(value: &LuaValue, depth: usize, nodes: &mut usize) -> mlua::Result<()> {
        if depth > LUA_JSON_MAX_DEPTH {
            return Err(mlua::Error::runtime(
                "Lua value exceeds maximum nesting depth (64)",
            ));
        }
        *nodes += 1;
        if *nodes > LUA_JSON_MAX_NODES {
            return Err(mlua::Error::runtime(
                "Lua value exceeds maximum node count (10000)",
            ));
        }
        if let LuaValue::Table(t) = value {
            for pair in t.clone().pairs::<LuaValue, LuaValue>() {
                let (_k, v) = pair?;
                check_bounds(&v, depth + 1, nodes)?;
            }
        }
        Ok(())
    }
    let mut nodes = 0usize;
    check_bounds(&value, 0, &mut nodes)?;
    lua.from_value(value)
}

fn lua_to_json_simple(value: &LuaValue) -> mlua::Result<Value> {
    match value {
        LuaValue::Nil => Ok(Value::Null),
        LuaValue::Boolean(b) => Ok(Value::Bool(*b)),
        LuaValue::Integer(i) => Ok(json!(*i)),
        LuaValue::Number(n) => Ok(json!(*n)),
        LuaValue::String(s) => Ok(Value::String(s.to_string_lossy())),
        other => Ok(json!(format!("{other:?}"))),
    }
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

fn lock_shared_db(db: &SharedDb) -> Result<std::sync::MutexGuard<'_, Db>, DbError> {
    db.lock()
        .map_err(|_| DbError::BadRequest("Database lock poisoned.".into()))
}

/// Build create-gate context under the DB lock, then run Lua gates with the lock
/// released so plugins can safely call `existan.cards.*` / `projects.*`.
pub fn check_before_card_create(
    engine: &SharedPluginEngine,
    db: &SharedDb,
    actor: &crate::models::RequestActor,
    body: &CardWriteBody,
) -> Result<(), DbError> {
    let ctx = {
        let db = lock_shared_db(db)?;
        let (project, to_column) = resolve_create_column(&db, body)?;
        build_create_ctx(&db, actor, &project, body, &to_column)
    };
    with_plugins(engine, |plugins| {
        plugins
            .run_gates(EVENT_BEFORE_CARD_CREATE, &ctx)
            .map_err(reject_to_db_error)
    })
}

/// Build move-gate context under the DB lock, then run Lua gates unlocked.
pub fn check_before_card_move(
    engine: &SharedPluginEngine,
    db: &SharedDb,
    actor: &crate::models::RequestActor,
    card_id: i64,
    body: &CardWriteBody,
) -> Result<(), DbError> {
    let ctx = {
        let db = lock_shared_db(db)?;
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
            return Ok(());
        };

        if to_column.id == from_column.id {
            return Ok(());
        }

        build_move_ctx(&db, actor, &project, &existing, &from_column, &to_column)
    };
    with_plugins(engine, |plugins| {
        plugins
            .run_gates(EVENT_BEFORE_CARD_MOVE, &ctx)
            .map_err(reject_to_db_error)
    })
}

/// Build claim-gate context under the DB lock, then run Lua gates unlocked.
pub fn check_before_card_claim(
    engine: &SharedPluginEngine,
    db: &SharedDb,
    actor: &crate::models::RequestActor,
    card: &crate::models::Card,
) -> Result<(), DbError> {
    let ctx = {
        let db = lock_shared_db(db)?;
        let project_id = card
            .project_id
            .ok_or_else(|| DbError::BadRequest("Card has no project.".into()))?;
        let project = db.get_project(project_id)?;
        let col_id = card
            .column_id
            .as_deref()
            .ok_or_else(|| DbError::BadRequest("Card has no column.".into()))?;
        let column = db.get_column(col_id)?;
        build_claim_ctx(&db, actor, &project, card, &column)
    };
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
        Ok(v) => lua_to_json_simple(&v).map_err(|e| e.to_string()),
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
        let engine = PluginEngine::load_from_dir_no_db(&dir);
        assert_eq!(engine.loaded_ok_count(), 0);
        assert!(engine.metadata().is_empty());
    }

    #[test]
    fn empty_dir_loads_cleanly() {
        let dir = tempdir().unwrap();
        let engine = PluginEngine::load_from_dir_no_db(dir.path());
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
        let engine = PluginEngine::load_from_dir_no_db(dir.path());
        let meta = engine.metadata();
        assert_eq!(meta.len(), 2);
        assert!(meta[0].load_error.is_some());
        assert!(meta[1].load_error.is_none());
        assert_eq!(engine.loaded_ok_count(), 1);
    }

    #[test]
    fn sandbox_hides_io_and_os_execute() {
        let lua = create_sandbox().unwrap();
        assert!(lua.load("return io == nil").eval::<bool>().unwrap());
        assert!(lua.load("return os.execute == nil").eval::<bool>().unwrap());
        assert!(lua.load("return loadfile == nil").eval::<bool>().unwrap());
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
    fn lua_to_json_rejects_deep_nesting() {
        let lua = create_sandbox().unwrap();
        // Build a table nested deeper than LUA_JSON_MAX_DEPTH.
        let script = r#"
          local t = {}
          local cur = t
          for i = 1, 80 do
            local n = {}
            cur.child = n
            cur = n
          end
          return t
        "#;
        let val = lua.load(script).eval::<LuaValue>().unwrap();
        let err = lua_to_json_full(&lua, val).unwrap_err().to_string();
        assert!(
            err.contains("nesting depth") || err.contains("depth"),
            "unexpected: {err}"
        );
    }

    #[test]
    fn lua_to_json_empty_array_metatable() {
        let lua = create_sandbox().unwrap();
        let table = lua.create_table().unwrap();
        table.set_metatable(Some(lua.array_metatable())).unwrap();
        let json = lua_to_json_full(&lua, LuaValue::Table(table)).unwrap();
        assert!(json.is_array(), "expected [], got {json}");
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
        let engine = PluginEngine::load_from_dir_no_db(dir.path());
        let ctx = json!({ "event": "before_card_move" });
        let err = engine.run_gates(EVENT_BEFORE_CARD_MOVE, &ctx).unwrap_err();
        assert_eq!(err.reason, "WIP limit reached");
        assert_eq!(err.plugin, "gate");
    }
}
