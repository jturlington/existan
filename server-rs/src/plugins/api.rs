//! `existan.*` Lua API: log/on, cards, comments, projects, kv.

use super::context::{
    build_after_comment_ctx, build_after_move_ctx, card_context, column_context, plugin_actor,
    project_context,
};
use super::{
    json_to_lua, known_events, lua_to_json_full, schedule_after_from_mutation, SharedDb,
    SharedPluginEngine, EVENT_AFTER_CARD_MOVE, EVENT_AFTER_COMMENT_CREATE,
};
use crate::console::emit_event;
use crate::db::Db;
use crate::models::CardWriteBody;
use mlua::{Function, Lua, Table, Value as LuaValue};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub fn install_existan_api(
    lua: &Lua,
    plugin_id: &str,
    hooks: Arc<Mutex<HashMap<String, Vec<Function>>>>,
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
            let actor = plugin_actor(&plugin_id);
            let mut body = table_to_card_patch(lua, &patch)?;
            let card_json = with_db_lua(&db, |db| {
                if let Some(ref names) = body.tag_ids.clone() {
                    let existing = db.get_card(card_id).map_err(|e| e.to_string())?;
                    let project_id = existing
                        .project_id
                        .ok_or_else(|| "Card has no project.".to_string())?;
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
            let card_json = with_db_lua(&db, |db| {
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
            let card_json = with_db_lua(&db, |db| {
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
                let json_val = lua_to_json_full(lua, value)?;
                let card_json = with_db_lua(&db, |db| {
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
            let actor = plugin_actor(&plugin_id);
            let (card_json, after_ctx) = with_db_lua(&db, |db| {
                let existing = db.get_card(card_id).map_err(|e| e.to_string())?;
                let project_id = existing
                    .project_id
                    .ok_or_else(|| "Card has no project.".to_string())?;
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
            // Accept array of tag name strings — resolved later via tag_ids if UUIDs,
            // or we convert names by storing as temporary handling in update.
            // Prefer names: expand into tag_ids after lookup in update path.
            // For simplicity: if string looks like uuid use as id; else leave names
            // by using a custom path. Spec says tags cleanly — use names via add_tag style.
            let len = t.raw_len();
            if len > 0 {
                for i in 1..=len {
                    if let Ok(s) = t.get::<String>(i) {
                        tag_ids.push(s);
                    }
                }
                // Store names as tag_ids; patch_card expects ids. Resolve in dedicated branch:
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
    // existan.comments.add — also expose as cards helper? Spec: existan.comments.add
    let comments = lua.create_table()?;
    let plugin_id = plugin_id.to_string();
    let add = lua.create_function(move |lua, (card_id, body): (i64, String)| {
        let actor = plugin_actor(&plugin_id);
        let (comment_json, after_ctx) = with_db_lua(&db, |db| {
            let comment = db
                .create_comment_as(card_id, &body, &actor)
                .map_err(|e| e.to_string())?;
            let card = db.get_card(card_id).map_err(|e| e.to_string())?;
            let project_id = card
                .project_id
                .ok_or_else(|| "Card has no project.".to_string())?;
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
            let values = with_db_lua(&db, |db| {
                let projects = db.list_projects().map_err(|e| e.to_string())?;
                Ok(projects
                    .iter()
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
