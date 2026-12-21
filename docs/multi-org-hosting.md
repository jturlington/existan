# Multi-org hosting (single server)

Run many isolated Existan workspaces on one Ubuntu/Debian box. Each org gets its own hardened container, SQLite database, plugins directory, and HTTPS subdomain. Backblaze B2 credentials stay on the host — never inside tenant containers.

## Architecture

```
                    Internet
                       |
                  *.BASE_DOMAIN
                       |
              [ Caddy :80/:443 ]
                       |
        +--------------+---------------+
        |              |               |
   org network    org network     127.0.0.1:8890
   (internal)     (internal)      provisioner
        |              |
   existan-acme   existan-beta
   /data /plugins /data /plugins
        \              /
         \            /
      host bind mounts under /srv/existan/orgs/
                   |
            Litestream + rclone  -->  Backblaze B2
```

- **Isolation:** per-org Docker bridge network (`existan-org-<slug>`), internal by default so orgs cannot reach each other, the host, or cloud metadata.
- **Runtime:** gVisor `runsc` by default (`EXISTAN_RUNTIME`), plus `--read-only`, dropped caps, PID/memory/CPU limits.
- **TLS:** Caddy automatic HTTPS; org route files in `/etc/caddy/existan-orgs.d/<slug>.caddy`.
- **Backups:** host-side Litestream streams each `existan.db` to B2; nightly rclone sync for `plugins/`.

## Prerequisites

- Fresh Ubuntu 22.04+ / Debian 12+ server with a public IP
- DNS wildcard: `*.boards.example.com` A/AAAA → the server (and `signup.` if you enable the provisioner)
- Optional: Backblaze B2 bucket + application key (for continuous backups)

## One-command install

From a clone of this repo (as root):

```bash
sudo FORCE_COLOR=1 ./deploy/multi-org/install.sh \
  --base-domain boards.example.com \
  --acme-email ops@example.com \
  --enable-provisioner
```

Useful flags:

| Flag | Meaning |
| --- | --- |
| `--dry-run` | Print actions only |
| `--runtime runsc` | Docker runtime (default `runsc`) |
| `--image existan:latest` | Image name to build/use |
| `--skip-docker` / `--skip-gvisor` / `--skip-caddy` / `--skip-litestream` / `--skip-image` | Skip pieces on an already-prepared host |
| `--enable-provisioner` | Enable `existan-provisioner.service` |

Non-interactive secrets via env (written to chmod `600` files under `/etc/existan-host/`):

```bash
export B2_BUCKET=existan-backups
export B2_REGION=us-west-004
export B2_KEY_ID=...
export B2_APPLICATION_KEY=...
export PROVISIONER_INVITE_CODE='...'
export PROVISIONER_ADMIN_TOKEN='...'
```

Host layout after install:

| Path | Purpose |
| --- | --- |
| `/etc/existan-host/config.env` | Non-secret host settings |
| `/etc/existan-host/b2.env` | B2 keys (`600`) |
| `/etc/existan-host/provisioner.env` | Invite/admin tokens (`600`) |
| `/etc/existan-host/litestream.yml` | Generated replica list |
| `/srv/existan/orgs/<slug>/{data,plugins}` | Per-org bind mounts (UID `10001`) |
| `/etc/caddy/existan-orgs.d/*.caddy` | Per-org reverse proxy snippets |
| `/usr/local/bin/existan-org` | Org lifecycle CLI |

## `existan-org` CLI

```bash
existan-org create acme-co
existan-org list
existan-org status acme-co
existan-org logs acme-co
existan-org stop acme-co
existan-org start acme-co
existan-org restore acme-co
existan-org restore acme-co --timestamp 2026-03-01T15:04:05Z
existan-org upgrade-all
existan-org remove acme-co
existan-org remove acme-co --purge-data
```

Slug rules: `^[a-z0-9][a-z0-9-]{1,30}[a-z0-9]$`. Reserved: `www`, `api`, `admin`, `signup`, `status`, `mail`, and a few ops names.

Each `create`:

1. Makes `/srv/existan/orgs/<slug>/{data,plugins}` owned by UID `10001`
2. Creates network `existan-org-<slug>` (`--internal` unless that org sets `EXISTAN_PLUGIN_HTTP_ALLOWLIST` in `org.env`)
3. Starts `existan-<slug>` with hardened flags and `EXISTAN_AUTH=1` / `EXISTAN_COOKIE_SECURE=1`
4. Writes the Caddy route and reloads Caddy
5. Regenerates `litestream.yml` and reloads Litestream

Open `https://<slug>.<BASE_DOMAIN>` for Existan’s one-time Admin Setup.

### Plugin egress (optional)

By default plugins cannot make outbound HTTP (network is internal and `EXISTAN_PLUGIN_HTTP_ALLOWLIST` is unset). To allow specific hosts for one org:

```bash
# /srv/existan/orgs/acme-co/org.env
EXISTAN_PLUGIN_HTTP_ALLOWLIST=hooks.slack.com,api.github.com
```

Then recreate the org (`remove` without `--purge-data`, then `create`) so the network is non-internal and the allowlist is passed into the container.

## Backblaze B2 + Litestream

Litestream runs **on the host** (`litestream.service`), reading bind-mounted DB files. Org containers never see B2 keys.

Replica layout:

```text
s3://<B2_BUCKET>/orgs/<slug>/existan.db
endpoint: https://s3.<B2_REGION>.backblazeb2.com
```

After filling `/etc/existan-host/b2.env`:

```bash
sudo systemctl restart litestream
sudo systemctl status litestream
```

Plugins backup (nightly timer → rclone):

```bash
sudo systemctl start existan-plugins-backup.service
sudo systemctl list-timers existan-plugins-backup.timer
```

### Restore

```bash
# Latest replica
sudo existan-org restore acme-co

# Point-in-time
sudo existan-org restore acme-co --timestamp 2026-03-01T15:04:05Z
```

This stops the container, moves any local DB aside as `existan.db.pre-restore.<UTC>`, runs `litestream restore`, fixes ownership, and starts the container again.

## Self-serve provisioner

Optional UI + API on `127.0.0.1:8890`, proxied at `https://signup.<BASE_DOMAIN>`.

```bash
sudo systemctl enable --now existan-provisioner
```

- `GET /` — dark-default signup page with light-mode toggle (WCAG 2.1 AA)
- `POST /api/orgs` — JSON `{ "slug", "invite_code"? }` → `{ "slug", "url", "status": "created" }`
- `GET /api/health` — liveness

Auth: invite code (`PROVISIONER_INVITE_CODE`) and/or `Authorization: Bearer <PROVISIONER_ADMIN_TOKEN>`. Per-IP rate limiting applies either way. Creation shells out to `existan-org create` with an argv list (`shell=False`).

## Security notes

- Non-root image user UID `10001`; `--read-only` rootfs; writable only `/data`, `/plugins`, and `tmpfs /tmp`
- `--cap-drop=ALL`, `no-new-privileges`, `--pids-limit=128`, `--memory=256m`, `--cpus=1`
- Default runtime `runsc` (gVisor); set `EXISTAN_RUNTIME=runc` only if you accept weaker isolation
- Internal per-org networks; Caddy joins each network to reach the backend
- Backup credentials only in `/etc/existan-host/b2.env` and host rclone config

## Hardened image (local)

```bash
docker build -t existan:latest .
docker run --rm --read-only \
  --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  -v existan_data:/data -v existan_plugins:/plugins \
  -p 8765:8765 existan:latest
```

## Tests

```bash
./deploy/multi-org/tests/run_tests.sh
```

Covers shell syntax (and shellcheck when installed), stubbed CLI flows, provisioner auth/rate-limit/subprocess safety, and `cargo test` in `server-rs/`.
