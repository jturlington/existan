-- audit-trail-kv.lua
-- Persists card create/move/claim events in existan.kv and exposes a JSON route.
--
-- Hooks: after_card_create, after_card_move, after_card_claim
-- Routes: GET /api/plugins/audit-trail-kv/recent?limit=50
-- KV key: "events" (JSON array, newest last, capped at MAX_EVENTS).
-- Customize: change MAX_EVENTS, or add after_card_release / after_comment_create.

local MAX_EVENTS = 200
local KV_KEY = "events"

local function load_events()
  local events = existan.kv.get(KV_KEY)
  if type(events) ~= "table" then
    return {}
  end
  return events
end

local function append_event(entry)
  local events = load_events()
  table.insert(events, entry)
  while #events > MAX_EVENTS do
    table.remove(events, 1)
  end
  existan.kv.set(KV_KEY, events)
end

existan.on("after_card_create", function(ctx)
  append_event({
    type = "create",
    at = os.date("!%Y-%m-%dT%H:%M:%SZ"),
    project_id = ctx.project and ctx.project.id or nil,
    card_id = ctx.card and ctx.card.id or nil,
    title = ctx.card and ctx.card.title or nil,
    actor = ctx.actor and ctx.actor.name or nil,
  })
end)

existan.on("after_card_move", function(ctx)
  append_event({
    type = "move",
    at = os.date("!%Y-%m-%dT%H:%M:%SZ"),
    project_id = ctx.project and ctx.project.id or nil,
    card_id = ctx.card and ctx.card.id or nil,
    title = ctx.card and ctx.card.title or nil,
    from = ctx.from_column and ctx.from_column.name or nil,
    to = ctx.to_column and ctx.to_column.name or nil,
    actor = ctx.actor and ctx.actor.name or nil,
  })
end)

existan.on("after_card_claim", function(ctx)
  append_event({
    type = "claim",
    at = os.date("!%Y-%m-%dT%H:%M:%SZ"),
    project_id = ctx.project and ctx.project.id or nil,
    card_id = ctx.card and ctx.card.id or nil,
    title = ctx.card and ctx.card.title or nil,
    actor = ctx.actor and ctx.actor.name or nil,
  })
end)

existan.route("GET", "/recent", function(req)
  local limit = 50
  if req.query and req.query.limit then
    local n = tonumber(req.query.limit)
    if n and n > 0 then
      limit = math.min(math.floor(n), MAX_EVENTS)
    end
  end
  local events = load_events()
  local out = {}
  local start = math.max(1, #events - limit + 1)
  for i = start, #events do
    table.insert(out, events[i])
  end
  return {
    status = 200,
    body = {
      count = #out,
      -- Mark as JSON array so empty results serialize as [] not {}.
      events = existan.array(out),
    },
  }
end)
