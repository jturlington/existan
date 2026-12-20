# existan (Rust + SQLite)

Local-first backend for **Existan**: a **single standalone binary** with the SolidJS UI embedded at compile time, plus an optional one-shot `import-supabase` CLI for migrating an older PostgREST deployment.

## Requirements

- Rust toolchain (`rustup` / `cargo`)
- Node.js (to build `web/` **before** compiling the server, so `web/dist` can be embedded)

## Build (embed UI)

`existan` compiles `../web/dist` into the binary via `include_dir`. Build the frontend first:

```bash
cd ../web && npm install && npm run build && cd ../server-rs
cargo build --release
```

Binary: `target/release/existan` — no `web/` folder required at runtime.

If `web/dist/index.html` is missing, `build.rs` writes a tiny HTML stub so the crate still compiles, and emits a cargo warning. Always run `npm run build` in `web/` before release builds or `cargo test` so embed/static tests see the real UI.

## Run

From the repo root:

```bash
./run.sh --no-pull
# Windows: .\run.ps1 -NoPull
```

Or directly:

```bash
cargo run --release
```

Open [http://127.0.0.1:8765](http://127.0.0.1:8765). Loopback binds auto-authenticate as `local@existan.local` (admin) unless `EXISTAN_AUTH=1`. Non-loopback hosts (and Docker) enable login, first-run admin setup, roles, and invite links. Agent APIs accept `Authorization: Bearer existan_ag_…`.

Launcher flags (`run.sh` / `run.ps1`):

| Flag | Meaning |
| --- | --- |
| `--build-web` / `-BuildWeb` | Rebuild `web/dist` before compiling the server |
| `--rebuild` / `-Rebuild` | Force `cargo build --release` |
| `--dev-web-dist` / `-DevWebDist` | Set `EXISTAN_WEB_DIST` to `web/dist` for live disk serving |
| `--db` / `-DbPath`, `--host` / `-HostAddress`, `--port` / `-Port` | SQLite path / bind address |

## Environment

| Variable | Default | Meaning |
| --- | --- | --- |
| `EXISTAN_DB_PATH` | `existan.db` | SQLite database file |
| `EXISTAN_WEB_DIST` | *(unset)* | If set to an **existing directory**, serve UI from disk; otherwise use the **embedded** `web/dist` |
| `EXISTAN_HOST` | `127.0.0.1` | Bind address |
| `EXISTAN_PORT` | `8765` | Bind port |
| `EXISTAN_AUTH` | *(auto)* | `1`/`true` forces auth; `0`/`false` forces open local admin; unset enables auth when host is not loopback |
| `EXISTAN_COOKIE_SECURE` | *(auto)* | `1` forces `Secure` session cookies (also set when `X-Forwarded-Proto: https`) |
| `NO_COLOR` | *(unset)* | Disable ANSI colors in the startup banner + access/domain logs |
| `FORCE_COLOR` | *(unset)* | Force ANSI colors even when stderr is not a TTY |

SQLite is opened with `PRAGMA journal_mode=WAL`, `PRAGMA foreign_keys=ON`, and `PRAGMA synchronous=NORMAL`.

## Card claims / leases

- `POST /api/cards/{id}/claim` — single conditional SQLite `UPDATE` (claim or renew); `409` if held by someone else
- `POST /api/cards/{id}/release` — holder or admin; idempotent when already free
- `POST /api/projects/{id}/claim-next` — `BEGIN IMMEDIATE` select+claim of the next unclaimed non-blocked card
- Moving a card into a `done` stage column clears its lease
- Card JSON includes `claimed_by`, `claimed_by_label`, `claimed_at`, `lease_expires_at`, and `is_claimed`

## MCP (Streamable HTTP)

`POST /mcp` is a built-in JSON-RPC 2.0 MCP server (agent bearer token required). Tools call domain logic directly. `GET /mcp` returns `405` with endpoint info. The Agents UI includes a copyable MCP config snippet and an Agent Onboarding Prompt.

## Import from Supabase

One-shot PostgREST importer (service role; never hardcode secrets):

```bash
export SUPABASE_URL=https://YOUR_PROJECT.supabase.co
export SUPABASE_SERVICE_ROLE_KEY=...
./target/release/existan import-supabase --db ./existan.db
```

Env fallbacks: `EXISTAN_DB_PATH`, `SUPABASE_URL`, `SUPABASE_SERVICE_ROLE_KEY`.

## Health

`GET /api/health` → `{ "ok": true, "engine": "rust-sqlite", "journal_mode": "wal" }`

## Tests

```bash
cd ../web && npm run build && cd ../server-rs
cargo test --locked
```
