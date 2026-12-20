-- dependency-gate.lua
-- Blocks claim / advance while open blockers remain (blocked_by_open_count > 0).
--
-- Hooks: before_card_claim, before_card_move
-- Moving back to backlog (To Do) is always allowed.
-- Customize: also gate relates_to, or allow claim while blocked.

local function is_restricted_destination(col)
  if not col then
    return false
  end
  return col.stage_type == "active" or col.stage_type == "done"
end

existan.on("before_card_claim", function(ctx)
  local n = (ctx.card and ctx.card.blocked_by_open_count) or 0
  if n > 0 then
    return false, string.format(
      "Card is blocked by %d open dependenc%s. Finish blockers first.",
      n,
      n == 1 and "y" or "ies"
    )
  end
  return true
end)

existan.on("before_card_move", function(ctx)
  local n = (ctx.card and ctx.card.blocked_by_open_count) or 0
  if n <= 0 then
    return true
  end
  if is_restricted_destination(ctx.to_column) then
    return false, string.format(
      "Card is blocked by %d open dependenc%s. Finish blockers before advancing.",
      n,
      n == 1 and "y" or "ies"
    )
  end
  return true
end)
