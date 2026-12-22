//! JSON shapes matching `kanban.py` + `web/src/types.ts`.

use serde::de::{DeserializeOwned, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Preserve JSON null as `Some(Value::Null)` so PATCH can clear fields.
/// Missing keys still deserialize as `None` via `#[serde(default)]`.
fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: DeserializeOwned,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

pub const LOCAL_USER_ID: &str = "00000000-0000-4000-8000-000000000001";
pub const LOCAL_USER_EMAIL: &str = "local@existan.local";
pub const AGENT_TOKEN_PREFIX: &str = "existan_ag_";

/// Authenticated actor for mutations / webhook attribution.
#[derive(Debug, Clone)]
pub struct RequestActor {
    pub actor_type: String,
    pub id: String,
    pub name: String,
    pub role: String,
    /// Optional project allowlist for scoped agent tokens (L8). `None` = all projects.
    pub project_scope: Option<Vec<i64>>,
}

impl RequestActor {
    pub fn local_user() -> Self {
        Self {
            actor_type: "user".into(),
            id: LOCAL_USER_ID.into(),
            name: LOCAL_USER_EMAIL.into(),
            role: "admin".into(),
            project_scope: None,
        }
    }

    pub fn from_user(user: &AuthUser) -> Self {
        Self {
            actor_type: "user".into(),
            id: user.id.clone(),
            name: user.display_name.clone(),
            role: user.role.clone(),
            project_scope: None,
        }
    }

    pub fn allows_project(&self, project_id: i64) -> bool {
        match &self.project_scope {
            // None = unrestricted. Some([]) = explicitly empty allowlist (deny all).
            None => true,
            Some(ids) => !ids.is_empty() && ids.contains(&project_id),
        }
    }

    pub fn is_agent(&self) -> bool {
        self.actor_type == "agent"
    }

    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }

    pub fn is_member_or_admin(&self) -> bool {
        self.role == "admin" || self.role == "member"
    }

    pub fn can_write_board(&self) -> bool {
        self.is_member_or_admin()
    }

    /// Stable claim holder key: `user:<id>` or `agent:<id>`.
    pub fn claim_key(&self) -> String {
        format!("{}:{}", self.actor_type, self.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthUser {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub is_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// Present only for server-side password verification; never serialize.
    #[serde(skip)]
    pub password_hash: Option<String>,
}

impl AuthUser {
    pub fn to_public_json(&self) -> Value {
        serde_json::json!({
            "id": self.id,
            "email": self.email,
            "display_name": self.display_name,
            "role": self.role,
            "is_active": self.is_active,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteRow {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    pub expires_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,
    pub has_webhook_secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_events: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_project_ids: Option<Vec<i64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookDelivery {
    pub id: String,
    pub agent_id: String,
    pub delivery_id: String,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_id: Option<i64>,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_code: Option<i64>,
    pub ok: bool,
    pub attempts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// Internal agent row including secrets (never serialize to clients).
#[derive(Debug, Clone)]
pub struct AgentRow {
    pub id: String,
    pub name: String,
    pub role: String,
    pub token_prefix: String,
    pub token_hash: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
    pub webhook_url: Option<String>,
    pub webhook_secret: Option<String>,
    pub webhook_events: Option<Vec<String>>,
    pub webhook_project_ids: Option<Vec<i64>>,
    pub token_expires_at: Option<String>,
    pub token_project_ids: Option<Vec<i64>>,
}

impl AgentRow {
    pub fn to_public(&self) -> Agent {
        Agent {
            id: self.id.clone(),
            name: self.name.clone(),
            role: self.role.clone(),
            token_prefix: Some(self.token_prefix.clone()),
            created_at: Some(self.created_at.clone()),
            last_used_at: self.last_used_at.clone(),
            revoked_at: self.revoked_at.clone(),
            webhook_url: self.webhook_url.clone(),
            has_webhook_secret: self
                .webhook_secret
                .as_ref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false),
            webhook_events: self.webhook_events.clone(),
            webhook_project_ids: self.webhook_project_ids.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_seq: Option<i64>,
    /// Shared project description (empty string when unset).
    #[serde(default)]
    pub description: String,
    /// ISO-8601 UTC timestamp when archived; null/omitted when active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    /// Convenience mirror of `archived_at.is_some()`.
    #[serde(default)]
    pub archived: bool,
    /// Per-user hide flag (current actor).
    #[serde(default)]
    pub hidden: bool,
    /// Per-user display order (current actor); falls back to project id.
    #[serde(default)]
    pub position: i64,
    /// Install-level custom field values (JSON object; `{}` when empty).
    #[serde(default = "empty_object")]
    pub metadata: Value,
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomFieldEntity {
    Project,
    Card,
}

impl CustomFieldEntity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Card => "card",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomFieldType {
    Text,
    Url,
    Number,
    Boolean,
    Select,
}

impl CustomFieldType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Url => "url",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Select => "select",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomFieldDefinition {
    pub id: i64,
    pub entity_type: CustomFieldEntity,
    pub key: String,
    pub label: String,
    pub field_type: CustomFieldType,
    #[serde(default)]
    pub options: Vec<String>,
    pub required: bool,
    pub show_on_card: bool,
    pub position: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardColumn {
    pub id: String,
    pub project_id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub position: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wip_limit: Option<i64>,
    pub stage_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardTag {
    pub id: String,
    pub name: String,
    pub color_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectTag {
    pub id: String,
    pub project_id: i64,
    pub name: String,
    pub color_hex: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardSubtask {
    pub id: String,
    pub card_id: i64,
    pub title: String,
    pub is_done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardComment {
    pub id: String,
    pub card_id: i64,
    pub author_type: String,
    pub author_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_name: Option<String>,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardDependency {
    pub source_card_id: i64,
    pub target_card_id: i64,
    pub relation_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_card_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_display_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Card {
    pub id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<i64>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_of_service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_blocked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acceptance_criteria: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entered_column_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    pub assignee_type: Option<String>,
    pub assignee_id: Option<String>,
    pub assignee_name: Option<String>,
    #[serde(default)]
    pub tags: Vec<CardTag>,
    pub subtask_done_count: Option<i64>,
    pub subtask_total_count: Option<i64>,
    pub comment_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage_type: Option<String>,
    /// Install-level custom field values (JSON object; `{}` when empty).
    #[serde(default = "empty_object")]
    pub metadata: Value,
    /// Active lease holder key (`user:<id>` / `agent:<id>`); may linger after expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_by: Option<String>,
    /// Human-readable holder name (agent name or user display name/email).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_by_label: Option<String>,
    /// When the current (or last) lease was taken (ISO-8601 UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    /// Lease expiry (ISO-8601 UTC). Expired leases are treated as unclaimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    /// True when `claimed_by` is set and `lease_expires_at` is still in the future.
    #[serde(default)]
    pub is_claimed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardTransition {
    pub id: String,
    pub card_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_column_id: Option<String>,
    pub to_column_id: String,
    pub moved_by_type: String,
    pub moved_by_id: String,
    pub moved_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssignableActor {
    pub actor_type: String,
    pub actor_id: String,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateProjectBody {
    pub name: String,
    pub key_prefix: Option<String>,
    pub description: Option<String>,
    /// Full custom-field object on create. Missing keys for required fields → 400.
    pub metadata: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct PatchProjectBody {
    pub name: Option<String>,
    pub key_prefix: Option<String>,
    pub description: Option<String>,
    /// `true` archives (sets archived_at); `false` unarchives (clears it).
    pub archived: Option<bool>,
    /// When present, merge into existing project metadata (UI sends full object).
    /// Omit to leave metadata unchanged (e.g. archive-only PATCH).
    pub metadata: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct CreateCustomFieldBody {
    pub entity_type: String,
    pub label: String,
    pub key: Option<String>,
    pub field_type: String,
    pub options: Option<Vec<String>>,
    pub required: Option<bool>,
    pub show_on_card: Option<bool>,
    pub position: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
pub struct PatchCustomFieldBody {
    pub label: Option<String>,
    pub options: Option<Vec<String>>,
    pub required: Option<bool>,
    pub show_on_card: Option<bool>,
    pub archived: Option<bool>,
    pub position: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ReorderCustomFieldsBody {
    pub entity_type: String,
    pub field_ids: Vec<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ReorderProjectsBody {
    pub project_ids: Vec<i64>,
}

#[derive(Debug, Deserialize)]
pub struct PatchProjectPreferencesBody {
    pub hidden: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct CreateColumnBody {
    pub name: String,
    pub stage_type: Option<String>,
    pub slug: Option<String>,
    pub position: Option<f64>,
    pub wip_limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct PatchColumnBody {
    pub name: Option<String>,
    pub stage_type: Option<String>,
    pub slug: Option<String>,
    pub position: Option<f64>,
    pub wip_limit: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct ReorderColumnsBody {
    pub column_ids: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct CardWriteBody {
    pub project_id: Option<i64>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub column_id: Option<String>,
    pub position: Option<f64>,
    pub work_type: Option<String>,
    pub class_of_service: Option<String>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub estimate: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub due_date: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub is_blocked: Option<Value>,
    pub blocker_reason: Option<String>,
    pub acceptance_criteria: Option<String>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub assignee_type: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub assignee_id: Option<Value>,
    pub tag_ids: Option<Vec<String>>,
    pub via: Option<String>,
    /// When present on create: validated as full object (required enforced).
    /// When present on PATCH: merged into existing metadata; omit to leave unchanged
    /// so column moves on legacy cards stay non-breaking.
    pub metadata: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct AuthBody {
    pub email: Option<String>,
    pub password: Option<String>,
    pub display_name: Option<String>,
    pub code: Option<String>,
    pub current_password: Option<String>,
    pub new_password: Option<String>,
    /// One-time bootstrap token from `EXISTAN_SETUP_TOKEN` (multi-org create).
    pub setup_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateInviteBody {
    pub email: Option<String>,
    pub role: Option<String>,
    pub expires_in_hours: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct PatchUserBody {
    pub role: Option<String>,
    pub is_active: Option<bool>,
    pub display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTagBody {
    pub project_id: i64,
    pub name: String,
    pub color_hex: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateSubtaskBody {
    pub title: String,
    pub position: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct PatchSubtaskBody {
    pub title: Option<String>,
    pub is_done: Option<bool>,
    pub position: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct CreateCommentBody {
    pub body: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct ClaimCardBody {
    /// Lease TTL in seconds (default 900, clamped to 30..=86400).
    pub ttl_seconds: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ClaimNextBody {
    pub column_id: Option<String>,
    pub work_type: Option<String>,
    pub ttl_seconds: Option<i64>,
}

pub const CLAIM_TTL_DEFAULT: i64 = 900;
pub const CLAIM_TTL_MIN: i64 = 30;
pub const CLAIM_TTL_MAX: i64 = 86_400;

/// Clamp lease TTL to the supported range (default 900s).
pub fn clamp_claim_ttl(ttl_seconds: Option<i64>) -> i64 {
    let raw = ttl_seconds.unwrap_or(CLAIM_TTL_DEFAULT);
    raw.clamp(CLAIM_TTL_MIN, CLAIM_TTL_MAX)
}

#[derive(Debug, Deserialize)]
pub struct DependencyBody {
    pub source_card_id: Option<i64>,
    pub target_card_id: Option<i64>,
    pub relation_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateAgentBody {
    pub name: String,
    pub role: Option<String>,
    pub webhook_url: Option<String>,
    pub webhook_events: Option<Value>,
    pub webhook_project_ids: Option<Value>,
    /// Optional agent token expiry in hours (1..=8760).
    pub expires_in_hours: Option<i64>,
    /// Optional project scope for the agent token (L8).
    pub project_ids: Option<Value>,
}

#[derive(Debug, Deserialize, Default)]
pub struct PatchAgentWebhookBody {
    pub webhook_url: Option<String>,
    pub clear: Option<bool>,
    pub clear_webhook: Option<bool>,
    pub rotate_secret: Option<bool>,
    pub rotate: Option<bool>,
    pub webhook_events: Option<Value>,
    pub webhook_project_ids: Option<Value>,
}

pub fn parse_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_i64().map(|v| v != 0),
        Value::String(s) => {
            let lower = s.trim().to_ascii_lowercase();
            match lower.as_str() {
                "true" | "1" | "yes" | "on" => Some(true),
                "false" | "0" | "no" | "off" => Some(false),
                _ => None,
            }
        }
        Value::Null => None,
        _ => None,
    }
}

pub fn local_user_json() -> serde_json::Value {
    serde_json::json!({
        "id": LOCAL_USER_ID,
        "email": LOCAL_USER_EMAIL,
        "display_name": LOCAL_USER_EMAIL,
        "role": "admin",
        "is_active": true,
    })
}
