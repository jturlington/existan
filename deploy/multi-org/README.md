# Multi-org hosting (deploy kit)

Single-server install scripts, `existan-org` CLI, Caddy snippets, and systemd units for isolated Existan workspaces.

**Org creation is intentional and CLI-only.** There is no self-serve signup UI.

## Quick start

```bash
sudo ./deploy/multi-org/install.sh \
  --base-domain boards.example.com \
  --acme-email ops@example.com

# Create a workspace (operator-only)
sudo existan-org create acme-co
```

`existan-org create <slug>` prints (once, on stdout):

```text
SETUP_TOKEN=<hex>
SETUP_URL=https://acme-co.boards.example.com
https://acme-co.boards.example.com
```

Hand the URL and one-time setup token to the org admin. They open the URL, enter the token on Existan’s Admin Setup screen (when `EXISTAN_SETUP_TOKEN` is set), and create the first admin account.

Full architecture, firewall, backups, and security notes: [`docs/multi-org-hosting.md`](../../docs/multi-org-hosting.md).

## Tests

```bash
./deploy/multi-org/tests/run_tests.sh
```
