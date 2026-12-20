-- cycle-time-metrics.lua
-- Records created/started/done timestamps and exposes flow metrics via HTTP + MCP.
--
-- Hooks: after_card_create, after_card_move
-- Routes: GET /api/plugins/cycle-time-metrics/metrics?project_id=
-- MCP: flow_metrics { project_id? }
-- KV: times:<card_id> = { project_id, key, title, created_at, started_at, done_at }
-- Cycle = done_at - started_at; lead = done_at - created_at.

local function times_key(card_id)
  return "times:" .. tostring(card_id)
end

local function load_times(card_id)
  local t = existan.kv.get(times_key(card_id))
  if type(t) ~= "table" then
    return {}
  end
  return t
end

local function save_times(card_id, t)
  existan.kv.set(times_key(card_id), t)
end

existan.on("after_card_create", function(ctx)
  local card = ctx.card
  if not card or not card.id then
    return
  end
  local t = load_times(card.id)
  t.project_id = ctx.project and ctx.project.id or t.project_id
  t.key = card.key
  t.title = card.title
  t.created_at = t.created_at or os.time()
  if ctx.to_column and ctx.to_column.stage_type == "active" and not t.started_at then
    t.started_at = os.time()
  end
  if ctx.to_column and ctx.to_column.stage_type == "done" then
    t.done_at = os.time()
    if not t.started_at then
      t.started_at = t.created_at
    end
  end
  save_times(card.id, t)
end)

existan.on("after_card_move", function(ctx)
  local card = ctx.card
  if not card or not card.id then
    return
  end
  local t = load_times(card.id)
  t.project_id = ctx.project and ctx.project.id or t.project_id
  t.key = card.key or t.key
  t.title = card.title or t.title
  if not t.created_at then
    t.created_at = os.time()
  end
  local to_stage = ctx.to_column and ctx.to_column.stage_type
  local from_stage = ctx.from_column and ctx.from_column.stage_type
  if to_stage == "active" and not t.started_at then
    t.started_at = os.time()
  end
  if to_stage == "done" then
    t.done_at = os.time()
    if not t.started_at then
      t.started_at = t.created_at
    end
  elseif from_stage == "done" and to_stage ~= "done" then
    t.done_at = nil -- cleared on reopen
  end
  save_times(card.id, t)
end)

local function average(nums)
  if #nums == 0 then
    return nil
  end
  local sum = 0
  for _, n in ipairs(nums) do
    sum = sum + n
  end
  return sum / #nums
end

local function median(nums)
  if #nums == 0 then
    return nil
  end
  local copy = {}
  for i, n in ipairs(nums) do
    copy[i] = n
  end
  table.sort(copy)
  local mid = math.floor((#copy + 1) / 2)
  if #copy % 2 == 1 then
    return copy[mid]
  end
  return (copy[mid] + copy[mid + 1]) / 2
end

local function compute_metrics(project_id)
  local now = os.time()
  local week_ago = now - (7 * 24 * 3600)
  local items = {}
  local cycles = {}
  local leads = {}
  local completed = 0
  local completed_last_7d = 0

  local keys = existan.kv.list("times:") or {}
  for _, k in ipairs(keys) do
    local t = existan.kv.get(k)
    if type(t) == "table" and t.done_at then
      local pid = t.project_id
      if not project_id or pid == project_id or tostring(pid) == tostring(project_id) then
        completed = completed + 1
        if t.done_at >= week_ago then
          completed_last_7d = completed_last_7d + 1
        end
        local started = t.started_at or t.created_at
        local created = t.created_at or started
        local cycle = nil
        local lead = nil
        if started and t.done_at then
          cycle = t.done_at - started
          table.insert(cycles, cycle)
        end
        if created and t.done_at then
          lead = t.done_at - created
          table.insert(leads, lead)
        end
        table.insert(items, {
          card_id = tonumber((tostring(k):match("^times:(.+)$"))) or k,
          key = t.key,
          title = t.title,
          project_id = pid,
          created_at = created,
          started_at = started,
          done_at = t.done_at,
          cycle_seconds = cycle,
          lead_seconds = lead,
        })
      end
    end
  end

  return {
    completed = completed,
    completed_last_7d = completed_last_7d,
    avg_cycle_seconds = average(cycles),
    median_cycle_seconds = median(cycles),
    avg_lead_seconds = average(leads),
    items = existan.array(items),
  }
end

existan.route("GET", "/metrics", function(req)
  local project_id = req.query and req.query.project_id
  if project_id then
    project_id = tonumber(project_id) or project_id
  end
  return { status = 200, body = compute_metrics(project_id) }
end)

existan.mcp_tool({
  name = "flow_metrics",
  description = "Return cycle/lead time metrics for completed cards",
  input_schema = {
    type = "object",
    properties = {
      project_id = { type = "integer", description = "Optional project filter" },
    },
  },
}, function(args)
  return compute_metrics(args and args.project_id)
end)
