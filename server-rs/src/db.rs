//! SQLite access: schema, seed, and board mutations.

use crate::auth::{
    generate_invite_code, generate_token, hash_password, hash_token, validate_password,
    validate_role, verify_password, SESSION_TTL_SECS,
};
use crate::custom_fields::{
    apply_metadata_create, apply_metadata_patch, metadata_to_text, options_to_json,
    parse_entity_type, parse_field_type, parse_metadata_text, parse_options_json, slugify_key,
    validate_key,
};
use crate::models::{
    parse_bool, Agent, AgentRow, AssignableActor, AuthUser, BoardColumn, Card, CardComment,
    CardDependency, CardSubtask, CardTag, CardTransition, CardWriteBody, CreateCustomFieldBody,
    CustomFieldDefinition, CustomFieldEntity, CustomFieldType, InviteRow, PatchCustomFieldBody,
    Project, ProjectTag, RequestActor, WebhookDelivery, AGENT_TOKEN_PREFIX, LOCAL_USER_EMAIL,
    LOCAL_USER_ID,
};
use serde_json::{json, Value};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::Path;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    /// Card claim lost a race; includes the winning holder's lease info.
    #[error("Card is already claimed")]
    ClaimConflict {
        claimed_by: Option<String>,
        claimed_by_label: Option<String>,
        lease_expires_at: Option<String>,
    },
    /// Lua plugin gate rejected the action (HTTP 422).
    #[error("{reason}")]
    PluginRejected { plugin: String, reason: String },
    #[error("{0}")]
    Unauthorized(String),
    #[error("{0}")]
    Forbidden(String),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

pub type DbResult<T> = Result<T, DbError>;

pub struct Db {
    pub(crate) conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> DbResult<Self> {
        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.configure()?;
        db.migrate()?;
        db.seed_if_empty()?;
        Ok(db)
    }

    pub fn open_in_memory() -> DbResult<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.configure()?;
        db.migrate()?;
        db.seed_if_empty()?;
        Ok(db)
    }

    /// Migrate schema without seeding the default General project (for importers).
    pub fn open_for_import(path: &Path) -> DbResult<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).ok();
            }
        }
        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.configure()?;
        db.migrate()?;
        db.seed_local_user()?;
        Ok(db)
    }

    pub(crate) fn configure(&self) -> DbResult<()> {
        self.conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             PRAGMA synchronous=NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        Ok(())
    }

    pub fn journal_mode(&self) -> DbResult<String> {
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        Ok(mode)
    }

    pub(crate) fn migrate(&self) -> DbResult<()> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS projects (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              name TEXT NOT NULL,
              created_at TEXT NOT NULL,
              key_prefix TEXT NOT NULL UNIQUE,
              next_seq INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS columns (
              id TEXT PRIMARY KEY,
              project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
              name TEXT NOT NULL,
              slug TEXT,
              position REAL NOT NULL,
              wip_limit INTEGER,
              stage_type TEXT NOT NULL CHECK (stage_type IN ('backlog', 'active', 'done')),
              created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS columns_project_position_idx
              ON columns (project_id, position);
            CREATE INDEX IF NOT EXISTS columns_project_slug_idx
              ON columns (project_id, slug);

            CREATE TABLE IF NOT EXISTS cards (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
              title TEXT NOT NULL,
              description TEXT NOT NULL DEFAULT '',
              status TEXT NOT NULL,
              created_at TEXT NOT NULL,
              column_id TEXT NOT NULL REFERENCES columns(id),
              position REAL NOT NULL DEFAULT 1000,
              display_key TEXT NOT NULL UNIQUE,
              work_type TEXT NOT NULL DEFAULT 'feature',
              class_of_service TEXT NOT NULL DEFAULT 'standard',
              estimate REAL,
              due_date TEXT,
              is_blocked INTEGER NOT NULL DEFAULT 0,
              blocker_reason TEXT,
              acceptance_criteria TEXT,
              entered_column_at TEXT NOT NULL,
              started_at TEXT,
              completed_at TEXT,
              updated_at TEXT NOT NULL,
              assignee_type TEXT,
              assignee_id TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_cards_project_col_pos
              ON cards (project_id, column_id, position);

            CREATE TABLE IF NOT EXISTS card_transitions (
              id TEXT PRIMARY KEY,
              card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
              from_column_id TEXT REFERENCES columns(id) ON DELETE SET NULL,
              to_column_id TEXT NOT NULL REFERENCES columns(id) ON DELETE CASCADE,
              moved_by_type TEXT NOT NULL,
              moved_by_id TEXT NOT NULL,
              moved_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_transitions_card_time
              ON card_transitions (card_id, moved_at);

            CREATE TABLE IF NOT EXISTS local_users (
              id TEXT PRIMARY KEY,
              email TEXT NOT NULL UNIQUE,
              display_name TEXT NOT NULL,
              role TEXT NOT NULL DEFAULT 'admin',
              created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS users (
              id TEXT PRIMARY KEY,
              email TEXT NOT NULL COLLATE NOCASE,
              display_name TEXT NOT NULL,
              password_hash TEXT,
              role TEXT NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
              is_active INTEGER NOT NULL DEFAULT 1,
              created_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS users_email_nocase_idx
              ON users (email COLLATE NOCASE);

            CREATE TABLE IF NOT EXISTS sessions (
              id TEXT PRIMARY KEY,
              user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
              token_hash TEXT NOT NULL UNIQUE,
              expires_at TEXT NOT NULL,
              created_at TEXT NOT NULL,
              last_seen_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS sessions_user_id_idx ON sessions (user_id);
            CREATE INDEX IF NOT EXISTS sessions_expires_at_idx ON sessions (expires_at);

            CREATE TABLE IF NOT EXISTS invites (
              id TEXT PRIMARY KEY,
              code_hash TEXT NOT NULL UNIQUE,
              email TEXT COLLATE NOCASE,
              role TEXT NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
              created_by TEXT,
              expires_at TEXT NOT NULL,
              used_by TEXT REFERENCES users(id) ON DELETE SET NULL,
              used_at TEXT,
              created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS invites_expires_at_idx ON invites (expires_at);

            CREATE TABLE IF NOT EXISTS tags (
              id TEXT PRIMARY KEY,
              project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
              name TEXT NOT NULL,
              color_hex TEXT NOT NULL,
              created_at TEXT NOT NULL,
              UNIQUE (project_id, name)
            );
            CREATE INDEX IF NOT EXISTS tags_project_id_idx ON tags (project_id);

            CREATE TABLE IF NOT EXISTS card_tags (
              card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
              tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
              PRIMARY KEY (card_id, tag_id)
            );
            CREATE INDEX IF NOT EXISTS card_tags_tag_id_idx ON card_tags (tag_id);

            CREATE TABLE IF NOT EXISTS card_subtasks (
              id TEXT PRIMARY KEY,
              card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
              title TEXT NOT NULL,
              is_done INTEGER NOT NULL DEFAULT 0,
              position REAL NOT NULL DEFAULT 1000,
              created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS card_subtasks_card_id_position_idx
              ON card_subtasks (card_id, position);

            CREATE TABLE IF NOT EXISTS card_comments (
              id TEXT PRIMARY KEY,
              card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
              author_type TEXT NOT NULL CHECK (author_type IN ('user', 'agent')),
              author_id TEXT NOT NULL,
              body TEXT NOT NULL,
              created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS card_comments_card_id_created_at_idx
              ON card_comments (card_id, created_at);

            CREATE TABLE IF NOT EXISTS card_dependencies (
              source_card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
              target_card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
              relation_type TEXT NOT NULL CHECK (relation_type IN ('blocks', 'parent_of', 'relates_to')),
              created_at TEXT NOT NULL,
              PRIMARY KEY (source_card_id, target_card_id, relation_type),
              CHECK (source_card_id <> target_card_id)
            );
            CREATE INDEX IF NOT EXISTS card_dependencies_target_card_id_idx
              ON card_dependencies (target_card_id);

            CREATE TABLE IF NOT EXISTS agents (
              id TEXT PRIMARY KEY,
              name TEXT NOT NULL,
              role TEXT NOT NULL CHECK (role IN ('admin', 'member')),
              token_prefix TEXT NOT NULL,
              token_hash TEXT NOT NULL UNIQUE,
              created_by TEXT,
              created_at TEXT NOT NULL,
              last_used_at TEXT,
              revoked_at TEXT,
              webhook_url TEXT,
              webhook_secret TEXT,
              webhook_events TEXT,
              webhook_project_ids TEXT
            );
            CREATE INDEX IF NOT EXISTS agents_active_idx
              ON agents (revoked_at, name);

            CREATE TABLE IF NOT EXISTS webhook_deliveries (
              id TEXT PRIMARY KEY,
              agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
              delivery_id TEXT NOT NULL,
              event TEXT NOT NULL,
              project_id INTEGER,
              card_id INTEGER,
              url TEXT NOT NULL,
              status_code INTEGER,
              ok INTEGER NOT NULL DEFAULT 0,
              attempts INTEGER NOT NULL DEFAULT 1,
              error TEXT,
              created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS webhook_deliveries_agent_created_idx
              ON webhook_deliveries (agent_id, created_at DESC);
            "#,
        )?;
        // Upgrade Step 1 DBs that predate assignee columns without recreating tables.
        self.ensure_column("cards", "assignee_type", "TEXT")?;
        self.ensure_column("cards", "assignee_id", "TEXT")?;
        // Upgrade Step 2 DBs that predate agent webhook filter columns.
        self.ensure_column("agents", "webhook_url", "TEXT")?;
        self.ensure_column("agents", "webhook_secret", "TEXT")?;
        self.ensure_column("agents", "webhook_events", "TEXT")?;
        self.ensure_column("agents", "webhook_project_ids", "TEXT")?;
        self.ensure_column("agents", "token_expires_at", "TEXT")?;
        self.ensure_column("agents", "token_project_ids", "TEXT")?;
        // Project archive + description + per-user sidebar preferences.
        self.ensure_column("projects", "archived_at", "TEXT")?;
        self.ensure_column("projects", "description", "TEXT NOT NULL DEFAULT ''")?;
        // Install-level custom field values stored as JSON text (no per-row JOINs).
        self.ensure_column("projects", "metadata", "TEXT NOT NULL DEFAULT '{}'")?;
        self.ensure_column("cards", "metadata", "TEXT NOT NULL DEFAULT '{}'")?;
        // Atomic card claim / lease columns (idempotent on existing DBs).
        self.ensure_column("cards", "claimed_by", "TEXT")?;
        self.ensure_column("cards", "claimed_by_label", "TEXT")?;
        self.ensure_column("cards", "claimed_at", "TEXT")?;
        self.ensure_column("cards", "lease_expires_at", "TEXT")?;
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS cards_assignee_idx
               ON cards (project_id, assignee_type, assignee_id);
             CREATE INDEX IF NOT EXISTS idx_transitions_project_time
               ON card_transitions (moved_at);

             CREATE TABLE IF NOT EXISTS user_project_preferences (
               user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
               project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
               position INTEGER NOT NULL DEFAULT 0,
               hidden INTEGER NOT NULL DEFAULT 0,
               updated_at TEXT NOT NULL,
               PRIMARY KEY (user_id, project_id)
             );
             CREATE INDEX IF NOT EXISTS user_project_preferences_user_position_idx
               ON user_project_preferences (user_id, position);

             CREATE TABLE IF NOT EXISTS custom_field_definitions (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               entity_type TEXT NOT NULL CHECK (entity_type IN ('project', 'card')),
               key TEXT NOT NULL,
               label TEXT NOT NULL,
               field_type TEXT NOT NULL CHECK (field_type IN ('text', 'url', 'number', 'boolean', 'select')),
               options_json TEXT NOT NULL DEFAULT '[]',
               required INTEGER NOT NULL DEFAULT 0,
               show_on_card INTEGER NOT NULL DEFAULT 0,
               position INTEGER NOT NULL DEFAULT 0,
               archived_at TEXT,
               created_at TEXT NOT NULL,
               UNIQUE (entity_type, key)
             );
             CREATE INDEX IF NOT EXISTS custom_field_definitions_entity_position_idx
               ON custom_field_definitions (entity_type, position, id);

             CREATE TABLE IF NOT EXISTS plugin_kv (
               plugin_name TEXT NOT NULL,
               key TEXT NOT NULL,
               value TEXT NOT NULL,
               updated_at TEXT NOT NULL,
               PRIMARY KEY (plugin_name, key)
             );
             CREATE INDEX IF NOT EXISTS plugin_kv_plugin_prefix_idx
               ON plugin_kv (plugin_name, key);",
        )?;
        self.migrate_local_users_into_users()?;
        self.seed_local_user()?;
        Ok(())
    }

    /// Copy legacy `local_users` rows into `users` (idempotent).
    fn migrate_local_users_into_users(&self) -> DbResult<()> {
        let has_local: bool = self
            .conn
            .prepare(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='local_users'",
            )?
            .exists([])?;
        if !has_local {
            return Ok(());
        }
        let now = Self::now();
        self.conn.execute(
            "INSERT OR IGNORE INTO users
               (id, email, display_name, password_hash, role, is_active, created_at, updated_at)
             SELECT id, email, display_name, NULL,
                    CASE WHEN role IN ('admin','member','viewer') THEN role ELSE 'admin' END,
                    1, created_at, ?1
             FROM local_users",
            params![now],
        )?;
        Ok(())
    }

    /// Idempotent ALTER TABLE ADD COLUMN for existing SQLite files.
    fn ensure_column(&self, table: &str, column: &str, decl: &str) -> DbResult<()> {
        let mut stmt = self
            .conn
            .prepare(&format!("PRAGMA table_info({table})"))?;
        let names = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?;
        if names.iter().any(|n| n == column) {
            return Ok(());
        }
        self.conn
            .execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"), [])?;
        Ok(())
    }

    pub(crate)     fn seed_local_user(&self) -> DbResult<()> {
        let now = Self::now();
        // Keep legacy table populated for older tooling / imports.
        let _ = self.conn.execute(
            "INSERT INTO local_users (id, email, display_name, role, created_at)
             VALUES (?1, ?2, ?3, 'admin', ?4)
             ON CONFLICT(id) DO UPDATE SET
               email = excluded.email,
               display_name = excluded.display_name,
               role = excluded.role",
            params![LOCAL_USER_ID, LOCAL_USER_EMAIL, LOCAL_USER_EMAIL, now],
        );
        self.conn.execute(
            "INSERT INTO users
               (id, email, display_name, password_hash, role, is_active, created_at, updated_at)
             VALUES (?1, ?2, ?3, NULL, 'admin', 1, ?4, ?4)
             ON CONFLICT(id) DO UPDATE SET
               email = excluded.email,
               display_name = excluded.display_name,
               role = CASE
                 WHEN users.password_hash IS NULL OR users.password_hash = ''
                 THEN excluded.role ELSE users.role END,
               is_active = 1,
               updated_at = excluded.updated_at",
            params![LOCAL_USER_ID, LOCAL_USER_EMAIL, LOCAL_USER_EMAIL, now],
        )?;
        Ok(())
    }

    fn seed_if_empty(&self) -> DbResult<()> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))?;
        if count == 0 {
            self.create_project_inner("General", Some("GEN"), None, None)?;
        }
        self.seed_local_user()?;
        Ok(())
    }

    pub(crate) fn now() -> String {
        Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    fn alnum_upper(text: &str) -> String {
        text.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase())
            .collect()
    }

    fn derive_key_prefix(name: &str) -> String {
        if name.trim() == "General" {
            return "GEN".to_string();
        }
        let cleaned = Self::alnum_upper(name);
        if cleaned.len() >= 2 {
            return cleaned.chars().take(8).collect();
        }
        let mut initials = String::new();
        for word in name.split_whitespace() {
            let w = Self::alnum_upper(word);
            if let Some(ch) = w.chars().next() {
                initials.push(ch);
            }
            if initials.len() >= 8 {
                break;
            }
        }
        if initials.len() >= 2 {
            initials.chars().take(8).collect()
        } else if initials.len() == 1 {
            format!("{initials}X")
        } else {
            "PRJ".to_string()
        }
    }

    fn unique_key_prefix(&self, candidate: &str, exclude_id: Option<i64>) -> DbResult<String> {
        let mut base = Self::alnum_upper(candidate);
        if base.len() < 2 {
            base = "PRJ".to_string();
        }
        base = base.chars().take(8).collect();
        let mut candidate = base.clone();
        let mut n = 2u32;
        loop {
            let exists: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE key_prefix = ?1 AND (?2 IS NULL OR id != ?2))",
                params![candidate, exclude_id],
                |r| r.get(0),
            )?;
            if !exists {
                return Ok(candidate);
            }
            let suffix = n.to_string();
            let keep = (8usize.saturating_sub(suffix.len())).max(2);
            candidate = format!("{}{}", base.chars().take(keep).collect::<String>(), suffix);
            n += 1;
            if n > 9999 {
                return Err(DbError::Conflict(
                    "Could not allocate a unique key_prefix".into(),
                ));
            }
        }
    }

    fn normalize_key_prefix(raw: Option<&str>) -> DbResult<Option<String>> {
        let Some(value) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let cleaned = Self::alnum_upper(value);
        if cleaned.len() < 2 || cleaned.len() > 8 {
            return Err(DbError::BadRequest(
                "key_prefix must be 2-8 alphanumeric characters.".into(),
            ));
        }
        Ok(Some(cleaned))
    }

    fn seed_default_columns(&self, project_id: i64) -> DbResult<()> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM columns WHERE project_id = ?1",
            params![project_id],
            |r| r.get(0),
        )?;
        if count > 0 {
            return Ok(());
        }
        let now = Self::now();
        let defaults = [
            ("To Do", Some("todo"), 1000.0, "backlog"),
            ("In Progress", Some("in_progress"), 2000.0, "active"),
            ("Done", Some("done"), 3000.0, "done"),
        ];
        for (name, slug, position, stage) in defaults {
            self.conn.execute(
                "INSERT INTO columns (id, project_id, name, slug, position, wip_limit, stage_type, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7)",
                params![
                    Uuid::new_v4().to_string(),
                    project_id,
                    name,
                    slug,
                    position,
                    stage,
                    now
                ],
            )?;
        }
        Ok(())
    }

    fn map_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
        let id: i64 = row.get(0)?;
        let archived_at_raw: Option<String> = row.get(6)?;
        let archived = archived_at_raw
            .as_ref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let metadata_raw: String = row
            .get::<_, Option<String>>(7)?
            .unwrap_or_else(|| "{}".into());
        let hidden_i: i64 = row.get(8)?;
        let position: i64 = row.get(9)?;
        let description: String = row
            .get::<_, Option<String>>(5)?
            .unwrap_or_default();
        Ok(Project {
            id,
            name: row.get(1)?,
            created_at: row.get(2)?,
            key_prefix: row.get(3)?,
            next_seq: row.get(4)?,
            description,
            archived_at: if archived { archived_at_raw } else { None },
            archived,
            hidden: hidden_i != 0,
            position,
            metadata: parse_metadata_text(&metadata_raw),
        })
    }

    const PROJECT_SELECT: &'static str =
        "id, name, created_at, key_prefix, next_seq, description, archived_at, metadata";

    fn map_column(row: &rusqlite::Row<'_>) -> rusqlite::Result<BoardColumn> {
        Ok(BoardColumn {
            id: row.get(0)?,
            project_id: row.get(1)?,
            name: row.get(2)?,
            slug: row.get(3)?,
            position: row.get(4)?,
            wip_limit: row.get(5)?,
            stage_type: row.get(6)?,
            created_at: row.get(7)?,
        })
    }

    fn map_card(row: &rusqlite::Row<'_>) -> rusqlite::Result<Card> {
        let is_blocked: i64 = row.get(12)?;
        let metadata_raw: String = row
            .get::<_, Option<String>>(22)?
            .unwrap_or_else(|| "{}".into());
        Ok(Card {
            id: row.get(0)?,
            project_id: row.get(1)?,
            title: row.get(2)?,
            description: row.get(3)?,
            status: row.get(4)?,
            created_at: row.get(5)?,
            column_id: row.get(6)?,
            position: row.get(7)?,
            display_key: row.get(8)?,
            work_type: row.get(9)?,
            class_of_service: row.get(10)?,
            estimate: row.get(11)?,
            due_date: row.get(13)?,
            is_blocked: Some(is_blocked != 0),
            blocker_reason: row.get(14)?,
            acceptance_criteria: row.get(15)?,
            entered_column_at: row.get(16)?,
            started_at: row.get(17)?,
            completed_at: row.get(18)?,
            updated_at: row.get(19)?,
            assignee_type: row.get(20)?,
            assignee_id: row.get(21)?,
            assignee_name: None,
            tags: vec![],
            subtask_done_count: Some(0),
            subtask_total_count: Some(0),
            comment_count: Some(0),
            stage_type: None,
            metadata: parse_metadata_text(&metadata_raw),
            claimed_by: row.get(23)?,
            claimed_by_label: row.get(24)?,
            claimed_at: row.get(25)?,
            lease_expires_at: row.get(26)?,
            is_claimed: false,
        })
    }

    const CARD_SELECT: &'static str = "id, project_id, title, description, status, created_at,
        column_id, position, display_key, work_type, class_of_service, estimate, is_blocked,
        due_date, blocker_reason, acceptance_criteria, entered_column_at, started_at,
        completed_at, updated_at, assignee_type, assignee_id, metadata,
        claimed_by, claimed_by_label, claimed_at, lease_expires_at";

    /// Lease is active when a holder is set and expiry is strictly after `now`.
    pub fn is_lease_active(
        claimed_by: &Option<String>,
        lease_expires_at: &Option<String>,
        now: &str,
    ) -> bool {
        let holder = claimed_by
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let expires = lease_expires_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match (holder, expires) {
            (Some(_), Some(exp)) => exp > now,
            _ => false,
        }
    }

    pub fn list_projects(&self) -> DbResult<Vec<Project>> {
        self.list_projects_for_user(None)
    }

    /// List projects ordered by the user's saved position (fallback: project id).
    pub fn list_projects_for_user(&self, user_id: Option<&str>) -> DbResult<Vec<Project>> {
        if let Some(uid) = user_id {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT p.{cols},
                        COALESCE(upp.hidden, 0) AS hidden,
                        COALESCE(upp.position, p.id) AS sort_pos
                 FROM projects p
                 LEFT JOIN user_project_preferences upp
                   ON upp.project_id = p.id AND upp.user_id = ?1
                 ORDER BY
                   CASE WHEN upp.position IS NULL THEN 1 ELSE 0 END ASC,
                   upp.position ASC,
                   p.id ASC",
                cols = Self::PROJECT_SELECT
            ))?;
            let rows = stmt.query_map(params![uid], Self::map_project)?;
            return rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from);
        }
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {cols}, 0 AS hidden, id AS sort_pos
             FROM projects
             ORDER BY id ASC",
            cols = Self::PROJECT_SELECT
        ))?;
        let rows = stmt.query_map([], Self::map_project)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    pub fn get_project(&self, id: i64) -> DbResult<Project> {
        self.get_project_for_user(id, None)
    }

    pub fn get_project_for_user(&self, id: i64, user_id: Option<&str>) -> DbResult<Project> {
        if let Some(uid) = user_id {
            return self
                .conn
                .query_row(
                    &format!(
                        "SELECT p.{cols},
                                COALESCE(upp.hidden, 0) AS hidden,
                                COALESCE(upp.position, p.id) AS sort_pos
                         FROM projects p
                         LEFT JOIN user_project_preferences upp
                           ON upp.project_id = p.id AND upp.user_id = ?2
                         WHERE p.id = ?1",
                        cols = Self::PROJECT_SELECT
                    ),
                    params![id, uid],
                    Self::map_project,
                )
                .optional()?
                .ok_or_else(|| DbError::NotFound("Project not found.".into()));
        }
        self.conn
            .query_row(
                &format!(
                    "SELECT {cols}, 0 AS hidden, id AS sort_pos
                     FROM projects WHERE id = ?1",
                    cols = Self::PROJECT_SELECT
                ),
                params![id],
                Self::map_project,
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Project not found.".into()))
    }

    fn create_project_inner(
        &self,
        name: &str,
        key_prefix: Option<&str>,
        description: Option<&str>,
        metadata: Option<&Value>,
    ) -> DbResult<Project> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::BadRequest("Name is required.".into()));
        }
        let prefix = match Self::normalize_key_prefix(key_prefix)? {
            Some(p) => self.unique_key_prefix(&p, None)?,
            None => {
                let derived = Self::derive_key_prefix(trimmed);
                self.unique_key_prefix(&derived, None)?
            }
        };
        let defs = self.list_custom_fields(Some(CustomFieldEntity::Project), false)?;
        let meta = apply_metadata_create(CustomFieldEntity::Project, &defs, metadata)?;
        let meta_text = metadata_to_text(&meta);
        let desc = description.unwrap_or("").to_string();
        let now = Self::now();
        self.conn.execute(
            "INSERT INTO projects (name, created_at, key_prefix, next_seq, description, metadata)
             VALUES (?1, ?2, ?3, 1, ?4, ?5)",
            params![trimmed, now, prefix, desc, meta_text],
        )?;
        let id = self.conn.last_insert_rowid();
        self.seed_default_columns(id)?;
        self.get_project(id)
    }

    pub fn create_project(&self, name: &str, key_prefix: Option<&str>) -> DbResult<Project> {
        self.create_project_inner(name, key_prefix, None, None)
    }

    pub fn create_project_with_meta(
        &self,
        name: &str,
        key_prefix: Option<&str>,
        description: Option<&str>,
        metadata: Option<&Value>,
    ) -> DbResult<Project> {
        self.create_project_inner(name, key_prefix, description, metadata)
    }

    pub fn patch_project(
        &self,
        id: i64,
        name: Option<&str>,
        key_prefix: Option<&str>,
        description: Option<&str>,
        archived: Option<bool>,
        metadata: Option<&Value>,
    ) -> DbResult<Project> {
        let existing = self.get_project(id)?;
        let next_name = match name {
            Some(n) => {
                let t = n.trim();
                if t.is_empty() {
                    return Err(DbError::BadRequest("Name cannot be blank.".into()));
                }
                t.to_string()
            }
            None => existing.name.clone(),
        };
        let next_prefix = match Self::normalize_key_prefix(key_prefix)? {
            Some(p) => self.unique_key_prefix(&p, Some(id))?,
            None if name.is_some() && key_prefix.is_none() => existing
                .key_prefix
                .clone()
                .unwrap_or_else(|| Self::derive_key_prefix(&next_name)),
            None => existing
                .key_prefix
                .clone()
                .unwrap_or_else(|| Self::derive_key_prefix(&next_name)),
        };
        let next_description = match description {
            Some(d) => d.to_string(),
            None => existing.description.clone(),
        };
        let next_archived_at = match archived {
            Some(true) => Some(existing.archived_at.clone().unwrap_or_else(Self::now)),
            Some(false) => None,
            None => existing.archived_at.clone(),
        };
        let defs = self.list_custom_fields(Some(CustomFieldEntity::Project), false)?;
        let next_metadata = match apply_metadata_patch(
            CustomFieldEntity::Project,
            &defs,
            &existing.metadata,
            metadata,
        )? {
            Some(v) => v,
            None => existing.metadata.clone(),
        };
        let meta_text = metadata_to_text(&next_metadata);
        self.conn.execute(
            "UPDATE projects
             SET name = ?1, key_prefix = ?2, description = ?3, archived_at = ?4, metadata = ?5
             WHERE id = ?6",
            params![
                next_name,
                next_prefix,
                next_description,
                next_archived_at,
                meta_text,
                id
            ],
        )?;
        self.get_project(id)
    }

    pub fn delete_project(&self, id: i64) -> DbResult<()> {
        let n = self
            .conn
            .execute("DELETE FROM projects WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(DbError::NotFound("Project not found.".into()));
        }
        Ok(())
    }

    /// Persist display order for the given user. Missing projects are ignored.
    pub fn set_project_order(&self, user_id: &str, project_ids: &[i64]) -> DbResult<Vec<Project>> {
        self.get_user(user_id)?;
        let now = Self::now();
        let tx = self.conn.unchecked_transaction()?;
        for (idx, project_id) in project_ids.iter().enumerate() {
            let exists: bool = tx
                .query_row(
                    "SELECT 1 FROM projects WHERE id = ?1",
                    params![project_id],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if !exists {
                continue;
            }
            tx.execute(
                "INSERT INTO user_project_preferences (user_id, project_id, position, hidden, updated_at)
                 VALUES (?1, ?2, ?3, 0, ?4)
                 ON CONFLICT(user_id, project_id) DO UPDATE SET
                   position = excluded.position,
                   updated_at = excluded.updated_at",
                params![user_id, project_id, idx as i64, now],
            )?;
        }
        tx.commit()?;
        self.list_projects_for_user(Some(user_id))
    }

    /// Toggle per-user hidden flag (creates preference row if needed).
    pub fn set_project_hidden(
        &self,
        user_id: &str,
        project_id: i64,
        hidden: bool,
    ) -> DbResult<Project> {
        self.get_user(user_id)?;
        let _ = self.get_project(project_id)?;
        let now = Self::now();
        let hidden_i: i64 = if hidden { 1 } else { 0 };
        // Preserve existing position when present; otherwise append after max.
        let position: i64 = self
            .conn
            .query_row(
                "SELECT position FROM user_project_preferences
                 WHERE user_id = ?1 AND project_id = ?2",
                params![user_id, project_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| {
                self.conn
                    .query_row(
                        "SELECT COALESCE(MAX(position), -1) + 1
                         FROM user_project_preferences WHERE user_id = ?1",
                        params![user_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(project_id)
            });
        self.conn.execute(
            "INSERT INTO user_project_preferences (user_id, project_id, position, hidden, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id, project_id) DO UPDATE SET
               hidden = excluded.hidden,
               updated_at = excluded.updated_at",
            params![user_id, project_id, position, hidden_i, now],
        )?;
        self.get_project_for_user(project_id, Some(user_id))
    }

    pub fn list_columns(&self, project_id: i64) -> DbResult<Vec<BoardColumn>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, name, slug, position, wip_limit, stage_type, created_at
             FROM columns WHERE project_id = ?1
             ORDER BY position ASC, created_at ASC",
        )?;
        let rows = stmt.query_map(params![project_id], Self::map_column)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    pub fn get_column(&self, id: &str) -> DbResult<BoardColumn> {
        self.conn
            .query_row(
                "SELECT id, project_id, name, slug, position, wip_limit, stage_type, created_at
                 FROM columns WHERE id = ?1",
                params![id],
                Self::map_column,
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Column not found.".into()))
    }

    pub fn create_column(
        &self,
        project_id: i64,
        name: &str,
        stage_type: &str,
        slug: Option<&str>,
        position: Option<f64>,
        wip_limit: Option<i64>,
    ) -> DbResult<BoardColumn> {
        let _ = self.get_project(project_id)?;
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::BadRequest("Name is required.".into()));
        }
        if !matches!(stage_type, "backlog" | "active" | "done") {
            return Err(DbError::BadRequest(
                "stage_type must be backlog, active, or done.".into(),
            ));
        }
        if let Some(w) = wip_limit {
            if w <= 0 {
                return Err(DbError::BadRequest(
                    "wip_limit must be a positive integer.".into(),
                ));
            }
        }
        let pos = match position {
            Some(p) => p,
            None => {
                let max: f64 = self.conn.query_row(
                    "SELECT COALESCE(MAX(position), 0) FROM columns WHERE project_id = ?1",
                    params![project_id],
                    |r| r.get(0),
                )?;
                max + 1000.0
            }
        };
        let id = Uuid::new_v4().to_string();
        let now = Self::now();
        let slug_val = slug.map(str::trim).filter(|s| !s.is_empty());
        self.conn.execute(
            "INSERT INTO columns (id, project_id, name, slug, position, wip_limit, stage_type, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, project_id, trimmed, slug_val, pos, wip_limit, stage_type, now],
        )?;
        self.get_column(&id)
    }

    pub fn patch_column(
        &self,
        id: &str,
        name: Option<&str>,
        stage_type: Option<&str>,
        slug: Option<&str>,
        position: Option<f64>,
        wip_limit: Option<Option<i64>>,
    ) -> DbResult<BoardColumn> {
        let existing = self.get_column(id)?;
        let next_name = match name {
            Some(n) => {
                let t = n.trim();
                if t.is_empty() {
                    return Err(DbError::BadRequest("Name cannot be blank.".into()));
                }
                t.to_string()
            }
            None => existing.name,
        };
        let next_stage = match stage_type {
            Some(s) => {
                if !matches!(s, "backlog" | "active" | "done") {
                    return Err(DbError::BadRequest(
                        "stage_type must be backlog, active, or done.".into(),
                    ));
                }
                s.to_string()
            }
            None => existing.stage_type,
        };
        let next_slug = match slug {
            Some(s) => {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                }
            }
            None => existing.slug,
        };
        let next_pos = position.unwrap_or(existing.position);
        let next_wip = match wip_limit {
            Some(Some(w)) if w <= 0 => {
                return Err(DbError::BadRequest(
                    "wip_limit must be a positive integer.".into(),
                ));
            }
            Some(v) => v,
            None => existing.wip_limit,
        };
        self.conn.execute(
            "UPDATE columns SET name = ?1, stage_type = ?2, slug = ?3, position = ?4, wip_limit = ?5
             WHERE id = ?6",
            params![next_name, next_stage, next_slug, next_pos, next_wip, id],
        )?;
        self.get_column(id)
    }

    pub fn reorder_columns(&self, project_id: i64, column_ids: &[String]) -> DbResult<Vec<BoardColumn>> {
        let existing = self.list_columns(project_id)?;
        if existing.is_empty() {
            return Err(DbError::BadRequest("Project has no columns.".into()));
        }
        if column_ids.len() != existing.len() {
            return Err(DbError::BadRequest(
                "column_ids must include every column exactly once.".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for id in column_ids {
            if !existing.iter().any(|c| &c.id == id) {
                return Err(DbError::BadRequest(
                    "column_ids contains an unknown column.".into(),
                ));
            }
            if !seen.insert(id) {
                return Err(DbError::BadRequest(
                    "column_ids contains duplicates.".into(),
                ));
            }
        }
        let tx = self.conn.unchecked_transaction()?;
        for (idx, id) in column_ids.iter().enumerate() {
            let pos = ((idx + 1) as f64) * 1000.0;
            tx.execute(
                "UPDATE columns SET position = ?1 WHERE id = ?2 AND project_id = ?3",
                params![pos, id, project_id],
            )?;
        }
        tx.commit()?;
        self.list_columns(project_id)
    }

    pub fn delete_column(&self, id: &str) -> DbResult<()> {
        let col = self.get_column(id)?;
        let col_count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM columns WHERE project_id = ?1",
            params![col.project_id],
            |r| r.get(0),
        )?;
        if col_count <= 1 {
            return Err(DbError::Conflict(
                "Cannot delete the last column in a project.".into(),
            ));
        }
        let card_count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM cards WHERE column_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        if card_count > 0 {
            return Err(DbError::Conflict(
                "Cannot delete a column that still has cards.".into(),
            ));
        }
        self.conn
            .execute("DELETE FROM columns WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn status_from_column(col: &BoardColumn) -> String {
        match col.slug.as_deref() {
            Some("todo") | Some("in_progress") | Some("done") => {
                return col.slug.clone().unwrap();
            }
            _ => {}
        }
        match col.stage_type.as_str() {
            "backlog" => "todo".into(),
            "active" => "in_progress".into(),
            _ => "done".into(),
        }
    }

    /// Number of cards currently sitting in a column.
    pub fn count_cards_in_column(&self, column_id: &str) -> DbResult<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM cards WHERE column_id = ?1",
            params![column_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    pub fn column_for_status(&self, project_id: i64, status: &str) -> DbResult<BoardColumn> {
        if let Some(col) = self
            .conn
            .query_row(
                "SELECT id, project_id, name, slug, position, wip_limit, stage_type, created_at
                 FROM columns WHERE project_id = ?1 AND slug = ?2
                 ORDER BY position ASC LIMIT 1",
                params![project_id, status],
                Self::map_column,
            )
            .optional()?
        {
            return Ok(col);
        }
        let stage = match status {
            "todo" => "backlog",
            "in_progress" => "active",
            "done" => "done",
            _ => {
                return Err(DbError::BadRequest("Invalid status.".into()));
            }
        };
        self.conn
            .query_row(
                "SELECT id, project_id, name, slug, position, wip_limit, stage_type, created_at
                 FROM columns WHERE project_id = ?1 AND stage_type = ?2
                 ORDER BY position ASC LIMIT 1",
                params![project_id, stage],
                Self::map_column,
            )
            .optional()?
            .ok_or_else(|| {
                DbError::BadRequest(format!("No column available for status {status}"))
            })
    }

    fn allocate_display_key(&self, project_id: i64) -> DbResult<String> {
        let updated = self.conn.execute(
            "UPDATE projects SET next_seq = next_seq + 1 WHERE id = ?1",
            params![project_id],
        )?;
        if updated == 0 {
            return Err(DbError::NotFound("Project not found.".into()));
        }
        let (prefix, seq): (String, i64) = self.conn.query_row(
            "SELECT key_prefix, next_seq - 1 FROM projects WHERE id = ?1",
            params![project_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(format!("{prefix}-{seq}"))
    }

    fn next_card_position(&self, column_id: &str) -> DbResult<f64> {
        let max: f64 = self.conn.query_row(
            "SELECT COALESCE(MAX(position), 0) FROM cards WHERE column_id = ?1",
            params![column_id],
            |r| r.get(0),
        )?;
        Ok(max + 1000.0)
    }

    fn log_transition(
        &self,
        card_id: i64,
        from_column_id: Option<&str>,
        to_column_id: &str,
        actor: &RequestActor,
    ) -> DbResult<()> {
        self.conn.execute(
            "INSERT INTO card_transitions
             (id, card_id, from_column_id, to_column_id, moved_by_type, moved_by_id, moved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                Uuid::new_v4().to_string(),
                card_id,
                from_column_id,
                to_column_id,
                actor.actor_type,
                actor.id,
                Self::now()
            ],
        )?;
        Ok(())
    }

    fn enrich_card(&self, mut card: Card) -> DbResult<Card> {
        if let Some(ref col_id) = card.column_id {
            if let Ok(col) = self.get_column(col_id) {
                card.stage_type = Some(col.stage_type);
            }
        }
        card.assignee_name = match (&card.assignee_type, &card.assignee_id) {
            (Some(atype), Some(aid)) => self.actor_display_name(atype, aid)?,
            _ => None,
        };
        card.tags = self.list_card_tags(card.id)?;
        let (done, total) = self.subtask_counts(card.id)?;
        card.subtask_done_count = Some(done);
        card.subtask_total_count = Some(total);
        card.comment_count = Some(self.comment_count(card.id)?);
        let now = Self::now();
        card.is_claimed = Self::is_lease_active(&card.claimed_by, &card.lease_expires_at, &now);
        Ok(card)
    }

    fn actor_display_name(&self, actor_type: &str, actor_id: &str) -> DbResult<Option<String>> {
        if let Some(plugin) = actor_id.strip_prefix("plugin:") {
            return Ok(Some(format!("plugin:{plugin}")));
        }
        if actor_type == "user" {
            let name: Option<String> = self
                .conn
                .query_row(
                    "SELECT display_name FROM users WHERE id = ?1",
                    params![actor_id],
                    |r| r.get(0),
                )
                .optional()?;
            return Ok(name);
        }
        if actor_type == "agent" {
            let name: Option<String> = self
                .conn
                .query_row(
                    "SELECT name FROM agents WHERE id = ?1 AND revoked_at IS NULL",
                    params![actor_id],
                    |r| r.get(0),
                )
                .optional()?;
            return Ok(name);
        }
        Ok(None)
    }

    fn list_card_tags(&self, card_id: i64) -> DbResult<Vec<CardTag>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.name, t.color_hex
             FROM card_tags ct
             JOIN tags t ON t.id = ct.tag_id
             WHERE ct.card_id = ?1
             ORDER BY t.name ASC",
        )?;
        let rows = stmt.query_map(params![card_id], |row| {
            Ok(CardTag {
                id: row.get(0)?,
                name: row.get(1)?,
                color_hex: row.get(2)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    fn subtask_counts(&self, card_id: i64) -> DbResult<(i64, i64)> {
        self.conn
            .query_row(
                "SELECT
                   COALESCE(SUM(CASE WHEN is_done != 0 THEN 1 ELSE 0 END), 0),
                   COUNT(*)
                 FROM card_subtasks WHERE card_id = ?1",
                params![card_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(DbError::from)
    }

    fn comment_count(&self, card_id: i64) -> DbResult<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM card_comments WHERE card_id = ?1",
                params![card_id],
                |r| r.get(0),
            )
            .map_err(DbError::from)
    }

    fn replace_card_tags(&self, card_id: i64, project_id: i64, tag_ids: &[String]) -> DbResult<()> {
        let mut seen = std::collections::HashSet::new();
        for tag_id in tag_ids {
            if !seen.insert(tag_id.clone()) {
                continue;
            }
            let tag = self.get_tag(tag_id)?;
            if tag.project_id != project_id {
                return Err(DbError::BadRequest(
                    "tag_ids must belong to the card project.".into(),
                ));
            }
        }
        self.conn
            .execute("DELETE FROM card_tags WHERE card_id = ?1", params![card_id])?;
        for tag_id in seen {
            self.conn.execute(
                "INSERT INTO card_tags (card_id, tag_id) VALUES (?1, ?2)",
                params![card_id, tag_id],
            )?;
        }
        Ok(())
    }

    /// Resolve a column by id, or by case-insensitive name within `project_id`.
    pub fn find_column_id_or_name(
        &self,
        project_id: i64,
        column_id_or_name: &str,
    ) -> DbResult<BoardColumn> {
        let raw = column_id_or_name.trim();
        if raw.is_empty() {
            return Err(DbError::BadRequest("column_id_or_name is required.".into()));
        }
        if let Ok(col) = self.get_column(raw) {
            if col.project_id != project_id {
                return Err(DbError::BadRequest(
                    "column_id does not belong to project.".into(),
                ));
            }
            return Ok(col);
        }
        let columns = self.list_columns(project_id)?;
        let lower = raw.to_ascii_lowercase();
        columns
            .into_iter()
            .find(|c| c.name.eq_ignore_ascii_case(&lower) || c.name.to_ascii_lowercase() == lower)
            .ok_or_else(|| DbError::NotFound(format!("Column '{raw}' not found.")))
    }

    /// Ensure a project tag exists (by name) and attach it to the card.
    pub fn add_card_tag_by_name(
        &self,
        card_id: i64,
        tag_name: &str,
        color_hex: Option<&str>,
    ) -> DbResult<Card> {
        let card = self.get_card(card_id)?;
        let project_id = card
            .project_id
            .ok_or_else(|| DbError::BadRequest("Card has no project.".into()))?;
        let trimmed = tag_name.trim();
        if trimmed.is_empty() {
            return Err(DbError::BadRequest("Tag name is required.".into()));
        }
        let tag = match self
            .list_tags(project_id)?
            .into_iter()
            .find(|t| t.name.eq_ignore_ascii_case(trimmed))
        {
            Some(t) => t,
            None => self.create_tag(project_id, trimmed, color_hex.unwrap_or("#64748b"))?,
        };
        self.conn.execute(
            "INSERT OR IGNORE INTO card_tags (card_id, tag_id) VALUES (?1, ?2)",
            params![card_id, tag.id],
        )?;
        self.get_card(card_id)
    }

    pub fn remove_card_tag_by_name(&self, card_id: i64, tag_name: &str) -> DbResult<Card> {
        let card = self.get_card(card_id)?;
        let project_id = card
            .project_id
            .ok_or_else(|| DbError::BadRequest("Card has no project.".into()))?;
        let trimmed = tag_name.trim();
        if let Some(tag) = self
            .list_tags(project_id)?
            .into_iter()
            .find(|t| t.name.eq_ignore_ascii_case(trimmed))
        {
            self.conn.execute(
                "DELETE FROM card_tags WHERE card_id = ?1 AND tag_id = ?2",
                params![card_id, tag.id],
            )?;
        }
        self.get_card(card_id)
    }

    pub fn set_card_metadata_key(
        &self,
        card_id: i64,
        key: &str,
        value: Value,
    ) -> DbResult<Card> {
        let key = key.trim();
        if key.is_empty() {
            return Err(DbError::BadRequest("metadata key is required.".into()));
        }
        let card = self.get_card(card_id)?;
        let mut meta = card.metadata.clone();
        if !meta.is_object() {
            meta = json!({});
        }
        meta.as_object_mut()
            .ok_or_else(|| DbError::BadRequest("metadata must be an object.".into()))?
            .insert(key.to_string(), value);
        let now = Self::now();
        self.conn.execute(
            "UPDATE cards SET metadata = ?1, updated_at = ?2 WHERE id = ?3",
            params![metadata_to_text(&meta), now, card_id],
        )?;
        self.get_card(card_id)
    }

    // --- Plugin KV ------------------------------------------------------------

    pub const PLUGIN_KV_MAX_VALUE_BYTES: usize = 64 * 1024;

    pub fn plugin_kv_get(&self, plugin_name: &str, key: &str) -> DbResult<Option<Value>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM plugin_kv WHERE plugin_name = ?1 AND key = ?2",
                params![plugin_name, key],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(Some(serde_json::from_str(&s).unwrap_or(Value::String(s)))),
            None => Ok(None),
        }
    }

    pub fn plugin_kv_set(&self, plugin_name: &str, key: &str, value: &Value) -> DbResult<()> {
        let key = key.trim();
        if key.is_empty() {
            return Err(DbError::BadRequest("kv key is required.".into()));
        }
        let encoded = serde_json::to_string(value)
            .map_err(|e| DbError::BadRequest(format!("kv value not JSON-serializable: {e}")))?;
        if encoded.len() > Self::PLUGIN_KV_MAX_VALUE_BYTES {
            return Err(DbError::BadRequest(format!(
                "kv value exceeds {} byte limit.",
                Self::PLUGIN_KV_MAX_VALUE_BYTES
            )));
        }
        let now = Self::now();
        self.conn.execute(
            "INSERT INTO plugin_kv (plugin_name, key, value, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(plugin_name, key) DO UPDATE SET
               value = excluded.value,
               updated_at = excluded.updated_at",
            params![plugin_name, key, encoded, now],
        )?;
        Ok(())
    }

    pub fn plugin_kv_delete(&self, plugin_name: &str, key: &str) -> DbResult<bool> {
        let n = self.conn.execute(
            "DELETE FROM plugin_kv WHERE plugin_name = ?1 AND key = ?2",
            params![plugin_name, key],
        )?;
        Ok(n > 0)
    }

    pub fn plugin_kv_list(&self, plugin_name: &str, prefix: Option<&str>) -> DbResult<Vec<String>> {
        let mut keys = Vec::new();
        if let Some(prefix) = prefix.map(str::trim).filter(|s| !s.is_empty()) {
            let like = format!("{prefix}%");
            let mut stmt = self.conn.prepare(
                "SELECT key FROM plugin_kv
                 WHERE plugin_name = ?1 AND key LIKE ?2 ESCAPE '\\'
                 ORDER BY key ASC",
            )?;
            let rows = stmt.query_map(params![plugin_name, like], |r| r.get(0))?;
            for row in rows {
                keys.push(row?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT key FROM plugin_kv WHERE plugin_name = ?1 ORDER BY key ASC",
            )?;
            let rows = stmt.query_map(params![plugin_name], |r| r.get(0))?;
            for row in rows {
                keys.push(row?);
            }
        }
        Ok(keys)
    }

    fn validate_color_hex(color: &str) -> DbResult<()> {
        let bytes = color.as_bytes();
        if bytes.len() != 7 || bytes[0] != b'#' {
            return Err(DbError::BadRequest("color_hex must be #RRGGBB.".into()));
        }
        if !bytes[1..].iter().all(|b| b.is_ascii_hexdigit()) {
            return Err(DbError::BadRequest("color_hex must be #RRGGBB.".into()));
        }
        Ok(())
    }

    pub fn get_card(&self, id: i64) -> DbResult<Card> {
        let card = self
            .conn
            .query_row(
                &format!("SELECT {} FROM cards WHERE id = ?1", Self::CARD_SELECT),
                params![id],
                Self::map_card,
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Card not found.".into()))?;
        self.enrich_card(card)
    }

    pub fn list_cards(&self, project_id: Option<i64>) -> DbResult<Vec<Card>> {
        let mut cards = if let Some(pid) = project_id {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT {} FROM cards WHERE project_id = ?1
                 ORDER BY column_id ASC, position ASC, id ASC",
                Self::CARD_SELECT
            ))?;
            let rows = stmt.query_map(params![pid], Self::map_card)?;
            rows.collect::<Result<Vec<_>, _>>()?
        } else {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT {} FROM cards ORDER BY project_id ASC, column_id ASC, position ASC, id ASC",
                Self::CARD_SELECT
            ))?;
            let rows = stmt.query_map([], Self::map_card)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        for card in &mut cards {
            *card = self.enrich_card(card.clone())?;
        }
        Ok(cards)
    }

    fn validate_work_type(v: &str) -> DbResult<()> {
        if matches!(v, "feature" | "bug" | "tech_debt" | "risk" | "chore") {
            Ok(())
        } else {
            Err(DbError::BadRequest("Invalid work_type.".into()))
        }
    }

    fn validate_cos(v: &str) -> DbResult<()> {
        if matches!(v, "expedite" | "fixed_date" | "standard" | "intangible") {
            Ok(())
        } else {
            Err(DbError::BadRequest("Invalid class_of_service.".into()))
        }
    }

    pub fn create_card(&self, body: &CardWriteBody) -> DbResult<Card> {
        self.create_card_as(body, &RequestActor::local_user())
    }

    pub fn create_card_as(&self, body: &CardWriteBody, actor: &RequestActor) -> DbResult<Card> {
        let project_id = body
            .project_id
            .ok_or_else(|| DbError::BadRequest("project_id is required.".into()))?;
        let _ = self.get_project(project_id)?;
        let title = body
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DbError::BadRequest("Title is required.".into()))?;

        let col = if let Some(ref cid) = body.column_id {
            let col = self.get_column(cid)?;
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
            self.column_for_status(project_id, status)?
        };

        let work_type = body
            .work_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("feature");
        Self::validate_work_type(work_type)?;
        let cos = body
            .class_of_service
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("standard");
        Self::validate_cos(cos)?;

        let is_blocked = body
            .is_blocked
            .as_ref()
            .and_then(parse_bool)
            .unwrap_or(false);
        let estimate = match &body.estimate {
            Some(serde_json::Value::Null) | None => None,
            Some(serde_json::Value::Number(n)) => n.as_f64(),
            Some(serde_json::Value::String(s)) if s.trim().is_empty() => None,
            Some(serde_json::Value::String(s)) => s.parse().ok(),
            _ => None,
        };
        let due_date = match &body.due_date {
            Some(serde_json::Value::Null) | None => None,
            Some(serde_json::Value::String(s)) if s.trim().is_empty() => None,
            Some(serde_json::Value::String(s)) => Some(s.trim().to_string()),
            _ => None,
        };

        let (assignee_type, assignee_id) = self.parse_assignee(body)?;
        self.validate_assignee_pair(&assignee_type, &assignee_id)?;

        let now = Self::now();
        let status = Self::status_from_column(&col);
        let position = match body.position {
            Some(p) => p,
            None => self.next_card_position(&col.id)?,
        };
        let display_key = self.allocate_display_key(project_id)?;
        let started_at = if matches!(col.stage_type.as_str(), "active" | "done") {
            Some(now.clone())
        } else {
            None
        };
        let completed_at = if col.stage_type == "done" {
            Some(now.clone())
        } else {
            None
        };

        let defs = self.list_custom_fields(Some(CustomFieldEntity::Card), false)?;
        let meta = apply_metadata_create(
            CustomFieldEntity::Card,
            &defs,
            body.metadata.as_ref(),
        )?;
        let meta_text = metadata_to_text(&meta);

        self.conn.execute(
            "INSERT INTO cards (
               project_id, title, description, status, created_at, column_id, position,
               display_key, work_type, class_of_service, estimate, due_date, is_blocked,
               blocker_reason, acceptance_criteria, entered_column_at, started_at,
               completed_at, updated_at, assignee_type, assignee_id, metadata
             ) VALUES (
               ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22
             )",
            params![
                project_id,
                title,
                body.description.as_deref().unwrap_or(""),
                status,
                now,
                col.id,
                position,
                display_key,
                work_type,
                cos,
                estimate,
                due_date,
                if is_blocked { 1 } else { 0 },
                body.blocker_reason,
                body.acceptance_criteria,
                now,
                started_at,
                completed_at,
                now,
                assignee_type,
                assignee_id,
                meta_text,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.log_transition(id, None, &col.id, actor)?;
        if let Some(ref tag_ids) = body.tag_ids {
            self.replace_card_tags(id, project_id, tag_ids)?;
        }
        self.get_card(id)
    }

    fn parse_assignee(
        &self,
        body: &CardWriteBody,
    ) -> DbResult<(Option<String>, Option<String>)> {
        let has_type = body.assignee_type.is_some();
        let has_id = body.assignee_id.is_some();
        if !has_type && !has_id {
            return Ok((None, None));
        }
        let clear_type = matches!(
            body.assignee_type.as_ref(),
            Some(serde_json::Value::Null)
        );
        let clear_id = matches!(body.assignee_id.as_ref(), Some(serde_json::Value::Null));
        if clear_type || clear_id {
            return Ok((None, None));
        }
        let atype = body
            .assignee_type
            .as_ref()
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let aid = body
            .assignee_id
            .as_ref()
            .and_then(|v| v.as_str())
            .map(str::to_string);
        match (&atype, &aid) {
            (Some(_), Some(_)) => Ok((atype, aid)),
            (None, None) => Ok((None, None)),
            _ => Err(DbError::BadRequest(
                "assignee_type and assignee_id must both be set or both be null.".into(),
            )),
        }
    }

    fn validate_assignee_pair(
        &self,
        assignee_type: &Option<String>,
        assignee_id: &Option<String>,
    ) -> DbResult<()> {
        match (assignee_type, assignee_id) {
            (None, None) => Ok(()),
            (Some(atype), Some(aid)) => {
                if !matches!(atype.as_str(), "user" | "agent") {
                    return Err(DbError::BadRequest(
                        "assignee_type must be user or agent.".into(),
                    ));
                }
                if atype == "user" {
                    let exists: bool = self.conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM users WHERE id = ?1 AND is_active = 1)",
                        params![aid],
                        |r| r.get(0),
                    )?;
                    if !exists {
                        return Err(DbError::BadRequest("Unknown assignee user.".into()));
                    }
                } else if atype == "agent" {
                    let exists: bool = self.conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM agents WHERE id = ?1 AND revoked_at IS NULL)",
                        params![aid],
                        |r| r.get(0),
                    )?;
                    if !exists {
                        return Err(DbError::BadRequest("Unknown assignee agent.".into()));
                    }
                }
                Ok(())
            }
            _ => Err(DbError::BadRequest(
                "assignee_type and assignee_id must both be set or both be null.".into(),
            )),
        }
    }

    pub fn patch_card(&self, id: i64, body: &CardWriteBody) -> DbResult<Card> {
        self.patch_card_as(id, body, &RequestActor::local_user())
    }

    pub fn patch_card_as(
        &self,
        id: i64,
        body: &CardWriteBody,
        actor: &RequestActor,
    ) -> DbResult<Card> {
        // N3 defense-in-depth: board mutations require member/admin even via plugins.
        if !actor.can_write_board() {
            return Err(DbError::Forbidden(
                "Write access requires member or admin role.".into(),
            ));
        }
        let existing = self.get_card(id)?;
        let project_id = existing.project_id.unwrap();

        let has_update = body.title.is_some()
            || body.description.is_some()
            || body.status.is_some()
            || body.column_id.is_some()
            || body.position.is_some()
            || body.work_type.is_some()
            || body.class_of_service.is_some()
            || body.estimate.is_some()
            || body.due_date.is_some()
            || body.is_blocked.is_some()
            || body.blocker_reason.is_some()
            || body.acceptance_criteria.is_some()
            || body.assignee_type.is_some()
            || body.assignee_id.is_some()
            || body.tag_ids.is_some()
            || body.metadata.is_some();
        if !has_update {
            return Err(DbError::BadRequest(
                "At least one updatable field is required.".into(),
            ));
        }

        let next_title = match &body.title {
            Some(t) => {
                let trimmed = t.trim();
                if trimmed.is_empty() {
                    return Err(DbError::BadRequest("Title cannot be blank.".into()));
                }
                trimmed.to_string()
            }
            None => existing.title.clone(),
        };
        let next_description = body
            .description
            .clone()
            .unwrap_or_else(|| existing.description.clone().unwrap_or_default());

        let mut next_col = self.get_column(
            existing
                .column_id
                .as_deref()
                .ok_or_else(|| DbError::BadRequest("Card has no column.".into()))?,
        )?;
        if let Some(ref cid) = body.column_id {
            let col = self.get_column(cid)?;
            if col.project_id != project_id {
                return Err(DbError::BadRequest(
                    "column_id does not belong to project.".into(),
                ));
            }
            next_col = col;
        } else if let Some(ref status) = body.status {
            if !matches!(status.as_str(), "todo" | "in_progress" | "done") {
                return Err(DbError::BadRequest("Invalid status.".into()));
            }
            next_col = self.column_for_status(project_id, status)?;
        }

        let work_type = match &body.work_type {
            Some(v) => {
                Self::validate_work_type(v)?;
                v.clone()
            }
            None => existing
                .work_type
                .clone()
                .unwrap_or_else(|| "feature".into()),
        };
        let cos = match &body.class_of_service {
            Some(v) => {
                Self::validate_cos(v)?;
                v.clone()
            }
            None => existing
                .class_of_service
                .clone()
                .unwrap_or_else(|| "standard".into()),
        };

        let estimate = match &body.estimate {
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Number(n)) => n.as_f64(),
            Some(serde_json::Value::String(s)) if s.trim().is_empty() => None,
            Some(serde_json::Value::String(s)) => s.parse().ok(),
            None => existing.estimate,
            _ => existing.estimate,
        };
        let due_date = match &body.due_date {
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) if s.trim().is_empty() => None,
            Some(serde_json::Value::String(s)) => Some(s.trim().to_string()),
            None => existing.due_date.clone(),
            _ => existing.due_date.clone(),
        };
        let is_blocked = body
            .is_blocked
            .as_ref()
            .and_then(parse_bool)
            .unwrap_or(existing.is_blocked.unwrap_or(false));
        let blocker_reason = match &body.blocker_reason {
            Some(v) => Some(v.clone()),
            None => existing.blocker_reason.clone(),
        };
        let acceptance = match &body.acceptance_criteria {
            Some(v) => Some(v.clone()),
            None => existing.acceptance_criteria.clone(),
        };

        let (mut assignee_type, mut assignee_id) =
            (existing.assignee_type.clone(), existing.assignee_id.clone());
        if body.assignee_type.is_some() || body.assignee_id.is_some() {
            let parsed = self.parse_assignee(body)?;
            assignee_type = parsed.0;
            assignee_id = parsed.1;
            self.validate_assignee_pair(&assignee_type, &assignee_id)?;
        }

        let column_changed = existing.column_id.as_deref() != Some(next_col.id.as_str());
        let now = Self::now();
        let next_status = Self::status_from_column(&next_col);
        let next_position = body.position.unwrap_or_else(|| {
            if column_changed {
                self.next_card_position(&next_col.id).unwrap_or(1000.0)
            } else {
                existing.position.unwrap_or(1000.0)
            }
        });

        let mut entered = existing.entered_column_at.clone().unwrap_or_else(|| now.clone());
        let mut started = existing.started_at.clone();
        let mut completed = existing.completed_at.clone();
        // Moving into a done-stage column clears any active lease.
        let clear_claim = column_changed && next_col.stage_type == "done";
        let (next_claimed_by, next_claimed_by_label, next_claimed_at, next_lease_expires_at) =
            if clear_claim {
                (None, None, None, None)
            } else {
                (
                    existing.claimed_by.clone(),
                    existing.claimed_by_label.clone(),
                    existing.claimed_at.clone(),
                    existing.lease_expires_at.clone(),
                )
            };
        if column_changed {
            entered = now.clone();
            if matches!(next_col.stage_type.as_str(), "active" | "done") && started.is_none() {
                started = Some(now.clone());
            }
            if next_col.stage_type == "done" {
                completed = Some(now.clone());
            } else {
                completed = None;
            }
        }

        let defs = self.list_custom_fields(Some(CustomFieldEntity::Card), false)?;
        let next_metadata = match apply_metadata_patch(
            CustomFieldEntity::Card,
            &defs,
            &existing.metadata,
            body.metadata.as_ref(),
        )? {
            Some(v) => v,
            None => existing.metadata.clone(),
        };
        let meta_text = metadata_to_text(&next_metadata);

        self.conn.execute(
            "UPDATE cards SET
               title = ?1, description = ?2, status = ?3, column_id = ?4, position = ?5,
               work_type = ?6, class_of_service = ?7, estimate = ?8, due_date = ?9,
               is_blocked = ?10, blocker_reason = ?11, acceptance_criteria = ?12,
               entered_column_at = ?13, started_at = ?14, completed_at = ?15, updated_at = ?16,
               assignee_type = ?17, assignee_id = ?18, metadata = ?19,
               claimed_by = ?20, claimed_by_label = ?21, claimed_at = ?22, lease_expires_at = ?23
             WHERE id = ?24",
            params![
                next_title,
                next_description,
                next_status,
                next_col.id,
                next_position,
                work_type,
                cos,
                estimate,
                due_date,
                if is_blocked { 1 } else { 0 },
                blocker_reason,
                acceptance,
                entered,
                started,
                completed,
                now,
                assignee_type,
                assignee_id,
                meta_text,
                next_claimed_by,
                next_claimed_by_label,
                next_claimed_at,
                next_lease_expires_at,
                id,
            ],
        )?;

        if column_changed {
            self.log_transition(id, existing.column_id.as_deref(), &next_col.id, actor)?;
        }
        if let Some(ref tag_ids) = body.tag_ids {
            self.replace_card_tags(id, project_id, tag_ids)?;
        }
        self.get_card(id)
    }

    pub fn delete_card(&self, id: i64) -> DbResult<()> {
        let n = self
            .conn
            .execute("DELETE FROM cards WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(DbError::NotFound("Card not found.".into()));
        }
        Ok(())
    }

    /// Fetch card then delete — used so webhooks can include the deleted payload.
    pub fn take_card(&self, id: i64) -> DbResult<Card> {
        let card = self.get_card(id)?;
        self.delete_card(id)?;
        Ok(card)
    }

    /// Atomically claim (or renew) a card lease for `actor`.
    /// Uses a single conditional UPDATE so concurrent claimants race cleanly.
    /// Returns `(card, renewed)` where `renewed` is true when the same holder
    /// already held an active lease.
    pub fn claim_card(
        &self,
        id: i64,
        actor: &RequestActor,
        ttl_seconds: i64,
    ) -> DbResult<(Card, bool)> {
        use crate::models::clamp_claim_ttl;
        let ttl = clamp_claim_ttl(Some(ttl_seconds));
        let now = Self::now();
        let expires = (Utc::now() + chrono::Duration::seconds(ttl))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let holder = actor.claim_key();
        let label = actor.name.clone();

        let prior: Option<(Option<String>, Option<String>)> = self
            .conn
            .query_row(
                "SELECT claimed_by, lease_expires_at FROM cards WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((prior_by, prior_exp)) = prior else {
            return Err(DbError::NotFound("Card not found.".into()));
        };
        let renewed =
            Self::is_lease_active(&prior_by, &prior_exp, &now) && prior_by.as_deref() == Some(holder.as_str());

        let rows = self.conn.execute(
            "UPDATE cards
             SET claimed_by = ?1, claimed_by_label = ?2, claimed_at = ?3,
                 lease_expires_at = ?4, updated_at = ?3
             WHERE id = ?5 AND (
               claimed_by IS NULL
               OR lease_expires_at IS NULL
               OR lease_expires_at <= ?3
               OR claimed_by = ?1
             )",
            params![holder, label, now, expires, id],
        )?;

        if rows == 1 {
            return Ok((self.get_card(id)?, renewed));
        }

        let existing = self
            .conn
            .query_row(
                &format!("SELECT {} FROM cards WHERE id = ?1", Self::CARD_SELECT),
                params![id],
                Self::map_card,
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Card not found.".into()))?;
        Err(DbError::ClaimConflict {
            claimed_by: existing.claimed_by,
            claimed_by_label: existing.claimed_by_label,
            lease_expires_at: existing.lease_expires_at,
        })
    }

    /// Release a card lease. Holder or admin may release; already-free is idempotent OK.
    pub fn release_card(&self, id: i64, actor: &RequestActor) -> DbResult<Card> {
        let card = self.get_card(id)?;
        let now = Self::now();
        let active = Self::is_lease_active(&card.claimed_by, &card.lease_expires_at, &now);
        if !active {
            // Idempotent: clear stale fields if any linger past expiry.
            if card.claimed_by.is_some()
                || card.claimed_by_label.is_some()
                || card.claimed_at.is_some()
                || card.lease_expires_at.is_some()
            {
                self.conn.execute(
                    "UPDATE cards SET claimed_by = NULL, claimed_by_label = NULL,
                       claimed_at = NULL, lease_expires_at = NULL, updated_at = ?1
                     WHERE id = ?2",
                    params![now, id],
                )?;
                return self.get_card(id);
            }
            return Ok(card);
        }
        let holder = actor.claim_key();
        let is_holder = card.claimed_by.as_deref() == Some(holder.as_str());
        if !is_holder && !actor.is_admin() {
            return Err(DbError::Forbidden(
                "Only the claim holder or an admin can release this lease.".into(),
            ));
        }
        self.conn.execute(
            "UPDATE cards SET claimed_by = NULL, claimed_by_label = NULL,
               claimed_at = NULL, lease_expires_at = NULL, updated_at = ?1
             WHERE id = ?2",
            params![now, id],
        )?;
        self.get_card(id)
    }

    /// Default claim-next column: first non-done column by position, else first column.
    fn default_claim_column(&self, project_id: i64) -> DbResult<BoardColumn> {
        let columns = self.list_columns(project_id)?;
        if columns.is_empty() {
            return Err(DbError::BadRequest("Project has no columns.".into()));
        }
        if let Some(col) = columns.iter().find(|c| c.stage_type != "done") {
            return Ok(col.clone());
        }
        Ok(columns[0].clone())
    }

    /// List claimable (unclaimed, non-blocked) cards in claim-next order.
    pub fn list_claimable_cards(
        &self,
        project_id: i64,
        column_id: Option<&str>,
        work_type: Option<&str>,
    ) -> DbResult<Vec<Card>> {
        let _ = self.get_project(project_id)?;
        let col = if let Some(cid) = column_id.map(str::trim).filter(|s| !s.is_empty()) {
            let col = self.get_column(cid)?;
            if col.project_id != project_id {
                return Err(DbError::BadRequest(
                    "column_id does not belong to project.".into(),
                ));
            }
            col
        } else {
            self.default_claim_column(project_id)?
        };
        if let Some(wt) = work_type {
            Self::validate_work_type(wt)?;
        }
        let now = Self::now();
        let mut ids: Vec<i64> = Vec::new();
        if let Some(wt) = work_type.map(str::trim).filter(|s| !s.is_empty()) {
            let mut stmt = self.conn.prepare(
                "SELECT id FROM cards
                 WHERE project_id = ?1 AND column_id = ?2 AND is_blocked = 0
                   AND work_type = ?3
                   AND (
                     claimed_by IS NULL
                     OR lease_expires_at IS NULL
                     OR lease_expires_at <= ?4
                   )
                 ORDER BY position ASC, id ASC",
            )?;
            let rows = stmt.query_map(params![project_id, col.id, wt, now], |r| r.get(0))?;
            for row in rows {
                ids.push(row?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id FROM cards
                 WHERE project_id = ?1 AND column_id = ?2 AND is_blocked = 0
                   AND (
                     claimed_by IS NULL
                     OR lease_expires_at IS NULL
                     OR lease_expires_at <= ?3
                   )
                 ORDER BY position ASC, id ASC",
            )?;
            let rows = stmt.query_map(params![project_id, col.id, now], |r| r.get(0))?;
            for row in rows {
                ids.push(row?);
            }
        }
        let mut cards = Vec::with_capacity(ids.len());
        for id in ids {
            cards.push(self.get_card(id)?);
        }
        Ok(cards)
    }

    /// Atomically select + claim the next unclaimed non-blocked card in a column.
    /// Returns `Ok(None)` when nothing is available.
    pub fn claim_next_card(
        &self,
        project_id: i64,
        column_id: Option<&str>,
        work_type: Option<&str>,
        actor: &RequestActor,
        ttl_seconds: i64,
    ) -> DbResult<Option<Card>> {
        self.claim_next_card_skipping(project_id, column_id, work_type, actor, ttl_seconds, &[])
    }

    /// Like [`Self::claim_next_card`], but skips card ids rejected by plugin gates.
    pub fn claim_next_card_skipping(
        &self,
        project_id: i64,
        column_id: Option<&str>,
        work_type: Option<&str>,
        actor: &RequestActor,
        ttl_seconds: i64,
        skip_ids: &[i64],
    ) -> DbResult<Option<Card>> {
        use crate::models::clamp_claim_ttl;
        let _ = self.get_project(project_id)?;
        let col = if let Some(cid) = column_id.map(str::trim).filter(|s| !s.is_empty()) {
            let col = self.get_column(cid)?;
            if col.project_id != project_id {
                return Err(DbError::BadRequest(
                    "column_id does not belong to project.".into(),
                ));
            }
            col
        } else {
            self.default_claim_column(project_id)?
        };
        if let Some(wt) = work_type {
            Self::validate_work_type(wt)?;
        }

        let ttl = clamp_claim_ttl(Some(ttl_seconds));
        let now = Self::now();
        let expires = (Utc::now() + chrono::Duration::seconds(ttl))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let holder = actor.claim_key();
        let label = actor.name.clone();

        // Exclusive reserved lock so concurrent claim-next callers serialize cleanly.
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> DbResult<Option<i64>> {
            let candidates: Vec<i64> =
                if let Some(wt) = work_type.map(str::trim).filter(|s| !s.is_empty()) {
                    let mut stmt = self.conn.prepare(
                        "SELECT id FROM cards
                         WHERE project_id = ?1 AND column_id = ?2 AND is_blocked = 0
                           AND work_type = ?3
                           AND (
                             claimed_by IS NULL
                             OR lease_expires_at IS NULL
                             OR lease_expires_at <= ?4
                           )
                         ORDER BY position ASC, id ASC",
                    )?;
                    let rows = stmt.query_map(params![project_id, col.id, wt, now], |r| r.get(0))?;
                    let mut ids = Vec::new();
                    for row in rows {
                        ids.push(row?);
                    }
                    ids
                } else {
                    let mut stmt = self.conn.prepare(
                        "SELECT id FROM cards
                         WHERE project_id = ?1 AND column_id = ?2 AND is_blocked = 0
                           AND (
                             claimed_by IS NULL
                             OR lease_expires_at IS NULL
                             OR lease_expires_at <= ?3
                           )
                         ORDER BY position ASC, id ASC",
                    )?;
                    let rows = stmt.query_map(params![project_id, col.id, now], |r| r.get(0))?;
                    let mut ids = Vec::new();
                    for row in rows {
                        ids.push(row?);
                    }
                    ids
                };

            let card_id = candidates.into_iter().find(|id| !skip_ids.contains(id));
            let Some(cid) = card_id else {
                return Ok(None);
            };

            let rows = self.conn.execute(
                "UPDATE cards
                 SET claimed_by = ?1, claimed_by_label = ?2, claimed_at = ?3,
                     lease_expires_at = ?4, updated_at = ?3
                 WHERE id = ?5 AND (
                   claimed_by IS NULL
                   OR lease_expires_at IS NULL
                   OR lease_expires_at <= ?3
                   OR claimed_by = ?1
                 )",
                params![holder, label, now, expires, cid],
            )?;
            if rows != 1 {
                return Ok(None);
            }
            Ok(Some(cid))
        })();

        match result {
            Ok(cid) => {
                self.conn.execute_batch("COMMIT")?;
                match cid {
                    Some(id) => Ok(Some(self.get_card(id)?)),
                    None => Ok(None),
                }
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Filtered card listing for MCP / advanced clients.
    pub fn list_cards_filtered(
        &self,
        project_id: i64,
        column_id: Option<&str>,
        search: Option<&str>,
        unclaimed_only: bool,
        work_type: Option<&str>,
    ) -> DbResult<Vec<Card>> {
        let _ = self.get_project(project_id)?;
        let now = Self::now();
        let mut cards = self.list_cards(Some(project_id))?;
        if let Some(cid) = column_id.map(str::trim).filter(|s| !s.is_empty()) {
            cards.retain(|c| c.column_id.as_deref() == Some(cid));
        }
        if let Some(wt) = work_type.map(str::trim).filter(|s| !s.is_empty()) {
            Self::validate_work_type(wt)?;
            cards.retain(|c| c.work_type.as_deref() == Some(wt));
        }
        if let Some(q) = search.map(str::trim).filter(|s| !s.is_empty()) {
            let needle = q.to_ascii_lowercase();
            cards.retain(|c| {
                c.title.to_ascii_lowercase().contains(&needle)
                    || c.description
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .contains(&needle)
                    || c.display_key
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .contains(&needle)
            });
        }
        if unclaimed_only {
            cards.retain(|c| !Self::is_lease_active(&c.claimed_by, &c.lease_expires_at, &now));
        }
        Ok(cards)
    }

    /// Test/helper: force a card's lease into the past so takeover logic can be exercised.
    pub fn force_expire_lease(&self, id: i64) -> DbResult<()> {
        let past = (Utc::now() - chrono::Duration::seconds(60))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let n = self.conn.execute(
            "UPDATE cards SET lease_expires_at = ?1 WHERE id = ?2",
            params![past, id],
        )?;
        if n == 0 {
            return Err(DbError::NotFound("Card not found.".into()));
        }
        Ok(())
    }

    /// Fully enriched card payload for MCP get_card (includes detail collections).
    pub fn get_card_detail_json(&self, id: i64) -> DbResult<serde_json::Value> {
        let card = self.get_card(id)?;
        let subtasks = self.list_subtasks(id)?;
        let comments = self.list_comments(id)?;
        let dependencies = self.list_dependencies(id)?;
        let transitions = self.list_transitions(id)?;
        Ok(serde_json::json!({
            "card": card,
            "subtasks": subtasks,
            "comments": comments,
            "dependencies": dependencies,
            "transitions": transitions,
        }))
    }

    pub fn list_transitions(&self, card_id: i64) -> DbResult<Vec<CardTransition>> {
        let _ = self.get_card(card_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, card_id, from_column_id, to_column_id, moved_by_type, moved_by_id, moved_at
             FROM card_transitions WHERE card_id = ?1
             ORDER BY moved_at ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![card_id], |row| {
            Ok(CardTransition {
                id: row.get(0)?,
                card_id: row.get(1)?,
                from_column_id: row.get(2)?,
                to_column_id: row.get(3)?,
                moved_by_type: row.get(4)?,
                moved_by_id: row.get(5)?,
                moved_at: row.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    pub fn list_actors(&self) -> DbResult<Vec<AssignableActor>> {
        let mut actors = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, display_name, role FROM users
                 WHERE is_active = 1
                 ORDER BY email COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(AssignableActor {
                    actor_type: "user".into(),
                    actor_id: row.get(0)?,
                    display_name: row.get(1)?,
                    role: row.get(2)?,
                })
            })?;
            for row in rows {
                actors.push(row?);
            }
        }
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, name, role FROM agents
                 WHERE revoked_at IS NULL
                 ORDER BY name ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(AssignableActor {
                    actor_type: "agent".into(),
                    actor_id: row.get(0)?,
                    display_name: row.get(1)?,
                    role: row.get(2)?,
                })
            })?;
            for row in rows {
                actors.push(row?);
            }
        }
        Ok(actors)
    }

    pub fn list_project_transitions(
        &self,
        project_id: i64,
        days: i64,
    ) -> DbResult<Vec<CardTransition>> {
        let _ = self.get_project(project_id)?;
        let days = days.max(1);
        let cutoff = (Utc::now() - chrono::Duration::days(days))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.card_id, t.from_column_id, t.to_column_id,
                    t.moved_by_type, t.moved_by_id, t.moved_at
             FROM card_transitions t
             JOIN cards c ON c.id = t.card_id
             WHERE c.project_id = ?1 AND t.moved_at >= ?2
             ORDER BY t.moved_at ASC, t.id ASC",
        )?;
        let rows = stmt.query_map(params![project_id, cutoff], |row| {
            Ok(CardTransition {
                id: row.get(0)?,
                card_id: row.get(1)?,
                from_column_id: row.get(2)?,
                to_column_id: row.get(3)?,
                moved_by_type: row.get(4)?,
                moved_by_id: row.get(5)?,
                moved_at: row.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    pub fn project_flow_metrics(&self, project_id: i64, days: i64) -> DbResult<serde_json::Value> {
        let columns = self.list_columns(project_id)?;
        let cards = self.list_cards(Some(project_id))?;
        let transitions = self.list_project_transitions(project_id, days)?;
        Ok(crate::metrics::compute_flow_metrics(
            &columns,
            &cards,
            &transitions,
            days,
            Utc::now(),
        ))
    }

    fn map_custom_field(row: &rusqlite::Row<'_>) -> rusqlite::Result<CustomFieldDefinition> {
        let entity_raw: String = row.get(1)?;
        let type_raw: String = row.get(4)?;
        let options_raw: String = row.get(5)?;
        let required_i: i64 = row.get(6)?;
        let show_i: i64 = row.get(7)?;
        let archived_raw: Option<String> = row.get(9)?;
        let entity = match entity_raw.as_str() {
            "project" => CustomFieldEntity::Project,
            _ => CustomFieldEntity::Card,
        };
        let field_type = match type_raw.as_str() {
            "url" => CustomFieldType::Url,
            "number" => CustomFieldType::Number,
            "boolean" => CustomFieldType::Boolean,
            "select" => CustomFieldType::Select,
            _ => CustomFieldType::Text,
        };
        let options = parse_options_json(&options_raw).unwrap_or_default();
        let archived_at = archived_raw.filter(|s| !s.trim().is_empty());
        Ok(CustomFieldDefinition {
            id: row.get(0)?,
            entity_type: entity,
            key: row.get(2)?,
            label: row.get(3)?,
            field_type,
            options,
            required: required_i != 0,
            show_on_card: show_i != 0,
            position: row.get(8)?,
            archived_at,
            created_at: row.get(10)?,
        })
    }

    pub fn list_custom_fields(
        &self,
        entity_type: Option<CustomFieldEntity>,
        include_archived: bool,
    ) -> DbResult<Vec<CustomFieldDefinition>> {
        let mut sql = String::from(
            "SELECT id, entity_type, key, label, field_type, options_json,
                    required, show_on_card, position, archived_at, created_at
             FROM custom_field_definitions WHERE 1=1",
        );
        if entity_type.is_some() {
            sql.push_str(" AND entity_type = ?1");
        }
        if !include_archived {
            if entity_type.is_some() {
                sql.push_str(" AND archived_at IS NULL");
            } else {
                sql.push_str(" AND archived_at IS NULL");
            }
        }
        sql.push_str(" ORDER BY position ASC, id ASC");

        if let Some(entity) = entity_type {
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![entity.as_str()], Self::map_custom_field)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(DbError::from)
        } else {
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map([], Self::map_custom_field)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(DbError::from)
        }
    }

    pub fn get_custom_field(&self, id: i64) -> DbResult<CustomFieldDefinition> {
        self.conn
            .query_row(
                "SELECT id, entity_type, key, label, field_type, options_json,
                        required, show_on_card, position, archived_at, created_at
                 FROM custom_field_definitions WHERE id = ?1",
                params![id],
                Self::map_custom_field,
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Custom field not found.".into()))
    }

    fn next_custom_field_position(&self, entity: CustomFieldEntity) -> DbResult<i64> {
        let max: Option<i64> = self
            .conn
            .query_row(
                "SELECT MAX(position) FROM custom_field_definitions WHERE entity_type = ?1",
                params![entity.as_str()],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(max.unwrap_or(-1) + 1)
    }

    pub fn create_custom_field(
        &self,
        body: &CreateCustomFieldBody,
    ) -> DbResult<CustomFieldDefinition> {
        let entity = parse_entity_type(&body.entity_type)?;
        let field_type = parse_field_type(&body.field_type)?;
        let label = body.label.trim();
        if label.is_empty() {
            return Err(DbError::BadRequest("label is required.".into()));
        }
        let key = match body.key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => {
                validate_key(k)?;
                k.to_string()
            }
            None => {
                let slug = slugify_key(label);
                validate_key(&slug)?;
                slug
            }
        };
        let options = body.options.clone().unwrap_or_default();
        let options: Vec<String> = options
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if field_type == CustomFieldType::Select && options.is_empty() {
            return Err(DbError::BadRequest(
                "select fields require a non-empty options array.".into(),
            ));
        }
        if field_type != CustomFieldType::Select && !options.is_empty() {
            return Err(DbError::BadRequest(
                "options are only allowed for select fields.".into(),
            ));
        }
        let required = body.required.unwrap_or(false);
        let show_on_card = if entity == CustomFieldEntity::Card {
            body.show_on_card.unwrap_or(false)
        } else {
            false
        };
        let position = match body.position {
            Some(p) => p,
            None => self.next_custom_field_position(entity)?,
        };
        let now = Self::now();
        let options_json = options_to_json(&options);
        let result = self.conn.execute(
            "INSERT INTO custom_field_definitions
               (entity_type, key, label, field_type, options_json, required, show_on_card,
                position, archived_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9)",
            params![
                entity.as_str(),
                key,
                label,
                field_type.as_str(),
                options_json,
                if required { 1 } else { 0 },
                if show_on_card { 1 } else { 0 },
                position,
                now,
            ],
        );
        match result {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                return Err(DbError::Conflict(format!(
                    "A {} field with key '{key}' already exists.",
                    entity.as_str()
                )));
            }
            Err(e) => return Err(DbError::from(e)),
        }
        let id = self.conn.last_insert_rowid();
        self.get_custom_field(id)
    }

    pub fn patch_custom_field(
        &self,
        id: i64,
        body: &PatchCustomFieldBody,
    ) -> DbResult<CustomFieldDefinition> {
        let existing = self.get_custom_field(id)?;
        let label = match body.label.as_deref() {
            Some(l) => {
                let t = l.trim();
                if t.is_empty() {
                    return Err(DbError::BadRequest("label cannot be blank.".into()));
                }
                t.to_string()
            }
            None => existing.label.clone(),
        };
        let options = if let Some(ref opts) = body.options {
            let cleaned: Vec<String> = opts
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if existing.field_type == CustomFieldType::Select && cleaned.is_empty() {
                return Err(DbError::BadRequest(
                    "select fields require a non-empty options array.".into(),
                ));
            }
            if existing.field_type != CustomFieldType::Select && !cleaned.is_empty() {
                return Err(DbError::BadRequest(
                    "options are only allowed for select fields.".into(),
                ));
            }
            cleaned
        } else {
            existing.options.clone()
        };
        let required = body.required.unwrap_or(existing.required);
        let show_on_card = if existing.entity_type == CustomFieldEntity::Card {
            body.show_on_card.unwrap_or(existing.show_on_card)
        } else {
            false
        };
        let position = body.position.unwrap_or(existing.position);
        let archived_at = match body.archived {
            Some(true) => Some(existing.archived_at.clone().unwrap_or_else(Self::now)),
            Some(false) => None,
            None => existing.archived_at.clone(),
        };
        self.conn.execute(
            "UPDATE custom_field_definitions
             SET label = ?1, options_json = ?2, required = ?3, show_on_card = ?4,
                 position = ?5, archived_at = ?6
             WHERE id = ?7",
            params![
                label,
                options_to_json(&options),
                if required { 1 } else { 0 },
                if show_on_card { 1 } else { 0 },
                position,
                archived_at,
                id,
            ],
        )?;
        self.get_custom_field(id)
    }

    pub fn reorder_custom_fields(
        &self,
        entity_type: CustomFieldEntity,
        field_ids: &[i64],
    ) -> DbResult<Vec<CustomFieldDefinition>> {
        let tx = self.conn.unchecked_transaction()?;
        for (idx, field_id) in field_ids.iter().enumerate() {
            let n = tx.execute(
                "UPDATE custom_field_definitions
                 SET position = ?1
                 WHERE id = ?2 AND entity_type = ?3",
                params![idx as i64, field_id, entity_type.as_str()],
            )?;
            if n == 0 {
                return Err(DbError::BadRequest(format!(
                    "Custom field {field_id} not found for entity_type '{}'.",
                    entity_type.as_str()
                )));
            }
        }
        tx.commit()?;
        self.list_custom_fields(Some(entity_type), true)
    }

    pub fn delete_custom_field(&self, id: i64) -> DbResult<()> {
        let n = self.conn.execute(
            "DELETE FROM custom_field_definitions WHERE id = ?1",
            params![id],
        )?;
        if n == 0 {
            return Err(DbError::NotFound("Custom field not found.".into()));
        }
        Ok(())
    }

    pub fn list_tags(&self, project_id: i64) -> DbResult<Vec<ProjectTag>> {
        let _ = self.get_project(project_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, name, color_hex, created_at
             FROM tags WHERE project_id = ?1
             ORDER BY name ASC",
        )?;
        let rows = stmt.query_map(params![project_id], |row| {
            Ok(ProjectTag {
                id: row.get(0)?,
                project_id: row.get(1)?,
                name: row.get(2)?,
                color_hex: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    pub fn get_tag(&self, id: &str) -> DbResult<ProjectTag> {
        self.conn
            .query_row(
                "SELECT id, project_id, name, color_hex, created_at FROM tags WHERE id = ?1",
                params![id],
                |row| {
                    Ok(ProjectTag {
                        id: row.get(0)?,
                        project_id: row.get(1)?,
                        name: row.get(2)?,
                        color_hex: row.get(3)?,
                        created_at: row.get(4)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Tag not found.".into()))
    }

    pub fn create_tag(&self, project_id: i64, name: &str, color_hex: &str) -> DbResult<ProjectTag> {
        let _ = self.get_project(project_id)?;
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::BadRequest("Tag name is required.".into()));
        }
        Self::validate_color_hex(color_hex)?;
        let id = Uuid::new_v4().to_string();
        let now = Self::now();
        match self.conn.execute(
            "INSERT INTO tags (id, project_id, name, color_hex, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, project_id, trimmed, color_hex, now],
        ) {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(info, _))
                if info.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                return Err(DbError::BadRequest(
                    "A tag with that name already exists in this project.".into(),
                ));
            }
            Err(e) => return Err(DbError::from(e)),
        }
        self.get_tag(&id)
    }

    pub fn delete_tag(&self, id: &str) -> DbResult<()> {
        let n = self
            .conn
            .execute("DELETE FROM tags WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(DbError::NotFound("Tag not found.".into()));
        }
        Ok(())
    }

    pub fn list_subtasks(&self, card_id: i64) -> DbResult<Vec<CardSubtask>> {
        let _ = self.get_card(card_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, card_id, title, is_done, position, created_at
             FROM card_subtasks WHERE card_id = ?1
             ORDER BY position ASC, created_at ASC",
        )?;
        let rows = stmt.query_map(params![card_id], |row| {
            let is_done: i64 = row.get(3)?;
            Ok(CardSubtask {
                id: row.get(0)?,
                card_id: row.get(1)?,
                title: row.get(2)?,
                is_done: is_done != 0,
                position: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    pub fn create_subtask(
        &self,
        card_id: i64,
        title: &str,
        position: Option<f64>,
    ) -> DbResult<CardSubtask> {
        let _ = self.get_card(card_id)?;
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(DbError::BadRequest("Subtask title is required.".into()));
        }
        let pos = match position {
            Some(p) => p,
            None => {
                let max: f64 = self.conn.query_row(
                    "SELECT COALESCE(MAX(position), 0) FROM card_subtasks WHERE card_id = ?1",
                    params![card_id],
                    |r| r.get(0),
                )?;
                max + 1000.0
            }
        };
        let id = Uuid::new_v4().to_string();
        let now = Self::now();
        self.conn.execute(
            "INSERT INTO card_subtasks (id, card_id, title, is_done, position, created_at)
             VALUES (?1, ?2, ?3, 0, ?4, ?5)",
            params![id, card_id, trimmed, pos, now],
        )?;
        self.get_subtask(card_id, &id)
    }

    pub fn get_subtask(&self, card_id: i64, subtask_id: &str) -> DbResult<CardSubtask> {
        self.conn
            .query_row(
                "SELECT id, card_id, title, is_done, position, created_at
                 FROM card_subtasks WHERE id = ?1 AND card_id = ?2",
                params![subtask_id, card_id],
                |row| {
                    let is_done: i64 = row.get(3)?;
                    Ok(CardSubtask {
                        id: row.get(0)?,
                        card_id: row.get(1)?,
                        title: row.get(2)?,
                        is_done: is_done != 0,
                        position: row.get(4)?,
                        created_at: row.get(5)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Subtask not found.".into()))
    }

    pub fn patch_subtask(
        &self,
        card_id: i64,
        subtask_id: &str,
        title: Option<&str>,
        is_done: Option<bool>,
        position: Option<f64>,
    ) -> DbResult<CardSubtask> {
        let existing = self.get_subtask(card_id, subtask_id)?;
        if title.is_none() && is_done.is_none() && position.is_none() {
            return Err(DbError::BadRequest(
                "Provide at least one of title, is_done, or position.".into(),
            ));
        }
        let next_title = match title {
            Some(t) => {
                let trimmed = t.trim();
                if trimmed.is_empty() {
                    return Err(DbError::BadRequest(
                        "Subtask title cannot be blank.".into(),
                    ));
                }
                trimmed.to_string()
            }
            None => existing.title,
        };
        let next_done = is_done.unwrap_or(existing.is_done);
        let next_pos = position.unwrap_or(existing.position.unwrap_or(1000.0));
        self.conn.execute(
            "UPDATE card_subtasks SET title = ?1, is_done = ?2, position = ?3
             WHERE id = ?4 AND card_id = ?5",
            params![
                next_title,
                if next_done { 1 } else { 0 },
                next_pos,
                subtask_id,
                card_id
            ],
        )?;
        self.get_subtask(card_id, subtask_id)
    }

    pub fn delete_subtask(&self, card_id: i64, subtask_id: &str) -> DbResult<()> {
        let n = self.conn.execute(
            "DELETE FROM card_subtasks WHERE id = ?1 AND card_id = ?2",
            params![subtask_id, card_id],
        )?;
        if n == 0 {
            return Err(DbError::NotFound("Subtask not found.".into()));
        }
        Ok(())
    }

    pub fn list_comments(&self, card_id: i64) -> DbResult<Vec<CardComment>> {
        let _ = self.get_card(card_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, card_id, author_type, author_id, body, created_at
             FROM card_comments WHERE card_id = ?1
             ORDER BY created_at ASC, id ASC",
        )?;
        let mut comments = Vec::new();
        let rows = stmt.query_map(params![card_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (id, cid, author_type, author_id, body, created_at) = row?;
            let author_name = self.actor_display_name(&author_type, &author_id)?;
            comments.push(CardComment {
                id,
                card_id: cid,
                author_type,
                author_id,
                author_name,
                body,
                created_at: Some(created_at),
            });
        }
        Ok(comments)
    }

    pub fn create_comment(&self, card_id: i64, body: &str) -> DbResult<CardComment> {
        self.create_comment_as(card_id, body, &RequestActor::local_user())
    }

    pub fn create_comment_as(
        &self,
        card_id: i64,
        body: &str,
        actor: &RequestActor,
    ) -> DbResult<CardComment> {
        let _ = self.get_card(card_id)?;
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return Err(DbError::BadRequest("Comment body is required.".into()));
        }
        let id = Uuid::new_v4().to_string();
        let now = Self::now();
        self.conn.execute(
            "INSERT INTO card_comments (id, card_id, author_type, author_id, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, card_id, actor.actor_type, actor.id, trimmed, now],
        )?;
        self.get_comment(card_id, &id)
    }

    pub fn get_comment(&self, card_id: i64, comment_id: &str) -> DbResult<CardComment> {
        let (id, cid, author_type, author_id, body, created_at): (
            String,
            i64,
            String,
            String,
            String,
            String,
        ) = self
            .conn
            .query_row(
                "SELECT id, card_id, author_type, author_id, body, created_at
                 FROM card_comments WHERE id = ?1 AND card_id = ?2",
                params![comment_id, card_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Comment not found.".into()))?;
        let author_name = self.actor_display_name(&author_type, &author_id)?;
        Ok(CardComment {
            id,
            card_id: cid,
            author_type,
            author_id,
            author_name,
            body,
            created_at: Some(created_at),
        })
    }

    pub fn delete_comment(&self, card_id: i64, comment_id: &str) -> DbResult<()> {
        let n = self.conn.execute(
            "DELETE FROM card_comments WHERE id = ?1 AND card_id = ?2",
            params![comment_id, card_id],
        )?;
        if n == 0 {
            return Err(DbError::NotFound("Comment not found.".into()));
        }
        Ok(())
    }

    pub fn list_dependencies(&self, card_id: i64) -> DbResult<Vec<CardDependency>> {
        let _ = self.get_card(card_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT d.source_card_id, d.target_card_id, d.relation_type, d.created_at,
                    s.display_key, s.title, s.status,
                    t.display_key, t.title, t.status
             FROM card_dependencies d
             JOIN cards s ON s.id = d.source_card_id
             JOIN cards t ON t.id = d.target_card_id
             WHERE d.source_card_id = ?1 OR d.target_card_id = ?1
             ORDER BY d.created_at ASC",
        )?;
        let mut deps = Vec::new();
        let rows = stmt.query_map(params![card_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;
        for row in rows {
            let (
                source_card_id,
                target_card_id,
                relation_type,
                created_at,
                source_key,
                source_title,
                source_status,
                target_key,
                target_title,
                target_status,
            ) = row?;
            let outgoing = source_card_id == card_id;
            let (peer_card_id, peer_key, peer_title, peer_status) = if outgoing {
                (target_card_id, target_key, target_title, target_status)
            } else {
                (source_card_id, source_key, source_title, source_status)
            };
            deps.push(CardDependency {
                source_card_id,
                target_card_id,
                relation_type,
                direction: Some(if outgoing {
                    "outgoing".into()
                } else {
                    "incoming".into()
                }),
                created_at: Some(created_at),
                peer_card_id: Some(peer_card_id),
                peer_display_key: Some(peer_key),
                peer_title: Some(peer_title),
                peer_status: Some(peer_status),
            });
        }
        Ok(deps)
    }

    pub fn create_dependency(
        &self,
        card_id: i64,
        source_card_id: i64,
        target_card_id: i64,
        relation_type: &str,
    ) -> DbResult<CardDependency> {
        if !matches!(relation_type, "blocks" | "parent_of" | "relates_to") {
            return Err(DbError::BadRequest(
                "relation_type must be blocks, parent_of, or relates_to.".into(),
            ));
        }
        if source_card_id != card_id && target_card_id != card_id {
            return Err(DbError::BadRequest(
                "Dependency must include this card as source or target.".into(),
            ));
        }
        if source_card_id == target_card_id {
            return Err(DbError::BadRequest(
                "A card cannot depend on itself.".into(),
            ));
        }
        let source = self.get_card(source_card_id)?;
        let target = self.get_card(target_card_id)?;
        if source.project_id != target.project_id {
            return Err(DbError::BadRequest(
                "Dependency cards must belong to the same project.".into(),
            ));
        }
        let now = Self::now();
        match self.conn.execute(
            "INSERT INTO card_dependencies
             (source_card_id, target_card_id, relation_type, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![source_card_id, target_card_id, relation_type, now],
        ) {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(info, _))
                if info.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                return Err(DbError::Conflict(
                    "Dependency already exists.".into(),
                ));
            }
            Err(e) => return Err(DbError::from(e)),
        }
        Ok(CardDependency {
            source_card_id,
            target_card_id,
            relation_type: relation_type.to_string(),
            direction: None,
            created_at: Some(now),
            peer_card_id: None,
            peer_display_key: None,
            peer_title: None,
            peer_status: None,
        })
    }

    pub fn delete_dependency(
        &self,
        card_id: i64,
        source_card_id: i64,
        target_card_id: i64,
        relation_type: &str,
    ) -> DbResult<()> {
        if source_card_id != card_id && target_card_id != card_id {
            return Err(DbError::BadRequest(
                "Dependency must include this card as source or target.".into(),
            ));
        }
        let n = self.conn.execute(
            "DELETE FROM card_dependencies
             WHERE source_card_id = ?1 AND target_card_id = ?2 AND relation_type = ?3",
            params![source_card_id, target_card_id, relation_type],
        )?;
        if n == 0 {
            return Err(DbError::NotFound("Dependency not found.".into()));
        }
        Ok(())
    }

    // --- Agents & webhook deliveries -------------------------------------------------

    pub fn hash_agent_token(token: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        hex::encode(hasher.finalize())
    }

    pub fn generate_agent_token() -> (String, String, String) {
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        let secret = URL_SAFE_NO_PAD.encode(bytes);
        let plaintext = format!("{AGENT_TOKEN_PREFIX}{secret}");
        let prefix: String = plaintext.chars().take(16).collect();
        let hash = Self::hash_agent_token(&plaintext);
        (plaintext, prefix, hash)
    }

    pub fn generate_webhook_secret() -> String {
        let mut bytes = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut bytes);
        format!("whsec_{}", hex::encode(bytes))
    }

    fn encode_json_opt<T: serde::Serialize>(value: &Option<T>) -> Option<String> {
        value
            .as_ref()
            .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "null".into()))
    }

    fn decode_string_list(raw: Option<String>) -> Option<Vec<String>> {
        let text = raw?;
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed == "null" {
            return None;
        }
        serde_json::from_str::<Vec<String>>(trimmed).ok()
    }

    fn decode_i64_list(raw: Option<String>) -> Option<Vec<i64>> {
        let text = raw?;
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed == "null" {
            return None;
        }
        serde_json::from_str::<Vec<i64>>(trimmed).ok()
    }

    fn map_agent_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentRow> {
        Ok(AgentRow {
            id: row.get(0)?,
            name: row.get(1)?,
            role: row.get(2)?,
            token_prefix: row.get(3)?,
            token_hash: row.get(4)?,
            created_at: row.get(5)?,
            last_used_at: row.get(6)?,
            revoked_at: row.get(7)?,
            webhook_url: row.get(8)?,
            webhook_secret: row.get(9)?,
            webhook_events: Self::decode_string_list(row.get(10)?),
            webhook_project_ids: Self::decode_i64_list(row.get(11)?),
            token_expires_at: row.get(12)?,
            token_project_ids: Self::decode_i64_list(row.get(13)?),
        })
    }

    // --- Auth: users / sessions / invites ---------------------------------

    fn map_auth_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuthUser> {
        Ok(AuthUser {
            id: row.get(0)?,
            email: row.get(1)?,
            display_name: row.get(2)?,
            password_hash: row.get(3)?,
            role: row.get(4)?,
            is_active: row.get::<_, i64>(5)? != 0,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
        })
    }

    const USER_SELECT: &'static str = "SELECT id, email, display_name, password_hash, role,
            is_active, created_at, updated_at FROM users";

    pub fn count_password_users(&self) -> DbResult<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM users
             WHERE password_hash IS NOT NULL AND TRIM(password_hash) != ''",
            [],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    pub fn needs_setup(&self) -> DbResult<bool> {
        Ok(self.count_password_users()? == 0)
    }

    pub fn get_user(&self, id: &str) -> DbResult<AuthUser> {
        self.conn
            .query_row(
                &format!("{} WHERE id = ?1", Self::USER_SELECT),
                params![id],
                Self::map_auth_user,
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("User not found.".into()))
    }

    pub fn find_user_by_email(&self, email: &str) -> DbResult<Option<AuthUser>> {
        let email = email.trim().to_ascii_lowercase();
        self.conn
            .query_row(
                &format!("{} WHERE email = ?1 COLLATE NOCASE", Self::USER_SELECT),
                params![email],
                Self::map_auth_user,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn list_users(&self) -> DbResult<Vec<AuthUser>> {
        let mut stmt = self.conn.prepare(&format!(
            "{} ORDER BY email COLLATE NOCASE ASC",
            Self::USER_SELECT
        ))?;
        let rows = stmt.query_map([], Self::map_auth_user)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn count_active_admins(&self) -> DbResult<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM users
             WHERE role = 'admin' AND is_active = 1
               AND password_hash IS NOT NULL AND TRIM(password_hash) != ''",
            [],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    pub fn create_user_with_password(
        &self,
        email: &str,
        display_name: &str,
        password: &str,
        role: &str,
    ) -> DbResult<AuthUser> {
        let email = crate::auth::normalize_email(email).map_err(DbError::BadRequest)?;
        let role = validate_role(role).map_err(DbError::BadRequest)?;
        validate_password(password).map_err(DbError::BadRequest)?;
        let display = {
            let t = display_name.trim();
            if t.is_empty() {
                email.clone()
            } else {
                t.to_string()
            }
        };
        let password_hash = hash_password(password).map_err(DbError::BadRequest)?;
        let now = Self::now();
        let id = Uuid::new_v4().to_string();
        self.conn.execute(
            "INSERT INTO users
               (id, email, display_name, password_hash, role, is_active, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?6)",
            params![id, email, display, password_hash, role, now],
        )?;
        self.get_user(&id)
    }

    /// First-run admin setup: only allowed when no password users exist.
    pub fn setup_admin(
        &self,
        email: &str,
        display_name: &str,
        password: &str,
    ) -> DbResult<(AuthUser, String)> {
        if !self.needs_setup()? {
            return Err(DbError::Conflict(
                "Setup is only allowed when no users exist yet.".into(),
            ));
        }
        let email = crate::auth::normalize_email(email).map_err(DbError::BadRequest)?;
        validate_password(password).map_err(DbError::BadRequest)?;
        let display = {
            let t = display_name.trim();
            if t.is_empty() {
                email.clone()
            } else {
                t.to_string()
            }
        };
        let password_hash = hash_password(password).map_err(DbError::BadRequest)?;
        let now = Self::now();

        let user = if let Some(existing) = self.find_user_by_email(&email)? {
            // Upgrade a seeded password-less row (e.g. local@existan.local).
            if existing
                .password_hash
                .as_deref()
                .map(|h| !h.is_empty())
                .unwrap_or(false)
            {
                return Err(DbError::Conflict(
                    "Setup is only allowed when no users exist yet.".into(),
                ));
            }
            self.conn.execute(
                "UPDATE users SET display_name = ?1, password_hash = ?2, role = 'admin',
                   is_active = 1, updated_at = ?3 WHERE id = ?4",
                params![display, password_hash, now, existing.id],
            )?;
            self.get_user(&existing.id)?
        } else {
            let id = Uuid::new_v4().to_string();
            self.conn.execute(
                "INSERT INTO users
                   (id, email, display_name, password_hash, role, is_active, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'admin', 1, ?5, ?5)",
                params![id, email, display, password_hash, now],
            )?;
            self.get_user(&id)?
        };
        let token = self.create_session(&user.id)?;
        Ok((user, token))
    }

    /// Load credentials under the DB lock. Caller may verify Argon2 outside the lock.
    pub fn load_user_for_login(&self, email: &str) -> DbResult<Option<(AuthUser, String)>> {
        let email = crate::auth::normalize_email(email).map_err(DbError::BadRequest)?;
        let Some(user) = self.find_user_by_email(&email)? else {
            return Ok(None);
        };
        if !user.is_active {
            return Ok(None);
        }
        let Some(hash) = user.password_hash.clone().filter(|h| !h.is_empty()) else {
            return Ok(None);
        };
        Ok(Some((user, hash)))
    }

    pub fn authenticate_user(&self, email: &str, password: &str) -> DbResult<(AuthUser, String)> {
        match self.load_user_for_login(email)? {
            None => {
                crate::auth::dummy_password_verify(password);
                Err(DbError::Unauthorized("Invalid email or password.".into()))
            }
            Some((user, hash)) => {
                if !verify_password(password, &hash) {
                    return Err(DbError::Unauthorized("Invalid email or password.".into()));
                }
                let token = self.create_session(&user.id)?;
                Ok((user, token))
            }
        }
    }

    pub fn change_password(
        &self,
        user_id: &str,
        current_password: &str,
        new_password: &str,
        keep_session_token: Option<&str>,
    ) -> DbResult<()> {
        validate_password(new_password).map_err(DbError::BadRequest)?;
        let user = self.get_user(user_id)?;
        let Some(hash) = user.password_hash.as_deref().filter(|h| !h.is_empty()) else {
            return Err(DbError::BadRequest(
                "This account cannot change a password.".into(),
            ));
        };
        if !verify_password(current_password, hash) {
            return Err(DbError::Unauthorized("Current password is incorrect.".into()));
        }
        let new_hash = hash_password(new_password).map_err(DbError::BadRequest)?;
        let now = Self::now();
        self.conn.execute(
            "UPDATE users SET password_hash = ?1, updated_at = ?2 WHERE id = ?3",
            params![new_hash, now, user_id],
        )?;
        // Revoke all other sessions for this user (L4); keep the caller's session.
        if let Some(raw) = keep_session_token.filter(|t| !t.is_empty()) {
            let keep_hash = hash_token(raw);
            let _ = self.conn.execute(
                "DELETE FROM sessions WHERE user_id = ?1 AND token_hash != ?2",
                params![user_id, keep_hash],
            )?;
        } else {
            let _ = self.conn.execute(
                "DELETE FROM sessions WHERE user_id = ?1",
                params![user_id],
            )?;
        }
        Ok(())
    }

    pub fn create_session_for_user(&self, user_id: &str) -> DbResult<String> {
        self.create_session(user_id)
    }

    pub fn create_session(&self, user_id: &str) -> DbResult<String> {
        let token = generate_token();
        let token_hash = hash_token(&token);
        let now = chrono::Utc::now();
        let expires = now + chrono::Duration::seconds(SESSION_TTL_SECS);
        let now_s = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let exp_s = expires.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let id = Uuid::new_v4().to_string();
        self.conn.execute(
            "INSERT INTO sessions
               (id, user_id, token_hash, expires_at, created_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id, user_id, token_hash, exp_s, now_s],
        )?;
        Ok(token)
    }

    pub fn resolve_session_token(&self, raw_token: &str) -> DbResult<Option<AuthUser>> {
        let token_hash = hash_token(raw_token);
        let now = chrono::Utc::now();
        let now_s = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let row: Option<(String, String, String)> = self
            .conn
            .query_row(
                "SELECT id, user_id, last_seen_at FROM sessions
                 WHERE token_hash = ?1 AND expires_at > ?2",
                params![token_hash, now_s],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((session_id, user_id, last_seen)) = row else {
            return Ok(None);
        };
        // Idle timeout (L4): revoke if last_seen is older than SESSION_IDLE_TTL_SECS.
        if let Ok(seen) = chrono::DateTime::parse_from_rfc3339(&last_seen) {
            let idle = chrono::Duration::seconds(crate::auth::SESSION_IDLE_TTL_SECS);
            if now.signed_duration_since(seen.with_timezone(&chrono::Utc)) > idle {
                let _ = self.delete_session_by_id(&session_id);
                return Ok(None);
            }
        }
        let user = self.get_user(&user_id)?;
        if !user.is_active {
            let _ = self.delete_session_by_id(&session_id);
            return Ok(None);
        }
        // Only password users are valid session principals when auth is on.
        if user
            .password_hash
            .as_deref()
            .map(|h| h.is_empty())
            .unwrap_or(true)
        {
            return Ok(None);
        }
        self.conn.execute(
            "UPDATE sessions SET last_seen_at = ?1 WHERE id = ?2",
            params![now_s, session_id],
        )?;
        Ok(Some(user))
    }

    pub fn delete_session_by_token(&self, raw_token: &str) -> DbResult<()> {
        let token_hash = hash_token(raw_token);
        self.conn
            .execute("DELETE FROM sessions WHERE token_hash = ?1", params![token_hash])?;
        Ok(())
    }

    pub fn delete_session_by_id(&self, id: &str) -> DbResult<()> {
        self.conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn patch_user(
        &self,
        id: &str,
        role: Option<&str>,
        is_active: Option<bool>,
        display_name: Option<&str>,
    ) -> DbResult<AuthUser> {
        let mut user = self.get_user(id)?;
        let new_role = if let Some(r) = role {
            validate_role(r).map_err(DbError::BadRequest)?.to_string()
        } else {
            user.role.clone()
        };
        let new_active = is_active.unwrap_or(user.is_active);
        let new_display = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| user.display_name.clone());

        let was_active_admin = user.is_active
            && user.role == "admin"
            && user
                .password_hash
                .as_deref()
                .map(|h| !h.is_empty())
                .unwrap_or(false);
        let will_be_active_admin =
            new_active && new_role == "admin" && user.password_hash.as_deref().map(|h| !h.is_empty()).unwrap_or(false);

        if was_active_admin && !will_be_active_admin && self.count_active_admins()? <= 1 {
            return Err(DbError::BadRequest(
                "Cannot deactivate or demote the last active admin.".into(),
            ));
        }

        let now = Self::now();
        self.conn.execute(
            "UPDATE users SET role = ?1, is_active = ?2, display_name = ?3, updated_at = ?4
             WHERE id = ?5",
            params![new_role, if new_active { 1 } else { 0 }, new_display, now, id],
        )?;
        user = self.get_user(id)?;
        Ok(user)
    }

    pub fn create_invite(
        &self,
        created_by: &str,
        email: Option<&str>,
        role: &str,
        expires_in_secs: Option<i64>,
    ) -> DbResult<(InviteRow, String)> {
        let role = validate_role(role).map_err(DbError::BadRequest)?;
        let email = match email {
            None => None,
            Some(e) => {
                let t = e.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(crate::auth::normalize_email(t).map_err(DbError::BadRequest)?)
                }
            }
        };
        let hours = expires_in_secs.map(|secs| secs / 3600);
        let ttl = crate::auth::clamp_invite_expiry_hours(hours).map_err(DbError::BadRequest)?;
        let now = chrono::Utc::now();
        let expires = now
            .checked_add_signed(chrono::Duration::seconds(ttl))
            .ok_or_else(|| DbError::BadRequest("invite expiry overflow".into()))?;
        let now_s = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let exp_s = expires.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let code = generate_invite_code();
        let code_hash = hash_token(&code);
        let id = Uuid::new_v4().to_string();
        self.conn.execute(
            "INSERT INTO invites
               (id, code_hash, email, role, created_by, expires_at, used_by, used_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7)",
            params![id, code_hash, email, role, created_by, exp_s, now_s],
        )?;
        let invite = self.get_invite(&id)?;
        Ok((invite, code))
    }

    pub fn get_invite(&self, id: &str) -> DbResult<InviteRow> {
        self.conn
            .query_row(
                "SELECT id, email, role, created_by, expires_at, used_by, used_at, created_at
                 FROM invites WHERE id = ?1",
                params![id],
                |row| {
                    Ok(InviteRow {
                        id: row.get(0)?,
                        email: row.get(1)?,
                        role: row.get(2)?,
                        created_by: row.get(3)?,
                        expires_at: row.get(4)?,
                        used_by: row.get(5)?,
                        used_at: row.get(6)?,
                        created_at: row.get(7)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Invite not found.".into()))
    }

    pub fn list_invites(&self) -> DbResult<Vec<InviteRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, email, role, created_by, expires_at, used_by, used_at, created_at
             FROM invites
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(InviteRow {
                id: row.get(0)?,
                email: row.get(1)?,
                role: row.get(2)?,
                created_by: row.get(3)?,
                expires_at: row.get(4)?,
                used_by: row.get(5)?,
                used_at: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    pub fn delete_invite(&self, id: &str) -> DbResult<()> {
        let n = self
            .conn
            .execute("DELETE FROM invites WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(DbError::NotFound("Invite not found.".into()));
        }
        Ok(())
    }

    pub fn accept_invite(
        &self,
        code: &str,
        email: &str,
        display_name: &str,
        password: &str,
    ) -> DbResult<(AuthUser, String)> {
        let code = code.trim();
        if code.is_empty() {
            return Err(DbError::BadRequest("Invite code is required.".into()));
        }
        let code_hash = hash_token(code);
        let now = Self::now();
        let invite: Option<(String, Option<String>, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT id, email, role, used_at FROM invites WHERE code_hash = ?1",
                params![code_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((invite_id, invite_email, role, used_at)) = invite else {
            return Err(DbError::BadRequest("Invalid invite code.".into()));
        };
        if used_at.is_some() {
            return Err(DbError::Conflict("Invite has already been used.".into()));
        }
        let expires_at: String = self.conn.query_row(
            "SELECT expires_at FROM invites WHERE id = ?1",
            params![invite_id],
            |r| r.get(0),
        )?;
        if expires_at <= now {
            return Err(DbError::BadRequest("Invite has expired.".into()));
        }
        let email = crate::auth::normalize_email(email).map_err(DbError::BadRequest)?;
        if let Some(expected) = invite_email.as_deref() {
            if !expected.is_empty() && expected.to_ascii_lowercase() != email {
                return Err(DbError::BadRequest(
                    "Email does not match this invite.".into(),
                ));
            }
        }
        if self.find_user_by_email(&email)?.is_some() {
            return Err(DbError::Conflict("An account with this email already exists.".into()));
        }
        let user = self.create_user_with_password(&email, display_name, password, &role)?;
        self.conn.execute(
            "UPDATE invites SET used_by = ?1, used_at = ?2 WHERE id = ?3",
            params![user.id, now, invite_id],
        )?;
        let token = self.create_session(&user.id)?;
        Ok((user, token))
    }

    /// Insert an already-expired session (tests).
    pub fn create_expired_session_for_tests(&self, user_id: &str) -> DbResult<String> {
        let token = generate_token();
        let token_hash = hash_token(&token);
        let past = "2000-01-01T00:00:00.000Z";
        let id = Uuid::new_v4().to_string();
        self.conn.execute(
            "INSERT INTO sessions
               (id, user_id, token_hash, expires_at, created_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?4, ?4)",
            params![id, user_id, token_hash, past],
        )?;
        Ok(token)
    }

    const AGENT_SELECT: &'static str = "SELECT id, name, role, token_prefix, token_hash,
            created_at, last_used_at, revoked_at, webhook_url, webhook_secret,
            webhook_events, webhook_project_ids, token_expires_at, token_project_ids
     FROM agents";

    pub fn list_agents(&self) -> DbResult<Vec<Agent>> {
        let mut stmt = self.conn.prepare(&format!(
            "{} ORDER BY created_at DESC, name ASC",
            Self::AGENT_SELECT
        ))?;
        let rows = stmt.query_map([], |row| Self::map_agent_row(row))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?.to_public());
        }
        Ok(out)
    }

    pub fn get_agent_row(&self, id: &str) -> DbResult<AgentRow> {
        self.conn
            .query_row(
                &format!("{} WHERE id = ?1", Self::AGENT_SELECT),
                params![id],
                |row| Self::map_agent_row(row),
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound("Agent not found.".into()))
    }

    pub fn resolve_agent_token(&self, token: &str) -> DbResult<AgentRow> {
        if !token.starts_with(AGENT_TOKEN_PREFIX) {
            return Err(DbError::Unauthorized(
                "Invalid or revoked agent token.".into(),
            ));
        }
        let hash = Self::hash_agent_token(token);
        let row = self
            .conn
            .query_row(
                &format!(
                    "{} WHERE token_hash = ?1 AND revoked_at IS NULL",
                    Self::AGENT_SELECT
                ),
                params![hash],
                |row| Self::map_agent_row(row),
            )
            .optional()?
            .ok_or_else(|| {
                DbError::Unauthorized("Invalid or revoked agent token.".into())
            })?;
        if let Some(exp) = row.token_expires_at.as_deref() {
            // N8: fail closed on malformed expiry timestamps.
            let when = chrono::DateTime::parse_from_rfc3339(exp).map_err(|_| {
                DbError::Unauthorized("Invalid or revoked agent token.".into())
            })?;
            if chrono::Utc::now() > when.with_timezone(&chrono::Utc) {
                return Err(DbError::Unauthorized(
                    "Invalid or revoked agent token.".into(),
                ));
            }
        }
        Ok(row)
    }

    pub fn touch_agent_last_used(&self, agent_id: &str) -> DbResult<()> {
        self.conn.execute(
            "UPDATE agents SET last_used_at = ?1 WHERE id = ?2",
            params![Self::now(), agent_id],
        )?;
        Ok(())
    }

    pub fn create_agent(
        &self,
        name: &str,
        role: &str,
        webhook_url: Option<&str>,
        webhook_events: Option<Vec<String>>,
        webhook_project_ids: Option<Vec<i64>>,
        expires_in_hours: Option<i64>,
        token_project_ids: Option<Vec<i64>>,
    ) -> DbResult<(Agent, String, Option<String>)> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::BadRequest("Name is required.".into()));
        }
        let role = match role.trim() {
            "" => "member",
            "admin" | "member" => role.trim(),
            _ => {
                return Err(DbError::BadRequest(
                    "role must be admin or member.".into(),
                ));
            }
        };
        let url = match webhook_url {
            None => None,
            Some(u) => {
                let cleaned = u.trim();
                if cleaned.is_empty() {
                    None
                } else {
                    crate::http_security::validate_webhook_url(cleaned)
                        .map_err(DbError::BadRequest)?;
                    Some(cleaned.to_string())
                }
            }
        };
        // N4: empty project allowlist would deny everything; reject at creation.
        if let Some(ref ids) = token_project_ids {
            if ids.is_empty() {
                return Err(DbError::BadRequest(
                    "project_ids must not be an empty array.".into(),
                ));
            }
            if ids.iter().any(|id| *id < 1) {
                return Err(DbError::BadRequest(
                    "project_ids must contain positive integers.".into(),
                ));
            }
        }
        let (token, prefix, hash) = Self::generate_agent_token();
        let secret = if url.is_some() {
            Some(Self::generate_webhook_secret())
        } else {
            None
        };
        let token_expires_at = match expires_in_hours {
            None => None,
            Some(h) => {
                if !(1..=8760).contains(&h) {
                    return Err(DbError::BadRequest(
                        "expires_in_hours must be between 1 and 8760.".into(),
                    ));
                }
                let secs = h
                    .checked_mul(3600)
                    .ok_or_else(|| DbError::BadRequest("expires_in_hours overflow".into()))?;
                let when = chrono::Utc::now()
                    .checked_add_signed(chrono::Duration::seconds(secs))
                    .ok_or_else(|| DbError::BadRequest("expires_in_hours overflow".into()))?;
                Some(when.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            }
        };
        let id = Uuid::new_v4().to_string();
        let now = Self::now();
        self.conn.execute(
            "INSERT INTO agents (
               id, name, role, token_prefix, token_hash, created_by, created_at,
               webhook_url, webhook_secret, webhook_events, webhook_project_ids,
               token_expires_at, token_project_ids
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                id,
                trimmed,
                role,
                prefix,
                hash,
                LOCAL_USER_ID,
                now,
                url,
                secret,
                Self::encode_json_opt(&webhook_events),
                Self::encode_json_opt(&webhook_project_ids),
                token_expires_at,
                Self::encode_json_opt(&token_project_ids),
            ],
        )?;
        let agent = self.get_agent_row(&id)?.to_public();
        Ok((agent, token, secret))
    }

    pub fn update_agent_webhook(
        &self,
        agent_id: &str,
        webhook_url: Option<&str>,
        clear: bool,
        rotate_secret: bool,
        webhook_events: Option<Option<Vec<String>>>,
        webhook_project_ids: Option<Option<Vec<i64>>>,
    ) -> DbResult<(Agent, Option<String>)> {
        let mut row = self.get_agent_row(agent_id)?;
        if row.revoked_at.is_some() {
            return Err(DbError::NotFound("Agent not found.".into()));
        }
        let mut new_secret: Option<String> = None;
        if clear {
            row.webhook_url = None;
            row.webhook_secret = None;
        } else if let Some(url) = webhook_url {
            let cleaned = url.trim();
            if cleaned.is_empty() {
                row.webhook_url = None;
                row.webhook_secret = None;
            } else {
                crate::http_security::validate_webhook_url(cleaned)
                    .map_err(DbError::BadRequest)?;
                row.webhook_url = Some(cleaned.to_string());
                if row.webhook_secret.as_ref().map(|s| s.is_empty()).unwrap_or(true) {
                    let secret = Self::generate_webhook_secret();
                    row.webhook_secret = Some(secret.clone());
                    new_secret = Some(secret);
                }
            }
        }
        if rotate_secret {
            if row.webhook_url.is_none() {
                return Err(DbError::BadRequest(
                    "Cannot rotate webhook secret without a webhook_url.".into(),
                ));
            }
            let secret = Self::generate_webhook_secret();
            row.webhook_secret = Some(secret.clone());
            new_secret = Some(secret);
        }
        if let Some(events) = webhook_events {
            row.webhook_events = events;
        }
        if let Some(pids) = webhook_project_ids {
            row.webhook_project_ids = pids;
        }
        self.conn.execute(
            "UPDATE agents SET
               webhook_url = ?1, webhook_secret = ?2,
               webhook_events = ?3, webhook_project_ids = ?4
             WHERE id = ?5",
            params![
                row.webhook_url,
                row.webhook_secret,
                Self::encode_json_opt(&row.webhook_events),
                Self::encode_json_opt(&row.webhook_project_ids),
                agent_id,
            ],
        )?;
        Ok((self.get_agent_row(agent_id)?.to_public(), new_secret))
    }

    pub fn revoke_agent(&self, agent_id: &str) -> DbResult<Agent> {
        let row = self.get_agent_row(agent_id)?;
        if row.revoked_at.is_some() {
            return Err(DbError::NotFound("Agent not found.".into()));
        }
        let now = Self::now();
        self.conn.execute(
            "UPDATE agents SET revoked_at = ?1 WHERE id = ?2",
            params![now, agent_id],
        )?;
        Ok(self.get_agent_row(agent_id)?.to_public())
    }

    pub fn list_active_agent_webhooks(&self) -> DbResult<Vec<AgentRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "{} WHERE revoked_at IS NULL
               AND webhook_url IS NOT NULL AND trim(webhook_url) != ''
               AND webhook_secret IS NOT NULL AND trim(webhook_secret) != ''
             ORDER BY name ASC",
            Self::AGENT_SELECT
        ))?;
        let rows = stmt.query_map([], |row| Self::map_agent_row(row))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }

    pub fn record_webhook_delivery(
        &self,
        agent_id: &str,
        delivery_id: &str,
        event: &str,
        url: &str,
        status_code: Option<u16>,
        ok: bool,
        attempts: u32,
        error: Option<&str>,
        project_id: Option<i64>,
        card_id: Option<i64>,
    ) -> DbResult<WebhookDelivery> {
        let id = Uuid::new_v4().to_string();
        let now = Self::now();
        let err = error.map(|e| {
            // Redact every embedded http(s) URL (userinfo/query), not only whole-string URLs.
            let safe = crate::http_security::redact_urls_in_text(e);
            if safe.len() > 500 {
                safe[..500].to_string()
            } else {
                safe
            }
        });
        // N7: never persist query-string secrets from webhook URLs.
        let safe_url = crate::http_security::redact_url(url);
        self.conn.execute(
            "INSERT INTO webhook_deliveries (
               id, agent_id, delivery_id, event, project_id, card_id, url,
               status_code, ok, attempts, error, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                id,
                agent_id,
                delivery_id,
                event,
                project_id,
                card_id,
                safe_url,
                status_code.map(|s| s as i64),
                if ok { 1 } else { 0 },
                attempts as i64,
                err,
                now,
            ],
        )?;
        self.get_webhook_delivery(&id)
    }

    pub fn get_webhook_delivery(&self, id: &str) -> DbResult<WebhookDelivery> {
        self.conn
            .query_row(
                "SELECT id, agent_id, delivery_id, event, project_id, card_id, url,
                        status_code, ok, attempts, error, created_at
                 FROM webhook_deliveries WHERE id = ?1",
                params![id],
                |row| {
                    Ok(WebhookDelivery {
                        id: row.get(0)?,
                        agent_id: row.get(1)?,
                        delivery_id: row.get(2)?,
                        event: row.get(3)?,
                        project_id: row.get(4)?,
                        card_id: row.get(5)?,
                        url: row.get(6)?,
                        status_code: row.get(7)?,
                        ok: row.get::<_, i64>(8)? != 0,
                        attempts: row.get(9)?,
                        error: row.get(10)?,
                        created_at: row.get(11)?,
                    })
                },
            )
            .map_err(DbError::from)
    }

    pub fn list_webhook_deliveries(
        &self,
        agent_id: &str,
        limit: i64,
    ) -> DbResult<Vec<WebhookDelivery>> {
        let _ = self.get_agent_row(agent_id)?;
        let limit = limit.clamp(1, 100);
        let mut stmt = self.conn.prepare(
            "SELECT id, agent_id, delivery_id, event, project_id, card_id, url,
                    status_code, ok, attempts, error, created_at
             FROM webhook_deliveries
             WHERE agent_id = ?1
             ORDER BY created_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![agent_id, limit], |row| {
            Ok(WebhookDelivery {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                delivery_id: row.get(2)?,
                event: row.get(3)?,
                project_id: row.get(4)?,
                card_id: row.get(5)?,
                url: row.get(6)?,
                status_code: row.get(7)?,
                ok: row.get::<_, i64>(8)? != 0,
                attempts: row.get(9)?,
                error: row.get(10)?,
                created_at: row.get(11)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::CardWriteBody;

    #[test]
    fn wal_mode_and_seed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wal-test.db");
        let db = Db::open(&path).unwrap();
        let mode = db.journal_mode().unwrap().to_lowercase();
        assert_eq!(mode, "wal");
        let projects = db.list_projects().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].name, "General");
        assert_eq!(projects[0].key_prefix.as_deref(), Some("GEN"));
        let cols = db.list_columns(projects[0].id).unwrap();
        assert_eq!(cols.len(), 3);
        assert_eq!(cols[0].slug.as_deref(), Some("todo"));
        assert_eq!(cols[1].slug.as_deref(), Some("in_progress"));
        assert_eq!(cols[2].slug.as_deref(), Some("done"));
    }

    #[test]
    fn card_display_key_and_transitions() {
        let db = Db::open_in_memory().unwrap();
        let project = db.list_projects().unwrap().remove(0);
        let cols = db.list_columns(project.id).unwrap();
        let body = CardWriteBody {
            project_id: Some(project.id),
            title: Some("Ship it".into()),
            description: Some("desc".into()),
            status: Some("todo".into()),
            ..Default::default()
        };
        let card = db.create_card(&body).unwrap();
        assert_eq!(card.display_key.as_deref(), Some("GEN-1"));
        assert!(card.entered_column_at.is_some());
        let transitions = db.list_transitions(card.id).unwrap();
        assert_eq!(transitions.len(), 1);
        assert!(transitions[0].from_column_id.is_none());
        assert_eq!(transitions[0].to_column_id, cols[0].id);

        let moved = db
            .patch_card(
                card.id,
                &CardWriteBody {
                    column_id: Some(cols[1].id.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(moved.status, "in_progress");
        assert!(moved.started_at.is_some());
        assert!(moved.completed_at.is_none());
        let transitions = db.list_transitions(card.id).unwrap();
        assert_eq!(transitions.len(), 2);

        let done = db
            .patch_card(
                card.id,
                &CardWriteBody {
                    column_id: Some(cols[2].id.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(done.status, "done");
        assert!(done.completed_at.is_some());
    }

    #[test]
    fn column_delete_guards() {
        let db = Db::open_in_memory().unwrap();
        let project = db.list_projects().unwrap().remove(0);
        let cols = db.list_columns(project.id).unwrap();

        // Empty non-last column can be deleted.
        db.delete_column(&cols[0].id).unwrap();
        let remaining = db.list_columns(project.id).unwrap();
        assert_eq!(remaining.len(), 2);

        let card = db
            .create_card(&CardWriteBody {
                project_id: Some(project.id),
                title: Some("Blocked col".into()),
                column_id: Some(remaining[0].id.clone()),
                ..Default::default()
            })
            .unwrap();
        let conflict = db.delete_column(&remaining[0].id).unwrap_err();
        assert!(matches!(conflict, DbError::Conflict(_)));
        db.delete_card(card.id).unwrap();

        db.delete_column(&remaining[0].id).unwrap();
        let last = db.list_columns(project.id).unwrap();
        assert_eq!(last.len(), 1);
        let last_err = db.delete_column(&last[0].id).unwrap_err();
        assert!(matches!(last_err, DbError::Conflict(_)));
    }

    /// Simulate a Step 1 DB (no tags/assignees/detail tables, no assignee columns)
    /// and verify Step 2 migrate upgrades without losing cards.
    #[test]
    fn migrates_step1_db_without_losing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("step1.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA foreign_keys=ON;
                 CREATE TABLE projects (
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   name TEXT NOT NULL,
                   created_at TEXT NOT NULL,
                   key_prefix TEXT NOT NULL UNIQUE,
                   next_seq INTEGER NOT NULL DEFAULT 1
                 );
                 CREATE TABLE columns (
                   id TEXT PRIMARY KEY,
                   project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                   name TEXT NOT NULL,
                   slug TEXT,
                   position REAL NOT NULL,
                   wip_limit INTEGER,
                   stage_type TEXT NOT NULL,
                   created_at TEXT NOT NULL
                 );
                 CREATE TABLE cards (
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                   title TEXT NOT NULL,
                   description TEXT NOT NULL DEFAULT '',
                   status TEXT NOT NULL,
                   created_at TEXT NOT NULL,
                   column_id TEXT NOT NULL REFERENCES columns(id),
                   position REAL NOT NULL DEFAULT 1000,
                   display_key TEXT NOT NULL UNIQUE,
                   work_type TEXT NOT NULL DEFAULT 'feature',
                   class_of_service TEXT NOT NULL DEFAULT 'standard',
                   estimate REAL,
                   due_date TEXT,
                   is_blocked INTEGER NOT NULL DEFAULT 0,
                   blocker_reason TEXT,
                   acceptance_criteria TEXT,
                   entered_column_at TEXT NOT NULL,
                   started_at TEXT,
                   completed_at TEXT,
                   updated_at TEXT NOT NULL
                 );
                 CREATE TABLE card_transitions (
                   id TEXT PRIMARY KEY,
                   card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
                   from_column_id TEXT REFERENCES columns(id) ON DELETE SET NULL,
                   to_column_id TEXT NOT NULL REFERENCES columns(id) ON DELETE CASCADE,
                   moved_by_type TEXT NOT NULL,
                   moved_by_id TEXT NOT NULL,
                   moved_at TEXT NOT NULL
                 );
                 INSERT INTO projects (id, name, created_at, key_prefix, next_seq)
                   VALUES (1, 'General', '2026-01-01T00:00:00Z', 'GEN', 2);
                 INSERT INTO columns
                   (id, project_id, name, slug, position, wip_limit, stage_type, created_at)
                   VALUES ('col-todo', 1, 'To Do', 'todo', 1000, NULL, 'backlog',
                           '2026-01-01T00:00:00Z');
                 INSERT INTO cards
                   (id, project_id, title, description, status, created_at, column_id,
                    position, display_key, work_type, class_of_service, estimate, due_date,
                    is_blocked, blocker_reason, acceptance_criteria, entered_column_at,
                    started_at, completed_at, updated_at)
                   VALUES (1, 1, 'Legacy card', '', 'todo', '2026-01-01T00:00:00Z',
                           'col-todo', 1000, 'GEN-1', 'feature', 'standard', NULL, NULL,
                           0, NULL, NULL, '2026-01-01T00:00:00Z', NULL, NULL,
                           '2026-01-01T00:00:00Z');",
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let cards = db.list_cards(Some(1)).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].title, "Legacy card");
        assert_eq!(cards[0].display_key.as_deref(), Some("GEN-1"));
        assert!(cards[0].assignee_type.is_none());

        let tag = db
            .create_tag(1, "backend", "#0B6E4F")
            .expect("tags table available after upgrade");
        let actors = db.list_actors().unwrap();
        assert_eq!(actors.len(), 1);
        assert_eq!(actors[0].actor_id, LOCAL_USER_ID);

        let patched = db
            .patch_card(
                1,
                &CardWriteBody {
                    assignee_type: Some(serde_json::json!("user")),
                    assignee_id: Some(serde_json::json!(LOCAL_USER_ID)),
                    tag_ids: Some(vec![tag.id.clone()]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(patched.assignee_name.as_deref(), Some(LOCAL_USER_EMAIL));
        assert_eq!(patched.tags.len(), 1);
        assert_eq!(patched.tags[0].name, "backend");
    }

    /// Step 2 DB (no agents / webhook_deliveries) upgrades to Step 3 without data loss.
    #[test]
    fn migrates_step2_db_without_losing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("step2.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA foreign_keys=ON;
                 CREATE TABLE projects (
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   name TEXT NOT NULL,
                   created_at TEXT NOT NULL,
                   key_prefix TEXT NOT NULL UNIQUE,
                   next_seq INTEGER NOT NULL DEFAULT 1
                 );
                 CREATE TABLE columns (
                   id TEXT PRIMARY KEY,
                   project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                   name TEXT NOT NULL,
                   slug TEXT,
                   position REAL NOT NULL,
                   wip_limit INTEGER,
                   stage_type TEXT NOT NULL,
                   created_at TEXT NOT NULL
                 );
                 CREATE TABLE cards (
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                   title TEXT NOT NULL,
                   description TEXT NOT NULL DEFAULT '',
                   status TEXT NOT NULL,
                   created_at TEXT NOT NULL,
                   column_id TEXT NOT NULL REFERENCES columns(id),
                   position REAL NOT NULL DEFAULT 1000,
                   display_key TEXT NOT NULL UNIQUE,
                   work_type TEXT NOT NULL DEFAULT 'feature',
                   class_of_service TEXT NOT NULL DEFAULT 'standard',
                   estimate REAL,
                   due_date TEXT,
                   is_blocked INTEGER NOT NULL DEFAULT 0,
                   blocker_reason TEXT,
                   acceptance_criteria TEXT,
                   entered_column_at TEXT NOT NULL,
                   started_at TEXT,
                   completed_at TEXT,
                   updated_at TEXT NOT NULL,
                   assignee_type TEXT,
                   assignee_id TEXT
                 );
                 CREATE TABLE card_transitions (
                   id TEXT PRIMARY KEY,
                   card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
                   from_column_id TEXT REFERENCES columns(id) ON DELETE SET NULL,
                   to_column_id TEXT NOT NULL REFERENCES columns(id) ON DELETE CASCADE,
                   moved_by_type TEXT NOT NULL,
                   moved_by_id TEXT NOT NULL,
                   moved_at TEXT NOT NULL
                 );
                 CREATE TABLE local_users (
                   id TEXT PRIMARY KEY,
                   email TEXT NOT NULL UNIQUE,
                   display_name TEXT NOT NULL,
                   role TEXT NOT NULL DEFAULT 'admin',
                   created_at TEXT NOT NULL
                 );
                 CREATE TABLE tags (
                   id TEXT PRIMARY KEY,
                   project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                   name TEXT NOT NULL,
                   color_hex TEXT NOT NULL,
                   created_at TEXT NOT NULL,
                   UNIQUE (project_id, name)
                 );
                 CREATE TABLE card_tags (
                   card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
                   tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
                   PRIMARY KEY (card_id, tag_id)
                 );
                 CREATE TABLE card_subtasks (
                   id TEXT PRIMARY KEY,
                   card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
                   title TEXT NOT NULL,
                   is_done INTEGER NOT NULL DEFAULT 0,
                   position REAL NOT NULL DEFAULT 1000,
                   created_at TEXT NOT NULL
                 );
                 CREATE TABLE card_comments (
                   id TEXT PRIMARY KEY,
                   card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
                   author_type TEXT NOT NULL,
                   author_id TEXT NOT NULL,
                   body TEXT NOT NULL,
                   created_at TEXT NOT NULL
                 );
                 CREATE TABLE card_dependencies (
                   source_card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
                   target_card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
                   relation_type TEXT NOT NULL,
                   created_at TEXT NOT NULL,
                   PRIMARY KEY (source_card_id, target_card_id, relation_type)
                 );
                 INSERT INTO projects (id, name, created_at, key_prefix, next_seq)
                   VALUES (1, 'General', '2026-01-01T00:00:00Z', 'GEN', 2);
                 INSERT INTO columns
                   (id, project_id, name, slug, position, wip_limit, stage_type, created_at)
                   VALUES ('col-todo', 1, 'To Do', 'todo', 1000, NULL, 'backlog',
                           '2026-01-01T00:00:00Z');
                 INSERT INTO cards
                   (id, project_id, title, description, status, created_at, column_id,
                    position, display_key, work_type, class_of_service, estimate, due_date,
                    is_blocked, blocker_reason, acceptance_criteria, entered_column_at,
                    started_at, completed_at, updated_at)
                   VALUES (1, 1, 'Step2 card', '', 'todo', '2026-01-01T00:00:00Z',
                           'col-todo', 1000, 'GEN-1', 'feature', 'standard', NULL, NULL,
                           0, NULL, NULL, '2026-01-01T00:00:00Z', NULL, NULL,
                           '2026-01-01T00:00:00Z');
                 INSERT INTO local_users (id, email, display_name, role, created_at)
                   VALUES ('00000000-0000-4000-8000-000000000001', 'local@existan.local',
                           'local@existan.local', 'admin', '2026-01-01T00:00:00Z');",
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let cards = db.list_cards(Some(1)).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].title, "Step2 card");

        let (agent, token, _) = db
            .create_agent("Migrated Bot", "member", None, None, None, None, None)
            .unwrap();
        assert!(token.starts_with("existan_ag_"));
        let actors = db.list_actors().unwrap();
        assert!(actors.iter().any(|a| a.actor_id == agent.id));
        assert!(db.list_webhook_deliveries(&agent.id, 10).unwrap().is_empty());
        let metrics = db.project_flow_metrics(1, 14).unwrap();
        assert_eq!(metrics["days"], 14);
        assert_eq!(metrics["summary"]["wip_count"], 1);
    }

    #[test]
    fn tags_assignees_subtasks_comments_dependencies() {
        let db = Db::open_in_memory().unwrap();
        let project = db.list_projects().unwrap().remove(0);
        let tag = db.create_tag(project.id, "urgent", "#BE123C").unwrap();
        assert_eq!(tag.color_hex, "#BE123C");

        let card_a = db
            .create_card(&CardWriteBody {
                project_id: Some(project.id),
                title: Some("Card A".into()),
                assignee_type: Some(serde_json::json!("user")),
                assignee_id: Some(serde_json::json!(LOCAL_USER_ID)),
                tag_ids: Some(vec![tag.id.clone()]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(card_a.assignee_name.as_deref(), Some(LOCAL_USER_EMAIL));
        assert_eq!(card_a.tags.len(), 1);
        assert_eq!(card_a.subtask_total_count, Some(0));

        let card_b = db
            .create_card(&CardWriteBody {
                project_id: Some(project.id),
                title: Some("Card B".into()),
                ..Default::default()
            })
            .unwrap();

        let s1 = db.create_subtask(card_a.id, "Write tests", None).unwrap();
        let _s2 = db.create_subtask(card_a.id, "Ship docs", None).unwrap();
        db.patch_subtask(card_a.id, &s1.id, None, Some(true), None)
            .unwrap();
        let comment = db
            .create_comment(card_a.id, "Looks good from local.")
            .unwrap();
        assert_eq!(comment.author_name.as_deref(), Some(LOCAL_USER_EMAIL));

        let dep = db
            .create_dependency(card_a.id, card_a.id, card_b.id, "blocks")
            .unwrap();
        assert_eq!(dep.relation_type, "blocks");
        assert!(dep.direction.is_none());

        let enriched = db.get_card(card_a.id).unwrap();
        assert_eq!(enriched.subtask_done_count, Some(1));
        assert_eq!(enriched.subtask_total_count, Some(2));
        assert_eq!(enriched.comment_count, Some(1));

        let deps = db.list_dependencies(card_a.id).unwrap();
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].direction.as_deref(), Some("outgoing"));
        assert_eq!(deps[0].peer_display_key.as_deref(), Some("GEN-2"));

        let incoming = db.list_dependencies(card_b.id).unwrap();
        assert_eq!(incoming[0].direction.as_deref(), Some("incoming"));

        db.delete_dependency(card_a.id, card_a.id, card_b.id, "blocks")
            .unwrap();
        assert!(db.list_dependencies(card_a.id).unwrap().is_empty());
    }

    #[test]
    fn n8_malformed_token_expiry_fails_closed() {
        let db = Db::open_in_memory().unwrap();
        let (agent, token, _) = db
            .create_agent("Expiring", "member", None, None, None, None, None)
            .unwrap();
        db.conn
            .execute(
                "UPDATE agents SET token_expires_at = ?1 WHERE id = ?2",
                params!["not-a-date", agent.id],
            )
            .unwrap();
        let err = db.resolve_agent_token(&token).unwrap_err();
        assert!(matches!(err, DbError::Unauthorized(_)), "{err:?}");
    }

    #[test]
    fn webhook_delivery_error_redacts_embedded_urls() {
        let db = Db::open_in_memory().unwrap();
        let (agent, _, _) = db
            .create_agent("HookBot", "member", None, None, None, None, None)
            .unwrap();
        let err = "error sending request for url (https://user:pass@hook.example.com/path?token=secret): connection refused";
        let delivery = db
            .record_webhook_delivery(
                &agent.id,
                "deliv-1",
                "card.created",
                "https://hook.example.com/path?token=secret",
                None,
                false,
                1,
                Some(err),
                None,
                None,
            )
            .unwrap();
        let stored = delivery.error.as_deref().unwrap_or("");
        assert!(!stored.contains("pass"), "{stored}");
        assert!(!stored.contains("token=secret"), "{stored}");
        assert!(!stored.contains("user:"), "{stored}");
        assert!(stored.contains("hook.example.com"), "{stored}");
        assert!(!delivery.url.contains("token=secret"), "{}", delivery.url);
    }
}
