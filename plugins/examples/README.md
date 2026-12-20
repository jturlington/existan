# Existan starter Lua plugins

Self-contained examples for the Lua 5.4 plugin runtime. Point `EXISTAN_PLUGINS_DIR` at this folder (or copy individual files into your own plugins directory), then reload from the UI or `POST /api/plugins/reload`.

## Flow gates

| Plugin | Purpose | Surface |
| --- | --- | --- |
| [`wip-limit.lua`](wip-limit.lua) | Cap cards in **In Progress** (default 3) | `before_card_move` |
| [`done-requires-subtasks.lua`](done-requires-subtasks.lua) | Block **Done** while open subtasks remain | `before_card_move` |
| [`blocked-card-guard.lua`](blocked-card-guard.lua) | Block claim/advance while tagged `blocked` | `before_card_claim`, `before_card_move` |
| [`agent-tag-gate.lua`](agent-tag-gate.lua) | Agents may only claim `agent-ready` cards | `before_card_claim` |
| [`duplicate-card-guard.lua`](duplicate-card-guard.lua) | Reject duplicate titles among open cards | `before_card_create` |
| [`ready-definition-gate.lua`](ready-definition-gate.lua) | Definition of Ready (min description) | `before_card_create`, `before_card_move`, `before_card_claim` |
| [`dependency-gate.lua`](dependency-gate.lua) | Block claim/advance while open blockers remain | `before_card_claim`, `before_card_move` |
| [`agent-done-evidence.lua`](agent-done-evidence.lua) | Agents need an evidence comment before Done | `after_comment_create`, `before_card_move` |
| [`agent-claim-cap.lua`](agent-claim-cap.lua) | Cap concurrent agent claims per project | `before_card_claim` |

## Automations

| Plugin | Purpose | Surface |
| --- | --- | --- |
| [`auto-triage.lua`](auto-triage.lua) | Keyword tags + triage comment on create | `after_card_create` |
| [`claim-assigns-owner.lua`](claim-assigns-owner.lua) | Human claim sets `assignee_id` when empty | `after_card_claim` |
| [`reopen-tracker.lua`](reopen-tracker.lua) | Track Done→reopen count, tag, comment | after-hook + HTTP + MCP |
| [`audit-trail-kv.lua`](audit-trail-kv.lua) | Persist create/move/claim log in `existan.kv` | after-hooks + `GET …/recent` |

## Analytics & MCP

| Plugin | Purpose | Surface |
| --- | --- | --- |
| [`standup-mcp.lua`](standup-mcp.lua) | Standup summary for agents and HTTP | `standup_summary` MCP + `GET …/summary` |
| [`cycle-time-metrics.lua`](cycle-time-metrics.lua) | Cycle/lead time metrics | `flow_metrics` MCP + `GET …/metrics` |
| [`aging-wip-report.lua`](aging-wip-report.lua) | Aging WIP + flag stale active cards | `aging_wip` MCP + `GET …/aging` + `POST …/flag-stale` |

## Integrations

| Plugin | Purpose | Surface |
| --- | --- | --- |
| [`webhook-notifier.lua`](webhook-notifier.lua) | Opt-in outbound webhooks (generic/Slack/Discord) | after-hooks + `PUT …/config` + `GET …/status` |

## Enable

```bash
# Use the examples directory as-is (loads all seventeen)
export EXISTAN_PLUGINS_DIR=./plugins/examples
cargo run --release --manifest-path server-rs/Cargo.toml
```

Or copy only the scripts you want into a custom folder:

```bash
mkdir -p ./my-plugins
cp plugins/examples/wip-limit.lua ./my-plugins/
export EXISTAN_PLUGINS_DIR=./my-plugins
```

Hot-reload without restarting: open **Plugins** in the top bar (admin) or:

```bash
curl -X POST http://127.0.0.1:8765/api/plugins/reload -b 'existan_session=…'
```

On Windows with `run.ps1`:

```powershell
.\run.ps1 -PluginsDir .\plugins\examples
```

Files execute in **alphabetical filename order**. Prefix names (`01-ready-gate.lua`, `02-wip-limit.lua`) when you need explicit ordering across plugins.

## Write your own

1. Create `something.lua` under your plugins directory (filename stem = plugin id).
2. Register hooks with `existan.on("before_card_move", function(ctx) … end)`.
3. Return `true` / `nil` to allow, or `false, "reason"` to reject (HTTP 422 / MCP error).
4. Use after-hooks for side effects (`existan.cards.*`, `existan.kv.*`, comments).
5. Mark JSON list fields with `existan.array(...)` so empty lists serialize as `[]`.
6. Optionally register `existan.mcp_tool` / `existan.route` / allowlisted `existan.http.request`.

Full API: [docs/plugins.md](../../docs/plugins.md).
