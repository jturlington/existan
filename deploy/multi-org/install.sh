#!/usr/bin/env bash
# Idempotent single-server installer for Existan multi-org hosting.
# Targets fresh Ubuntu/Debian. Supports flags, env vars, and --dry-run.
# Pure ASCII. Honors NO_COLOR / FORCE_COLOR.
set -euo pipefail
umask 077

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

DRY_RUN=0
SKIP_DOCKER=0
SKIP_GVISOR=0
SKIP_CADDY=0
SKIP_LITESTREAM=0
SKIP_IMAGE=0
EXISTAN_IMAGE_SRC="${EXISTAN_IMAGE:-existan:latest}"
BASE_DOMAIN="${BASE_DOMAIN:-}"
ACME_EMAIL="${ACME_EMAIL:-}"
EXISTAN_RUNTIME="${EXISTAN_RUNTIME:-runsc}"

# shellcheck disable=SC1091
. "${SCRIPT_DIR}/bin/existan-lib.sh"

usage() {
  cat <<'EOF'
Usage: deploy/multi-org/install.sh [options]

Idempotent host setup for multi-org Existan (Docker + gVisor + Caddy + Litestream).

Options:
  --base-domain <domain>     Wildcard DNS base (e.g. boards.example.com)
  --acme-email <email>       Let's Encrypt / ACME contact email
  --image <name>             Docker image to build/use (default: existan:latest)
  --runtime <name>           Container runtime (default: runsc)
  --skip-docker              Assume Docker is already installed
  --skip-gvisor              Skip gVisor/runsc install
  --skip-caddy               Skip Caddy container setup
  --skip-litestream          Skip Litestream + rclone install
  --skip-image               Skip docker build of existan image
  --dry-run                  Print actions without changing the system
  -h, --help                 Show help

Also honors env: BASE_DOMAIN, ACME_EMAIL, EXISTAN_IMAGE, EXISTAN_RUNTIME,
B2_BUCKET, B2_REGION, B2_KEY_ID, B2_APPLICATION_KEY,
EXISTAN_IMAGE_DIGEST (sha256:... pin), EXISTAN_RUNSC_RELEASE (default: latest),
EXISTAN_LITESTREAM_SHA256 (fallback when no .sha256 asset), EXISTAN_CADDY_IMAGE.

Org creation is intentional and CLI-only: after install, run
  existan-org create <slug>
and hand the printed SETUP_URL + one-time SETUP_TOKEN to the org admin.
EOF
}

run() {
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: $*"
    return 0
  fi
  "$@"
}

run_sh() {
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: $*"
    return 0
  fi
  bash -c "$*"
}

need_root() {
  if [ "$DRY_RUN" -eq 1 ]; then
    return 0
  fi
  if [ "$(id -u)" -ne 0 ]; then
    die "run as root (or use --dry-run)"
  fi
}

while [ $# -gt 0 ]; do
  case "$1" in
    --base-domain) BASE_DOMAIN="${2:-}"; shift ;;
    --acme-email) ACME_EMAIL="${2:-}"; shift ;;
    --image) EXISTAN_IMAGE_SRC="${2:-}"; shift ;;
    --runtime) EXISTAN_RUNTIME="${2:-}"; shift ;;
    --skip-docker) SKIP_DOCKER=1 ;;
    --skip-gvisor) SKIP_GVISOR=1 ;;
    --skip-caddy) SKIP_CADDY=1 ;;
    --skip-litestream) SKIP_LITESTREAM=1 ;;
    --skip-image) SKIP_IMAGE=1 ;;
    --dry-run) DRY_RUN=1; FORCE_COLOR="${FORCE_COLOR:-1}"; existan_init_colors ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option: $1" ;;
  esac
  shift
done

EXISTAN_IMAGE="$EXISTAN_IMAGE_SRC"

log STEP "Existan multi-org host installer"
log INFO "repo=${REPO_ROOT} dry_run=${DRY_RUN} runtime=${EXISTAN_RUNTIME} image=${EXISTAN_IMAGE}"

need_root

if [ -z "$BASE_DOMAIN" ] && [ "$DRY_RUN" -eq 0 ]; then
  if [ -t 0 ]; then
    printf 'Base domain (e.g. boards.example.com): '
    read -r BASE_DOMAIN
  fi
fi
[ -n "$BASE_DOMAIN" ] || die "BASE_DOMAIN is required (--base-domain or env)"

if [ -z "$ACME_EMAIL" ] && [ "$DRY_RUN" -eq 0 ] && [ -t 0 ]; then
  printf 'ACME email for HTTPS certificates: '
  read -r ACME_EMAIL
fi
[ -n "$ACME_EMAIL" ] || ACME_EMAIL="admin@${BASE_DOMAIN}"

# ---------------------------------------------------------------------------
# Packages / Docker
# ---------------------------------------------------------------------------
install_docker() {
  if [ "$SKIP_DOCKER" -eq 1 ]; then
    log INFO "skipping Docker install"
    return 0
  fi
  if command -v docker >/dev/null 2>&1; then
    log OK "Docker already present: $(docker --version 2>/dev/null || true)"
    return 0
  fi
  log STEP "installing Docker Engine"
  run apt-get update -y
  run apt-get install -y --no-install-recommends ca-certificates curl gnupg lsb-release apt-transport-https
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would add Docker apt repo and install docker-ce"
    return 0
  fi
  install -m 0755 -d /etc/apt/keyrings
  if [ ! -f /etc/apt/keyrings/docker.gpg ]; then
    curl -fsSL https://download.docker.com/linux/ubuntu/gpg | gpg --dearmor -o /etc/apt/keyrings/docker.gpg
    chmod a+r /etc/apt/keyrings/docker.gpg
  fi
  local codename
  codename="$(. /etc/os-release && echo "${VERSION_CODENAME:-stable}")"
  local arch
  arch="$(dpkg --print-architecture)"
  echo "deb [arch=${arch} signed-by=/etc/apt/keyrings/docker.gpg] https://download.docker.com/linux/ubuntu ${codename} stable" \
    > /etc/apt/sources.list.d/docker.list
  apt-get update -y
  apt-get install -y docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
  systemctl enable --now docker
  log OK "Docker Engine installed"
}

install_gvisor() {
  if [ "$SKIP_GVISOR" -eq 1 ]; then
    log INFO "skipping gVisor install"
    return 0
  fi
  if [ "$EXISTAN_RUNTIME" != "runsc" ]; then
    log INFO "EXISTAN_RUNTIME=${EXISTAN_RUNTIME} — skipping gVisor"
    return 0
  fi
  log STEP "installing gVisor runsc"
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would install runsc and register Docker runtime"
    return 0
  fi
  if ! command -v runsc >/dev/null 2>&1; then
    (
      set -e
      ARCH="$(uname -m)"
      REL="${EXISTAN_RUNSC_RELEASE:-latest}"
      URL="https://storage.googleapis.com/gvisor/releases/release/${REL}/${ARCH}"
      WORK="$(mktemp -d)"
      trap 'rm -rf "$WORK"' EXIT
      curl -fsSL "${URL}/runsc" -o "${WORK}/runsc"
      curl -fsSL "${URL}/runsc.sha512" -o "${WORK}/runsc.sha512" \
        || die "could not fetch runsc.sha512 - refusing unverified binary"
      (cd "$WORK" && sha512sum -c runsc.sha512) \
        || die "runsc checksum mismatch"
      install -m 0755 "${WORK}/runsc" /usr/local/bin/runsc
    )
  fi
  install -d -m 0755 /etc/docker
  if [ -f /etc/docker/daemon.json ]; then
    if ! grep -q '"runsc"' /etc/docker/daemon.json; then
      log WARN "daemon.json exists; ensure runsc is registered under runtimes.runsc.path=/usr/local/bin/runsc"
    fi
  else
    cat >/etc/docker/daemon.json <<'EOF'
{
  "runtimes": {
    "runsc": {
      "path": "/usr/local/bin/runsc"
    }
  }
}
EOF
  fi
  systemctl restart docker || true
  if docker info --format '{{json .Runtimes}}' 2>/dev/null | grep -q '"runsc"'; then
    log OK "gVisor runsc registered with Docker"
  else
    log WARN "runsc may not be visible yet — check docker info / daemon.json"
  fi
}

install_litestream_rclone() {
  if [ "$SKIP_LITESTREAM" -eq 1 ]; then
    log INFO "skipping Litestream/rclone"
    return 0
  fi
  log STEP "installing Litestream + rclone"
  run apt-get update -y
  run apt-get install -y --no-install-recommends rclone ca-certificates curl
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would download litestream binary"
    return 0
  fi
  if ! command -v litestream >/dev/null 2>&1; then
    local ver="v0.3.13"
    local arch
    arch="$(uname -m)"
    case "$arch" in
      x86_64|amd64) arch="amd64" ;;
      aarch64|arm64) arch="arm64" ;;
      *) die "unsupported arch for litestream: ${arch}" ;;
    esac
    local url="https://github.com/benbjohnson/litestream/releases/download/${ver}/litestream-${ver}-linux-${arch}.tar.gz"
    (
      set -e
      work="$(mktemp -d)"
      trap 'rm -rf "$work"' EXIT
      curl -fsSL "$url" -o "${work}/litestream.tgz"
      want="${EXISTAN_LITESTREAM_SHA256:-}"
      if [ -z "$want" ]; then
        want="$(curl -fsSL "${url}.sha256" 2>/dev/null | awk '{print $1}' | head -n1 || true)"
      fi
      [[ "$want" =~ ^[0-9a-fA-F]{64}$ ]] \
        || die "no SHA-256 for litestream (set EXISTAN_LITESTREAM_SHA256 from the release page)"
      got="$(sha256sum "${work}/litestream.tgz" | awk '{print $1}')"
      [ "${got,,}" = "${want,,}" ] || die "litestream checksum mismatch"
      tar -xzf "${work}/litestream.tgz" -C "$work" litestream
      install -m 0755 "${work}/litestream" /usr/local/bin/litestream
    )
  fi
  log OK "litestream=$(command -v litestream) rclone=$(command -v rclone)"
}

# ---------------------------------------------------------------------------
# Host layout
# ---------------------------------------------------------------------------
write_host_config() {
  log STEP "writing host config under /etc/existan-host"
  run install -d -m 0700 /etc/existan-host
  run install -d -m 0750 /srv/existan/orgs
  run install -d -m 0755 /etc/caddy /etc/caddy/existan-orgs.d
  run install -d -m 0700 /var/lib/existan/caddy /var/lib/existan/caddy-config /var/lib/litestream
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would write config.env / b2.env"
    return 0
  fi
  cat >/etc/existan-host/config.env <<EOF
# Existan multi-org host configuration
BASE_DOMAIN=${BASE_DOMAIN}
ACME_EMAIL=${ACME_EMAIL}
EXISTAN_IMAGE=${EXISTAN_IMAGE}
EXISTAN_IMAGE_DIGEST=${EXISTAN_IMAGE_DIGEST:-}
EXISTAN_RUNTIME=${EXISTAN_RUNTIME}
EXISTAN_CONTAINER_UID=10001
EXISTAN_CONTAINER_GID=10001
EXISTAN_ORGS_ROOT=/srv/existan/orgs
EXISTAN_CADDY_ORGS_DIR=/etc/caddy/existan-orgs.d
EXISTAN_CADDY_CONTAINER=existan-caddy
EXISTAN_EDGE_NETWORK=existan-edge
EXISTAN_LITESTREAM_CONFIG=/etc/existan-host/litestream.yml
EXISTAN_HOST_CONFIG_DIR=/etc/existan-host
EOF
  chmod 600 /etc/existan-host/config.env

  if [ ! -f /etc/existan-host/b2.env ]; then
    cat >/etc/existan-host/b2.env <<EOF
# Backblaze B2 credentials — never mount into org containers.
B2_BUCKET=${B2_BUCKET:-}
B2_REGION=${B2_REGION:-us-west-004}
B2_KEY_ID=${B2_KEY_ID:-}
B2_APPLICATION_KEY=${B2_APPLICATION_KEY:-}
B2_ENDPOINT=${B2_ENDPOINT:-https://s3.${B2_REGION:-us-west-004}.backblazeb2.com}
# Litestream / rclone S3 env aliases
LITESTREAM_ACCESS_KEY_ID=${B2_KEY_ID:-}
LITESTREAM_SECRET_ACCESS_KEY=${B2_APPLICATION_KEY:-}
AWS_ACCESS_KEY_ID=${B2_KEY_ID:-}
AWS_SECRET_ACCESS_KEY=${B2_APPLICATION_KEY:-}
EOF
  else
    log INFO "keeping existing /etc/existan-host/b2.env"
  fi
  chmod 600 /etc/existan-host/b2.env

  # Initial empty litestream config
  EXISTAN_ORGS_ROOT=/srv/existan/orgs EXISTAN_LITESTREAM_CONFIG=/etc/existan-host/litestream.yml \
    existan_generate_litestream_yml /etc/existan-host/litestream.yml
}

install_cli_and_units() {
  log STEP "installing existan-org CLI and systemd units"
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would install binaries to /usr/local/bin and units to /etc/systemd/system"
    return 0
  fi
  install -d -m 0755 /usr/local/lib/existan
  install -m 0755 "${SCRIPT_DIR}/bin/existan-lib.sh" /usr/local/lib/existan/existan-lib.sh
  install -m 0755 "${SCRIPT_DIR}/bin/existan-org" /usr/local/bin/existan-org
  install -m 0755 "${SCRIPT_DIR}/bin/existan-backup-plugins" /usr/local/bin/existan-backup-plugins
  install -m 0644 "${SCRIPT_DIR}/systemd/litestream.service" /etc/systemd/system/litestream.service
  install -m 0644 "${SCRIPT_DIR}/systemd/existan-plugins-backup.service" /etc/systemd/system/existan-plugins-backup.service
  install -m 0644 "${SCRIPT_DIR}/systemd/existan-plugins-backup.timer" /etc/systemd/system/existan-plugins-backup.timer
  install -m 0644 "${SCRIPT_DIR}/systemd/existan-firewall.service" /etc/systemd/system/existan-firewall.service
  systemctl daemon-reload
  systemctl enable litestream.service || true
  systemctl enable existan-firewall.service || true
  systemctl enable --now existan-plugins-backup.timer || true
  log OK "CLI + systemd units installed"
}

write_caddyfile() {
  log STEP "writing /etc/caddy/Caddyfile"
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would write Caddyfile"
    return 0
  fi
  install -d -m 0755 /etc/caddy /etc/caddy/existan-orgs.d
  {
    printf '{\n\temail %s\n}\n\n' "${ACME_EMAIL}"
    printf 'import /etc/caddy/existan-orgs.d/*.caddy\n'
  } >/etc/caddy/Caddyfile
  chmod 0644 /etc/caddy/Caddyfile
  # Ensure import glob never fails: drop a no-op if empty.
  if [ ! "$(ls -A /etc/caddy/existan-orgs.d 2>/dev/null)" ]; then
    printf '# placeholder\n' >/etc/caddy/existan-orgs.d/.keep.caddy
    chmod 0644 /etc/caddy/existan-orgs.d/.keep.caddy
  fi
  log OK "Caddyfile ready"
}

setup_caddy_container() {
  if [ "$SKIP_CADDY" -eq 1 ]; then
    log INFO "skipping Caddy"
    return 0
  fi
  log STEP "ensuring Caddy container on edge network"
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would create network existan-edge and run existan-caddy"
    return 0
  fi
  if ! docker network inspect existan-edge >/dev/null 2>&1; then
    docker network create --driver bridge existan-edge
  fi
  if docker inspect existan-caddy >/dev/null 2>&1; then
    log INFO "existan-caddy already exists — restarting to pick up mounts"
    docker rm -f existan-caddy || true
  fi
  docker run -d \
    --name existan-caddy \
    --restart unless-stopped \
    --network existan-edge \
    --cap-drop=ALL --cap-add=NET_BIND_SERVICE \
    --security-opt no-new-privileges:true \
    --read-only \
    --tmpfs /tmp:rw,noexec,nosuid,size=32m \
    --memory=512m --memory-swap=512m --pids-limit=256 \
    --log-opt max-size=10m --log-opt max-file=3 \
    -p 80:80 -p 443:443 -p 443:443/udp \
    -v /etc/caddy/Caddyfile:/etc/caddy/Caddyfile:ro \
    -v /etc/caddy/existan-orgs.d:/etc/caddy/existan-orgs.d:ro \
    -v /var/lib/existan/caddy:/data \
    -v /var/lib/existan/caddy-config:/config \
    "${EXISTAN_CADDY_IMAGE:-caddy:2-alpine}"
  log OK "existan-caddy listening on :80/:443"
}

# Host firewall helper: DOCKER-USER / INPUT rules keep org bridges away from
# host services, link-local metadata, RFC1918 and each other. Re-applied at
# boot by existan-firewall.service and on every create/upgrade-all.
install_host_firewall() {
  log STEP "applying host firewall rules for org networks"
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would run existan-org firewall --all and enable existan-firewall.service"
    return 0
  fi
  if ! command -v iptables >/dev/null 2>&1; then
    log WARN "iptables not found - install iptables/nftables compat; egress-enabled orgs will be refused"
    return 0
  fi
  /usr/local/bin/existan-org firewall --all || log WARN "firewall helper failed"
  if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q 'Status: active'; then
    log WARN "UFW is active: Docker bypasses UFW INPUT/FORWARD rules; the DOCKER-USER rules above are what protect the host"
  fi
}

build_image() {
  if [ "$SKIP_IMAGE" -eq 1 ]; then
    log INFO "skipping image build"
    return 0
  fi
  log STEP "building Docker image ${EXISTAN_IMAGE}"
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: docker build -t ${EXISTAN_IMAGE} ${REPO_ROOT}"
    return 0
  fi
  docker build -t "$EXISTAN_IMAGE" "$REPO_ROOT"
  log OK "image ${EXISTAN_IMAGE} ready"
}

configure_rclone_remote() {
  if [ "$SKIP_LITESTREAM" -eq 1 ]; then
    return 0
  fi
  if [ -z "${B2_KEY_ID:-}" ] || [ -z "${B2_APPLICATION_KEY:-}" ] || [ -z "${B2_BUCKET:-}" ]; then
    log WARN "B2 credentials incomplete — fill /etc/existan-host/b2.env then re-run rclone config or edit ~/.config/rclone/rclone.conf"
    return 0
  fi
  if [ "$DRY_RUN" -eq 1 ]; then
    log DEBUG "DRY-RUN: would configure rclone remote b2existan"
    return 0
  fi
  install -d -m 0700 /root/.config/rclone
  if ! grep -q '^\[b2existan\]' /root/.config/rclone/rclone.conf 2>/dev/null; then
    cat >>/root/.config/rclone/rclone.conf <<EOF
[b2existan]
type = b2
account = ${B2_KEY_ID}
key = ${B2_APPLICATION_KEY}
EOF
    chmod 600 /root/.config/rclone/rclone.conf
    log OK "rclone remote b2existan configured"
  else
    log INFO "rclone remote b2existan already present"
  fi
}

# ---------------------------------------------------------------------------
main_install() {
  install_docker
  install_gvisor
  install_litestream_rclone
  write_host_config
  write_caddyfile
  install_cli_and_units
  configure_rclone_remote
  build_image
  setup_caddy_container

  install_host_firewall

  if [ "$DRY_RUN" -eq 0 ] && command -v systemctl >/dev/null 2>&1; then
    if [ -n "${B2_BUCKET:-}" ] && [ -n "${B2_KEY_ID:-}" ]; then
      systemctl restart litestream.service || log WARN "start litestream after filling b2.env"
    else
      log WARN "litestream not started — set B2_* in /etc/existan-host/b2.env then: systemctl start litestream"
    fi
  fi

  echo
  log OK "host ready for orgs"
  log INFO "DNS: create wildcard A/AAAA  *.${BASE_DOMAIN}  -> this server"
  log INFO "create an org:  existan-org create acme"
  log INFO "hand off:       capture SETUP_URL + SETUP_TOKEN from create stdout for the org admin"
  log INFO "docs:           docs/multi-org-hosting.md"
}

main_install
