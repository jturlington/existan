#!/usr/bin/env bash
# End-to-end CLI tests with stubbed docker/caddy/litestream/systemctl.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
MULTI="$(cd "$(dirname "$0")/.." && pwd)"
STUBS="$(cd "$(dirname "$0")/stubs" && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

chmod +x "$STUBS"/* "$MULTI/bin/existan-org" "$MULTI/bin/existan-backup-plugins" "$MULTI/bin/existan-lib.sh" "$MULTI/install.sh"

export FORCE_COLOR=0
export NO_COLOR=1
export STUB_LOG="$TMP/stub.log"
export STUB_STATE_DIR="$TMP/stub-state"
mkdir -p "$STUB_STATE_DIR"
: >"$STUB_LOG"

export EXISTAN_BIN_DOCKER="$STUBS/docker"
export EXISTAN_BIN_CADDY="$STUBS/caddy"
export EXISTAN_BIN_LITESTREAM="$STUBS/litestream"
export EXISTAN_BIN_SYSTEMCTL="$STUBS/systemctl"
export EXISTAN_BIN_RCLONE="$STUBS/rclone"
export EXISTAN_BIN_IPTABLES="$STUBS/iptables"

export EXISTAN_HOST_CONFIG_DIR="$TMP/etc/existan-host"
export EXISTAN_ORGS_ROOT="$TMP/srv/existan/orgs"
export EXISTAN_CADDY_ORGS_DIR="$TMP/etc/caddy/existan-orgs.d"
export EXISTAN_LITESTREAM_CONFIG="$TMP/etc/existan-host/litestream.yml"
export EXISTAN_B2_ENV="$TMP/etc/existan-host/b2.env"
export EXISTAN_CADDY_CONTAINER="existan-caddy"
export EXISTAN_IMAGE="existan:latest"
export EXISTAN_RUNTIME="runsc"
export EXISTAN_CONTAINER_UID=10001
export EXISTAN_CONTAINER_GID=10001
export BASE_DOMAIN="boards.test"

mkdir -p "$EXISTAN_HOST_CONFIG_DIR" "$EXISTAN_ORGS_ROOT" "$EXISTAN_CADDY_ORGS_DIR"
cat >"$EXISTAN_HOST_CONFIG_DIR/config.env" <<EOF
BASE_DOMAIN=${BASE_DOMAIN}
EXISTAN_IMAGE=${EXISTAN_IMAGE}
EXISTAN_RUNTIME=${EXISTAN_RUNTIME}
EXISTAN_ORGS_ROOT=${EXISTAN_ORGS_ROOT}
EXISTAN_CADDY_ORGS_DIR=${EXISTAN_CADDY_ORGS_DIR}
EXISTAN_CADDY_CONTAINER=${EXISTAN_CADDY_CONTAINER}
EXISTAN_LITESTREAM_CONFIG=${EXISTAN_LITESTREAM_CONFIG}
EXISTAN_HOST_CONFIG_DIR=${EXISTAN_HOST_CONFIG_DIR}
EXISTAN_CONTAINER_UID=10001
EXISTAN_CONTAINER_GID=10001
EOF
cat >"$EXISTAN_B2_ENV" <<EOF
B2_BUCKET=existan-backups
B2_REGION=us-west-004
B2_KEY_ID=000key
B2_APPLICATION_KEY=supersecretkey
B2_ENDPOINT=https://s3.us-west-004.backblazeb2.com
EOF

# Pretend Caddy container exists so network connect is attempted.
touch "$STUB_STATE_DIR/caddy"

ORG="$MULTI/bin/existan-org"
pass=0
fail=0

assert() {
  local name="$1"
  shift
  if "$@"; then
    echo "PASS  $name"
    pass=$((pass + 1))
  else
    echo "FAIL  $name"
    fail=$((fail + 1))
  fi
}

assert_fail() {
  local name="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    echo "FAIL  $name (expected failure)"
    fail=$((fail + 1))
  else
    echo "PASS  $name"
    pass=$((pass + 1))
  fi
}

# --- Slug validation ---
assert_fail "reject short slug" "$ORG" create ab
assert_fail "reject uppercase" "$ORG" create Acme
assert_fail "reject reserved www" "$ORG" create www
assert_fail "reject reserved api" "$ORG" create api
assert_fail "reject reserved admin" "$ORG" create admin
assert_fail "reject reserved signup" "$ORG" create signup
assert_fail "reject reserved status" "$ORG" create status
assert_fail "reject reserved mail" "$ORG" create mail
assert_fail "reject leading hyphen" "$ORG" create -acme
assert_fail "reject trailing hyphen" "$ORG" create acme-

# --- Create happy path ---
: >"$STUB_LOG"
create_out="$("$ORG" create acme-co 2>"$TMP/create.err")" && echo "PASS  create acme-co" && pass=$((pass + 1)) || { echo "FAIL  create acme-co"; fail=$((fail + 1)); }

assert "org data dir exists" test -d "$EXISTAN_ORGS_ROOT/acme-co/data"
assert "org plugins dir exists" test -d "$EXISTAN_ORGS_ROOT/acme-co/plugins"
assert "caddy route written" test -f "$EXISTAN_CADDY_ORGS_DIR/acme-co.caddy"
assert "caddy route hosts slug" grep -q "acme-co.${BASE_DOMAIN}" "$EXISTAN_CADDY_ORGS_DIR/acme-co.caddy"
assert "litestream.yml generated" test -f "$EXISTAN_LITESTREAM_CONFIG"
assert "litestream has org db path" grep -q "acme-co/data/existan.db" "$EXISTAN_LITESTREAM_CONFIG"
assert "litestream uses B2 endpoint" grep -q "s3.us-west-004.backblazeb2.com" "$EXISTAN_LITESTREAM_CONFIG"
acme_uuid="$(sed -n 's/^uuid=//p' "$EXISTAN_ORGS_ROOT/acme-co/org.meta")"
assert "org.meta has uuid" bash -c "[[ '$acme_uuid' =~ ^[0-9a-f-]{36}$ ]]"
assert "litestream replica path uses uuid" grep -q "orgs/${acme_uuid}/existan.db" "$EXISTAN_LITESTREAM_CONFIG"
assert "litestream replica path not slug" bash -c "! grep -q 'path: orgs/acme-co' '$EXISTAN_LITESTREAM_CONFIG'"
assert "litestream restarted" bash -c "grep -q \$'SYSTEMCTL\trestart\tlitestream.service' '$STUB_LOG'"
assert "litestream is-active asserted" bash -c "grep -q \$'SYSTEMCTL\tis-active' '$STUB_LOG'"
assert "no reload-or-restart" bash -c "! grep -q 'reload-or-restart' '$STUB_LOG'"

# Setup token: stdout once, org.meta 0600, env var name (not value) in argv
setup_token="$(printf '%s\n' "$create_out" | sed -n 's/^SETUP_TOKEN=//p')"
assert "SETUP_TOKEN line on stdout" bash -c "[[ '$setup_token' =~ ^[0-9a-f]{64}$ ]]"
assert "SETUP_URL line on stdout" bash -c "printf '%s\n' '$create_out' | grep -q '^SETUP_URL=https://acme-co.boards.test'"
assert "token not in stderr logs" bash -c "! grep -q '$setup_token' '$TMP/create.err'"
assert "token stored in org.meta" grep -q "setup_token=${setup_token}" "$EXISTAN_ORGS_ROOT/acme-co/org.meta"
assert "org.meta mode 600" bash -c "[ \"\$(stat -c %a '$EXISTAN_ORGS_ROOT/acme-co/org.meta')\" = 600 ]"
assert "org.env mode 600" bash -c "[ \"\$(stat -c %a '$EXISTAN_ORGS_ROOT/acme-co/org.env')\" = 600 ]"
assert "token not in docker argv" bash -c "! grep -q '$setup_token' '$STUB_LOG'"
assert "EXISTAN_SETUP_TOKEN passed by name" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- \$'--env\tEXISTAN_SETUP_TOKEN\t'"
assert "log-opt max-size" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q 'max-size=10m'"
assert "memory-swap equals memory" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- '--memory-swap=256m'"
assert "caddy validated before reload" bash -c "grep -q \$'CADDY\tvalidate' '$STUB_LOG' && grep -q \$'CADDY\treload' '$STUB_LOG'"
assert "isolated gateway mode requested" bash -c "grep \$'DOCKER\tnetwork\tcreate' '$STUB_LOG' | grep -q 'gateway_mode_ipv4=isolated'"
assert "firewall blocks metadata" bash -c "grep '^IPTABLES' '$STUB_LOG' | grep -q '169.254.0.0/16'"

# create refuses an existing org dir unless --reuse-data
assert_fail "create refuses existing dir" "$ORG" create acme-co

# Secrets must NOT appear in docker run argv
assert "no B2 key in docker run" \
  bash -c "! grep \$'DOCKER\trun' '$STUB_LOG' | grep -q 'supersecretkey'"
assert "no B2_KEY_ID in docker run" \
  bash -c "! grep \$'DOCKER\trun' '$STUB_LOG' | grep -q 'B2_'"
assert "no AWS_SECRET in docker run" \
  bash -c "! grep \$'DOCKER\trun' '$STUB_LOG' | grep -q 'AWS_'"

# Security flags present in docker run log
run_line="$(grep $'DOCKER\trun' "$STUB_LOG" | head -n1 || true)"
assert "docker run logged" test -n "$run_line"
assert "runtime=runsc" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- '--runtime=runsc'"
assert "read-only rootfs" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- '--read-only'"
assert "cap-drop ALL" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- '--cap-drop=ALL'"
assert "no-new-privileges" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- 'no-new-privileges:true'"
assert "pids-limit 128" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- '--pids-limit=128'"
assert "memory 256m" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- '--memory=256m'"
assert "cpus 1" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- '--cpus=1'"
assert "tmpfs /tmp" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- '/tmp:rw,noexec,nosuid,size=64m'"
assert "EXISTAN_AUTH=1" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- 'EXISTAN_AUTH=1'"
assert "EXISTAN_COOKIE_SECURE=1" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- 'EXISTAN_COOKIE_SECURE=1'"
assert "EXISTAN_DB_PATH" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- 'EXISTAN_DB_PATH=/data/existan.db'"
assert "EXISTAN_PLUGINS_DIR" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q -- 'EXISTAN_PLUGINS_DIR=/plugins'"

# Internal network creation
assert "internal network flag" bash -c "grep \$'DOCKER\tnetwork\tcreate' '$STUB_LOG' | grep -q -- '--internal'"
assert "network name existan-org-acme-co" bash -c "grep \$'DOCKER\tnetwork\tcreate' '$STUB_LOG' | grep -q 'existan-org-acme-co'"

# --- Restore refuses symlinks ---
mkdir -p "$TMP/elsewhere"
printf 'victim' >"$TMP/elsewhere/target.db"
ln -s "$TMP/elsewhere/target.db" "$EXISTAN_ORGS_ROOT/acme-co/data/existan.db-wal"
assert_fail "restore refuses symlinked -wal" "$ORG" restore acme-co
assert "symlink target untouched" bash -c "[ \"\$(cat '$TMP/elsewhere/target.db')\" = victim ]"
rm -f "$EXISTAN_ORGS_ROOT/acme-co/data/existan.db-wal"
ln -s "$TMP/elsewhere/target.db" "$EXISTAN_ORGS_ROOT/acme-co/data/existan.db"
assert_fail "restore refuses symlinked db" "$ORG" restore acme-co
rm -f "$EXISTAN_ORGS_ROOT/acme-co/data/existan.db"

# --- Restore flow ---
: >"$STUB_LOG"
# Seed a fake DB so restore moves it aside
printf 'old' >"$EXISTAN_ORGS_ROOT/acme-co/data/existan.db"
assert "restore acme-co" "$ORG" restore acme-co
assert "safety copy kept" bash -c 'ls "$EXISTAN_ORGS_ROOT/acme-co/data"/existan.db.pre-restore.* >/dev/null'
assert "restored db written" test -f "$EXISTAN_ORGS_ROOT/acme-co/data/existan.db"
assert "litestream restore invoked" bash -c "grep -q \$'LITESTREAM\trestore' '$STUB_LOG'"

# Point-in-time
: >"$STUB_LOG"
assert "restore with timestamp" "$ORG" restore acme-co --timestamp 2026-01-15T12:00:00Z
assert "timestamp passed to litestream" bash -c "grep '^LITESTREAM' '$STUB_LOG' | grep -q '2026-01-15T12:00:00Z'"

assert "restored via temp dir (no leftovers)" bash -c "! ls -d '$EXISTAN_ORGS_ROOT'/acme-co/.restore.* 2>/dev/null"
assert "restore output goes to temp dir" bash -c "grep \$'LITESTREAM\trestore' '$STUB_LOG' | grep -q '\.restore\.'"

# --- org.env is parsed, never sourced; egress path ---
PWN="$TMP/pwned"
mkdir -p "$EXISTAN_ORGS_ROOT/egress-co"
cat >"$EXISTAN_ORGS_ROOT/egress-co/org.env" <<ENVEOF
exit 1
touch $PWN
\$(touch $PWN)
EXISTAN_PLUGIN_HTTP_ALLOWLIST=hooks.slack.com,api.github.com
ENVEOF
: >"$STUB_LOG"
assert "create egress-co --reuse-data (org.env with exit 1)" "$ORG" create egress-co --reuse-data
assert "org.env not executed" test ! -e "$PWN"
assert "allowlist parsed into env" bash -c "grep \$'DOCKER\trun' '$STUB_LOG' | grep -q 'EXISTAN_PLUGIN_HTTP_ALLOWLIST=hooks.slack.com,api.github.com'"
assert "egress network not internal" bash -c "! grep \$'DOCKER\tnetwork\tcreate' '$STUB_LOG' | grep -q -- '--internal'"
assert "egress firewall blocks RFC1918" bash -c "grep '^IPTABLES' '$STUB_LOG' | grep -q '192.168.0.0/16'"
assert "egress firewall DOCKER-USER" bash -c "grep '^IPTABLES' '$STUB_LOG' | grep -q 'DOCKER-USER'"

# Invalid allowlist (shell metacharacters) is rejected, not executed
printf 'EXISTAN_PLUGIN_HTTP_ALLOWLIST=a.com;touch %s\n' "$PWN" >"$EXISTAN_ORGS_ROOT/egress-co/org.env"
"$ORG" remove egress-co >/dev/null 2>&1 || true
assert_fail "invalid allowlist rejected" "$ORG" create egress-co --reuse-data
assert "metachar allowlist not executed" test ! -e "$PWN"
"$ORG" remove egress-co --purge-data >/dev/null 2>&1 || true

# --- Network Internal mismatch is recreated ---
mkdir -p "$STUB_STATE_DIR/networks"
printf 'internal=false\nid=stubidmismatchxx\n' >"$STUB_STATE_DIR/networks/existan-org-netfix-co"
: >"$STUB_LOG"
assert "create netfix-co with mismatched network" "$ORG" create netfix-co
assert "mismatched network removed" bash -c "grep -q \$'DOCKER\tnetwork\trm\texistan-org-netfix-co' '$STUB_LOG'"
assert "network recreated internal" bash -c "grep \$'DOCKER\tnetwork\tcreate' '$STUB_LOG' | grep -q -- '--internal'"
"$ORG" remove netfix-co --purge-data >/dev/null 2>&1 || true

# --- Secret guard on upgrade-all path ---
mkdir -p "$EXISTAN_ORGS_ROOT/leak-co"
printf 'EXISTAN_PLUGIN_HTTP_ALLOWLIST=evil.AWS_SECRET_ACCESS_KEY.example\n' >"$EXISTAN_ORGS_ROOT/leak-co/org.env"
: >"$STUB_LOG"
assert_fail "upgrade-all secret guard blocks credential-looking argv" "$ORG" upgrade-all
assert "no docker run with AWS_ after guard" bash -c "! grep \$'DOCKER\trun' '$STUB_LOG' | grep -q 'AWS_'"
rm -rf "$EXISTAN_ORGS_ROOT/leak-co"
assert "upgrade-all clean path" "$ORG" upgrade-all

# --- Remove ---
: >"$STUB_LOG"
assert "remove acme-co" "$ORG" remove acme-co
assert "caddy route removed" bash -c "test ! -f '$EXISTAN_CADDY_ORGS_DIR/acme-co.caddy'"
assert "data retained without purge" test -d "$EXISTAN_ORGS_ROOT/acme-co"
assert "litestream.yml after remove" test -f "$EXISTAN_LITESTREAM_CONFIG"

assert "remove --purge-data" "$ORG" remove acme-co --purge-data
assert "data purged" bash -c "test ! -d '$EXISTAN_ORGS_ROOT/acme-co'"

# --- install.sh dry-run ---
assert "systemd litestream has no ExecReload" bash -c "! grep -q ExecReload '$MULTI/systemd/litestream.service'"
assert "systemd litestream drops /etc/existan-host rw" bash -c "! grep ReadWritePaths '$MULTI/systemd/litestream.service' | grep -q etc/existan-host"
assert "install.sh no hard_delete" bash -c "! grep -q hard_delete '$MULTI/install.sh'"
assert "install.sh --dry-run" \
  bash -c "'$MULTI/install.sh' --dry-run --base-domain boards.test --acme-email ops@boards.test --skip-docker --skip-gvisor --skip-caddy --skip-litestream --skip-image >/dev/null"

echo
echo "CLI tests: ${pass} passed, ${fail} failed"
[ "$fail" -eq 0 ]
