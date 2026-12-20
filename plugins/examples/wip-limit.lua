-- wip-limit.lua
-- Enforces a Work-in-Progress limit on the "In Progress" column.
--
-- Hooks: before_card_move
-- Config: change WIP_LIMIT below (default 3).
-- Rejects moves into In Progress when that column already has >= WIP_LIMIT cards.
-- Customize: set WIP_LIMIT, or change is_wip_column() to target another column.

local WIP_LIMIT = 3

local function is_wip_column(col)
  if not col then
    return false
  end
  local name = string.lower(col.name or "")
  return name == "in progress" or col.stage_type == "active"
end

existan.on("before_card_move", function(ctx)
  if not is_wip_column(ctx.to_column) then
    return true
  end
  -- Already in the WIP column: allow reorders / no-ops.
  if ctx.from_column and ctx.from_column.id == ctx.to_column.id then
    return true
  end
  local count = ctx.to_column.card_count or 0
  if count >= WIP_LIMIT then
    return false, string.format(
      "In Progress is at WIP capacity (%d/%d). Finish or move a card out first.",
      count,
      WIP_LIMIT
    )
  end
  return true
end)
