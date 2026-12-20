-- webhook-notifier.lua
-- Opt-in outbound webhooks for board events (generic / Slack / Discord payloads).
--
-- Hooks: after_card_create, after_card_move, after_card_claim, after_comment_create
-- Routes:
--   PUT  /api/plugins/webhook-notifier/config  { url, format? }
--   GET  /api/plugins/webhook-notifier/status
-- KV: config, last_delivery
-- Requires EXISTAN_PLUGIN_HTTP_ALLOWLIST. Never fails board writes on delivery errors.
-- Ignores plugin-authored comments to avoid loops.

local function is_plugin_author(author_id)
  return type(author_id) == "string" and author_id:sub(1, 7) == "plugin:"
end

local function load_config()
  local cfg = existan.kv.get("config")
  if type(cfg) ~= "table" or type(cfg.url) ~= "string" or cfg.url == "" then
    return nil
  end
  local format = cfg.format or "generic"
  if format ~= "generic" and format ~= "slack" and format ~= "discord" then
    format = "generic"
  end
  return { url = cfg.url, format = format }
end

local function host_of(url)
  return (tostring(url):match("^https?://([^/]+)")) or "(unknown)"
end

local function build_payload(format, event, ctx)
  local card = ctx.card or {}
  local project = ctx.project or {}
  local actor = ctx.actor or {}
  local stamp = os.date("!%Y-%m-%dT%H:%M:%SZ")
  local summary = string.format(
    "[%s] %s · %s (%s) by %s",
    event,
    project.name or ("project " .. tostring(project.id or "?")),
    card.title or "(no title)",
    card.key or tostring(card.id or "?"),
    actor.name or "unknown"
  )

  if format == "slack" then
    return { text = summary }
  end
  if format == "discord" then
    return { content = summary }
  end

  local payload = {
    event = event,
    timestamp = stamp,
    project = { id = project.id, name = project.name, key = project.key },
    card = {
      id = card.id,
      key = card.key,
      title = card.title,
      column_id = card.column_id,
    },
    actor = {
      id = actor.id,
      name = actor.name,
      is_agent = actor.is_agent and true or false,
    },
  }
  if ctx.from_column then
    payload.from_column = { id = ctx.from_column.id, name = ctx.from_column.name }
  end
  if ctx.to_column then
    payload.to_column = { id = ctx.to_column.id, name = ctx.to_column.name }
  end
  if ctx.comment then
    payload.comment = {
      id = ctx.comment.id,
      body = ctx.comment.body,
    }
  end
  return payload
end

local function deliver(event, ctx)
  local cfg = load_config()
  if not cfg then
    return
  end
  local payload = build_payload(cfg.format, event, ctx)
  local res, err = existan.http.request({
    url = cfg.url,
    method = "POST",
    headers = { ["Content-Type"] = "application/json" },
    body = payload,
  })
  local delivery = {
    ok = false,
    status = nil,
    error = nil,
    event = event,
    timestamp = os.date("!%Y-%m-%dT%H:%M:%SZ"),
  }
  if not res then
    delivery.error = tostring(err or "request failed")
  else
    delivery.status = res.status
    delivery.ok = type(res.status) == "number" and res.status >= 200 and res.status < 300
    if not delivery.ok then
      delivery.error = "HTTP " .. tostring(res.status)
    end
  end
  existan.kv.set("last_delivery", delivery)
end

existan.on("after_card_create", function(ctx)
  deliver("card_create", ctx)
end)

existan.on("after_card_move", function(ctx)
  deliver("card_move", ctx)
end)

existan.on("after_card_claim", function(ctx)
  deliver("card_claim", ctx)
end)

existan.on("after_comment_create", function(ctx)
  if ctx.comment and is_plugin_author(ctx.comment.author_id) then
    return
  end
  deliver("comment_create", ctx)
end)

existan.route("PUT", "/config", function(req)
  local body = req.body or {}
  local url = body.url
  if type(url) ~= "string" or url == "" then
    return { status = 400, body = { error = "url is required" } }
  end
  local format = body.format or "generic"
  if format ~= "generic" and format ~= "slack" and format ~= "discord" then
    return { status = 400, body = { error = "format must be generic, slack, or discord" } }
  end
  existan.kv.set("config", { url = url, format = format })
  return {
    status = 200,
    body = {
      configured = true,
      format = format,
      host = host_of(url),
    },
  }
end)

existan.route("GET", "/status", function(_req)
  local cfg = load_config()
  local last = existan.kv.get("last_delivery")
  return {
    status = 200,
    body = {
      configured = cfg ~= nil,
      format = cfg and cfg.format or nil,
      host = cfg and host_of(cfg.url) or nil,
      last_delivery = last,
    },
  }
end)
