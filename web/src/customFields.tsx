import { For, Show, createMemo, type JSX } from "solid-js";
import type { CustomFieldDefinition, CustomFieldType, FieldMetadata } from "./types";

export const FIELD_TYPE_OPTIONS: { id: CustomFieldType; label: string }[] = [
  { id: "text", label: "Text" },
  { id: "url", label: "URL" },
  { id: "number", label: "Number" },
  { id: "boolean", label: "Boolean" },
  { id: "select", label: "Select" },
];

export function slugifyKey(label: string): string {
  let out = "";
  let lastUs = false;
  for (const ch of label) {
    if (/[A-Za-z0-9]/.test(ch)) {
      out += ch.toLowerCase();
      lastUs = false;
    } else if (out && !lastUs) {
      out += "_";
      lastUs = true;
    }
  }
  while (out.endsWith("_")) out = out.slice(0, -1);
  const trimmed = out.replace(/^[^a-z]+/, "");
  return trimmed || "field";
}

export function isValidFieldKey(key: string): boolean {
  return /^[a-z][a-z0-9_]*$/.test(key) && key.length <= 64;
}

export function emptyMetadata(): FieldMetadata {
  return {};
}

export function metadataFromCard(
  metadata: FieldMetadata | undefined | null,
): FieldMetadata {
  if (!metadata || typeof metadata !== "object" || Array.isArray(metadata)) {
    return {};
  }
  return { ...metadata };
}

export function metadataValueToForm(
  def: CustomFieldDefinition,
  metadata: FieldMetadata,
): string | boolean {
  const raw = metadata[def.key];
  if (def.field_type === "boolean") {
    return raw === true;
  }
  if (raw == null) return "";
  if (typeof raw === "boolean") return raw ? "true" : "false";
  return String(raw);
}

export function formValueToMetadata(
  def: CustomFieldDefinition,
  value: string | boolean,
): string | number | boolean | null {
  if (def.field_type === "boolean") {
    return Boolean(value);
  }
  const text = typeof value === "string" ? value.trim() : "";
  if (!text) return null;
  if (def.field_type === "number") {
    const n = Number(text);
    return Number.isFinite(n) ? n : text;
  }
  return text;
}

export function buildMetadataPayload(
  defs: CustomFieldDefinition[],
  values: Record<string, string | boolean>,
): FieldMetadata {
  const out: FieldMetadata = {};
  for (const def of defs) {
    const converted = formValueToMetadata(
      def,
      values[def.key] ?? (def.field_type === "boolean" ? false : ""),
    );
    if (converted == null) continue;
    out[def.key] = converted;
  }
  return out;
}

export function validateMetadataLocal(
  defs: CustomFieldDefinition[],
  values: Record<string, string | boolean>,
): Record<string, string> {
  const errors: Record<string, string> = {};
  for (const def of defs) {
    const raw = values[def.key];
    if (def.field_type === "boolean") {
      if (def.required && typeof raw !== "boolean") {
        errors[def.key] = `${def.label} is required.`;
      }
      continue;
    }
    const text = typeof raw === "string" ? raw.trim() : "";
    if (!text) {
      if (def.required) errors[def.key] = `${def.label} is required.`;
      continue;
    }
    if (def.field_type === "url") {
      if (!/^https?:\/\//i.test(text)) {
        errors[def.key] = "URL must start with http:// or https://";
      }
    } else if (def.field_type === "number") {
      if (!Number.isFinite(Number(text))) {
        errors[def.key] = "Must be a number.";
      }
    } else if (def.field_type === "select") {
      if (!def.options.includes(text)) {
        errors[def.key] = "Choose a valid option.";
      }
    }
  }
  return errors;
}

export function formatMetadataBadge(
  def: CustomFieldDefinition,
  value: unknown,
): string | null {
  if (value == null) return null;
  if (def.field_type === "boolean") {
    return value === true ? def.label : null;
  }
  if (typeof value === "string" && !value.trim()) return null;
  if (typeof value === "boolean") return value ? def.label : null;
  const display = String(value);
  if (!display.trim()) return null;
  return `${def.label}: ${display}`;
}

type MetadataFieldsEditorProps = {
  fields: CustomFieldDefinition[];
  values: Record<string, string | boolean>;
  errors?: Record<string, string>;
  disabled?: boolean;
  idPrefix: string;
  onChange: (key: string, value: string | boolean) => void;
  fieldClass: string;
};

export function MetadataFieldsEditor(props: MetadataFieldsEditorProps): JSX.Element {
  return (
    <Show when={props.fields.length > 0}>
      <fieldset class="custom-fields-fieldset m-0 min-w-0 border-0 p-0">
        <legend class="mb-2 text-sm font-semibold text-[color:var(--color-ink)]">
          Custom fields
        </legend>
        <div class="flex flex-col gap-3">
          <For each={props.fields}>
            {(def) => {
              const inputId = () => `${props.idPrefix}-${def.key}`;
              const err = () => props.errors?.[def.key] ?? "";
              return (
                <div>
                  <label
                    for={inputId()}
                    class="mb-1.5 block text-sm font-medium text-[color:var(--color-ink-soft)]"
                  >
                    {def.label}
                    <Show when={def.required}>
                      <span class="text-[color:var(--color-danger)]" aria-hidden="true">
                        {" "}
                        *
                      </span>
                    </Show>
                  </label>
                  <Show when={def.field_type === "boolean"}>
                    <label class="inline-flex items-center gap-2 text-sm text-[color:var(--color-ink)]">
                      <input
                        id={inputId()}
                        type="checkbox"
                        class="h-4 w-4 accent-[color:var(--color-accent)]"
                        checked={Boolean(props.values[def.key])}
                        disabled={props.disabled}
                        onChange={(e) =>
                          props.onChange(def.key, e.currentTarget.checked)
                        }
                      />
                      Enabled
                    </label>
                  </Show>
                  <Show when={def.field_type === "select"}>
                    <select
                      id={inputId()}
                      class={props.fieldClass}
                      disabled={props.disabled}
                      value={String(props.values[def.key] ?? "")}
                      aria-required={def.required ? "true" : undefined}
                      aria-invalid={err() ? "true" : undefined}
                      onChange={(e) =>
                        props.onChange(def.key, e.currentTarget.value)
                      }
                    >
                      <option value="">Select…</option>
                      <For each={def.options}>
                        {(opt) => <option value={opt}>{opt}</option>}
                      </For>
                    </select>
                  </Show>
                  <Show
                    when={
                      def.field_type === "text" ||
                      def.field_type === "url" ||
                      def.field_type === "number"
                    }
                  >
                    <div class="flex items-center gap-2">
                      <input
                        id={inputId()}
                        type={
                          def.field_type === "number"
                            ? "number"
                            : def.field_type === "url"
                              ? "url"
                              : "text"
                        }
                        class={props.fieldClass}
                        disabled={props.disabled}
                        aria-required={def.required ? "true" : undefined}
                        aria-invalid={err() ? "true" : undefined}
                        value={String(props.values[def.key] ?? "")}
                        placeholder={
                          def.field_type === "url" ? "https://" : undefined
                        }
                        onInput={(e) =>
                          props.onChange(def.key, e.currentTarget.value)
                        }
                      />
                      <Show
                        when={
                          def.field_type === "url" &&
                          String(props.values[def.key] ?? "").trim() &&
                          /^https?:\/\//i.test(String(props.values[def.key]))
                        }
                      >
                        <a
                          href={String(props.values[def.key])}
                          target="_blank"
                          rel="noopener noreferrer"
                          class="shrink-0 text-sm font-medium text-[color:var(--color-accent)] underline-offset-2 hover:underline"
                        >
                          Open
                        </a>
                      </Show>
                    </div>
                  </Show>
                  <Show when={err()}>
                    <p
                      class="mt-1 text-xs text-[color:var(--color-danger)]"
                      role="alert"
                    >
                      {err()}
                    </p>
                  </Show>
                </div>
              );
            }}
          </For>
        </div>
      </fieldset>
    </Show>
  );
}

type CardMetadataBadgesProps = {
  fields: CustomFieldDefinition[];
  metadata: FieldMetadata | undefined;
  /** Click a non-URL badge to toggle `key:value` in the board search. */
  onBadgeFilter?: (fieldKey: string, value: string | number | boolean) => void;
};

export function CardMetadataBadges(props: CardMetadataBadgesProps): JSX.Element {
  const badges = createMemo(() => {
    const out: {
      key: string;
      label: string;
      filterValue?: string | number | boolean;
      href?: string;
      tone?: "check" | "url";
    }[] = [];
    for (const def of props.fields) {
      if (!def.show_on_card || def.archived_at) continue;
      const value = props.metadata?.[def.key];
      if (def.field_type === "boolean") {
        if (value === true) {
          out.push({
            key: def.key,
            label: def.label,
            filterValue: true,
            tone: "check",
          });
        }
        continue;
      }
      if (value == null || (typeof value === "string" && !value.trim())) continue;
      if (def.field_type === "url" && typeof value === "string") {
        const href = /^https?:\/\//i.test(value.trim()) ? value.trim() : undefined;
        out.push({
          key: def.key,
          label: def.label,
          href,
          tone: "url",
        });
        continue;
      }
      const text = formatMetadataBadge(def, value);
      if (text) {
        out.push({
          key: def.key,
          label: text,
          filterValue: value as string | number | boolean,
        });
      }
    }
    return out;
  });

  return (
    <Show when={badges().length > 0}>
      <span class="card-meta-row card-custom-badges">
        <For each={badges()}>
          {(badge) => (
            <Show
              when={badge.href}
              fallback={
                <button
                  type="button"
                  class="card-pill card-pill-filter"
                  data-tone={badge.tone === "check" ? "custom-check" : "custom"}
                  title={`Filter by ${badge.key}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    e.preventDefault();
                    if (
                      badge.filterValue !== undefined &&
                      props.onBadgeFilter
                    ) {
                      props.onBadgeFilter(badge.key, badge.filterValue);
                    }
                  }}
                  onMouseDown={(e) => e.stopPropagation()}
                >
                  <Show when={badge.tone === "check"}>
                    <span aria-hidden="true">✓ </span>
                  </Show>
                  {badge.label}
                </button>
              }
            >
              <a
                class="card-pill card-pill-link"
                data-tone="custom-url"
                href={badge.href}
                target="_blank"
                rel="noopener noreferrer"
                onClick={(e) => e.stopPropagation()}
                onMouseDown={(e) => e.stopPropagation()}
                title={badge.href}
              >
                {badge.label} ↗
              </a>
            </Show>
          )}
        </For>
      </span>
    </Show>
  );
}
