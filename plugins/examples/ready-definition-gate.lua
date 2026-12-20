-- ready-definition-gate.lua
-- Definition of Ready: require a meaningful description before active work / claim.
--
-- Hooks: before_card_create, before_card_move, before_card_claim
-- Config: MIN_DESC_LEN (default 10), REQUIRE_ESTIMATE (default false).
-- Applies when creating/moving into an active column, or when claiming any card.

local MIN_DESC_LEN = 10
local REQUIRE_ESTIMATE = false

local function trimmed(s)
  if type(s) ~= "string" then
    return ""
  end
  return (s:match("^%s*(.-)%s*$")) or ""
end

local function missing_ready(card)
  local missing = {}
  local desc = trimmed(card and card.description)
  if #desc < MIN_DESC_LEN then
    table.insert(
      missing,
      string.format("description of at least %d characters", MIN_DESC_LEN)
    )
  end
  if REQUIRE_ESTIMATE then
    local est = card and card.estimate
    if est == nil or est == "" then
      table.insert(missing, "an estimate")
    end
  end
  return missing
end

local function reject_if_not_ready(card, action)
  local missing = missing_ready(card)
  if #missing == 0 then
    return true
  end
  return false, string.format(
    "Definition of Ready not met for %s: need %s.",
    action,
    table.concat(missing, " and ")
  )
end

existan.on("before_card_create", function(ctx)
  if not ctx.to_column or ctx.to_column.stage_type ~= "active" then
    return true
  end
  return reject_if_not_ready(ctx.card, "creating in an active column")
end)

existan.on("before_card_move", function(ctx)
  if not ctx.to_column or ctx.to_column.stage_type ~= "active" then
    return true
  end
  if ctx.from_column and ctx.from_column.id == ctx.to_column.id then
    return true
  end
  return reject_if_not_ready(ctx.card, "moving to an active column")
end)

existan.on("before_card_claim", function(ctx)
  return reject_if_not_ready(ctx.card, "claiming")
end)
