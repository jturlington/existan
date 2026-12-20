-- agent-tag-gate.lua
-- Agents may only claim cards tagged "agent-ready"; humans can claim freely.
--
-- Hooks: before_card_claim
-- Uses ctx.actor.is_agent from the plugin context.
-- Customize: change REQUIRED_TAG, or also gate before_card_move for agents.

local REQUIRED_TAG = "agent-ready"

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

existan.on("before_card_claim", function(ctx)
  if not ctx.actor or not ctx.actor.is_agent then
    return true
  end
  if has_tag(ctx.card, REQUIRED_TAG) then
    return true
  end
  return false, string.format(
    "Agents may only claim cards tagged '%s'.",
    REQUIRED_TAG
  )
end)
