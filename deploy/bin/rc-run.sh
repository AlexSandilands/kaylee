#!/usr/bin/env bash
# rc-run.sh <instance> — keep `claude remote-control` running for one instance.
#
# Loads ~/.config/kaylee/rc/<instance>.env, which belongs to this machine and may also
# `export PATH=...` or other environment for claude. It may set:
#   RC_FOLDER  folder to run in            (required)
#   RC_FLAGS   bash array of extra flags   (default: none)
#   RC_NAME    session name                (default: "<host name> · <instance>")
#
# Restart policy: claude is relaunched after RC_RESTART_DELAY seconds. A run shorter
# than RC_MIN_UPTIME counts as a failure; consecutive failures back off exponentially
# (delay doubles, capped at RC_MAX_DELAY) and after RC_MAX_FAILURES of them this script
# exits 1, which fails the systemd unit so its start limit applies. A long run resets
# the count. It also exits 1 at once when claude is definitely signed out.
#
# Tunables (environment, or the env file):
#   RC_RESTART_DELAY  base seconds between runs             (default: 15)
#   RC_MAX_DELAY      cap for the backoff delay             (default: 300)
#   RC_MIN_UPTIME     runs shorter than this are failures   (default: 60)
#   RC_MAX_FAILURES   consecutive failures before giving up (default: 5)
#   RC_LOG_MAX_BYTES  rotate logs to <log>.1 above this     (default: 5242880)
# Environment only (deploy/dev.sh and the tests use these; the unit sets RC_RUN_DIR):
#   RC_ENV_DIR  where <instance>.env lives           (default: ~/.config/kaylee/rc)
#   RC_LOG_DIR  where rc-<instance>*.log go          (default: ~/.local/state/kaylee)
#   RC_RUN_DIR  where claude-rc-<instance>.* go      (default: $XDG_RUNTIME_DIR, else the log dir)
#
# Files: <log dir>/rc-<instance>.log       this supervisor's log
#        <log dir>/rc-<instance>.pane.log  raw pane output (claude's own output), via tmux pipe-pane
#        <run dir>/claude-rc-<instance>.pid  "<pid> <starttime>" of the running claude (see rc-reap.sh)
#        <run dir>/claude-rc-<instance>.version  "<version> <pid>": the version of Kaylee this run started with
#
# rc-panelog.sh and the file `version` are looked up next to this script.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTANCE="${1:-kaylee}"
if [[ ! "$INSTANCE" =~ ^[A-Za-z0-9._-]+$ ]]; then
    printf 'rc-run: invalid instance name %q (allowed: A-Z a-z 0-9 . _ -)\n' "$INSTANCE" >&2
    exit 2
fi
ENV_DIR="${RC_ENV_DIR:-$HOME/.config/kaylee/rc}"
LOG_DIR="${RC_LOG_DIR:-$HOME/.local/state/kaylee}"
LOG="$LOG_DIR/rc-$INSTANCE.log"
PANE_LOG="$LOG_DIR/rc-$INSTANCE.pane.log"
RUN_DIR="${RC_RUN_DIR:-${XDG_RUNTIME_DIR:-$LOG_DIR}}"
PIDFILE="$RUN_DIR/claude-rc-$INSTANCE.pid"
VERSION_FILE="$RUN_DIR/claude-rc-$INSTANCE.version"
# Read now: an upgrade may replace it while this runs.
VERSION="$(cat "$HERE/version" 2>/dev/null || echo dev)"
child_id="" # what this run wrote to PIDFILE

mkdir -p "$LOG_DIR" "$RUN_DIR"

log() {
    local line
    line="$(date '+%Y-%m-%d %H:%M:%S%z') [rc-$INSTANCE] $*"
    printf '%s\n' "$line" | tee -a "$LOG" >&2
}

# drop <file> <content>: remove it, if this run wrote it. After a quick restart the next run may have replaced it
# already, while this one is still stopping.
drop() {
    local now=""
    { read -r now <"$1"; } 2>/dev/null || true
    if [[ -n "$2" && "$now" == "$2" ]]; then rm -f "$1"; fi
}
drop_files() { drop "$PIDFILE" "$child_id"; drop "$VERSION_FILE" "$VERSION $$"; }

die() { log "FATAL: $*"; drop_files; exit 1; }

# --- signals: stop the child and exit cleanly ---------------------------------
child=""
napper=""

# alive <pid>: true while the process exists and is not a zombie.
alive() {
    local s
    { s="$(<"/proc/$1/stat")"; } 2>/dev/null || return 1
    s="${s##*) }"
    [[ "${s:0:1}" != Z ]]
}

# starttime <pid>: field 22 of /proc/<pid>/stat; with the pid it identifies one process.
starttime() {
    local s f
    { s="$(<"/proc/$1/stat")"; } 2>/dev/null || return 1
    read -ra f <<<"${s##*) }"
    printf '%s\n' "${f[19]}"
}

on_signal() {
    trap '' HUP TERM INT
    log "received SIG$1; stopping"
    [[ -n "$napper" ]] && kill "$napper" 2>/dev/null
    if [[ -n "$child" ]] && alive "$child"; then
        kill -TERM "$child" 2>/dev/null
        local i
        for ((i = 0; i < 50; i++)); do
            alive "$child" || break
            sleep 0.1
        done
        if alive "$child"; then
            log "claude (pid $child) ignored SIGTERM; sending SIGKILL"
            kill -KILL "$child" 2>/dev/null
        fi
    fi
    drop_files
    exit 0
}
trap 'on_signal HUP' HUP
trap 'on_signal TERM' TERM
trap 'on_signal INT' INT

# nap <seconds>: sleep that a trapped signal interrupts immediately.
nap() {
    sleep "$1" &
    napper=$!
    wait "$napper"
    napper=""
}

# --- config -------------------------------------------------------------------
ENV_FILE="$ENV_DIR/$INSTANCE.env"
[[ -r "$ENV_FILE" ]] || die "no instance config: $ENV_FILE (kaylee setup rc writes one)"

RC_FOLDER=""
RC_FLAGS=()
RC_NAME=""
# shellcheck source=/dev/null
source "$ENV_FILE" || die "failed to load $ENV_FILE"

[[ -n "$RC_FOLDER" ]] || die "RC_FOLDER not set in $ENV_FILE"
RC_NAME="${RC_NAME:-$(uname -n) · $INSTANCE}"

DELAY="${RC_RESTART_DELAY:-15}"
MAX_DELAY="${RC_MAX_DELAY:-300}"
MIN_UPTIME="${RC_MIN_UPTIME:-60}"
MAX_FAILURES="${RC_MAX_FAILURES:-5}"
LOG_MAX="${RC_LOG_MAX_BYTES:-5242880}"
for v in DELAY MAX_DELAY MIN_UPTIME MAX_FAILURES LOG_MAX; do
    [[ "${!v}" =~ ^[0-9]+$ ]] || die "$v must be a whole number, got '${!v}'"
done

# --- logs ---------------------------------------------------------------------
rotate_log() {
    local size
    size="$(stat -c %s "$LOG" 2>/dev/null || echo 0)"
    if ((size > LOG_MAX)); then
        mv -f "$LOG" "$LOG.1"
        log "rotated log (previous: $LOG.1)"
    fi
}
rotate_log

# claude's own output only reaches the tmux pane; copy the pane into a size-bounded log.
if [[ -n "${TMUX:-}" && -n "${TMUX_PANE:-}" ]]; then
    printf -v pipe_cmd 'exec %q %q %q' "$HERE/rc-panelog.sh" "$PANE_LOG" "$LOG_MAX"
    tmux pipe-pane -t "$TMUX_PANE" "$pipe_cmd" || log "warning: could not start the pane log ($PANE_LOG)"
fi

# --- prerequisites ------------------------------------------------------------
command -v claude >/dev/null 2>&1 || die "claude not on PATH (PATH=$PATH)"

# auth_state: 0 = signed in with claude.ai; 1 = definitely not (AUTH_PROBLEM says why);
# 2 = could not tell (no or unparseable output, e.g. the network is not up yet).
AUTH_PROBLEM=""
auth_state() {
    local out
    out="$(claude auth status 2>/dev/null)" || true
    if grep -Eq '"loggedIn"[[:space:]]*:[[:space:]]*true' <<<"$out"; then
        grep -Eq '"authMethod"[[:space:]]*:[[:space:]]*"claude\.ai"' <<<"$out" && return 0
        AUTH_PROBLEM="claude is signed in, but not with a claude.ai account; run 'claude' and /login with your claude.ai account"
        return 1
    fi
    if grep -Eq '"loggedIn"[[:space:]]*:[[:space:]]*false' <<<"$out"; then
        AUTH_PROBLEM="claude is not signed in; run 'claude' and /login with your claude.ai account"
        return 1
    fi
    return 2
}

# Only a definite "not signed in" is fatal. Anything else (e.g. boot before the network
# is up) is retried, and after that we launch anyway and let the failure count decide.
auth_tries=0
while true; do
    auth_state
    case $? in
        0) break ;;
        1) die "$AUTH_PROBLEM" ;;
    esac
    auth_tries=$((auth_tries + 1))
    if ((auth_tries >= 6)); then
        log "warning: 'claude auth status' gave no usable answer after $auth_tries tries; launching anyway"
        break
    fi
    auth_delay=$((5 * (1 << (auth_tries - 1))))
    ((auth_delay > 60)) && auth_delay=60
    log "'claude auth status' gave no usable answer (try $auth_tries/6); retrying in ${auth_delay}s"
    nap "$auth_delay"
done

printf '%s %s\n' "$VERSION" "$$" >"$VERSION_FILE"
log "starting supervisor: kaylee=$VERSION folder=$RC_FOLDER name=\"$RC_NAME\" flags=${RC_FLAGS[*]:-} claude=$(command -v claude) ($(claude --version 2>/dev/null | head -1))"

# --- supervise ----------------------------------------------------------------
failures=0

# failed <what happened>: count a short run; give up, or back off and return.
failed() {
    failures=$((failures + 1))
    if ((failures >= MAX_FAILURES)); then
        die "$1; $failures consecutive failures, giving up (systemd retries until its start limit; see: kaylee status)"
    fi
    auth_state
    [[ $? -eq 1 ]] && die "$1; $AUTH_PROBLEM"
    local delay=$((DELAY * (1 << (failures - 1))))
    ((delay > MAX_DELAY)) && delay=$MAX_DELAY
    log "$1; failure $failures/$MAX_FAILURES, retrying in ${delay}s"
    nap "$delay"
}

exec 3<&0   # the pane's terminal, handed to the background child below
while true; do
    rotate_log
    if ! cd "$RC_FOLDER"; then
        failed "cannot cd to $RC_FOLDER"
        continue
    fi
    log "launching: claude remote-control --name \"$RC_NAME\" ${RC_FLAGS[*]:-}"
    started=$SECONDS
    # In the background so `wait` returns as soon as a trapped signal arrives. bash
    # gives a background command /dev/null on stdin and ignores INT/QUIT/TTIN/TTOU in
    # it, so hand claude the terminal and default signals explicitly. env execs claude,
    # so $! is claude's own PID.
    env --default-signal=INT,QUIT,TTIN,TTOU \
        claude remote-control --name "$RC_NAME" "${RC_FLAGS[@]}" <&3 3<&- &
    child=$!
    child_id="$child $(starttime "$child")"
    printf '%s\n' "$child_id" >"$PIDFILE"
    rc=0
    while true; do
        wait "$child"
        rc=$?
        alive "$child" || break
    done
    child=""
    drop "$PIDFILE" "$child_id"
    ran=$((SECONDS - started))
    if ((ran >= MIN_UPTIME)); then
        failures=0
        log "claude remote-control exited with code $rc after ${ran}s; restarting in ${DELAY}s"
        nap "$DELAY"
    else
        failed "claude remote-control exited with code $rc after only ${ran}s"
    fi
done
