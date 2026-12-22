//! Plugin hook context builders.

use super::{
    EVENT_AFTER_CARD_CLAIM, EVENT_AFTER_CARD_CREATE, EVENT_AFTER_CARD_MOVE,
    EVENT_AFTER_CARD_RELEASE, EVENT_AFTER_COMMENT_CREATE, EVENT_BEFORE_CARD_CLAIM,
    EVENT_BEFORE_CARD_CREATE, EVENT_BEFORE_CARD_MOVE,
};
use crate::db::{Db, DbError};
use crate::models::{
    BoardColumn, Card, CardComment, CardWriteBody, Project, RequestActor, LOCAL_USER_EMAIL,
    LOCAL_USER_ID,
};
use serde_json::{json, Value};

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
        // Propagated so before_*/after_* hooks can rebind CALLER_PROJECT_SCOPE.
        "project_scope": actor.project_scope,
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

pub fn comment_context(comment: &CardComment) -> Value {
    json!({
        "id": comment.id,
        "card_id": comment.card_id,
        "body": comment.body,
        "author_id": comment.author_id,
        "author_type": comment.author_type,
        "author_name": comment.author_name,
        "created_at": comment.created_at,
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

pub fn resolve_create_column(
    db: &Db,
    body: &CardWriteBody,
) -> Result<(Project, BoardColumn), DbError> {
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

pub fn build_after_create_ctx(
    db: &Db,
    actor: &RequestActor,
    project: &Project,
    card: &Card,
    to_column: &BoardColumn,
) -> Value {
    json!({
        "event": EVENT_AFTER_CARD_CREATE,
        "actor": actor_context(db, actor),
        "project": project_context(project),
        "card": card_context(db, card),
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

pub fn build_after_move_ctx(
    db: &Db,
    actor: &RequestActor,
    project: &Project,
    card: &Card,
    from_column: &BoardColumn,
    to_column: &BoardColumn,
) -> Value {
    json!({
        "event": EVENT_AFTER_CARD_MOVE,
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

pub fn build_after_claim_ctx(
    db: &Db,
    actor: &RequestActor,
    project: &Project,
    card: &Card,
    column: &BoardColumn,
) -> Value {
    json!({
        "event": EVENT_AFTER_CARD_CLAIM,
        "actor": actor_context(db, actor),
        "project": project_context(project),
        "card": card_context(db, card),
        "column": column_context(db, column),
    })
}

pub fn build_after_release_ctx(
    db: &Db,
    actor: &RequestActor,
    project: &Project,
    card: &Card,
    column: &BoardColumn,
) -> Value {
    json!({
        "event": EVENT_AFTER_CARD_RELEASE,
        "actor": actor_context(db, actor),
        "project": project_context(project),
        "card": card_context(db, card),
        "column": column_context(db, column),
    })
}

pub fn build_after_comment_ctx(
    db: &Db,
    actor: &RequestActor,
    project: &Project,
    card: &Card,
    comment: &CardComment,
) -> Value {
    json!({
        "event": EVENT_AFTER_COMMENT_CREATE,
        "actor": actor_context(db, actor),
        "project": project_context(project),
        "card": card_context(db, card),
        "comment": comment_context(comment),
    })
}

/// System actor representing a plugin for attributed comments/mutations.
/// Privilege is capped to the caller's role (never escalate a viewer to member).
pub fn plugin_actor(plugin_id: &str) -> RequestActor {
    plugin_actor_for(plugin_id, "member")
}

pub fn plugin_actor_for(plugin_id: &str, caller_role: &str) -> RequestActor {
    let role = match caller_role {
        "admin" => "admin",
        "member" => "member",
        _ => "viewer",
    };
    RequestActor {
        actor_type: "agent".into(),
        id: format!("plugin:{plugin_id}"),
        name: format!("plugin:{plugin_id}"),
        role: role.into(),
        // Propagate caller's project allowlist so Lua board APIs cannot cross projects.
        project_scope: crate::plugins::current_caller_project_scope(),
    }
}
