import type {
  Agent,
  AssignableActor,
  AssigneeType,
  BoardColumn,
  Card,
  CardComment,
  CardDependency,
  CardStatus,
  CardSubtask,
  CardTag,
  CardTransition,
  CustomFieldDefinition,
  CustomFieldEntity,
  CustomFieldType,
  DependencyRelation,
  FieldMetadata,
  FlowMetrics,
  Project,
  StageType,
  UserRole,
  PluginsStatus,
  WebhookDelivery,
  WebhookEvent,
} from "./types";
import {
  fallbackBoardColumns,
  isCardStatus,
  isStageType,
} from "./types";

export type AuthUser = {
  id?: string;
  email?: string;
  display_name?: string;
  role?: UserRole;
  is_active?: boolean;
};

export type AuthStatus = {
  authenticated: boolean;
  mode: "open" | "auth" | string;
  needs_setup: boolean;
  /** True when first-admin setup requires EXISTAN_SETUP_TOKEN. */
  setup_token_required?: boolean;
  user: AuthUser | null;
  role?: UserRole | string | null;
};

export type AdminUser = AuthUser & {
  id: string;
  email: string;
  role: UserRole;
  is_active: boolean;
  display_name?: string;
};

export type AdminInvite = {
  id: string;
  email?: string | null;
  role: UserRole | string;
  created_by?: string | null;
  expires_at: string;
  used_by?: string | null;
  used_at?: string | null;
  created_at: string;
};

export type CreateInviteResult = {
  invite: AdminInvite;
  code: string;
  invite_url: string;
  message?: string;
};

async function readError(resp: Response): Promise<string> {
  try {
    const data = (await resp.json()) as {
      error?: string;
      message?: string;
      plugin?: string;
    };
    // Prefer the server's exact `error` string (including HTTP 422 plugin gates).
    if (data && typeof data.error === "string" && data.error.trim()) {
      return data.error;
    }
    if (data && typeof data.message === "string" && data.message.trim()) {
      return data.message;
    }
  } catch {
    // fall through
  }
  return `Request failed (HTTP ${resp.status}).`;
}

const jsonHeaders = {
  Accept: "application/json",
  "Content-Type": "application/json",
} as const;

async function apiFetch(
  input: string,
  init: RequestInit = {},
): Promise<Response> {
  return fetch(input, {
    ...init,
    credentials: "include",
    headers: {
      Accept: "application/json",
      ...(init.headers || {}),
    },
  });
}

export type AuthSessionResult = {
  user: AuthUser | null;
  needsConfirmation?: boolean;
  message?: string;
};

export async function fetchAuthStatus(): Promise<AuthStatus> {
  const resp = await apiFetch("/api/auth/me");
  if (!resp.ok && resp.status !== 401) {
    throw new Error(await readError(resp));
  }
  if (resp.status === 401) {
    return {
      authenticated: false,
      mode: "auth",
      needs_setup: false,
      setup_token_required: false,
      user: null,
    };
  }
  const data = (await resp.json()) as {
    authenticated?: boolean;
    mode?: string;
    needs_setup?: boolean;
    setup_token_required?: boolean;
    user?: AuthUser | null;
    actor_type?: string;
    role?: string;
  };
  if (data.actor_type === "agent") {
    return {
      authenticated: false,
      mode: data.mode ?? "auth",
      needs_setup: Boolean(data.needs_setup),
      setup_token_required: Boolean(data.setup_token_required),
      user: null,
    };
  }
  return {
    authenticated: Boolean(data.authenticated && data.user),
    mode: data.mode ?? "open",
    needs_setup: Boolean(data.needs_setup),
    setup_token_required: Boolean(data.setup_token_required),
    user: data.user ?? null,
    role: data.role ?? data.user?.role ?? null,
  };
}

export async function fetchCurrentUser(): Promise<AuthUser | null> {
  const status = await fetchAuthStatus();
  return status.user;
}

export async function setupAdmin(input: {
  email: string;
  password: string;
  display_name?: string;
  setup_token?: string;
}): Promise<AuthUser> {
  const body: Record<string, string> = {
    email: input.email,
    password: input.password,
  };
  if (input.display_name) {
    body.display_name = input.display_name;
  }
  const token = input.setup_token?.trim();
  if (token) {
    body.setup_token = token;
  }
  const resp = await apiFetch("/api/auth/setup", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { user?: AuthUser };
  if (!data.user) {
    throw new Error("Setup did not return a user.");
  }
  return data.user;
}

export async function login(
  email: string,
  password: string,
): Promise<AuthUser> {
  const resp = await apiFetch("/api/auth/login", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify({ email, password }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { user?: AuthUser };
  if (!data.user) {
    throw new Error("Login did not return a user.");
  }
  return data.user;
}

/** @deprecated Prefer login() */
export async function signIn(
  email: string,
  password: string,
): Promise<AuthUser> {
  return login(email, password);
}

export async function acceptInvite(input: {
  code: string;
  email: string;
  password: string;
  display_name?: string;
}): Promise<AuthUser> {
  const resp = await apiFetch("/api/auth/accept-invite", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(input),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { user?: AuthUser };
  if (!data.user) {
    throw new Error("Invite acceptance did not return a user.");
  }
  return data.user;
}

export async function changePassword(
  currentPassword: string,
  newPassword: string,
): Promise<void> {
  const resp = await apiFetch("/api/auth/password", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify({
      current_password: currentPassword,
      new_password: newPassword,
    }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

/** Legacy open-mode stub; auth mode rejects public signup. */
export async function signUp(
  email: string,
  password: string,
): Promise<AuthSessionResult> {
  const resp = await apiFetch("/api/auth/signup", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify({ email, password }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as {
    user?: AuthUser;
    needs_confirmation?: boolean;
    message?: string;
  };
  return {
    user: data.user ?? null,
    needsConfirmation: Boolean(data.needs_confirmation),
    message: data.message,
  };
}

export async function logout(): Promise<void> {
  const resp = await apiFetch("/api/auth/logout", {
    method: "POST",
    headers: jsonHeaders,
    body: "{}",
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

/** @deprecated Prefer logout() */
export async function signOut(): Promise<void> {
  return logout();
}

export async function fetchAdminUsers(): Promise<AdminUser[]> {
  const resp = await apiFetch("/api/admin/users");
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { users?: AdminUser[] };
  return Array.isArray(data.users) ? data.users : [];
}

export async function patchAdminUser(
  id: string,
  fields: { role?: UserRole | string; is_active?: boolean; display_name?: string },
): Promise<AdminUser> {
  const resp = await apiFetch(`/api/admin/users/${encodeURIComponent(id)}`, {
    method: "PATCH",
    headers: jsonHeaders,
    body: JSON.stringify(fields),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { user?: AdminUser };
  if (!data.user) {
    throw new Error("Server did not return the updated user.");
  }
  return data.user;
}

export async function fetchAdminInvites(): Promise<AdminInvite[]> {
  const resp = await apiFetch("/api/admin/invites");
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { invites?: AdminInvite[] };
  return Array.isArray(data.invites) ? data.invites : [];
}

export async function createAdminInvite(input: {
  role?: UserRole | string;
  email?: string;
}): Promise<CreateInviteResult> {
  const resp = await apiFetch("/api/admin/invites", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(input),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as CreateInviteResult;
  if (!data.invite || !data.code || !data.invite_url) {
    throw new Error("Server did not return invite details.");
  }
  return data;
}

export async function deleteAdminInvite(id: string): Promise<void> {
  const resp = await apiFetch(`/api/admin/invites/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function fetchProjects(): Promise<Project[]> {
  const resp = await apiFetch("/api/projects");
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { projects?: Project[] };
  return Array.isArray(data.projects) ? data.projects : [];
}

export async function createProject(
  name: string,
  keyPrefix?: string,
  opts?: { description?: string; metadata?: FieldMetadata },
): Promise<Project> {
  const body: Record<string, unknown> = { name };
  const trimmedPrefix = keyPrefix?.trim();
  if (trimmedPrefix) {
    body.key_prefix = trimmedPrefix;
  }
  if (opts?.description !== undefined) body.description = opts.description;
  if (opts?.metadata !== undefined) body.metadata = opts.metadata;
  const resp = await apiFetch("/api/projects", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { project?: Project };
  if (!data.project) {
    throw new Error("Server did not return a project.");
  }
  return data.project;
}

export type PatchProjectInput = {
  name?: string;
  key_prefix?: string;
  description?: string;
  archived?: boolean;
  /** Full custom-field object (UI saves); omit to leave metadata unchanged. */
  metadata?: FieldMetadata;
};

export async function patchProject(
  id: number,
  input: PatchProjectInput,
): Promise<Project> {
  const body: Record<string, unknown> = {};
  if (input.name !== undefined) body.name = input.name;
  if (input.key_prefix !== undefined) body.key_prefix = input.key_prefix;
  if (input.description !== undefined) body.description = input.description;
  if (input.archived !== undefined) body.archived = input.archived;
  if (input.metadata !== undefined) body.metadata = input.metadata;
  const resp = await apiFetch(`/api/projects/${id}`, {
    method: "PATCH",
    headers: jsonHeaders,
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { project?: Project };
  if (!data.project) {
    throw new Error("Server did not return a project.");
  }
  return data.project;
}

export type FetchCustomFieldsOpts = {
  entity_type?: CustomFieldEntity;
  include_archived?: boolean;
};

export async function fetchCustomFields(
  opts: FetchCustomFieldsOpts = {},
): Promise<CustomFieldDefinition[]> {
  const params = new URLSearchParams();
  if (opts.entity_type) params.set("entity_type", opts.entity_type);
  if (opts.include_archived) params.set("include_archived", "true");
  const qs = params.toString();
  const resp = await apiFetch(
    qs ? `/api/custom-fields?${qs}` : "/api/custom-fields",
  );
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { fields?: CustomFieldDefinition[] };
  return Array.isArray(data.fields) ? data.fields : [];
}

export type CreateCustomFieldInput = {
  entity_type: CustomFieldEntity;
  label: string;
  key?: string;
  field_type: CustomFieldType;
  options?: string[];
  required?: boolean;
  show_on_card?: boolean;
  position?: number;
};

export async function createCustomField(
  input: CreateCustomFieldInput,
): Promise<CustomFieldDefinition> {
  const resp = await apiFetch("/api/custom-fields", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(input),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { field?: CustomFieldDefinition };
  if (!data.field) {
    throw new Error("Server did not return a custom field.");
  }
  return data.field;
}

export type PatchCustomFieldInput = {
  label?: string;
  options?: string[];
  required?: boolean;
  show_on_card?: boolean;
  archived?: boolean;
  position?: number;
};

export async function patchCustomField(
  id: number,
  input: PatchCustomFieldInput,
): Promise<CustomFieldDefinition> {
  const resp = await apiFetch(`/api/custom-fields/${id}`, {
    method: "PATCH",
    headers: jsonHeaders,
    body: JSON.stringify(input),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { field?: CustomFieldDefinition };
  if (!data.field) {
    throw new Error("Server did not return a custom field.");
  }
  return data.field;
}

export async function reorderCustomFields(
  entityType: CustomFieldEntity,
  fieldIds: number[],
): Promise<CustomFieldDefinition[]> {
  const resp = await apiFetch("/api/custom-fields/order", {
    method: "PUT",
    headers: jsonHeaders,
    body: JSON.stringify({ entity_type: entityType, field_ids: fieldIds }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { fields?: CustomFieldDefinition[] };
  return Array.isArray(data.fields) ? data.fields : [];
}

export async function deleteCustomField(id: number): Promise<void> {
  const resp = await apiFetch(`/api/custom-fields/${id}`, { method: "DELETE" });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function deleteProject(id: number): Promise<void> {
  const resp = await apiFetch(`/api/projects/${id}`, { method: "DELETE" });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function reorderProjects(
  projectIds: number[],
): Promise<Project[]> {
  const resp = await apiFetch("/api/projects/order", {
    method: "PUT",
    headers: jsonHeaders,
    body: JSON.stringify({ project_ids: projectIds }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { projects?: Project[] };
  return Array.isArray(data.projects) ? data.projects : [];
}

export async function patchProjectPreferences(
  id: number,
  hidden: boolean,
): Promise<Project> {
  const resp = await apiFetch(`/api/projects/${id}/preferences`, {
    method: "PATCH",
    headers: jsonHeaders,
    body: JSON.stringify({ hidden }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { project?: Project };
  if (!data.project) {
    throw new Error("Server did not return a project.");
  }
  return data.project;
}

function asFiniteNumber(value: unknown): number | null {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim()) {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

function asIdString(value: unknown): string | null {
  if (typeof value === "string" && value.trim()) return value.trim();
  return null;
}

function normalizeStageType(value: unknown): StageType {
  if (typeof value === "string" && isStageType(value)) return value;
  return "active";
}

function normalizeColumn(
  raw: unknown,
  projectId: number,
): BoardColumn | null {
  if (!raw || typeof raw !== "object") return null;
  const row = raw as Record<string, unknown>;
  const id = asIdString(row.id);
  if (!id) return null;
  const nameSource = row.name ?? row.title ?? row.label ?? "";
  const name =
    typeof nameSource === "string" && nameSource.trim()
      ? nameSource.trim()
      : `Column ${id}`;
  const slugSource = row.slug ?? row.status ?? "";
  const slug =
    typeof slugSource === "string" && slugSource.trim()
      ? slugSource.trim()
      : null;
  const position = asFiniteNumber(row.position) ?? 0;
  const wipRaw = row.wip_limit;
  const wip =
    wipRaw == null || wipRaw === ""
      ? null
      : asFiniteNumber(wipRaw);
  const owner = asFiniteNumber(row.project_id) ?? projectId;
  return {
    id,
    project_id: owner,
    name,
    slug,
    position,
    wip_limit: wip,
    stage_type: normalizeStageType(row.stage_type),
    created_at:
      typeof row.created_at === "string" ? row.created_at : undefined,
  };
}

export async function fetchColumns(projectId: number): Promise<BoardColumn[]> {
  const resp = await apiFetch(`/api/columns?project_id=${projectId}`);
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { columns?: unknown[] } | unknown[];
  const rows = Array.isArray(data)
    ? data
    : Array.isArray(data.columns)
      ? data.columns
      : [];
  return rows
    .map((row) => normalizeColumn(row, projectId))
    .filter((col): col is BoardColumn => col != null)
    .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
}

/** Prefer API columns; fall back to the classic three slugs if the endpoint is missing. */
export async function fetchBoardColumns(
  projectId: number,
): Promise<BoardColumn[]> {
  try {
    const columns = await fetchColumns(projectId);
    if (columns.length > 0) return columns;
    return fallbackBoardColumns(projectId);
  } catch {
    return fallbackBoardColumns(projectId);
  }
}

export type CreateColumnInput = {
  name: string;
  stage_type?: StageType | string;
  wip_limit?: number | null;
  position?: number;
};

export async function createBoardColumn(
  projectId: number,
  input: CreateColumnInput,
): Promise<BoardColumn> {
  const body: Record<string, unknown> = {
    name: input.name,
    stage_type: input.stage_type ?? "active",
  };
  if (input.wip_limit !== undefined) body.wip_limit = input.wip_limit;
  if (input.position !== undefined) body.position = input.position;
  const resp = await apiFetch(`/api/projects/${projectId}/columns`, {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { column?: unknown };
  const column = normalizeColumn(data.column, projectId);
  if (!column) {
    throw new Error("Server did not return a column.");
  }
  return column;
}

export type UpdateColumnInput = {
  name?: string;
  stage_type?: StageType | string;
  wip_limit?: number | null;
};

export async function updateBoardColumn(
  columnId: string,
  input: UpdateColumnInput,
): Promise<BoardColumn> {
  const body: Record<string, unknown> = {};
  if (input.name !== undefined) body.name = input.name;
  if (input.stage_type !== undefined) body.stage_type = input.stage_type;
  if (input.wip_limit !== undefined) body.wip_limit = input.wip_limit;
  const resp = await apiFetch(`/api/columns/${encodeURIComponent(columnId)}`, {
    method: "PATCH",
    headers: jsonHeaders,
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { column?: unknown };
  const projectId =
    data.column && typeof data.column === "object"
      ? asFiniteNumber((data.column as Record<string, unknown>).project_id) ?? 0
      : 0;
  const column = normalizeColumn(data.column, projectId);
  if (!column) {
    throw new Error("Server did not return a column.");
  }
  return column;
}

export async function reorderBoardColumns(
  projectId: number,
  columnIds: string[],
): Promise<BoardColumn[]> {
  const resp = await apiFetch(`/api/projects/${projectId}/columns/reorder`, {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify({ column_ids: columnIds }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { columns?: unknown[] };
  const rows = Array.isArray(data.columns) ? data.columns : [];
  return rows
    .map((row) => normalizeColumn(row, projectId))
    .filter((col): col is BoardColumn => col != null)
    .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
}

export async function deleteBoardColumn(columnId: string): Promise<void> {
  const resp = await apiFetch(`/api/columns/${encodeURIComponent(columnId)}`, {
    method: "DELETE",
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function fetchProjectMetrics(
  projectId: number,
  days = 14,
): Promise<FlowMetrics> {
  const resp = await apiFetch(
    `/api/projects/${projectId}/metrics?days=${days}`,
  );
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as FlowMetrics;
  return {
    summary: data.summary ?? {
      wip_count: 0,
      completed_count: 0,
      blocked_count: 0,
      avg_cycle_time_hours: null,
      avg_lead_time_hours: null,
      throughput_per_week: 0,
    },
    cfd: Array.isArray(data.cfd) ? data.cfd : [],
    columns: Array.isArray(data.columns) ? data.columns : [],
    days: typeof data.days === "number" ? data.days : days,
  };
}

export async function fetchCards(projectId: number): Promise<Card[]> {
  const resp = await apiFetch(`/api/cards?project_id=${projectId}`);
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { cards?: Card[] };
  return Array.isArray(data.cards) ? data.cards : [];
}

function normalizeTransition(raw: unknown): CardTransition | null {
  if (!raw || typeof raw !== "object") return null;
  const row = raw as Record<string, unknown>;
  const id = asIdString(row.id);
  const cardId = asFiniteNumber(row.card_id);
  const toColumnId = asIdString(row.to_column_id);
  if (!id || cardId == null || !toColumnId) return null;
  const movedAt =
    typeof row.moved_at === "string" && row.moved_at
      ? row.moved_at
      : "";
  const movedByType =
    typeof row.moved_by_type === "string" ? row.moved_by_type : "user";
  const movedById = asIdString(row.moved_by_id) ?? "";
  return {
    id,
    card_id: cardId,
    from_column_id: asIdString(row.from_column_id),
    to_column_id: toColumnId,
    moved_by_type: movedByType,
    moved_by_id: movedById,
    moved_at: movedAt,
  };
}

export async function fetchCardTransitions(
  cardId: number,
): Promise<CardTransition[]> {
  const resp = await apiFetch(`/api/cards/${cardId}/transitions`);
  if (resp.status === 404) {
    return [];
  }
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as
    | { transitions?: unknown[]; events?: unknown[] }
    | unknown[];
  const rows = Array.isArray(data)
    ? data
    : Array.isArray(data.transitions)
      ? data.transitions
      : Array.isArray(data.events)
        ? data.events
        : [];
  return rows
    .map((row) => normalizeTransition(row))
    .filter((row): row is CardTransition => row != null)
    .sort((a, b) => b.moved_at.localeCompare(a.moved_at) || b.id.localeCompare(a.id));
}

export type CardWriteFields = {
  title?: string;
  description?: string;
  status?: CardStatus | string;
  column_id?: string;
  position?: number;
  work_type?: string | null;
  class_of_service?: string | null;
  estimate?: number | null;
  due_date?: string | null;
  is_blocked?: boolean;
  blocker_reason?: string | null;
  acceptance_criteria?: string | null;
  assignee_type?: AssigneeType | string | null;
  assignee_id?: string | null;
  tag_ids?: string[];
  via?: "drag" | "button";
  /** Full custom-field object on create/save; omit on drag moves. */
  metadata?: FieldMetadata;
};

export type CreateCardInput = CardWriteFields & {
  project_id: number;
  title: string;
};

function assignCardWriteFields(
  body: Record<string, unknown>,
  input: CardWriteFields,
) {
  if (input.title !== undefined) body.title = input.title;
  if (input.description !== undefined) body.description = input.description;
  if (input.status !== undefined) body.status = input.status;
  if (input.column_id !== undefined) body.column_id = input.column_id;
  if (input.position !== undefined) body.position = input.position;
  if (input.work_type !== undefined) body.work_type = input.work_type;
  if (input.class_of_service !== undefined) {
    body.class_of_service = input.class_of_service;
  }
  if (input.estimate !== undefined) body.estimate = input.estimate;
  if (input.due_date !== undefined) body.due_date = input.due_date;
  if (input.is_blocked !== undefined) body.is_blocked = input.is_blocked;
  if (input.blocker_reason !== undefined) {
    body.blocker_reason = input.blocker_reason;
  }
  if (input.acceptance_criteria !== undefined) {
    body.acceptance_criteria = input.acceptance_criteria;
  }
  if (input.assignee_type !== undefined) {
    body.assignee_type = input.assignee_type;
  }
  if (input.assignee_id !== undefined) {
    body.assignee_id = input.assignee_id;
  }
  if (input.tag_ids !== undefined) {
    body.tag_ids = input.tag_ids;
  }
  if (input.via !== undefined) body.via = input.via;
  if (input.metadata !== undefined) {
    body.metadata = input.metadata;
  }
}

export async function fetchActors(): Promise<AssignableActor[]> {
  const resp = await apiFetch("/api/actors");
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { actors?: AssignableActor[] };
  return Array.isArray(data.actors) ? data.actors : [];
}

export async function fetchProjectTags(projectId: number): Promise<CardTag[]> {
  const resp = await apiFetch(`/api/tags?project_id=${projectId}`);
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { tags?: CardTag[] };
  return Array.isArray(data.tags) ? data.tags : [];
}

export async function createProjectTag(input: {
  project_id: number;
  name: string;
  color_hex: string;
}): Promise<CardTag> {
  const resp = await apiFetch("/api/tags", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(input),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { tag?: CardTag };
  if (!data.tag) {
    throw new Error("Server did not return a tag.");
  }
  return data.tag;
}

export async function deleteProjectTag(tagId: string): Promise<void> {
  const resp = await apiFetch(`/api/tags/${tagId}`, { method: "DELETE" });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function fetchCardSubtasks(cardId: number): Promise<CardSubtask[]> {
  const resp = await apiFetch(`/api/cards/${cardId}/subtasks`);
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { subtasks?: CardSubtask[] };
  return Array.isArray(data.subtasks) ? data.subtasks : [];
}

export async function createCardSubtask(
  cardId: number,
  title: string,
): Promise<CardSubtask> {
  const resp = await apiFetch(`/api/cards/${cardId}/subtasks`, {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify({ title }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { subtask?: CardSubtask };
  if (!data.subtask) {
    throw new Error("Server did not return a subtask.");
  }
  return data.subtask;
}

export async function patchCardSubtask(
  cardId: number,
  subtaskId: string,
  fields: { title?: string; is_done?: boolean; position?: number },
): Promise<CardSubtask> {
  const resp = await apiFetch(
    `/api/cards/${cardId}/subtasks/${encodeURIComponent(subtaskId)}`,
    {
      method: "PATCH",
      headers: jsonHeaders,
      body: JSON.stringify(fields),
    },
  );
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { subtask?: CardSubtask };
  if (!data.subtask) {
    throw new Error("Server did not return a subtask.");
  }
  return data.subtask;
}

export async function deleteCardSubtask(
  cardId: number,
  subtaskId: string,
): Promise<void> {
  const resp = await apiFetch(
    `/api/cards/${cardId}/subtasks/${encodeURIComponent(subtaskId)}`,
    { method: "DELETE" },
  );
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function fetchCardComments(cardId: number): Promise<CardComment[]> {
  const resp = await apiFetch(`/api/cards/${cardId}/comments`);
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { comments?: CardComment[] };
  return Array.isArray(data.comments) ? data.comments : [];
}

export async function createCardComment(
  cardId: number,
  body: string,
): Promise<CardComment> {
  const resp = await apiFetch(`/api/cards/${cardId}/comments`, {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify({ body }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { comment?: CardComment };
  if (!data.comment) {
    throw new Error("Server did not return a comment.");
  }
  return data.comment;
}

export async function deleteCardComment(
  cardId: number,
  commentId: string,
): Promise<void> {
  const resp = await apiFetch(
    `/api/cards/${cardId}/comments/${encodeURIComponent(commentId)}`,
    { method: "DELETE" },
  );
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function fetchCardDependencies(
  cardId: number,
): Promise<CardDependency[]> {
  const resp = await apiFetch(`/api/cards/${cardId}/dependencies`);
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { dependencies?: CardDependency[] };
  return Array.isArray(data.dependencies) ? data.dependencies : [];
}

export async function createCardDependency(
  cardId: number,
  input: {
    source_card_id: number;
    target_card_id: number;
    relation_type: DependencyRelation | string;
  },
): Promise<CardDependency> {
  const resp = await apiFetch(`/api/cards/${cardId}/dependencies`, {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(input),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { dependency?: CardDependency };
  if (!data.dependency) {
    throw new Error("Server did not return a dependency.");
  }
  return data.dependency as CardDependency;
}

export async function deleteCardDependency(
  cardId: number,
  input: {
    source_card_id: number;
    target_card_id: number;
    relation_type: DependencyRelation | string;
  },
): Promise<void> {
  const resp = await apiFetch(`/api/cards/${cardId}/dependencies`, {
    method: "DELETE",
    headers: jsonHeaders,
    body: JSON.stringify(input),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function createCard(input: CreateCardInput): Promise<Card> {
  const status =
    input.status && isCardStatus(String(input.status))
      ? input.status
      : input.status ?? "todo";
  const body: Record<string, unknown> = {
    project_id: input.project_id,
    title: input.title,
    description: input.description ?? "",
    status,
  };
  assignCardWriteFields(body, input);
  const resp = await apiFetch("/api/cards", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { card?: Card };
  if (!data.card) {
    throw new Error("Server did not return a card.");
  }
  return data.card;
}

export type PatchCardInput = CardWriteFields;

export async function patchCard(
  id: number,
  input: PatchCardInput,
): Promise<Card> {
  const body: Record<string, unknown> = {};
  assignCardWriteFields(body, input);

  const resp = await apiFetch(`/api/cards/${id}`, {
    method: "PATCH",
    headers: jsonHeaders,
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { card?: Card };
  if (!data.card) {
    throw new Error("Server did not return a card.");
  }
  return data.card;
}

export async function patchCardStatus(
  id: number,
  status: CardStatus,
  via: "drag" | "button" = "drag",
): Promise<Card> {
  return patchCard(id, { status, via });
}

export async function deleteCard(id: number): Promise<void> {
  const resp = await apiFetch(`/api/cards/${id}`, {
    method: "DELETE",
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
}

export async function claimCard(
  id: number,
  ttlSeconds = 900,
): Promise<Card> {
  const resp = await apiFetch(`/api/cards/${id}/claim`, {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify({ ttl_seconds: ttlSeconds }),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { card?: Card };
  if (!data.card) {
    throw new Error("Server did not return a card.");
  }
  return data.card;
}

export async function releaseCard(id: number): Promise<Card> {
  const resp = await apiFetch(`/api/cards/${id}/release`, {
    method: "POST",
    headers: jsonHeaders,
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { card?: Card };
  if (!data.card) {
    throw new Error("Server did not return a card.");
  }
  return data.card;
}

export async function fetchAgents(): Promise<Agent[]> {
  const resp = await apiFetch("/api/agents");
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { agents?: Agent[] };
  return Array.isArray(data.agents) ? data.agents : [];
}

export async function fetchPlugins(): Promise<PluginsStatus> {
  const resp = await apiFetch("/api/plugins");
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as PluginsStatus;
  return {
    plugins_dir: data.plugins_dir ?? null,
    http_allowlist: Array.isArray(data.http_allowlist)
      ? data.http_allowlist
      : [],
    plugins: Array.isArray(data.plugins) ? data.plugins : [],
  };
}

export async function reloadPlugins(): Promise<PluginsStatus> {
  const resp = await apiFetch("/api/plugins/reload", { method: "POST" });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as PluginsStatus;
  return {
    plugins_dir: data.plugins_dir ?? null,
    http_allowlist: Array.isArray(data.http_allowlist)
      ? data.http_allowlist
      : [],
    plugins: Array.isArray(data.plugins) ? data.plugins : [],
  };
}

export type CreateAgentResult = {
  agent: Agent;
  token: string;
  webhook_secret?: string;
  message?: string;
};

export type CreateAgentInput = {
  name: string;
  role?: UserRole;
  webhookUrl?: string;
  webhookEvents?: WebhookEvent[] | null;
  webhookProjectIds?: number[] | null;
};

export async function createAgent(
  nameOrInput: string | CreateAgentInput,
  role: UserRole = "member",
  webhookUrl?: string,
): Promise<CreateAgentResult> {
  const input: CreateAgentInput =
    typeof nameOrInput === "string"
      ? { name: nameOrInput, role, webhookUrl }
      : nameOrInput;
  const body: Record<string, unknown> = {
    name: input.name,
    role: input.role ?? "member",
  };
  const trimmed = input.webhookUrl?.trim();
  if (trimmed) {
    body.webhook_url = trimmed;
  }
  if (input.webhookEvents !== undefined) {
    body.webhook_events = input.webhookEvents;
  }
  if (input.webhookProjectIds !== undefined) {
    body.webhook_project_ids = input.webhookProjectIds;
  }
  const resp = await apiFetch("/api/agents", {
    method: "POST",
    headers: jsonHeaders,
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as {
    agent?: Agent;
    token?: string;
    webhook_secret?: string;
    message?: string;
  };
  if (!data.agent || !data.token) {
    throw new Error("Server did not return an agent token.");
  }
  return {
    agent: data.agent,
    token: data.token,
    webhook_secret: data.webhook_secret,
    message: data.message,
  };
}

export type UpdateAgentWebhookInput = {
  webhook_url?: string;
  clear?: boolean;
  rotate_secret?: boolean;
  webhook_events?: WebhookEvent[] | null;
  webhook_project_ids?: number[] | null;
};

export type UpdateAgentWebhookResult = {
  agent: Agent;
  webhook_secret?: string;
  message?: string;
};

export async function updateAgentWebhook(
  id: string,
  input: UpdateAgentWebhookInput,
): Promise<UpdateAgentWebhookResult> {
  const body: Record<string, unknown> = {};
  if (input.clear) {
    body.clear = true;
  } else if (input.webhook_url !== undefined) {
    body.webhook_url = input.webhook_url;
  }
  if (input.rotate_secret) {
    body.rotate_secret = true;
  }
  if (input.webhook_events !== undefined) {
    body.webhook_events = input.webhook_events;
  }
  if (input.webhook_project_ids !== undefined) {
    body.webhook_project_ids = input.webhook_project_ids;
  }
  const resp = await apiFetch(
    `/api/agents/${encodeURIComponent(id)}/webhook`,
    {
      method: "PATCH",
      headers: jsonHeaders,
      body: JSON.stringify(body),
    },
  );
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as {
    agent?: Agent;
    webhook_secret?: string;
    message?: string;
  };
  if (!data.agent) {
    throw new Error("Server did not return the updated agent.");
  }
  return {
    agent: data.agent,
    webhook_secret: data.webhook_secret,
    message: data.message,
  };
}

export async function revokeAgent(id: string): Promise<Agent> {
  const resp = await apiFetch(`/api/agents/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { agent?: Agent };
  if (!data.agent) {
    throw new Error("Server did not return the revoked agent.");
  }
  return data.agent;
}

export async function fetchAgentDeliveries(
  id: string,
  limit = 20,
): Promise<WebhookDelivery[]> {
  const resp = await apiFetch(
    `/api/agents/${encodeURIComponent(id)}/deliveries?limit=${limit}`,
  );
  if (!resp.ok) {
    throw new Error(await readError(resp));
  }
  const data = (await resp.json()) as { deliveries?: WebhookDelivery[] };
  return Array.isArray(data.deliveries) ? data.deliveries : [];
}
