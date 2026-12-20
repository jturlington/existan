-- reopen-tracker.lua
-- Tracks cards reopened from Done: KV count, "reopened" tag, comment, MCP + HTTP.
--
-- Hooks: after_card_move
-- Routes: GET /api/plugins/reopen-tracker/reopened?project_id=
-- MCP: reopened_cards { project_id? }
-- KV: count:<card_id>, meta:<card_id>

local function record_reopen(ctx)
  local card = ctx.card
  if not card or not card.id then
    return
  end
  local key = "count:" .. tostring(card.id)
  local prev = existan.kv.get(key)
  local n = (type(prev) == "number" and prev or tonumber(prev) or 0) + 1
  existan.kv.set(key, n)
  existan.kv.set("meta:" .. tostring(card.id), {
    project_id = ctx.project and ctx.project.id or nil,
    card_id = card.id,
    key = card.key,
    title = card.title,
  })
  existan.cards.add_tag(card.id, "reopened")
  existan.comments.add(
    card.id,
    string.format("Reopened (count: %d).", n)
  )
end

existan.on("after_card_move", function(ctx)
  local from_stage = ctx.from_column and ctx.from_column.stage_type
  local to_stage = ctx.to_column and ctx.to_column.stage_type
  if from_stage == "done" and to_stage ~= "done" then
    record_reopen(ctx)
  end
end)

local function list_reopened(project_id)
  local out = {}
  local keys = existan.kv.list("count:") or {}
  for _, k in ipairs(keys) do
    local card_id = tostring(k):match("^count:(.+)$")
    if card_id then
      local count = existan.kv.get(k)
      count = type(count) == "number" and count or tonumber(count) or 0
      if count > 0 then
        local meta = existan.kv.get("meta:" .. card_id) or {}
        local pid = meta.project_id
        if not project_id or pid == project_id or tostring(pid) == tostring(project_id) then
          table.insert(out, {
            card_id = tonumber(card_id) or card_id,
            key = meta.key,
            title = meta.title,
            project_id = pid,
            reopen_count = count,
          })
        end
      end
    end
  end
  table.sort(out, function(a, b)
    return (a.reopen_count or 0) > (b.reopen_count or 0)
  end)
  return existan.array(out)
end

existan.route("GET", "/reopened", function(req)
  local project_id = req.query and req.query.project_id
  if project_id then
    project_id = tonumber(project_id) or project_id
  end
  local cards = list_reopened(project_id)
  return {
    status = 200,
    body = {
      count = #cards,
      cards = cards,
    },
  }
end)

existan.mcp_tool({
  name = "reopened_cards",
  description = "List cards that have been reopened from Done, sorted by reopen count",
  input_schema = {
    type = "object",
    properties = {
      project_id = { type = "integer", description = "Optional project filter" },
    },
  },
}, function(args)
  local project_id = args and args.project_id
  local cards = list_reopened(project_id)
  return { count = #cards, cards = cards }
end)
