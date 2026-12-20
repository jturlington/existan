-- aging-wip-report.lua
-- Tracks column entry time and reports aging / stale WIP via HTTP + MCP.
--
-- Hooks: after_card_create, after_card_move
-- Routes:
--   GET  /api/plugins/aging-wip-report/aging?project_id=&stale_hours=72
--   POST /api/plugins/aging-wip-report/flag-stale  { project_id, stale_hours? }
-- MCP: aging_wip { project_id, stale_hours? }
-- KV: entered:<card_id> = { project_id, entered_at, column_id }
-- Config default: STALE_HOURS = 72

local STALE_HOURS = 72

local function entered_key(card_id)
  return "entered:" .. tostring(card_id)
end

local function record_entry(ctx)
  local card = ctx.card
  if not card or not card.id then
    return
  end
  local col = ctx.to_column or ctx.column
  existan.kv.set(entered_key(card.id), {
    project_id = ctx.project and ctx.project.id or nil,
    entered_at = os.time(),
    column_id = col and col.id or card.column_id,
  })
end

existan.on("after_card_create", function(ctx)
  record_entry(ctx)
end)

existan.on("after_card_move", function(ctx)
  record_entry(ctx)
end)

local function column_map(project_id)
  local map = {}
  local columns = existan.projects.columns(project_id) or {}
  for _, col in ipairs(columns) do
    map[col.id] = col
  end
  return map
end

local function build_aging(project_id, stale_hours)
  project_id = tonumber(project_id)
  stale_hours = tonumber(stale_hours) or STALE_HOURS
  if not project_id then
    return nil, "project_id is required"
  end

  local cols = column_map(project_id)
  local cards = existan.cards.list(project_id) or {}
  local now = os.time()
  local items = {}

  for _, card in ipairs(cards) do
    local col = cols[card.column_id]
    if not col or col.stage_type == "done" then
      -- skip Done
    else
      local rec = existan.kv.get(entered_key(card.id))
      local entered_at = type(rec) == "table" and rec.entered_at or nil
      local age_hours = nil
      if type(entered_at) == "number" then
        age_hours = (now - entered_at) / 3600
      end
      local is_active = col.stage_type == "active"
      local is_stale = is_active and age_hours ~= nil and age_hours >= stale_hours
      table.insert(items, {
        card_id = card.id,
        key = card.key,
        title = card.title,
        column_id = card.column_id,
        column_name = col.name,
        stage_type = col.stage_type,
        entered_at = entered_at,
        age_hours = age_hours,
        is_stale = is_stale and true or false,
      })
    end
  end

  table.sort(items, function(a, b)
    if a.age_hours == nil and b.age_hours == nil then
      return tostring(a.card_id) < tostring(b.card_id)
    end
    if a.age_hours == nil then
      return false -- nil last
    end
    if b.age_hours == nil then
      return true
    end
    return a.age_hours > b.age_hours -- oldest first (largest age)
  end)

  return {
    project_id = project_id,
    stale_hours = stale_hours,
    count = #items,
    cards = existan.array(items),
  }
end

existan.route("GET", "/aging", function(req)
  local q = req.query or {}
  local report, err = build_aging(q.project_id, q.stale_hours)
  if not report then
    return { status = 400, body = { error = err or "bad request" } }
  end
  return { status = 200, body = report }
end)

existan.route("POST", "/flag-stale", function(req)
  local body = req.body or {}
  local project_id = body.project_id
  local stale_hours = body.stale_hours
  local report, err = build_aging(project_id, stale_hours)
  if not report then
    return { status = 400, body = { error = err or "bad request" } }
  end
  local flagged_keys = {}
  for _, item in ipairs(report.cards) do
    if item.is_stale then
      existan.cards.add_tag(item.card_id, "stale")
      table.insert(flagged_keys, item.key or tostring(item.card_id))
    end
  end
  return {
    status = 200,
    body = {
      flagged_count = #flagged_keys,
      flagged_keys = existan.array(flagged_keys),
    },
  }
end)

existan.mcp_tool({
  name = "aging_wip",
  description = "List non-Done cards by age, marking stale active WIP",
  input_schema = {
    type = "object",
    properties = {
      project_id = { type = "integer", description = "Project id" },
      stale_hours = { type = "number", description = "Stale threshold in hours (default 72)" },
    },
    required = { "project_id" },
  },
}, function(args)
  local report, err = build_aging(args and args.project_id, args and args.stale_hours)
  if not report then
    return nil, err
  end
  return report
end)
