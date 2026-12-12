#!/usr/bin/env bash
# check.sh [instance] — unit state, tmux session, last 20 log lines. Read-only.
# Exits 1 when the unit is not active, the tmux session is missing, or a workspace
# trust prompt is waiting for an answer; 0 otherwise.
set -uo pipefail

INSTANCE="${1:-kaylee}"
if [[ ! "$INSTANCE" =~ ^[A-Za-z0-9._-]+$ ]]; then
    printf 'check: invalid instance name %q (allowed: A-Z a-z 0-9 . _ -)\n' "$INSTANCE" >&2
    exit 2
fi
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UNIT="claude-rc@$INSTANCE.service"
SESSION="claude-rc-$INSTANCE"
LOG_DIR="${RC_LOG_DIR:-$REPO/logs}"
LOG="$LOG_DIR/rc-$INSTANCE.log"
PANE_LOG="$LOG_DIR/rc-$INSTANCE.pane.log"
ME="${USER:-$(id -un)}"
problems=()

echo "== unit: $UNIT"
enabled="$(systemctl --user is-enabled "$UNIT" 2>/dev/null)"
active="$(systemctl --user is-active "$UNIT" 2>/dev/null)"
printf '   enabled: %s\n' "${enabled:-not installed}"
printf '   active:  %s\n' "${active:-unknown}"
[[ "$active" == active ]] || problems+=("unit is ${active:-not active}")
systemctl --user show "$UNIT" -p SubState -p Result -p MainPID -p NRestarts -p ActiveEnterTimestamp 2>/dev/null \
    | sed 's/^/   /'
printf '   linger:  %s\n' "$(loginctl show-user "$ME" -p Linger --value 2>/dev/null || echo unknown)"

echo
echo "== tmux: -L kaylee, session $SESSION"
if tmux -L kaylee has-session -t "=$SESSION" 2>/dev/null; then
    tmux -L kaylee list-sessions -F '   #{session_name}  created #{t:session_created}  windows=#{session_windows}' \
        | grep -F " $SESSION " || true
    # "=name:" (exact session, its active pane); a bare "=name" is not a pane target.
    pane="$(tmux -L kaylee capture-pane -p -t "=$SESSION:" 2>/dev/null)"
    pane_pid="$(tmux -L kaylee display-message -p -t "=$SESSION:" '#{pane_pid}' 2>/dev/null)"
    claude_pid=""
    if [[ -n "$pane_pid" ]]; then
        claude_pid="$(pgrep -P "$pane_pid" -f -- 'claude remote-control' 2>/dev/null | head -1)"
    fi
    echo "   pane pid: ${pane_pid:-unknown}"
    echo "   claude remote-control pid: ${claude_pid:-none (between restarts?)}"
    # An unanswered trust prompt is the last thing in the pane; an answered one
    # ("... [y/N] Y") stays in the scrollback and must not count.
    last_line="$(grep -v '^[[:space:]]*$' <<<"$pane" | tail -n 1)"
    trust_re='\[y/N\][[:space:]]*$'
    if [[ "$last_line" =~ $trust_re ]]; then
        echo "   !! WAITING ON A WORKSPACE TRUST PROMPT. Answer it once:"
        echo "      tmux -L kaylee attach -t =$SESSION   (type y, Enter; detach with C-b d)"
        problems+=("workspace trust prompt is waiting for an answer")
    elif status="$(grep -E 'Connected|Disconnected|Reconnecting' <<<"$pane" | tail -n 1)" && [[ -n "$status" ]]; then
        echo "   status: $(sed 's/^[^A-Za-z]*//' <<<"$status")"
    fi
else
    echo "   not running"
    problems+=("tmux session $SESSION is missing")
fi

echo
echo "== last 20 log lines: $LOG"
if [[ -r "$LOG" ]]; then
    tail -n 20 "$LOG" | sed 's/^/   /'
else
    echo "   (no log yet) journal instead:"
    journalctl --user -u "$UNIT" -n 20 --no-pager 2>/dev/null | sed 's/^/   /'
fi
[[ -r "$PANE_LOG" ]] && echo "   (claude's own output: less -R $PANE_LOG)"

echo
if ((${#problems[@]})); then
    echo "== result: PROBLEM"
    printf '   - %s\n' "${problems[@]}"
    if [[ "$active" == failed ]]; then
        echo "   after fixing the cause: systemctl --user reset-failed $UNIT && systemctl --user start $UNIT"
    fi
    exit 1
fi
echo "== result: ok"
