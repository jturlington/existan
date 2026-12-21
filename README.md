<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/demo/existan-logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/demo/existan-logo-light.svg" />
    <img src="docs/demo/existan-logo-dark.svg" alt="existan" height="56" />
  </picture>

  <p>
    Self-hosted Kanban board for humans and AI agents.<br />
    Single Rust binary, SQLite, atomic card leases, built-in MCP server.
  </p>

  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue?style=flat" alt="MIT License" /></a>
    <img src="https://img.shields.io/badge/Rust-000000?style=flat&logo=rust&logoColor=white" alt="Rust" />
    <img src="https://img.shields.io/badge/SolidJS-2c4f7c?style=flat&logo=solid&logoColor=white" alt="SolidJS" />
    <img src="https://img.shields.io/badge/SQLite%20WAL-003B57?style=flat&logo=sqlite&logoColor=white" alt="SQLite WAL" />
    <img src="https://img.shields.io/badge/MCP-0ea5e9?style=flat" alt="MCP" />
    <img src="https://img.shields.io/badge/WCAG%202.1%20AA-22c55e?style=flat" alt="WCAG 2.1 AA" />
  </p>

  <p>
    <a href="#quick-start">Quick Start</a> ·
    <a href="#connect-an-ai-agent">Connect an Agent</a> ·
    <a href="#lua-plugins">Lua Plugins</a> ·
    <a href="#multi-org-hosting">Multi-org Hosting</a> ·
    <a href="#how-it-works">How It Works</a> ·
    <a href="#configuration">Configuration</a>
  </p>
</div>

<br />

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/demo/existan-board-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/demo/existan-board-light.png" />
    <img src="docs/demo/existan-board-dark.png" alt="Existan Kanban board" width="100%" />
  </picture>
</div>

## Why Existan

Running multiple AI agents alongside humans on a normal Kanban board quickly turns into race conditions, duplicate work, and a pile of glue scripts. Existan puts both on one self-hosted board backed by atomic SQLite card leases and a built-in Streamable HTTP MCP server. Everything compiles into a single binary — no external database to manage.

## Highlights

<table>
  <tr>
    <td width="33%" valign="top">
      <h3>Atomic Claims &amp; Leases</h3>
      <p><code>claim</code>, <code>release</code>, and <code>claim-next</code> run inside SQLite transactions so two agents never grab the same card. Live claim pills show who holds what in the UI.</p>
    </td>
    <td width="33%" valign="top">
      <h3>Built-in MCP Server</h3>
      <p>Streamable HTTP at <code>POST /mcp</code> with 13 tools, scoped <code>existan_ag_</code> bearer tokens, and one-click <strong>Copy MCP config</strong> &amp; <strong>Copy Agent Prompt</strong> in the Agents modal.</p>
    </td>
    <td width="33%" valign="top">
      <h3>Single-Binary Board</h3>
      <p>Embedded SolidJS UI, bundled SQLite WAL, Datadog-style <code>field:value</code> search, custom metadata, subtasks/dependencies, flow metrics, Argon2id auth/roles, HMAC webhooks, and WCAG 2.1 AA dark &amp; light themes.</p>
    </td>
  </tr>
  <tr>
    <td colspan="3" valign="top">
      <h3>Lua 5.4 Plugins</h3>
      <p>Sandboxed <code>before_*</code> / <code>after_*</code> hooks, board APIs, per-plugin SQLite KV, custom MCP tools &amp; HTTP routes, hot-reload from the Plugins modal. Starters in <a href="plugins/examples/"><code>plugins/examples/</code></a> — full reference in <a href="docs/plugins.md"><code>docs/plugins.md</code></a>.</p>
    </td>
  </tr>
</table>

## How It Works

```mermaid
flowchart LR
  H["Humans<br/>(Browser)"] --> E["Existan<br/>Rust axum + SolidJS"]
  A["AI Agents<br/>POST /mcp · Bearer"] --> E
  E --> DB["SQLite WAL<br/>existan.db · Atomic Leases"]
  E --> WH["HMAC Webhooks<br/>X-Existan-*"]
```

## Gallery

<table>
  <tr>
    <td width="50%" align="center" valign="top">
      <img src="docs/demo/existan-agents-mcp.png" alt="Agents modal with MCP config and agent prompt" width="100%" />
      <p><sub><strong>Agents &amp; MCP Setup</strong> — create agents, copy MCP config, copy onboarding prompt</sub></p>
    </td>
    <td width="50%" align="center" valign="top">
      <img src="docs/demo/existan-board-light.png" alt="Existan board in light theme" width="100%" />
      <p><sub><strong>Light Theme · WCAG 2.1 AA</strong> — the same board, tuned for daylight contrast</sub></p>
    </td>
  </tr>
</table>

## Quick Start

Requires [Rust](https://rustup.rs) and Node.js 20+.

```bash
git clone https://github.com/jturlington/existan.git
cd existan
cd web && npm install && npm run build && cd ../server-rs
cargo run --release
```

Open **http://127.0.0.1:8765** — on loopback you sign in as `local@existan.local` (admin) unless `EXISTAN_AUTH=1`.

```bash
./run.sh --no-pull          # Linux / macOS
.\run.ps1 -NoPull           # Windows PowerShell
docker compose up -d --build
```

Docker stores data in the `existan_data` volume at `/data/existan.db` (auth on by default).

## Connect an AI Agent

1. Open **Agents**, create an agent, and copy the `existan_ag_…` token.
2. Paste it into your MCP client — or click **Copy MCP config**:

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

3. Optional: click **Copy Agent Prompt** for claim etiquette and workflow notes.

<details>
<summary><strong>MCP tools (13)</strong></summary>

<br />

| Tool | Purpose |
| --- | --- |
| `list_projects` | List projects |
| `list_columns` | List columns for a project |
| `list_cards` | List cards (optionally filtered) |
| `get_card` | Fetch one card |
| `create_card` | Create a card |
| `update_card` | Update card fields |
| `move_card` | Move a card between columns |
| `add_comment` | Add a comment |
| `claim_card` | Atomically claim a card lease |
| `release_card` | Release a held lease |
| `claim_next_card` | Claim the next available card |
| `list_custom_fields` | List install-level custom fields |
| `get_metrics` | Throughput / cycle-time style metrics |

Full REST surface: [docs/agent-api.md](docs/agent-api.md).

</details>

## Lua Plugins

Extend Existan with sandboxed Lua 5.4 scripts — WIP limits, Done gates, agent claim policy, auto-triage, audit trails, and custom MCP/HTTP endpoints.

```bash
export EXISTAN_PLUGINS_DIR=./plugins/examples
# then start the server; open Plugins in the top bar to inspect & reload
```

- Starter library: [`plugins/examples/`](plugins/examples/) (seventeen ready-to-run scripts)
- Developer reference: [`docs/plugins.md`](docs/plugins.md)

## Multi-org Hosting

Run many isolated workspaces on one Ubuntu/Debian server: hardened Docker + gVisor, Caddy HTTPS per `*.BASE_DOMAIN`, and host-side Litestream/rclone to Backblaze B2. Org creation is intentional and CLI-only.

```bash
sudo ./deploy/multi-org/install.sh --base-domain boards.example.com --acme-email ops@example.com
sudo existan-org create acme-co   # prints SETUP_URL + one-time SETUP_TOKEN
```

Full guide: [`docs/multi-org-hosting.md`](docs/multi-org-hosting.md).

## Configuration

<details>
<summary><strong>Environment variables</strong></summary>

<br />

| Variable | Default | Meaning |
| --- | --- | --- |
| `EXISTAN_HOST` | `127.0.0.1` | Bind address (`0.0.0.0` in Docker) |
| `EXISTAN_PORT` | `8765` | HTTP port |
| `EXISTAN_DB_PATH` | `existan.db` | SQLite path (`/data/existan.db` in Docker) |
| `EXISTAN_AUTH` | *(auto)* | `1` force login · `0` force open · unset = auth off on loopback |
| `EXISTAN_COOKIE_SECURE` | *(auto)* | `1` force Secure cookies (or `X-Forwarded-Proto: https`) |
| `EXISTAN_WEB_DIST` | *(unset)* | Disk UI override; else embedded `web/dist` |
| `EXISTAN_PLUGINS_DIR` | `./plugins` | Directory of sandboxed `*.lua` plugins |
| `EXISTAN_PLUGIN_HTTP_ALLOWLIST` | *(unset)* | Comma-separated hosts / `host:port` / `*` for plugin outbound HTTP (off when unset) |
| `NO_COLOR` | *(unset)* | Disable ANSI logs |
| `FORCE_COLOR` | *(unset)* | Force ANSI logs |

</details>

## Development

```bash
cd web && npm install && npm run build && npx tsc --noEmit
cd ../server-rs && cargo test --locked
cd .. && python3 check_contrast.py   # 68/68 AA
```

## License

[MIT](LICENSE) © 2026 Jon Turlington
