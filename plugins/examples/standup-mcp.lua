-- standup-mcp.lua
-- Standup summary via custom MCP tool and matching HTTP route.
--
-- MCP: standup_summary { project_id }
-- Routes: GET /api/plugins/standup-mcp/summary?project_id=1
-- Groups cards into In Progress, Blocked (tagged), and Done.
-- Customize: change column matching, or add more sections (e.g. To Do).

local function has_tag(card, name)
  if not card or not card.tags then
    return false
  end
  local want = string.lower(name)
  for _, tag in ipairs(card.tags) do
    if string.lower(tag.name or "") == want then
      return true
    end
  end
  return false
end

local function column_bucket(col)
  if not col then
    return nil
  end
  local name = string.lower(col.name or "")
  if name == "in progress" or col.stage_type == "active" then
    return "in_progress"
  end
  if name == "done" or col.stage_type == "done" then
    return "done"
  end
  return nil
end

local function summarize(project_id)
  project_id = tonumber(project_id)
  if not project_id or project_id <= 0 then
    return nil, "project_id is required"
  end

  local columns = existan.projects.columns(project_id)
  local col_by_id = {}
  for _, col in ipairs(columns) do
    col_by_id[col.id] = col
  end

  local cards = existan.cards.list(project_id)
  local in_progress = {}
  local blocked = {}
  local done = {}

  for _, card in ipairs(cards) do
    local entry = {
      id = card.id,
      key = card.key,
      title = card.title,
      claimed_by = card.claimed_by,
    }
    if has_tag(card, "blocked") then
      table.insert(blocked, entry)
    end
    local col = col_by_id[card.column_id]
    local bucket = column_bucket(col)
    if bucket == "in_progress" then
      table.insert(in_progress, entry)
    elseif bucket == "done" then
      table.insert(done, entry)
    end
  end

  -- Mark list fields as JSON arrays so empty results serialize as [] not {}.
  return {
    project_id = project_id,
    in_progress = existan.array(in_progress),
    blocked = existan.array(blocked),
    done = existan.array(done),
    counts = {
      in_progress = #in_progress,
      blocked = #blocked,
      done = #done,
    },
  }
end

existan.mcp_tool({
  name = "standup_summary",
  description = "Summarize In Progress, Blocked, and Done cards for a project",
  input_schema = {
    type = "object",
    properties = {
      project_id = { type = "integer", description = "Project id" },
    },
    required = { "project_id" },
  },
}, function(args, ctx)
  local summary, err = summarize(args and args.project_id)
  if not summary then
    return nil, err
  end
  summary.requested_by = ctx and ctx.actor and ctx.actor.name or nil
  return summary
end)

existan.route("GET", "/summary", function(req)
  local project_id = req.query and req.query.project_id
  local summary, err = summarize(project_id)
  if not summary then
    return { status = 400, body = { error = err or "bad request" } }
  end
  return { status = 200, body = summary }
end)
