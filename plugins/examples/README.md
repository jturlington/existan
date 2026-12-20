# Existan starter Lua plugins

Self-contained examples for the Lua 5.4 plugin runtime. Point `EXISTAN_PLUGINS_DIR` at this folder (or copy individual files into your own plugins directory), then reload from the UI or `POST /api/plugins/reload`.

| Plugin | Purpose | Surface |
| --- | --- | --- |
| [`wip-limit.lua`](wip-limit.lua) | Cap cards in **In Progress** (default 3) | `before_card_move` |
| [`done-requires-subtasks.lua`](done-requires-subtasks.lua) | Block **Done** while open subtasks remain | `before_card_move` |
| [`blocked-card-guard.lua`](blocked-card-guard.lua) | Block claim/advance while tagged `blocked` | `before_card_claim`, `before_card_move` |
| [`agent-tag-gate.lua`](agent-tag-gate.lua) | Agents may only claim `agent-ready` cards | `before_card_claim` |
| [`auto-triage.lua`](auto-triage.lua) | Keyword tags + triage comment on create | `after_card_create` |
| [`audit-trail-kv.lua`](audit-trail-kv.lua) | Persist create/move/claim log in `existan.kv` | after-hooks + `GET …/recent` |
| [`standup-mcp.lua`](standup-mcp.lua) | Standup summary for agents and HTTP | `standup_summary` MCP + `GET …/summary` |

## Enable

```bash
# Use the examples directory as-is (loads all seven)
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

## Write your own

1. Create `something.lua` under your plugins directory (filename stem = plugin id).
2. Register hooks with `existan.on("before_card_move", function(ctx) … end)`.
3. Return `true` / `nil` to allow, or `false, "reason"` to reject (HTTP 422 / MCP error).
4. Use after-hooks for side effects (`existan.cards.*`, `existan.kv.*`, comments).
5. Optionally register `existan.mcp_tool` / `existan.route` / allowlisted `existan.http.request`.

Full API: [docs/plugins.md](../../docs/plugins.md).
