# Existan Lua plugins

Existan embeds a sandboxed **Lua 5.4** runtime so you can enforce board policy, react to changes, register MCP tools, and mount small HTTP handlers — without restarting for every tweak (hot-reload).

## Quickstart

1. Put `*.lua` files in a directory (starter set: [`plugins/examples/`](../plugins/examples/)).
2. Set `EXISTAN_PLUGINS_DIR` to that path and start the server.
3. Open the **Plugins** button in the top bar to inspect hooks/tools/routes, or call `GET /api/plugins`.
4. Edit files on disk and click **Reload Plugins** (or `POST /api/plugins/reload`, admin-only when auth is on).

```bash
export EXISTAN_PLUGINS_DIR=./plugins/examples
cd server-rs && cargo run --release
```

Windows (`run.ps1`):

```powershell
.\run.ps1 -PluginsDir .\plugins\examples
```

## Sandboxing & safety

| Guard | Behavior |
| --- | --- |
| No filesystem / process APIs | `io`, `package`, `debug`, `dofile`/`loadfile`/`require`, and dangerous `os.*` are removed. Safe `os.time` / `os.date` / `os.clock` / `os.difftime` remain. |
| Memory | ~16 MB per Lua VM invocation |
| Instructions / wall clock | ~500k instructions / ~250 ms for gates & after-hooks; longer budget for MCP tools & HTTP routes |
| After-hook recursion | Max depth 3 when plugin board APIs schedule nested `after_*` events |
| Outbound HTTP | **Off by default.** Enable with `EXISTAN_PLUGIN_HTTP_ALLOWLIST` (comma-separated hosts, `host:port`, or `*`) |
| Built-in MCP names | Plugin tools cannot overwrite built-ins (`list_projects`, `claim_card`, …) |

Failed loads and runtime errors are recorded per plugin (`recent_errors`) and shown in the Plugins modal. After-hook errors never fail the user's already-committed request.

## Execution order

- Plugins **load and run in alphabetical filename order** (`entries.sort()` over `*.lua` in `EXISTAN_PLUGINS_DIR`).
- Within a single file, handlers run in the order `existan.on(...)` was called.
- **`before_*` gates** run sequentially across plugins and **short-circuit** on the first rejection or error — later gates do not run.
- **`after_*` hooks** all run sequentially in filename order even if an earlier plugin errors.
- Tip: use numeric prefixes (`01-ready-gate.lua`, `02-wip-limit.lua`, `conf.d` style) whenever explicit ordering matters.

## Error handling

| Situation | Behavior |
| --- | --- |
| **Load / syntax errors** (startup or hot-reload) | Isolated to that file. Marked `Error` with `load_error` in the Plugins modal and `GET /api/plugins`. Other plugins keep running. |
| **`before_*` gates** | Fail closed. Unhandled Lua error, memory cap (~16 MB), or instruction/timeout abort (~500k instructions / ~250 ms) rejects the action with HTTP **422** (`plugin handler error: …`), an MCP tool error, and the UI error banner. |
| **`after_*` hooks** | Run post-commit. Errors never fail the user's request; they are logged to `recent_errors` in the Plugins modal. |
| **Custom MCP tools & HTTP routes** | Caught per call, logged to `recent_errors`, and returned cleanly as an MCP tool error or HTTP error response. |

## Events — `existan.on(event, fn)`

### Before gates (`before_*`)

Return:

- `true` or `nil` — allow
- `false, "reason"` — reject (REST **422** `{ error, plugin }`, MCP tool error)
- `{ allow = false, reason = "..." }` — same reject

| Event | When | Notable `ctx` fields |
| --- | --- | --- |
| `before_card_create` | Before insert | `actor`, `project`, `card` (proposed), `to_column` |
| `before_card_move` | Before column change | `actor`, `project`, `card`, `from_column`, `to_column` |
| `before_card_claim` | Before lease claim | `actor`, `project`, `card`, `column` |

### After hooks (`after_*`)

Run **after** the DB transaction commits. Errors are logged only.

| Event | Extra `ctx` |
| --- | --- |
| `after_card_create` | `card`, `to_column` |
| `after_card_move` | `from_column`, `to_column` |
| `after_card_claim` | `column` |
| `after_card_release` | `column` |
| `after_comment_create` | `comment` `{ id, card_id, body, author_id, created_at }` |

### Shared context shape

```lua
ctx.actor   -- { id, email, name, role, is_agent }
ctx.project -- { id, name, key }
ctx.card    -- { id, key, title, description, card_type, column_id,
            --   assignee_id, estimate, tags[{id,name,color_hex}],
            --   metadata, subtasks[{id,title,done}], open_subtasks_count,
            --   blocked_by_open_count, claimed_by, lease_expires_at,
            --   status, is_blocked, ... }
ctx.to_column / ctx.from_column / ctx.column
            -- { id, name, card_count, wip_limit, stage_type }
```

Notable card fields for gates:

| Field | Meaning |
| --- | --- |
| `blocked_by_open_count` | Open `blocks` dependencies targeting this card |
| `assignee_id` | User id string, or null/empty when unassigned |
| `estimate` | Numeric estimate when set |
| `card_type` | Work type (default `feature`) |

Default board columns: **To Do** (`backlog`), **In Progress** (`active`), **Done** (`done`). Prefer `stage_type` when gating Done/active work so renames still work.

## Board & project API

```lua
existan.cards.get(card_id)                         -- card table or nil
existan.cards.list(project_id, opts?)              -- opts: column_id, tag, claimed_by
existan.cards.update(card_id, { title=..., description=..., assignee_id=...,
                                estimate=..., metadata=..., tags={...} })
existan.cards.add_tag(card_id, "urgent")
existan.cards.remove_tag(card_id, "urgent")
existan.cards.set_metadata(card_id, "key", value)
existan.cards.move(card_id, column_id_or_name)     -- name match is case-insensitive

existan.comments.add(card_id, "body")              -- attributed as plugin:<id>

existan.projects.list()
existan.projects.columns(project_id)               -- includes card_count
```

Mutations from plugins may schedule nested `after_*` hooks (subject to the recursion guard).

## KV store — `existan.kv.*`

Per-plugin SQLite namespace (`plugin_kv`). Values are JSON-encoded (string/number/bool/table); max ~64 KB.

```lua
existan.kv.get(key)           -- decoded Lua value or nil
existan.kv.set(key, value)
existan.kv.delete(key)
existan.kv.list(prefix?)      -- key names for this plugin
```

## MCP tools — `existan.mcp_tool(spec, handler)`

```lua
existan.mcp_tool({
  name = "standup_summary",
  description = "…",
  input_schema = { type = "object", properties = { project_id = { type = "integer" } },
                   required = { "project_id" } },
}, function(args, ctx)
  -- ctx.actor = { id, name, role, is_agent }
  return { ok = true }          -- or: return nil, "error message"
end)
```

Appears in `POST /mcp` `tools/list` and runs via `tools/call`.

## HTTP routes — `existan.route(method, path, handler)`

Mounted at `/api/plugins/{plugin_id}{path}` with the same auth as `/api/*`.

```lua
existan.route("GET", "/summary", function(req)
  -- req = { method, path, query, body, headers, actor }
  return { status = 200, body = { hello = true } }
  -- or return a table/string (defaults to 200)
end)

-- Opt a read-only route in for viewers (default min_role is "member" for all methods,
-- including GET/HEAD). Board mutations still require member/admin even when opted in.
existan.route({ method = "GET", path = "/report", min_role = "viewer" }, function(req)
  return { status = 200, body = { ok = true } }
end)
```

Methods: `GET`, `POST`, `PUT`, `PATCH`, `DELETE`. Default `min_role` is **`member`** for every method; set `min_role = "viewer"` only for explicitly read-only surfaces. MCP tools likewise default to `member` unless they set `min_role`.

## Outbound HTTP — `existan.http.request(opts)`

```lua
local res, err = existan.http.request({
  url = "https://hooks.slack.com/…",
  method = "POST",
  headers = { ["Content-Type"] = "application/json" },
  body = { text = "hi" },
})
-- res = { status, body, headers } or nil, err
```

Requires `EXISTAN_PLUGIN_HTTP_ALLOWLIST`. Timeout 5s; response body capped at 256 KB.

## JSON arrays — `existan.array(t?)`

Empty Lua tables serialize as JSON objects `{}` by default. Mark list values with `existan.array` so HTTP/MCP responses emit proper JSON arrays (`[]` when empty):

```lua
return {
  events = existan.array(events),           -- [] when empty
  items = existan.array({ a, b, c }),
  empty = existan.array(),                  -- creates []
}
```

## Logging — `existan.log`

```lua
existan.log("hello")
existan.log("warn", "something odd")
```

## Management API

| Method | Path | Who | Purpose |
| --- | --- | --- | --- |
| `GET` | `/api/plugins` | Authenticated | Registry status |
| `POST` | `/api/plugins/reload` | Admin user | Hot-reload all `*.lua` |

## Environment

| Variable | Meaning |
| --- | --- |
| `EXISTAN_PLUGINS_DIR` | Directory of `*.lua` plugins (default `./plugins`) |
| `EXISTAN_PLUGIN_HTTP_ALLOWLIST` | Comma-separated hosts / `host:port` / `*` for `existan.http.request` |

## Examples

See [`plugins/examples/README.md`](../plugins/examples/README.md) for seven production-ready starters (WIP limits, Done gates, agent claim policy, auto-triage, KV audit trail, standup MCP/HTTP).
