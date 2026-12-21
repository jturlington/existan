#!/usr/bin/env bash
# Shared helpers for Existan multi-org host tooling.
# Pure ASCII. Honors NO_COLOR / FORCE_COLOR.
# shellcheck shell=bash

set -euo pipefail

EXISTAN_CONTAINER_UID="${EXISTAN_CONTAINER_UID:-10001}"
EXISTAN_CONTAINER_GID="${EXISTAN_CONTAINER_GID:-10001}"
EXISTAN_IMAGE="${EXISTAN_IMAGE:-existan:latest}"
EXISTAN_RUNTIME="${EXISTAN_RUNTIME:-runsc}"
EXISTAN_HOST_CONFIG_DIR="${EXISTAN_HOST_CONFIG_DIR:-/etc/existan-host}"
EXISTAN_ORGS_ROOT="${EXISTAN_ORGS_ROOT:-/srv/existan/orgs}"
EXISTAN_CADDY_ORGS_DIR="${EXISTAN_CADDY_ORGS_DIR:-/etc/caddy/existan-orgs.d}"
EXISTAN_CADDY_CONTAINER="${EXISTAN_CADDY_CONTAINER:-existan-caddy}"
EXISTAN_EDGE_NETWORK="${EXISTAN_EDGE_NETWORK:-existan-edge}"
EXISTAN_LITESTREAM_CONFIG="${EXISTAN_LITESTREAM_CONFIG:-/etc/existan-host/litestream.yml}"
EXISTAN_B2_ENV="${EXISTAN_B2_ENV:-/etc/existan-host/b2.env}"

# Reserved subdomains that must never be org slugs.
EXISTAN_RESERVED_SLUGS=(
  www api admin signup status mail
  caddy litestream rclone static assets
  ftp ssh smtp imap pop
)

# ---------------------------------------------------------------------------
# Colors
# ---------------------------------------------------------------------------
existan_init_colors() {
  local want=0
  if [ -n "${FORCE_COLOR:-}" ] && [ "${FORCE_COLOR}" != "0" ]; then
    want=1
  elif [ -n "${NO_COLOR:-}" ]; then
    want=0
  elif [ -t 1 ]; then
    want=1
  else
    want=0
  fi

  if [ "$want" -eq 1 ]; then
    C_RESET=$'\033[0m'
    C_BOLD=$'\033[1m'
    C_DIM=$'\033[2m'
    C_CYAN=$'\033[36m'
    C_BCYAN=$'\033[96m'
    C_MAGENTA=$'\033[35m'
    C_BMAGENTA=$'\033[95m'
    C_GREEN=$'\033[32m'
    C_BGREEN=$'\033[92m'
    C_YELLOW=$'\033[33m'
    C_BYELLOW=$'\033[93m'
    C_RED=$'\033[31m'
    C_BRED=$'\033[91m'
    C_BLUE=$'\033[34m'
    C_BBLUE=$'\033[94m'
    C_WHITE=$'\033[97m'
  else
    C_RESET="" C_BOLD="" C_DIM=""
    C_CYAN="" C_BCYAN="" C_MAGENTA="" C_BMAGENTA=""
    C_GREEN="" C_BGREEN="" C_YELLOW="" C_BYELLOW=""
    C_RED="" C_BRED="" C_BLUE="" C_BBLUE="" C_WHITE=""
  fi
}

existan_init_colors

log() {
  local level="$1"
  shift
  local msg="$*"
  local ts tag color
  ts="$(date +%H:%M:%S)"
  case "$level" in
    INFO) tag="[INFO]"; color="$C_CYAN" ;;
    STEP) tag="[STEP]"; color="$C_MAGENTA" ;;
    OK)   tag="[OK]  "; color="$C_BGREEN" ;;
    WARN) tag="[WARN]"; color="$C_BYELLOW" ;;
    ERR)  tag="[ERR] "; color="$C_BRED" ;;
    DEBUG) tag="[DBG] "; color="$C_DIM" ;;
    *)    tag="[LOG] "; color="" ;;
  esac
  printf '%s %s%s%s %s\n' "$ts" "$color" "$tag" "$C_RESET" "$msg" >&2
}

die() {
  log ERR "$*"
  exit 1
}

# ---------------------------------------------------------------------------
# Config
# ---------------------------------------------------------------------------
existan_load_host_config() {
  local cfg="${EXISTAN_HOST_CONFIG_DIR}/config.env"
  if [ -f "$cfg" ]; then
    # shellcheck disable=SC1090
    set -a
    # shellcheck disable=SC1090
    . "$cfg"
    set +a
  fi
  if [ -f "$EXISTAN_B2_ENV" ]; then
    # shellcheck disable=SC1090
    set -a
    # shellcheck disable=SC1090
    . "$EXISTAN_B2_ENV"
    set +a
  fi
  EXISTAN_CONTAINER_UID="${EXISTAN_CONTAINER_UID:-10001}"
  EXISTAN_CONTAINER_GID="${EXISTAN_CONTAINER_GID:-10001}"
  EXISTAN_IMAGE="${EXISTAN_IMAGE:-existan:latest}"
  EXISTAN_RUNTIME="${EXISTAN_RUNTIME:-runsc}"
  EXISTAN_ORGS_ROOT="${EXISTAN_ORGS_ROOT:-/srv/existan/orgs}"
  EXISTAN_CADDY_ORGS_DIR="${EXISTAN_CADDY_ORGS_DIR:-/etc/caddy/existan-orgs.d}"
  EXISTAN_CADDY_CONTAINER="${EXISTAN_CADDY_CONTAINER:-existan-caddy}"
  EXISTAN_EDGE_NETWORK="${EXISTAN_EDGE_NETWORK:-existan-edge}"
  BASE_DOMAIN="${BASE_DOMAIN:-}"
}

# ---------------------------------------------------------------------------
# Slug validation
# ---------------------------------------------------------------------------
existan_slug_ok() {
  local slug="$1"
  [[ "$slug" =~ ^[a-z0-9][a-z0-9-]{1,30}[a-z0-9]$ ]]
}

existan_slug_reserved() {
  local slug="$1" r
  for r in "${EXISTAN_RESERVED_SLUGS[@]}"; do
    if [ "$slug" = "$r" ]; then
      return 0
    fi
  done
  return 1
}

existan_validate_slug() {
  local slug="$1"
  if [ -z "$slug" ]; then
    die "slug is required"
  fi
  if ! existan_slug_ok "$slug"; then
    die "invalid slug '${slug}' (need /^[a-z0-9][a-z0-9-]{1,30}[a-z0-9]$/)"
  fi
  if existan_slug_reserved "$slug"; then
    die "slug '${slug}' is reserved"
  fi
}

# ---------------------------------------------------------------------------
# Paths / names
# ---------------------------------------------------------------------------
existan_org_dir() { printf '%s/%s' "$EXISTAN_ORGS_ROOT" "$1"; }
existan_org_data() { printf '%s/%s/data' "$EXISTAN_ORGS_ROOT" "$1"; }
existan_org_plugins() { printf '%s/%s/plugins' "$EXISTAN_ORGS_ROOT" "$1"; }
existan_org_env() { printf '%s/%s/org.env' "$EXISTAN_ORGS_ROOT" "$1"; }
existan_container_name() { printf 'existan-%s' "$1"; }
existan_network_name() { printf 'existan-org-%s' "$1"; }
existan_caddy_file() { printf '%s/%s.caddy' "$EXISTAN_CADDY_ORGS_DIR" "$1"; }
existan_org_url() {
  local slug="$1"
  if [ -z "${BASE_DOMAIN:-}" ]; then
    printf 'https://%s' "$slug"
  else
    printf 'https://%s.%s' "$slug" "$BASE_DOMAIN"
  fi
}

# ---------------------------------------------------------------------------
# Command runners (overridable in tests via EXISTAN_BIN_*)
# ---------------------------------------------------------------------------
existan_cmd_docker() {
  if [ -n "${EXISTAN_BIN_DOCKER:-}" ]; then
    "$EXISTAN_BIN_DOCKER" "$@"
  else
    docker "$@"
  fi
}

existan_cmd_caddy() {
  if [ -n "${EXISTAN_BIN_CADDY:-}" ]; then
    "$EXISTAN_BIN_CADDY" "$@"
  else
    # Prefer docker exec into the caddy container; fall back to host caddy.
    if existan_cmd_docker inspect "$EXISTAN_CADDY_CONTAINER" >/dev/null 2>&1; then
      existan_cmd_docker exec "$EXISTAN_CADDY_CONTAINER" caddy "$@"
    else
      caddy "$@"
    fi
  fi
}

existan_cmd_litestream() {
  if [ -n "${EXISTAN_BIN_LITESTREAM:-}" ]; then
    "$EXISTAN_BIN_LITESTREAM" "$@"
  else
    litestream "$@"
  fi
}

existan_cmd_systemctl() {
  if [ -n "${EXISTAN_BIN_SYSTEMCTL:-}" ]; then
    "$EXISTAN_BIN_SYSTEMCTL" "$@"
  else
    systemctl "$@"
  fi
}

existan_cmd_rclone() {
  if [ -n "${EXISTAN_BIN_RCLONE:-}" ]; then
    "$EXISTAN_BIN_RCLONE" "$@"
  else
    rclone "$@"
  fi
}

# ---------------------------------------------------------------------------
# Runtime verification
# ---------------------------------------------------------------------------
existan_verify_runtime() {
  local runtime="${EXISTAN_RUNTIME:-runsc}"
  if [ "$runtime" = "runc" ] || [ "$runtime" = "default" ]; then
    log WARN "using Docker default runtime (${runtime}) — gVisor runsc not selected"
    return 0
  fi
  if existan_cmd_docker info --format '{{json .Runtimes}}' 2>/dev/null | grep -q "\"${runtime}\""; then
    log OK "Docker runtime '${runtime}' is registered"
    return 0
  fi
  log WARN "Docker runtime '${runtime}' not found in docker info; containers may fail to start"
  return 0
}

# ---------------------------------------------------------------------------
# Litestream config generator (atomic)
# ---------------------------------------------------------------------------
existan_generate_litestream_yml() {
  local out="${1:-$EXISTAN_LITESTREAM_CONFIG}"
  local tmp dir slug db_path endpoint bucket
  dir="$(dirname "$out")"
  mkdir -p "$dir"

  bucket="${B2_BUCKET:-}"
  endpoint="${B2_ENDPOINT:-}"
  if [ -z "$endpoint" ] && [ -n "${B2_REGION:-}" ]; then
    endpoint="https://s3.${B2_REGION}.backblazeb2.com"
  fi

  tmp="$(mktemp "${dir}/litestream.yml.XXXXXX")"
  {
    printf '# Generated by existan-org — do not edit by hand.\n'
    printf '# B2 credentials live in %s (never in tenant containers).\n' "$EXISTAN_B2_ENV"
    printf 'dbs:\n'
    if [ -d "$EXISTAN_ORGS_ROOT" ]; then
      for slug_dir in "$EXISTAN_ORGS_ROOT"/*; do
        [ -d "$slug_dir" ] || continue
        slug="$(basename "$slug_dir")"
        existan_slug_ok "$slug" || continue
        db_path="${slug_dir}/data/existan.db"
        if [ -z "$bucket" ] || [ -z "$endpoint" ]; then
          # Still emit a stub path so the file is valid; install warns if B2 unset.
          printf '  - path: %s\n' "$db_path"
          printf '    replicas: []\n'
          continue
        fi
        printf '  - path: %s\n' "$db_path"
        printf '    replicas:\n'
        printf '      - type: s3\n'
        printf '        bucket: %s\n' "$bucket"
        printf '        path: orgs/%s/existan.db\n' "$slug"
        printf '        endpoint: %s\n' "$endpoint"
        printf '        force-path-style: true\n'
      done
    fi
  } >"$tmp"

  # If no orgs, still write a valid empty dbs list.
  if ! grep -q '^  - path:' "$tmp"; then
    cat >"$tmp" <<'EOF'
# Generated by existan-org — do not edit by hand.
dbs: []
EOF
  fi

  mv -f "$tmp" "$out"
  chmod 640 "$out" 2>/dev/null || true
  log OK "wrote ${out}"
}

existan_reload_litestream() {
  if existan_cmd_systemctl is-active --quiet litestream.service 2>/dev/null; then
    log STEP "reloading litestream.service"
    existan_cmd_systemctl reload-or-restart litestream.service || \
      existan_cmd_systemctl restart litestream.service || \
      log WARN "could not reload litestream.service"
  else
    log INFO "litestream.service not active; config updated for next start"
  fi
}

# ---------------------------------------------------------------------------
# Caddy
# ---------------------------------------------------------------------------
existan_write_caddy_route() {
  local slug="$1"
  local caddy_file container
  caddy_file="$(existan_caddy_file "$slug")"
  container="$(existan_container_name "$slug")"
  mkdir -p "$EXISTAN_CADDY_ORGS_DIR"
  if [ -z "${BASE_DOMAIN:-}" ]; then
    die "BASE_DOMAIN is not set in ${EXISTAN_HOST_CONFIG_DIR}/config.env"
  fi
  cat >"$caddy_file" <<EOF
# Org: ${slug}
${slug}.${BASE_DOMAIN} {
	encode gzip
	reverse_proxy ${container}:8765 {
		header_up X-Forwarded-Proto {scheme}
		header_up X-Forwarded-Host {host}
	}
}
EOF
  log OK "wrote Caddy route ${caddy_file}"
}

existan_remove_caddy_route() {
  local slug="$1"
  local caddy_file
  caddy_file="$(existan_caddy_file "$slug")"
  if [ -f "$caddy_file" ]; then
    rm -f "$caddy_file"
    log OK "removed Caddy route ${caddy_file}"
  fi
}

existan_reload_caddy() {
  log STEP "reloading Caddy"
  if existan_cmd_docker inspect "$EXISTAN_CADDY_CONTAINER" >/dev/null 2>&1; then
    if existan_cmd_docker exec "$EXISTAN_CADDY_CONTAINER" caddy reload --config /etc/caddy/Caddyfile >/dev/null 2>&1; then
      log OK "Caddy reloaded (docker)"
      return 0
    fi
    # Fallback: SIGUSR1
    existan_cmd_docker kill -s USR1 "$EXISTAN_CADDY_CONTAINER" >/dev/null 2>&1 || true
    log OK "Caddy signaled USR1"
    return 0
  fi
  if command -v caddy >/dev/null 2>&1; then
    existan_cmd_caddy reload --config /etc/caddy/Caddyfile || \
      existan_cmd_systemctl reload caddy || \
      die "failed to reload Caddy"
    log OK "Caddy reloaded (host)"
    return 0
  fi
  log WARN "Caddy not found; route files updated but not reloaded"
}

# ---------------------------------------------------------------------------
# Org network
# ---------------------------------------------------------------------------
existan_org_wants_egress() {
  local slug="$1"
  local envf allow
  envf="$(existan_org_env "$slug")"
  allow="${EXISTAN_PLUGIN_HTTP_ALLOWLIST:-}"
  if [ -f "$envf" ]; then
    # shellcheck disable=SC1090
    allow="$(
      set -a
      # shellcheck disable=SC1090
      . "$envf"
      set +a
      printf '%s' "${EXISTAN_PLUGIN_HTTP_ALLOWLIST:-}"
    )"
  fi
  [ -n "$allow" ]
}

existan_ensure_org_network() {
  local slug="$1"
  local net
  net="$(existan_network_name "$slug")"
  if existan_cmd_docker network inspect "$net" >/dev/null 2>&1; then
    log INFO "network ${net} already exists"
  else
    local args=(network create --driver bridge --label "existan.org=${slug}")
    if existan_org_wants_egress "$slug"; then
      log WARN "EXISTAN_PLUGIN_HTTP_ALLOWLIST set — network ${net} allows egress"
      args+=("$net")
    else
      log STEP "creating internal network ${net}"
      args+=(--internal "$net")
    fi
    existan_cmd_docker "${args[@]}"
    log OK "network ${net} ready"
  fi

  # Attach Caddy so it can reach the org container.
  if existan_cmd_docker inspect "$EXISTAN_CADDY_CONTAINER" >/dev/null 2>&1; then
    if ! existan_cmd_docker network inspect "$net" --format '{{range $k,$v := .Containers}}{{$v.Name}} {{end}}' 2>/dev/null | grep -qw "$EXISTAN_CADDY_CONTAINER"; then
      log STEP "connecting ${EXISTAN_CADDY_CONTAINER} to ${net}"
      existan_cmd_docker network connect "$net" "$EXISTAN_CADDY_CONTAINER" || \
        log WARN "could not connect Caddy to ${net}"
    fi
  else
    log WARN "Caddy container '${EXISTAN_CADDY_CONTAINER}' not running; proxy will not reach this org until it joins ${net}"
  fi
}

# ---------------------------------------------------------------------------
# Docker run flags for an org (printed as lines for tests / assembly)
# ---------------------------------------------------------------------------
existan_org_run_args() {
  local slug="$1"
  local name net data_dir plugins_dir runtime
  name="$(existan_container_name "$slug")"
  net="$(existan_network_name "$slug")"
  data_dir="$(existan_org_data "$slug")"
  plugins_dir="$(existan_org_plugins "$slug")"
  runtime="${EXISTAN_RUNTIME:-runsc}"

  cat <<EOF
--name
${name}
--hostname
${name}
--runtime=${runtime}
--read-only
--tmpfs
/tmp:rw,noexec,nosuid,size=64m
--cap-drop=ALL
--security-opt
no-new-privileges:true
--pids-limit=128
--memory=256m
--cpus=1
--restart
unless-stopped
--network
${net}
--user
${EXISTAN_CONTAINER_UID}:${EXISTAN_CONTAINER_GID}
--mount
type=bind,source=${data_dir},target=/data
--mount
type=bind,source=${plugins_dir},target=/plugins
--env
EXISTAN_HOST=0.0.0.0
--env
EXISTAN_PORT=8765
--env
EXISTAN_DB_PATH=/data/existan.db
--env
EXISTAN_PLUGINS_DIR=/plugins
--env
EXISTAN_AUTH=1
--env
EXISTAN_COOKIE_SECURE=1
--label
existan.org=${slug}
EOF

  # Optional per-org allowlist (from org.env) — never pass B2 secrets.
  local envf allow
  envf="$(existan_org_env "$slug")"
  if [ -f "$envf" ]; then
    allow="$(
      set -a
      # shellcheck disable=SC1090
      . "$envf"
      set +a
      printf '%s' "${EXISTAN_PLUGIN_HTTP_ALLOWLIST:-}"
    )"
    if [ -n "$allow" ]; then
      printf '%s\n' --env "EXISTAN_PLUGIN_HTTP_ALLOWLIST=${allow}"
    fi
  fi
}
