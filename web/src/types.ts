export type CardStatus = "todo" | "in_progress" | "done";

export type UserRole = "admin" | "member" | "viewer";

export type StageType = "backlog" | "active" | "done";

export type WorkType = "feature" | "bug" | "tech_debt" | "risk" | "chore";

export type ClassOfService =
  | "expedite"
  | "fixed_date"
  | "standard"
  | "intangible";

export type MovedByType = "user" | "agent";

export type AssigneeType = "user" | "agent";

export type CardTag = {
  id: string;
  name: string;
  color_hex: string;
};

export type AssignableActor = {
  actor_type: AssigneeType | string;
  actor_id: string;
  display_name: string;
  role?: string;
};

/** WCAG AA-safe preset swatches (contrast ≥ 4.5:1 with white or near-black text). */
export const TAG_COLOR_PRESETS: string[] = [
  "#0B6E4F",
  "#1D4ED8",
  "#9A3412",
  "#0F766E",
  "#BE123C",
  "#334155",
  "#A16207",
  "#1E3A5F",
];

/** Install-level custom field values stored as a JSON object on projects/cards. */
export type FieldMetadata = Record<string, string | number | boolean | null>;

export type CustomFieldEntity = "project" | "card";

export type CustomFieldType =
  | "text"
  | "url"
  | "number"
  | "boolean"
  | "select";

export type CustomFieldDefinition = {
  id: number;
  entity_type: CustomFieldEntity;
  key: string;
  label: string;
  field_type: CustomFieldType;
  options: string[];
  required: boolean;
  show_on_card: boolean;
  position: number;
  archived_at?: string | null;
  created_at: string;
};

export type Project = {
  id: number;
  name: string;
  created_at?: string;
  key_prefix?: string;
  next_seq?: number;
  description?: string;
  archived_at?: string | null;
  archived?: boolean;
  hidden?: boolean;
  position?: number;
  metadata?: FieldMetadata;
};

export type BoardColumn = {
  id: string;
  project_id: number;
  name: string;
  slug: string | null;
  position: number;
  wip_limit?: number | null;
  stage_type: StageType;
  created_at?: string;
};

export type WebhookEvent =
  | "card.created"
  | "card.updated"
  | "card.moved"
  | "card.deleted";

export const WEBHOOK_EVENT_OPTIONS: { id: WebhookEvent; label: string }[] = [
  { id: "card.created", label: "card.created" },
  { id: "card.updated", label: "card.updated" },
  { id: "card.moved", label: "card.moved" },
  { id: "card.deleted", label: "card.deleted" },
];

export type Agent = {
  id: string;
  name: string;
  role: UserRole;
  token_prefix?: string | null;
  created_at?: string | null;
  last_used_at?: string | null;
  revoked_at?: string | null;
  webhook_url?: string | null;
  has_webhook_secret?: boolean;
  /** null/empty = all events */
  webhook_events?: WebhookEvent[] | null;
  /** null/empty = all projects */
  webhook_project_ids?: number[] | null;
};

export type WebhookDelivery = {
  id: string;
  agent_id?: string;
  delivery_id: string;
  event: string;
  project_id?: number | null;
  card_id?: number | null;
  url?: string;
  status_code?: number | null;
  ok: boolean;
  attempts: number;
  error?: string | null;
  created_at?: string | null;
};

export type Card = {
  id: number;
  project_id?: number;
  title: string;
  description?: string;
  status: CardStatus | string;
  created_at?: string;
  column_id?: string | null;
  position?: number | null;
  display_key?: string | null;
  work_type?: WorkType | string | null;
  class_of_service?: ClassOfService | string | null;
  estimate?: number | null;
  due_date?: string | null;
  is_blocked?: boolean;
  blocker_reason?: string | null;
  acceptance_criteria?: string | null;
  entered_column_at?: string | null;
  started_at?: string | null;
  completed_at?: string | null;
  updated_at?: string | null;
  assignee_type?: AssigneeType | string | null;
  assignee_id?: string | null;
  assignee_name?: string | null;
  tags?: CardTag[];
  subtask_done_count?: number | null;
  subtask_total_count?: number | null;
  comment_count?: number | null;
  metadata?: FieldMetadata;
  /** Active lease holder key (`user:<id>` / `agent:<id>`). */
  claimed_by?: string | null;
  claimed_by_label?: string | null;
  claimed_at?: string | null;
  lease_expires_at?: string | null;
  /** Server-computed: true when lease_expires_at is still in the future. */
  is_claimed?: boolean;
};

export type CardSubtask = {
  id: string;
  card_id: number;
  title: string;
  is_done: boolean;
  position?: number | null;
  created_at?: string;
};

export type CardComment = {
  id: string;
  card_id: number;
  author_type: AssigneeType | string;
  author_id: string;
  author_name?: string | null;
  body: string;
  created_at?: string;
};

export type DependencyRelation = "blocks" | "parent_of" | "relates_to";

export type CardDependency = {
  source_card_id: number;
  target_card_id: number;
  relation_type: DependencyRelation | string;
  direction: "outgoing" | "incoming" | string;
  created_at?: string;
  peer_card_id: number;
  peer_display_key?: string | null;
  peer_title?: string | null;
  peer_status?: string | null;
};

export const DEPENDENCY_RELATION_OPTIONS: {
  id: DependencyRelation;
  label: string;
}[] = [
  { id: "blocks", label: "Blocks" },
  { id: "parent_of", label: "Parent of" },
  { id: "relates_to", label: "Relates to" },
];

export function dependencyLabel(
  relationType: string,
  direction: string,
): string {
  if (relationType === "blocks") {
    return direction === "incoming" ? "Blocked by" : "Blocks";
  }
  if (relationType === "parent_of") {
    return direction === "incoming" ? "Child of" : "Parent of";
  }
  if (relationType === "relates_to") return "Relates to";
  return relationType;
}

export type CardTransition = {
  id: string;
  card_id: number;
  from_column_id?: string | null;
  to_column_id: string;
  moved_by_type: MovedByType | string;
  moved_by_id: string;
  moved_at: string;
};

export type FlowMetricsSummary = {
  wip_count: number;
  completed_count: number;
  blocked_count: number;
  avg_cycle_time_hours: number | null;
  avg_lead_time_hours: number | null;
  throughput_per_week: number;
};

export type CfdPoint = {
  date: string;
  counts: Record<string, number>;
};

export type ColumnHealth = {
  id: string;
  name: string;
  stage_type: StageType | string;
  wip_limit: number | null;
  card_count: number;
  over_wip: boolean;
  avg_dwell_hours: number | null;
};

export type FlowMetrics = {
  summary: FlowMetricsSummary;
  cfd: CfdPoint[];
  columns: ColumnHealth[];
  days?: number;
};

export const STAGE_TYPE_OPTIONS: { id: StageType; label: string }[] = [
  { id: "backlog", label: "Backlog" },
  { id: "active", label: "Active" },
  { id: "done", label: "Done" },
];

export function formatDurationHours(hours: number | null | undefined): string {
  if (hours == null || !Number.isFinite(hours)) return "—";
  if (hours < 24) return `${hours.toFixed(1)}h`;
  return `${(hours / 24).toFixed(1)}d`;
}

export const COLUMNS: {
  id: CardStatus;
  label: string;
  stage_type: StageType;
}[] = [
  { id: "todo", label: "To Do", stage_type: "backlog" },
  { id: "in_progress", label: "In Progress", stage_type: "active" },
  { id: "done", label: "Done", stage_type: "done" },
];

export const WORK_TYPE_OPTIONS: { id: WorkType; label: string }[] = [
  { id: "feature", label: "Feature" },
  { id: "bug", label: "Bug" },
  { id: "tech_debt", label: "Tech debt" },
  { id: "risk", label: "Risk" },
  { id: "chore", label: "Chore" },
];

export const CLASS_OF_SERVICE_OPTIONS: {
  id: ClassOfService;
  label: string;
}[] = [
  { id: "standard", label: "Standard" },
  { id: "expedite", label: "Expedite" },
  { id: "fixed_date", label: "Fixed date" },
  { id: "intangible", label: "Intangible" },
];

export const POSITION_SPACING = 1000;
export const FALLBACK_COLUMN_PREFIX = "fallback-";

export function isCardStatus(value: string): value is CardStatus {
  return value === "todo" || value === "in_progress" || value === "done";
}

export function isStageType(value: string): value is StageType {
  return value === "backlog" || value === "active" || value === "done";
}

export function columnAccentSlug(
  slug?: string | null,
): CardStatus | "custom" {
  return slug && isCardStatus(slug) ? slug : "custom";
}

export function statusFromColumn(column: BoardColumn): CardStatus {
  if (column.slug && isCardStatus(column.slug)) return column.slug;
  if (column.stage_type === "backlog") return "todo";
  if (column.stage_type === "active") return "in_progress";
  return "done";
}

export function workTypeLabel(value?: string | null): string {
  if (!value) return "";
  const match = WORK_TYPE_OPTIONS.find((opt) => opt.id === value);
  return match?.label ?? value;
}

export function classOfServiceLabel(value?: string | null): string {
  if (!value) return "";
  const match = CLASS_OF_SERVICE_OPTIONS.find((opt) => opt.id === value);
  return match?.label ?? value;
}

/** Fallback columns when `/api/columns` is unavailable. */
export function fallbackBoardColumns(projectId: number): BoardColumn[] {
  return COLUMNS.map((col, index) => ({
    id: `${FALLBACK_COLUMN_PREFIX}${col.id}`,
    project_id: projectId,
    name: col.label,
    slug: col.id,
    position: (index + 1) * POSITION_SPACING,
    wip_limit: null,
    stage_type: col.stage_type,
  }));
}

export function isSyntheticColumn(column: BoardColumn): boolean {
  return column.id.startsWith(FALLBACK_COLUMN_PREFIX);
}

export function cardBelongsToColumn(card: Card, column: BoardColumn): boolean {
  if (
    typeof card.column_id === "string" &&
    card.column_id &&
    !isSyntheticColumn(column)
  ) {
    return card.column_id === column.id;
  }
  const status = typeof card.status === "string" ? card.status : "todo";
  return status === column.slug;
}

export function cardSortPosition(card: Card, index: number): number {
  if (typeof card.position === "number" && Number.isFinite(card.position)) {
    return card.position;
  }
  return (index + 1) * POSITION_SPACING;
}

export function sortCardsByPosition(cards: Card[]): Card[] {
  return cards
    .map((card, index) => ({ card, index, pos: cardSortPosition(card, index) }))
    .sort((a, b) => a.pos - b.pos || a.card.id - b.card.id || a.index - b.index)
    .map((row) => row.card);
}

/**
 * Fractional index between neighbors. Empty column -> 1000.
 * First/last edges use ±1000 spacing from the neighbor.
 */
export function positionBetween(
  before?: number | null,
  after?: number | null,
): number {
  const hasBefore = typeof before === "number" && Number.isFinite(before);
  const hasAfter = typeof after === "number" && Number.isFinite(after);
  if (!hasBefore && !hasAfter) return POSITION_SPACING;
  if (!hasBefore) return (after as number) - POSITION_SPACING;
  if (!hasAfter) return (before as number) + POSITION_SPACING;
  return ((before as number) + (after as number)) / 2;
}

function channelLuminance(c: number): number {
  const s = c / 255;
  return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
}

/** Relative luminance of a #RRGGBB color (0–1). */
export function hexLuminance(hex: string): number {
  const value = hex.replace("#", "");
  if (value.length !== 6) return 0;
  const r = Number.parseInt(value.slice(0, 2), 16);
  const g = Number.parseInt(value.slice(2, 4), 16);
  const b = Number.parseInt(value.slice(4, 6), 16);
  if ([r, g, b].some((n) => Number.isNaN(n))) return 0;
  return (
    0.2126 * channelLuminance(r) +
    0.7152 * channelLuminance(g) +
    0.0722 * channelLuminance(b)
  );
}

export function contrastRatio(fgHex: string, bgHex: string): number {
  const l1 = hexLuminance(fgHex);
  const l2 = hexLuminance(bgHex);
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}

/** Pick black or white foreground for AA contrast on a tag background. */
export function tagForeground(bgHex: string): string {
  const white = contrastRatio("#ffffff", bgHex);
  const ink = contrastRatio("#0b1220", bgHex);
  return white >= ink ? "#ffffff" : "#0b1220";
}

export function assigneeInitials(name?: string | null): string {
  const text = (name || "").trim();
  if (!text) return "?";
  const parts = text.split(/[\s@._-]+/).filter(Boolean);
  if (parts.length >= 2) {
    return `${parts[0]![0] ?? ""}${parts[1]![0] ?? ""}`.toUpperCase();
  }
  return text.slice(0, 2).toUpperCase();
}

/** Compact remaining lease time (e.g. `14m`, `2h`). */
export function formatLeaseRemaining(
  expiresAt?: string | null,
  nowMs: number = Date.now(),
): string {
  if (!expiresAt) return "";
  const ends = Date.parse(expiresAt);
  if (!Number.isFinite(ends)) return "";
  const ms = ends - nowMs;
  if (ms <= 0) return "expired";
  const mins = Math.max(1, Math.round(ms / 60_000));
  if (mins < 60) return `${mins}m`;
  const hours = Math.round(mins / 60);
  if (hours < 48) return `${hours}h`;
  return `${Math.round(hours / 24)}d`;
}

export function cardHasActiveLease(card: Card, nowMs: number = Date.now()): boolean {
  if (card.is_claimed === false) return false;
  if (card.is_claimed === true) {
    if (!card.lease_expires_at) return true;
    const ends = Date.parse(card.lease_expires_at);
    return Number.isFinite(ends) ? ends > nowMs : true;
  }
  if (!card.claimed_by || !card.lease_expires_at) return false;
  const ends = Date.parse(card.lease_expires_at);
  return Number.isFinite(ends) && ends > nowMs;
}

export function buildMcpConfigJson(origin: string, token: string): string {
  return JSON.stringify(
    {
      mcpServers: {
        existan: {
          url: `${origin}/mcp`,
          headers: {
            Authorization: `Bearer ${token}`,
          },
        },
      },
    },
    null,
    2,
  );
}

export type PluginErrorEntry = {
  timestamp: string;
  context: string;
  message: string;
};

export type PluginMcpToolMeta = {
  name: string;
  description: string;
};

export type PluginRouteMeta = {
  method: string;
  path: string;
  full_path: string;
};

export type PluginInfo = {
  name: string;
  path: string;
  status: "loaded" | "error" | string;
  hooks: string[];
  mcp_tools: PluginMcpToolMeta[];
  routes: PluginRouteMeta[];
  load_error?: string | null;
  recent_errors: PluginErrorEntry[];
};

export type PluginsStatus = {
  plugins_dir: string | null;
  http_allowlist: string[];
  plugins: PluginInfo[];
};

/** Ready-to-paste onboarding prompt for a newly created (or generic) agent. */
export function buildAgentOnboardingPrompt(opts: {
  agentName: string;
  origin: string;
  token?: string | null;
}): string {
  const name = opts.agentName.trim() || "Existan Agent";
  const origin = opts.origin.replace(/\/$/, "");
  const token = (opts.token || "").trim() || "<YOUR_AGENT_TOKEN>";
  const mcpUrl = `${origin}/mcp`;
  return `You are "${name}", an automation agent for Existan (coexistence + kanban — built for agentic and human coexistence).

## Connection
- Existan base URL: ${origin}
- Prefer MCP Streamable HTTP at ${mcpUrl}
- Authenticate every MCP request with header: Authorization: Bearer ${token}
- REST API fallback lives under ${origin}/api (same bearer token).

Example MCP client config:
${buildMcpConfigJson(origin, token)}

## Workflow etiquette
1. Inspect work with list_projects, list_columns, and list_cards (or get_card for detail).
2. Always atomically claim a card before starting work via claim_card or claim_next_card.
3. If claim returns a conflict / isError (another holder has the lease), pick a different card — do not proceed on a card you do not hold.
4. On long tasks, renew the lease by calling claim_card again (same holder heartbeat).
5. Post progress with add_comment; move work with move_card.
6. When blocked or finished, call release_card (or move into a done column, which clears the lease).

Stay concise in comments, respect WIP limits, and never edit cards held by another agent.`;
}
