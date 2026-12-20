//! Lua 5.4 plugin loader, flow gates, after-hooks, board API, and KV store.
//!
//! Plugins live under `EXISTAN_PLUGINS_DIR` (default `./plugins`).

mod api;
mod context;

pub use context::*;

use crate::console::emit_event;
use crate::db::{Db, DbError};
use crate::models::CardWriteBody;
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
/// Max nested after-hook depth (plugin mutations scheduling further after_*).
pub const MAX_AFTER_HOOK_DEPTH: u32 = 3;
/// Cap recent runtime errors retained per plugin.
pub const MAX_RECENT_ERRORS: usize = 32;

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
}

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
    pub recent_errors: Vec<String>,
}

struct LoadedPlugin {
    id: String,
    filename: String,
    lua: Lua,
    hooks: HashMap<String, Vec<Function>>,
    load_error: Option<String>,
    recent_errors: VecDeque<String>,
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

        out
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
                recent_errors: p.recent_errors.iter().cloned().collect(),
            })
            .collect()
    }

    pub fn loaded_ok_count(&self) -> usize {
        self.plugins
            .iter()
            .filter(|p| p.load_error.is_none())
            .count()
    }

    pub fn record_error(&mut self, plugin_id: &str, message: &str) {
        emit_event(
            "[PLUGIN]",
            format!("[{plugin_id}] [error] {message}"),
        );
        if let Some(p) = self.plugins.iter_mut().find(|p| p.id == plugin_id) {
            if p.recent_errors.len() >= MAX_RECENT_ERRORS {
                p.recent_errors.pop_front();
            }
            p.recent_errors.push_back(message.to_string());
        }
    }

    /// Run before_* gate handlers. First rejection short-circuits.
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

    /// Dispatch after_* handlers; errors are recorded and do not propagate.
    pub fn dispatch_after(&mut self, event: &str, ctx: &Value) {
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

    let source = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            return LoadedPlugin {
                id,
                filename,
                lua: blank_lua(),
                hooks: HashMap::new(),
                load_error: Some(format!("read error: {e}")),
                recent_errors: VecDeque::new(),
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
                recent_errors: VecDeque::new(),
            };
        }
    };

    let hooks: Arc<Mutex<HashMap<String, Vec<Function>>>> = Arc::new(Mutex::new(HashMap::new()));

    if let Err(e) = install_existan_api(&lua, &id, hooks.clone(), db, engine) {
        return LoadedPlugin {
            id,
            filename,
            lua,
            hooks: HashMap::new(),
            load_error: Some(format!("API install failed: {e}")),
            recent_errors: VecDeque::new(),
        };
    }

    if let Err(e) = apply_invocation_guards(&lua) {
        return LoadedPlugin {
            id,
            filename,
            lua,
            hooks: HashMap::new(),
            load_error: Some(format!("guard setup failed: {e}")),
            recent_errors: VecDeque::new(),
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
            recent_errors: VecDeque::new(),
        };
    }

    let registered = hooks.lock().map(|g| g.clone()).unwrap_or_default();
    LoadedPlugin {
        id,
        filename,
        lua,
        hooks: registered,
        load_error: None,
        recent_errors: VecDeque::new(),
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
    Ok(())
}

pub(crate) fn known_events() -> &'static [&'static str] {
    KNOWN_EVENTS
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

pub(crate) fn json_to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    lua.to_value(value)
}

pub(crate) fn lua_to_json_full(lua: &Lua, value: LuaValue) -> mlua::Result<Value> {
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

pub fn check_before_card_create(
    engine: &SharedPluginEngine,
    db: &Db,
    actor: &crate::models::RequestActor,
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
    actor: &crate::models::RequestActor,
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
    actor: &crate::models::RequestActor,
    card: &crate::models::Card,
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
