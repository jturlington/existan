-- auto-triage.lua
-- On card create, keyword-scan title/description and auto-tag + comment.
--
-- Hooks: after_card_create
-- Keywords (case-insensitive): bug, urgent, security, docs
-- Uses existan.cards.add_tag / existan.comments.add (after-hooks; recursion-safe).
-- Customize: edit KEYWORDS map, or add existan.cards.update for other fields.

local KEYWORDS = {
  { needle = "bug", tag = "bug" },
  { needle = "urgent", tag = "urgent" },
  { needle = "security", tag = "security" },
  { needle = "docs", tag = "docs" },
}

existan.on("after_card_create", function(ctx)
  local title = string.lower(ctx.card.title or "")
  local desc = string.lower(ctx.card.description or "")
  local haystack = title .. "\n" .. desc
  local matched = {}

  for _, rule in ipairs(KEYWORDS) do
    if string.find(haystack, rule.needle, 1, true) then
      table.insert(matched, rule.tag)
      existan.cards.add_tag(ctx.card.id, rule.tag)
    end
  end

  if #matched == 0 then
    return
  end

  -- Also touch the card via update so triage is visible in metadata.
  existan.cards.update(ctx.card.id, {
    metadata = { auto_triage = matched },
  })

  existan.comments.add(
    ctx.card.id,
    "Auto-triage: tagged " .. table.concat(matched, ", ") .. " based on title/description keywords."
  )
end)
