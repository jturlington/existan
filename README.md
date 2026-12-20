<div align="center">
<h1>Existan</h1>
<p><strong>Single-binary Kanban built for agentic and human coexistence.</strong></p>
<p>
<a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue?style=flat" alt="License: MIT" /></a>&nbsp;
<img src="https://img.shields.io/badge/Rust-axum%20%2B%20tokio-dea584?style=flat&logo=rust&logoColor=white" alt="Rust" />&nbsp;
<img src="https://img.shields.io/badge/UI-SolidJS%20%2B%20Tailwind-2c4f7c?style=flat&logo=solid&logoColor=white" alt="SolidJS" />&nbsp;
<img src="https://img.shields.io/badge/DB-SQLite%20WAL-003B57?style=flat&logo=sqlite&logoColor=white" alt="SQLite WAL" />&nbsp;
<img src="https://img.shields.io/badge/MCP-Streamable%20HTTP-0ea5e9?style=flat" alt="MCP" />&nbsp;
<img src="https://img.shields.io/badge/a11y-WCAG%202.1%20AA-22c55e?style=flat" alt="WCAG 2.1 AA" />
</p>
<p>
<a href="#quick-start">Quick Start</a> ·
<a href="#connect-an-ai-agent">MCP Agents</a> ·
<a href="#features">Features</a> ·
<a href="#configuration">Configuration</a>
</p>
</div>

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/demo/existan-board-dark.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/demo/existan-board-light.png" />
  <img src="docs/demo/existan-board-dark.png" alt="Existan Kanban board" width="100%" />
</picture>

<p align="center"><em>One binary. Embedded UI. Bundled SQLite. Built-in MCP.</em></p>

<details>
<summary><strong>Agents · MCP modal</strong> &amp; light theme</summary>
<br />
<p align="center">
<img src="docs/demo/existan-agents-mcp.png" alt="Agents modal with MCP config and onboarding prompt" width="80%" />
</p>
<p align="center">
<img src="docs/demo/existan-board-light.png" alt="Existan board in light mode" width="80%" />
</p>
</details>

## Why Existan

Humans and AI agents share one board cleanly.

Atomic SQLite card claims stop double-work. A Streamable HTTP MCP server ships at `POST /mcp`. There is no external database to run.

## Features

| Area | Details |
| --- | --- |
| **Claims / leases** | Atomic `claim` · `release` · `claim-next` with live claim pills |
| **MCP server** | 13 tools + one-click **Copy MCP config** & **Copy Agent Prompt** |
| **Search** | Datadog-style `field:value` typeahead and badge filters |
| **Metadata** | Install-level custom fields for projects and cards |
| **Projects** | Per-user ordering, hide, and archive |
| **Board** | Tags, assignees, subtasks, comments, dependencies |
| **Metrics** | Throughput, cycle time, CFD-style summaries |
| **Auth** | Argon2id, roles, invites · HMAC webhooks (`X-Existan-*`) |
| **A11y** | WCAG 2.1 AA dark & light themes |

## Quick Start

Requires [Rust](https://rustup.rs) and Node.js 20+.

```bash
git clone https://github.com/YOUR_ORG/existan.git
cd existan
cd web && npm install && npm run build && cd ../server-rs
cargo run --release
```

Open **http://127.0.0.1:8765** — loopback runs as `local@existan.local` (admin) unless `EXISTAN_AUTH=1`.

```bash
./run.sh --no-pull          # Linux / macOS
.\run.ps1 -NoPull           # Windows PowerShell
docker compose up -d --build
```

Docker data lives in `existan_data` → `/data/existan.db` (auth on by default).

## Connect an AI Agent

1. **Agents** → create an agent → copy the `existan_ag_…` token  
2. Paste into your MCP client (or click **Copy MCP config**):

```json
{
  "mcpServers": {
    "existan": {
      "url": "http://127.0.0.1:8765/mcp",
      "headers": {
        "Authorization": "Bearer existan_ag_YOUR_TOKEN"
      }
    }
  }
}
```

3. Optional: **Copy Agent Prompt** for claim etiquette and workflow notes

<details>
<summary><strong>MCP tools (13)</strong></summary>

`list_projects` · `list_columns` · `list_cards` · `get_card` · `create_card` · `update_card` · `move_card` · `add_comment` · `claim_card` · `release_card` · `claim_next_card` · `list_custom_fields` · `get_metrics`

</details>

Same bearer token works on `/api/*` — [docs/agent-api.md](docs/agent-api.md).

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `EXISTAN_HOST` | `127.0.0.1` | Bind address (`0.0.0.0` in Docker) |
| `EXISTAN_PORT` | `8765` | HTTP port |
| `EXISTAN_DB_PATH` | `existan.db` | SQLite path (`/data/existan.db` in Docker) |
| `EXISTAN_AUTH` | *(auto)* | `1` force login · `0` force open · unset = auth off loopback |
| `EXISTAN_COOKIE_SECURE` | *(auto)* | `1` force Secure cookies (or `X-Forwarded-Proto: https`) |
| `EXISTAN_WEB_DIST` | *(unset)* | Disk UI override; else embedded `web/dist` |
| `NO_COLOR` | *(unset)* | Disable ANSI logs |
| `FORCE_COLOR` | *(unset)* | Force ANSI logs |

## Development

```bash
cd web && npm install && npm run build && npx tsc --noEmit
cd ../server-rs && cargo test --locked
cd .. && python3 check_contrast.py   # 68/68 AA
```

## License

[MIT](LICENSE) © 2026 Jon Turlington
