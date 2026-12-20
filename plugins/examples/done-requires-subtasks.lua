-- done-requires-subtasks.lua
-- Blocks moving a card to Done while it still has unchecked subtasks.
--
-- Hooks: before_card_move
-- Uses ctx.card.open_subtasks_count (and subtasks[].done) from the plugin context.
-- Customize: change the rejection message, or also gate other stage_type values.

local function is_done_column(col)
  if not col then
    return false
  end
  local name = string.lower(col.name or "")
  return name == "done" or col.stage_type == "done"
end

existan.on("before_card_move", function(ctx)
  if not is_done_column(ctx.to_column) then
    return true
  end
  local open = ctx.card.open_subtasks_count or 0
  if open > 0 then
    return false, string.format(
      "Complete %d open subtask%s before moving to Done.",
      open,
      open == 1 and "" or "s"
    )
  end
  return true
end)
