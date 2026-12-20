#!/usr/bin/env bash
# Launch Existan: Rust + SQLite standalone binary (web/dist embedded at compile time).
# Pure ASCII only (all bytes < 128).
set -euo pipefail
cd "$(dirname "$0")"

# Color helpers (respect NO_COLOR; disable when stdout is not a TTY).
if [ -n "${NO_COLOR:-}" ] || [ ! -t 1 ]; then
  C_RESET=""
  C_CYAN=""
  C_MAGENTA=""
  C_GREEN=""
  C_YELLOW=""
  C_RED=""
  C_BLUE=""
else
  C_RESET=$'\033[0m'
  C_CYAN=$'\033[36m'
  C_MAGENTA=$'\033[35m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_RED=$'\033[31m'
  C_BLUE=$'\033[34m'
fi

log() {
  local level="$1"
  shift
  local msg="$*"
  local ts
  ts="$(date +%H:%M:%S)"
  local tag color
  case "$level" in
    INFO) tag="[INFO]"; color="$C_CYAN" ;;
    STEP) tag="[STEP]"; color="$C_MAGENTA" ;;
    OK)   tag="[OK]  "; color="$C_GREEN" ;;
    WARN) tag="[WARN]"; color="$C_YELLOW" ;;
    ERR)  tag="[ERR] "; color="$C_RED" ;;
    *)    tag="[LOG] "; color="" ;;
  esac
  printf '%s %s%s%s %s\n' "$ts" "$color" "$tag" "$C_RESET" "$msg"
}

NO_PULL=0
BUILD_WEB=0
REBUILD=0
DEV_WEB_DIST=0
HOST_ADDRESS="${EXISTAN_HOST:-127.0.0.1}"
PORT="${EXISTAN_PORT:-8765}"
DB_PATH="${EXISTAN_DB_PATH:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --no-pull) NO_PULL=1 ;;
    --build-web) BUILD_WEB=1 ;;
    --rebuild) REBUILD=1 ;;
    --dev-web-dist) DEV_WEB_DIST=1 ;;
    --host) HOST_ADDRESS="$2"; shift ;;
    --port) PORT="$2"; shift ;;
    --db) DB_PATH="$2"; shift ;;
    -h|--help)
      cat <<'EOF'
Usage: ./run.sh [options]

  --no-pull         Skip git checkout/pull
  --build-web       Rebuild web/dist before embedding
  --rebuild         Force cargo build --release
  --dev-web-dist    Serve UI from web/dist on disk
  --host <addr>     Bind host (default 127.0.0.1)
  --port <port>     Bind port (default 8765)
  --db <path>       SQLite path (default ./existan.db)
EOF
      exit 0
      ;;
    *)
      log ERR "Unknown option: $1"
      exit 1
      ;;
  esac
  shift
done

printf '\n'
printf '%s========================================%s\n' "$C_BLUE" "$C_RESET"
printf '%s       === EXISTAN LAUNCHER ===%s\n' "$C_MAGENTA" "$C_RESET"
printf '%s========================================%s\n' "$C_BLUE" "$C_RESET"
printf '\n'

log INFO "Repo directory: $(pwd)"

pulled_new_commits=0
if [ "$NO_PULL" -eq 1 ]; then
  log INFO "Skipping git checkout/pull (--no-pull)."
else
  branch="$(git rev-parse --abbrev-ref HEAD)"
  log INFO "Current git branch: ${branch}"

  if [ "$branch" != "main" ]; then
    log STEP "Switching to main..."
    git checkout main
    log OK "Now on main."
  else
    log OK "Already on main."
  fi

  head_before="$(git rev-parse HEAD)"
  log STEP "Pulling latest from origin/main (git pull --ff-only)..."
  git pull --ff-only
  head_after="$(git rev-parse HEAD)"
  head="$(git log -1 --oneline)"
  if [ "$head_before" != "$head_after" ]; then
    pulled_new_commits=1
    log OK "Pulled new commits: ${head_before:0:7} -> ${head_after:0:7}"
    log INFO "HEAD is now: ${head}"
    log INFO "Will rebuild web/ and server-rs so the embedded binary matches origin/main."
  else
    log OK "Up to date: ${head}"
  fi
fi

log INFO "Mode: Rust + SQLite standalone (server-rs)."

log STEP "Detecting cargo..."
if ! command -v cargo >/dev/null 2>&1; then
  log ERR "cargo is not available on PATH."
  log ERR "Install Rust from https://rustup.rs then re-open this shell."
  exit 1
fi
cargo_ver="$(cargo --version 2>&1)"
log OK "cargo: ${cargo_ver}"

log STEP "Detecting Node.js and npm..."
if ! command -v node >/dev/null 2>&1; then
  log ERR "node is not available on PATH."
  exit 1
fi
if ! command -v npm >/dev/null 2>&1; then
  log ERR "npm is not available on PATH."
  exit 1
fi
node_ver="$(node --version 2>&1)"
npm_ver="$(npm --version 2>&1)"
log OK "Node: ${node_ver}"
log OK "npm:  ${npm_ver}"

if [ ! -f web/package.json ]; then
  log ERR "Missing web/package.json."
  exit 1
fi
if [ ! -f server-rs/Cargo.toml ]; then
  log ERR "Missing server-rs/Cargo.toml."
  exit 1
fi

if [ ! -d web/node_modules ]; then
  log STEP "web/node_modules missing - running npm install..."
  (cd web && npm install)
  log OK "npm install complete."
else
  log OK "web/node_modules already present."
fi

did_web_build=0
need_web_build=0
if [ "$BUILD_WEB" -eq 1 ] || [ "$pulled_new_commits" -eq 1 ] || [ ! -f web/dist/index.html ]; then
  need_web_build=1
fi
if [ "$need_web_build" -eq 1 ]; then
  if [ "$pulled_new_commits" -eq 1 ] && [ "$BUILD_WEB" -eq 0 ]; then
    log STEP "HEAD changed after pull - rebuilding web (npm run build) for embed..."
  else
    log STEP "Building web (npm run build) before embedding into existan..."
  fi
  (cd web && npm run build)
  log OK "web/dist ready for embed."
  did_web_build=1
else
  log OK "web/dist already present (pass --build-web to rebuild before embed)."
fi

release_bin="server-rs/target/release/existan"
need_rust_build=0
if [ "$REBUILD" -eq 1 ] || [ "$pulled_new_commits" -eq 1 ] || [ "$did_web_build" -eq 1 ] || [ ! -x "$release_bin" ]; then
  need_rust_build=1
fi

if [ -z "$DB_PATH" ]; then
  DB_PATH="$(pwd)/existan.db"
fi

export EXISTAN_DB_PATH="$DB_PATH"
export EXISTAN_HOST="$HOST_ADDRESS"
export EXISTAN_PORT="$PORT"

if [ "$DEV_WEB_DIST" -eq 1 ]; then
  export EXISTAN_WEB_DIST="$(pwd)/web/dist"
  log INFO "EXISTAN_WEB_DIST = ${EXISTAN_WEB_DIST} (--dev-web-dist disk override)"
elif [ -n "${EXISTAN_WEB_DIST:-}" ]; then
  log INFO "EXISTAN_WEB_DIST = ${EXISTAN_WEB_DIST} (from environment)"
else
  log INFO "EXISTAN_WEB_DIST unset (serving embedded web/dist from the binary)."
fi

log INFO "EXISTAN_DB_PATH  = ${EXISTAN_DB_PATH}"
log INFO "EXISTAN_HOST     = ${EXISTAN_HOST}"
log INFO "EXISTAN_PORT     = ${EXISTAN_PORT}"

printf '\n'
if [ "$need_rust_build" -eq 1 ]; then
  log STEP "Building server-rs (cargo build --release) with embedded web/dist..."
  (cd server-rs && cargo build --release)
  log OK "Release binary ready."
fi

if [ ! -x "$release_bin" ]; then
  log ERR "Release binary not found after build."
  exit 1
fi

log STEP "Starting standalone binary: ${release_bin}"
log INFO "Open http://${HOST_ADDRESS}:${PORT}"
printf '\n'
exec "$release_bin"
