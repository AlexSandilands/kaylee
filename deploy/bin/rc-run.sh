#!/usr/bin/env bash
# rc-run.sh <instance> — keep `claude remote-control` running for one instance.
#
# Loads deploy/rc/<instance>.env, which may set:
#   RC_FOLDER  folder to run in            (required)
#   RC_FLAGS   bash array of extra flags   (default: none)
#   RC_NAME    session name                (default: "engine · <instance>")
#
# Overrides (mainly for testing):
#   RC_ENV_DIR  where <instance>.env lives (default: <repo>/deploy/rc)
#   RC_LOG_DIR  where rc-<instance>.log goes (default: <repo>/logs)
#   RC_RESTART_DELAY  seconds between runs (default: 15)
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
INSTANCE="${1:-kaylee}"
ENV_DIR="${RC_ENV_DIR:-$REPO/deploy/rc}"
LOG_DIR="${RC_LOG_DIR:-$REPO/logs}"
DELAY="${RC_RESTART_DELAY:-15}"
LOG="$LOG_DIR/rc-$INSTANCE.log"

mkdir -p "$LOG_DIR"

log() {
    local line
    line="$(date '+%Y-%m-%d %H:%M:%S%z') [rc-$INSTANCE] $*"
    printf '%s\n' "$line" | tee -a "$LOG" >&2
}

die() { log "FATAL: $*"; exit 1; }

ENV_FILE="$ENV_DIR/$INSTANCE.env"
[[ -r "$ENV_FILE" ]] || die "no instance config: $ENV_FILE"

RC_FOLDER=""
RC_FLAGS=()
RC_NAME=""
# shellcheck source=/dev/null
source "$ENV_FILE" || die "failed to load $ENV_FILE"
# Optional untracked overrides next to it (git-ignored).
[[ -r "$ENV_DIR/$INSTANCE.local.env" ]] && source "$ENV_DIR/$INSTANCE.local.env"

[[ -n "$RC_FOLDER" ]] || die "RC_FOLDER not set in $ENV_FILE"
RC_NAME="${RC_NAME:-engine · $INSTANCE}"

command -v claude >/dev/null 2>&1 || die "claude not on PATH (PATH=$PATH)"

if ! claude auth status 2>/dev/null | grep -Eq '"loggedIn"[[:space:]]*:[[:space:]]*true'; then
    die "claude is not signed in; run 'claude' and /login with your claude.ai account"
fi

log "starting supervisor: folder=$RC_FOLDER name=\"$RC_NAME\" flags=${RC_FLAGS[*]:-} claude=$(command -v claude) ($(claude --version 2>/dev/null | head -1))"

while true; do
    if ! cd "$RC_FOLDER"; then
        log "cannot cd to $RC_FOLDER; retrying in ${DELAY}s"
        sleep "$DELAY"
        continue
    fi
    log "launching: claude remote-control --name \"$RC_NAME\" ${RC_FLAGS[*]:-}"
    claude remote-control --name "$RC_NAME" "${RC_FLAGS[@]}"
    rc=$?
    log "claude remote-control exited with code $rc; restarting in ${DELAY}s"
    sleep "$DELAY"
done
