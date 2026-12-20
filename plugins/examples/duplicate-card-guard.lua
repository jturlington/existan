-- duplicate-card-guard.lua
-- Rejects creating a card whose normalized title matches any open (non-Done) card.
--
-- Hooks: before_card_create
-- Uses existan.cards.list + existan.projects.columns to skip Done-stage cards.
-- Customize: change normalize_title() rules if needed.

local function normalize_title(title)
  local t = string.lower(title or "")
  t = t:gsub("%s+", " ")
  t = (t:match("^%s*(.-)%s*$")) or t
  t = t:gsub("[%p]+$", "")
  t = (t:match("^%s*(.-)%s*$")) or t
  return t
end

local function done_column_ids(project_id)
  local done = {}
  local columns = existan.projects.columns(project_id) or {}
  for _, col in ipairs(columns) do
    if col.stage_type == "done" then
      done[col.id] = true
    end
  end
  return done
end

existan.on("before_card_create", function(ctx)
  local project_id = ctx.project and ctx.project.id
  if not project_id then
    return true
  end
  local needle = normalize_title(ctx.card and ctx.card.title)
  if needle == "" then
    return true
  end
  local done_ids = done_column_ids(project_id)
  local cards = existan.cards.list(project_id) or {}
  for _, card in ipairs(cards) do
    if not done_ids[card.column_id] then
      if normalize_title(card.title) == needle then
        local key = card.key or tostring(card.id)
        return false, string.format(
          "Duplicate of open card %s (same title). Finish or rename the existing card first.",
          key
        )
      end
    end
  end
  return true
end)
