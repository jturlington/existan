#!/usr/bin/env bash
# Run all multi-org hosting tests.
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
MULTI="$(cd "$DIR/.." && pwd)"
ROOT="$(cd "$MULTI/../.." && pwd)"

# Colors
if [ -n "${NO_COLOR:-}" ] || { [ -z "${FORCE_COLOR:-}" ] && [ ! -t 1 ]; }; then
  C_RESET="" C_GREEN="" C_RED="" C_CYAN="" C_MAGENTA=""
else
  C_RESET=$'\033[0m' C_GREEN=$'\033[92m' C_RED=$'\033[91m' C_CYAN=$'\033[36m' C_MAGENTA=$'\033[35m'
fi

log() { printf '%s %s%s%s %s\n' "$(date +%H:%M:%S)" "$1" "$2" "$C_RESET" "$3"; }

chmod +x "$DIR"/stubs/* "$MULTI"/bin/* "$MULTI"/install.sh "$DIR"/test_cli.sh 2>/dev/null || true

FAILED=0

log "$C_MAGENTA" "[STEP]" "shell syntax (bash -n)"
for f in "$MULTI/install.sh" "$MULTI/bin/existan-org" "$MULTI/bin/existan-backup-plugins" "$MULTI/bin/existan-lib.sh" "$DIR/test_cli.sh" "$DIR/run_tests.sh"; do
  if bash -n "$f"; then
    log "$C_GREEN" "[OK]  " "bash -n $(basename "$f")"
  else
    log "$C_RED" "[ERR] " "bash -n $(basename "$f")"
    FAILED=1
  fi
done

if command -v shellcheck >/dev/null 2>&1; then
  log "$C_MAGENTA" "[STEP]" "shellcheck"
  if shellcheck -x "$MULTI/install.sh" "$MULTI/bin/existan-org" "$MULTI/bin/existan-backup-plugins" "$MULTI/bin/existan-lib.sh"; then
    log "$C_GREEN" "[OK]  " "shellcheck clean"
  else
    log "$C_RED" "[ERR] " "shellcheck reported issues"
    FAILED=1
  fi
else
  log "$C_CYAN" "[INFO]" "shellcheck not installed — skipped"
fi

log "$C_MAGENTA" "[STEP]" "CLI stub tests"
if FORCE_COLOR=0 NO_COLOR=1 "$DIR/test_cli.sh"; then
  log "$C_GREEN" "[OK]  " "CLI tests passed"
else
  log "$C_RED" "[ERR] " "CLI tests failed"
  FAILED=1
fi

log "$C_MAGENTA" "[STEP]" "provisioner Python tests"
if python3 "$DIR/test_provisioner.py"; then
  log "$C_GREEN" "[OK]  " "provisioner tests passed"
else
  log "$C_RED" "[ERR] " "provisioner tests failed"
  FAILED=1
fi

log "$C_MAGENTA" "[STEP]" "web build (for embedded UI tests)"
if (cd "$ROOT/web" && npm ci --silent && npm run build); then
  log "$C_GREEN" "[OK]  " "web/dist built"
else
  log "$C_RED" "[ERR] " "web build failed"
  FAILED=1
fi

log "$C_MAGENTA" "[STEP]" "cargo test (server-rs)"
if (cd "$ROOT/server-rs" && cargo test --locked); then
  log "$C_GREEN" "[OK]  " "cargo test passed"
else
  log "$C_RED" "[ERR] " "cargo test failed"
  FAILED=1
fi

if command -v docker >/dev/null 2>&1; then
  log "$C_MAGENTA" "[STEP]" "docker build"
  if docker build -t existan:test "$ROOT"; then
    log "$C_GREEN" "[OK]  " "docker build succeeded"
  else
    log "$C_RED" "[ERR] " "docker build failed"
    FAILED=1
  fi
else
  log "$C_CYAN" "[INFO]" "Docker not available — image build not verified live (covered by Dockerfile + CLI flag assertions)"
fi

if [ "$FAILED" -ne 0 ]; then
  log "$C_RED" "[ERR] " "one or more test suites failed"
  exit 1
fi
log "$C_GREEN" "[OK]  " "all multi-org tests passed"
