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
# Safe env-file parsing. Host env files are NEVER sourced: only
# KEY=VALUE lines are read as literal data.
# ---------------------------------------------------------------------------
existan_env_get() {
  local file="$1" key="$2" line v="" q
  [ -f "$file" ] || return 0
  while IFS= read -r line || [ -n "$line" ]; do
    line="${line%$'\r'}"
    line="${line#export }"
    case "$line" in
      "${key}="*) v="${line#"${key}="}" ;;
    esac
  done <"$file"
  if [ "${#v}" -ge 2 ]; then
    q="${v:0:1}"
    if { [ "$q" = '"' ] || [ "$q" = "'" ]; } && [ "${v: -1}" = "$q" ]; then
      v="${v:1:${#v}-2}"
    fi
  fi
  printf '%s' "$v"
}

existan_load_host_config() {
  local cfg="${EXISTAN_HOST_CONFIG_DIR}/config.env" key val
  if [ -f "$cfg" ]; then
    for key in BASE_DOMAIN ACME_EMAIL EXISTAN_IMAGE EXISTAN_IMAGE_DIGEST \
      EXISTAN_RUNTIME EXISTAN_CONTAINER_UID EXISTAN_CONTAINER_GID \
      EXISTAN_ORGS_ROOT EXISTAN_CADDY_ORGS_DIR EXISTAN_CADDY_CONTAINER \
      EXISTAN_EDGE_NETWORK EXISTAN_LITESTREAM_CONFIG EXISTAN_HOST_CONFIG_DIR \
      EXISTAN_ORG_MEMORY EXISTAN_CADDYFILE; do
      val="$(existan_env_get "$cfg" "$key")"
      if [ -n "$val" ]; then
        printf -v "$key" '%s' "$val"
      fi
    done
  fi
  existan_load_b2_meta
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

# Non-secret B2 settings only (assigned, not exported).
existan_load_b2_meta() {
  local key val
  for key in B2_BUCKET B2_REGION B2_ENDPOINT; do
    val="$(existan_env_get "$EXISTAN_B2_ENV" "$key")"
    if [ -n "$val" ]; then
      printf -v "$key" '%s' "$val"
    fi
  done
}

# Run a command with B2/S3 credentials exported ONLY into that child.
existan_with_b2_env() {
  (
    local key val
    for key in B2_KEY_ID B2_APPLICATION_KEY \
      LITESTREAM_ACCESS_KEY_ID LITESTREAM_SECRET_ACCESS_KEY \
      AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY; do
      val="$(existan_env_get "$EXISTAN_B2_ENV" "$key")"
      if [ -n "$val" ]; then
        export "$key=$val"
      fi
    done
    "$@"
  )
}

# Refuse any argv that could carry backup credentials (docker run etc.).
existan_assert_no_secrets_in_argv() {
  local a secret
  secret="$(existan_env_get "$EXISTAN_B2_ENV" B2_APPLICATION_KEY)"
  for a in "$@"; do
    case "$a" in
      *LITESTREAM_SECRET_ACCESS_KEY*|*B2_*|*AWS_*)
        die "refusing to pass backup credentials into a container command line"
        ;;
    esac
    if [ -n "$secret" ] && [ "${#secret}" -ge 8 ]; then
      case "$a" in
        *"$secret"*) die "refusing to pass backup credentials into a container command line" ;;
      esac
    fi
  done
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
existan_org_meta() { printf '%s/%s/org.meta' "$EXISTAN_ORGS_ROOT" "$1"; }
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

# Image reference, pinned by digest when EXISTAN_IMAGE_DIGEST is set.
existan_image_ref() {
  local digest="${EXISTAN_IMAGE_DIGEST:-}" base last
  if [ -z "$digest" ]; then
    printf '%s' "$EXISTAN_IMAGE"
    return 0
  fi
  if ! [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    die "EXISTAN_IMAGE_DIGEST must look like sha256:<64 hex chars>"
  fi
  base="${EXISTAN_IMAGE%%@*}"
  last="${base##*/}"
  if [[ "$last" == *:* ]]; then
    base="${base%:*}"
  fi
  printf '%s@%s' "$base" "$digest"
}

# ---------------------------------------------------------------------------
# Randomness / org metadata (uuid + setup token, root-owned 0600)
# ---------------------------------------------------------------------------
existan_random_hex() {
  local bytes="${1:-32}"
  if command -v openssl >/dev/null 2>&1; then
    openssl rand -hex "$bytes"
  else
    head -c "$bytes" /dev/urandom | od -An -tx1 | tr -d ' \n'
  fi
}

existan_new_uuid() {
  local u
  if [ -r /proc/sys/kernel/random/uuid ]; then
    u="$(cat /proc/sys/kernel/random/uuid)"
  elif command -v uuidgen >/dev/null 2>&1; then
    u="$(uuidgen)"
  else
    u="$(existan_random_hex 16)"
    u="${u:0:8}-${u:8:4}-${u:12:4}-${u:16:4}-${u:20:12}"
  fi
  printf '%s' "${u,,}"
}

existan_uuid_ok() {
  [[ "$1" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]]
}

existan_meta_write() {
  local slug="$1" uuid="$2" token="$3" meta dir tmp
  meta="$(existan_org_meta "$slug")"
  dir="$(dirname "$meta")"
  [ ! -L "$meta" ] || die "refusing symlinked ${meta}"
  tmp="$(mktemp "${dir}/.org.meta.XXXXXX")"
  chmod 0600 "$tmp"
  printf 'uuid=%s\nsetup_token=%s\n' "$uuid" "$token" >"$tmp"
  mv -f "$tmp" "$meta"
}

# Mint uuid / setup token when missing (legacy orgs).
existan_meta_ensure() {
  local slug="$1" meta uuid token changed=0
  meta="$(existan_org_meta "$slug")"
  uuid="$(existan_env_get "$meta" uuid)"
  token="$(existan_env_get "$meta" setup_token)"
  if [ -n "$uuid" ] && ! existan_uuid_ok "$uuid"; then
    die "invalid uuid in ${meta}"
  fi
  if [ -z "$uuid" ]; then
    uuid="$(existan_new_uuid)"
    changed=1
    log WARN "org ${slug} had no uuid; minted ${uuid} (B2 prefix orgs/<uuid>/ — earlier slug-prefixed replicas are not migrated)"
  fi
  if [ -z "$token" ]; then
    token="$(existan_random_hex 32)"
    changed=1
  fi
  if [ "$changed" -eq 1 ]; then
    existan_meta_write "$slug" "$uuid" "$token"
  fi
}

existan_org_uuid() {
  local slug="$1" uuid
  uuid="$(existan_env_get "$(existan_org_meta "$slug")" uuid)"
  if [ -z "$uuid" ]; then
    existan_meta_ensure "$slug"
    uuid="$(existan_env_get "$(existan_org_meta "$slug")" uuid)"
  fi
  existan_uuid_ok "$uuid" || die "invalid uuid for org ${slug}"
  printf '%s' "$uuid"
}

existan_chown_container() {
  if chown -h "${EXISTAN_CONTAINER_UID}:${EXISTAN_CONTAINER_GID}" "$@" 2>/dev/null; then
    return 0
  fi
  if [ "$(id -u)" -eq 0 ]; then
    die "could not chown $* to ${EXISTAN_CONTAINER_UID}:${EXISTAN_CONTAINER_GID}"
  fi
  log WARN "could not chown $* (need root on a real host)"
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
    if existan_cmd_docker inspect "$EXISTAN_CADDY_CONTAINER" >/dev/null 2>&1; then
      existan_cmd_docker exec "$EXISTAN_CADDY_CONTAINER" caddy "$@"
    else
      caddy "$@"
    fi
  fi
}

existan_caddy_available() {
  [ -n "${EXISTAN_BIN_CADDY:-}" ] && return 0
  existan_cmd_docker inspect "$EXISTAN_CADDY_CONTAINER" >/dev/null 2>&1 && return 0
  command -v caddy >/dev/null 2>&1
}

existan_cmd_litestream() {
  if [ -n "${EXISTAN_BIN_LITESTREAM:-}" ]; then
    existan_with_b2_env "$EXISTAN_BIN_LITESTREAM" "$@"
  else
    existan_with_b2_env litestream "$@"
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
    existan_with_b2_env "$EXISTAN_BIN_RCLONE" "$@"
  else
    existan_with_b2_env rclone "$@"
  fi
}

existan_cmd_iptables() {
  if [ -n "${EXISTAN_BIN_IPTABLES:-}" ]; then
    "$EXISTAN_BIN_IPTABLES" "$@"
  else
    iptables "$@"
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
# Litestream config generator (atomic). B2 prefix uses the org UUID.
# ---------------------------------------------------------------------------
existan_generate_litestream_yml() {
  local out="${1:-$EXISTAN_LITESTREAM_CONFIG}"
  local tmp dir slug db_path endpoint bucket uuid slug_dir
  dir="$(dirname "$out")"
  mkdir -p "$dir"
  existan_load_b2_meta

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
        [ ! -L "$slug_dir" ] || continue
        slug="$(basename "$slug_dir")"
        existan_slug_ok "$slug" || continue
        db_path="${slug_dir}/data/existan.db"
        if [ -z "$bucket" ] || [ -z "$endpoint" ]; then
          printf '  - path: %s\n' "$db_path"
          printf '    replicas: []\n'
          continue
        fi
        uuid="$(existan_org_uuid "$slug")"
        printf '  - path: %s\n' "$db_path"
        printf '    replicas:\n'
        printf '      - type: s3\n'
        printf '        bucket: %s\n' "$bucket"
        printf '        path: orgs/%s/existan.db\n' "$uuid"
        printf '        endpoint: %s\n' "$endpoint"
        printf '        force-path-style: true\n'
      done
    fi
  } >"$tmp"

  if ! grep -q '^  - path:' "$tmp"; then
    cat >"$tmp" <<'EOF'
# Generated by existan-org — do not edit by hand.
dbs: []
EOF
  fi

  chmod 640 "$tmp"
  mv -f "$tmp" "$out"
  log OK "wrote ${out}"
}

# Restart (not reload: Litestream has no SIGHUP config reload) and assert active.
existan_reload_litestream() {
  local i
  if [ -z "${B2_BUCKET:-}" ]; then
    log WARN "B2 not configured; litestream.service not restarted (config updated for next start)"
    return 0
  fi
  log STEP "restarting litestream.service"
  if ! existan_cmd_systemctl restart litestream.service; then
    existan_litestream_fail "could not restart litestream.service"
    return 0
  fi
  for i in 1 2 3 4 5; do
    if existan_cmd_systemctl is-active --quiet litestream.service; then
      log OK "litestream.service active"
      return 0
    fi
    sleep 1
  done
  existan_litestream_fail "litestream.service is not active after restart"
}

existan_litestream_fail() {
  if [ "${EXISTAN_LITESTREAM_OPTIONAL:-0}" = "1" ]; then
    log WARN "$1 (backups NOT running)"
    return 0
  fi
  die "$1 — replication is not running; check: journalctl -u litestream"
}

# ---------------------------------------------------------------------------
# Caddy (flock + atomic write + validate before reload; failures are fatal)
# ---------------------------------------------------------------------------
existan_caddy_lock() {
  command -v flock >/dev/null 2>&1 || die "flock is required (util-linux)"
  mkdir -p "$EXISTAN_CADDY_ORGS_DIR"
  exec {EXISTAN_CADDY_LOCK_FD}>"${EXISTAN_CADDY_ORGS_DIR}/.existan-caddy.lock"
  flock -x "$EXISTAN_CADDY_LOCK_FD"
}

existan_caddy_unlock() {
  exec {EXISTAN_CADDY_LOCK_FD}>&-
}

existan_caddy_validate() {
  existan_caddy_available || die "Caddy not found; cannot validate configuration"
  existan_cmd_caddy validate --config "${EXISTAN_CADDYFILE:-/etc/caddy/Caddyfile}" >/dev/null
}

existan_write_caddy_route() {
  local slug="$1"
  local caddy_file container tmp bak=""
  caddy_file="$(existan_caddy_file "$slug")"
  container="$(existan_container_name "$slug")"
  if [ -z "${BASE_DOMAIN:-}" ]; then
    die "BASE_DOMAIN is not set in ${EXISTAN_HOST_CONFIG_DIR}/config.env"
  fi
  existan_caddy_lock
  tmp="$(mktemp "${EXISTAN_CADDY_ORGS_DIR}/.${slug}.XXXXXX")"
  cat >"$tmp" <<EOF
# Org: ${slug}
${slug}.${BASE_DOMAIN} {
	encode gzip
	reverse_proxy ${container}:8765 {
		header_up X-Forwarded-Proto {scheme}
		header_up X-Forwarded-Host {host}
	}
}
EOF
  chmod 0644 "$tmp"
  if [ -f "$caddy_file" ]; then
    bak="$(mktemp "${EXISTAN_CADDY_ORGS_DIR}/.${slug}.bak.XXXXXX")"
    cp -p "$caddy_file" "$bak"
  fi
  mv -f "$tmp" "$caddy_file"
  if ! existan_caddy_validate; then
    if [ -n "$bak" ]; then mv -f "$bak" "$caddy_file"; else rm -f "$caddy_file"; fi
    existan_caddy_unlock
    die "Caddy config invalid after writing ${caddy_file}; rolled back"
  fi
  [ -z "$bak" ] || rm -f "$bak"
  existan_caddy_unlock
  log OK "wrote Caddy route ${caddy_file}"
}

existan_remove_caddy_route() {
  local slug="$1"
  local caddy_file
  caddy_file="$(existan_caddy_file "$slug")"
  existan_caddy_lock
  if [ -f "$caddy_file" ]; then
    rm -f "$caddy_file"
    log OK "removed Caddy route ${caddy_file}"
  fi
  existan_caddy_unlock
}

existan_reload_caddy() {
  log STEP "validating and reloading Caddy"
  existan_caddy_available || die "Caddy not found; route files updated but cannot be reloaded"
  existan_caddy_lock
  if ! existan_caddy_validate; then
    existan_caddy_unlock
    die "Caddy validate failed; not reloading"
  fi
  if ! existan_cmd_caddy reload --config "${EXISTAN_CADDYFILE:-/etc/caddy/Caddyfile}" >/dev/null; then
    existan_caddy_unlock
    die "failed to reload Caddy"
  fi
  existan_caddy_unlock
  log OK "Caddy reloaded"
}

# ---------------------------------------------------------------------------
# Org allowlist (parsed, never sourced)
# ---------------------------------------------------------------------------
existan_org_allowlist() {
  local slug="$1" envf allow
  envf="$(existan_org_env "$slug")"
  [ -f "$envf" ] || return 0
  [ ! -L "$envf" ] || die "refusing symlinked ${envf}"
  allow="$(existan_env_get "$envf" EXISTAN_PLUGIN_HTTP_ALLOWLIST)"
  [ -n "$allow" ] || return 0
  if ! [[ "$allow" =~ ^[A-Za-z0-9.*_-]+(,[A-Za-z0-9.*_-]+)*$ ]]; then
    die "invalid EXISTAN_PLUGIN_HTTP_ALLOWLIST in ${envf} (comma-separated host names only)"
  fi
  printf '%s' "$allow"
}

existan_org_wants_egress() {
  local allow
  allow="$(existan_org_allowlist "$1")"
  [ -n "$allow" ]
}

# ---------------------------------------------------------------------------
# Org network
# ---------------------------------------------------------------------------
existan_docker_supports_isolated() {
  local v major
  v="$(existan_cmd_docker version --format '{{.Server.Version}}' 2>/dev/null || true)"
  major="${v%%.*}"
  if [[ "$major" =~ ^[0-9]+$ ]] && [ "$major" -ge 27 ]; then
    return 0
  fi
  existan_cmd_docker network create --help 2>/dev/null | grep -q 'gateway_mode_ipv4'
}

existan_network_is_internal() {
  existan_cmd_docker network inspect -f '{{.Internal}}' "$1" 2>/dev/null | tr -d '[:space:]'
}

existan_create_org_network() {
  local slug="$1" net="$2" want_internal="$3"
  local -a base=(network create --driver bridge --label "existan.org=${slug}")
  if [ "$want_internal" = "true" ]; then
    base+=(--internal)
    if existan_docker_supports_isolated; then
      if existan_cmd_docker "${base[@]}" -o com.docker.network.bridge.gateway_mode_ipv4=isolated "$net"; then
        return 0
      fi
      log WARN "gateway_mode_ipv4=isolated rejected; retrying plain --internal"
    fi
  fi
  existan_cmd_docker "${base[@]}" "$net"
}

existan_ensure_org_network() {
  local slug="$1"
  local net want_internal cur
  net="$(existan_network_name "$slug")"
  if existan_org_wants_egress "$slug"; then
    want_internal="false"
    log WARN "plugin egress requested — network ${net} is NOT internal; host firewall rules will restrict it"
  else
    want_internal="true"
  fi

  if existan_cmd_docker network inspect "$net" >/dev/null 2>&1; then
    cur="$(existan_network_is_internal "$net")"
    if [ "$cur" != "$want_internal" ]; then
      log WARN "network ${net} Internal=${cur:-unknown} but want ${want_internal}; recreating"
      if existan_cmd_docker inspect "$EXISTAN_CADDY_CONTAINER" >/dev/null 2>&1; then
        existan_cmd_docker network disconnect "$net" "$EXISTAN_CADDY_CONTAINER" 2>/dev/null || true
      fi
      existan_firewall_remove_net "$net"
      existan_cmd_docker network rm "$net" || die "could not remove mismatched network ${net} (stop the org container first)"
      existan_create_org_network "$slug" "$net" "$want_internal"
      log OK "network ${net} recreated"
    else
      log INFO "network ${net} already exists (internal=${cur})"
    fi
  else
    log STEP "creating network ${net} (internal=${want_internal})"
    existan_create_org_network "$slug" "$net" "$want_internal"
    log OK "network ${net} ready"
  fi

  existan_firewall_apply_net "$net" "$want_internal"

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
# Host firewall: stop org bridges reaching metadata, RFC1918, the host itself
# and other org bridges. --internal already blocks egress; these rules are
# required for non-internal (egress) networks and are defense in depth.
# ---------------------------------------------------------------------------
EXISTAN_FW_BLOCK_CIDRS=(169.254.0.0/16 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16 100.64.0.0/10)

existan_net_bridge_iface() {
  local net="$1" name id
  name="$(existan_cmd_docker network inspect -f '{{index .Options "com.docker.network.bridge.name"}}' "$net" 2>/dev/null | tr -d '[:space:]' || true)"
  if [ -n "$name" ] && [ "$name" != "<no" ]; then
    printf '%s' "$name"
    return 0
  fi
  id="$(existan_cmd_docker network inspect -f '{{.Id}}' "$net" 2>/dev/null | tr -d '[:space:]' || true)"
  [ -n "$id" ] || return 1
  printf 'br-%s' "${id:0:12}"
}

existan_all_bridge_cidrs() {
  local n s
  for n in $(existan_cmd_docker network ls --filter label=existan.org --format '{{.Name}}' 2>/dev/null || true) \
    "$EXISTAN_EDGE_NETWORK" bridge; do
    for s in $(existan_cmd_docker network inspect -f '{{range .IPAM.Config}}{{.Subnet}} {{end}}' "$n" 2>/dev/null || true); do
      [[ "$s" =~ ^[0-9.]+/[0-9]+$ ]] && printf '%s\n' "$s"
    done
  done | sort -u
}

existan_ipt_rule() {
  # existan_ipt_rule <I|D> <chain> <rule...>
  local op="$1" chain="$2"
  shift 2
  if [ "$op" = "I" ]; then
    existan_cmd_iptables -C "$chain" "$@" 2>/dev/null || existan_cmd_iptables -I "$chain" "$@"
  else
    existan_cmd_iptables -C "$chain" "$@" 2>/dev/null && existan_cmd_iptables -D "$chain" "$@" || true
  fi
}

# Rules are inserted at the top; later inserts win, so the ACCEPTs go last.
existan_firewall_rules() {
  local op="$1" br="$2" cidr
  existan_ipt_rule "$op" INPUT -i "$br" -j DROP
  existan_ipt_rule "$op" INPUT -i "$br" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
  for cidr in "${EXISTAN_FW_BLOCK_CIDRS[@]}" $(existan_all_bridge_cidrs); do
    existan_ipt_rule "$op" DOCKER-USER -i "$br" -d "$cidr" -j DROP
  done
  existan_ipt_rule "$op" DOCKER-USER -i "$br" -o "$br" -j ACCEPT
}

existan_firewall_apply_net() {
  local net="$1" internal="${2:-true}" br
  if [ -z "${EXISTAN_BIN_IPTABLES:-}" ] && ! command -v iptables >/dev/null 2>&1; then
    if [ "$internal" = "false" ]; then
      die "iptables is required to firewall egress network ${net}"
    fi
    log WARN "iptables not found; skipping host firewall rules for ${net}"
    return 0
  fi
  br="$(existan_net_bridge_iface "$net")" || { log WARN "no bridge for ${net}; firewall skipped"; return 0; }
  existan_cmd_iptables -N DOCKER-USER 2>/dev/null || true
  existan_firewall_rules I "$br"
  log OK "host firewall rules applied for ${net} (${br})"
}

existan_firewall_remove_net() {
  local net="$1" br
  if [ -z "${EXISTAN_BIN_IPTABLES:-}" ] && ! command -v iptables >/dev/null 2>&1; then
    return 0
  fi
  br="$(existan_net_bridge_iface "$net")" || return 0
  existan_firewall_rules D "$br"
}

existan_firewall_apply_all() {
  local slug_dir slug
  [ -d "$EXISTAN_ORGS_ROOT" ] || return 0
  for slug_dir in "$EXISTAN_ORGS_ROOT"/*; do
    [ -d "$slug_dir" ] || continue
    slug="$(basename "$slug_dir")"
    existan_slug_ok "$slug" || continue
    if existan_cmd_docker network inspect "$(existan_network_name "$slug")" >/dev/null 2>&1; then
      if existan_org_wants_egress "$slug"; then
        existan_firewall_apply_net "$(existan_network_name "$slug")" false
      else
        existan_firewall_apply_net "$(existan_network_name "$slug")" true
      fi
    fi
  done
}

# ---------------------------------------------------------------------------
# Docker run flags for an org (printed as lines for tests / assembly)
# ---------------------------------------------------------------------------
existan_org_run_args() {
  local slug="$1"
  local name net data_dir plugins_dir runtime mem
  name="$(existan_container_name "$slug")"
  net="$(existan_network_name "$slug")"
  data_dir="$(existan_org_data "$slug")"
  plugins_dir="$(existan_org_plugins "$slug")"
  runtime="${EXISTAN_RUNTIME:-runsc}"
  mem="${EXISTAN_ORG_MEMORY:-256m}"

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
--memory=${mem}
--memory-swap=${mem}
--cpus=1
--log-opt
max-size=10m
--log-opt
max-file=3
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
--env
EXISTAN_SETUP_TOKEN
--label
existan.org=${slug}
EOF

  local allow
  allow="$(existan_org_allowlist "$slug")"
  if [ -n "$allow" ]; then
    printf '%s\n' --env "EXISTAN_PLUGIN_HTTP_ALLOWLIST=${allow}"
  fi
}

# Single guarded entry point for starting an org container. The setup token is
# passed through the docker client's environment, not argv.
existan_run_org_container() {
  local slug="$1" line image token
  local -a run_args=()
  existan_meta_ensure "$slug"
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    run_args+=("$line")
  done < <(existan_org_run_args "$slug")
  image="$(existan_image_ref)"
  existan_assert_no_secrets_in_argv "${run_args[@]}" "$image"
  token="$(existan_env_get "$(existan_org_meta "$slug")" setup_token)"
  (
    export EXISTAN_SETUP_TOKEN="$token"
    existan_cmd_docker run -d "${run_args[@]}" "$image"
  )
}
