#!/usr/bin/env bash
# check.sh [instance] — unit state, tmux session, last 20 log lines.
set -uo pipefail

INSTANCE="${1:-kaylee}"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UNIT="claude-rc@$INSTANCE.service"
SESSION="claude-rc-$INSTANCE"
LOG="${RC_LOG_DIR:-$REPO/logs}/rc-$INSTANCE.log"

echo "== unit: $UNIT"
printf '   enabled: %s\n' "$(systemctl --user is-enabled "$UNIT" 2>/dev/null; true)"
printf '   active:  %s\n' "$(systemctl --user is-active "$UNIT" 2>/dev/null)"
systemctl --user show "$UNIT" -p SubState -p MainPID -p NRestarts -p ActiveEnterTimestamp 2>/dev/null \
    | sed 's/^/   /'
printf '   linger:  %s\n' "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null || echo unknown)"

echo
echo "== tmux: -L kaylee, session $SESSION"
if tmux -L kaylee has-session -t "=$SESSION" 2>/dev/null; then
    tmux -L kaylee list-sessions -F '   #{session_name}  created #{t:session_created}  windows=#{session_windows}' \
        | grep -F " $SESSION " || true
    pane="$(tmux -L kaylee capture-pane -p -t "=$SESSION" 2>/dev/null)"
    pane_pid="$(tmux -L kaylee display -p -t "=$SESSION" '#{pane_pid}')"
    claude_pid="$(pgrep -P "$pane_pid" -f 'claude remote-control' | head -1)"
    echo "   claude remote-control pid: ${claude_pid:-none (between restarts?)}"
    if grep -Eq 'Trust .*\[y/N\]' <<<"$pane"; then
        echo "   !! WAITING ON A WORKSPACE TRUST PROMPT. Answer it once:"
        echo "      tmux -L kaylee attach -t $SESSION   (type y, Enter; detach with C-b d)"
    elif status="$(grep -E 'Connected|Disconnected|Reconnecting' <<<"$pane" | tail -1)" && [[ -n "$status" ]]; then
        echo "   status: $(sed 's/^[^A-Za-z]*//' <<<"$status")"
    fi
else
    echo "   not running"
fi

echo
echo "== last 20 log lines: $LOG"
if [[ -r "$LOG" ]]; then
    tail -n 20 "$LOG" | sed 's/^/   /'
else
    echo "   (no log yet) journal instead:"
    journalctl --user -u "$UNIT" -n 20 --no-pager 2>/dev/null | sed 's/^/   /'
fi
