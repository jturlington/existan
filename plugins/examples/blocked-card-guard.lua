-- blocked-card-guard.lua
-- Prevents claiming or advancing a card while it carries the "blocked" tag.
--
-- Hooks: before_card_claim, before_card_move
-- Blocks claim entirely, and blocks moves into In Progress or Done, until
-- the "blocked" tag is removed (existan.cards.remove_tag / UI).
-- Customize: change BLOCKED_TAG, or which destination columns are restricted.

local BLOCKED_TAG = "blocked"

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

local function is_restricted_destination(col)
  if not col then
    return false
  end
  local name = string.lower(col.name or "")
  if name == "in progress" or name == "done" then
    return true
  end
  return col.stage_type == "active" or col.stage_type == "done"
end

existan.on("before_card_claim", function(ctx)
  if has_tag(ctx.card, BLOCKED_TAG) then
    return false, "Card is tagged 'blocked'. Remove the blocked tag before claiming."
  end
  return true
end)

existan.on("before_card_move", function(ctx)
  if not has_tag(ctx.card, BLOCKED_TAG) then
    return true
  end
  if is_restricted_destination(ctx.to_column) then
    return false, "Card is tagged 'blocked'. Remove the blocked tag before moving to In Progress or Done."
  end
  return true
end)
