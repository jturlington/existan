-- agent-done-evidence.lua
-- Agents must leave evidence before moving a card to Done; humans are unrestricted.
--
-- Hooks: after_comment_create, before_card_move
-- KV: evidence:<card_id> = true when a non-plugin comment contains evidence markers.
-- Markers: "evidence:", "verified:", "proof:" (case-insensitive) or http(s):// URL.

local function is_plugin_author(author_id)
  if type(author_id) ~= "string" then
    return false
  end
  return author_id:sub(1, 7) == "plugin:"
end

local function looks_like_evidence(body)
  if type(body) ~= "string" or body == "" then
    return false
  end
  local lower = string.lower(body)
  if lower:find("evidence:", 1, true)
      or lower:find("verified:", 1, true)
      or lower:find("proof:", 1, true) then
    return true
  end
  if lower:find("https://", 1, true) or lower:find("http://", 1, true) then
    return true
  end
  return false
end

existan.on("after_comment_create", function(ctx)
  local comment = ctx.comment
  if not comment or is_plugin_author(comment.author_id) then
    return
  end
  if looks_like_evidence(comment.body) then
    existan.kv.set("evidence:" .. tostring(comment.card_id), true)
  end
end)

existan.on("before_card_move", function(ctx)
  if not ctx.to_column or ctx.to_column.stage_type ~= "done" then
    return true
  end
  if not ctx.actor or not ctx.actor.is_agent then
    return true
  end
  local card_id = ctx.card and ctx.card.id
  if not card_id then
    return true
  end
  if existan.kv.get("evidence:" .. tostring(card_id)) then
    return true
  end
  return false,
    "Agents must post an evidence comment (e.g. 'Evidence: …' or a URL) before moving to Done."
end)
