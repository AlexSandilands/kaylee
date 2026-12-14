#!/usr/bin/env bash
# rc-reap.sh <instance> [grace-seconds] — make sure the `claude remote-control` that
# rc-run.sh recorded for this instance is gone. Run by the unit before each start and
# after each stop: the tmux pane lives outside the unit's cgroup, so systemd itself
# never kills a claude that ignores the hangup.
#
# Waits up to grace-seconds (default 5) for it to exit by itself, then SIGTERM, then
# SIGKILL after 5 more. Only ever signals the exact process in the pid file (PID and
# start time must both match). Exits 0 when the process is gone.
set -u

INSTANCE="${1:-kaylee}"
GRACE="${2:-5}"
if [[ ! "$INSTANCE" =~ ^[A-Za-z0-9._-]+$ ]]; then
    printf 'rc-reap: invalid instance name %q\n' "$INSTANCE" >&2
    exit 2
fi
[[ "$GRACE" =~ ^[0-9]+$ ]] || GRACE=5
# The same folder as in rc-run.sh.
LOG_DIR="${RC_LOG_DIR:-$HOME/.local/state/kaylee}"
RUN_DIR="${RC_RUN_DIR:-${XDG_RUNTIME_DIR:-$LOG_DIR}}"
PIDFILE="$RUN_DIR/claude-rc-$INSTANCE.pid"

[[ -r "$PIDFILE" ]] || exit 0
pid="" start=""
read -r pid start <"$PIDFILE" || true
if [[ ! "$pid" =~ ^[0-9]+$ || ! "$start" =~ ^[0-9]+$ ]]; then
    rm -f "$PIDFILE"
    exit 0
fi

# still_there: the recorded process exists, is the same one, and is not a zombie.
still_there() {
    local s f
    { s="$(<"/proc/$pid/stat")"; } 2>/dev/null || return 1
    read -ra f <<<"${s##*) }"
    [[ "${f[0]}" != Z && "${f[19]}" == "$start" ]]
}

# gone_within <seconds>
gone_within() {
    local i
    for ((i = 0; i < $1 * 10; i++)); do
        still_there || return 0
        sleep 0.1
    done
    ! still_there
}

if ! gone_within "$GRACE"; then
    echo "rc-reap: claude remote-control (pid $pid) of instance $INSTANCE is still running; sending SIGTERM" >&2
    kill -TERM "$pid" 2>/dev/null
    if ! gone_within 5; then
        echo "rc-reap: pid $pid ignored SIGTERM; sending SIGKILL" >&2
        kill -KILL "$pid" 2>/dev/null
        gone_within 2 || { echo "rc-reap: pid $pid is still alive" >&2; exit 1; }
    fi
fi
# Remove the pid file unless a new run has replaced it meanwhile.
now=""
{ read -r now _ <"$PIDFILE"; } 2>/dev/null || true
[[ "$now" == "$pid" ]] && rm -f "$PIDFILE"
exit 0
