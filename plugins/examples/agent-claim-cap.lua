-- agent-claim-cap.lua
-- Caps concurrent active claims per project for AI agents (humans unrestricted).
--
-- Hooks: before_card_claim
-- Config: MAX_CLAIMS (default 2).
-- Counts cards with claimed_by == "agent:" .. actor.id and an unexpired lease.
-- Renewing a card the agent already holds is always allowed.

local MAX_CLAIMS = 2

local function normalize_ts(s)
  if type(s) ~= "string" then
    return ""
  end
  return s:match("^%d+%-%d+%-%d+T%d+:%d+:%d+") or s
end

local function lease_active(expires)
  if type(expires) ~= "string" or expires == "" then
    return false
  end
  local now = normalize_ts(os.date("!%Y-%m-%dT%H:%M:%SZ"))
  return normalize_ts(expires) >= now
end

existan.on("before_card_claim", function(ctx)
  if not ctx.actor or not ctx.actor.is_agent then
    return true
  end
  local project_id = ctx.project and ctx.project.id
  local card = ctx.card
  if not project_id or not card then
    return true
  end

  local holder = "agent:" .. tostring(ctx.actor.id)
  if card.claimed_by == holder and lease_active(card.lease_expires_at) then
    return true -- renew existing claim
  end

  local held = existan.cards.list(project_id, { claimed_by = holder }) or {}
  local active = 0
  for _, c in ipairs(held) do
    if lease_active(c.lease_expires_at) then
      active = active + 1
    end
  end

  if active >= MAX_CLAIMS then
    return false, string.format(
      "Agent claim cap reached (%d/%d) for this project. Release a card first.",
      active,
      MAX_CLAIMS
    )
  end
  return true
end)
