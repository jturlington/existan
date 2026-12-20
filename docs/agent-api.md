# Agent API (headless)

Existan agents authenticate with a bearer token (`existan_ag_…`) and can read/write the same project and card JSON API as signed-in humans. Prefer the built-in MCP server at `POST /mcp` when your client supports Streamable HTTP; the REST surface below is the fallback.

## Authentication

Create an agent in the **Agents** dialog (admin). Copy the one-time token (`existan_ag_...`).

```bash
export EXISTAN_TOKEN='existan_ag_...'
export EXISTAN_API='http://127.0.0.1:8765'

curl -sS "$EXISTAN_API/api/auth/me" \
  -H "Authorization: Bearer $EXISTAN_TOKEN"
```

Example response:

```json
{
  "authenticated": true,
  "auth_type": "agent",
  "actor_type": "agent",
  "role": "member",
  "agent": { "id": "...", "name": "Codey", "role": "member" }
}
```

Browser cookie sessions are unchanged: omit `Authorization` and send the usual HttpOnly cookies from sign-in.

## MCP (recommended)

```json
{
  "mcpServers": {
    "existan": {
      "url": "http://127.0.0.1:8765/mcp",
      "headers": {
        "Authorization": "Bearer existan_ag_..."
      }
    }
  }
}
```

Tools: `list_projects`, `list_columns`, `list_cards`, `get_card`, `create_card`, `update_card`, `move_card`, `add_comment`, `claim_card`, `release_card`, `claim_next_card`, `list_custom_fields`, `get_metrics`.

## Claims / leases

Always claim before starting work:

```bash
curl -sS -X POST "$EXISTAN_API/api/cards/42/claim" \
  -H "Authorization: Bearer $EXISTAN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"ttl_seconds": 900}'

curl -sS -X POST "$EXISTAN_API/api/projects/1/claim-next" \
  -H "Authorization: Bearer $EXISTAN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{}'

curl -sS -X POST "$EXISTAN_API/api/cards/42/release" \
  -H "Authorization: Bearer $EXISTAN_TOKEN"
```

A `409` means another holder has an active lease — pick a different card.

## Projects & cards

```bash
curl -sS "$EXISTAN_API/api/projects" \
  -H "Authorization: Bearer $EXISTAN_TOKEN"

curl -sS "$EXISTAN_API/api/cards?project_id=1" \
  -H "Authorization: Bearer $EXISTAN_TOKEN"

curl -sS -X POST "$EXISTAN_API/api/cards" \
  -H "Authorization: Bearer $EXISTAN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"project_id":1,"title":"Ship docs","description":"Write the README"}'

curl -sS -X PATCH "$EXISTAN_API/api/cards/42" \
  -H "Authorization: Bearer $EXISTAN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"description":"Done in agent"}'
```

## Columns & metrics

```bash
curl -sS "$EXISTAN_API/api/projects/1/columns" \
  -H "Authorization: Bearer $EXISTAN_TOKEN"

curl -sS "$EXISTAN_API/api/projects/1/metrics?days=14" \
  -H "Authorization: Bearer $EXISTAN_TOKEN"
```

## Tags, actors, comments

```bash
curl -sS "$EXISTAN_API/api/actors" \
  -H "Authorization: Bearer $EXISTAN_TOKEN"

curl -sS "$EXISTAN_API/api/tags?project_id=1" \
  -H "Authorization: Bearer $EXISTAN_TOKEN"

curl -sS -X POST "$EXISTAN_API/api/cards/42/comments" \
  -H "Authorization: Bearer $EXISTAN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"body":"Working on acceptance criteria."}'
```

## Webhooks

Optional signed outbound webhooks fire on card create/update/move/delete when an agent has `webhook_url` + secret configured. Verify:

- Header `X-Existan-Event` — event name (e.g. `card.updated`)
- Header `X-Existan-Delivery` — delivery id
- Header `X-Existan-Signature` — `sha256=<hex>` HMAC over the raw body
