import { For, Show, type JSX } from "solid-js";
import type { PluginInfo, PluginsStatus } from "./types";

type Props = {
  status: PluginsStatus | null;
  loading: boolean;
  reloading: boolean;
  error: string;
  info: string;
  isAdmin: boolean;
  primaryBtnClass: string;
  secondaryBtnClass: string;
  onReload: () => void;
  onClose: () => void;
};

function pluginHasIssues(p: PluginInfo): boolean {
  return (
    p.status === "error" ||
    Boolean(p.load_error) ||
    (Array.isArray(p.recent_errors) && p.recent_errors.length > 0)
  );
}

function formatTimestamp(ts: string): string {
  const d = Date.parse(ts);
  if (Number.isNaN(d)) return ts;
  try {
    return new Date(d).toLocaleString();
  } catch {
    return ts;
  }
}

export function PluginsModalBody(props: Props): JSX.Element {
  const plugins = () => props.status?.plugins ?? [];
  const loadedCount = () =>
    plugins().filter((p) => p.status === "loaded").length;
  const errorCount = () => plugins().filter((p) => pluginHasIssues(p)).length;

  return (
    <>
      <div class="mb-4 flex items-start justify-between gap-3">
        <h2
          id="plugins-modal-title"
          class="font-display text-xl font-semibold text-[color:var(--color-ink)]"
        >
          Plugins
        </h2>
        <button
          type="button"
          class="rounded-md px-2 py-1 text-sm font-medium text-[color:var(--color-ink-soft)] transition hover:bg-[color:var(--color-mist)]"
          onClick={() => props.onClose()}
          aria-label="Close plugins dialog"
        >
          Close
        </button>
      </div>

      <p class="mb-4 text-sm text-[color:var(--color-ink-soft)]">
        Lua plugins extend board gates, after-hooks, MCP tools, and HTTP routes.
        Set{" "}
        <code class="rounded bg-[color:var(--color-mist)] px-1 py-0.5 text-[0.85em]">
          EXISTAN_PLUGINS_DIR
        </code>{" "}
        to load <code class="text-[0.85em]">*.lua</code> files.
      </p>

      <section
        class="mb-4 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-fog)] p-3"
        aria-labelledby="plugins-config-heading"
      >
        <h3
          id="plugins-config-heading"
          class="m-0 mb-2 text-sm font-semibold text-[color:var(--color-ink)]"
        >
          Configuration
        </h3>
        <dl class="m-0 grid gap-2 text-sm">
          <div>
            <dt class="font-medium text-[color:var(--color-ink)]">
              Plugins directory
            </dt>
            <dd class="m-0 mt-0.5 break-all font-mono text-[color:var(--color-ink-soft)]">
              {props.status?.plugins_dir || "(not configured)"}
            </dd>
          </div>
          <div>
            <dt class="font-medium text-[color:var(--color-ink)]">
              Outbound HTTP
            </dt>
            <dd class="m-0 mt-0.5 text-[color:var(--color-ink-soft)]">
              <Show
                when={(props.status?.http_allowlist?.length ?? 0) > 0}
                fallback={
                  <>
                    Disabled (set{" "}
                    <code class="rounded bg-[color:var(--color-mist)] px-1 py-0.5 text-[0.85em]">
                      EXISTAN_PLUGIN_HTTP_ALLOWLIST
                    </code>
                    )
                  </>
                }
              >
                Allowlisted:{" "}
                <span class="font-mono">
                  {(props.status?.http_allowlist ?? []).join(", ")}
                </span>
              </Show>
            </dd>
          </div>
        </dl>
        <div class="mt-3 flex flex-wrap items-center gap-2">
          <button
            type="button"
            class={props.primaryBtnClass}
            onClick={() => props.onReload()}
            disabled={!props.isAdmin || props.reloading || props.loading}
            title={
              props.isAdmin
                ? "Reload all Lua plugins from disk"
                : "Admin role required to reload plugins"
            }
          >
            {props.reloading ? "Reloading…" : "Reload Plugins"}
          </button>
          <Show when={!props.isAdmin}>
            <span class="text-xs text-[color:var(--color-ink-soft)]">
              Reload requires admin.
            </span>
          </Show>
        </div>
      </section>

      <div aria-live="assertive" aria-atomic="true">
        <Show when={props.error}>
          <p
            class="mb-3 rounded-lg border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-3 py-2.5 text-sm text-[color:var(--color-danger)]"
            role="alert"
          >
            {props.error}
          </p>
        </Show>
      </div>
      <div aria-live="polite" aria-atomic="true">
        <Show when={props.info}>
          <p class="mb-3 rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] px-3 py-2.5 text-sm text-[color:var(--color-ink-soft)]">
            {props.info}
          </p>
        </Show>
      </div>

      <Show when={props.loading && !props.status}>
        <p class="text-sm text-[color:var(--color-ink-soft)]">
          Loading plugins…
        </p>
      </Show>

      <Show when={!props.loading && plugins().length === 0}>
        <div
          class="rounded-lg border border-dashed border-[color:var(--color-border)] bg-[color:var(--color-card)] px-4 py-6 text-center"
          role="status"
        >
          <p class="m-0 text-sm font-medium text-[color:var(--color-ink)]">
            No plugins loaded
          </p>
          <p class="m-0 mt-2 text-sm text-[color:var(--color-ink-soft)]">
            Point{" "}
            <code class="rounded bg-[color:var(--color-mist)] px-1 py-0.5 text-[0.85em]">
              EXISTAN_PLUGINS_DIR
            </code>{" "}
            at a folder of{" "}
            <code class="text-[0.85em]">.lua</code> files, then reload.
          </p>
        </div>
      </Show>

      <Show when={plugins().length > 0}>
        <p class="mb-3 text-xs text-[color:var(--color-ink-soft)]">
          {loadedCount()} loaded
          <Show when={errorCount() > 0}>
            {" "}
            · {errorCount()} with errors
          </Show>
        </p>
        <ul class="m-0 flex list-none flex-col gap-3 p-0">
          <For each={plugins()}>
            {(plugin) => (
              <li class="rounded-lg border border-[color:var(--color-border)] bg-[color:var(--color-card)] p-3">
                <div class="mb-2 flex flex-wrap items-center gap-2">
                  <h3 class="m-0 font-display text-base font-semibold text-[color:var(--color-ink)]">
                    {plugin.name}
                  </h3>
                  <span
                    class={`inline-flex items-center rounded px-1.5 py-0.5 text-xs font-semibold ${
                      plugin.status === "loaded"
                        ? "bg-[color:var(--color-mist)] text-[color:var(--color-ink)]"
                        : "bg-[color:var(--color-danger-bg)] text-[color:var(--color-danger)]"
                    }`}
                  >
                    {plugin.status === "loaded" ? "Loaded" : "Error"}
                  </span>
                  <span class="font-mono text-xs text-[color:var(--color-ink-soft)]">
                    {plugin.path}
                  </span>
                </div>

                <Show when={plugin.load_error}>
                  <div class="mb-2">
                    <p class="m-0 mb-1 text-xs font-semibold uppercase tracking-wide text-[color:var(--color-danger)]">
                      Load error
                    </p>
                    <pre class="m-0 overflow-x-auto whitespace-pre-wrap rounded border border-[color:var(--color-danger)] bg-[color:var(--color-danger-bg)] px-2 py-1.5 font-mono text-xs text-[color:var(--color-danger)]">
                      {plugin.load_error}
                    </pre>
                  </div>
                </Show>

                <div class="grid gap-2 text-sm sm:grid-cols-3">
                  <div>
                    <p class="m-0 mb-1 text-xs font-semibold uppercase tracking-wide text-[color:var(--color-ink-soft)]">
                      Hooks
                    </p>
                    <Show
                      when={plugin.hooks.length > 0}
                      fallback={
                        <p class="m-0 text-[color:var(--color-ink-soft)]">
                          None
                        </p>
                      }
                    >
                      <ul class="m-0 list-disc space-y-0.5 pl-4 text-[color:var(--color-ink)]">
                        <For each={plugin.hooks}>{(h) => <li>{h}</li>}</For>
                      </ul>
                    </Show>
                  </div>
                  <div>
                    <p class="m-0 mb-1 text-xs font-semibold uppercase tracking-wide text-[color:var(--color-ink-soft)]">
                      MCP tools
                    </p>
                    <Show
                      when={plugin.mcp_tools.length > 0}
                      fallback={
                        <p class="m-0 text-[color:var(--color-ink-soft)]">
                          None
                        </p>
                      }
                    >
                      <ul class="m-0 list-none space-y-1 p-0">
                        <For each={plugin.mcp_tools}>
                          {(t) => (
                            <li>
                              <code class="font-mono text-[color:var(--color-ink)]">
                                {t.name}
                              </code>
                              <Show when={t.description}>
                                <span class="block text-xs text-[color:var(--color-ink-soft)]">
                                  {t.description}
                                </span>
                              </Show>
                            </li>
                          )}
                        </For>
                      </ul>
                    </Show>
                  </div>
                  <div>
                    <p class="m-0 mb-1 text-xs font-semibold uppercase tracking-wide text-[color:var(--color-ink-soft)]">
                      HTTP routes
                    </p>
                    <Show
                      when={plugin.routes.length > 0}
                      fallback={
                        <p class="m-0 text-[color:var(--color-ink-soft)]">
                          None
                        </p>
                      }
                    >
                      <ul class="m-0 list-none space-y-1 p-0 font-mono text-xs text-[color:var(--color-ink)]">
                        <For each={plugin.routes}>
                          {(r) => (
                            <li>
                              <span class="font-semibold">{r.method}</span>{" "}
                              {r.full_path}
                            </li>
                          )}
                        </For>
                      </ul>
                    </Show>
                  </div>
                </div>

                <Show
                  when={
                    Array.isArray(plugin.recent_errors) &&
                    plugin.recent_errors.length > 0
                  }
                >
                  <div class="mt-3">
                    <p class="m-0 mb-1 text-xs font-semibold uppercase tracking-wide text-[color:var(--color-warning)]">
                      Recent runtime errors
                    </p>
                    <ul class="m-0 flex list-none flex-col gap-1.5 p-0">
                      <For each={plugin.recent_errors}>
                        {(err) => (
                          <li class="rounded border border-[color:var(--color-border)] bg-[color:var(--color-warning-bg)] px-2 py-1.5">
                            <p class="m-0 text-xs text-[color:var(--color-ink-soft)]">
                              {formatTimestamp(err.timestamp)} · {err.context}
                            </p>
                            <pre class="m-0 mt-1 overflow-x-auto whitespace-pre-wrap font-mono text-xs text-[color:var(--color-ink)]">
                              {err.message}
                            </pre>
                          </li>
                        )}
                      </For>
                    </ul>
                  </div>
                </Show>
              </li>
            )}
          </For>
        </ul>
      </Show>
    </>
  );
}

export function pluginsBadgeCounts(status: PluginsStatus | null): {
  loaded: number;
  hasError: boolean;
} {
  const list = status?.plugins ?? [];
  return {
    loaded: list.filter((p) => p.status === "loaded").length,
    hasError: list.some((p) => pluginHasIssues(p)),
  };
}
