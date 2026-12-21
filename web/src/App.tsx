import {
  For,
  Show,
  createEffect,
  createSignal,
  onCleanup,
  onMount,
} from "solid-js";
import {
  claimCard,
  createAgent,
  createBoardColumn,
  createCard,
  createCardComment,
  createCardDependency,
  createCardSubtask,
  createCustomField,
  createProject,
  createProjectTag,
  deleteBoardColumn,
  deleteCard,
  deleteCardComment,
  deleteCardDependency,
  deleteCardSubtask,
  deleteCustomField,
  deleteProject,
  deleteProjectTag,
  fetchActors,
  fetchAgentDeliveries,
  fetchAgents,
  fetchBoardColumns,
  fetchCardComments,
  fetchCardDependencies,
  fetchCardSubtasks,
  fetchCardTransitions,
  fetchCards,
  fetchCustomFields,
  acceptInvite,
  changePassword,
  createAdminInvite,
  deleteAdminInvite,
  fetchAdminInvites,
  fetchAdminUsers,
  fetchAuthStatus,
  fetchProjectMetrics,
  fetchProjectTags,
  fetchPlugins,
  fetchProjects,
  login,
  logout,
  patchAdminUser,
  patchCard,
  patchCardSubtask,
  patchCustomField,
  patchProject,
  patchProjectPreferences,
  reloadPlugins,
  reorderBoardColumns,
  reorderCustomFields,
  releaseCard,
  reorderProjects,
  revokeAgent,
  setupAdmin,
  updateAgentWebhook,
  updateBoardColumn,
  type AdminInvite,
  type AdminUser,
  type AuthUser,
} from "./api";
import {
  PluginsModalBody,
  pluginsBadgeCounts,
} from "./PluginsModal";
import { CfdChart } from "./CfdChart";
import {
  BoardSearchBar,
  cardMatchesSearchQuery,
  toggleFieldValueToken,
} from "./boardSearch";
import {
  CardMetadataBadges,
  FIELD_TYPE_OPTIONS,
  MetadataFieldsEditor,
  buildMetadataPayload,
  isValidFieldKey,
  metadataFromCard,
  metadataValueToForm,
  slugifyKey,
  validateMetadataLocal,
} from "./customFields";
import {
  CLASS_OF_SERVICE_OPTIONS,
  DEPENDENCY_RELATION_OPTIONS,
  STAGE_TYPE_OPTIONS,
  TAG_COLOR_PRESETS,
  WEBHOOK_EVENT_OPTIONS,
  WORK_TYPE_OPTIONS,
  assigneeInitials,
  buildAgentOnboardingPrompt,
  buildMcpConfigJson,
  cardBelongsToColumn,
  cardHasActiveLease,
  columnAccentSlug,
  dependencyLabel,
  fallbackBoardColumns,
  formatDurationHours,
  formatLeaseRemaining,
  isSyntheticColumn,
  positionBetween,
  sortCardsByPosition,
  statusFromColumn,
  tagForeground,
  workTypeLabel,
  type Agent,
  type AssignableActor,
  type BoardColumn,
  type Card,
  type CardComment,
  type CardDependency,
  type CardSubtask,
  type CardTag,
  type CardTransition,
  type CustomFieldDefinition,
  type CustomFieldType,
  type DependencyRelation,
  type FlowMetrics,
  type PluginsStatus,
  type Project,
  type StageType,
  type UserRole,
  type WebhookDelivery,
  type WebhookEvent,
} from "./types";

type ModalMode = "create" | "edit";
type AuthMode = "signin" | "setup" | "invite";
type ColorTheme = "dark" | "light";
type BoardView = "board" | "metrics";
type CustomFieldsTab = "card" | "project";

function isProjectArchived(project: Project): boolean {
  return Boolean(project.archived) || Boolean(project.archived_at);
}

function isProjectHidden(project: Project): boolean {
  return Boolean(project.hidden);
}

function isProjectActiveVisible(project: Project): boolean {
  return !isProjectArchived(project) && !isProjectHidden(project);
}

function firstVisibleProject(list: Project[]): Project | null {
  return list.find((p) => isProjectActiveVisible(p)) ?? null;
}

function readInviteCodeFromUrl(): string {
  if (typeof window === "undefined") return "";
  const params = new URLSearchParams(window.location.search);
  return (params.get("invite") || "").trim();
}

function clearInviteFromUrl() {
  if (typeof window === "undefined") return;
  const url = new URL(window.location.href);
  if (!url.searchParams.has("invite")) return;
  url.searchParams.delete("invite");
  const next = `${url.pathname}${url.search}${url.hash}`;
  window.history.replaceState(null, "", next);
}

type ColumnDraft = {
  id: string;
  name: string;
  stage_type: StageType;
  wip_limit: string;
};

const THEME_STORAGE_KEY = "existan.theme";
const SIDEBAR_STORAGE_KEY = "existan.sidebarCollapsed";

/** In-memory cards/columns cache for stale-while-revalidate project switching. */
const cardsCache = new Map<number, Card[]>();
const columnsCache = new Map<number, BoardColumn[]>();

function readStoredTheme(): ColorTheme {
  if (typeof window === "undefined") return "dark";
  try {
    const stored = window.localStorage.getItem(THEME_STORAGE_KEY);
    return stored === "light" ? "light" : "dark";
  } catch {
    return "dark";
  }
}

function applyTheme(theme: ColorTheme) {
  if (typeof document === "undefined") return;
  document.documentElement.setAttribute("data-theme", theme);
  const meta = document.querySelector('meta[name="color-scheme"]');
  if (meta) meta.setAttribute("content", theme);
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // Persistence is best-effort.
  }
}

function readSidebarCollapsed(): boolean {
  if (typeof window === "undefined") return false;
  try {
    return window.localStorage.getItem(SIDEBAR_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

function persistSidebarCollapsed(collapsed: boolean) {
  try {
    window.localStorage.setItem(SIDEBAR_STORAGE_KEY, collapsed ? "1" : "0");
  } catch {
    // Persistence is best-effort.
  }
}

function formatDueDate(value?: string | null): string {
  if (!value) return "";
  const dateOnly = /^\d{4}-\d{2}-\d{2}$/.test(value);
  const date = dateOnly ? new Date(`${value}T00:00:00`) : new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  return new Intl.DateTimeFormat(undefined, {
    month: "short",
    day: "numeric",
  }).format(date);
}

function formatAging(value?: string | null): string {
  if (!value) return "";
  const then = new Date(value).getTime();
  if (Number.isNaN(then)) return "";
  const days = Math.floor((Date.now() - then) / 86_400_000);
  if (days <= 0) return "Today";
  return `${days}d`;
}

function formatDateTime(value?: string | null): string {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  return new Intl.DateTimeFormat(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  }).format(date);
}

function dateInputValue(value?: string | null): string {
  if (!value) return "";
  if (/^\d{4}-\d{2}-\d{2}/.test(value)) return value.slice(0, 10);
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  return date.toISOString().slice(0, 10);
}

function parseEstimate(value: string): number | null {
  const trimmed = value.trim();
  if (!trimmed) return null;
  const parsed = Number(trimmed);
  return Number.isFinite(parsed) ? parsed : null;
}

function clearCardsCache() {
  cardsCache.clear();
  columnsCache.clear();
}

function defaultWorkType(value?: string | null): string {
  return value && value.trim() ? value : "feature";
}

function defaultClassOfService(value?: string | null): string {
  return value && value.trim() ? value : "standard";
}

let tempIdSeq = 0;
function nextTempId(): number {
  tempIdSeq += 1;
  return -Date.now() - tempIdSeq;
}

/** Parse and clear Supabase email-confirmation hash fragments from the URL. */
function consumeAuthRedirectHash(): { info?: string; error?: string } | null {
  if (typeof window === "undefined") return null;
  const raw = window.location.hash.replace(/^#/, "");
  if (!raw) return null;

  const params = new URLSearchParams(raw);
  const type = (params.get("type") || "").toLowerCase();
  const hasAuthFragment =
    params.has("access_token") ||
    params.has("error_description") ||
    params.has("error") ||
    type === "signup" ||
    type === "invite" ||
    type === "recovery" ||
    type === "email_change";
  if (!hasAuthFragment) return null;

  const clean = `${window.location.pathname}${window.location.search}`;
  window.history.replaceState(null, "", clean);

  const errorRaw =
    params.get("error_description") || params.get("error") || "";
  if (errorRaw) {
    const decoded = decodeURIComponent(errorRaw.replace(/\+/g, " ")).trim();
    return {
      error: decoded || "Email confirmation failed. Please try signing in.",
    };
  }

  if (type === "signup" || params.has("access_token")) {
    return {
      info: "Email confirmed. Sign in with your email and password to continue.",
    };
  }

  return {
    info: "You can sign in with your email and password now.",
  };
}

export function App() {
  const [user, setUser] = createSignal<AuthUser | null>(null);
  const [authReady, setAuthReady] = createSignal(false);
  const [authMode, setAuthMode] = createSignal<AuthMode>("signin");
  const [authSessionMode, setAuthSessionMode] = createSignal<"open" | "auth">(
    "open",
  );
  const [needsSetup, setNeedsSetup] = createSignal(false);
  const [authStatus, setAuthStatus] = createSignal<{
    setup_token_required: boolean;
  }>({ setup_token_required: false });
  const [authEmail, setAuthEmail] = createSignal("");
  const [authPassword, setAuthPassword] = createSignal("");
  const [authDisplayName, setAuthDisplayName] = createSignal("");
  const [authSetupToken, setAuthSetupToken] = createSignal("");
  const [inviteCode, setInviteCode] = createSignal(readInviteCodeFromUrl());
  const [authError, setAuthError] = createSignal("");
  const [authInfo, setAuthInfo] = createSignal("");
  const [authBusy, setAuthBusy] = createSignal(false);
  const [passwordModalOpen, setPasswordModalOpen] = createSignal(false);
  const [currentPassword, setCurrentPassword] = createSignal("");
  const [newPassword, setNewPassword] = createSignal("");
  const [confirmPassword, setConfirmPassword] = createSignal("");
  const [passwordError, setPasswordError] = createSignal("");
  const [passwordBusy, setPasswordBusy] = createSignal(false);
  const [usersModalOpen, setUsersModalOpen] = createSignal(false);
  const [adminUsers, setAdminUsers] = createSignal<AdminUser[]>([]);
  const [adminInvites, setAdminInvites] = createSignal<AdminInvite[]>([]);
  const [usersLoading, setUsersLoading] = createSignal(false);
  const [usersError, setUsersError] = createSignal("");
  const [usersInfo, setUsersInfo] = createSignal("");
  const [customFieldsModalOpen, setCustomFieldsModalOpen] = createSignal(false);
  const [customFields, setCustomFields] = createSignal<CustomFieldDefinition[]>(
    [],
  );
  const [customFieldsLoading, setCustomFieldsLoading] = createSignal(false);
  const [customFieldsError, setCustomFieldsError] = createSignal("");
  const [customFieldsInfo, setCustomFieldsInfo] = createSignal("");
  const [customFieldsTab, setCustomFieldsTab] =
    createSignal<CustomFieldsTab>("card");
  const [customFieldsBusy, setCustomFieldsBusy] = createSignal(false);
  const [cfLabel, setCfLabel] = createSignal("");
  const [cfKey, setCfKey] = createSignal("");
  const [cfKeyTouched, setCfKeyTouched] = createSignal(false);
  const [cfType, setCfType] = createSignal<CustomFieldType>("text");
  const [cfOptionsText, setCfOptionsText] = createSignal("");
  const [cfRequired, setCfRequired] = createSignal(false);
  const [cfShowOnCard, setCfShowOnCard] = createSignal(false);
  const [cfEditingId, setCfEditingId] = createSignal<number | null>(null);
  const [cfConfirmDeleteId, setCfConfirmDeleteId] = createSignal<number | null>(
    null,
  );
  const [formMetadata, setFormMetadata] = createSignal<
    Record<string, string | boolean>
  >({});
  const [formMetadataErrors, setFormMetadataErrors] = createSignal<
    Record<string, string>
  >({});
  const [settingsMetadata, setSettingsMetadata] = createSignal<
    Record<string, string | boolean>
  >({});
  const [settingsMetadataErrors, setSettingsMetadataErrors] = createSignal<
    Record<string, string>
  >({});
  const [projectFormMetadata, setProjectFormMetadata] = createSignal<
    Record<string, string | boolean>
  >({});
  const [projectFormMetadataErrors, setProjectFormMetadataErrors] =
    createSignal<Record<string, string>>({});
  const [boardSearch, setBoardSearch] = createSignal("");
  const [inviteRole, setInviteRole] = createSignal<UserRole>("member");
  const [inviteEmail, setInviteEmail] = createSignal("");
  const [createdInviteUrl, setCreatedInviteUrl] = createSignal("");
  const [inviteBusy, setInviteBusy] = createSignal(false);
  const [projects, setProjects] = createSignal<Project[]>([]);
  const [activeProject, setActiveProject] = createSignal<Project | null>(null);
  const [cards, setCards] = createSignal<Card[]>([]);
  const [columns, setColumns] = createSignal<BoardColumn[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [refreshing, setRefreshing] = createSignal(false);
  const [error, setError] = createSignal("");
  const [modalOpen, setModalOpen] = createSignal(false);
  const [modalMode, setModalMode] = createSignal<ModalMode>("create");
  const [editingCard, setEditingCard] = createSignal<Card | null>(null);
  const [confirmDelete, setConfirmDelete] = createSignal(false);
  const [projectsModalOpen, setProjectsModalOpen] = createSignal(false);
  const [projectName, setProjectName] = createSignal("");
  const [projectKeyPrefix, setProjectKeyPrefix] = createSignal("");
  const [creatingProject, setCreatingProject] = createSignal(false);
  const [projectSettingsOpen, setProjectSettingsOpen] = createSignal(false);
  const [settingsProject, setSettingsProject] = createSignal<Project | null>(
    null,
  );
  const [settingsName, setSettingsName] = createSignal("");
  const [settingsKeyPrefix, setSettingsKeyPrefix] = createSignal("");
  const [settingsDescription, setSettingsDescription] = createSignal("");
  const [settingsSaving, setSettingsSaving] = createSignal(false);
  const [settingsError, setSettingsError] = createSignal("");
  const [settingsConfirmDelete, setSettingsConfirmDelete] = createSignal(false);
  const [settingsBusy, setSettingsBusy] = createSignal(false);
  const [hiddenSectionOpen, setHiddenSectionOpen] = createSignal(false);
  const [archivedSectionOpen, setArchivedSectionOpen] = createSignal(false);
  const [dragProjectId, setDragProjectId] = createSignal<number | null>(null);
  const [dropIndicatorId, setDropIndicatorId] = createSignal<number | null>(
    null,
  );
  const [projectActionBusy, setProjectActionBusy] = createSignal(false);
  const [agentsModalOpen, setAgentsModalOpen] = createSignal(false);
  const [agents, setAgents] = createSignal<Agent[]>([]);
  const [agentsLoading, setAgentsLoading] = createSignal(false);
  const [agentsError, setAgentsError] = createSignal("");
  const [agentsInfo, setAgentsInfo] = createSignal("");
  const [agentName, setAgentName] = createSignal("");
  const [agentRole, setAgentRole] = createSignal<UserRole>("member");
  const [agentWebhookUrl, setAgentWebhookUrl] = createSignal("");
  const [agentCreateEvents, setAgentCreateEvents] = createSignal<
    WebhookEvent[]
  >([]);
  const [agentCreateProjectIds, setAgentCreateProjectIds] = createSignal<
    number[]
  >([]);
  const [creatingAgent, setCreatingAgent] = createSignal(false);
  const [createdToken, setCreatedToken] = createSignal("");
  const [createdAgentName, setCreatedAgentName] = createSignal("");
  const [createdWebhookSecret, setCreatedWebhookSecret] = createSignal("");
  const [copyStatus, setCopyStatus] = createSignal("");
  const [claimBusy, setClaimBusy] = createSignal(false);
  const [leaseNow, setLeaseNow] = createSignal(Date.now());
  const [confirmRevokeId, setConfirmRevokeId] = createSignal<string | null>(
    null,
  );
  const [revokingId, setRevokingId] = createSignal<string | null>(null);
  const [editingWebhookId, setEditingWebhookId] = createSignal<string | null>(
    null,
  );
  const [editWebhookUrl, setEditWebhookUrl] = createSignal("");
  const [editWebhookEvents, setEditWebhookEvents] = createSignal<
    WebhookEvent[]
  >([]);
  const [editWebhookProjectIds, setEditWebhookProjectIds] = createSignal<
    number[]
  >([]);
  const [savingWebhookId, setSavingWebhookId] = createSignal<string | null>(
    null,
  );
  const [deliveriesByAgent, setDeliveriesByAgent] = createSignal<
    Record<string, WebhookDelivery[]>
  >({});
  const [deliveriesLoadingId, setDeliveriesLoadingId] = createSignal<
    string | null
  >(null);
  const [deliveriesOpenId, setDeliveriesOpenId] = createSignal<string | null>(
    null,
  );
  const [accountMenuOpen, setAccountMenuOpen] = createSignal(false);
  const [theme, setTheme] = createSignal<ColorTheme>(readStoredTheme());
  const [boardView, setBoardView] = createSignal<BoardView>("board");
  const [columnsModalOpen, setColumnsModalOpen] = createSignal(false);
  const [pluginsModalOpen, setPluginsModalOpen] = createSignal(false);
  const [pluginsStatus, setPluginsStatus] = createSignal<PluginsStatus | null>(
    null,
  );
  const [pluginsLoading, setPluginsLoading] = createSignal(false);
  const [pluginsReloading, setPluginsReloading] = createSignal(false);
  const [pluginsError, setPluginsError] = createSignal("");
  const [pluginsInfo, setPluginsInfo] = createSignal("");
  const [columnDrafts, setColumnDrafts] = createSignal<ColumnDraft[]>([]);
  const [columnsBusy, setColumnsBusy] = createSignal(false);
  const [columnsError, setColumnsError] = createSignal("");
  const [columnsInfo, setColumnsInfo] = createSignal("");
  const [newColumnName, setNewColumnName] = createSignal("");
  const [newColumnStage, setNewColumnStage] =
    createSignal<StageType>("active");
  const [newColumnWip, setNewColumnWip] = createSignal("");
  const [metricsDays, setMetricsDays] = createSignal<7 | 14 | 30>(14);
  const [metrics, setMetrics] = createSignal<FlowMetrics | null>(null);
  const [metricsLoading, setMetricsLoading] = createSignal(false);
  const [metricsError, setMetricsError] = createSignal("");
  const [sidebarCollapsed, setSidebarCollapsed] = createSignal(
    readSidebarCollapsed(),
  );
  const [mobileSidebarOpen, setMobileSidebarOpen] = createSignal(false);
  const [isMobileViewport, setIsMobileViewport] = createSignal(false);
  const [formTitle, setFormTitle] = createSignal("");
  const [formDescription, setFormDescription] = createSignal("");
  const [formColumnId, setFormColumnId] = createSignal("");
  const [formWorkType, setFormWorkType] = createSignal("feature");
  const [formClassOfService, setFormClassOfService] = createSignal("standard");
  const [formEstimate, setFormEstimate] = createSignal("");
  const [formDueDate, setFormDueDate] = createSignal("");
  const [formBlocked, setFormBlocked] = createSignal(false);
  const [formBlockerReason, setFormBlockerReason] = createSignal("");
  const [formAcceptance, setFormAcceptance] = createSignal("");
  const [formAssigneeKey, setFormAssigneeKey] = createSignal("");
  const [formTagIds, setFormTagIds] = createSignal<string[]>([]);
  const [actors, setActors] = createSignal<AssignableActor[]>([]);
  const [projectTags, setProjectTags] = createSignal<CardTag[]>([]);
  const [newTagName, setNewTagName] = createSignal("");
  const [newTagColor, setNewTagColor] = createSignal(TAG_COLOR_PRESETS[0]!);
  const [tagBusy, setTagBusy] = createSignal(false);
  const [cardTransitions, setCardTransitions] = createSignal<CardTransition[]>(
    [],
  );
  const [transitionsLoading, setTransitionsLoading] = createSignal(false);
  const [transitionsError, setTransitionsError] = createSignal("");
  const [cardSubtasks, setCardSubtasks] = createSignal<CardSubtask[]>([]);
  const [subtasksLoading, setSubtasksLoading] = createSignal(false);
  const [newSubtaskTitle, setNewSubtaskTitle] = createSignal("");
  const [subtaskBusy, setSubtaskBusy] = createSignal(false);
  const [cardComments, setCardComments] = createSignal<CardComment[]>([]);
  const [commentsLoading, setCommentsLoading] = createSignal(false);
  const [newCommentBody, setNewCommentBody] = createSignal("");
  const [commentBusy, setCommentBusy] = createSignal(false);
  const [cardDependencies, setCardDependencies] = createSignal<
    CardDependency[]
  >([]);
  const [depsLoading, setDepsLoading] = createSignal(false);
  const [depRelation, setDepRelation] =
    createSignal<DependencyRelation>("blocks");
  const [depPeerId, setDepPeerId] = createSignal("");
  const [depBusy, setDepBusy] = createSignal(false);
  const [dragOverColumnId, setDragOverColumnId] = createSignal<string | null>(
    null,
  );
  const [dropIndex, setDropIndex] = createSignal<number | null>(null);
  const [draggingId, setDraggingId] = createSignal<number | null>(null);
  // Suppress click-to-edit after an HTML5 drag so drop does not open the modal.
  let suppressCardClick = false;
  let loadGeneration = 0;
  let titleInputRef: HTMLInputElement | undefined;
  let projectNameInputRef: HTMLInputElement | undefined;
  let agentNameInputRef: HTMLInputElement | undefined;
  let openButtonRef: HTMLButtonElement | undefined;
  let projectsLinkRef: HTMLButtonElement | undefined;
  let sidebarToggleRef: HTMLButtonElement | undefined;
  let accountMenuButtonRef: HTMLButtonElement | undefined;
  let accountMenuRef: HTMLDivElement | undefined;
  let authEmailInputRef: HTMLInputElement | undefined;
  let cardDialogRef: HTMLDialogElement | undefined;
  let projectsDialogRef: HTMLDialogElement | undefined;
  let projectSettingsDialogRef: HTMLDialogElement | undefined;
  let agentsDialogRef: HTMLDialogElement | undefined;
  let columnsDialogRef: HTMLDialogElement | undefined;
  let columnsButtonRef: HTMLButtonElement | undefined;
  let passwordDialogRef: HTMLDialogElement | undefined;
  let usersDialogRef: HTMLDialogElement | undefined;
  let customFieldsDialogRef: HTMLDialogElement | undefined;
  let pluginsDialogRef: HTMLDialogElement | undefined;
  let pluginsButtonRef: HTMLButtonElement | undefined;

  const isAdmin = () => user()?.role === "admin";
  const pluginsBadge = () => pluginsBadgeCounts(pluginsStatus());

  const activeCardFields = () =>
    customFields().filter(
      (f) => f.entity_type === "card" && !f.archived_at,
    );
  const activeProjectFields = () =>
    customFields().filter(
      (f) => f.entity_type === "project" && !f.archived_at,
    );
  const managedFieldsForTab = () =>
    customFields().filter((f) => f.entity_type === customFieldsTab());
  const showOnCardFields = () =>
    activeCardFields().filter((f) => f.show_on_card);
  function blankMetadataValues(
    defs: CustomFieldDefinition[],
  ): Record<string, string | boolean> {
    const out: Record<string, string | boolean> = {};
    for (const def of defs) {
      out[def.key] = def.field_type === "boolean" ? false : "";
    }
    return out;
  }

  function valuesFromMetadata(
    defs: CustomFieldDefinition[],
    metadata: Record<string, unknown> | undefined | null,
  ): Record<string, string | boolean> {
    const meta = metadataFromCard(metadata as never);
    const out = blankMetadataValues(defs);
    for (const def of defs) {
      out[def.key] = metadataValueToForm(def, meta);
    }
    return out;
  }

  async function loadCustomFields(includeArchived = true) {
    setCustomFieldsLoading(true);
    try {
      const fields = await fetchCustomFields({
        include_archived: includeArchived,
      });
      setCustomFields(fields);
    } catch (err) {
      setCustomFieldsError(
        err instanceof Error ? err.message : "Could not load custom fields.",
      );
    } finally {
      setCustomFieldsLoading(false);
    }
  }

  function resetCustomFieldForm() {
    setCfLabel("");
    setCfKey("");
    setCfKeyTouched(false);
    setCfType("text");
    setCfOptionsText("");
    setCfRequired(false);
    setCfShowOnCard(false);
    setCfEditingId(null);
    setCfConfirmDeleteId(null);
  }

  function openCustomFieldsModal() {
    if (!isAdmin()) {
      setError("Admin role required to manage custom fields.");
      return;
    }
    setCustomFieldsError("");
    setCustomFieldsInfo("");
    resetCustomFieldForm();
    setCustomFieldsTab("card");
    setCustomFieldsModalOpen(true);
    void loadCustomFields(true);
  }

  function openCustomFieldsFromAccountMenu() {
    closeAccountMenu();
    openCustomFieldsModal();
  }

  function closeCustomFieldsModal() {
    setCustomFieldsModalOpen(false);
    setCustomFieldsError("");
    setCustomFieldsInfo("");
    resetCustomFieldForm();
    if (customFieldsDialogRef?.open) customFieldsDialogRef.close();
  }

  function onCustomFieldsDialogClose() {
    setCustomFieldsModalOpen(false);
    resetCustomFieldForm();
  }

  function beginEditCustomField(field: CustomFieldDefinition) {
    setCfEditingId(field.id);
    setCfLabel(field.label);
    setCfKey(field.key);
    setCfKeyTouched(true);
    setCfType(field.field_type);
    setCfOptionsText(field.options.join(", "));
    setCfRequired(field.required);
    setCfShowOnCard(field.show_on_card);
    setCfConfirmDeleteId(null);
    setCustomFieldsError("");
  }

  async function onSaveCustomField(e: Event) {
    e.preventDefault();
    if (!isAdmin() || customFieldsBusy()) return;
    const label = cfLabel().trim();
    if (!label) {
      setCustomFieldsError("Label is required.");
      return;
    }
    const key = (cfKeyTouched() ? cfKey() : slugifyKey(label)).trim();
    if (!isValidFieldKey(key)) {
      setCustomFieldsError(
        "Key must start with a letter and use lowercase letters, digits, or underscores.",
      );
      return;
    }
    const options =
      cfType() === "select"
        ? cfOptionsText()
            .split(/[,\n]/)
            .map((s) => s.trim())
            .filter(Boolean)
        : [];
    if (cfType() === "select" && options.length === 0) {
      setCustomFieldsError("Select fields need at least one option.");
      return;
    }
    setCustomFieldsBusy(true);
    setCustomFieldsError("");
    setCustomFieldsInfo("");
    try {
      const editingId = cfEditingId();
      if (editingId != null) {
        await patchCustomField(editingId, {
          label,
          options: cfType() === "select" ? options : [],
          required: cfRequired(),
          show_on_card:
            customFieldsTab() === "card" ? cfShowOnCard() : false,
        });
        setCustomFieldsInfo("Field updated.");
      } else {
        await createCustomField({
          entity_type: customFieldsTab(),
          label,
          key,
          field_type: cfType(),
          options: cfType() === "select" ? options : undefined,
          required: cfRequired(),
          show_on_card:
            customFieldsTab() === "card" ? cfShowOnCard() : false,
        });
        setCustomFieldsInfo("Field created.");
      }
      resetCustomFieldForm();
      await loadCustomFields(true);
    } catch (err) {
      setCustomFieldsError(
        err instanceof Error ? err.message : "Could not save field.",
      );
    } finally {
      setCustomFieldsBusy(false);
    }
  }

  async function onMoveCustomField(fieldId: number, direction: -1 | 1) {
    if (!isAdmin() || customFieldsBusy()) return;
    const list = managedFieldsForTab();
    const index = list.findIndex((f) => f.id === fieldId);
    if (index < 0) return;
    const swap = index + direction;
    if (swap < 0 || swap >= list.length) return;
    const next = [...list];
    const tmp = next[index]!;
    next[index] = next[swap]!;
    next[swap] = tmp;
    setCustomFieldsBusy(true);
    setCustomFieldsError("");
    try {
      await reorderCustomFields(
        customFieldsTab(),
        next.map((f) => f.id),
      );
      await loadCustomFields(true);
    } catch (err) {
      setCustomFieldsError(
        err instanceof Error ? err.message : "Could not reorder fields.",
      );
    } finally {
      setCustomFieldsBusy(false);
    }
  }

  async function onToggleArchiveCustomField(field: CustomFieldDefinition) {
    if (!isAdmin() || customFieldsBusy()) return;
    setCustomFieldsBusy(true);
    setCustomFieldsError("");
    try {
      await patchCustomField(field.id, { archived: !field.archived_at });
      await loadCustomFields(true);
    } catch (err) {
      setCustomFieldsError(
        err instanceof Error ? err.message : "Could not update field.",
      );
    } finally {
      setCustomFieldsBusy(false);
    }
  }

  async function onDeleteCustomField(fieldId: number) {
    if (!isAdmin() || customFieldsBusy()) return;
    if (cfConfirmDeleteId() !== fieldId) {
      setCfConfirmDeleteId(fieldId);
      return;
    }
    setCustomFieldsBusy(true);
    setCustomFieldsError("");
    try {
      await deleteCustomField(fieldId);
      if (cfEditingId() === fieldId) resetCustomFieldForm();
      setCfConfirmDeleteId(null);
      setCustomFieldsInfo("Field deleted.");
      await loadCustomFields(true);
    } catch (err) {
      setCustomFieldsError(
        err instanceof Error ? err.message : "Could not delete field.",
      );
    } finally {
      setCustomFieldsBusy(false);
    }
  }

  function cardMatchesBoardFilters(card: Card): boolean {
    return cardMatchesSearchQuery(card, boardSearch(), {
      customFields: activeCardFields(),
    });
  }

  function onBadgeFilter(
    fieldKey: string,
    value: string | number | boolean,
  ) {
    setBoardSearch((prev) =>
      toggleFieldValueToken(prev, fieldKey, String(value)),
    );
  }
  const canWriteBoard = () => {
    const role = user()?.role;
    return role === "admin" || role === "member";
  };
  /** Shared project create/edit/archive/delete (not viewer). */
  const canManageProjects = () => canWriteBoard();
  const isAuthMode = () => authSessionMode() === "auth";

  const activeVisibleProjects = () =>
    projects().filter((p) => isProjectActiveVisible(p));
  const hiddenProjects = () =>
    projects().filter((p) => isProjectHidden(p) && !isProjectArchived(p));
  const archivedProjects = () => projects().filter((p) => isProjectArchived(p));

  const roleLabel = () => {
    const role = user()?.role;
    if (role === "admin") return "Admin";
    if (role === "member") return "Member";
    if (role === "viewer") return "Viewer";
    return role ?? "";
  };

  const userInitial = () => {
    const email = user()?.email?.trim() ?? "";
    return email ? email.charAt(0).toUpperCase() : "?";
  };

  function closeAccountMenu(options?: { restoreFocus?: boolean }) {
    if (!accountMenuOpen()) return;
    setAccountMenuOpen(false);
    if (options?.restoreFocus) {
      queueMicrotask(() => accountMenuButtonRef?.focus());
    }
  }

  function toggleAccountMenu() {
    setAccountMenuOpen((open) => !open);
  }

  function commitCards(
    projectId: number | null | undefined,
    next: Card[] | ((prev: Card[]) => Card[]),
  ) {
    setCards((prev) => {
      const resolved = typeof next === "function" ? next(prev) : next;
      if (projectId != null && projectId > 0) {
        cardsCache.set(projectId, resolved);
      }
      return resolved;
    });
  }

  function commitColumns(projectId: number, next: BoardColumn[]) {
    columnsCache.set(projectId, next);
    setColumns(next);
  }

  async function loadBoard(projectId: number) {
    const generation = ++loadGeneration;
    const cachedCards = cardsCache.get(projectId);
    const cachedColumns = columnsCache.get(projectId);
    if (cachedCards) {
      setCards(cachedCards);
      setLoading(false);
      setRefreshing(true);
    } else {
      setCards([]);
      setLoading(true);
      setRefreshing(false);
    }
    if (cachedColumns) {
      setColumns(cachedColumns);
    } else {
      setColumns(fallbackBoardColumns(projectId));
    }
    setError("");
    void loadProjectTags(projectId);
    try {
      const [nextCards, nextColumns] = await Promise.all([
        fetchCards(projectId),
        fetchBoardColumns(projectId),
      ]);
      if (generation !== loadGeneration) return;
      cardsCache.set(projectId, nextCards);
      setCards(nextCards);
      commitColumns(projectId, nextColumns);
    } catch (err) {
      if (generation !== loadGeneration) return;
      setError(err instanceof Error ? err.message : "Failed to load cards.");
    } finally {
      if (generation === loadGeneration) {
        setLoading(false);
        setRefreshing(false);
      }
    }
  }

  function resetBoardState() {
    clearCardsCache();
    loadGeneration += 1;
    setProjects([]);
    setActiveProject(null);
    setCards([]);
    setColumns([]);
    setError("");
    setLoading(false);
    setRefreshing(false);
    setModalOpen(false);
    setProjectsModalOpen(false);
    setProjectSettingsOpen(false);
    setSettingsProject(null);
    setSettingsConfirmDelete(false);
    setAgentsModalOpen(false);
    setColumnsModalOpen(false);
    setPluginsModalOpen(false);
    setBoardView("board");
    setMetrics(null);
    setMetricsError("");
    setColumnsError("");
    setColumnsInfo("");
    setAccountMenuOpen(false);
    setAgents([]);
    setAgentsError("");
    setAgentsInfo("");
    setPluginsStatus(null);
    setPluginsError("");
    setPluginsInfo("");
    setCreatedToken("");
    setCreatedWebhookSecret("");
    setAgentWebhookUrl("");
    setEditingWebhookId(null);
    setConfirmRevokeId(null);
    setEditingCard(null);
    setConfirmDelete(false);
  }

  async function bootstrap() {
    const generation = ++loadGeneration;
    setLoading(true);
    setRefreshing(false);
    setError("");
    try {
      void loadCustomFields(true);
      void loadPluginsStatus({ quiet: true });
      const list = await fetchProjects();
      if (generation !== loadGeneration) return;
      setProjects(list);
      const first = firstVisibleProject(list);
      setActiveProject(first);
      if (first) {
        const cachedCards = cardsCache.get(first.id);
        const cachedColumns = columnsCache.get(first.id);
        if (cachedCards) {
          setCards(cachedCards);
          setLoading(false);
          setRefreshing(true);
        }
        if (cachedColumns) {
          setColumns(cachedColumns);
        } else {
          setColumns(fallbackBoardColumns(first.id));
        }
        const [nextCards, nextColumns] = await Promise.all([
          fetchCards(first.id),
          fetchBoardColumns(first.id),
        ]);
        if (generation !== loadGeneration) return;
        cardsCache.set(first.id, nextCards);
        setCards(nextCards);
        commitColumns(first.id, nextColumns);
      } else {
        setCards([]);
        setColumns([]);
        setError("No projects yet. Create one to get started.");
      }
    } catch (err) {
      if (generation !== loadGeneration) return;
      setError(err instanceof Error ? err.message : "Failed to load projects.");
      setCards([]);
      setColumns([]);
    } finally {
      if (generation === loadGeneration) {
        setLoading(false);
        setRefreshing(false);
      }
    }
  }

  async function initAuth() {
    setAuthReady(false);
    try {
      const status = await fetchAuthStatus();
      setAuthSessionMode(status.mode === "auth" ? "auth" : "open");
      setNeedsSetup(Boolean(status.needs_setup));
      setAuthStatus({
        setup_token_required: Boolean(status.setup_token_required),
      });
      setUser(status.user);
      if (status.needs_setup) {
        setAuthMode("setup");
        resetBoardState();
      } else if (inviteCode() && !status.user) {
        setAuthMode("invite");
        resetBoardState();
      } else if (status.user) {
        setAuthMode("signin");
        void bootstrap();
      } else {
        setAuthMode("signin");
        resetBoardState();
      }
    } catch (err) {
      setUser(null);
      resetBoardState();
      setAuthError(
        err instanceof Error ? err.message : "Could not check sign-in status.",
      );
    } finally {
      setAuthReady(true);
      queueMicrotask(() => authEmailInputRef?.focus());
    }
  }

  onMount(() => {
    applyTheme(theme());
    const hashResult = consumeAuthRedirectHash();
    if (hashResult) {
      setAuthMode("signin");
      if (hashResult.error) {
        setAuthError(hashResult.error);
        setAuthInfo("");
      } else if (hashResult.info) {
        setAuthInfo(hashResult.info);
        setAuthError("");
      }
    }
    if (inviteCode()) {
      setAuthMode("invite");
    }
    void initAuth();

    const media = window.matchMedia("(max-width: 767px)");
    const syncViewport = () => {
      setIsMobileViewport(media.matches);
      if (!media.matches) setMobileSidebarOpen(false);
    };
    syncViewport();
    media.addEventListener("change", syncViewport);
    onCleanup(() => media.removeEventListener("change", syncViewport));

    const leaseTimer = window.setInterval(() => setLeaseNow(Date.now()), 15_000);
    onCleanup(() => window.clearInterval(leaseTimer));
  });

  function switchAuthMode(mode: AuthMode) {
    setAuthMode(mode);
    setAuthError("");
    setAuthInfo("");
  }

  async function onAuthSubmit(e: Event) {
    e.preventDefault();
    if (authBusy()) return;
    const email = authEmail().trim();
    const password = authPassword();
    const displayName = authDisplayName().trim();
    if (!email || !password) {
      setAuthError("Email and password are required.");
      return;
    }

    setAuthBusy(true);
    setAuthError("");
    setAuthInfo("");
    try {
      let nextUser: AuthUser;
      if (authMode() === "setup") {
        const setupToken = authSetupToken().trim();
        if (authStatus().setup_token_required && !setupToken) {
          setAuthError("Setup token is required.");
          return;
        }
        nextUser = await setupAdmin({
          email,
          password,
          display_name: displayName || undefined,
          setup_token: setupToken || undefined,
        });
        setNeedsSetup(false);
        setAuthStatus({ setup_token_required: false });
        setAuthSetupToken("");
      } else if (authMode() === "invite") {
        const code = inviteCode().trim();
        if (!code) {
          setAuthError("Invite code is missing from the URL.");
          return;
        }
        nextUser = await acceptInvite({
          code,
          email,
          password,
          display_name: displayName || undefined,
        });
        clearInviteFromUrl();
        setInviteCode("");
      } else {
        nextUser = await login(email, password);
      }
      clearCardsCache();
      setUser(nextUser);
      setAuthPassword("");
      setAuthDisplayName("");
      setAuthMode("signin");
      void bootstrap();
    } catch (err) {
      setAuthError(
        err instanceof Error ? err.message : "Authentication failed.",
      );
    } finally {
      setAuthBusy(false);
    }
  }

  async function onSignOut() {
    try {
      await logout();
    } catch {
      // Local session clear still proceeds.
    }
    setUser(null);
    setAuthPassword("");
    setAuthError("");
    setAuthInfo("");
    setPasswordModalOpen(false);
    setUsersModalOpen(false);
    resetBoardState();
    if (needsSetup()) {
      setAuthMode("setup");
    } else if (inviteCode()) {
      setAuthMode("invite");
    } else {
      setAuthMode("signin");
    }
    queueMicrotask(() => authEmailInputRef?.focus());
  }

  function orderedColumns(): BoardColumn[] {
    return [...columns()].sort(
      (a, b) => a.position - b.position || a.id.localeCompare(b.id),
    );
  }

  function cardsForColumn(column: BoardColumn): Card[] {
    return sortCardsByPosition(
      cards().filter(
        (card) =>
          cardBelongsToColumn(card, column) && cardMatchesBoardFilters(card),
      ),
    );
  }

  function columnById(id: string): BoardColumn | undefined {
    return orderedColumns().find((col) => col.id === id);
  }

  function firstColumn(): BoardColumn | undefined {
    return orderedColumns()[0];
  }

  function resolveCardColumn(card: Card): BoardColumn | undefined {
    const cols = orderedColumns();
    if (card.column_id != null) {
      const match = cols.find((col) => col.id === card.column_id);
      if (match) return match;
    }
    const status = typeof card.status === "string" ? card.status : "todo";
    return cols.find((col) => col.slug === status) ?? cols[0];
  }

  function statusForColumn(column: BoardColumn): string {
    return statusFromColumn(column);
  }

  function assigneeKey(type?: string | null, id?: string | null): string {
    if (!type || !id) return "";
    return `${type}:${id}`;
  }

  function parseAssigneeKey(key: string): {
    assignee_type: string | null;
    assignee_id: string | null;
  } {
    const trimmed = key.trim();
    if (!trimmed) {
      return { assignee_type: null, assignee_id: null };
    }
    const idx = trimmed.indexOf(":");
    if (idx < 1) {
      return { assignee_type: null, assignee_id: null };
    }
    return {
      assignee_type: trimmed.slice(0, idx),
      assignee_id: trimmed.slice(idx + 1),
    };
  }

  async function ensureActorsLoaded() {
    if (actors().length > 0) return;
    try {
      setActors(await fetchActors());
    } catch {
      // Assignee picker stays empty; card save still works.
    }
  }

  async function loadProjectTags(projectId: number) {
    try {
      setProjectTags(await fetchProjectTags(projectId));
    } catch {
      setProjectTags([]);
    }
  }

  function resetCardForm(column?: BoardColumn) {
    const target = column ?? firstColumn();
    setFormTitle("");
    setFormDescription("");
    setFormColumnId(target?.id ?? "");
    setFormWorkType("feature");
    setFormClassOfService("standard");
    setFormEstimate("");
    setFormDueDate("");
    setFormBlocked(false);
    setFormBlockerReason("");
    setFormAcceptance("");
    setFormAssigneeKey("");
    setFormTagIds([]);
    setNewTagName("");
    setNewTagColor(TAG_COLOR_PRESETS[0]!);
    setCardTransitions([]);
    setTransitionsError("");
    setTransitionsLoading(false);
    setCardSubtasks([]);
    setSubtasksLoading(false);
    setNewSubtaskTitle("");
    setSubtaskBusy(false);
    setCardComments([]);
    setCommentsLoading(false);
    setNewCommentBody("");
    setCommentBusy(false);
    setCardDependencies([]);
    setDepsLoading(false);
    setDepRelation("blocks");
    setDepPeerId("");
    setDepBusy(false);
    setFormMetadata(blankMetadataValues(activeCardFields()));
    setFormMetadataErrors({});
  }

  function fillCardForm(card: Card) {
    const column = resolveCardColumn(card);
    setFormTitle(card.title);
    setFormDescription(card.description ?? "");
    setFormColumnId(column?.id ?? "");
    setFormWorkType(defaultWorkType(card.work_type));
    setFormClassOfService(defaultClassOfService(card.class_of_service));
    setFormEstimate(
      card.estimate == null || Number.isNaN(card.estimate)
        ? ""
        : String(card.estimate),
    );
    setFormDueDate(dateInputValue(card.due_date));
    setFormBlocked(Boolean(card.is_blocked));
    setFormBlockerReason(card.blocker_reason ?? "");
    setFormAcceptance(card.acceptance_criteria ?? "");
    setFormAssigneeKey(assigneeKey(card.assignee_type, card.assignee_id));
    setFormTagIds((card.tags ?? []).map((tag) => tag.id));
    setNewTagName("");
    setNewTagColor(TAG_COLOR_PRESETS[0]!);
    setFormMetadata(valuesFromMetadata(activeCardFields(), card.metadata));
    setFormMetadataErrors({});
  }

  function cardWritePayload() {
    const column = columnById(formColumnId()) ?? firstColumn();
    const estimate = parseEstimate(formEstimate());
    const due = formDueDate().trim();
    const assignee = parseAssigneeKey(formAssigneeKey());
    const metadata = buildMetadataPayload(activeCardFields(), formMetadata());
    const payload = {
      title: formTitle().trim(),
      description: formDescription(),
      work_type: formWorkType(),
      class_of_service: formClassOfService(),
      estimate,
      due_date: due || null,
      is_blocked: formBlocked(),
      blocker_reason: formBlocked() ? formBlockerReason().trim() || null : null,
      acceptance_criteria: formAcceptance().trim() || null,
      assignee_type: assignee.assignee_type,
      assignee_id: assignee.assignee_id,
      tag_ids: formTagIds(),
      status: column ? statusForColumn(column) : "todo",
      column_id:
        column && !isSyntheticColumn(column) ? column.id : undefined,
      metadata,
    };
    return { column, payload };
  }

  function toggleFormTag(tagId: string) {
    setFormTagIds((prev) =>
      prev.includes(tagId)
        ? prev.filter((id) => id !== tagId)
        : [...prev, tagId],
    );
  }

  async function onCreateTagInline(e: Event) {
    e.preventDefault();
    const project = activeProject();
    const name = newTagName().trim();
    if (!project || !name || tagBusy()) return;
    setTagBusy(true);
    try {
      const tag = await createProjectTag({
        project_id: project.id,
        name,
        color_hex: newTagColor(),
      });
      setProjectTags((prev) =>
        [...prev.filter((row) => row.id !== tag.id), tag].sort((a, b) =>
          a.name.localeCompare(b.name),
        ),
      );
      setFormTagIds((prev) =>
        prev.includes(tag.id) ? prev : [...prev, tag.id],
      );
      setNewTagName("");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not create tag.");
    } finally {
      setTagBusy(false);
    }
  }

  async function onDeleteTag(tagId: string) {
    if (tagBusy()) return;
    setTagBusy(true);
    try {
      await deleteProjectTag(tagId);
      setProjectTags((prev) => prev.filter((tag) => tag.id !== tagId));
      setFormTagIds((prev) => prev.filter((id) => id !== tagId));
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not delete tag.");
    } finally {
      setTagBusy(false);
    }
  }

  function clearError() {
    setError("");
  }

  function canCreateCards(): boolean {
    const project = activeProject();
    return project != null && project.id > 0 && canWriteBoard();
  }

  function openCreateModal(column?: BoardColumn) {
    if (!canCreateCards()) {
      setError("Select or create a project first.");
      return;
    }
    setModalMode("create");
    setEditingCard(null);
    setConfirmDelete(false);
    resetCardForm(column);
    clearError();
    setModalOpen(true);
    void ensureActorsLoaded();
    const project = activeProject();
    if (project) void loadProjectTags(project.id);
  }

  function openProjectsModal() {
    setProjectName("");
    setProjectKeyPrefix("");
    setProjectFormMetadata(blankMetadataValues(activeProjectFields()));
    setProjectFormMetadataErrors({});
    clearError();
    setMobileSidebarOpen(false);
    setProjectsModalOpen(true);
  }

  function draftsFromColumns(cols: BoardColumn[]): ColumnDraft[] {
    return [...cols]
      .sort((a, b) => a.position - b.position || a.id.localeCompare(b.id))
      .map((col) => ({
        id: col.id,
        name: col.name,
        stage_type: col.stage_type,
        wip_limit:
          col.wip_limit == null || col.wip_limit === undefined
            ? ""
            : String(col.wip_limit),
      }));
  }

  function openColumnsModal() {
    if (!isAdmin()) {
      setError("Admin role required to manage columns.");
      return;
    }
    if (!activeProject()) {
      setError("Select or create a project first.");
      return;
    }
    setColumnsError("");
    setColumnsInfo("");
    setNewColumnName("");
    setNewColumnStage("active");
    setNewColumnWip("");
    setColumnDrafts(draftsFromColumns(orderedColumns()));
    setColumnsModalOpen(true);
  }

  function closeColumnsModal() {
    setColumnsModalOpen(false);
  }

  function onColumnsDialogClose() {
    setColumnsModalOpen(false);
    queueMicrotask(() => columnsButtonRef?.focus());
  }

  function updateColumnDraft(
    columnId: string,
    patch: Partial<ColumnDraft>,
  ) {
    setColumnDrafts((prev) =>
      prev.map((row) => (row.id === columnId ? { ...row, ...patch } : row)),
    );
  }

  async function saveColumnDraft(columnId: string) {
    const draft = columnDrafts().find((row) => row.id === columnId);
    if (!draft) return;
    const name = draft.name.trim();
    if (!name) {
      setColumnsError("Column name is required.");
      return;
    }
    let wip: number | null = null;
    if (draft.wip_limit.trim()) {
      const parsed = Number(draft.wip_limit);
      if (!Number.isFinite(parsed) || parsed < 1) {
        setColumnsError("WIP limit must be a positive integer or blank.");
        return;
      }
      wip = Math.floor(parsed);
    }
    setColumnsBusy(true);
    setColumnsError("");
    try {
      const updated = await updateBoardColumn(columnId, {
        name,
        stage_type: draft.stage_type,
        wip_limit: wip,
      });
      const project = activeProject();
      if (!project) return;
      const next = orderedColumns().map((col) =>
        col.id === columnId ? { ...col, ...updated } : col,
      );
      commitColumns(project.id, next);
      setColumnDrafts(draftsFromColumns(next));
      setColumnsInfo(`Saved “${updated.name}”.`);
    } catch (err) {
      setColumnsError(
        err instanceof Error ? err.message : "Failed to update column.",
      );
    } finally {
      setColumnsBusy(false);
    }
  }

  async function moveColumnDraft(columnId: string, direction: -1 | 1) {
    const project = activeProject();
    if (!project) return;
    const drafts = columnDrafts();
    const index = drafts.findIndex((row) => row.id === columnId);
    const swapWith = index + direction;
    if (index < 0 || swapWith < 0 || swapWith >= drafts.length) return;
    const nextDrafts = [...drafts];
    const tmp = nextDrafts[index]!;
    nextDrafts[index] = nextDrafts[swapWith]!;
    nextDrafts[swapWith] = tmp;
    setColumnDrafts(nextDrafts);
    setColumnsBusy(true);
    setColumnsError("");
    try {
      const reordered = await reorderBoardColumns(
        project.id,
        nextDrafts.map((row) => row.id),
      );
      commitColumns(project.id, reordered);
      setColumnDrafts(draftsFromColumns(reordered));
      setColumnsInfo("Column order updated.");
    } catch (err) {
      setColumnDrafts(draftsFromColumns(orderedColumns()));
      setColumnsError(
        err instanceof Error ? err.message : "Failed to reorder columns.",
      );
    } finally {
      setColumnsBusy(false);
    }
  }

  async function removeColumn(columnId: string) {
    const project = activeProject();
    if (!project) return;
    setColumnsBusy(true);
    setColumnsError("");
    try {
      await deleteBoardColumn(columnId);
      const next = orderedColumns().filter((col) => col.id !== columnId);
      commitColumns(project.id, next);
      setColumnDrafts(draftsFromColumns(next));
      setColumnsInfo("Column deleted.");
    } catch (err) {
      setColumnsError(
        err instanceof Error ? err.message : "Failed to delete column.",
      );
    } finally {
      setColumnsBusy(false);
    }
  }

  async function onAddColumn(e: Event) {
    e.preventDefault();
    const project = activeProject();
    if (!project) return;
    const name = newColumnName().trim();
    if (!name) {
      setColumnsError("Column name is required.");
      return;
    }
    let wip: number | null | undefined = undefined;
    if (newColumnWip().trim()) {
      const parsed = Number(newColumnWip());
      if (!Number.isFinite(parsed) || parsed < 1) {
        setColumnsError("WIP limit must be a positive integer or blank.");
        return;
      }
      wip = Math.floor(parsed);
    }
    setColumnsBusy(true);
    setColumnsError("");
    try {
      const created = await createBoardColumn(project.id, {
        name,
        stage_type: newColumnStage(),
        wip_limit: wip,
      });
      const next = [...orderedColumns(), created].sort(
        (a, b) => a.position - b.position || a.id.localeCompare(b.id),
      );
      commitColumns(project.id, next);
      setColumnDrafts(draftsFromColumns(next));
      setNewColumnName("");
      setNewColumnStage("active");
      setNewColumnWip("");
      setColumnsInfo(`Added “${created.name}”.`);
    } catch (err) {
      setColumnsError(
        err instanceof Error ? err.message : "Failed to add column.",
      );
    } finally {
      setColumnsBusy(false);
    }
  }

  async function loadMetrics(projectId: number, days: 7 | 14 | 30) {
    setMetricsLoading(true);
    setMetricsError("");
    try {
      const data = await fetchProjectMetrics(projectId, days);
      setMetrics(data);
    } catch (err) {
      setMetrics(null);
      setMetricsError(
        err instanceof Error ? err.message : "Failed to load metrics.",
      );
    } finally {
      setMetricsLoading(false);
    }
  }

  function switchBoardView(view: BoardView) {
    setBoardView(view);
    if (view === "metrics") {
      const project = activeProject();
      if (project) void loadMetrics(project.id, metricsDays());
    }
  }

  function setMetricsWindow(days: 7 | 14 | 30) {
    setMetricsDays(days);
    const project = activeProject();
    if (project && boardView() === "metrics") {
      void loadMetrics(project.id, days);
    }
  }

  function toggleTheme() {
    const next: ColorTheme = theme() === "dark" ? "light" : "dark";
    setTheme(next);
    applyTheme(next);
  }

  function toggleSidebar() {
    if (isMobileViewport()) {
      setMobileSidebarOpen((open) => !open);
      return;
    }
    setSidebarCollapsed((collapsed) => {
      const next = !collapsed;
      persistSidebarCollapsed(next);
      return next;
    });
  }

  function closeMobileSidebar() {
    setMobileSidebarOpen(false);
  }

  const sidebarState = () => {
    if (isMobileViewport()) {
      return mobileSidebarOpen() ? "open" : "closed";
    }
    return sidebarCollapsed() ? "collapsed" : "open";
  };

  function closeProjectsModal() {
    if (creatingProject()) return;
    setProjectsModalOpen(false);
    setProjectName("");
    setProjectKeyPrefix("");
    if (projectsDialogRef?.open) projectsDialogRef.close();
    queueMicrotask(() => projectsLinkRef?.focus());
  }

  async function loadAgentsList() {
    setAgentsLoading(true);
    setAgentsError("");
    try {
      const list = await fetchAgents();
      setAgents(list);
    } catch (err) {
      setAgentsError(
        err instanceof Error ? err.message : "Could not load agents.",
      );
    } finally {
      setAgentsLoading(false);
    }
  }

  function toggleEventFilter(
    list: WebhookEvent[],
    event: WebhookEvent,
  ): WebhookEvent[] {
    return list.includes(event)
      ? list.filter((item) => item !== event)
      : [...list, event];
  }

  function toggleProjectFilter(list: number[], projectId: number): number[] {
    return list.includes(projectId)
      ? list.filter((item) => item !== projectId)
      : [...list, projectId].sort((a, b) => a - b);
  }

  function openAgentsModal() {
    if (!isAdmin()) {
      setError("Admin role required to manage agents.");
      return;
    }
    setAgentName("");
    setAgentRole("member");
    setAgentWebhookUrl("");
    setAgentCreateEvents([]);
    setAgentCreateProjectIds([]);
    setCreatedToken("");
    setCreatedAgentName("");
    setCreatedWebhookSecret("");
    setCopyStatus("");
    setConfirmRevokeId(null);
    setEditingWebhookId(null);
    setEditWebhookUrl("");
    setEditWebhookEvents([]);
    setEditWebhookProjectIds([]);
    setDeliveriesByAgent({});
    setDeliveriesOpenId(null);
    setAgentsError("");
    setAgentsInfo("");
    clearError();
    setAgentsModalOpen(true);
    void loadAgentsList();
  }

  function closeAgentsModal() {
    if (creatingAgent() || revokingId() || savingWebhookId()) return;
    setAgentsModalOpen(false);
    setCreatedToken("");
    setCreatedAgentName("");
    setCreatedWebhookSecret("");
    setCopyStatus("");
    setConfirmRevokeId(null);
    setEditingWebhookId(null);
    setAgentsError("");
    setAgentsInfo("");
    if (agentsDialogRef?.open) agentsDialogRef.close();
    queueMicrotask(() => accountMenuButtonRef?.focus());
  }

  function onAgentsDialogClose() {
    if (creatingAgent() || revokingId() || savingWebhookId()) return;
    setAgentsModalOpen(false);
    setCreatedToken("");
    setCreatedAgentName("");
    setCreatedWebhookSecret("");
    setCopyStatus("");
    setConfirmRevokeId(null);
    setEditingWebhookId(null);
    queueMicrotask(() => accountMenuButtonRef?.focus());
  }

  function openAgentsFromAccountMenu() {
    closeAccountMenu();
    openAgentsModal();
  }

  async function loadPluginsStatus(opts?: { quiet?: boolean }) {
    if (!opts?.quiet) setPluginsLoading(true);
    try {
      const status = await fetchPlugins();
      setPluginsStatus(status);
      if (!opts?.quiet) setPluginsError("");
    } catch (err) {
      if (!opts?.quiet) {
        setPluginsError(
          err instanceof Error ? err.message : "Failed to load plugins.",
        );
      }
    } finally {
      if (!opts?.quiet) setPluginsLoading(false);
    }
  }

  function openPluginsModal() {
    setPluginsError("");
    setPluginsInfo("");
    clearError();
    setPluginsModalOpen(true);
    void loadPluginsStatus();
  }

  function closePluginsModal() {
    if (pluginsReloading()) return;
    setPluginsModalOpen(false);
    setPluginsError("");
    setPluginsInfo("");
    if (pluginsDialogRef?.open) pluginsDialogRef.close();
    queueMicrotask(() => pluginsButtonRef?.focus());
  }

  function onPluginsDialogClose() {
    if (pluginsReloading()) return;
    setPluginsModalOpen(false);
    queueMicrotask(() => pluginsButtonRef?.focus());
  }

  async function onReloadPlugins() {
    if (!isAdmin() || pluginsReloading()) return;
    setPluginsReloading(true);
    setPluginsError("");
    setPluginsInfo("");
    try {
      const status = await reloadPlugins();
      setPluginsStatus(status);
      const loaded = status.plugins.filter((p) => p.status === "loaded").length;
      const errored = status.plugins.filter((p) => p.status === "error").length;
      setPluginsInfo(
        errored > 0
          ? `Reloaded ${status.plugins.length} plugin(s): ${loaded} loaded, ${errored} with load errors.`
          : `Reloaded ${status.plugins.length} plugin(s).`,
      );
    } catch (err) {
      setPluginsError(
        err instanceof Error ? err.message : "Failed to reload plugins.",
      );
    } finally {
      setPluginsReloading(false);
    }
  }

  function openPasswordFromAccountMenu() {
    closeAccountMenu();
    setCurrentPassword("");
    setNewPassword("");
    setConfirmPassword("");
    setPasswordError("");
    setPasswordModalOpen(true);
  }

  function closePasswordModal() {
    if (passwordBusy()) return;
    setPasswordModalOpen(false);
    setCurrentPassword("");
    setNewPassword("");
    setConfirmPassword("");
    setPasswordError("");
    if (passwordDialogRef?.open) passwordDialogRef.close();
    queueMicrotask(() => accountMenuButtonRef?.focus());
  }

  async function onChangePasswordSubmit(e: Event) {
    e.preventDefault();
    if (passwordBusy()) return;
    const current = currentPassword();
    const next = newPassword();
    const confirm = confirmPassword();
    if (!current || !next) {
      setPasswordError("Current and new passwords are required.");
      return;
    }
    if (next.length < 6) {
      setPasswordError("New password must be at least 6 characters.");
      return;
    }
    if (next !== confirm) {
      setPasswordError("New password and confirmation do not match.");
      return;
    }
    setPasswordBusy(true);
    setPasswordError("");
    try {
      await changePassword(current, next);
      setPasswordModalOpen(false);
      setCurrentPassword("");
      setNewPassword("");
      setConfirmPassword("");
      setAuthInfo("Password updated.");
    } catch (err) {
      setPasswordError(
        err instanceof Error ? err.message : "Could not change password.",
      );
    } finally {
      setPasswordBusy(false);
    }
  }

  async function loadUsersAdmin() {
    setUsersLoading(true);
    setUsersError("");
    try {
      const [users, invites] = await Promise.all([
        fetchAdminUsers(),
        fetchAdminInvites(),
      ]);
      setAdminUsers(users);
      setAdminInvites(invites);
    } catch (err) {
      setUsersError(
        err instanceof Error ? err.message : "Failed to load users.",
      );
    } finally {
      setUsersLoading(false);
    }
  }

  function openUsersFromAccountMenu() {
    if (!isAdmin()) {
      setError("Admin role required to manage users.");
      return;
    }
    closeAccountMenu();
    setInviteRole("member");
    setInviteEmail("");
    setCreatedInviteUrl("");
    setUsersInfo("");
    setUsersError("");
    setUsersModalOpen(true);
    void loadUsersAdmin();
  }

  function closeUsersModal() {
    if (inviteBusy()) return;
    setUsersModalOpen(false);
    setCreatedInviteUrl("");
    setUsersError("");
    setUsersInfo("");
    if (usersDialogRef?.open) usersDialogRef.close();
    queueMicrotask(() => accountMenuButtonRef?.focus());
  }

  async function onCreateInvite(e: Event) {
    e.preventDefault();
    if (!isAdmin() || inviteBusy()) return;
    setInviteBusy(true);
    setUsersError("");
    setUsersInfo("");
    setCreatedInviteUrl("");
    try {
      const email = inviteEmail().trim();
      const result = await createAdminInvite({
        role: inviteRole(),
        email: email || undefined,
      });
      const absolute = new URL(result.invite_url, window.location.origin).href;
      setCreatedInviteUrl(absolute);
      setUsersInfo(
        result.message ||
          "Invite created. Copy the link now — the code is shown only once.",
      );
      setInviteEmail("");
      await loadUsersAdmin();
    } catch (err) {
      setUsersError(
        err instanceof Error ? err.message : "Could not create invite.",
      );
    } finally {
      setInviteBusy(false);
    }
  }

  async function onPatchUserRole(userId: string, role: UserRole) {
    setUsersError("");
    try {
      await patchAdminUser(userId, { role });
      await loadUsersAdmin();
    } catch (err) {
      setUsersError(
        err instanceof Error ? err.message : "Could not update user.",
      );
    }
  }

  async function onToggleUserActive(target: AdminUser) {
    setUsersError("");
    try {
      await patchAdminUser(target.id, { is_active: !target.is_active });
      await loadUsersAdmin();
    } catch (err) {
      setUsersError(
        err instanceof Error ? err.message : "Could not update user.",
      );
    }
  }

  async function onDeleteInvite(id: string) {
    setUsersError("");
    try {
      await deleteAdminInvite(id);
      await loadUsersAdmin();
    } catch (err) {
      setUsersError(
        err instanceof Error ? err.message : "Could not delete invite.",
      );
    }
  }

  function signOutFromAccountMenu() {
    closeAccountMenu();
    void onSignOut();
  }

  async function onCreateAgent(e: Event) {
    e.preventDefault();
    if (!isAdmin() || creatingAgent()) return;
    const name = agentName().trim();
    if (!name) {
      setAgentsError("Name is required.");
      return;
    }
    const webhookUrl = agentWebhookUrl().trim();
    if (
      webhookUrl &&
      !webhookUrl.toLowerCase().startsWith("http://") &&
      !webhookUrl.toLowerCase().startsWith("https://")
    ) {
      setAgentsError("Webhook URL must start with http:// or https://");
      return;
    }
    setCreatingAgent(true);
    setAgentsError("");
    setAgentsInfo("");
    setCopyStatus("");
    setCreatedWebhookSecret("");
    try {
      const events = agentCreateEvents();
      const projectIds = agentCreateProjectIds();
      const result = await createAgent({
        name,
        role: agentRole(),
        webhookUrl: webhookUrl || undefined,
        webhookEvents: events.length ? events : null,
        webhookProjectIds: projectIds.length ? projectIds : null,
      });
      setAgents((prev) => [result.agent, ...prev]);
      setCreatedToken(result.token);
      setCreatedAgentName(result.agent.name);
      setCreatedWebhookSecret(result.webhook_secret || "");
      setAgentName("");
      setAgentRole("member");
      setAgentWebhookUrl("");
      setAgentCreateEvents([]);
      setAgentCreateProjectIds([]);
      setAgentsInfo(
        result.message ||
          "Store this token now. It will not be shown again.",
      );
    } catch (err) {
      setAgentsError(
        err instanceof Error ? err.message : "Could not create agent.",
      );
    } finally {
      setCreatingAgent(false);
    }
  }

  async function onCopyToken() {
    const token = createdToken();
    if (!token) return;
    try {
      await navigator.clipboard.writeText(token);
      setCopyStatus("Token copied.");
    } catch {
      setCopyStatus("Copy failed — select the token and copy manually.");
    }
  }

  async function onCopyWebhookSecret() {
    const secret = createdWebhookSecret();
    if (!secret) return;
    try {
      await navigator.clipboard.writeText(secret);
      setCopyStatus("Webhook secret copied.");
    } catch {
      setCopyStatus("Copy failed — select the secret and copy manually.");
    }
  }

  function mcpOrigin() {
    return window.location.origin;
  }

  function mcpConfigSnippet() {
    const token = createdToken().trim() || "<YOUR_AGENT_TOKEN>";
    return buildMcpConfigJson(mcpOrigin(), token);
  }

  function agentOnboardingPromptText() {
    return buildAgentOnboardingPrompt({
      agentName: createdAgentName() || agentName() || "Existan Agent",
      origin: mcpOrigin(),
      token: createdToken(),
    });
  }

  async function onCopyMcpConfig() {
    try {
      await navigator.clipboard.writeText(mcpConfigSnippet());
      setCopyStatus("MCP config copied.");
    } catch {
      setCopyStatus("Copy failed — select the MCP config and copy manually.");
    }
  }

  async function onCopyAgentPrompt() {
    try {
      await navigator.clipboard.writeText(agentOnboardingPromptText());
      setCopyStatus("Agent onboarding prompt copied.");
    } catch {
      setCopyStatus("Copy failed — select the prompt and copy manually.");
    }
  }

  function currentClaimKey() {
    const id = user()?.id;
    return id ? `user:${id}` : "";
  }

  function canReleaseLease(card: Card) {
    if (!cardHasActiveLease(card, leaseNow())) return false;
    if (isAdmin()) return true;
    const key = currentClaimKey();
    return Boolean(key && card.claimed_by === key);
  }

  function canClaimLease(card: Card) {
    return canWriteBoard() && !cardHasActiveLease(card, leaseNow());
  }

  async function onClaimEditingCard() {
    const card = editingCard();
    if (!card || claimBusy() || !canClaimLease(card)) return;
    setClaimBusy(true);
    setError("");
    try {
      const updated = await claimCard(card.id);
      setEditingCard(updated);
      setCards((prev) => prev.map((c) => (c.id === updated.id ? updated : c)));
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not claim card.");
    } finally {
      setClaimBusy(false);
    }
  }

  async function onReleaseEditingCard() {
    const card = editingCard();
    if (!card || claimBusy() || !canReleaseLease(card)) return;
    setClaimBusy(true);
    setError("");
    try {
      const updated = await releaseCard(card.id);
      setEditingCard(updated);
      setCards((prev) => prev.map((c) => (c.id === updated.id ? updated : c)));
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not release lease.",
      );
    } finally {
      setClaimBusy(false);
    }
  }

  function beginEditWebhook(agent: Agent) {
    setEditingWebhookId(agent.id);
    setEditWebhookUrl(agent.webhook_url || "");
    setEditWebhookEvents([...(agent.webhook_events || [])]);
    setEditWebhookProjectIds([...(agent.webhook_project_ids || [])]);
    setAgentsError("");
    setConfirmRevokeId(null);
  }

  function cancelEditWebhook() {
    setEditingWebhookId(null);
    setEditWebhookUrl("");
    setEditWebhookEvents([]);
    setEditWebhookProjectIds([]);
  }

  async function onSaveWebhook(agent: Agent) {
    if (!isAdmin() || savingWebhookId()) return;
    const nextUrl = editWebhookUrl().trim();
    const previous = (agent.webhook_url || "").trim();
    if (
      nextUrl &&
      !nextUrl.toLowerCase().startsWith("http://") &&
      !nextUrl.toLowerCase().startsWith("https://")
    ) {
      setAgentsError("Webhook URL must start with http:// or https://");
      return;
    }
    const nextEvents = editWebhookEvents();
    const nextProjectIds = editWebhookProjectIds();
    const prevEvents = agent.webhook_events || [];
    const prevProjectIds = agent.webhook_project_ids || [];
    const urlChanged = nextUrl !== previous;
    const eventsChanged =
      JSON.stringify([...nextEvents].sort()) !==
      JSON.stringify([...prevEvents].sort());
    const projectsChanged =
      JSON.stringify([...nextProjectIds].sort((a, b) => a - b)) !==
      JSON.stringify([...prevProjectIds].sort((a, b) => a - b));
    if (!urlChanged && !eventsChanged && !projectsChanged) {
      cancelEditWebhook();
      return;
    }
    setSavingWebhookId(agent.id);
    setAgentsError("");
    try {
      const patch: {
        webhook_url?: string;
        clear?: boolean;
        webhook_events?: WebhookEvent[] | null;
        webhook_project_ids?: number[] | null;
      } = {};
      if (urlChanged) {
        if (nextUrl) patch.webhook_url = nextUrl;
        else patch.clear = true;
      }
      if (eventsChanged) {
        patch.webhook_events = nextEvents.length ? nextEvents : null;
      }
      if (projectsChanged) {
        patch.webhook_project_ids = nextProjectIds.length
          ? nextProjectIds
          : null;
      }
      const result = await updateAgentWebhook(agent.id, patch);
      setAgents((prev) =>
        prev.map((row) => (row.id === result.agent.id ? result.agent : row)),
      );
      if (result.webhook_secret) {
        setCreatedWebhookSecret(result.webhook_secret);
        setCreatedToken("");
        setAgentsInfo(
          result.message ||
            "Store this webhook secret now. It will not be shown again.",
        );
      } else {
        setAgentsInfo(`Updated webhook settings for ${result.agent.name}.`);
      }
      cancelEditWebhook();
    } catch (err) {
      setAgentsError(
        err instanceof Error ? err.message : "Could not update webhook.",
      );
    } finally {
      setSavingWebhookId(null);
    }
  }

  async function loadAgentDeliveries(agentId: string) {
    if (!isAdmin()) return;
    setDeliveriesLoadingId(agentId);
    setAgentsError("");
    try {
      const rows = await fetchAgentDeliveries(agentId);
      setDeliveriesByAgent((prev) => ({ ...prev, [agentId]: rows }));
    } catch (err) {
      setAgentsError(
        err instanceof Error ? err.message : "Could not load deliveries.",
      );
    } finally {
      setDeliveriesLoadingId(null);
    }
  }

  function onToggleDeliveries(agentId: string, open: boolean) {
    if (open) {
      setDeliveriesOpenId(agentId);
      if (!deliveriesByAgent()[agentId]) {
        void loadAgentDeliveries(agentId);
      }
    } else if (deliveriesOpenId() === agentId) {
      setDeliveriesOpenId(null);
    }
  }

  async function onRotateWebhookSecret(agent: Agent) {
    if (!isAdmin() || savingWebhookId()) return;
    if (!agent.webhook_url) {
      setAgentsError("Set a webhook URL before rotating the secret.");
      return;
    }
    setSavingWebhookId(agent.id);
    setAgentsError("");
    try {
      const result = await updateAgentWebhook(agent.id, {
        rotate_secret: true,
      });
      setAgents((prev) =>
        prev.map((row) => (row.id === result.agent.id ? result.agent : row)),
      );
      if (result.webhook_secret) {
        setCreatedWebhookSecret(result.webhook_secret);
        setCreatedToken("");
        setAgentsInfo(
          result.message ||
            "Store this webhook secret now. It will not be shown again.",
        );
      } else {
        setAgentsInfo(`Rotated webhook secret for ${result.agent.name}.`);
      }
    } catch (err) {
      setAgentsError(
        err instanceof Error ? err.message : "Could not rotate webhook secret.",
      );
    } finally {
      setSavingWebhookId(null);
    }
  }

  async function onRevokeAgent(agent: Agent) {
    if (!isAdmin() || revokingId()) return;
    setRevokingId(agent.id);
    setAgentsError("");
    try {
      const updated = await revokeAgent(agent.id);
      setAgents((prev) =>
        prev.map((row) => (row.id === updated.id ? updated : row)),
      );
      setConfirmRevokeId(null);
      setAgentsInfo(`Revoked ${updated.name}.`);
    } catch (err) {
      setAgentsError(
        err instanceof Error ? err.message : "Could not revoke agent.",
      );
    } finally {
      setRevokingId(null);
    }
  }

  function selectProject(project: Project) {
    setMobileSidebarOpen(false);
    if (activeProject()?.id === project.id) {
      closeProjectsModal();
      return;
    }
    setActiveProject(project);
    setProjectsModalOpen(false);
    setProjectName("");
    void loadBoard(project.id);
    queueMicrotask(() => sidebarToggleRef?.focus());
  }


  function mergeProjectList(list: Project[]) {
    setProjects(list);
    const active = activeProject();
    if (!active) {
      const next = firstVisibleProject(list);
      setActiveProject(next);
      if (next) void loadBoard(next.id);
      return;
    }
    const updated = list.find((p) => p.id === active.id);
    if (!updated) {
      const next = firstVisibleProject(list);
      setActiveProject(next);
      if (next) void loadBoard(next.id);
      else {
        setCards([]);
        setColumns([]);
      }
      return;
    }
    setActiveProject(updated);
    if (!isProjectActiveVisible(updated)) {
      const next = firstVisibleProject(list);
      if (next && next.id !== updated.id) {
        setActiveProject(next);
        void loadBoard(next.id);
      } else if (!next) {
        setActiveProject(updated);
      }
    }
  }

  function openProjectSettings(project: Project) {
    setSettingsProject(project);
    setSettingsName(project.name);
    setSettingsKeyPrefix(project.key_prefix ?? "");
    setSettingsDescription(project.description ?? "");
    setSettingsMetadata(
      valuesFromMetadata(activeProjectFields(), project.metadata),
    );
    setSettingsMetadataErrors({});
    setSettingsError("");
    setSettingsConfirmDelete(false);
    setProjectSettingsOpen(true);
  }

  function closeProjectSettings() {
    if (settingsBusy() || settingsSaving()) return;
    setProjectSettingsOpen(false);
    setSettingsConfirmDelete(false);
    queueMicrotask(() => {
      if (projectSettingsDialogRef?.open) projectSettingsDialogRef.close();
    });
  }

  async function persistProjectOrder(nextActiveIds: number[]) {
    const all = projects();
    const byId = new Map(all.map((p) => [p.id, p]));
    const activeOrdered = nextActiveIds
      .map((id) => byId.get(id))
      .filter((p): p is Project => p != null && isProjectActiveVisible(p));
    const hidden = hiddenProjects();
    const archived = archivedProjects();
    const ordered = [...activeOrdered, ...hidden, ...archived];
    const orderedIds = ordered.map((p) => p.id);
    const previous = all;
    setProjects(ordered);
    try {
      const list = await reorderProjects(orderedIds);
      mergeProjectList(list.length ? list : ordered);
    } catch (err) {
      setProjects(previous);
      setError(err instanceof Error ? err.message : "Failed to reorder projects.");
    }
  }

  async function moveProjectBy(projectId: number, delta: number) {
    const ids = activeVisibleProjects().map((p) => p.id);
    const idx = ids.indexOf(projectId);
    if (idx < 0) return;
    const next = idx + delta;
    if (next < 0 || next >= ids.length) return;
    const copy = [...ids];
    const [item] = copy.splice(idx, 1);
    copy.splice(next, 0, item);
    await persistProjectOrder(copy);
  }

  async function onHideProject(project: Project) {
    if (projectActionBusy()) return;
    setProjectActionBusy(true);
    clearError();
    const previous = projects();
    setProjects((prev) =>
      prev.map((p) => (p.id === project.id ? { ...p, hidden: true } : p)),
    );
    if (activeProject()?.id === project.id) {
      const next = firstVisibleProject(
        previous.map((p) =>
          p.id === project.id ? { ...p, hidden: true } : p,
        ),
      );
      setActiveProject(next);
      if (next) void loadBoard(next.id);
    }
    try {
      const updated = await patchProjectPreferences(project.id, true);
      setProjects((prev) =>
        prev.map((p) => (p.id === updated.id ? { ...p, ...updated } : p)),
      );
      setHiddenSectionOpen(true);
    } catch (err) {
      setProjects(previous);
      setError(err instanceof Error ? err.message : "Failed to hide project.");
    } finally {
      setProjectActionBusy(false);
    }
  }

  async function onUnhideProject(project: Project) {
    if (projectActionBusy()) return;
    setProjectActionBusy(true);
    clearError();
    try {
      const updated = await patchProjectPreferences(project.id, false);
      setProjects((prev) =>
        prev.map((p) => (p.id === updated.id ? { ...p, ...updated } : p)),
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to unhide project.");
    } finally {
      setProjectActionBusy(false);
    }
  }

  async function onUnarchiveProject(project: Project) {
    if (!canManageProjects() || projectActionBusy()) return;
    setProjectActionBusy(true);
    clearError();
    try {
      const updated = await patchProject(project.id, { archived: false });
      setProjects((prev) =>
        prev.map((p) => (p.id === updated.id ? { ...p, ...updated } : p)),
      );
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Failed to unarchive project.",
      );
    } finally {
      setProjectActionBusy(false);
    }
  }

  async function onSaveProjectSettings(e: Event) {
    e.preventDefault();
    const project = settingsProject();
    if (!project || !canManageProjects() || settingsSaving()) return;
    const name = settingsName().trim();
    if (!name) {
      setSettingsError("Name is required.");
      return;
    }
    const metaErrors = validateMetadataLocal(
      activeProjectFields(),
      settingsMetadata(),
    );
    setSettingsMetadataErrors(metaErrors);
    if (Object.keys(metaErrors).length > 0) {
      setSettingsError("Fix custom field errors before saving.");
      return;
    }
    setSettingsSaving(true);
    setSettingsError("");
    try {
      const updated = await patchProject(project.id, {
        name,
        key_prefix: settingsKeyPrefix().trim() || undefined,
        description: settingsDescription(),
        metadata: buildMetadataPayload(
          activeProjectFields(),
          settingsMetadata(),
        ),
      });
      setProjects((prev) =>
        prev.map((p) => (p.id === updated.id ? { ...p, ...updated } : p)),
      );
      if (activeProject()?.id === updated.id) setActiveProject(updated);
      setSettingsProject(updated);
      setProjectSettingsOpen(false);
    } catch (err) {
      setSettingsError(
        err instanceof Error ? err.message : "Failed to save project.",
      );
    } finally {
      setSettingsSaving(false);
    }
  }

  async function onToggleArchiveFromSettings() {
    const project = settingsProject();
    if (!project || !canManageProjects() || settingsBusy()) return;
    setSettingsBusy(true);
    setSettingsError("");
    try {
      const archived = !isProjectArchived(project);
      const updated = await patchProject(project.id, { archived });
      const list = projects().map((p) =>
        p.id === updated.id ? { ...p, ...updated } : p,
      );
      setProjects(list);
      setSettingsProject(updated);
      if (archived) {
        setArchivedSectionOpen(true);
        if (activeProject()?.id === updated.id) {
          const next = firstVisibleProject(list);
          setActiveProject(next);
          if (next) void loadBoard(next.id);
        }
      }
      setProjectSettingsOpen(false);
    } catch (err) {
      setSettingsError(
        err instanceof Error ? err.message : "Failed to update archive state.",
      );
    } finally {
      setSettingsBusy(false);
    }
  }

  async function onDeleteProjectFromSettings() {
    const project = settingsProject();
    if (!project || !canManageProjects() || settingsBusy()) return;
    if (!settingsConfirmDelete()) {
      setSettingsConfirmDelete(true);
      return;
    }
    setSettingsBusy(true);
    setSettingsError("");
    try {
      await deleteProject(project.id);
      const list = projects().filter((p) => p.id !== project.id);
      setProjects(list);
      setProjectSettingsOpen(false);
      setSettingsConfirmDelete(false);
      if (activeProject()?.id === project.id) {
        const next = firstVisibleProject(list);
        setActiveProject(next);
        if (next) void loadBoard(next.id);
        else {
          setCards([]);
          setColumns([]);
        }
      }
    } catch (err) {
      setSettingsError(
        err instanceof Error ? err.message : "Failed to delete project.",
      );
    } finally {
      setSettingsBusy(false);
    }
  }

  function onProjectDragStart(projectId: number, e: DragEvent) {
    setDragProjectId(projectId);
    e.dataTransfer?.setData("text/existan-project-id", String(projectId));
    if (e.dataTransfer) e.dataTransfer.effectAllowed = "move";
  }

  function onProjectDragOver(targetId: number, e: DragEvent) {
    e.preventDefault();
    if (dragProjectId() == null) return;
    setDropIndicatorId(targetId);
    if (e.dataTransfer) e.dataTransfer.dropEffect = "move";
  }

  async function onProjectDrop(targetId: number, e: DragEvent) {
    e.preventDefault();
    const sourceId =
      dragProjectId() ??
      Number(e.dataTransfer?.getData("text/existan-project-id") || NaN);
    setDragProjectId(null);
    setDropIndicatorId(null);
    if (!Number.isFinite(sourceId) || sourceId === targetId) return;
    const ids = activeVisibleProjects().map((p) => p.id);
    const from = ids.indexOf(sourceId);
    const to = ids.indexOf(targetId);
    if (from < 0 || to < 0) return;
    const copy = [...ids];
    const [item] = copy.splice(from, 1);
    copy.splice(to, 0, item);
    await persistProjectOrder(copy);
  }

  function onProjectDragEnd() {
    setDragProjectId(null);
    setDropIndicatorId(null);
  }

  async function onCreateProject(e: Event) {
    e.preventDefault();
    if (!canManageProjects()) {
      setError("Member or admin role required to create projects.");
      return;
    }
    const name = projectName().trim();
    const keyPrefix = projectKeyPrefix().trim();
    if (!name || creatingProject()) return;

    const projectFields = activeProjectFields();
    const metaErrors = validateMetadataLocal(
      projectFields,
      projectFormMetadata(),
    );
    setProjectFormMetadataErrors(metaErrors);
    if (Object.keys(metaErrors).length > 0) {
      setError("Fix custom field errors before creating the project.");
      return;
    }
    const metadata =
      projectFields.length > 0
        ? buildMetadataPayload(projectFields, projectFormMetadata())
        : undefined;

    const previousActive = activeProject();
    const previousCards = cards();
    const previousColumns = columns();
    const tempId = nextTempId();
    const optimistic: Project = {
      id: tempId,
      name,
      key_prefix: keyPrefix || undefined,
      metadata: metadata ?? {},
    };

    clearError();
    setCreatingProject(true);
    setProjects((prev) => [...prev, optimistic]);
    setActiveProject(optimistic);
    setCards([]);
    setColumns(fallbackBoardColumns(tempId));
    setLoading(false);
    setRefreshing(false);
    setProjectsModalOpen(false);
    setProjectName("");
    setProjectKeyPrefix("");
    setProjectFormMetadata(blankMetadataValues(projectFields));
    setProjectFormMetadataErrors({});
    queueMicrotask(() => projectsLinkRef?.focus());

    try {
      const project = await createProject(name, keyPrefix || undefined, {
        metadata,
      });
      setProjects((prev) =>
        prev.map((p) => (p.id === tempId ? project : p)),
      );
      if (activeProject()?.id === tempId) {
        setActiveProject(project);
        cardsCache.set(project.id, []);
        const nextColumns = await fetchBoardColumns(project.id);
        commitColumns(project.id, nextColumns);
      }
    } catch (err) {
      setProjects((prev) => prev.filter((p) => p.id !== tempId));
      setActiveProject(previousActive);
      setCards(previousCards);
      setColumns(previousColumns);
      setError(
        err instanceof Error ? err.message : "Could not create project.",
      );
    } finally {
      setCreatingProject(false);
    }
  }

  async function loadTransitions(cardId: number) {
    if (cardId < 1) {
      setCardTransitions([]);
      return;
    }
    setTransitionsLoading(true);
    setTransitionsError("");
    try {
      const rows = await fetchCardTransitions(cardId);
      if (editingCard()?.id !== cardId) return;
      setCardTransitions(rows);
    } catch (err) {
      if (editingCard()?.id !== cardId) return;
      setCardTransitions([]);
      setTransitionsError(
        err instanceof Error ? err.message : "Could not load transitions.",
      );
    } finally {
      if (editingCard()?.id === cardId) {
        setTransitionsLoading(false);
      }
    }
  }

  function syncCardCounts(
    cardId: number,
    patch: {
      subtask_done_count?: number;
      subtask_total_count?: number;
      comment_count?: number;
    },
  ) {
    setCards((prev) =>
      prev.map((card) => (card.id === cardId ? { ...card, ...patch } : card)),
    );
    setEditingCard((prev) =>
      prev && prev.id === cardId ? { ...prev, ...patch } : prev,
    );
  }

  async function loadCardExtras(cardId: number) {
    if (cardId < 1) return;
    setSubtasksLoading(true);
    setCommentsLoading(true);
    setDepsLoading(true);
    try {
      const [subtasks, comments, deps] = await Promise.all([
        fetchCardSubtasks(cardId),
        fetchCardComments(cardId),
        fetchCardDependencies(cardId),
      ]);
      if (editingCard()?.id !== cardId) return;
      setCardSubtasks(subtasks);
      setCardComments(comments);
      setCardDependencies(deps);
      syncCardCounts(cardId, {
        subtask_done_count: subtasks.filter((row) => row.is_done).length,
        subtask_total_count: subtasks.length,
        comment_count: comments.length,
      });
    } catch (err) {
      if (editingCard()?.id !== cardId) return;
      setError(
        err instanceof Error ? err.message : "Could not load card details.",
      );
    } finally {
      if (editingCard()?.id === cardId) {
        setSubtasksLoading(false);
        setCommentsLoading(false);
        setDepsLoading(false);
      }
    }
  }

  async function onAddSubtask(e: Event) {
    e.preventDefault();
    const card = editingCard();
    const title = newSubtaskTitle().trim();
    if (!card || !title || subtaskBusy()) return;
    setSubtaskBusy(true);
    try {
      const row = await createCardSubtask(card.id, title);
      const next = [...cardSubtasks(), row];
      setCardSubtasks(next);
      setNewSubtaskTitle("");
      syncCardCounts(card.id, {
        subtask_done_count: next.filter((item) => item.is_done).length,
        subtask_total_count: next.length,
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not add subtask.");
    } finally {
      setSubtaskBusy(false);
    }
  }

  async function onToggleSubtask(subtask: CardSubtask) {
    const card = editingCard();
    if (!card || subtaskBusy()) return;
    setSubtaskBusy(true);
    try {
      const row = await patchCardSubtask(card.id, subtask.id, {
        is_done: !subtask.is_done,
      });
      const next = cardSubtasks().map((item) =>
        item.id === row.id ? row : item,
      );
      setCardSubtasks(next);
      syncCardCounts(card.id, {
        subtask_done_count: next.filter((item) => item.is_done).length,
        subtask_total_count: next.length,
      });
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not update subtask.",
      );
    } finally {
      setSubtaskBusy(false);
    }
  }

  async function onDeleteSubtask(subtaskId: string) {
    const card = editingCard();
    if (!card || subtaskBusy()) return;
    setSubtaskBusy(true);
    try {
      await deleteCardSubtask(card.id, subtaskId);
      const next = cardSubtasks().filter((item) => item.id !== subtaskId);
      setCardSubtasks(next);
      syncCardCounts(card.id, {
        subtask_done_count: next.filter((item) => item.is_done).length,
        subtask_total_count: next.length,
      });
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not delete subtask.",
      );
    } finally {
      setSubtaskBusy(false);
    }
  }

  async function onAddComment(e: Event) {
    e.preventDefault();
    const card = editingCard();
    const body = newCommentBody().trim();
    if (!card || !body || commentBusy()) return;
    setCommentBusy(true);
    try {
      const row = await createCardComment(card.id, body);
      const next = [...cardComments(), row];
      setCardComments(next);
      setNewCommentBody("");
      syncCardCounts(card.id, { comment_count: next.length });
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not post comment.");
    } finally {
      setCommentBusy(false);
    }
  }

  async function onDeleteComment(commentId: string) {
    const card = editingCard();
    if (!card || commentBusy()) return;
    setCommentBusy(true);
    try {
      await deleteCardComment(card.id, commentId);
      const next = cardComments().filter((item) => item.id !== commentId);
      setCardComments(next);
      syncCardCounts(card.id, { comment_count: next.length });
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not delete comment.",
      );
    } finally {
      setCommentBusy(false);
    }
  }

  async function onAddDependency(e: Event) {
    e.preventDefault();
    const card = editingCard();
    const peerId = Number.parseInt(depPeerId(), 10);
    if (!card || !Number.isFinite(peerId) || peerId < 1 || depBusy()) return;
    if (peerId === card.id) {
      setError("A card cannot depend on itself.");
      return;
    }
    setDepBusy(true);
    try {
      await createCardDependency(card.id, {
        source_card_id: card.id,
        target_card_id: peerId,
        relation_type: depRelation(),
      });
      const deps = await fetchCardDependencies(card.id);
      setCardDependencies(deps);
      setDepPeerId("");
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not add dependency.",
      );
    } finally {
      setDepBusy(false);
    }
  }

  async function onDeleteDependency(dep: CardDependency) {
    const card = editingCard();
    if (!card || depBusy()) return;
    setDepBusy(true);
    try {
      await deleteCardDependency(card.id, {
        source_card_id: dep.source_card_id,
        target_card_id: dep.target_card_id,
        relation_type: dep.relation_type,
      });
      setCardDependencies((prev) =>
        prev.filter(
          (row) =>
            !(
              row.source_card_id === dep.source_card_id &&
              row.target_card_id === dep.target_card_id &&
              row.relation_type === dep.relation_type &&
              row.direction === dep.direction
            ),
        ),
      );
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not remove dependency.",
      );
    } finally {
      setDepBusy(false);
    }
  }

  function openEditModal(card: Card) {
    setModalMode("edit");
    setEditingCard(card);
    setConfirmDelete(false);
    fillCardForm(card);
    setCardTransitions([]);
    setTransitionsError("");
    setCardSubtasks([]);
    setCardComments([]);
    setCardDependencies([]);
    setNewSubtaskTitle("");
    setNewCommentBody("");
    setDepPeerId("");
    clearError();
    setModalOpen(true);
    void loadTransitions(card.id);
    void loadCardExtras(card.id);
    void ensureActorsLoaded();
    const project = activeProject();
    if (project) void loadProjectTags(project.id);
  }

  function closeModal() {
    setModalOpen(false);
    setConfirmDelete(false);
    setEditingCard(null);
    if (cardDialogRef?.open) cardDialogRef.close();
    queueMicrotask(() => openButtonRef?.focus());
  }

  function onCardDialogClose() {
    setModalOpen(false);
    setConfirmDelete(false);
    setEditingCard(null);
    queueMicrotask(() => openButtonRef?.focus());
  }

  function onProjectsDialogClose() {
    if (creatingProject()) return;
    setProjectsModalOpen(false);
    setProjectName("");
    setProjectKeyPrefix("");
    queueMicrotask(() => projectsLinkRef?.focus());
  }

  // Native <dialog showModal()> provides focus trap, Esc, and inert backdrop.
  createEffect(() => {
    const el = cardDialogRef;
    if (!el) return;
    if (modalOpen()) {
      if (!el.open) el.showModal();
      queueMicrotask(() => titleInputRef?.focus());
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    const el = projectsDialogRef;
    if (!el) return;
    if (projectsModalOpen()) {
      if (!el.open) el.showModal();
      queueMicrotask(() => projectNameInputRef?.focus());
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    const el = agentsDialogRef;
    if (!el) return;
    if (agentsModalOpen()) {
      if (!el.open) el.showModal();
      queueMicrotask(() => agentNameInputRef?.focus());
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    const el = pluginsDialogRef;
    if (!el) return;
    if (pluginsModalOpen()) {
      if (!el.open) el.showModal();
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    const el = columnsDialogRef;
    if (!el) return;
    if (columnsModalOpen()) {
      if (!el.open) el.showModal();
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    const el = passwordDialogRef;
    if (!el) return;
    if (passwordModalOpen()) {
      if (!el.open) el.showModal();
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    const el = usersDialogRef;
    if (!el) return;
    if (usersModalOpen()) {
      if (!el.open) el.showModal();
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    const el = customFieldsDialogRef;
    if (!el) return;
    if (customFieldsModalOpen()) {
      if (!el.open) el.showModal();
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    const el = projectSettingsDialogRef;
    if (!el) return;
    if (projectSettingsOpen()) {
      if (!el.open) el.showModal();
    } else if (el.open) {
      el.close();
    }
  });

  createEffect(() => {
    if (!mobileSidebarOpen()) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      closeMobileSidebar();
      queueMicrotask(() => sidebarToggleRef?.focus());
    };
    document.addEventListener("keydown", onKeyDown);
    onCleanup(() => document.removeEventListener("keydown", onKeyDown));
  });

  createEffect(() => {
    if (!accountMenuOpen()) return;

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        closeAccountMenu({ restoreFocus: true });
        return;
      }
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      const menu = accountMenuRef;
      if (!menu) return;
      const items = [
        ...menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
      ].filter((item) => !item.disabled);
      if (items.length === 0) return;
      event.preventDefault();
      const active = document.activeElement as HTMLButtonElement | null;
      const index = active ? items.indexOf(active) : -1;
      const next =
        event.key === "ArrowDown"
          ? items[(index + 1 + items.length) % items.length]
          : items[(index - 1 + items.length) % items.length];
      next?.focus();
    };

    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (accountMenuRef?.contains(target)) return;
      if (accountMenuButtonRef?.contains(target)) return;
      closeAccountMenu();
    };

    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    onCleanup(() => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
    });
  });

  async function onCreate(e: Event) {
    e.preventDefault();
    const project = activeProject();
    const title = formTitle().trim();
    if (!project || project.id < 1 || !title) return;

    const metaErrors = validateMetadataLocal(activeCardFields(), formMetadata());
    setFormMetadataErrors(metaErrors);
    if (Object.keys(metaErrors).length > 0) {
      setError("Fix custom field errors before creating the card.");
      return;
    }

    const { column, payload } = cardWritePayload();
    const targetColumn = column ?? firstColumn();
    const columnCards = targetColumn ? cardsForColumn(targetColumn) : [];
    const last = columnCards[columnCards.length - 1];
    const position = positionBetween(last?.position ?? null, null);
    const tempId = nextTempId();
    const selectedTags = projectTags().filter((tag) =>
      formTagIds().includes(tag.id),
    );
    const assigneeMeta = actors().find(
      (actor) =>
        assigneeKey(actor.actor_type, actor.actor_id) === formAssigneeKey(),
    );
    const optimistic: Card = {
      id: tempId,
      project_id: project.id,
      title,
      description: payload.description,
      status: payload.status,
      column_id: payload.column_id ?? targetColumn?.id,
      position,
      work_type: payload.work_type,
      class_of_service: payload.class_of_service,
      estimate: payload.estimate,
      due_date: payload.due_date,
      is_blocked: payload.is_blocked,
      blocker_reason: payload.blocker_reason,
      acceptance_criteria: payload.acceptance_criteria,
      assignee_type: payload.assignee_type,
      assignee_id: payload.assignee_id,
      assignee_name: assigneeMeta?.display_name ?? null,
      tags: selectedTags,
      metadata: payload.metadata,
      entered_column_at: new Date().toISOString(),
    };

    clearError();
    commitCards(project.id, (prev) => [...prev, optimistic]);
    setModalOpen(false);
    setConfirmDelete(false);
    queueMicrotask(() => openButtonRef?.focus());

    try {
      const card = await createCard({
        project_id: project.id,
        title: optimistic.title,
        description: optimistic.description,
        status: optimistic.status,
        column_id: payload.column_id,
        position,
        work_type: payload.work_type,
        class_of_service: payload.class_of_service,
        estimate: payload.estimate,
        due_date: payload.due_date,
        is_blocked: payload.is_blocked,
        blocker_reason: payload.blocker_reason,
        acceptance_criteria: payload.acceptance_criteria,
        assignee_type: payload.assignee_type,
        assignee_id: payload.assignee_id,
        tag_ids: payload.tag_ids,
        metadata: payload.metadata,
      });
      commitCards(project.id, (prev) =>
        prev.map((c) => (c.id === tempId ? card : c)),
      );
    } catch (err) {
      commitCards(project.id, (prev) => prev.filter((c) => c.id !== tempId));
      setError(err instanceof Error ? err.message : "Could not add card.");
    }
  }

  async function onSaveEdit(e: Event) {
    e.preventDefault();
    const card = editingCard();
    const project = activeProject();
    if (!card) return;
    const title = formTitle().trim();
    if (!title) {
      setError("Title cannot be blank.");
      return;
    }

    const metaErrors = validateMetadataLocal(activeCardFields(), formMetadata());
    setFormMetadataErrors(metaErrors);
    if (Object.keys(metaErrors).length > 0) {
      setError("Fix custom field errors before saving.");
      return;
    }

    const { column, payload } = cardWritePayload();
    const previousColumn = resolveCardColumn(card);
    const moving =
      column != null &&
      previousColumn != null &&
      column.id !== previousColumn.id;
    let position = card.position ?? null;
    if (moving && column) {
      const dest = cardsForColumn(column).filter((c) => c.id !== card.id);
      const last = dest[dest.length - 1];
      position = positionBetween(last?.position ?? null, null);
    }
    const selectedTags = projectTags().filter((tag) =>
      formTagIds().includes(tag.id),
    );
    const assigneeMeta = actors().find(
      (actor) =>
        assigneeKey(actor.actor_type, actor.actor_id) === formAssigneeKey(),
    );
    const next = {
      ...payload,
      title,
      position: position ?? undefined,
      via: "button" as const,
    };
    const previous: Card = { ...card };
    const projectId = project?.id;

    clearError();
    commitCards(projectId, (prev) =>
      prev.map((c) =>
        c.id === card.id
          ? {
              ...c,
              title: next.title,
              description: next.description,
              work_type: next.work_type,
              class_of_service: next.class_of_service,
              estimate: next.estimate,
              due_date: next.due_date,
              is_blocked: next.is_blocked,
              blocker_reason: next.blocker_reason,
              acceptance_criteria: next.acceptance_criteria,
              status: next.status,
              position: next.position,
              assignee_type: next.assignee_type,
              assignee_id: next.assignee_id,
              assignee_name: assigneeMeta?.display_name ?? null,
              tags: selectedTags,
              metadata: next.metadata,
              column_id: payload.column_id ?? column?.id ?? c.column_id,
              entered_column_at: moving
                ? new Date().toISOString()
                : c.entered_column_at,
            }
          : c,
      ),
    );
    setModalOpen(false);
    setConfirmDelete(false);
    setEditingCard(null);
    queueMicrotask(() => openButtonRef?.focus());

    try {
      const updated = await patchCard(card.id, next);
      commitCards(projectId, (prev) =>
        prev.map((c) => (c.id === updated.id ? { ...c, ...updated } : c)),
      );
    } catch (err) {
      commitCards(projectId, (prev) =>
        prev.map((c) => (c.id === card.id ? { ...c, ...previous } : c)),
      );
      setError(err instanceof Error ? err.message : "Could not save card.");
    }
  }

  async function onConfirmDelete() {
    const card = editingCard();
    const project = activeProject();
    if (!card) return;

    const previous = cards();
    const projectId = project?.id;
    clearError();
    commitCards(projectId, (prev) => prev.filter((c) => c.id !== card.id));
    setModalOpen(false);
    setConfirmDelete(false);
    setEditingCard(null);
    queueMicrotask(() => openButtonRef?.focus());

    try {
      await deleteCard(card.id);
    } catch (err) {
      commitCards(projectId, previous);
      setError(err instanceof Error ? err.message : "Could not delete card.");
    }
  }

  function dropPositionFor(
    column: BoardColumn,
    movingId: number,
    insertIndex: number,
  ): number {
    const others = cardsForColumn(column).filter((c) => c.id !== movingId);
    const before = insertIndex > 0 ? others[insertIndex - 1] : undefined;
    const after = others[insertIndex];
    return positionBetween(
      before ? (before.position ?? insertIndex * 1000) : null,
      after ? (after.position ?? (insertIndex + 1) * 1000) : null,
    );
  }

  async function moveCard(
    card: Card,
    column: BoardColumn,
    insertIndex: number,
  ) {
    const currentColumn = resolveCardColumn(card);
    const others = cardsForColumn(column).filter((c) => c.id !== card.id);
    const clamped = Math.max(0, Math.min(insertIndex, others.length));
    const nextPosition = dropPositionFor(column, card.id, clamped);
    const sameColumn = currentColumn?.id === column.id;
    if (sameColumn && card.position === nextPosition) return;

    const previous: Card = { ...card };
    const projectId = activeProject()?.id;
    const nextStatus = statusForColumn(column);

    clearError();
    commitCards(projectId, (prev) =>
      prev.map((c) =>
        c.id === card.id
          ? {
              ...c,
              status: nextStatus,
              column_id: isSyntheticColumn(column) ? c.column_id : column.id,
              position: nextPosition,
              entered_column_at: sameColumn
                ? c.entered_column_at
                : new Date().toISOString(),
            }
          : c,
      ),
    );

    try {
      const updated = await patchCard(card.id, {
        status: nextStatus,
        column_id: isSyntheticColumn(column) ? undefined : column.id,
        position: nextPosition,
        via: "drag",
      });
      commitCards(projectId, (prev) =>
        prev.map((c) => (c.id === updated.id ? { ...c, ...updated } : c)),
      );
    } catch (err) {
      commitCards(projectId, (prev) =>
        prev.map((c) => (c.id === card.id ? { ...c, ...previous } : c)),
      );
      setError(err instanceof Error ? err.message : "Could not move card.");
    }
  }

  function onCardClick(card: Card) {
    if (suppressCardClick) {
      suppressCardClick = false;
      return;
    }
    if (draggingId() != null) return;
    openEditModal(card);
  }

  function onDragStart(card: Card, e: DragEvent) {
    if (!canWriteBoard()) {
      e.preventDefault();
      return;
    }
    clearError();
    suppressCardClick = true;
    setDraggingId(card.id);
    e.dataTransfer?.setData("text/plain", String(card.id));
    if (e.dataTransfer) {
      e.dataTransfer.effectAllowed = "move";
    }
  }

  function onDragEnd() {
    setDraggingId(null);
    setDragOverColumnId(null);
    setDropIndex(null);
    // Clear suppress on the next tick so the synthetic click after drag is ignored,
    // then allow normal clicks again.
    queueMicrotask(() => {
      // Keep suppress until after any click that fires from the drag sequence.
      setTimeout(() => {
        suppressCardClick = false;
      }, 0);
    });
  }

  function onColumnDragOver(column: BoardColumn, e: DragEvent) {
    e.preventDefault();
    if (e.dataTransfer) {
      e.dataTransfer.dropEffect = "move";
    }
    setDragOverColumnId(column.id);
    const target = e.target as HTMLElement | null;
    if (target?.closest("[data-card-id]")) return;
    const columnCards = cardsForColumn(column).filter(
      (c) => c.id !== draggingId(),
    );
    setDropIndex(columnCards.length);
  }

  function onColumnDragLeave(column: BoardColumn, e: DragEvent) {
    const related = e.relatedTarget as Node | null;
    const current = e.currentTarget as HTMLElement;
    if (related && current.contains(related)) return;
    if (dragOverColumnId() === column.id) {
      setDragOverColumnId(null);
      setDropIndex(null);
    }
  }

  function onCardDragOver(
    column: BoardColumn,
    card: Card,
    index: number,
    e: DragEvent,
  ) {
    e.preventDefault();
    e.stopPropagation();
    if (e.dataTransfer) {
      e.dataTransfer.dropEffect = "move";
    }
    setDragOverColumnId(column.id);
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const before = e.clientY < rect.top + rect.height / 2;
    const movingId = draggingId();
    const visible = cardsForColumn(column);
    const others = visible.filter((c) => c.id !== movingId);
    const cardIndexInOthers = others.findIndex((c) => c.id === card.id);
    let insertAt = cardIndexInOthers;
    if (card.id === movingId) {
      insertAt = Math.max(
        0,
        others.findIndex((c) => c.id === visible[index + 1]?.id),
      );
      if (insertAt < 0) insertAt = others.length;
    } else if (!before) {
      insertAt = cardIndexInOthers + 1;
    }
    setDropIndex(insertAt);
  }

  function finishDrop(column: BoardColumn, e: DragEvent, insertIndex: number) {
    e.preventDefault();
    e.stopPropagation();
    setDragOverColumnId(null);
    setDropIndex(null);
    const raw =
      e.dataTransfer?.getData("text/plain") ||
      (draggingId() != null ? String(draggingId()) : "");
    const id = Number.parseInt(raw, 10);
    setDraggingId(null);
    suppressCardClick = true;
    if (!Number.isFinite(id)) return;
    const card = cards().find((c) => c.id === id);
    if (!card) return;
    void moveCard(card, column, insertIndex);
  }

  function onColumnDrop(column: BoardColumn, e: DragEvent) {
    const index =
      dropIndex() ??
      cardsForColumn(column).filter((c) => c.id !== draggingId()).length;
    finishDrop(column, e, index);
  }

  function onCardDrop(column: BoardColumn, e: DragEvent) {
    const index = dropIndex() ?? 0;
    finishDrop(column, e, index);
  }

  onCleanup(() => {
    setDraggingId(null);
    setDragOverColumnId(null);
    setDropIndex(null);
  });

  const dialogTitleId = () =>
    modalMode() === "edit" ? "edit-card-title" : "new-card-title";
  const dialogHeading = () =>
    modalMode() === "edit" ? "Edit Card" : "New card";

  const statusMessage = () => {
    if (error()) return "";
    if (refreshing()) return "Updating board.";
    if (loading() && cards().length === 0) return "Loading board.";
    return "";
  };

  const fieldClass =
    "w-full rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5 text-base text-[color:var(--color-ink)] shadow-sm transition";
  const secondaryBtnClass =
    "rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-4 py-2.5 text-base text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]";
  const primaryBtnClass =
    "rounded-lg bg-[color:var(--color-accent)] px-4 py-2.5 text-base font-medium text-white transition hover:bg-[color:var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-60";

  return (
    <div class="min-h-screen">
      <a href="#board" class="skip-link">
        Skip to board
      </a>

      <Show when={!authReady()}>
        <header class="border-b border-[color:var(--color-border)] bg-[color:var(--color-fog)] px-4 py-2 sm:px-6">
          <p class="font-display text-base font-semibold tracking-tight text-[color:var(--color-ink)]">
            existan
          </p>
        </header>
        <p class="px-4 py-10 text-center text-sm text-[color:var(--color-ink-soft)]">
          Checking session…
        </p>
      </Show>

      <Show when={authReady() && !user()}>
        <header class="border-b border-[color:var(--color-border)] bg-[color:var(--color-fog)] px-4 py-2 sm:px-6">
          <div class="flex items-center justify-between gap-3">
            <p class="font-display text-base font-semibold tracking-tight text-[color:var(--color-ink)]">
              existan
            </p>
            <button
              type="button"
              class="icon-btn topbar-control inline-flex items-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2.5 py-1.5 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
              onClick={toggleTheme}
              aria-label={
                theme() === "dark"
                  ? "Switch to light theme"
                  : "Switch to dark theme"
              }
              title={
                theme() === "dark"
                  ? "Switch to light theme"
                  : "Switch to dark theme"
              }
            >
              {theme() === "dark" ? "Light" : "Dark"}
            </button>
          </div>
        </header>
        <main
          id="board"
          tabindex="-1"
          class="mx-auto flex max-w-md flex-col px-4 pb-12 pt-10 sm:px-6"
        >
          <div class="animate-fade-up">
            <h1 class="font-display text-2xl font-semibold tracking-tight text-[color:var(--color-ink)]">
              {authMode() === "setup"
                ? "Admin setup"
                : authMode() === "invite"
                  ? "Accept invite"
                  : "Sign in"}
            </h1>
            <p class="mt-1 text-sm text-[color:var(--color-ink-soft)]">
              {authMode() === "setup"
                ? "Create the first admin account for this Existan instance."
                : authMode() === "invite"
                  ? "Choose an email and password to join this board."
                  : "Use your email and password to access the board."}
            </p>

            <form class="mt-6 flex flex-col gap-4" onSubmit={onAuthSubmit}>
              <Show when={authMode() === "invite"}>
                <div>
                  <label
                    for="auth-invite-code"
                    class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
                  >
                    Invite code
                  </label>
                  <input
                    id="auth-invite-code"
                    name="invite_code"
                    type="text"
                    autocomplete="off"
                    spellcheck={false}
                    required
                    value={inviteCode()}
                    onInput={(e) => setInviteCode(e.currentTarget.value)}
                    class={fieldClass}
                    placeholder="Paste invite code"
                  />
                </div>
              </Show>
              <div>
                <label
                  for="auth-email"
                  class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
                >
                  Email
                </label>
                <input
                  ref={authEmailInputRef}
                  id="auth-email"
                  name="email"
                  type="email"
                  autocomplete="username"
                  spellcheck={false}
                  required
                  value={authEmail()}
                  onInput={(e) => setAuthEmail(e.currentTarget.value)}
                  class={fieldClass}
                  placeholder="you@example.com"
                />
              </div>
              <Show when={authMode() === "setup" || authMode() === "invite"}>
                <div>
                  <label
                    for="auth-display-name"
                    class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
                  >
                    Display name{" "}
                    <span class="font-normal">(optional)</span>
                  </label>
                  <input
                    id="auth-display-name"
                    name="display_name"
                    type="text"
                    autocomplete="nickname"
                    value={authDisplayName()}
                    onInput={(e) => setAuthDisplayName(e.currentTarget.value)}
                    class={fieldClass}
                    placeholder="How you appear on the board"
                  />
                </div>
              </Show>
              <Show
                when={
                  authMode() === "setup" && authStatus().setup_token_required
                }
              >
                <div>
                  <label
                    for="auth-setup-token"
                    class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
                  >
                    Setup token
                  </label>
                  <input
                    id="auth-setup-token"
                    name="setup_token"
                    type="password"
                    autocomplete="off"
                    spellcheck={false}
                    required
                    value={authSetupToken()}
                    onInput={(e) => setAuthSetupToken(e.currentTarget.value)}
                    class={fieldClass}
                    placeholder="From EXISTAN_SETUP_TOKEN"
                  />
                </div>
              </Show>
              <div>
                <label
                  for="auth-password"
                  class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
                >
                  Password
                </label>
                <input
                  id="auth-password"
                  name="password"
                  type="password"
                  autocomplete={
                    authMode() === "signin"
                      ? "current-password"
                      : "new-password"
                  }
                  required
                  minlength={6}
                  value={authPassword()}
                  onInput={(e) => setAuthPassword(e.currentTarget.value)}
                  class={fieldClass}
                  placeholder="At least 6 characters"
                />
              </div>

              <div aria-live="assertive" aria-atomic="true">
                <Show when={authError()}>
                  <p
                    class="rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2.5 text-sm text-[color:var(--color-danger)]"
                    role="alert"
                  >
                    {authError()}
                  </p>
                </Show>
              </div>
              <div aria-live="polite" aria-atomic="true">
                <Show when={authInfo()}>
                  <p class="rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5 text-sm text-[color:var(--color-ink-soft)]">
                    {authInfo()}
                  </p>
                </Show>
              </div>

              <button
                type="submit"
                class={primaryBtnClass}
                disabled={authBusy()}
              >
                {authBusy()
                  ? authMode() === "setup"
                    ? "Creating admin…"
                    : authMode() === "invite"
                      ? "Joining…"
                      : "Signing in…"
                  : authMode() === "setup"
                    ? "Create admin account"
                    : authMode() === "invite"
                      ? "Accept invite"
                      : "Sign in"}
              </button>
            </form>

            <Show when={authMode() === "invite"}>
              <p class="mt-5 text-sm text-[color:var(--color-ink-soft)]">
                Already have an account?{" "}
                <button
                  type="button"
                  class="font-medium text-[color:var(--color-accent)] underline-offset-2 hover:underline"
                  onClick={() => switchAuthMode("signin")}
                >
                  Sign in
                </button>
              </p>
            </Show>
            <Show when={authMode() === "signin" && Boolean(inviteCode())}>
              <p class="mt-5 text-sm text-[color:var(--color-ink-soft)]">
                Have an invite?{" "}
                <button
                  type="button"
                  class="font-medium text-[color:var(--color-accent)] underline-offset-2 hover:underline"
                  onClick={() => switchAuthMode("invite")}
                >
                  Accept invite
                </button>
              </p>
            </Show>
          </div>
        </main>
      </Show>

      <Show when={authReady() && user()}>
        <div class="app-shell" data-sidebar={sidebarState()}>
          <button
            type="button"
            class="app-sidebar-backdrop"
            aria-label="Close projects sidebar"
            onClick={closeMobileSidebar}
          />
          <aside class="app-sidebar px-3 py-3" aria-label="Projects sidebar">
            <div class="mb-4 flex items-center justify-between gap-2 px-1">
              <p class="font-display text-lg font-semibold tracking-tight text-[color:var(--color-ink)]">
                existan
              </p>
              <button
                type="button"
                class="icon-btn rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)] md:hidden"
                onClick={closeMobileSidebar}
                aria-label="Close projects sidebar"
              >
                Close
              </button>
            </div>
            <nav aria-label="Projects" class="flex min-h-0 flex-1 flex-col">
              <p class="mb-2 px-2 text-xs font-semibold uppercase tracking-wide text-[color:var(--color-ink-soft)]">
                Projects
              </p>
              <ul class="flex list-none flex-col gap-1 overflow-y-auto p-0" role="list">
                <Show
                  when={activeVisibleProjects().length > 0}
                  fallback={
                    <li class="px-2 py-2 text-sm text-[color:var(--color-ink-soft)]">
                      {projects().length === 0
                        ? "No projects yet."
                        : "No active projects in this list."}
                    </li>
                  }
                >
                  <For each={activeVisibleProjects()}>
                    {(project) => {
                      const active = () => activeProject()?.id === project.id;
                      const dragging = () => dragProjectId() === project.id;
                      const dropTarget = () => dropIndicatorId() === project.id;
                      return (
                        <li
                          class={`project-nav-row ${
                            dropTarget() ? "project-nav-drop-target" : ""
                          }`}
                          draggable={true}
                          onDragStart={(e) => onProjectDragStart(project.id, e)}
                          onDragOver={(e) => onProjectDragOver(project.id, e)}
                          onDrop={(e) => void onProjectDrop(project.id, e)}
                          onDragEnd={onProjectDragEnd}
                          data-dragging={dragging() ? "true" : undefined}
                        >
                          <div
                            class={`project-nav-item group flex w-full items-center gap-1 rounded-md px-1 py-1 text-sm font-medium transition ${
                              active()
                                ? "text-[color:var(--color-ink)]"
                                : "text-[color:var(--color-ink-soft)] hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)]"
                            }`}
                            aria-current={active() ? "true" : undefined}
                          >
                            <button
                              type="button"
                              class="project-drag-handle shrink-0 rounded px-1 py-1 text-[color:var(--color-ink-soft)] hover:text-[color:var(--color-ink)]"
                              aria-label={`Reorder ${project.name}`}
                              title="Drag to reorder. Arrow keys move when focused."
                              onKeyDown={(e) => {
                                if (e.key === "ArrowUp") {
                                  e.preventDefault();
                                  void moveProjectBy(project.id, -1);
                                } else if (e.key === "ArrowDown") {
                                  e.preventDefault();
                                  void moveProjectBy(project.id, 1);
                                }
                              }}
                            >
                              <span aria-hidden="true">::</span>
                            </button>
                            <button
                              type="button"
                              class="min-w-0 flex-1 truncate rounded px-1.5 py-1.5 text-left"
                              onClick={() => selectProject(project)}
                            >
                              {project.name}
                            </button>
                            <button
                              type="button"
                              class="project-row-action shrink-0 rounded px-1.5 py-1 text-xs font-semibold text-[color:var(--color-ink-soft)] opacity-0 transition group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)]"
                              aria-label={`Hide ${project.name}`}
                              title="Hide for me"
                              disabled={projectActionBusy()}
                              onClick={() => void onHideProject(project)}
                            >
                              Hide
                            </button>
                            <button
                              type="button"
                              class="project-row-action shrink-0 rounded px-1.5 py-1 text-xs font-semibold text-[color:var(--color-ink-soft)] opacity-0 transition group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)]"
                              aria-label={`Settings for ${project.name}`}
                              title="Project settings"
                              onClick={() => openProjectSettings(project)}
                            >
                              <span aria-hidden="true">⚙</span>
                            </button>
                          </div>
                        </li>
                      );
                    }}
                  </For>
                </Show>
              </ul>

              <Show when={hiddenProjects().length > 0}>
                <div class="mt-3 border-t border-[color:var(--color-border)] pt-2">
                  <button
                    type="button"
                    class="flex w-full items-center justify-between rounded-md px-2 py-1.5 text-xs font-semibold uppercase tracking-wide text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)]"
                    aria-expanded={hiddenSectionOpen() ? "true" : "false"}
                    onClick={() => setHiddenSectionOpen((v) => !v)}
                  >
                    <span>Hidden ({hiddenProjects().length})</span>
                    <span aria-hidden="true">{hiddenSectionOpen() ? "▾" : "▸"}</span>
                  </button>
                  <Show when={hiddenSectionOpen()}>
                    <ul class="mt-1 flex list-none flex-col gap-1 p-0" role="list">
                      <For each={hiddenProjects()}>
                        {(project) => (
                          <li class="project-nav-dimmed">
                            <div class="group flex items-center gap-1 rounded-md px-1 py-1 text-sm">
                              <button
                                type="button"
                                class="min-w-0 flex-1 truncate rounded px-1.5 py-1.5 text-left text-[color:var(--color-ink-soft)] hover:text-[color:var(--color-ink)]"
                                onClick={() => selectProject(project)}
                              >
                                {project.name}
                              </button>
                              <button
                                type="button"
                                class="shrink-0 rounded px-1.5 py-1 text-xs font-semibold text-[color:var(--color-ink)] hover:bg-[color:var(--color-mist)]"
                                disabled={projectActionBusy()}
                                onClick={() => void onUnhideProject(project)}
                              >
                                Unhide
                              </button>
                            </div>
                          </li>
                        )}
                      </For>
                    </ul>
                  </Show>
                </div>
              </Show>

              <Show when={archivedProjects().length > 0}>
                <div class="mt-2 border-t border-[color:var(--color-border)] pt-2">
                  <button
                    type="button"
                    class="flex w-full items-center justify-between rounded-md px-2 py-1.5 text-xs font-semibold uppercase tracking-wide text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)]"
                    aria-expanded={archivedSectionOpen() ? "true" : "false"}
                    onClick={() => setArchivedSectionOpen((v) => !v)}
                  >
                    <span>Archived ({archivedProjects().length})</span>
                    <span aria-hidden="true">{archivedSectionOpen() ? "▾" : "▸"}</span>
                  </button>
                  <Show when={archivedSectionOpen()}>
                    <ul class="mt-1 flex list-none flex-col gap-1 p-0" role="list">
                      <For each={archivedProjects()}>
                        {(project) => (
                          <li class="project-nav-dimmed">
                            <div class="group flex items-center gap-1 rounded-md px-1 py-1 text-sm">
                              <button
                                type="button"
                                class="min-w-0 flex-1 truncate rounded px-1.5 py-1.5 text-left text-[color:var(--color-ink-soft)] hover:text-[color:var(--color-ink)]"
                                onClick={() => selectProject(project)}
                              >
                                {project.name}
                              </button>
                              <Show when={canManageProjects()}>
                                <button
                                  type="button"
                                  class="shrink-0 rounded px-1.5 py-1 text-xs font-semibold text-[color:var(--color-ink)] hover:bg-[color:var(--color-mist)]"
                                  disabled={projectActionBusy()}
                                  onClick={() => void onUnarchiveProject(project)}
                                >
                                  Unarchive
                                </button>
                              </Show>
                              <button
                                type="button"
                                class="shrink-0 rounded px-1.5 py-1 text-xs font-semibold text-[color:var(--color-ink-soft)] hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)]"
                                aria-label={`Settings for ${project.name}`}
                                onClick={() => openProjectSettings(project)}
                              >
                                <span aria-hidden="true">⚙</span>
                              </button>
                            </div>
                          </li>
                        )}
                      </For>
                    </ul>
                  </Show>
                </div>
              </Show>

              <Show when={canManageProjects()}>
                <button
                  ref={projectsLinkRef}
                  type="button"
                  class="mt-3 inline-flex items-center justify-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2.5 py-2 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                  onClick={openProjectsModal}
                  aria-haspopup="dialog"
                >
                  + New Project
                </button>
              </Show>
            </nav>
          </aside>

          <div class="app-main">
            <header class="sticky top-0 z-20 w-full border-b border-[color:var(--color-border)] bg-[color:var(--color-fog)] px-3 py-2 sm:px-4">
              <div class="flex flex-wrap items-center gap-x-2.5 gap-y-2">
                <div class="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-2">
                  <button
                    ref={sidebarToggleRef}
                    type="button"
                    class="icon-btn topbar-control inline-flex items-center justify-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2 py-1.5 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                    onClick={toggleSidebar}
                    aria-label="Toggle projects sidebar"
                    aria-expanded={
                      isMobileViewport()
                        ? mobileSidebarOpen()
                          ? "true"
                          : "false"
                        : sidebarCollapsed()
                          ? "false"
                          : "true"
                    }
                    title="Toggle projects sidebar"
                  >
                    <span aria-hidden="true">☰</span>
                  </button>
                  <nav
                    aria-label="Board actions"
                    class="flex min-w-0 flex-wrap items-center gap-1.5 sm:gap-2"
                  >
                    <h1 class="m-0 min-w-0 max-w-[14rem] truncate text-sm font-medium text-[color:var(--color-ink)] sm:max-w-[22rem]">
                      <span class="text-[color:var(--color-ink-soft)]">
                        Project
                      </span>
                      <span
                        class="mx-1.5 text-[color:var(--color-ink-soft)]"
                        aria-hidden="true"
                      >
                        /
                      </span>
                      <span>{activeProject()?.name ?? "None"}</span>
                    </h1>
                    <Show when={activeProject()}>
                      <button
                        type="button"
                        class="icon-btn topbar-control inline-flex items-center justify-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2 py-1.5 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                        aria-label="Project settings"
                        title="Project settings"
                        aria-haspopup="dialog"
                        onClick={() => {
                          const p = activeProject();
                          if (p) openProjectSettings(p);
                        }}
                      >
                        <span aria-hidden="true">⚙</span>
                      </button>
                    </Show>
                    <button
                      ref={openButtonRef}
                      type="button"
                      class="topbar-primary inline-flex items-center rounded-md bg-[color:var(--color-accent)] px-2.5 py-1.5 text-sm font-medium text-white transition hover:bg-[color:var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-60"
                      onClick={() => openCreateModal()}
                      disabled={!canCreateCards()}
                      aria-haspopup="dialog"
                    >
                      + New Card
                    </button>
                    <button
                      ref={columnsButtonRef}
                      type="button"
                      class="topbar-control inline-flex items-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2.5 py-1.5 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)] disabled:cursor-not-allowed disabled:opacity-60"
                      onClick={openColumnsModal}
                      disabled={!activeProject() || !isAdmin()}
                      aria-haspopup="dialog"
                    >
                      Columns
                    </button>
                    <div
                      class="view-switcher inline-flex rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] p-0.5"
                      role="group"
                      aria-label="Board view"
                    >
                      <button
                        type="button"
                        class="view-switcher-btn"
                        aria-pressed={boardView() === "board" ? "true" : "false"}
                        onClick={() => switchBoardView("board")}
                      >
                        Board
                      </button>
                      <button
                        type="button"
                        class="view-switcher-btn"
                        aria-pressed={
                          boardView() === "metrics" ? "true" : "false"
                        }
                        onClick={() => switchBoardView("metrics")}
                        disabled={!activeProject()}
                      >
                        Metrics
                      </button>
                    </div>
                    <Show when={refreshing()}>
                      <span class="text-xs font-medium text-[color:var(--color-ink-soft)]">
                        Updating…
                      </span>
                    </Show>
                  </nav>
                </div>
                <div class="relative ml-auto flex flex-wrap items-center justify-end gap-1.5">
                  <button
                    ref={pluginsButtonRef}
                    type="button"
                    class="icon-btn topbar-control relative inline-flex items-center gap-1.5 rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2.5 py-1.5 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                    onClick={openPluginsModal}
                    aria-haspopup="dialog"
                    aria-expanded={pluginsModalOpen() ? "true" : "false"}
                    title="Plugins"
                  >
                    Plugins
                    <Show when={pluginsBadge().loaded > 0}>
                      <span
                        class="inline-flex min-w-[1.15rem] items-center justify-center rounded bg-[color:var(--color-mist)] px-1 text-[0.7rem] font-semibold leading-4 text-[color:var(--color-ink)]"
                        aria-label={`${pluginsBadge().loaded} plugins loaded`}
                      >
                        {pluginsBadge().loaded}
                      </span>
                    </Show>
                    <Show when={pluginsBadge().hasError}>
                      <span
                        class="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full bg-[color:var(--color-danger)]"
                        aria-label="Plugin errors detected"
                        title="Plugin errors detected"
                      />
                    </Show>
                  </button>
                  <button
                    type="button"
                    class="icon-btn topbar-control inline-flex items-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2.5 py-1.5 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                    onClick={toggleTheme}
                    aria-label={
                      theme() === "dark"
                        ? "Switch to light theme"
                        : "Switch to dark theme"
                    }
                    title={
                      theme() === "dark"
                        ? "Switch to light theme"
                        : "Switch to dark theme"
                    }
                  >
                    {theme() === "dark" ? "Light" : "Dark"}
                  </button>
                  <nav aria-label="Account" class="relative flex items-center">
                    <button
                      ref={accountMenuButtonRef}
                      type="button"
                      class="topbar-control inline-flex max-w-[16rem] items-center gap-2 rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2 py-1 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)] sm:max-w-[22rem]"
                      onClick={toggleAccountMenu}
                      aria-haspopup="menu"
                      aria-expanded={accountMenuOpen() ? "true" : "false"}
                      aria-controls="account-menu"
                      title="Account menu"
                    >
                      <span
                        class="hidden h-6 w-6 shrink-0 items-center justify-center rounded-full bg-[color:var(--color-panel)] text-xs font-semibold text-[color:var(--color-ink)] sm:inline-flex"
                        aria-hidden="true"
                      >
                        {userInitial()}
                      </span>
                      <span class="min-w-0 truncate">
                        {user()?.email ?? "Account"}
                      </span>
                      <span
                        class="shrink-0 text-[0.7rem] leading-none text-[color:var(--color-ink-soft)]"
                        aria-hidden="true"
                      >
                        ▾
                      </span>
                    </button>
                    <Show when={accountMenuOpen()}>
                      <div
                        ref={accountMenuRef}
                        id="account-menu"
                        class="account-menu absolute right-0 top-[calc(100%+0.35rem)] z-30 min-w-[14rem] max-w-[min(20rem,calc(100vw-2rem))] rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] py-1"
                        role="menu"
                        aria-label="Account"
                      >
                        <div class="border-b border-[color:var(--color-border)] px-3 py-2">
                          <p class="truncate text-sm font-medium text-[color:var(--color-ink)]">
                            {user()?.email ?? ""}
                          </p>
                          <Show when={roleLabel()}>
                            <p class="mt-0.5 text-xs text-[color:var(--color-ink-soft)]">
                              Signed in as {roleLabel()}
                            </p>
                          </Show>
                        </div>
                        <Show when={isAdmin()}>
                          <button
                            type="button"
                            role="menuitem"
                            class="account-menu-item flex w-full px-3 py-2 text-left text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                            onClick={openAgentsFromAccountMenu}
                          >
                            Manage Agents
                          </button>
                          <button
                            type="button"
                            role="menuitem"
                            class="account-menu-item flex w-full px-3 py-2 text-left text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                            onClick={openUsersFromAccountMenu}
                          >
                            Users & Invites
                          </button>
                          <button
                            type="button"
                            role="menuitem"
                            class="account-menu-item flex w-full px-3 py-2 text-left text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                            onClick={openCustomFieldsFromAccountMenu}
                          >
                            Custom Fields
                          </button>
                        </Show>
                        <Show when={isAuthMode()}>
                          <button
                            type="button"
                            role="menuitem"
                            class="account-menu-item flex w-full px-3 py-2 text-left text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                            onClick={openPasswordFromAccountMenu}
                          >
                            Change Password
                          </button>
                        </Show>
                        <hr
                          class="my-1 border-0 border-t border-[color:var(--color-border)]"
                          aria-hidden="true"
                        />
                        <button
                          type="button"
                          role="menuitem"
                          class="account-menu-item flex w-full px-3 py-2 text-left text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                          onClick={signOutFromAccountMenu}
                        >
                          Sign out
                        </button>
                      </div>
                    </Show>
                  </nav>
                </div>
              </div>
            </header>

            <div class="app-board">
              <div class="sr-only" aria-live="polite" aria-atomic="true">
                {statusMessage()}
              </div>

              <main
                id="board"
                class="board-workspace"
                tabindex="-1"
                aria-busy={loading() || refreshing() ? "true" : "false"}
              >
                <Show when={error()}>
                  <p
                    class="board-error-banner"
                    role="alert"
                    aria-live="assertive"
                  >
                    {error()}
                  </p>
                </Show>

                <Show when={boardView() === "board"}>
                  <div
                    class="board-filter-bar"
                    role="search"
                    aria-label="Board search"
                  >
                    <BoardSearchBar
                      value={boardSearch()}
                      onChange={setBoardSearch}
                      customFields={activeCardFields()}
                      projectTags={projectTags()}
                      cards={cards()}
                      inputClass={fieldClass}
                    />
                  </div>
                  <Show when={loading() && cards().length === 0}>
                    <p class="py-6 text-center text-sm text-[color:var(--color-ink-soft)]">
                      Loading…
                    </p>
                  </Show>
                  <Show
                    when={
                      !loading() || cards().length > 0 || columns().length > 0
                    }
                  >
                    <div class="kanban-board">
                      <For each={orderedColumns()}>
                        {(col) => (
                          <Column
                            column={col}
                            cards={cardsForColumn(col)}
                            dragOver={dragOverColumnId() === col.id}
                            dropIndex={
                              dragOverColumnId() === col.id
                                ? dropIndex()
                                : null
                            }
                            draggingId={draggingId()}
                            canAdd={canCreateCards()}
                            canDrag={canWriteBoard()}
                            onAddCard={() => openCreateModal(col)}
                            onDragOver={(e) => onColumnDragOver(col, e)}
                            onDragLeave={(e) => onColumnDragLeave(col, e)}
                            onDrop={(e) => onColumnDrop(col, e)}
                            onCardDragOver={(card, index, e) =>
                              onCardDragOver(col, card, index, e)
                            }
                            onCardDrop={(e) => onCardDrop(col, e)}
                            onDragStart={onDragStart}
                            onDragEnd={onDragEnd}
                            onCardClick={onCardClick}
                            showOnCardFields={showOnCardFields()}
                            onBadgeFilter={onBadgeFilter}
                          />
                        )}
                      </For>
                    </div>
                  </Show>
                </Show>

                <Show when={boardView() === "metrics"}>
                  <section
                    class="metrics-view"
                    aria-labelledby="metrics-heading"
                  >
                    <div class="metrics-toolbar">
                      <h2
                        id="metrics-heading"
                        class="m-0 font-display text-xl font-semibold text-[color:var(--color-ink)]"
                      >
                        Flow Metrics
                      </h2>
                      <div
                        class="view-switcher inline-flex rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] p-0.5"
                        role="group"
                        aria-label="Metrics window"
                      >
                        <For each={[7, 14, 30] as const}>
                          {(days) => (
                            <button
                              type="button"
                              class="view-switcher-btn"
                              aria-pressed={
                                metricsDays() === days ? "true" : "false"
                              }
                              onClick={() => setMetricsWindow(days)}
                            >
                              {days}d
                            </button>
                          )}
                        </For>
                      </div>
                    </div>

                    <Show when={metricsError()}>
                      <p
                        class="mb-4 rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2.5 text-sm text-[color:var(--color-danger)]"
                        role="alert"
                      >
                        {metricsError()}
                      </p>
                    </Show>

                    <Show when={metricsLoading() && !metrics()}>
                      <p class="py-6 text-sm text-[color:var(--color-ink-soft)]">
                        Loading metrics…
                      </p>
                    </Show>

                    <Show when={metrics()}>
                      {(data) => (
                        <>
                          <div class="metrics-kpi-grid" role="list">
                            <div class="metrics-kpi" role="listitem">
                              <p class="metrics-kpi-label">Current WIP</p>
                              <p class="metrics-kpi-value">
                                {data().summary.wip_count}
                              </p>
                            </div>
                            <div class="metrics-kpi" role="listitem">
                              <p class="metrics-kpi-label">
                                Completed ({metricsDays()}d)
                              </p>
                              <p class="metrics-kpi-value">
                                {data().summary.completed_count}
                              </p>
                            </div>
                            <div class="metrics-kpi" role="listitem">
                              <p class="metrics-kpi-label">Avg Cycle Time</p>
                              <p class="metrics-kpi-value">
                                {formatDurationHours(
                                  data().summary.avg_cycle_time_hours,
                                )}
                              </p>
                            </div>
                            <div class="metrics-kpi" role="listitem">
                              <p class="metrics-kpi-label">Avg Lead Time</p>
                              <p class="metrics-kpi-value">
                                {formatDurationHours(
                                  data().summary.avg_lead_time_hours,
                                )}
                              </p>
                            </div>
                            <div class="metrics-kpi" role="listitem">
                              <p class="metrics-kpi-label">Blocked</p>
                              <p class="metrics-kpi-value">
                                {data().summary.blocked_count}
                              </p>
                            </div>
                          </div>

                          <div class="metrics-panel">
                            <h3
                              id="cfd-heading"
                              class="m-0 mb-3 text-base font-semibold text-[color:var(--color-ink)]"
                            >
                              Cumulative Flow
                            </h3>
                            <CfdChart
                              points={data().cfd}
                              columns={orderedColumns()}
                            />
                          </div>

                          <div class="metrics-panel">
                            <h3
                              id="column-health-heading"
                              class="m-0 mb-3 text-base font-semibold text-[color:var(--color-ink)]"
                            >
                              Column health
                            </h3>
                            <div class="metrics-table-wrap">
                              <table
                                class="metrics-table"
                                aria-labelledby="column-health-heading"
                              >
                                <thead>
                                  <tr>
                                    <th scope="col">Column</th>
                                    <th scope="col">Stage</th>
                                    <th scope="col">Cards</th>
                                    <th scope="col">WIP limit</th>
                                    <th scope="col">Avg dwell</th>
                                  </tr>
                                </thead>
                                <tbody>
                                  <For each={data().columns}>
                                    {(row) => (
                                      <tr
                                        data-over={
                                          row.over_wip ? "true" : "false"
                                        }
                                      >
                                        <th scope="row">{row.name}</th>
                                        <td>{row.stage_type}</td>
                                        <td>{row.card_count}</td>
                                        <td>
                                          {row.wip_limit == null
                                            ? "Unlimited"
                                            : row.over_wip
                                              ? `${row.card_count}/${row.wip_limit} over`
                                              : `${row.card_count}/${row.wip_limit}`}
                                        </td>
                                        <td>
                                          {formatDurationHours(
                                            row.avg_dwell_hours,
                                          )}
                                        </td>
                                      </tr>
                                    )}
                                  </For>
                                </tbody>
                              </table>
                            </div>
                          </div>
                        </>
                      )}
                    </Show>
                  </section>
                </Show>
              </main>
            </div>
          </div>
        </div>
      </Show>

      <dialog
        ref={columnsDialogRef}
        class="modal-dialog modal-dialog-wide"
        aria-labelledby="columns-modal-title"
        closedby="any"
        onCancel={(e) => {
          if (columnsBusy()) e.preventDefault();
        }}
        onClose={onColumnsDialogClose}
        onClick={(e) => {
          if (e.target === e.currentTarget) closeColumnsModal();
        }}
      >
        <div class="mb-4 flex items-start justify-between gap-3">
          <h2
            id="columns-modal-title"
            class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
          >
            Manage Columns
          </h2>
          <button
            type="button"
            class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
            onClick={closeColumnsModal}
            aria-label="Close columns dialog"
          >
            Close
          </button>
        </div>

        <Show when={columnsError()}>
          <p
            class="mb-3 rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2 text-sm text-[color:var(--color-danger)]"
            role="alert"
          >
            {columnsError()}
          </p>
        </Show>
        <Show when={columnsInfo()}>
          <p
            class="mb-3 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-mist)] px-3 py-2 text-sm text-[color:var(--color-ink)]"
            aria-live="polite"
          >
            {columnsInfo()}
          </p>
        </Show>

        <ul class="column-manager-list mb-5 flex list-none flex-col gap-3 p-0">
          <For each={columnDrafts()}>
            {(draft, index) => (
              <li class="column-manager-row">
                <div class="column-manager-reorder">
                  <button
                    type="button"
                    class="icon-btn"
                    aria-label={`Move ${draft.name} up`}
                    disabled={columnsBusy() || index() === 0}
                    onClick={() => void moveColumnDraft(draft.id, -1)}
                  >
                    ↑
                  </button>
                  <button
                    type="button"
                    class="icon-btn"
                    aria-label={`Move ${draft.name} down`}
                    disabled={
                      columnsBusy() || index() >= columnDrafts().length - 1
                    }
                    onClick={() => void moveColumnDraft(draft.id, 1)}
                  >
                    ↓
                  </button>
                </div>
                <div class="column-manager-fields">
                  <div>
                    <label
                      for={`column-name-${draft.id}`}
                      class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                    >
                      Name
                    </label>
                    <input
                      id={`column-name-${draft.id}`}
                      type="text"
                      value={draft.name}
                      disabled={columnsBusy()}
                      onInput={(e) =>
                        updateColumnDraft(draft.id, {
                          name: e.currentTarget.value,
                        })
                      }
                      class={fieldClass}
                    />
                  </div>
                  <div>
                    <label
                      for={`column-stage-${draft.id}`}
                      class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                    >
                      Stage type
                    </label>
                    <select
                      id={`column-stage-${draft.id}`}
                      value={draft.stage_type}
                      disabled={columnsBusy()}
                      onChange={(e) =>
                        updateColumnDraft(draft.id, {
                          stage_type: e.currentTarget.value as StageType,
                        })
                      }
                      class={fieldClass}
                    >
                      <For each={STAGE_TYPE_OPTIONS}>
                        {(opt) => <option value={opt.id}>{opt.label}</option>}
                      </For>
                    </select>
                  </div>
                  <div>
                    <label
                      for={`column-wip-${draft.id}`}
                      class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                    >
                      WIP limit
                    </label>
                    <input
                      id={`column-wip-${draft.id}`}
                      type="number"
                      min="1"
                      step="1"
                      inputMode="numeric"
                      placeholder="Unlimited"
                      value={draft.wip_limit}
                      disabled={columnsBusy()}
                      onInput={(e) =>
                        updateColumnDraft(draft.id, {
                          wip_limit: e.currentTarget.value,
                        })
                      }
                      class={fieldClass}
                    />
                  </div>
                </div>
                <div class="column-manager-actions">
                  <button
                    type="button"
                    class="topbar-control inline-flex items-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2.5 py-1.5 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)] disabled:opacity-60"
                    disabled={columnsBusy()}
                    onClick={() => void saveColumnDraft(draft.id)}
                  >
                    Save
                  </button>
                  <button
                    type="button"
                    class="inline-flex items-center rounded-md border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-2.5 py-1.5 text-sm font-medium text-[color:var(--color-danger)] transition disabled:opacity-60"
                    disabled={columnsBusy()}
                    onClick={() => void removeColumn(draft.id)}
                  >
                    Delete
                  </button>
                </div>
              </li>
            )}
          </For>
        </ul>

        <form class="column-add-form" onSubmit={onAddColumn}>
          <h3 class="m-0 mb-2 text-sm font-semibold text-[color:var(--color-ink)]">
            + Add column
          </h3>
          <div class="column-manager-fields">
            <div>
              <label
                for="new-column-name"
                class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
              >
                Name
              </label>
              <input
                id="new-column-name"
                type="text"
                required
                value={newColumnName()}
                disabled={columnsBusy()}
                onInput={(e) => setNewColumnName(e.currentTarget.value)}
                class={fieldClass}
                placeholder="Review"
              />
            </div>
            <div>
              <label
                for="new-column-stage"
                class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
              >
                Stage type
              </label>
              <select
                id="new-column-stage"
                value={newColumnStage()}
                disabled={columnsBusy()}
                onChange={(e) =>
                  setNewColumnStage(e.currentTarget.value as StageType)
                }
                class={fieldClass}
              >
                <For each={STAGE_TYPE_OPTIONS}>
                  {(opt) => <option value={opt.id}>{opt.label}</option>}
                </For>
              </select>
            </div>
            <div>
              <label
                for="new-column-wip"
                class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
              >
                WIP limit
              </label>
              <input
                id="new-column-wip"
                type="number"
                min="1"
                step="1"
                inputMode="numeric"
                placeholder="Unlimited"
                value={newColumnWip()}
                disabled={columnsBusy()}
                onInput={(e) => setNewColumnWip(e.currentTarget.value)}
                class={fieldClass}
              />
            </div>
          </div>
          <button
            type="submit"
            class="mt-3 topbar-primary inline-flex items-center rounded-md bg-[color:var(--color-accent)] px-3 py-1.5 text-sm font-medium text-white transition hover:bg-[color:var(--color-accent-hover)] disabled:opacity-60"
            disabled={columnsBusy()}
          >
            Add column
          </button>
        </form>
      </dialog>

      <dialog
        ref={projectsDialogRef}
        class="modal-dialog"
        aria-labelledby="projects-modal-title"
        closedby="any"
        onCancel={(e) => {
          if (creatingProject()) e.preventDefault();
        }}
        onClose={onProjectsDialogClose}
        onClick={(e) => {
          if (e.target === e.currentTarget) closeProjectsModal();
        }}
      >
        <div class="mb-4 flex items-start justify-between gap-3">
          <h2
            id="projects-modal-title"
            class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
          >
            Projects
          </h2>
          <button
            type="button"
            class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
            onClick={closeProjectsModal}
            aria-label="Close projects dialog"
          >
            Close
          </button>
        </div>
        <ul class="mb-5 flex list-none flex-col gap-1.5 p-0" role="list">
          <Show
            when={projects().length > 0}
            fallback={
              <li class="px-1 py-2 text-sm text-[color:var(--color-ink-soft)]">
                No projects yet.
              </li>
            }
          >
            <For each={projects()}>
              {(project) => {
                const active = () => activeProject()?.id === project.id;
                return (
                  <li>
                    <button
                      type="button"
                      class={`flex w-full items-center justify-between rounded-lg px-3 py-2.5 text-left text-base transition ${
                        active()
                          ? "bg-[color:var(--color-accent)] text-white"
                          : "border border-[color:var(--color-border)] bg-[color:var(--color-card)] text-[color:var(--color-ink)] hover:bg-[color:var(--color-mist)]"
                      }`}
                      aria-current={active() ? "true" : undefined}
                      onClick={() => selectProject(project)}
                    >
                      <span class="font-medium">{project.name}</span>
                      <Show when={active()}>
                        <span class="text-sm text-white">Active</span>
                      </Show>
                    </button>
                  </li>
                );
              }}
            </For>
          </Show>
        </ul>
        <Show
          when={canManageProjects()}
          fallback={
            <p class="text-sm text-[color:var(--color-ink-soft)]">
              Only members and admins can create projects.
            </p>
          }
        >
          <form class="flex flex-col gap-3" onSubmit={onCreateProject}>
            <div>
              <label
                for="new-project-name"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                New project
              </label>
              <input
                ref={projectNameInputRef}
                id="new-project-name"
                type="text"
                autocomplete="off"
                required
                value={projectName()}
                onInput={(e) => setProjectName(e.currentTarget.value)}
                class={fieldClass}
                placeholder="Marketing site"
              />
            </div>
            <div>
              <label
                for="new-project-key-prefix"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Key prefix
                <span class="font-normal text-[color:var(--color-ink-soft)]">
                  {" "}
                  (optional)
                </span>
              </label>
              <input
                id="new-project-key-prefix"
                type="text"
                autocomplete="off"
                maxlength={12}
                value={projectKeyPrefix()}
                onInput={(e) => setProjectKeyPrefix(e.currentTarget.value)}
                class={fieldClass}
                placeholder="PRJ"
              />
            </div>
            <MetadataFieldsEditor
              fields={activeProjectFields()}
              values={projectFormMetadata()}
              errors={projectFormMetadataErrors()}
              disabled={creatingProject()}
              idPrefix="new-project-meta"
              fieldClass={fieldClass}
              onChange={(key, value) => {
                setProjectFormMetadata((prev) => ({ ...prev, [key]: value }));
                setProjectFormMetadataErrors((prev) => {
                  const next = { ...prev };
                  delete next[key];
                  return next;
                });
              }}
            />
            <div class="flex justify-end">
              <button
                type="submit"
                disabled={creatingProject()}
                class={primaryBtnClass}
              >
                {creatingProject() ? "Creating..." : "Create"}
              </button>
            </div>
          </form>
        </Show>
      </dialog>

      <dialog
        ref={projectSettingsDialogRef}
        class="modal-dialog"
        aria-labelledby="project-settings-title"
        closedby="any"
        onCancel={(e) => {
          if (settingsSaving() || settingsBusy()) e.preventDefault();
        }}
        onClose={() => {
          setProjectSettingsOpen(false);
          setSettingsConfirmDelete(false);
        }}
        onClick={(e) => {
          if (e.target === e.currentTarget) closeProjectSettings();
        }}
      >
        <div class="mb-4 flex items-start justify-between gap-3">
          <h2
            id="project-settings-title"
            class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
          >
            Project settings
          </h2>
          <button
            type="button"
            class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
            onClick={closeProjectSettings}
            aria-label="Close project settings"
          >
            Close
          </button>
        </div>
        <Show when={settingsError()}>
          <p class="mb-3 text-sm text-[color:var(--color-danger)]" role="alert">
            {settingsError()}
          </p>
        </Show>
        <form class="flex flex-col gap-3" onSubmit={onSaveProjectSettings}>
          <div>
            <label
              for="settings-project-name"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Name
            </label>
            <input
              id="settings-project-name"
              type="text"
              autocomplete="off"
              required
              disabled={!canManageProjects() || settingsSaving()}
              value={settingsName()}
              onInput={(e) => setSettingsName(e.currentTarget.value)}
              class={fieldClass}
            />
          </div>
          <div>
            <label
              for="settings-project-prefix"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Key prefix
            </label>
            <input
              id="settings-project-prefix"
              type="text"
              autocomplete="off"
              maxlength={12}
              disabled={!canManageProjects() || settingsSaving()}
              value={settingsKeyPrefix()}
              onInput={(e) => setSettingsKeyPrefix(e.currentTarget.value)}
              class={fieldClass}
            />
          </div>
          <div>
            <label
              for="settings-project-description"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Description
            </label>
            <textarea
              id="settings-project-description"
              rows={3}
              disabled={!canManageProjects() || settingsSaving()}
              value={settingsDescription()}
              onInput={(e) => setSettingsDescription(e.currentTarget.value)}
              class={`${fieldClass} resize-y`}
            />
          </div>
          <MetadataFieldsEditor
            fields={activeProjectFields()}
            values={settingsMetadata()}
            errors={settingsMetadataErrors()}
            disabled={!canManageProjects() || settingsSaving()}
            idPrefix="settings-project-meta"
            fieldClass={fieldClass}
            onChange={(key, value) => {
              setSettingsMetadata((prev) => ({ ...prev, [key]: value }));
              setSettingsMetadataErrors((prev) => {
                const next = { ...prev };
                delete next[key];
                return next;
              });
            }}
          />
          <Show when={canManageProjects()}>
            <div class="flex justify-end">
              <button
                type="submit"
                disabled={settingsSaving() || settingsBusy()}
                class={primaryBtnClass}
              >
                {settingsSaving() ? "Saving..." : "Save"}
              </button>
            </div>
          </Show>
        </form>
        <Show when={canManageProjects()}>
          <div class="mt-5 flex flex-col gap-3 border-t border-[color:var(--color-border)] pt-4">
            <p class="m-0 text-sm text-[color:var(--color-ink-soft)]">
              Archiving affects all users and moves the project out of the active
              list.
            </p>
            <button
              type="button"
              class="inline-flex items-center justify-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)] disabled:opacity-60"
              disabled={settingsBusy() || settingsSaving()}
              onClick={() => void onToggleArchiveFromSettings()}
            >
              {settingsProject() && isProjectArchived(settingsProject()!)
                ? "Unarchive project"
                : "Archive project"}
            </button>
            <Show
              when={!settingsConfirmDelete()}
              fallback={
                <div class="flex flex-col gap-2 rounded-md border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] p-3">
                  <p class="m-0 text-sm font-medium text-[color:var(--color-danger)]">
                    Delete this project permanently? Cards and columns will be
                    removed. This cannot be undone.
                  </p>
                  <div class="flex flex-wrap gap-2">
                    <button
                      type="button"
                      class="rounded-md bg-[color:var(--color-danger)] px-3 py-1.5 text-sm font-semibold text-white disabled:opacity-60"
                      disabled={settingsBusy()}
                      onClick={() => void onDeleteProjectFromSettings()}
                    >
                      {settingsBusy() ? "Deleting..." : "Confirm delete"}
                    </button>
                    <button
                      type="button"
                      class="rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-1.5 text-sm font-medium text-[color:var(--color-ink)]"
                      disabled={settingsBusy()}
                      onClick={() => setSettingsConfirmDelete(false)}
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              }
            >
              <button
                type="button"
                class="inline-flex items-center justify-center rounded-md border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2 text-sm font-medium text-[color:var(--color-danger)] transition hover:opacity-90 disabled:opacity-60"
                disabled={settingsBusy() || settingsSaving()}
                onClick={() => void onDeleteProjectFromSettings()}
              >
                Delete project
              </button>
            </Show>
          </div>
        </Show>
        <Show when={!canManageProjects()}>
          <p class="mt-4 text-sm text-[color:var(--color-ink-soft)]">
            Viewers can hide or reorder projects in their sidebar, but only
            members and admins can edit shared project settings.
          </p>
        </Show>
      </dialog>

      <dialog
        ref={pluginsDialogRef}
        class="modal-dialog modal-dialog-wide"
        role="dialog"
        aria-modal="true"
        aria-labelledby="plugins-modal-title"
        closedby="any"
        onCancel={(e) => {
          if (pluginsReloading()) e.preventDefault();
        }}
        onClose={onPluginsDialogClose}
        onClick={(e) => {
          if (e.target === e.currentTarget) closePluginsModal();
        }}
      >
        <PluginsModalBody
          status={pluginsStatus()}
          loading={pluginsLoading()}
          reloading={pluginsReloading()}
          error={pluginsError()}
          info={pluginsInfo()}
          isAdmin={isAdmin()}
          primaryBtnClass={primaryBtnClass}
          secondaryBtnClass={secondaryBtnClass}
          onReload={() => void onReloadPlugins()}
          onClose={closePluginsModal}
        />
      </dialog>

      <dialog
        ref={agentsDialogRef}
        class="modal-dialog modal-dialog-wide"
        aria-labelledby="agents-modal-title"
        closedby="any"
        onCancel={(e) => {
          if (creatingAgent() || revokingId() || savingWebhookId()) {
            e.preventDefault();
          }
        }}
        onClose={onAgentsDialogClose}
        onClick={(e) => {
          if (e.target === e.currentTarget) closeAgentsModal();
        }}
      >
        <div class="mb-4 flex items-start justify-between gap-3">
          <h2
            id="agents-modal-title"
            class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
          >
            Agents
          </h2>
          <button
            type="button"
            class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
            onClick={closeAgentsModal}
            aria-label="Close agents dialog"
          >
            Close
          </button>
        </div>

        <p class="mb-4 text-sm text-[color:var(--color-ink-soft)]">
          Special agent users authenticate with a bearer token. Tokens and
          webhook secrets are shown only once when generated.
        </p>

        <section
          class="mb-5 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-fog)] p-3"
          aria-labelledby="mcp-server-heading"
        >
          <h3
            id="mcp-server-heading"
            class="m-0 mb-2 text-sm font-semibold text-[color:var(--color-ink)]"
          >
            MCP Server
          </h3>
          <p class="m-0 mb-2 text-sm text-[color:var(--color-ink-soft)]">
            Streamable HTTP endpoint for Cursor, Claude, and other MCP clients:
          </p>
          <code class="mb-3 block break-all rounded bg-[color:var(--color-mist)] px-2 py-1.5 text-sm text-[color:var(--color-ink)]">
            {mcpOrigin()}/mcp
          </code>
          <label
            for="mcp-config-snippet"
            class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink)]"
          >
            MCP config
          </label>
          <textarea
            id="mcp-config-snippet"
            readonly
            rows={8}
            class={`${fieldClass} mcp-config-block`}
            value={mcpConfigSnippet()}
          />
          <div class="mt-2 flex flex-wrap items-center gap-2">
            <button
              type="button"
              class={primaryBtnClass}
              onClick={() => void onCopyMcpConfig()}
            >
              Copy MCP config
            </button>
          </div>
          <p class="mt-2 text-xs text-[color:var(--color-ink-soft)]">
            <Show
              when={createdToken()}
              fallback={
                <>
                  Uses <code>&lt;YOUR_AGENT_TOKEN&gt;</code> until you create an
                  agent (then the fresh token is filled in automatically).
                </>
              }
            >
              Prefills the bearer token minted above.
            </Show>
          </p>

          <label
            for="agent-onboarding-prompt"
            class="mb-1.5 mt-4 block text-sm font-medium text-[color:var(--color-ink)]"
          >
            Agent onboarding prompt
          </label>
          <textarea
            id="agent-onboarding-prompt"
            readonly
            rows={12}
            class={`${fieldClass} mcp-config-block`}
            value={agentOnboardingPromptText()}
          />
          <div class="mt-2 flex flex-wrap items-center gap-2">
            <button
              type="button"
              class={primaryBtnClass}
              onClick={() => void onCopyAgentPrompt()}
            >
              Copy Agent Prompt
            </button>
          </div>
          <p class="mt-2 text-xs text-[color:var(--color-ink-soft)]">
            Paste into Cursor, Claude, Grok Bot, or any agent chat to onboard it
            to this Existan board.
          </p>
        </section>

        <div aria-live="assertive" aria-atomic="true">
          <Show when={agentsError()}>
            <p
              class="mb-3 rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2.5 text-sm text-[color:var(--color-danger)]"
              role="alert"
            >
              {agentsError()}
            </p>
          </Show>
        </div>
        <div aria-live="polite" aria-atomic="true">
          <Show when={agentsInfo()}>
            <p class="mb-3 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5 text-sm text-[color:var(--color-ink-soft)]">
              {agentsInfo()}
            </p>
          </Show>
          <Show when={copyStatus()}>
            <p class="mb-3 text-sm text-[color:var(--color-ink-soft)]">
              {copyStatus()}
            </p>
          </Show>
        </div>

        <Show when={createdToken() || createdWebhookSecret()}>
          <div class="mb-5 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-fog)] p-3">
            <Show when={createdToken()}>
              <div class="mb-3">
                <label
                  for="created-agent-token"
                  class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink)]"
                >
                  Bearer token (copy now)
                </label>
                <textarea
                  id="created-agent-token"
                  readonly
                  rows={3}
                  class={`${fieldClass} font-mono text-sm`}
                  value={createdToken()}
                />
                <div class="mt-2 flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    class={primaryBtnClass}
                    onClick={() => void onCopyToken()}
                  >
                    Copy token
                  </button>
                </div>
                <p class="mt-3 text-xs leading-relaxed text-[color:var(--color-ink-soft)]">
                  Example:{" "}
                  <code class="break-all rounded bg-[color:var(--color-mist)] px-1 py-0.5 text-[color:var(--color-ink)]">
                    curl -H "Authorization: Bearer {createdToken()}" ...
                  </code>
                </p>
              </div>
            </Show>
            <Show when={createdWebhookSecret()}>
              <div>
                <label
                  for="created-webhook-secret"
                  class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink)]"
                >
                  Webhook secret (copy now)
                </label>
                <textarea
                  id="created-webhook-secret"
                  readonly
                  rows={2}
                  class={`${fieldClass} font-mono text-sm`}
                  value={createdWebhookSecret()}
                />
                <div class="mt-2 flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    class={primaryBtnClass}
                    onClick={() => void onCopyWebhookSecret()}
                  >
                    Copy webhook secret
                  </button>
                </div>
              </div>
            </Show>
          </div>
        </Show>

        <form class="mb-6 flex flex-col gap-3" onSubmit={onCreateAgent}>
          <div>
            <label
              for="new-agent-name"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Agent name
            </label>
            <input
              ref={agentNameInputRef}
              id="new-agent-name"
              type="text"
              autocomplete="off"
              required
              value={agentName()}
              onInput={(e) => setAgentName(e.currentTarget.value)}
              class={fieldClass}
              placeholder="Codey"
            />
          </div>
          <div>
            <label
              for="new-agent-role"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Role
            </label>
            <select
              id="new-agent-role"
              value={agentRole()}
              onChange={(e) => {
                const value = e.currentTarget.value;
                if (value === "admin" || value === "member") {
                  setAgentRole(value);
                }
              }}
              class={fieldClass}
            >
              <option value="member">Member</option>
              <option value="admin">Admin</option>
            </select>
          </div>
          <div>
            <label
              for="new-agent-webhook-url"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Webhook URL
              <span class="font-normal"> (optional)</span>
            </label>
            <input
              id="new-agent-webhook-url"
              type="url"
              inputmode="url"
              autocomplete="off"
              spellcheck={false}
              value={agentWebhookUrl()}
              onInput={(e) => setAgentWebhookUrl(e.currentTarget.value)}
              class={fieldClass}
              placeholder="https://example.com/hooks/existan"
            />
            <p class="mt-1.5 text-xs text-[color:var(--color-ink-soft)]">
              When set, Existan POSTs signed card events to this URL.
            </p>
          </div>
          <fieldset class="rounded-lg border border-[color:var(--color-border)] px-3 py-2.5">
            <legend class="px-1 text-sm font-medium text-[color:var(--color-ink)]">
              Event filters
            </legend>
            <p class="mb-2 text-xs text-[color:var(--color-ink-soft)]">
              Leave all unchecked to receive every event.
            </p>
            <div class="flex flex-col gap-1.5">
              <For each={WEBHOOK_EVENT_OPTIONS}>
                {(opt) => (
                  <label
                    class="flex items-center gap-2 text-sm text-[color:var(--color-ink)]"
                    for={`new-agent-event-${opt.id}`}
                  >
                    <input
                      id={`new-agent-event-${opt.id}`}
                      type="checkbox"
                      checked={agentCreateEvents().includes(opt.id)}
                      onChange={() =>
                        setAgentCreateEvents((prev) =>
                          toggleEventFilter(prev, opt.id),
                        )
                      }
                    />
                    <span>{opt.label}</span>
                  </label>
                )}
              </For>
            </div>
          </fieldset>
          <fieldset class="rounded-lg border border-[color:var(--color-border)] px-3 py-2.5">
            <legend class="px-1 text-sm font-medium text-[color:var(--color-ink)]">
              Project filters
            </legend>
            <p class="mb-2 text-xs text-[color:var(--color-ink-soft)]">
              Leave all unchecked to receive events from every project.
            </p>
            <Show
              when={projects().length > 0}
              fallback={
                <p class="text-sm text-[color:var(--color-ink-soft)]">
                  No projects yet.
                </p>
              }
            >
              <div class="flex flex-col gap-1.5">
                <For each={projects()}>
                  {(project) => (
                    <label
                      class="flex items-center gap-2 text-sm text-[color:var(--color-ink)]"
                      for={`new-agent-project-${project.id}`}
                    >
                      <input
                        id={`new-agent-project-${project.id}`}
                        type="checkbox"
                        checked={agentCreateProjectIds().includes(project.id)}
                        onChange={() =>
                          setAgentCreateProjectIds((prev) =>
                            toggleProjectFilter(prev, project.id),
                          )
                        }
                      />
                      <span>
                        {project.name}{" "}
                        <span class="text-[color:var(--color-ink-soft)]">
                          (#{project.id})
                        </span>
                      </span>
                    </label>
                  )}
                </For>
              </div>
            </Show>
          </fieldset>
          <div class="flex justify-end">
            <button
              type="submit"
              disabled={creatingAgent()}
              class={primaryBtnClass}
            >
              {creatingAgent() ? "Creating…" : "Create agent"}
            </button>
          </div>
        </form>

        <h3 class="mb-2 text-sm font-semibold uppercase tracking-wide text-[color:var(--color-ink-soft)]">
          Existing agents
        </h3>
        <Show when={agentsLoading()}>
          <p class="text-sm text-[color:var(--color-ink-soft)]">Loading…</p>
        </Show>
        <ul class="flex list-none flex-col gap-2 p-0" role="list">
          <Show
            when={!agentsLoading() && agents().length > 0}
            fallback={
              <Show when={!agentsLoading()}>
                <li class="px-1 py-2 text-sm text-[color:var(--color-ink-soft)]">
                  No agents yet.
                </li>
              </Show>
            }
          >
            <For each={agents()}>
              {(agent) => {
                const revoked = () => Boolean(agent.revoked_at);
                const editing = () => editingWebhookId() === agent.id;
                return (
                  <li class="rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5">
                    <div class="flex flex-wrap items-start justify-between gap-2">
                      <div class="min-w-0 flex-1">
                        <p class="font-medium text-[color:var(--color-ink)]">
                          {agent.name}
                        </p>
                        <p class="mt-0.5 text-sm text-[color:var(--color-ink-soft)]">
                          Role: {agent.role}
                          {" · "}
                          Prefix:{" "}
                          <code class="text-[color:var(--color-ink)]">
                            {agent.token_prefix || "—"}
                          </code>
                        </p>
                        <p class="mt-0.5 text-sm text-[color:var(--color-ink-soft)]">
                          Webhook:{" "}
                          <Show
                            when={agent.webhook_url}
                            fallback={
                              <span class="text-[color:var(--color-ink-soft)]">
                                not configured
                              </span>
                            }
                          >
                            <code class="break-all text-[color:var(--color-ink)]">
                              {agent.webhook_url}
                            </code>
                          </Show>
                          <Show when={agent.has_webhook_secret}>
                            <span class="ml-1 text-xs">
                              (secret set)
                            </span>
                          </Show>
                        </p>
                        <p class="mt-0.5 text-xs text-[color:var(--color-ink-soft)]">
                          Events:{" "}
                          {(agent.webhook_events || []).length
                            ? (agent.webhook_events || []).join(", ")
                            : "all"}
                          {" · "}
                          Projects:{" "}
                          {(agent.webhook_project_ids || []).length
                            ? (agent.webhook_project_ids || [])
                                .map(String)
                                .join(", ")
                            : "all"}
                        </p>
                        <p class="mt-0.5 text-xs text-[color:var(--color-ink-soft)]">
                          <Show
                            when={revoked()}
                            fallback={
                              <>
                                Last used:{" "}
                                {agent.last_used_at
                                  ? new Date(agent.last_used_at).toLocaleString()
                                  : "never"}
                              </>
                            }
                          >
                            Revoked{" "}
                            {agent.revoked_at
                              ? new Date(agent.revoked_at).toLocaleString()
                              : ""}
                          </Show>
                        </p>
                      </div>
                      <Show when={!revoked()}>
                        <Show
                          when={confirmRevokeId() === agent.id}
                          fallback={
                            <button
                              type="button"
                              class="rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-card)] px-3 py-1.5 text-sm text-[color:var(--color-danger)] transition hover:bg-[color:var(--color-danger-bg)]"
                              onClick={() => setConfirmRevokeId(agent.id)}
                            >
                              Revoke
                            </button>
                          }
                        >
                          <div class="flex flex-wrap gap-2">
                            <button
                              type="button"
                              class="rounded-lg bg-[color:var(--color-danger)] px-3 py-1.5 text-sm font-medium text-white transition hover:opacity-90 disabled:opacity-60"
                              disabled={revokingId() === agent.id}
                              onClick={() => void onRevokeAgent(agent)}
                            >
                              {revokingId() === agent.id
                                ? "Revoking…"
                                : "Confirm revoke"}
                            </button>
                            <button
                              type="button"
                              class={secondaryBtnClass}
                              onClick={() => setConfirmRevokeId(null)}
                            >
                              Cancel
                            </button>
                          </div>
                        </Show>
                      </Show>
                    </div>
                    <Show when={!revoked()}>
                      <div class="mt-3 border-t border-[color:var(--color-border)] pt-3">
                        <Show
                          when={editing()}
                          fallback={
                            <div class="flex flex-wrap gap-2">
                              <button
                                type="button"
                                class={secondaryBtnClass}
                                onClick={() => beginEditWebhook(agent)}
                              >
                                {agent.webhook_url
                                  ? "Edit webhook URL"
                                  : "Set webhook URL"}
                              </button>
                              <Show when={agent.webhook_url}>
                                <button
                                  type="button"
                                  class={secondaryBtnClass}
                                  disabled={savingWebhookId() === agent.id}
                                  onClick={() =>
                                    void onRotateWebhookSecret(agent)
                                  }
                                >
                                  {savingWebhookId() === agent.id
                                    ? "Working…"
                                    : "Rotate secret"}
                                </button>
                              </Show>
                            </div>
                          }
                        >
                          <div class="flex flex-col gap-3">
                            <div>
                              <label
                                for={`edit-webhook-url-${agent.id}`}
                                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
                              >
                                Webhook URL
                              </label>
                              <input
                                id={`edit-webhook-url-${agent.id}`}
                                type="url"
                                inputmode="url"
                                autocomplete="off"
                                spellcheck={false}
                                value={editWebhookUrl()}
                                onInput={(e) =>
                                  setEditWebhookUrl(e.currentTarget.value)
                                }
                                class={fieldClass}
                                placeholder="https://example.com/hooks/existan"
                              />
                            </div>
                            <fieldset class="rounded-lg border border-[color:var(--color-border)] px-3 py-2.5">
                              <legend class="px-1 text-sm font-medium text-[color:var(--color-ink)]">
                                Event filters
                              </legend>
                              <p class="mb-2 text-xs text-[color:var(--color-ink-soft)]">
                                Leave all unchecked for all events.
                              </p>
                              <div class="flex flex-col gap-1.5">
                                <For each={WEBHOOK_EVENT_OPTIONS}>
                                  {(opt) => (
                                    <label
                                      class="flex items-center gap-2 text-sm text-[color:var(--color-ink)]"
                                      for={`edit-event-${agent.id}-${opt.id}`}
                                    >
                                      <input
                                        id={`edit-event-${agent.id}-${opt.id}`}
                                        type="checkbox"
                                        checked={editWebhookEvents().includes(
                                          opt.id,
                                        )}
                                        onChange={() =>
                                          setEditWebhookEvents((prev) =>
                                            toggleEventFilter(prev, opt.id),
                                          )
                                        }
                                      />
                                      <span>{opt.label}</span>
                                    </label>
                                  )}
                                </For>
                              </div>
                            </fieldset>
                            <fieldset class="rounded-lg border border-[color:var(--color-border)] px-3 py-2.5">
                              <legend class="px-1 text-sm font-medium text-[color:var(--color-ink)]">
                                Project filters
                              </legend>
                              <p class="mb-2 text-xs text-[color:var(--color-ink-soft)]">
                                Leave all unchecked for all projects.
                              </p>
                              <div class="flex flex-col gap-1.5">
                                <For each={projects()}>
                                  {(project) => (
                                    <label
                                      class="flex items-center gap-2 text-sm text-[color:var(--color-ink)]"
                                      for={`edit-project-${agent.id}-${project.id}`}
                                    >
                                      <input
                                        id={`edit-project-${agent.id}-${project.id}`}
                                        type="checkbox"
                                        checked={editWebhookProjectIds().includes(
                                          project.id,
                                        )}
                                        onChange={() =>
                                          setEditWebhookProjectIds((prev) =>
                                            toggleProjectFilter(
                                              prev,
                                              project.id,
                                            ),
                                          )
                                        }
                                      />
                                      <span>
                                        {project.name}{" "}
                                        <span class="text-[color:var(--color-ink-soft)]">
                                          (#{project.id})
                                        </span>
                                      </span>
                                    </label>
                                  )}
                                </For>
                              </div>
                            </fieldset>
                            <div class="flex flex-wrap gap-2">
                              <button
                                type="button"
                                class={primaryBtnClass}
                                disabled={savingWebhookId() === agent.id}
                                onClick={() => void onSaveWebhook(agent)}
                              >
                                {savingWebhookId() === agent.id
                                  ? "Saving…"
                                  : "Save webhook"}
                              </button>
                              <button
                                type="button"
                                class={secondaryBtnClass}
                                disabled={savingWebhookId() === agent.id}
                                onClick={cancelEditWebhook}
                              >
                                Cancel
                              </button>
                            </div>
                          </div>
                        </Show>
                        <details
                          class="mt-3 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-fog)] px-3 py-2"
                          open={deliveriesOpenId() === agent.id}
                          onToggle={(e) =>
                            onToggleDeliveries(
                              agent.id,
                              e.currentTarget.open,
                            )
                          }
                        >
                          <summary class="cursor-pointer text-sm font-medium text-[color:var(--color-ink)]">
                            Recent deliveries
                          </summary>
                          <div class="mt-2 flex flex-wrap items-center gap-2">
                            <button
                              type="button"
                              class={secondaryBtnClass}
                              disabled={deliveriesLoadingId() === agent.id}
                              onClick={() => void loadAgentDeliveries(agent.id)}
                            >
                              {deliveriesLoadingId() === agent.id
                                ? "Refreshing…"
                                : "Refresh"}
                            </button>
                          </div>
                          <Show
                            when={(deliveriesByAgent()[agent.id] || []).length > 0}
                            fallback={
                              <p class="mt-2 text-sm text-[color:var(--color-ink-soft)]">
                                {deliveriesLoadingId() === agent.id
                                  ? "Loading…"
                                  : "No deliveries recorded yet."}
                              </p>
                            }
                          >
                            <ul class="mt-2 flex list-none flex-col gap-2 p-0">
                              <For each={deliveriesByAgent()[agent.id] || []}>
                                {(row) => (
                                  <li class="rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-2.5 py-2">
                                    <div class="flex flex-wrap items-center gap-2">
                                      <code class="text-sm text-[color:var(--color-ink)]">
                                        {row.event}
                                      </code>
                                      <span
                                        class={
                                          row.ok
                                            ? "rounded px-1.5 py-0.5 text-xs font-semibold text-[color:var(--color-focus)]"
                                            : "rounded px-1.5 py-0.5 text-xs font-semibold text-[color:var(--color-danger)]"
                                        }
                                      >
                                        {row.ok ? "pass" : "fail"}
                                        {row.status_code != null
                                          ? ` · ${row.status_code}`
                                          : ""}
                                      </span>
                                      <span class="text-xs text-[color:var(--color-ink-soft)]">
                                        attempts: {row.attempts}
                                      </span>
                                      <span class="text-xs text-[color:var(--color-ink-soft)]">
                                        {row.created_at
                                          ? new Date(
                                              row.created_at,
                                            ).toLocaleString()
                                          : ""}
                                      </span>
                                    </div>
                                    <Show when={row.error}>
                                      <p class="mt-1 text-xs text-[color:var(--color-danger)]">
                                        {row.error}
                                      </p>
                                    </Show>
                                  </li>
                                )}
                              </For>
                            </ul>
                          </Show>
                        </details>
                      </div>
                    </Show>
                  </li>
                );
              }}
            </For>
          </Show>
        </ul>
      </dialog>

      <dialog
        ref={passwordDialogRef}
        class="modal-dialog"
        aria-labelledby="password-modal-title"
        closedby="any"
        onCancel={(e) => {
          if (passwordBusy()) e.preventDefault();
        }}
        onClose={closePasswordModal}
        onClick={(e) => {
          if (e.target === e.currentTarget) closePasswordModal();
        }}
      >
        <div class="mb-4 flex items-start justify-between gap-3">
          <h2
            id="password-modal-title"
            class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
          >
            Change password
          </h2>
          <button
            type="button"
            class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
            onClick={closePasswordModal}
            aria-label="Close change password dialog"
          >
            Close
          </button>
        </div>
        <form class="flex flex-col gap-4" onSubmit={onChangePasswordSubmit}>
          <div>
            <label
              for="current-password"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Current password
            </label>
            <input
              id="current-password"
              type="password"
              autocomplete="current-password"
              required
              value={currentPassword()}
              onInput={(e) => setCurrentPassword(e.currentTarget.value)}
              class={fieldClass}
            />
          </div>
          <div>
            <label
              for="new-password"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              New password
            </label>
            <input
              id="new-password"
              type="password"
              autocomplete="new-password"
              required
              minlength={6}
              value={newPassword()}
              onInput={(e) => setNewPassword(e.currentTarget.value)}
              class={fieldClass}
            />
          </div>
          <div>
            <label
              for="confirm-password"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Confirm new password
            </label>
            <input
              id="confirm-password"
              type="password"
              autocomplete="new-password"
              required
              minlength={6}
              value={confirmPassword()}
              onInput={(e) => setConfirmPassword(e.currentTarget.value)}
              class={fieldClass}
            />
          </div>
          <div aria-live="assertive" aria-atomic="true">
            <Show when={passwordError()}>
              <p
                class="rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2.5 text-sm text-[color:var(--color-danger)]"
                role="alert"
              >
                {passwordError()}
              </p>
            </Show>
          </div>
          <div class="flex justify-end gap-2">
            <button
              type="button"
              class={secondaryBtnClass}
              onClick={closePasswordModal}
            >
              Cancel
            </button>
            <button
              type="submit"
              class={primaryBtnClass}
              disabled={passwordBusy()}
            >
              {passwordBusy() ? "Saving…" : "Update password"}
            </button>
          </div>
        </form>
      </dialog>

      <dialog
        ref={usersDialogRef}
        class="modal-dialog modal-dialog-wide"
        aria-labelledby="users-modal-title"
        closedby="any"
        onCancel={(e) => {
          if (inviteBusy()) e.preventDefault();
        }}
        onClose={closeUsersModal}
        onClick={(e) => {
          if (e.target === e.currentTarget) closeUsersModal();
        }}
      >
        <div class="mb-4 flex items-start justify-between gap-3">
          <h2
            id="users-modal-title"
            class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
          >
            Users & Invites
          </h2>
          <button
            type="button"
            class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
            onClick={closeUsersModal}
            aria-label="Close users and invites dialog"
          >
            Close
          </button>
        </div>

        <div aria-live="assertive" aria-atomic="true">
          <Show when={usersError()}>
            <p
              class="mb-3 rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2.5 text-sm text-[color:var(--color-danger)]"
              role="alert"
            >
              {usersError()}
            </p>
          </Show>
        </div>
        <div aria-live="polite" aria-atomic="true">
          <Show when={usersInfo()}>
            <p class="mb-3 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5 text-sm text-[color:var(--color-ink-soft)]">
              {usersInfo()}
            </p>
          </Show>
        </div>

        <section class="mb-6" aria-labelledby="invite-create-heading">
          <h3
            id="invite-create-heading"
            class="mb-2 text-sm font-semibold text-[color:var(--color-ink)]"
          >
            Create invite
          </h3>
          <form
            class="flex flex-col gap-3 sm:flex-row sm:flex-wrap sm:items-end"
            onSubmit={onCreateInvite}
          >
            <div class="min-w-[10rem]">
              <label
                for="invite-role"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Role
              </label>
              <select
                id="invite-role"
                class={fieldClass}
                value={inviteRole()}
                onChange={(e) => {
                  const value = e.currentTarget.value;
                  if (
                    value === "admin" ||
                    value === "member" ||
                    value === "viewer"
                  ) {
                    setInviteRole(value);
                  }
                }}
              >
                <option value="member">Member</option>
                <option value="viewer">Viewer</option>
                <option value="admin">Admin</option>
              </select>
            </div>
            <div class="min-w-[14rem] flex-1">
              <label
                for="invite-email"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Email lock{" "}
                <span class="font-normal">(optional)</span>
              </label>
              <input
                id="invite-email"
                type="email"
                autocomplete="off"
                value={inviteEmail()}
                onInput={(e) => setInviteEmail(e.currentTarget.value)}
                class={fieldClass}
                placeholder="optional@example.com"
              />
            </div>
            <button
              type="submit"
              class={primaryBtnClass}
              disabled={inviteBusy()}
            >
              {inviteBusy() ? "Creating…" : "Generate invite link"}
            </button>
          </form>
          <Show when={createdInviteUrl()}>
            <div class="mt-3 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-mist)] px-3 py-2.5">
              <p class="mb-1 text-xs font-medium text-[color:var(--color-ink-soft)]">
                One-time invite URL
              </p>
              <p class="break-all font-mono text-sm text-[color:var(--color-ink)]">
                {createdInviteUrl()}
              </p>
              <button
                type="button"
                class="mt-2 text-sm font-medium text-[color:var(--color-accent)] underline-offset-2 hover:underline"
                onClick={() => {
                  void navigator.clipboard.writeText(createdInviteUrl());
                  setUsersInfo("Invite link copied to clipboard.");
                }}
              >
                Copy link
              </button>
            </div>
          </Show>
        </section>

        <section class="mb-6" aria-labelledby="users-list-heading">
          <h3
            id="users-list-heading"
            class="mb-2 text-sm font-semibold text-[color:var(--color-ink)]"
          >
            Users
          </h3>
          <Show when={usersLoading()}>
            <p class="text-sm text-[color:var(--color-ink-soft)]">Loading…</p>
          </Show>
          <ul class="m-0 flex list-none flex-col gap-2 p-0" role="list">
            <For each={adminUsers()}>
              {(row) => (
                <li class="rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5">
                  <div class="flex flex-wrap items-center justify-between gap-2">
                    <div class="min-w-0">
                      <p class="truncate text-sm font-medium text-[color:var(--color-ink)]">
                        {row.email}
                      </p>
                      <p class="text-xs text-[color:var(--color-ink-soft)]">
                        {row.display_name || row.email} ·{" "}
                        {row.is_active ? "Active" : "Inactive"}
                      </p>
                    </div>
                    <div class="flex flex-wrap items-center gap-2">
                      <label class="sr-only" for={`user-role-${row.id}`}>
                        Role for {row.email}
                      </label>
                      <select
                        id={`user-role-${row.id}`}
                        class="rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-fog)] px-2 py-1 text-sm text-[color:var(--color-ink)]"
                        value={row.role}
                        onChange={(e) => {
                          const value = e.currentTarget.value;
                          if (
                            value === "admin" ||
                            value === "member" ||
                            value === "viewer"
                          ) {
                            void onPatchUserRole(row.id, value);
                          }
                        }}
                      >
                        <option value="admin">Admin</option>
                        <option value="member">Member</option>
                        <option value="viewer">Viewer</option>
                      </select>
                      <button
                        type="button"
                        class="rounded-md border border-[color:var(--color-border)] px-2 py-1 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                        onClick={() => void onToggleUserActive(row)}
                      >
                        {row.is_active ? "Deactivate" : "Activate"}
                      </button>
                    </div>
                  </div>
                </li>
              )}
            </For>
          </ul>
        </section>

        <section aria-labelledby="invites-list-heading">
          <h3
            id="invites-list-heading"
            class="mb-2 text-sm font-semibold text-[color:var(--color-ink)]"
          >
            Invites
          </h3>
          <ul class="m-0 flex list-none flex-col gap-2 p-0" role="list">
            <For
              each={adminInvites()}
              fallback={
                <li class="text-sm text-[color:var(--color-ink-soft)]">
                  No invites yet.
                </li>
              }
            >
              {(invite) => (
                <li class="rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5">
                  <div class="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <p class="text-sm font-medium text-[color:var(--color-ink)]">
                        {invite.role} invite
                        {invite.email ? ` · ${invite.email}` : ""}
                      </p>
                      <p class="text-xs text-[color:var(--color-ink-soft)]">
                        {invite.used_at
                          ? `Used ${invite.used_at}`
                          : `Expires ${invite.expires_at}`}
                      </p>
                    </div>
                    <Show when={!invite.used_at}>
                      <button
                        type="button"
                        class="rounded-md border border-[color:var(--color-danger)] px-2 py-1 text-sm font-medium text-[color:var(--color-danger)] transition hover:bg-[color:var(--color-danger-bg)]"
                        onClick={() => void onDeleteInvite(invite.id)}
                      >
                        Revoke
                      </button>
                    </Show>
                  </div>
                </li>
              )}
            </For>
          </ul>
        </section>
      </dialog>

      <dialog
        ref={customFieldsDialogRef}
        class="modal-dialog modal-dialog-wide"
        aria-labelledby="custom-fields-modal-title"
        closedby="any"
        onCancel={(e) => {
          if (customFieldsBusy()) e.preventDefault();
        }}
        onClose={onCustomFieldsDialogClose}
        onClick={(e) => {
          if (e.target === e.currentTarget) closeCustomFieldsModal();
        }}
      >
        <div class="mb-4 flex items-start justify-between gap-3">
          <h2
            id="custom-fields-modal-title"
            class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
          >
            Custom Fields
          </h2>
          <button
            type="button"
            class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
            onClick={closeCustomFieldsModal}
            aria-label="Close custom fields dialog"
          >
            Close
          </button>
        </div>

        <div aria-live="assertive" aria-atomic="true">
          <Show when={customFieldsError()}>
            <p
              class="mb-3 rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2.5 text-sm text-[color:var(--color-danger)]"
              role="alert"
            >
              {customFieldsError()}
            </p>
          </Show>
        </div>
        <div aria-live="polite" aria-atomic="true">
          <Show when={customFieldsInfo()}>
            <p class="mb-3 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5 text-sm text-[color:var(--color-ink-soft)]">
              {customFieldsInfo()}
            </p>
          </Show>
        </div>

        <div
          class="mb-4 inline-flex rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] p-0.5"
          role="tablist"
          aria-label="Custom field entity"
        >
          <button
            type="button"
            role="tab"
            class="view-switcher-btn"
            aria-selected={customFieldsTab() === "card" ? "true" : "false"}
            onClick={() => {
              setCustomFieldsTab("card");
              resetCustomFieldForm();
            }}
          >
            Card fields
          </button>
          <button
            type="button"
            role="tab"
            class="view-switcher-btn"
            aria-selected={customFieldsTab() === "project" ? "true" : "false"}
            onClick={() => {
              setCustomFieldsTab("project");
              resetCustomFieldForm();
            }}
          >
            Project fields
          </button>
        </div>

        <Show when={isAdmin()}>
          <form
            class="mb-5 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-mist)] p-3"
            onSubmit={onSaveCustomField}
          >
            <h3 class="m-0 mb-3 text-sm font-semibold text-[color:var(--color-ink)]">
              {cfEditingId() != null ? "Edit field" : "Create field"}
            </h3>
            <div class="grid gap-3 sm:grid-cols-2">
              <div>
                <label
                  for="cf-label"
                  class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                >
                  Label
                </label>
                <input
                  id="cf-label"
                  type="text"
                  required
                  class={fieldClass}
                  value={cfLabel()}
                  disabled={customFieldsBusy()}
                  onInput={(e) => {
                    const value = e.currentTarget.value;
                    setCfLabel(value);
                    if (!cfKeyTouched() && cfEditingId() == null) {
                      setCfKey(slugifyKey(value));
                    }
                  }}
                />
              </div>
              <div>
                <label
                  for="cf-key"
                  class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                >
                  Key
                </label>
                <input
                  id="cf-key"
                  type="text"
                  required
                  class={fieldClass}
                  value={cfKey()}
                  disabled={customFieldsBusy() || cfEditingId() != null}
                  onInput={(e) => {
                    setCfKeyTouched(true);
                    setCfKey(e.currentTarget.value);
                  }}
                />
              </div>
              <div>
                <label
                  for="cf-type"
                  class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                >
                  Type
                </label>
                <select
                  id="cf-type"
                  class={fieldClass}
                  value={cfType()}
                  disabled={customFieldsBusy() || cfEditingId() != null}
                  onChange={(e) =>
                    setCfType(e.currentTarget.value as CustomFieldType)
                  }
                >
                  <For each={FIELD_TYPE_OPTIONS}>
                    {(opt) => <option value={opt.id}>{opt.label}</option>}
                  </For>
                </select>
              </div>
              <Show when={cfType() === "select"}>
                <div>
                  <label
                    for="cf-options"
                    class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                  >
                    Options (comma-separated)
                  </label>
                  <input
                    id="cf-options"
                    type="text"
                    class={fieldClass}
                    value={cfOptionsText()}
                    disabled={customFieldsBusy()}
                    placeholder="Dev, Staging, Prod"
                    onInput={(e) => setCfOptionsText(e.currentTarget.value)}
                  />
                </div>
              </Show>
            </div>
            <div class="mt-3 flex flex-wrap items-center gap-4">
              <label class="inline-flex items-center gap-2 text-sm text-[color:var(--color-ink)]">
                <input
                  type="checkbox"
                  class="h-4 w-4 accent-[color:var(--color-accent)]"
                  checked={cfRequired()}
                  disabled={customFieldsBusy()}
                  onChange={(e) => setCfRequired(e.currentTarget.checked)}
                />
                Required
              </label>
              <Show when={customFieldsTab() === "card"}>
                <label class="inline-flex items-center gap-2 text-sm text-[color:var(--color-ink)]">
                  <input
                    type="checkbox"
                    class="h-4 w-4 accent-[color:var(--color-accent)]"
                    checked={cfShowOnCard()}
                    disabled={customFieldsBusy()}
                    onChange={(e) => setCfShowOnCard(e.currentTarget.checked)}
                  />
                  Show on board card
                </label>
              </Show>
            </div>
            <div class="mt-3 flex flex-wrap gap-2">
              <button
                type="submit"
                class={primaryBtnClass}
                disabled={customFieldsBusy()}
              >
                {cfEditingId() != null ? "Save changes" : "Create field"}
              </button>
              <Show when={cfEditingId() != null}>
                <button
                  type="button"
                  class="rounded-md border border-[color:var(--color-border)] px-3 py-1.5 text-sm font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                  disabled={customFieldsBusy()}
                  onClick={() => resetCustomFieldForm()}
                >
                  Cancel edit
                </button>
              </Show>
            </div>
          </form>
        </Show>

        <Show when={customFieldsLoading()}>
          <p class="text-sm text-[color:var(--color-ink-soft)]">Loading…</p>
        </Show>
        <ul class="m-0 flex list-none flex-col gap-2 p-0" role="list">
          <For
            each={managedFieldsForTab()}
            fallback={
              <li class="text-sm text-[color:var(--color-ink-soft)]">
                No {customFieldsTab()} fields yet.
              </li>
            }
          >
            {(field) => (
              <li class="rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5">
                <div class="flex flex-wrap items-start justify-between gap-2">
                  <div class="min-w-0">
                    <p class="m-0 truncate text-sm font-medium text-[color:var(--color-ink)]">
                      {field.label}
                      <Show when={field.archived_at}>
                        <span class="ml-2 text-xs font-normal text-[color:var(--color-ink-soft)]">
                          (archived)
                        </span>
                      </Show>
                    </p>
                    <p class="m-0 text-xs text-[color:var(--color-ink-soft)]">
                      {field.key} · {field.field_type}
                      {field.required ? " · required" : ""}
                      {field.show_on_card ? " · on card" : ""}
                      {field.field_type === "select"
                        ? ` · ${field.options.join(", ")}`
                        : ""}
                    </p>
                  </div>
                  <Show when={isAdmin()}>
                    <div class="flex flex-wrap gap-1">
                      <button
                        type="button"
                        class="rounded-md border border-[color:var(--color-border)] px-2 py-1 text-xs font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)] disabled:opacity-50"
                        disabled={customFieldsBusy()}
                        aria-label={`Move ${field.label} up`}
                        onClick={() => void onMoveCustomField(field.id, -1)}
                      >
                        Up
                      </button>
                      <button
                        type="button"
                        class="rounded-md border border-[color:var(--color-border)] px-2 py-1 text-xs font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)] disabled:opacity-50"
                        disabled={customFieldsBusy()}
                        aria-label={`Move ${field.label} down`}
                        onClick={() => void onMoveCustomField(field.id, 1)}
                      >
                        Down
                      </button>
                      <button
                        type="button"
                        class="rounded-md border border-[color:var(--color-border)] px-2 py-1 text-xs font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                        disabled={customFieldsBusy()}
                        onClick={() => beginEditCustomField(field)}
                      >
                        Edit
                      </button>
                      <button
                        type="button"
                        class="rounded-md border border-[color:var(--color-border)] px-2 py-1 text-xs font-medium text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)]"
                        disabled={customFieldsBusy()}
                        onClick={() => void onToggleArchiveCustomField(field)}
                      >
                        {field.archived_at ? "Unarchive" : "Archive"}
                      </button>
                      <button
                        type="button"
                        class="rounded-md border border-[color:var(--color-danger)] px-2 py-1 text-xs font-medium text-[color:var(--color-danger)] transition hover:bg-[color:var(--color-danger-bg)]"
                        disabled={customFieldsBusy()}
                        onClick={() => void onDeleteCustomField(field.id)}
                      >
                        {cfConfirmDeleteId() === field.id
                          ? "Confirm delete"
                          : "Delete"}
                      </button>
                    </div>
                  </Show>
                </div>
              </li>
            )}
          </For>
        </ul>
      </dialog>

      <dialog
        ref={cardDialogRef}
        class="modal-dialog modal-dialog-card"
        aria-labelledby={dialogTitleId()}
        closedby="any"
        onClose={onCardDialogClose}
        onClick={(e) => {
          if (e.target === e.currentTarget) closeModal();
        }}
      >
        <div class="mb-4 flex items-start justify-between gap-3">
          <h2
            id={dialogTitleId()}
            class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
          >
            {dialogHeading()}
          </h2>
          <button
            type="button"
            class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
            onClick={closeModal}
            aria-label="Close card dialog"
          >
            Close
          </button>
        </div>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            // Read modalMode inside the handler so create vs edit stays correct
            // even if the form node was created while the dialog was closed.
            if (modalMode() === "edit") return onSaveEdit(e);
            return onCreate(e);
          }}
        >
          <div>
            <label
              for="modal-card-title"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Title
            </label>
            <input
              ref={titleInputRef}
              id="modal-card-title"
              type="text"
              autocomplete="off"
              required
              value={formTitle()}
              onInput={(e) => setFormTitle(e.currentTarget.value)}
              class={fieldClass}
              placeholder="Ship the board"
            />
          </div>
          <div>
            <label
              for="modal-card-description"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Description
              <span class="font-normal text-[color:var(--color-ink-soft)]">
                {" "}
                (optional)
              </span>
            </label>
            <textarea
              id="modal-card-description"
              rows={4}
              value={formDescription()}
              onInput={(e) => setFormDescription(e.currentTarget.value)}
              class={`${fieldClass} resize-y`}
              placeholder="Notes, links..."
            />
          </div>
          <div class="grid gap-4 sm:grid-cols-2">
            <div>
              <label
                for="modal-card-column"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Column
              </label>
              <select
                id="modal-card-column"
                value={String(formColumnId())}
                onChange={(e) => {
                  const value = e.currentTarget.value.trim();
                  if (value) setFormColumnId(value);
                }}
                class={fieldClass}
              >
                <For each={orderedColumns()}>
                  {(col) => <option value={String(col.id)}>{col.name}</option>}
                </For>
              </select>
            </div>
            <div>
              <label
                for="modal-card-work-type"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Work type
              </label>
              <select
                id="modal-card-work-type"
                value={formWorkType()}
                onChange={(e) => setFormWorkType(e.currentTarget.value)}
                class={fieldClass}
              >
                <For each={WORK_TYPE_OPTIONS}>
                  {(opt) => <option value={opt.id}>{opt.label}</option>}
                </For>
                <Show
                  when={
                    formWorkType() &&
                    !WORK_TYPE_OPTIONS.some((opt) => opt.id === formWorkType())
                  }
                >
                  <option value={formWorkType()}>{formWorkType()}</option>
                </Show>
              </select>
            </div>
            <div>
              <label
                for="modal-card-class-of-service"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Class of service
              </label>
              <select
                id="modal-card-class-of-service"
                value={formClassOfService()}
                onChange={(e) => setFormClassOfService(e.currentTarget.value)}
                class={fieldClass}
              >
                <For each={CLASS_OF_SERVICE_OPTIONS}>
                  {(opt) => <option value={opt.id}>{opt.label}</option>}
                </For>
                <Show
                  when={
                    formClassOfService() &&
                    !CLASS_OF_SERVICE_OPTIONS.some(
                      (opt) => opt.id === formClassOfService(),
                    )
                  }
                >
                  <option value={formClassOfService()}>
                    {formClassOfService()}
                  </option>
                </Show>
              </select>
            </div>
            <div>
              <label
                for="modal-card-estimate"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Estimate
                <span class="font-normal text-[color:var(--color-ink-soft)]">
                  {" "}
                  (optional)
                </span>
              </label>
              <input
                id="modal-card-estimate"
                type="number"
                inputmode="decimal"
                step="any"
                min="0"
                value={formEstimate()}
                onInput={(e) => setFormEstimate(e.currentTarget.value)}
                class={fieldClass}
                placeholder="3"
              />
            </div>
            <div>
              <label
                for="modal-card-due-date"
                class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Due date
                <span class="font-normal text-[color:var(--color-ink-soft)]">
                  {" "}
                  (optional)
                </span>
              </label>
              <input
                id="modal-card-due-date"
                type="date"
                value={formDueDate()}
                onInput={(e) => setFormDueDate(e.currentTarget.value)}
                class={fieldClass}
              />
            </div>
          </div>
          <div>
            <label
              for="modal-card-acceptance"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Acceptance criteria
              <span class="font-normal text-[color:var(--color-ink-soft)]">
                {" "}
                (optional)
              </span>
            </label>
            <textarea
              id="modal-card-acceptance"
              rows={3}
              value={formAcceptance()}
              onInput={(e) => setFormAcceptance(e.currentTarget.value)}
              class={`${fieldClass} resize-y`}
              placeholder="Done when..."
            />
          </div>
          <MetadataFieldsEditor
            fields={activeCardFields()}
            values={formMetadata()}
            errors={formMetadataErrors()}
            disabled={!canWriteBoard()}
            idPrefix="modal-card-meta"
            fieldClass={fieldClass}
            onChange={(key, value) => {
              setFormMetadata((prev) => ({ ...prev, [key]: value }));
              setFormMetadataErrors((prev) => {
                const next = { ...prev };
                delete next[key];
                return next;
              });
            }}
          />
          <div>
            <label
              for="modal-card-assignee"
              class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
            >
              Assignee
            </label>
            <select
              id="modal-card-assignee"
              value={formAssigneeKey()}
              onChange={(e) => setFormAssigneeKey(e.currentTarget.value)}
              class={fieldClass}
            >
              <option value="">Unassigned</option>
              <Show when={actors().some((a) => a.actor_type === "user")}>
                <optgroup label="Humans">
                  <For each={actors().filter((a) => a.actor_type === "user")}>
                    {(actor) => (
                      <option
                        value={assigneeKey(actor.actor_type, actor.actor_id)}
                      >
                        {actor.display_name}
                      </option>
                    )}
                  </For>
                </optgroup>
              </Show>
              <Show when={actors().some((a) => a.actor_type === "agent")}>
                <optgroup label="Agents">
                  <For each={actors().filter((a) => a.actor_type === "agent")}>
                    {(actor) => (
                      <option
                        value={assigneeKey(actor.actor_type, actor.actor_id)}
                      >
                        {actor.display_name}
                      </option>
                    )}
                  </For>
                </optgroup>
              </Show>
            </select>
          </div>
          <div>
            <div class="mb-1.5 flex items-center justify-between gap-2">
              <span
                id="modal-card-tags-label"
                class="block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Tags
              </span>
            </div>
            <div
              class="flex flex-wrap gap-2"
              role="group"
              aria-labelledby="modal-card-tags-label"
            >
              <For each={projectTags()}>
                {(tag) => {
                  const selected = () => formTagIds().includes(tag.id);
                  const fg = () => tagForeground(tag.color_hex);
                  return (
                    <div class="inline-flex items-center gap-1">
                      <button
                        type="button"
                        class="tag-pill"
                        data-selected={selected() ? "true" : "false"}
                        style={{
                          "background-color": tag.color_hex,
                          color: fg(),
                          "border-color": tag.color_hex,
                        }}
                        aria-pressed={selected()}
                        onClick={() => toggleFormTag(tag.id)}
                      >
                        {tag.name}
                      </button>
                      <button
                        type="button"
                        class="rounded px-1 text-xs font-medium text-[color:var(--color-ink-soft)] hover:text-[color:var(--color-danger)]"
                        aria-label={`Delete tag ${tag.name}`}
                        disabled={tagBusy()}
                        onClick={() => void onDeleteTag(tag.id)}
                      >
                        ×
                      </button>
                    </div>
                  );
                }}
              </For>
              <Show when={projectTags().length === 0}>
                <span class="text-sm text-[color:var(--color-ink-soft)]">
                  No project tags yet.
                </span>
              </Show>
            </div>
            <div class="mt-3 flex flex-wrap items-end gap-2">
              <div class="min-w-[8rem] flex-1">
                <label
                  for="modal-new-tag-name"
                  class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                >
                  + New tag
                </label>
                <input
                  id="modal-new-tag-name"
                  type="text"
                  autocomplete="off"
                  value={newTagName()}
                  onInput={(e) => setNewTagName(e.currentTarget.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      void onCreateTagInline(e);
                    }
                  }}
                  class={fieldClass}
                  placeholder="Name"
                />
              </div>
              <div>
                <span
                  id="modal-new-tag-color-label"
                  class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                >
                  Color
                </span>
                <div
                  class="flex flex-wrap gap-1.5"
                  role="radiogroup"
                  aria-labelledby="modal-new-tag-color-label"
                >
                  <For each={TAG_COLOR_PRESETS}>
                    {(color) => (
                      <button
                        type="button"
                        class="tag-swatch"
                        style={{ "background-color": color }}
                        aria-label={`Tag color ${color}`}
                        aria-checked={newTagColor() === color}
                        role="radio"
                        data-selected={newTagColor() === color ? "true" : "false"}
                        onClick={() => setNewTagColor(color)}
                      />
                    )}
                  </For>
                </div>
              </div>
              <button
                type="button"
                class="rounded-md bg-[color:var(--color-accent)] px-3 py-2 text-sm font-semibold text-white disabled:opacity-60"
                disabled={tagBusy() || !newTagName().trim()}
                onClick={(e) => void onCreateTagInline(e)}
              >
                Add
              </button>
            </div>
          </div>
          <div class="rounded-lg border border-[color:var(--color-border)] px-3 py-3">
            <label class="flex items-center gap-2 text-sm font-medium text-[color:var(--color-ink)]">
              <input
                id="modal-card-blocked"
                type="checkbox"
                checked={formBlocked()}
                onChange={(e) => setFormBlocked(e.currentTarget.checked)}
              />
              Blocked
            </label>
            <Show when={formBlocked()}>
              <label
                for="modal-card-blocker-reason"
                class="mb-1.5 mt-3 block text-sm font-medium text-[color:var(--color-ink-soft)]"
              >
                Blocker reason
              </label>
              <textarea
                id="modal-card-blocker-reason"
                rows={2}
                value={formBlockerReason()}
                onInput={(e) => setFormBlockerReason(e.currentTarget.value)}
                class={`${fieldClass} resize-y`}
                placeholder="Waiting on..."
              />
            </Show>
          </div>
          <Show when={modalMode() === "edit" && editingCard()}>
            {(card) => {
              const active = () => cardHasActiveLease(card(), leaseNow());
              const remaining = () =>
                formatLeaseRemaining(card().lease_expires_at, leaseNow());
              return (
                <section
                  class="lease-panel"
                  aria-labelledby="modal-lease-heading"
                >
                  <div class="mb-2 flex flex-wrap items-center justify-between gap-2">
                    <h3
                      id="modal-lease-heading"
                      class="m-0 text-sm font-semibold text-[color:var(--color-ink)]"
                    >
                      Lease
                    </h3>
                    <Show when={active()}>
                      <span class="card-pill" data-tone="claimed">
                        Active
                        <Show when={remaining()}>
                          {(rem) => <> · {rem()}</>}
                        </Show>
                      </span>
                    </Show>
                  </div>
                  <Show
                    when={active()}
                    fallback={
                      <p class="m-0 text-sm text-[color:var(--color-ink-soft)]">
                        Unclaimed — available for an agent or teammate to lease.
                      </p>
                    }
                  >
                    <p class="m-0 text-sm text-[color:var(--color-ink)]">
                      Held by{" "}
                      <strong>{card().claimed_by_label || "unknown"}</strong>
                      <Show when={card().lease_expires_at}>
                        {" "}
                        until{" "}
                        <time datetime={card().lease_expires_at || undefined}>
                          {card().lease_expires_at}
                        </time>
                      </Show>
                    </p>
                  </Show>
                  <div class="mt-3 flex flex-wrap gap-2">
                    <Show when={canClaimLease(card())}>
                      <button
                        type="button"
                        class={primaryBtnClass}
                        disabled={claimBusy()}
                        onClick={() => void onClaimEditingCard()}
                      >
                        {claimBusy() ? "Claiming…" : "Claim"}
                      </button>
                    </Show>
                    <Show when={canReleaseLease(card())}>
                      <button
                        type="button"
                        class="rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2 text-sm font-semibold text-[color:var(--color-ink)] disabled:opacity-60"
                        disabled={claimBusy()}
                        onClick={() => void onReleaseEditingCard()}
                      >
                        {claimBusy() ? "Releasing…" : "Release lease"}
                      </button>
                    </Show>
                  </div>
                </section>
              );
            }}
          </Show>
          <Show when={modalMode() === "edit" && editingCard()}>
            <section
              class="rounded-lg border border-[color:var(--color-border)] px-3 py-3"
              aria-labelledby="modal-subtasks-heading"
            >
              <div class="mb-2 flex items-center justify-between gap-2">
                <h3
                  id="modal-subtasks-heading"
                  class="m-0 text-sm font-semibold text-[color:var(--color-ink)]"
                >
                  Subtasks
                </h3>
                <span
                  class="subtask-progress-badge"
                  aria-label={`${cardSubtasks().filter((s) => s.is_done).length} of ${cardSubtasks().length} subtasks done`}
                >
                  {cardSubtasks().filter((s) => s.is_done).length}/
                  {cardSubtasks().length}
                </span>
              </div>
              <Show when={subtasksLoading()}>
                <p class="m-0 text-sm text-[color:var(--color-ink-soft)]">
                  Loading subtasks…
                </p>
              </Show>
              <ul class="m-0 mb-3 flex list-none flex-col gap-2 p-0">
                <For each={cardSubtasks()}>
                  {(subtask) => (
                    <li class="flex items-start gap-2">
                      <label class="flex min-w-0 flex-1 items-start gap-2 text-sm text-[color:var(--color-ink)]">
                        <input
                          type="checkbox"
                          class="mt-0.5"
                          checked={subtask.is_done}
                          disabled={subtaskBusy()}
                          onChange={() => void onToggleSubtask(subtask)}
                        />
                        <span
                          class={
                            subtask.is_done
                              ? "line-through text-[color:var(--color-ink-soft)]"
                              : ""
                          }
                        >
                          {subtask.title}
                        </span>
                      </label>
                      <button
                        type="button"
                        class="rounded px-1 text-xs font-medium text-[color:var(--color-ink-soft)] hover:text-[color:var(--color-danger)]"
                        aria-label={`Delete subtask ${subtask.title}`}
                        disabled={subtaskBusy()}
                        onClick={() => void onDeleteSubtask(subtask.id)}
                      >
                        ×
                      </button>
                    </li>
                  )}
                </For>
              </ul>
              <div class="flex flex-wrap items-end gap-2">
                <div class="min-w-[10rem] flex-1">
                  <label
                    for="modal-new-subtask"
                    class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                  >
                    Add subtask
                  </label>
                  <input
                    id="modal-new-subtask"
                    type="text"
                    autocomplete="off"
                    value={newSubtaskTitle()}
                    onInput={(e) => setNewSubtaskTitle(e.currentTarget.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void onAddSubtask(e);
                      }
                    }}
                    class={fieldClass}
                    placeholder="Checklist item"
                  />
                </div>
                <button
                  type="button"
                  class="rounded-md bg-[color:var(--color-accent)] px-3 py-2 text-sm font-semibold text-white disabled:opacity-60"
                  disabled={subtaskBusy() || !newSubtaskTitle().trim()}
                  onClick={(e) => void onAddSubtask(e)}
                >
                  Add
                </button>
              </div>
            </section>
            <section
              class="rounded-lg border border-[color:var(--color-border)] px-3 py-3"
              aria-labelledby="modal-comments-heading"
            >
              <h3
                id="modal-comments-heading"
                class="m-0 mb-2 text-sm font-semibold text-[color:var(--color-ink)]"
              >
                Comments
              </h3>
              <Show when={commentsLoading()}>
                <p class="m-0 text-sm text-[color:var(--color-ink-soft)]">
                  Loading comments…
                </p>
              </Show>
              <ul class="m-0 mb-3 flex list-none flex-col gap-3 p-0">
                <Show
                  when={!commentsLoading() && cardComments().length === 0}
                >
                  <li class="text-sm text-[color:var(--color-ink-soft)]">
                    No comments yet.
                  </li>
                </Show>
                <For each={cardComments()}>
                  {(comment) => {
                    const isAgent = () => comment.author_type === "agent";
                    const when = () => formatDateTime(comment.created_at);
                    return (
                      <li class="rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-mist)] px-2.5 py-2">
                        <div class="mb-1 flex flex-wrap items-center gap-2">
                          <span
                            class="assignee-chip"
                            data-actor={isAgent() ? "agent" : "user"}
                          >
                            <span class="assignee-avatar" aria-hidden="true">
                              {assigneeInitials(comment.author_name)}
                            </span>
                            <span class="assignee-name">
                              {comment.author_name || "Unknown"}
                            </span>
                            <Show when={isAgent()}>
                              <span class="assignee-badge">Agent</span>
                            </Show>
                          </span>
                          <Show when={when()}>
                            <time
                              class="text-xs text-[color:var(--color-ink-soft)]"
                              datetime={comment.created_at}
                            >
                              {when()}
                            </time>
                          </Show>
                          <button
                            type="button"
                            class="ml-auto rounded px-1 text-xs font-medium text-[color:var(--color-ink-soft)] hover:text-[color:var(--color-danger)]"
                            aria-label="Delete comment"
                            disabled={commentBusy()}
                            onClick={() => void onDeleteComment(comment.id)}
                          >
                            Delete
                          </button>
                        </div>
                        <p class="m-0 whitespace-pre-wrap break-words text-sm text-[color:var(--color-ink)]">
                          {comment.body}
                        </p>
                      </li>
                    );
                  }}
                </For>
              </ul>
              <div>
                <label
                  for="modal-new-comment"
                  class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                >
                  Add comment
                </label>
                <textarea
                  id="modal-new-comment"
                  rows={2}
                  value={newCommentBody()}
                  onInput={(e) => setNewCommentBody(e.currentTarget.value)}
                  class={`${fieldClass} resize-y`}
                  placeholder="Write a note…"
                />
                <button
                  type="button"
                  class="mt-2 rounded-md bg-[color:var(--color-accent)] px-3 py-2 text-sm font-semibold text-white disabled:opacity-60"
                  disabled={commentBusy() || !newCommentBody().trim()}
                  onClick={(e) => void onAddComment(e)}
                >
                  Post comment
                </button>
              </div>
            </section>
            <section
              class="rounded-lg border border-[color:var(--color-border)] px-3 py-3"
              aria-labelledby="modal-deps-heading"
            >
              <h3
                id="modal-deps-heading"
                class="m-0 mb-2 text-sm font-semibold text-[color:var(--color-ink)]"
              >
                Dependencies
              </h3>
              <Show when={depsLoading()}>
                <p class="m-0 text-sm text-[color:var(--color-ink-soft)]">
                  Loading dependencies…
                </p>
              </Show>
              <ul class="m-0 mb-3 flex list-none flex-col gap-2 p-0">
                <Show
                  when={!depsLoading() && cardDependencies().length === 0}
                >
                  <li class="text-sm text-[color:var(--color-ink-soft)]">
                    No linked cards yet.
                  </li>
                </Show>
                <For each={cardDependencies()}>
                  {(dep) => (
                    <li class="flex items-start justify-between gap-2 text-sm">
                      <div class="min-w-0">
                        <span class="font-semibold text-[color:var(--color-ink)]">
                          {dependencyLabel(dep.relation_type, dep.direction)}
                        </span>
                        <span class="text-[color:var(--color-ink-soft)]">
                          {" "}
                          ·{" "}
                        </span>
                        <Show when={dep.peer_display_key}>
                          <span class="card-key">{dep.peer_display_key}</span>
                          <span class="text-[color:var(--color-ink-soft)]">
                            {" "}
                          </span>
                        </Show>
                        <span class="text-[color:var(--color-ink)]">
                          {dep.peer_title || `Card ${dep.peer_card_id}`}
                        </span>
                      </div>
                      <button
                        type="button"
                        class="rounded px-1 text-xs font-medium text-[color:var(--color-ink-soft)] hover:text-[color:var(--color-danger)]"
                        aria-label={`Remove dependency on ${dep.peer_title || dep.peer_card_id}`}
                        disabled={depBusy()}
                        onClick={() => void onDeleteDependency(dep)}
                      >
                        ×
                      </button>
                    </li>
                  )}
                </For>
              </ul>
              <div class="flex flex-wrap items-end gap-2">
                <div>
                  <label
                    for="modal-dep-relation"
                    class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                  >
                    Relation
                  </label>
                  <select
                    id="modal-dep-relation"
                    class={fieldClass}
                    value={depRelation()}
                    onChange={(e) =>
                      setDepRelation(
                        e.currentTarget.value as DependencyRelation,
                      )
                    }
                  >
                    <For each={DEPENDENCY_RELATION_OPTIONS}>
                      {(opt) => <option value={opt.id}>{opt.label}</option>}
                    </For>
                  </select>
                </div>
                <div class="min-w-[12rem] flex-1">
                  <label
                    for="modal-dep-peer"
                    class="mb-1 block text-xs font-medium text-[color:var(--color-ink-soft)]"
                  >
                    Linked card
                  </label>
                  <select
                    id="modal-dep-peer"
                    class={fieldClass}
                    value={depPeerId()}
                    onChange={(e) => setDepPeerId(e.currentTarget.value)}
                  >
                    <option value="">Select a card…</option>
                    <For
                      each={cards().filter(
                        (c) => c.id !== editingCard()?.id,
                      )}
                    >
                      {(peer) => (
                        <option value={String(peer.id)}>
                          {(peer.display_key
                            ? `${peer.display_key} — `
                            : "") + peer.title}
                        </option>
                      )}
                    </For>
                  </select>
                </div>
                <button
                  type="button"
                  class="rounded-md bg-[color:var(--color-accent)] px-3 py-2 text-sm font-semibold text-white disabled:opacity-60"
                  disabled={depBusy() || !depPeerId()}
                  onClick={(e) => void onAddDependency(e)}
                >
                  Link
                </button>
              </div>
            </section>
          </Show>
          <Show when={modalMode() === "edit" && editingCard()}>
            {(card) => (
              <div class="rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-mist)] px-3 py-3">
                <h3 class="m-0 mb-2 text-sm font-semibold text-[color:var(--color-ink)]">
                  Flow
                </h3>
                <dl class="m-0 grid gap-1.5 text-sm text-[color:var(--color-ink-soft)]">
                  <Show when={card().display_key}>
                    <div class="flex justify-between gap-3">
                      <dt>Key</dt>
                      <dd class="m-0 text-[color:var(--color-ink)]">
                        {card().display_key}
                      </dd>
                    </div>
                  </Show>
                  <Show when={formatDateTime(card().created_at)}>
                    <div class="flex justify-between gap-3">
                      <dt>Created</dt>
                      <dd class="m-0 text-[color:var(--color-ink)]">
                        {formatDateTime(card().created_at)}
                      </dd>
                    </div>
                  </Show>
                  <Show when={formatDateTime(card().entered_column_at)}>
                    <div class="flex justify-between gap-3">
                      <dt>Entered column</dt>
                      <dd class="m-0 text-[color:var(--color-ink)]">
                        {formatDateTime(card().entered_column_at)}
                      </dd>
                    </div>
                  </Show>
                  <Show when={formatDateTime(card().started_at)}>
                    <div class="flex justify-between gap-3">
                      <dt>Started</dt>
                      <dd class="m-0 text-[color:var(--color-ink)]">
                        {formatDateTime(card().started_at)}
                      </dd>
                    </div>
                  </Show>
                  <Show when={formatDateTime(card().completed_at)}>
                    <div class="flex justify-between gap-3">
                      <dt>Completed</dt>
                      <dd class="m-0 text-[color:var(--color-ink)]">
                        {formatDateTime(card().completed_at)}
                      </dd>
                    </div>
                  </Show>
                  <Show when={formatDateTime(card().updated_at)}>
                    <div class="flex justify-between gap-3">
                      <dt>Updated</dt>
                      <dd class="m-0 text-[color:var(--color-ink)]">
                        {formatDateTime(card().updated_at)}
                      </dd>
                    </div>
                  </Show>
                </dl>
                <h3 class="mb-2 mt-4 text-sm font-semibold text-[color:var(--color-ink)]">
                  Recent transitions
                </h3>
                <Show when={transitionsLoading()}>
                  <p class="m-0 text-sm text-[color:var(--color-ink-soft)]">
                    Loading transitions…
                  </p>
                </Show>
                <Show when={transitionsError()}>
                  <p class="m-0 text-sm text-[color:var(--color-ink-soft)]">
                    {transitionsError()}
                  </p>
                </Show>
                <Show
                  when={
                    !transitionsLoading() &&
                    !transitionsError() &&
                    cardTransitions().length === 0
                  }
                >
                  <p class="m-0 text-sm text-[color:var(--color-ink-soft)]">
                    No transitions yet.
                  </p>
                </Show>
                <ol class="m-0 flex list-none flex-col gap-1.5 p-0">
                  <For each={cardTransitions().slice(0, 8)}>
                    {(row) => {
                      const from =
                        (row.from_column_id &&
                          columnById(row.from_column_id)?.name) ||
                        "Start";
                      const to =
                        columnById(row.to_column_id)?.name || "Column";
                      const when = formatDateTime(row.moved_at);
                      const actor =
                        row.moved_by_type === "agent" ? "Agent" : "User";
                      return (
                        <li class="text-sm text-[color:var(--color-ink-soft)]">
                          <span class="text-[color:var(--color-ink)]">
                            {from} → {to}
                          </span>
                          <Show when={when}>
                            <span> · {when}</span>
                          </Show>
                          <span> · {actor}</span>
                        </li>
                      );
                    }}
                  </For>
                </ol>
              </div>
            )}
          </Show>
          <div class="mt-1 flex flex-wrap items-center justify-between gap-2">
            <Show
              when={modalMode() === "edit" && !confirmDelete() && canWriteBoard()}
            >
              <button
                type="button"
                class="rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-card)] px-3 py-2.5 text-base text-[color:var(--color-danger)] transition hover:bg-[color:var(--color-danger-bg)]"
                onClick={() => setConfirmDelete(true)}
              >
                Delete
              </button>
            </Show>
            <Show when={modalMode() === "edit" && confirmDelete() && canWriteBoard()}>
              <div class="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  class="rounded-lg bg-[color:var(--color-danger)] px-3 py-2.5 text-base font-medium text-white transition hover:opacity-90"
                  onClick={() => void onConfirmDelete()}
                >
                  Confirm delete
                </button>
                <button
                  type="button"
                  class={secondaryBtnClass}
                  onClick={() => setConfirmDelete(false)}
                >
                  Cancel
                </button>
              </div>
            </Show>
            <Show when={!confirmDelete()}>
              <div class="ml-auto flex gap-2">
                <button type="button" class={secondaryBtnClass} onClick={closeModal}>
                  {canWriteBoard() ? "Cancel" : "Close"}
                </button>
                <Show when={canWriteBoard()}>
                  <button type="submit" class={primaryBtnClass}>
                    <Show when={modalMode() === "edit"} fallback="Create card">
                      Save
                    </Show>
                  </button>
                </Show>
              </div>
            </Show>
          </div>
        </form>
      </dialog>
    </div>
  );
}

type ColumnProps = {
  column: BoardColumn;
  cards: Card[];
  dragOver: boolean;
  dropIndex: number | null;
  draggingId: number | null;
  canAdd: boolean;
  canDrag?: boolean;
  onAddCard: () => void;
  onDragOver: (e: DragEvent) => void;
  onDragLeave: (e: DragEvent) => void;
  onDrop: (e: DragEvent) => void;
  onCardDragOver: (card: Card, index: number, e: DragEvent) => void;
  onCardDrop: (e: DragEvent) => void;
  onDragStart: (card: Card, e: DragEvent) => void;
  onDragEnd: () => void;
  onCardClick: (card: Card) => void;
  showOnCardFields: CustomFieldDefinition[];
  onBadgeFilter: (
    fieldKey: string,
    value: string | number | boolean,
  ) => void;
};

function Column(props: ColumnProps) {
  const headingId = () => `column-${props.column.id}-heading`;
  const accent = () => columnAccentSlug(props.column.slug);
  const wipLimit = () =>
    typeof props.column.wip_limit === "number" &&
    Number.isFinite(props.column.wip_limit)
      ? props.column.wip_limit
      : null;
  const overWip = () => {
    const limit = wipLimit();
    return limit != null && props.cards.length > limit;
  };
  const countLabel = () => {
    const limit = wipLimit();
    if (overWip() && limit != null) {
      return `${props.cards.length} / ${limit}`;
    }
    return String(props.cards.length);
  };
  const countAria = () => {
    const limit = wipLimit();
    if (overWip() && limit != null) {
      return `${props.cards.length} cards, over WIP limit of ${limit}`;
    }
    if (limit != null) {
      return `${props.cards.length} cards, WIP limit ${limit}`;
    }
    return `${props.cards.length} cards`;
  };
  const visibleDropIndex = () => {
    if (props.dropIndex == null) return null;
    const moving = props.draggingId;
    const others = props.cards.filter((card) => card.id !== moving);
    return Math.max(0, Math.min(props.dropIndex, others.length));
  };

  return (
    <section
      class={`kanban-column transition ${
        props.dragOver ? "column-drop-active" : ""
      }`}
      data-status={accent()}
      data-slug={props.column.slug}
      onDragEnter={(e) => {
        e.preventDefault();
        props.onDragOver(e);
      }}
      onDragOver={props.onDragOver}
      onDragLeave={props.onDragLeave}
      onDrop={props.onDrop}
      aria-labelledby={headingId()}
    >
      <div class="kanban-column-accent" aria-hidden="true" />
      <div class="flex items-center gap-2 px-3 pb-2 pt-3">
        <h2
          id={headingId()}
          class="m-0 min-w-0 flex-1 truncate text-sm font-semibold tracking-wide text-[color:var(--color-ink)]"
        >
          {props.column.name}
        </h2>
        <span
          class="wip-badge"
          data-over={overWip() ? "true" : "false"}
          aria-label={countAria()}
        >
          {countLabel()}
        </span>
        <button
          type="button"
          class="icon-btn inline-flex h-7 w-7 items-center justify-center rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] text-sm font-semibold text-[color:var(--color-ink)] transition hover:bg-[color:var(--color-mist)] disabled:cursor-not-allowed disabled:opacity-60"
          onClick={() => props.onAddCard()}
          disabled={!props.canAdd}
          aria-label={`Add card to ${props.column.name}`}
          aria-haspopup="dialog"
          title={`Add card to ${props.column.name}`}
        >
          <span aria-hidden="true">+</span>
        </button>
      </div>
      <ul class="flex min-h-16 list-none flex-col gap-2 px-3 pb-2" role="list">
        <Show
          when={props.cards.length > 0}
          fallback={
            <li class="px-1 py-2 text-sm text-[color:var(--color-ink-soft)]">
              No cards yet.
            </li>
          }
        >
          <For each={props.cards}>
            {(card, index) => {
              const othersBefore = () =>
                props.cards
                  .slice(0, index())
                  .filter((item) => item.id !== props.draggingId).length;
              const dropHint = () => {
                const target = visibleDropIndex();
                if (target == null || !props.dragOver) return "";
                if (card.id === props.draggingId) return "";
                if (othersBefore() === target) return "before";
                const lastOther =
                  props.cards.filter((item) => item.id !== props.draggingId)
                    .length - 1;
                if (
                  othersBefore() === lastOther &&
                  target === lastOther + 1
                ) {
                  return "after";
                }
                return "";
              };
              return (
                <CardItem
                  card={card}
                  dragging={props.draggingId === card.id}
                  dropHint={dropHint()}
                  canDrag={props.canDrag !== false}
                  showOnCardFields={props.showOnCardFields}
                  onBadgeFilter={props.onBadgeFilter}
                  onDragStart={props.onDragStart}
                  onDragEnd={props.onDragEnd}
                  onDragOver={(e) => props.onCardDragOver(card, index(), e)}
                  onDrop={props.onCardDrop}
                  onClick={props.onCardClick}
                />
              );
            }}
          </For>
        </Show>
      </ul>
      <div class="mt-auto border-t border-[color:var(--color-border)] px-3 py-2">
        <button
          type="button"
          class="w-full rounded-md px-2 py-1.5 text-left text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)] disabled:cursor-not-allowed disabled:opacity-60"
          onClick={() => props.onAddCard()}
          disabled={!props.canAdd}
          aria-label={`Add card to ${props.column.name}`}
          aria-haspopup="dialog"
        >
          + Add card
        </button>
      </div>
    </section>
  );
}

type CardItemProps = {
  card: Card;
  dragging: boolean;
  dropHint: string;
  canDrag?: boolean;
  showOnCardFields: CustomFieldDefinition[];
  onBadgeFilter: (
    fieldKey: string,
    value: string | number | boolean,
  ) => void;
  onDragStart: (card: Card, e: DragEvent) => void;
  onDragEnd: () => void;
  onDragOver: (e: DragEvent) => void;
  onDrop: (e: DragEvent) => void;
  onClick: (card: Card) => void;
};

function CardItem(props: CardItemProps) {
  const canDrag = () => props.canDrag !== false;
  const description = () => (props.card.description || "").trim();
  const aging = () => formatAging(props.card.entered_column_at);
  const due = () => formatDueDate(props.card.due_date);
  const estimate = () => {
    const value = props.card.estimate as number | string | null | undefined;
    if (value == null || value === "") return "";
    return String(value);
  };
  const workType = () => workTypeLabel(props.card.work_type);
  const expedite = () => props.card.class_of_service === "expedite";
  const blocked = () => Boolean(props.card.is_blocked);
  const tags = () => props.card.tags ?? [];
  const assigneeName = () => (props.card.assignee_name || "").trim();
  const assigneeIsAgent = () => props.card.assignee_type === "agent";
  const subtaskTotal = () => {
    const total = props.card.subtask_total_count;
    return typeof total === "number" && Number.isFinite(total) ? total : 0;
  };
  const subtaskDone = () => {
    const done = props.card.subtask_done_count;
    return typeof done === "number" && Number.isFinite(done) ? done : 0;
  };
  const hintClass = () => {
    if (props.dropHint === "before") return "card-drop-before";
    if (props.dropHint === "after") return "card-drop-after";
    return "";
  };

  return (
    <li
      class={`card-enter list-none ${hintClass()}`}
      data-card-id={props.card.id}
      onDragOver={props.onDragOver}
      onDrop={props.onDrop}
    >
      <button
        type="button"
        class={`kanban-card w-full px-3 py-2.5 text-left ${
          props.dragging ? "" : canDrag() ? "cursor-grab" : "cursor-pointer"
        }`}
        draggable={canDrag()}
        data-id={props.card.id}
        data-status={
          typeof props.card.status === "string" ? props.card.status : "todo"
        }
        data-dragging={props.dragging ? "true" : "false"}
        aria-label={`${canDrag() ? "Edit" : "View"} card: ${props.card.title}`}
        onDragStart={(e) => props.onDragStart(props.card, e)}
        onDragEnd={() => props.onDragEnd()}
        onClick={() => props.onClick(props.card)}
      >
        <span class="card-meta-row">
          <Show when={props.card.display_key}>
            <span class="card-key">{props.card.display_key}</span>
          </Show>
          <Show when={workType()}>
            <span class="card-pill">{workType()}</span>
          </Show>
          <Show when={blocked()}>
            <span class="card-pill" data-tone="blocked">
              Blocked
            </span>
          </Show>
          <Show when={expedite()}>
            <span class="card-pill" data-tone="expedite">
              Expedite
            </span>
          </Show>
          <Show when={cardHasActiveLease(props.card)}>
            <span
              class="card-pill"
              data-tone="claimed"
              title={`Claimed by ${props.card.claimed_by_label || "unknown"} until ${props.card.lease_expires_at || "?"}`}
            >
              Claimed: {props.card.claimed_by_label || "Agent"}
              <Show when={formatLeaseRemaining(props.card.lease_expires_at)}>
                {(rem) => <> · {rem()}</>}
              </Show>
            </span>
          </Show>
          <Show when={subtaskTotal() > 0}>
            <span
              class="subtask-progress-badge"
              aria-label={`${subtaskDone()} of ${subtaskTotal()} subtasks done`}
            >
              {subtaskDone()}/{subtaskTotal()}
            </span>
          </Show>
          <For each={tags()}>
            {(tag) => (
              <span
                class="tag-pill"
                style={{
                  "background-color": tag.color_hex,
                  color: tagForeground(tag.color_hex),
                  "border-color": tag.color_hex,
                }}
              >
                {tag.name}
              </span>
            )}
          </For>
        </span>
        <CardMetadataBadges
          fields={props.showOnCardFields}
          metadata={props.card.metadata}
          onBadgeFilter={props.onBadgeFilter}
        />
        <span class="block break-words font-medium text-[color:var(--color-ink)]">
          {props.card.title}
        </span>
        <Show when={description()}>
          <span class="mt-1 block line-clamp-2 break-words text-sm leading-snug text-[color:var(--color-ink-soft)]">
            {description()}
          </span>
        </Show>
        <Show when={assigneeName() || due() || estimate() || aging()}>
          <span class="card-footer">
            <Show when={assigneeName()}>
              <span
                class="assignee-chip"
                data-actor={assigneeIsAgent() ? "agent" : "user"}
                title={
                  assigneeIsAgent()
                    ? `Agent: ${assigneeName()}`
                    : assigneeName()
                }
              >
                <span class="assignee-avatar" aria-hidden="true">
                  {assigneeInitials(assigneeName())}
                </span>
                <span class="assignee-name">{assigneeName()}</span>
                <Show when={assigneeIsAgent()}>
                  <span class="assignee-badge">Agent</span>
                </Show>
              </span>
            </Show>
            <Show when={due()}>
              <span>Due {due()}</span>
            </Show>
            <Show when={estimate()}>
              <span>Est. {estimate()}</span>
            </Show>
            <Show when={aging()}>
              <span>{aging()}</span>
            </Show>
          </span>
        </Show>
      </button>
    </li>
  );
}
