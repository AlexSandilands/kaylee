#!/usr/bin/env bash
# dev.sh — run Kaylee from this checkout, next to an installed one and without touching it.
#
#   deploy/dev.sh rc         Remote Control, as the instance "dev", in tmux on a socket of its own
#   deploy/dev.sh rc-stop    stop it again
#   deploy/dev.sh mcp        the MCP server, in this terminal, on port 8766
#
# Everything is kept in .dev/, which git ignores: settings (rc/dev.env, kaylee.env), logs and pid files.
# Delete that folder to start over. No systemd unit is involved.
#
# The Remote Control here signs in as you, and shows up in Claude as a machine of its own. The server here
# reads the real approved projects and saves requests in the real folder, as those paths are fixed, and it
# talks to the real T3 and Aboard, with the same T3 sign-in (~/.config/kaylee/t3-token).
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$REPO/deploy/bin"
DEV="$REPO/.dev"
SOCKET=kaylee-dev
SESSION=claude-rc-dev

fail() { printf 'dev: %s\n' "$*" >&2; exit 1; }
# Started from a tmux session, these would point at that one.
unset TMUX TMUX_PANE

has_session() { tmux -L "$SOCKET" has-session -t "=$SESSION" 2>/dev/null; }

case "${1:-}" in
    rc)
        has_session && fail "it is already running; stop it with: $REPO/deploy/dev.sh rc-stop"
        mkdir -p "$DEV/rc" "$DEV/work"
        if [[ ! -e "$DEV/rc/dev.env" ]]; then
            cat >"$DEV/rc/dev.env" <<EOF
# Remote Control from this checkout, see deploy/dev.sh.
RC_FOLDER=$(printf %q "$DEV/work")
RC_FLAGS=(--spawn same-dir)
RC_NAME="\$(uname -n) · kaylee dev"
EOF
        fi
        tmux -L "$SOCKET" new-session -d -s "$SESSION" -x 200 -y 50 -e PATH="$PATH" \
            -e RC_ENV_DIR="$DEV/rc" -e RC_LOG_DIR="$DEV/logs" -e RC_RUN_DIR="$DEV/run" "$BIN/rc-run.sh" dev
        echo "started. Watch it (and answer the trust prompt, the first time): tmux -L $SOCKET attach -t '=$SESSION'"
        echo "settings: $DEV/rc/dev.env   log: $DEV/logs/rc-dev.log   stop: $REPO/deploy/dev.sh rc-stop"
        ;;
    rc-stop)
        if has_session; then tmux -L "$SOCKET" kill-session -t "=$SESSION"; fi
        RC_LOG_DIR="$DEV/logs" RC_RUN_DIR="$DEV/run" "$BIN/rc-reap.sh" dev
        echo "stopped"
        ;;
    mcp)
        if [[ ! -e "$DEV/kaylee.env" ]]; then
            mkdir -p "$DEV"
            (umask 077 && sed 's/^#KAYLEE_PORT=.*/KAYLEE_PORT=8766/' "$REPO/mcp/kaylee/example.env" >"$DEV/kaylee.env")
            fail "wrote $DEV/kaylee.env; fill in the first three settings, then run this again"
        fi
        set -a
        # shellcheck source=/dev/null
        source "$DEV/kaylee.env"
        set +a
        cd "$REPO/mcp/kaylee"
        exec cargo run --release --quiet -- serve
        ;;
    *)
        sed -n '2,/^set /{/^set /d;s/^# \{0,1\}//;p}' "${BASH_SOURCE[0]}" >&2
        exit 2
        ;;
esac
