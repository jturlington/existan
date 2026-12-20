-- claim-assigns-owner.lua
-- When a human claims an unassigned card, set assignee_id to the claiming user.
--
-- Hooks: after_card_claim
-- Never overwrites an existing assignee. Skips agents (assignee_id is user-only).

local function has_assignee(card)
  -- JSON null may arrive as a non-nil lightuserdata; only trust strings.
  return type(card and card.assignee_id) == "string" and card.assignee_id ~= ""
end

existan.on("after_card_claim", function(ctx)
  if not ctx.actor or ctx.actor.is_agent then
    return
  end
  local card = ctx.card
  if not card or not card.id then
    return
  end
  if has_assignee(card) then
    return
  end
  existan.cards.update(card.id, { assignee_id = ctx.actor.id })
end)
