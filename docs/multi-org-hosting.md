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
   org network    org network     unix socket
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

- **Isolation:** per-org Docker bridge network (`existan-org-<slug>`), created with `--internal` by default (plus `com.docker.network.bridge.gateway_mode_ipv4=isolated` when Docker >= 27 supports it). `--internal` removes the container's route to the outside world: there is no NAT/default gateway, so orgs cannot reach the internet or cloud metadata (169.254.169.254). It is **not** a complete host firewall by itself: Docker still gives the bridge a gateway address on the host, and an internal network does not stop traffic to host-bound services on that address on every Docker/kernel combination. `existan-org` therefore also installs host firewall rules (below), and you should treat the firewall as required for any org with egress.
- **Runtime:** gVisor `runsc` by default (`EXISTAN_RUNTIME`), plus `--read-only`, dropped caps, PID/memory/CPU limits.
- **TLS:** Caddy automatic HTTPS; org route files in `/etc/caddy/existan-orgs.d/<slug>.caddy`.
- **Backups:** host-side Litestream streams each `existan.db` to B2; nightly rclone sync for `plugins/`.

## Prerequisites

- Fresh Ubuntu 22.04+ / Debian 12+ server with a public IP
- DNS wildcard: `*.boards.example.com` A/AAAA → the server (and `signup.` if you enable the provisioner)
- Prefer a **wildcard DNS-01** certificate (Caddy / Let's Encrypt) for `*.boards.example.com` so each new org does not create a separate Certificate Transparency log entry that reveals the slug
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

Signup security: with `--enable-provisioner` and no `PROVISIONER_INVITE_CODE`, the installer generates a random invite code into `/etc/existan-host/provisioner.env`. To deliberately run open signup set `PROVISIONER_ALLOW_OPEN=1` (rate-limited only; not recommended). The provisioner listens on the Unix socket `/run/existan-provisioner/provisioner.sock`, which is bind-mounted read-only into the Caddy container; the `signup.` Caddy site block is only written with `--enable-provisioner`.

Supply chain: `runsc` is verified against `runsc.sha512` (fails closed if unavailable; pin with `EXISTAN_RUNSC_RELEASE=<release>`); Litestream is verified against the release `.sha256` asset or `EXISTAN_LITESTREAM_SHA256`. Pin the org image with `EXISTAN_IMAGE_DIGEST=sha256:<64 hex>` (written to `config.env`; applied by `create` and `upgrade-all`) and the Caddy image with `EXISTAN_CADDY_IMAGE`. The installer runs with `umask 077` and creates `/etc/existan-host` as `0700`.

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
| `/srv/existan/orgs/<slug>/{data,plugins}` | Per-org bind mounts (UID `10001`); only these two dirs are chowned |
| `/srv/existan/orgs/<slug>/org.env` | Root-owned `0600`; only `EXISTAN_PLUGIN_HTTP_ALLOWLIST` is parsed (never sourced) |
| `/srv/existan/orgs/<slug>/org.meta` | Root-owned `0600`; org `uuid` (B2 prefix) and one-time admin `setup_token` |
| `/etc/caddy/existan-orgs.d/*.caddy` | Per-org reverse proxy snippets |
| `/usr/local/bin/existan-org` | Org lifecycle CLI |

## `existan-org` CLI

```bash
existan-org create acme-co
existan-org create acme-co --reuse-data   # adopt an existing org dir
existan-org firewall --all                # re-apply host firewall rules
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

1. Refuses if `/srv/existan/orgs/<slug>` already exists (pass `--reuse-data` to adopt it); makes `data/` and `plugins/` owned by UID `10001`, everything else root-owned
2. Mints a random org UUID and a 256-bit `EXISTAN_SETUP_TOKEN` (stored in `org.meta`, `0600`)
3. Creates network `existan-org-<slug>` (`--internal` unless that org sets `EXISTAN_PLUGIN_HTTP_ALLOWLIST` in `org.env`); an existing network whose `Internal` flag disagrees is recreated
4. Starts `existan-<slug>` with hardened flags, `EXISTAN_AUTH=1` / `EXISTAN_COOKIE_SECURE=1`, and the setup token passed through the docker client environment (not argv)
5. Writes the Caddy route (flock + atomic move), runs `caddy validate`, then reloads Caddy; any failure is fatal
6. Regenerates `litestream.yml` and **restarts** `litestream.service`, then asserts it is active

`create` prints, on stdout only, `SETUP_TOKEN=<hex>`, `SETUP_URL=<url>` and finally the bare URL. The token is not written to logs; capture it from stdout. Open `https://<slug>.<BASE_DOMAIN>` and enter the token for Existan's one-time Admin Setup.

Secrets safety: every `docker run` goes through one guard that refuses any argv containing `LITESTREAM_SECRET_ACCESS_KEY`, `B2_` or `AWS_` (or the B2 key value). B2 credentials are never exported into the CLI shell; they are loaded only into the Litestream/rclone child processes.

### Plugin egress (optional)

By default plugins cannot make outbound HTTP (network is internal and `EXISTAN_PLUGIN_HTTP_ALLOWLIST` is unset). To allow specific hosts for one org:

```bash
# /srv/existan/orgs/acme-co/org.env
EXISTAN_PLUGIN_HTTP_ALLOWLIST=hooks.slack.com,api.github.com
```

Then recreate the org (`remove` without `--purge-data`, then `create <slug> --reuse-data`) so the network is non-internal and the allowlist is passed into the container. Egress needs a non-internal network, so it is only safe with the host firewall:

- `existan-org` inserts `DOCKER-USER` rules (from the org bridge) dropping `169.254.0.0/16`, `10/8`, `172.16/12`, `192.168/16`, `100.64/10` and every other org/edge/docker bridge CIDR, and `INPUT` rules dropping new connections from the org bridge to the host. Intra-bridge traffic (Caddy to the org container) is allowed.
- Rules are re-applied at boot by `existan-firewall.service` and by `existan-org firewall --all`. Without `iptables`, egress orgs are refused.
- Docker bypasses UFW for published/forwarded traffic; the `DOCKER-USER` rules are what protect the host. IPv6 is not enabled on org networks; do not enable it without equivalent `ip6tables` rules.
- The allowlist itself is enforced by the Existan server, not the network: assume an allowlisted org can reach any public IP.

## Backblaze B2 + Litestream

Litestream runs **on the host** (`litestream.service`), reading bind-mounted DB files. Org containers never see B2 keys.

Replica layout:

```text
s3://<B2_BUCKET>/orgs/<org-uuid>/existan.db
s3://<B2_BUCKET>/orgs/<org-uuid>/plugins/   (rclone)
endpoint: https://s3.<B2_REGION>.backblazeb2.com
```

The prefix is the org UUID from `org.meta` (not the slug), so a deleted-and-recreated slug can never read or overwrite another tenant's replica. The `rclone` remote no longer sets `hard_delete`.

Ransomware / host-compromise hardening (configure on the B2 side): enable bucket **Object Lock** (compliance or governance retention) and/or versioning, and use an application key **without `deleteFiles`** (and, for the nightly `rclone sync`, accept that remote deletions become hidden versions rather than permanent deletes). Restores then survive a compromised host deleting backups.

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

This stops the container, restores into a root-owned temp dir under the org directory, `chown -h`s only the restored file, moves any local DB aside as `existan.db.pre-restore.<UTC>`, then atomically `mv -T`s the restored DB into place and starts the container. Restore refuses if the org dir, `data/`, `existan.db` or its `-wal`/`-shm` are symlinks. `litestream.service` is restarted (Litestream has no config reload) and checked with `systemctl is-active`.

## Self-serve provisioner

Optional UI + API on the Unix socket `/run/existan-provisioner/provisioner.sock`, proxied at `https://signup.<BASE_DOMAIN>`.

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
- Internal per-org networks plus host firewall rules (see above); Caddy joins each network to reach the backend
- Caddy container: `--cap-drop=ALL --cap-add=NET_BIND_SERVICE`, `no-new-privileges`, `--read-only` (writable `/data`, `/config`, tmpfs `/tmp`), `--memory=512m`
- Org containers: `--memory-swap` equals `--memory`, `json-file` logs capped at `10m x 3`
- `org.env` / `org.meta` are root-owned `0600`; `org.env` is parsed, never sourced
- Caddy route updates are serialized with `flock`, written atomically, validated, and a failed reload is a hard error
- Backup credentials only in `/etc/existan-host/b2.env` and host rclone config
- With `EXISTAN_COOKIE_SECURE=1` (default on multi-org), sessions use the `__Host-existan_session` cookie (Secure, Path=/, no Domain). Prefer a registrable domain that is **not** on the Public Suffix List for `BASE_DOMAIN` (for example `boards.example.com`, not `*.github.io`) so cookie scope cannot cross unrelated tenants hosted on a PSL suffix
- Cookie-authenticated mutating API calls require same-origin (`Origin` / `Sec-Fetch-Site`); agent Bearer tokens are unaffected

### Host resource quotas

Container flags bound memory, CPU, PIDs and log size, but not disk. Disk quotas are a host responsibility: put `/srv/existan/orgs` on XFS with project quotas (`xfs_quota -x -c 'limit -p bhard=5g <project>'`, one project per `data/` + `plugins/`), or on ZFS/btrfs with per-dataset quotas, and alert on free space. Also set `EXISTAN_ORG_MEMORY` (default `256m`) in `config.env` to resize org memory, and consider `vm.max_map_count`/inode limits on shared hosts.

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
