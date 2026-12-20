//! One-shot Supabase PostgREST -> SQLite importer (`existan import-supabase`).

use crate::console::emit_event;
use crate::db::{Db, DbError, DbResult};
use rusqlite::params;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

pub const IMPORT_TABLES: &[&str] = &[
    "projects",
    "columns",
    "cards",
    "card_transitions",
    "tags",
    "card_tags",
    "card_subtasks",
    "card_comments",
    "card_dependencies",
    "agents",
];

const PAGE_SIZE: usize = 1000;

#[derive(Debug, Clone)]
pub struct ImportConfig {
    pub db_path: String,
    pub supabase_url: String,
    pub service_key: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TableImportStat {
    pub table: String,
    pub rows: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub dry_run: bool,
    pub tables: Vec<TableImportStat>,
}

impl ImportReport {
    pub fn print_summary(&self) {
        let mode = if self.dry_run { "dry-run" } else { "import" };
        println!("Supabase -> SQLite ({mode})");
        for t in &self.tables {
            println!("  {:>4}  {}", t.rows, t.table);
        }
        let total: usize = self.tables.iter().map(|t| t.rows).sum();
        println!("  ----");
        println!("  {:>4}  total rows", total);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

pub type ImportResult<T> = Result<T, ImportError>;

pub fn parse_import_args<I>(args: I) -> ImportResult<ImportConfig>
where
    I: IntoIterator<Item = String>,
{
    let mut db_path: Option<String> = None;
    let mut url: Option<String> = None;
    let mut service_key: Option<String> = None;
    let mut dry_run = false;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--db" => {
                db_path = Some(require_value("--db", iter.next())?);
            }
            "--url" => {
                url = Some(require_value("--url", iter.next())?);
            }
            "--service-key" => {
                service_key = Some(require_value("--service-key", iter.next())?);
            }
            "-h" | "--help" => {
                return Err(ImportError::Message(import_help().into()));
            }
            other => {
                return Err(ImportError::Message(format!(
                    "Unknown import-supabase argument: {other}\n{}",
                    import_help()
                )));
            }
        }
    }

    let db_path = db_path
        .or_else(|| std::env::var("EXISTAN_DB_PATH").ok())
        .unwrap_or_else(|| "existan.db".into());
    let supabase_url = url
        .or_else(|| std::env::var("SUPABASE_URL").ok())
        .ok_or_else(|| {
            ImportError::Message(
                "Missing Supabase URL (pass --url or set SUPABASE_URL).".into(),
            )
        })?;
    let service_key = service_key
        .or_else(|| std::env::var("SUPABASE_SERVICE_ROLE_KEY").ok())
        .ok_or_else(|| {
            ImportError::Message(
                "Missing service role key (pass --service-key or set SUPABASE_SERVICE_ROLE_KEY)."
                    .into(),
            )
        })?;

    Ok(ImportConfig {
        db_path,
        supabase_url: supabase_url.trim_end_matches('/').to_string(),
        service_key,
        dry_run,
    })
}

fn require_value(flag: &str, value: Option<String>) -> ImportResult<String> {
    value
        .filter(|v| !v.is_empty() && !v.starts_with('-'))
        .ok_or_else(|| ImportError::Message(format!("Missing value for {flag}")))
}

pub fn import_help() -> &'static str {
    "Usage: existan import-supabase [options]\n\
     \n\
     Options:\n\
       --db <path>              SQLite path (default: EXISTAN_DB_PATH or existan.db)\n\
       --url <SUPABASE_URL>     Supabase project URL\n\
       --service-key <key>      SUPABASE_SERVICE_ROLE_KEY\n\
       --dry-run                Fetch and count rows; do not write SQLite\n\
       -h, --help               Show this help\n\
     \n\
     Env fallbacks: EXISTAN_DB_PATH, SUPABASE_URL, SUPABASE_SERVICE_ROLE_KEY"
}

pub async fn run_import(cfg: ImportConfig) -> ImportResult<ImportReport> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()?;

    let mode = if cfg.dry_run { "dry-run" } else { "import" };
    emit_event(
        "[IMPORT]",
        format!("starting {mode} from {}", cfg.supabase_url),
    );

    let mut fetched: Vec<(String, Vec<Value>)> = Vec::new();
    for table in IMPORT_TABLES {
        emit_event("[IMPORT]", format!("fetching {table} ..."));
        let rows = fetch_all_rows(&client, &cfg.supabase_url, &cfg.service_key, table).await?;
        emit_event(
            "[IMPORT]",
            format!("fetched {table}: {} rows", rows.len()),
        );
        fetched.push(((*table).to_string(), rows));
    }

    let mut report = ImportReport {
        dry_run: cfg.dry_run,
        tables: fetched
            .iter()
            .map(|(t, rows)| TableImportStat {
                table: t.clone(),
                rows: rows.len(),
            })
            .collect(),
    };

    if cfg.dry_run {
        emit_event("[IMPORT]", "dry-run complete (no SQLite writes)");
        return Ok(report);
    }

    emit_event(
        "[IMPORT]",
        format!("writing upserts to {}", cfg.db_path),
    );
    let db = Db::open_for_import(Path::new(&cfg.db_path))?;
    db.import_supabase_tables(&fetched)?;
    emit_event("[IMPORT]", "sqlite transaction committed; sequences reset");
    report.dry_run = false;
    Ok(report)
}

async fn fetch_all_rows(
    client: &reqwest::Client,
    base_url: &str,
    service_key: &str,
    table: &str,
) -> ImportResult<Vec<Value>> {
    let mut all = Vec::new();
    let mut offset = 0usize;
    loop {
        let url = format!(
            "{base_url}/rest/v1/{table}?select=*&limit={PAGE_SIZE}&offset={offset}"
        );
        let end = offset + PAGE_SIZE - 1;
        let resp = client
            .get(&url)
            .header("apikey", service_key)
            .header("Authorization", format!("Bearer {service_key}"))
            .header("Accept", "application/json")
            .header("Range-Unit", "items")
            .header("Range", format!("{offset}-{end}"))
            .header("Prefer", "count=exact")
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() && status.as_u16() != 206 {
            let body = resp.text().await.unwrap_or_default();
            return Err(ImportError::Message(format!(
                "PostgREST {table} failed ({status}): {body}"
            )));
        }

        let rows: Vec<Value> = resp.json().await?;
        let n = rows.len();
        all.extend(rows);
        if n < PAGE_SIZE {
            break;
        }
        offset += PAGE_SIZE;
    }
    Ok(all)
}

impl Db {
    /// Upsert fetched PostgREST rows inside one transaction; reset AUTOINCREMENT sequences.
    pub fn import_supabase_tables(&self, tables: &[(String, Vec<Value>)]) -> DbResult<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> DbResult<()> {
            for (table, rows) in tables {
                match table.as_str() {
                    "projects" => {
                        for row in rows {
                            self.upsert_project_row(row)?;
                        }
                    }
                    "columns" => {
                        for row in rows {
                            self.upsert_column_row(row)?;
                        }
                    }
                    "cards" => {
                        for row in rows {
                            self.upsert_card_row(row)?;
                        }
                    }
                    "card_transitions" => {
                        for row in rows {
                            self.upsert_transition_row(row)?;
                        }
                    }
                    "tags" => {
                        for row in rows {
                            self.upsert_tag_row(row)?;
                        }
                    }
                    "card_tags" => {
                        for row in rows {
                            self.upsert_card_tag_row(row)?;
                        }
                    }
                    "card_subtasks" => {
                        for row in rows {
                            self.upsert_subtask_row(row)?;
                        }
                    }
                    "card_comments" => {
                        for row in rows {
                            self.upsert_comment_row(row)?;
                        }
                    }
                    "card_dependencies" => {
                        for row in rows {
                            self.upsert_dependency_row(row)?;
                        }
                    }
                    "agents" => {
                        for row in rows {
                            self.upsert_agent_row(row)?;
                        }
                    }
                    other => {
                        return Err(DbError::BadRequest(format!(
                            "Unsupported import table: {other}"
                        )));
                    }
                }
            }
            self.reset_sqlite_sequences()?;
            Ok(())
        })();

        match result {
            Ok(()) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    fn reset_sqlite_sequences(&self) -> DbResult<()> {
        // Keep AUTOINCREMENT counters and project next_seq aligned with imported ids/keys.
        let max_project: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM projects", [], |r| r.get(0))?;
        let max_card: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM cards", [], |r| r.get(0))?;

        // sqlite_sequence is created by SQLite on first AUTOINCREMENT insert.
        let seq_exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='sqlite_sequence'",
            [],
            |r| r.get(0),
        )?;
        if seq_exists > 0 {
            self.conn
                .execute("DELETE FROM sqlite_sequence WHERE name IN ('projects', 'cards')", [])?;
            if max_project > 0 {
                self.conn.execute(
                    "INSERT INTO sqlite_sequence(name, seq) VALUES ('projects', ?1)",
                    params![max_project],
                )?;
            }
            if max_card > 0 {
                self.conn.execute(
                    "INSERT INTO sqlite_sequence(name, seq) VALUES ('cards', ?1)",
                    params![max_card],
                )?;
            }
        }

        // Ensure next_seq is at least one past the highest numeric suffix in display_key.
        let mut stmt = self
            .conn
            .prepare("SELECT id, key_prefix, next_seq FROM projects")?;
        let projects: Vec<(i64, String, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        for (id, prefix, next_seq) in projects {
            let max_num: i64 = self.conn.query_row(
                "SELECT COALESCE(MAX(CAST(substr(display_key, length(?1) + 2) AS INTEGER)), 0)
                 FROM cards
                 WHERE project_id = ?2
                   AND display_key LIKE (?1 || '-%')
                   AND substr(display_key, length(?1) + 2) GLOB '[0-9]*'",
                params![prefix, id],
                |r| r.get(0),
            )?;
            let desired = (max_num + 1).max(next_seq).max(1);
            self.conn.execute(
                "UPDATE projects SET next_seq = ?1 WHERE id = ?2",
                params![desired, id],
            )?;
        }
        Ok(())
    }

    fn upsert_project_row(&self, row: &Value) -> DbResult<()> {
        let id = json_i64(row, "id")?;
        let name = json_str(row, "name")?.unwrap_or_else(|| "Untitled".into());
        let created_at = json_str(row, "created_at")?.unwrap_or_else(Self::now);
        let key_prefix = json_str(row, "key_prefix")?.unwrap_or_else(|| "PRJ".into());
        let next_seq = json_i64_opt(row, "next_seq").unwrap_or(1).max(1);
        self.conn.execute(
            "INSERT INTO projects (id, name, created_at, key_prefix, next_seq)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               created_at = excluded.created_at,
               key_prefix = excluded.key_prefix,
               next_seq = excluded.next_seq",
            params![id, name, created_at, key_prefix, next_seq],
        )?;
        Ok(())
    }

    fn upsert_column_row(&self, row: &Value) -> DbResult<()> {
        let id = json_str(row, "id")?.ok_or_else(|| DbError::BadRequest("column.id required".into()))?;
        let project_id = json_i64(row, "project_id")?;
        let name = json_str(row, "name")?.unwrap_or_else(|| "Column".into());
        let slug = json_str(row, "slug")?;
        let position = json_f64(row, "position").unwrap_or(1000.0);
        let wip_limit = json_i64_opt(row, "wip_limit");
        let stage_type = json_str(row, "stage_type")?.unwrap_or_else(|| "backlog".into());
        let created_at = json_str(row, "created_at")?.unwrap_or_else(Self::now);
        self.conn.execute(
            "INSERT INTO columns
               (id, project_id, name, slug, position, wip_limit, stage_type, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               project_id = excluded.project_id,
               name = excluded.name,
               slug = excluded.slug,
               position = excluded.position,
               wip_limit = excluded.wip_limit,
               stage_type = excluded.stage_type,
               created_at = excluded.created_at",
            params![id, project_id, name, slug, position, wip_limit, stage_type, created_at],
        )?;
        Ok(())
    }

    fn upsert_card_row(&self, row: &Value) -> DbResult<()> {
        let id = json_i64(row, "id")?;
        let project_id = json_i64(row, "project_id")?;
        let title = json_str(row, "title")?.unwrap_or_else(|| "Untitled".into());
        let description = json_str(row, "description")?.unwrap_or_default();
        let status = json_str(row, "status")?.unwrap_or_else(|| "todo".into());
        let created_at = json_str(row, "created_at")?.unwrap_or_else(Self::now);
        let column_id = json_str(row, "column_id")?
            .ok_or_else(|| DbError::BadRequest(format!("card {id}: column_id required")))?;
        let position = json_f64(row, "position").unwrap_or(1000.0);
        let display_key = json_str(row, "display_key")?.unwrap_or_else(|| format!("IMP-{id}"));
        let work_type = json_str(row, "work_type")?.unwrap_or_else(|| "feature".into());
        let class_of_service = json_str(row, "class_of_service")?.unwrap_or_else(|| "standard".into());
        let estimate = json_f64_opt(row, "estimate");
        let due_date = json_str(row, "due_date")?;
        let is_blocked = json_bool(row, "is_blocked").unwrap_or(false);
        let blocker_reason = json_str(row, "blocker_reason")?;
        let acceptance_criteria = json_str(row, "acceptance_criteria")?;
        let entered_column_at = json_str(row, "entered_column_at")?.unwrap_or_else(|| created_at.clone());
        let started_at = json_str(row, "started_at")?;
        let completed_at = json_str(row, "completed_at")?;
        let updated_at = json_str(row, "updated_at")?.unwrap_or_else(|| created_at.clone());
        let assignee_type = json_str(row, "assignee_type")?;
        let assignee_id = json_str(row, "assignee_id")?;

        self.conn.execute(
            "INSERT INTO cards (
               id, project_id, title, description, status, created_at, column_id, position,
               display_key, work_type, class_of_service, estimate, due_date, is_blocked,
               blocker_reason, acceptance_criteria, entered_column_at, started_at,
               completed_at, updated_at, assignee_type, assignee_id
             ) VALUES (
               ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22
             )
             ON CONFLICT(id) DO UPDATE SET
               project_id = excluded.project_id,
               title = excluded.title,
               description = excluded.description,
               status = excluded.status,
               created_at = excluded.created_at,
               column_id = excluded.column_id,
               position = excluded.position,
               display_key = excluded.display_key,
               work_type = excluded.work_type,
               class_of_service = excluded.class_of_service,
               estimate = excluded.estimate,
               due_date = excluded.due_date,
               is_blocked = excluded.is_blocked,
               blocker_reason = excluded.blocker_reason,
               acceptance_criteria = excluded.acceptance_criteria,
               entered_column_at = excluded.entered_column_at,
               started_at = excluded.started_at,
               completed_at = excluded.completed_at,
               updated_at = excluded.updated_at,
               assignee_type = excluded.assignee_type,
               assignee_id = excluded.assignee_id",
            params![
                id,
                project_id,
                title,
                description,
                status,
                created_at,
                column_id,
                position,
                display_key,
                work_type,
                class_of_service,
                estimate,
                due_date,
                if is_blocked { 1 } else { 0 },
                blocker_reason,
                acceptance_criteria,
                entered_column_at,
                started_at,
                completed_at,
                updated_at,
                assignee_type,
                assignee_id,
            ],
        )?;
        Ok(())
    }

    fn upsert_transition_row(&self, row: &Value) -> DbResult<()> {
        let id = json_str(row, "id")?.ok_or_else(|| DbError::BadRequest("transition.id required".into()))?;
        let card_id = json_i64(row, "card_id")?;
        let from_column_id = json_str(row, "from_column_id")?;
        let to_column_id = json_str(row, "to_column_id")?
            .ok_or_else(|| DbError::BadRequest("transition.to_column_id required".into()))?;
        let moved_by_type = json_str(row, "moved_by_type")?.unwrap_or_else(|| "user".into());
        let moved_by_id = json_str(row, "moved_by_id")?.unwrap_or_else(|| "unknown".into());
        let moved_at = json_str(row, "moved_at")?.unwrap_or_else(Self::now);
        self.conn.execute(
            "INSERT INTO card_transitions
               (id, card_id, from_column_id, to_column_id, moved_by_type, moved_by_id, moved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               card_id = excluded.card_id,
               from_column_id = excluded.from_column_id,
               to_column_id = excluded.to_column_id,
               moved_by_type = excluded.moved_by_type,
               moved_by_id = excluded.moved_by_id,
               moved_at = excluded.moved_at",
            params![id, card_id, from_column_id, to_column_id, moved_by_type, moved_by_id, moved_at],
        )?;
        Ok(())
    }

    fn upsert_tag_row(&self, row: &Value) -> DbResult<()> {
        let id = json_str(row, "id")?.ok_or_else(|| DbError::BadRequest("tag.id required".into()))?;
        let project_id = json_i64(row, "project_id")?;
        let name = json_str(row, "name")?.unwrap_or_else(|| "tag".into());
        let color_hex = json_str(row, "color_hex")?.unwrap_or_else(|| "#888888".into());
        let created_at = json_str(row, "created_at")?.unwrap_or_else(Self::now);
        self.conn.execute(
            "INSERT INTO tags (id, project_id, name, color_hex, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               project_id = excluded.project_id,
               name = excluded.name,
               color_hex = excluded.color_hex,
               created_at = excluded.created_at",
            params![id, project_id, name, color_hex, created_at],
        )?;
        Ok(())
    }

    fn upsert_card_tag_row(&self, row: &Value) -> DbResult<()> {
        let card_id = json_i64(row, "card_id")?;
        let tag_id = json_str(row, "tag_id")?
            .ok_or_else(|| DbError::BadRequest("card_tags.tag_id required".into()))?;
        self.conn.execute(
            "INSERT INTO card_tags (card_id, tag_id) VALUES (?1, ?2)
             ON CONFLICT(card_id, tag_id) DO NOTHING",
            params![card_id, tag_id],
        )?;
        Ok(())
    }

    fn upsert_subtask_row(&self, row: &Value) -> DbResult<()> {
        let id = json_str(row, "id")?.ok_or_else(|| DbError::BadRequest("subtask.id required".into()))?;
        let card_id = json_i64(row, "card_id")?;
        let title = json_str(row, "title")?.unwrap_or_else(|| "Subtask".into());
        let is_done = json_bool(row, "is_done").unwrap_or(false);
        let position = json_f64(row, "position").unwrap_or(1000.0);
        let created_at = json_str(row, "created_at")?.unwrap_or_else(Self::now);
        self.conn.execute(
            "INSERT INTO card_subtasks
               (id, card_id, title, is_done, position, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               card_id = excluded.card_id,
               title = excluded.title,
               is_done = excluded.is_done,
               position = excluded.position,
               created_at = excluded.created_at",
            params![id, card_id, title, if is_done { 1 } else { 0 }, position, created_at],
        )?;
        Ok(())
    }

    fn upsert_comment_row(&self, row: &Value) -> DbResult<()> {
        let id = json_str(row, "id")?.ok_or_else(|| DbError::BadRequest("comment.id required".into()))?;
        let card_id = json_i64(row, "card_id")?;
        let author_type = json_str(row, "author_type")?.unwrap_or_else(|| "user".into());
        let author_id = json_str(row, "author_id")?.unwrap_or_else(|| "unknown".into());
        let body = json_str(row, "body")?.unwrap_or_default();
        let created_at = json_str(row, "created_at")?.unwrap_or_else(Self::now);
        self.conn.execute(
            "INSERT INTO card_comments
               (id, card_id, author_type, author_id, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               card_id = excluded.card_id,
               author_type = excluded.author_type,
               author_id = excluded.author_id,
               body = excluded.body,
               created_at = excluded.created_at",
            params![id, card_id, author_type, author_id, body, created_at],
        )?;
        Ok(())
    }

    fn upsert_dependency_row(&self, row: &Value) -> DbResult<()> {
        let source_card_id = json_i64(row, "source_card_id")?;
        let target_card_id = json_i64(row, "target_card_id")?;
        let relation_type = json_str(row, "relation_type")?.unwrap_or_else(|| "relates_to".into());
        let created_at = json_str(row, "created_at")?.unwrap_or_else(Self::now);
        self.conn.execute(
            "INSERT INTO card_dependencies
               (source_card_id, target_card_id, relation_type, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(source_card_id, target_card_id, relation_type) DO UPDATE SET
               created_at = excluded.created_at",
            params![source_card_id, target_card_id, relation_type, created_at],
        )?;
        Ok(())
    }

    fn upsert_agent_row(&self, row: &Value) -> DbResult<()> {
        let id = json_str(row, "id")?.ok_or_else(|| DbError::BadRequest("agent.id required".into()))?;
        let name = json_str(row, "name")?.unwrap_or_else(|| "agent".into());
        let role = json_str(row, "role")?.unwrap_or_else(|| "member".into());
        let token_prefix = json_str(row, "token_prefix")?.unwrap_or_else(|| "existan_ag_".into());
        let token_hash = json_str(row, "token_hash")?
            .ok_or_else(|| DbError::BadRequest("agent.token_hash required".into()))?;
        let created_by = json_str(row, "created_by")?;
        let created_at = json_str(row, "created_at")?.unwrap_or_else(Self::now);
        let last_used_at = json_str(row, "last_used_at")?;
        let revoked_at = json_str(row, "revoked_at")?;
        let webhook_url = json_str(row, "webhook_url")?;
        let webhook_secret = json_str(row, "webhook_secret")?;
        let webhook_events = json_text_or_json(row, "webhook_events");
        let webhook_project_ids = json_text_or_json(row, "webhook_project_ids");
        self.conn.execute(
            "INSERT INTO agents (
               id, name, role, token_prefix, token_hash, created_by, created_at,
               last_used_at, revoked_at, webhook_url, webhook_secret,
               webhook_events, webhook_project_ids
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               role = excluded.role,
               token_prefix = excluded.token_prefix,
               token_hash = excluded.token_hash,
               created_by = excluded.created_by,
               created_at = excluded.created_at,
               last_used_at = excluded.last_used_at,
               revoked_at = excluded.revoked_at,
               webhook_url = excluded.webhook_url,
               webhook_secret = excluded.webhook_secret,
               webhook_events = excluded.webhook_events,
               webhook_project_ids = excluded.webhook_project_ids",
            params![
                id,
                name,
                role,
                token_prefix,
                token_hash,
                created_by,
                created_at,
                last_used_at,
                revoked_at,
                webhook_url,
                webhook_secret,
                webhook_events,
                webhook_project_ids,
            ],
        )?;
        Ok(())
    }
}

fn json_i64(row: &Value, key: &str) -> DbResult<i64> {
    row.get(key)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().map(|u| u as i64))
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .ok_or_else(|| DbError::BadRequest(format!("Missing/invalid integer field: {key}")))
}

fn json_i64_opt(row: &Value, key: &str) -> Option<i64> {
    let v = row.get(key)?;
    if v.is_null() {
        return None;
    }
    v.as_i64()
        .or_else(|| v.as_u64().map(|u| u as i64))
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn json_f64(row: &Value, key: &str) -> Option<f64> {
    let v = row.get(key)?;
    if v.is_null() {
        return None;
    }
    v.as_f64()
        .or_else(|| v.as_i64().map(|i| i as f64))
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn json_f64_opt(row: &Value, key: &str) -> Option<f64> {
    json_f64(row, key)
}

fn json_str(row: &Value, key: &str) -> DbResult<Option<String>> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(Value::Bool(b)) => Ok(Some(b.to_string())),
        Some(other) => Ok(Some(other.to_string())),
    }
}

fn json_bool(row: &Value, key: &str) -> Option<bool> {
    let v = row.get(key)?;
    if v.is_null() {
        return None;
    }
    v.as_bool().or_else(|| match v.as_i64() {
        Some(0) => Some(false),
        Some(_) => Some(true),
        None => v.as_str().map(|s| matches!(s, "true" | "1" | "t" | "yes")),
    })
}

fn json_text_or_json(row: &Value, key: &str) -> Option<String> {
    match row.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_dry_run_and_env_fallbacks() {
        std::env::set_var("SUPABASE_URL", "https://example.supabase.co");
        std::env::set_var("SUPABASE_SERVICE_ROLE_KEY", "svc-secret");
        let cfg = parse_import_args(vec![
            "--db".into(),
            "/tmp/x.db".into(),
            "--dry-run".into(),
        ])
        .unwrap();
        assert!(cfg.dry_run);
        assert_eq!(cfg.db_path, "/tmp/x.db");
        assert_eq!(cfg.supabase_url, "https://example.supabase.co");
        assert_eq!(cfg.service_key, "svc-secret");
        std::env::remove_var("SUPABASE_URL");
        std::env::remove_var("SUPABASE_SERVICE_ROLE_KEY");
    }
}
