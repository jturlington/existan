import {
  For,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  type JSX,
} from "solid-js";
import type { Card, CardTag, CustomFieldDefinition } from "./types";
import { WORK_TYPE_OPTIONS, workTypeLabel } from "./types";

export type SearchToken =
  | { kind: "text"; raw: string; value: string }
  | { kind: "field"; raw: string; field: string; value: string };

export type TypeaheadSuggestion = {
  id: string;
  /** Text inserted into the query (without surrounding spaces). */
  insert: string;
  /** Primary row label. */
  label: string;
  /** Secondary hint (field type / built-in). */
  hint?: string;
  /** After insert, keep menu open for value picking (field: completions). */
  keepOpen?: boolean;
};

const BUILTIN_FIELDS: {
  key: string;
  label: string;
  hint: string;
}[] = [
  { key: "type", label: "Type", hint: "work type" },
  { key: "tag", label: "Tag", hint: "card tag" },
  { key: "assignee", label: "Assignee", hint: "person or agent" },
  { key: "blocked", label: "Blocked", hint: "true / false" },
];

const TYPE_VALUES = WORK_TYPE_OPTIONS.map((o) => o.id);

function lower(s: string): string {
  return s.toLowerCase();
}

/** Quote a value if it contains whitespace. */
export function quoteSearchValue(value: string): string {
  if (!value) return value;
  if (/[\s"]/.test(value)) {
    return `"${value.replace(/"/g, "")}"`;
  }
  return value;
}

/**
 * Tokenize a Datadog-style query into space-separated AND tokens.
 * Supports `field:value` and `field:"value with spaces"`.
 */
export function tokenizeSearchQuery(query: string): SearchToken[] {
  const tokens: SearchToken[] = [];
  let i = 0;
  const n = query.length;

  while (i < n) {
    while (i < n && /\s/.test(query[i]!)) i += 1;
    if (i >= n) break;

    const start = i;
    let raw = "";
    let inQuote = false;

    while (i < n) {
      const ch = query[i]!;
      if (ch === '"') {
        inQuote = !inQuote;
        raw += ch;
        i += 1;
        continue;
      }
      if (!inQuote && /\s/.test(ch)) break;
      raw += ch;
      i += 1;
    }

    if (!raw) continue;

    const colon = findUnquotedColon(raw);
    if (colon > 0) {
      const field = raw.slice(0, colon).trim();
      let value = raw.slice(colon + 1);
      if (value.startsWith('"') && value.endsWith('"') && value.length >= 2) {
        value = value.slice(1, -1);
      }
      tokens.push({
        kind: "field",
        raw: query.slice(start, i),
        field,
        value,
      });
    } else {
      let value = raw;
      if (value.startsWith('"') && value.endsWith('"') && value.length >= 2) {
        value = value.slice(1, -1);
      }
      tokens.push({ kind: "text", raw: query.slice(start, i), value });
    }
  }

  return tokens;
}

function findUnquotedColon(raw: string): number {
  let inQuote = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!;
    if (ch === '"') inQuote = !inQuote;
    else if (ch === ":" && !inQuote) return i;
  }
  return -1;
}

/** Locate the token under the cursor for typeahead. */
export function activeTokenAtCursor(
  query: string,
  cursor: number,
): { start: number; end: number; text: string } {
  const clamped = Math.max(0, Math.min(cursor, query.length));
  if (!query) return { start: 0, end: 0, text: "" };

  let start = clamped;
  while (start > 0 && !/\s/.test(query[start - 1]!)) start -= 1;
  let end = clamped;
  while (end < query.length && !/\s/.test(query[end]!)) end += 1;

  // If cursor is on whitespace after a token, start a new empty token.
  if (clamped > 0 && /\s/.test(query[clamped - 1]!) && clamped === end) {
    return { start: clamped, end: clamped, text: "" };
  }

  return { start, end, text: query.slice(start, end) };
}

export function replaceActiveToken(
  query: string,
  cursor: number,
  insert: string,
): { query: string; cursor: number } {
  const { start, end } = activeTokenAtCursor(query, cursor);
  const before = query.slice(0, start);
  const after = query.slice(end);
  const needsTrailingSpace =
    !insert.endsWith(":") && after.length > 0 && !/^\s/.test(after);
  const piece = needsTrailingSpace ? `${insert} ` : insert;
  const next = `${before}${piece}${after}`;
  const nextCursor = before.length + piece.length;
  return { query: next, cursor: nextCursor };
}

function resolveCustomField(
  fields: CustomFieldDefinition[],
  name: string,
): CustomFieldDefinition | undefined {
  const q = lower(name);
  return (
    fields.find((f) => lower(f.key) === q) ??
    fields.find((f) => lower(f.label) === q)
  );
}

function workTypeMatches(card: Card, want: string): boolean {
  const q = lower(want.trim());
  if (!q) return true;
  const wt = lower(String(card.work_type ?? ""));
  if (wt === q) return true;
  const label = lower(workTypeLabel(card.work_type));
  return label === q || label.includes(q);
}

function tagMatches(card: Card, want: string): boolean {
  const q = lower(want.trim());
  if (!q) return (card.tags ?? []).length > 0;
  return (card.tags ?? []).some((t) => lower(t.name).includes(q));
}

function assigneeMatches(card: Card, want: string): boolean {
  const q = lower(want.trim());
  const name = (card.assignee_name || "").trim();
  if (!q || q === "unassigned") {
    if (q === "unassigned") return !name && !card.assignee_id;
    return Boolean(name);
  }
  if (!name) return false;
  return lower(name).includes(q);
}

function blockedMatches(card: Card, want: string): boolean {
  const q = lower(want.trim());
  const blocked = Boolean(card.is_blocked);
  if (q === "true" || q === "yes" || q === "1") return blocked;
  if (q === "false" || q === "no" || q === "0") return !blocked;
  if (!q) return blocked;
  return false;
}

function customFieldMatches(
  def: CustomFieldDefinition,
  metadata: Card["metadata"],
  want: string,
): boolean {
  const raw = metadata?.[def.key];
  const q = want.trim();
  if (!q) {
    if (raw == null) return false;
    if (typeof raw === "string" && !raw.trim()) return false;
    return true;
  }
  if (raw == null) return false;

  switch (def.field_type) {
    case "boolean": {
      const b = raw === true;
      const wantBool = ["true", "yes", "1"].includes(lower(q));
      const wantFalse = ["false", "no", "0"].includes(lower(q));
      if (wantBool) return b;
      if (wantFalse) return !b;
      return false;
    }
    case "select":
      return lower(String(raw)) === lower(q);
    case "number": {
      const s = String(raw);
      return s === q || lower(s).includes(lower(q));
    }
    case "text":
    case "url":
    default:
      return lower(String(raw)).includes(lower(q));
  }
}

function freeTextMatches(card: Card, want: string): boolean {
  const q = lower(want.trim());
  if (!q) return true;
  const hay = [
    card.title,
    card.description ?? "",
    card.display_key ?? "",
    ...(card.tags ?? []).map((t) => t.name),
    card.assignee_name ?? "",
    workTypeLabel(card.work_type),
    String(card.work_type ?? ""),
  ]
    .join(" ")
    .toLowerCase();
  if (hay.includes(q)) return true;
  const meta = card.metadata ?? {};
  return Object.values(meta).some((v) => {
    if (v == null) return false;
    return lower(String(v)).includes(q);
  });
}

export type BoardSearchContext = {
  customFields: CustomFieldDefinition[];
};

export function cardMatchesSearchQuery(
  card: Card,
  query: string,
  ctx: BoardSearchContext,
): boolean {
  const tokens = tokenizeSearchQuery(query);
  if (tokens.length === 0) return true;

  for (const token of tokens) {
    if (token.kind === "text") {
      if (!freeTextMatches(card, token.value)) return false;
      continue;
    }
    const fieldName = lower(token.field);
    if (fieldName === "type") {
      if (!workTypeMatches(card, token.value)) return false;
    } else if (fieldName === "tag") {
      if (!tagMatches(card, token.value)) return false;
    } else if (fieldName === "assignee") {
      if (!assigneeMatches(card, token.value)) return false;
    } else if (fieldName === "blocked") {
      if (!blockedMatches(card, token.value)) return false;
    } else {
      const def = resolveCustomField(ctx.customFields, token.field);
      if (!def) return false;
      if (!customFieldMatches(def, card.metadata, token.value)) return false;
    }
  }
  return true;
}

/** Toggle `field:value` in the query (append if missing, remove if present). */
export function toggleFieldValueToken(
  query: string,
  fieldKey: string,
  value: string,
): string {
  const token = `${fieldKey}:${quoteSearchValue(value)}`;
  const tokens = tokenizeSearchQuery(query);
  const matchIdx = tokens.findIndex(
    (t) =>
      t.kind === "field" &&
      lower(t.field) === lower(fieldKey) &&
      lower(t.value) === lower(value),
  );

  if (matchIdx >= 0) {
    // Rebuild without that token by filtering the original string's tokens.
    const kept = tokens.filter((_, i) => i !== matchIdx);
    return kept
      .map((t) =>
        t.kind === "field"
          ? `${t.field}:${quoteSearchValue(t.value)}`
          : /\s/.test(t.value)
            ? quoteSearchValue(t.value)
            : t.value,
      )
      .join(" ")
      .trim();
  }

  const trimmed = query.trim();
  return trimmed ? `${trimmed} ${token}` : token;
}

export type SuggestionContext = {
  customFields: CustomFieldDefinition[];
  projectTags: CardTag[];
  cards: Card[];
};

function distinctCardValues(
  cards: Card[],
  key: string,
  limit = 8,
): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const card of cards) {
    const raw = card.metadata?.[key];
    if (raw == null) continue;
    if (typeof raw === "boolean") continue;
    const s = String(raw).trim();
    if (!s) continue;
    const k = lower(s);
    if (seen.has(k)) continue;
    seen.add(k);
    out.push(s);
    if (out.length >= limit) break;
  }
  return out;
}

function distinctAssignees(cards: Card[], limit = 8): string[] {
  const seen = new Set<string>();
  const out: string[] = ["unassigned"];
  seen.add("unassigned");
  for (const card of cards) {
    const name = (card.assignee_name || "").trim();
    if (!name) continue;
    const k = lower(name);
    if (seen.has(k)) continue;
    seen.add(k);
    out.push(name);
    if (out.length >= limit) break;
  }
  return out;
}

function filterByPrefix(items: string[], prefix: string): string[] {
  const p = lower(prefix);
  if (!p) return items;
  return items.filter((item) => lower(item).startsWith(p) || lower(item).includes(p));
}

/**
 * Whether the active token should drive a typeahead menu.
 * Empty tokens (blank input / after a trailing space) stay closed.
 * Field-name mode needs ≥1 typed character; value mode opens right after `:`.
 */
export function typeaheadTokenEligible(tokenText: string): boolean {
  const colon = findUnquotedColon(tokenText);
  if (colon >= 0) return true;
  return tokenText.length >= 1;
}

export function buildTypeaheadSuggestions(
  tokenText: string,
  ctx: SuggestionContext,
): TypeaheadSuggestion[] {
  const colon = findUnquotedColon(tokenText);
  if (colon < 0) {
    // Field-name suggestions — require at least one typed character.
    const prefix = lower(tokenText);
    if (!prefix) return [];
    const out: TypeaheadSuggestion[] = [];
    for (const b of BUILTIN_FIELDS) {
      if (b.key.startsWith(prefix) || lower(b.label).includes(prefix)) {
        out.push({
          id: `field-${b.key}`,
          insert: `${b.key}:`,
          label: `${b.key}:`,
          hint: b.label,
          keepOpen: true,
        });
      }
    }
    for (const f of ctx.customFields) {
      if (f.archived_at) continue;
      if (
        lower(f.key).startsWith(prefix) ||
        lower(f.label).includes(prefix)
      ) {
        out.push({
          id: `cfield-${f.id}`,
          insert: `${f.key}:`,
          label: `${f.key}:`,
          hint: `${f.label} · ${f.field_type}`,
          keepOpen: true,
        });
      }
    }
    return out.slice(0, 12);
  }

  const fieldRaw = tokenText.slice(0, colon).trim();
  let valuePrefix = tokenText.slice(colon + 1);
  if (valuePrefix.startsWith('"')) {
    valuePrefix = valuePrefix.slice(1);
    if (valuePrefix.endsWith('"')) valuePrefix = valuePrefix.slice(0, -1);
  }
  const fieldName = lower(fieldRaw);

  let values: string[] = [];
  let hintPrefix = fieldRaw;

  if (fieldName === "type") {
    values = filterByPrefix(
      TYPE_VALUES.map((id) => id as string),
      valuePrefix,
    );
    // Also allow matching by label → insert id
    if (valuePrefix) {
      for (const opt of WORK_TYPE_OPTIONS) {
        if (
          lower(opt.label).includes(lower(valuePrefix)) &&
          !values.includes(opt.id)
        ) {
          values.push(opt.id);
        }
      }
    }
  } else if (fieldName === "tag") {
    values = filterByPrefix(
      ctx.projectTags.map((t) => t.name),
      valuePrefix,
    );
  } else if (fieldName === "assignee") {
    values = filterByPrefix(distinctAssignees(ctx.cards), valuePrefix);
  } else if (fieldName === "blocked") {
    values = filterByPrefix(["true", "false"], valuePrefix);
  } else {
    const def = resolveCustomField(ctx.customFields, fieldRaw);
    if (!def) return [];
    hintPrefix = def.key;
    if (def.field_type === "select") {
      values = filterByPrefix(def.options, valuePrefix);
    } else if (def.field_type === "boolean") {
      values = filterByPrefix(["true", "false"], valuePrefix);
    } else {
      values = filterByPrefix(
        distinctCardValues(ctx.cards, def.key),
        valuePrefix,
      );
    }
  }

  return values.slice(0, 10).map((v) => ({
    id: `val-${hintPrefix}-${v}`,
    insert: `${hintPrefix}:${quoteSearchValue(v)}`,
    label: quoteSearchValue(v),
    hint: hintPrefix,
    keepOpen: false,
  }));
}

type BoardSearchBarProps = {
  value: string;
  onChange: (next: string) => void;
  customFields: CustomFieldDefinition[];
  projectTags: CardTag[];
  cards: Card[];
  inputClass: string;
};

export function BoardSearchBar(props: BoardSearchBarProps): JSX.Element {
  const [open, setOpen] = createSignal(false);
  const [highlight, setHighlight] = createSignal(0);
  const [cursor, setCursor] = createSignal(0);
  let inputRef: HTMLInputElement | undefined;
  let rootRef: HTMLDivElement | undefined;

  const active = createMemo(() =>
    activeTokenAtCursor(props.value, cursor()),
  );

  const suggestionCtx = (): SuggestionContext => ({
    customFields: props.customFields,
    projectTags: props.projectTags,
    cards: props.cards,
  });

  const suggestions = createMemo(() => {
    const token = active().text;
    if (!typeaheadTokenEligible(token)) return [] as TypeaheadSuggestion[];
    if (!open()) return [] as TypeaheadSuggestion[];
    return buildTypeaheadSuggestions(token, suggestionCtx());
  });

  function syncOpenForToken(tokenText: string) {
    if (!typeaheadTokenEligible(tokenText)) {
      setOpen(false);
      return;
    }
    const next = buildTypeaheadSuggestions(tokenText, suggestionCtx());
    // Value mode (after `:`) stays open even while filtering; field mode only
    // when at least one match exists.
    const colon = findUnquotedColon(tokenText);
    if (colon >= 0 || next.length > 0) {
      setOpen(true);
      setHighlight(0);
    } else {
      setOpen(false);
    }
  }

  createEffect(() => {
    // Keep highlight in range when suggestions change.
    const len = suggestions().length;
    if (highlight() >= len) setHighlight(Math.max(0, len - 1));
  });

  createEffect(() => {
    if (!open()) return;
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target || rootRef?.contains(target)) return;
      setOpen(false);
    };
    document.addEventListener("pointerdown", onPointer);
    onCleanup(() => document.removeEventListener("pointerdown", onPointer));
  });

  function applySuggestion(s: TypeaheadSuggestion) {
    const result = replaceActiveToken(props.value, cursor(), s.insert);
    props.onChange(result.query);
    setCursor(result.cursor);
    queueMicrotask(() => {
      if (!inputRef) return;
      inputRef.focus();
      inputRef.setSelectionRange(result.cursor, result.cursor);
    });
    if (s.keepOpen) {
      // Field selected → immediately show value suggestions after `:`.
      setOpen(true);
      setHighlight(0);
    } else {
      setOpen(false);
    }
  }

  function onKeyDown(e: KeyboardEvent) {
    const list = suggestions();
    if (e.key === "Escape") {
      if (open()) {
        e.preventDefault();
        setOpen(false);
      }
      return;
    }
    if (e.key === "ArrowDown") {
      if (list.length === 0) return;
      e.preventDefault();
      setOpen(true);
      setHighlight((h) => (h + 1) % list.length);
      return;
    }
    if (e.key === "ArrowUp") {
      if (list.length === 0) return;
      e.preventDefault();
      setOpen(true);
      setHighlight((h) => (h - 1 + list.length) % list.length);
      return;
    }
    if (e.key === "Enter" || e.key === "Tab") {
      if (!open() || list.length === 0) return;
      const pick = list[highlight()];
      if (!pick) return;
      e.preventDefault();
      applySuggestion(pick);
      return;
    }
  }

  const hasValue = () => props.value.trim().length > 0;

  return (
    <div ref={rootRef} class="board-search relative min-w-0 flex-1">
      <label for="board-search" class="sr-only">
        Search board
      </label>
      <div class="board-search-input-wrap relative flex items-center">
        <input
          ref={inputRef}
          id="board-search"
          type="text"
          role="combobox"
          aria-autocomplete="list"
          aria-expanded={open() && suggestions().length > 0 ? "true" : "false"}
          aria-controls="board-search-typeahead"
          aria-activedescendant={
            open() && suggestions()[highlight()]
              ? `board-search-opt-${highlight()}`
              : undefined
          }
          class={`${props.inputClass} board-search-input pr-9`}
          placeholder='Search… e.g. environment:Prod type:feature'
          value={props.value}
          onFocus={() => {
            // Focus alone never opens the menu — wait for typed input / `:`.
            setCursor(inputRef?.selectionStart ?? props.value.length);
          }}
          onClick={() => {
            setCursor(inputRef?.selectionStart ?? props.value.length);
          }}
          onInput={(e) => {
            const el = e.currentTarget;
            const nextValue = el.value;
            const nextCursor = el.selectionStart ?? nextValue.length;
            props.onChange(nextValue);
            setCursor(nextCursor);
            const token = activeTokenAtCursor(nextValue, nextCursor).text;
            syncOpenForToken(token);
          }}
          onKeyUp={() => {
            setCursor(inputRef?.selectionStart ?? props.value.length);
          }}
          onKeyDown={onKeyDown}
        />
        <Show when={hasValue()}>
          <button
            type="button"
            class="board-search-clear absolute right-1.5 top-1/2 -translate-y-1/2 inline-flex h-7 w-7 items-center justify-center rounded-md text-sm font-semibold text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)] hover:text-[color:var(--color-ink)]"
            aria-label="Clear search"
            title="Clear search"
            onClick={() => {
              props.onChange("");
              setOpen(false);
              queueMicrotask(() => inputRef?.focus());
            }}
          >
            ×
          </button>
        </Show>
      </div>
      <Show when={open() && suggestions().length > 0}>
        <ul
          id="board-search-typeahead"
          class="board-search-typeahead absolute left-0 right-0 z-40 mt-1 max-h-64 overflow-auto rounded-md border border-[color:var(--color-border)] bg-[color:var(--color-card)] py-1"
          role="listbox"
          aria-label="Search suggestions"
        >
          <For each={suggestions()}>
            {(s, index) => (
              <li
                id={`board-search-opt-${index()}`}
                role="option"
                aria-selected={highlight() === index() ? "true" : "false"}
                class="board-search-option flex cursor-pointer items-baseline justify-between gap-3 px-3 py-1.5 text-sm"
                data-active={highlight() === index() ? "true" : "false"}
                onMouseEnter={() => setHighlight(index())}
                onMouseDown={(e) => {
                  e.preventDefault();
                  applySuggestion(s);
                }}
              >
                <span class="font-medium text-[color:var(--color-ink)]">
                  {s.label}
                </span>
                <Show when={s.hint}>
                  <span class="shrink-0 text-xs text-[color:var(--color-ink-soft)]">
                    {s.hint}
                  </span>
                </Show>
              </li>
            )}
          </For>
        </ul>
      </Show>
    </div>
  );
}

/** Exported for badge click helpers. */
export function formatFieldValueToken(
  fieldKey: string,
  value: string | number | boolean,
): string {
  return `${fieldKey}:${quoteSearchValue(String(value))}`;
}
