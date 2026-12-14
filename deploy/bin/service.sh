#!/usr/bin/env bash
# service.sh status | restart | remove [rc [INSTANCE] | mcp] — what those `kaylee` commands run. Without a part
# they cover everything that is set up; `restart` then leaves alone what `remove` stopped.
#
# `status` changes nothing, and exits 1 when something is wrong. Nothing here needs root.
set -euo pipefail

# shellcheck source=common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

usage() {
    cat >&2 <<EOF
usage: kaylee status  [rc [INSTANCE] | mcp]
       kaylee restart [rc [INSTANCE] | mcp]
       kaylee remove  [rc [INSTANCE] | mcp]
EOF
    exit 2
}

# The instances that have settings here, are enabled, or run.
all_instances() {
    local file
    {
        for file in "$CONFIG"/rc/*.env; do
            if [[ -e "$file" ]]; then basename "$file" .env; fi
        done
        for file in "$USER_UNITS"/*.wants/claude-rc@*.service; do
            if [[ -L "$file" ]]; then instance_of "$(basename "$file")"; fi
        done
        systemctl --user list-units 'claude-rc@*.service' --no-legend --plain \
            --state=active,activating,reloading,deactivating,failed 2>/dev/null |
            while read -r file _; do instance_of "$file"; done
    } | sort -u
}

mcp_is_set_up() { [[ -e "$MCP_ENV" ]] || is_enabled kaylee-mcp.service || is_active kaylee-mcp.service; }

# chosen_units [part] [instance]: one unit per line.
chosen_units() {
    local instance
    case "${1:-all}" in
        rc)
            if [[ -n "${2:-}" ]]; then
                echo "claude-rc@$2.service"
                return
            fi
            ;;
        mcp) echo kaylee-mcp.service; return ;;
    esac
    for instance in $(all_instances); do echo "claude-rc@$instance.service"; done
    if [[ "${1:-all}" == all ]] && mcp_is_set_up; then echo kaylee-mcp.service; fi
}

# --- status -----------------------------------------------------------------------------------------------------

problems=()
notes=()

report_older_units() {
    local unit="$1" older
    older="$(older_units "$unit" "${unit/@*./@.}" | sort -u)"
    if [[ -n "$older" ]]; then
        problems+=("an older unit hides the packaged $unit: ${older//$'\n'/, }. \`kaylee setup\` says how to remove it")
    fi
}

unit_status() {
    local unit="$1" active enabled running
    active="$(systemctl --user is-active "$unit" 2>/dev/null || true)"
    enabled="$(systemctl --user is-enabled "$unit" 2>/dev/null || true)"
    running="$(running_version "$unit")"
    echo "   state:    ${active:-unknown}, $(systemctl --user show "$unit" -p NRestarts --value 2>/dev/null || echo "?") automatic restarts"
    echo "   at boot:  ${enabled:-not installed}"
    if [[ "$active" == active ]]; then
        echo "   version:  ${running:-unknown}"
        # Remote Control records its version once it knows that Claude is signed in, so a moment after its start.
        if [[ "$running" != "$VERSION" ]]; then
            notes+=("$unit runs ${running:-an unknown version}, and $VERSION is installed. To change over: kaylee restart")
        fi
    else
        problems+=("$unit is ${active:-not active}")
    fi
}

not_in_use() {
    echo "   not in use: it does not run, and does not start at boot. To change that: kaylee setup $1"
    echo
}

rc_status() {
    local unit="$1" instance session pane pane_pid last_line status
    instance="$(instance_of "$unit")"
    session="claude-rc-$instance"
    echo "== Remote Control, instance $instance"
    report_older_units "$unit"
    if ! in_use "$unit"; then
        not_in_use "rc $instance"
        return
    fi
    unit_status "$unit"
    [[ -r "$CONFIG/rc/$instance.env" ]] || problems+=("there are no settings: $CONFIG/rc/$instance.env")

    if tmux -L kaylee has-session -t "=$session" 2>/dev/null; then
        # "=name:" is the active pane of exactly this session; a bare "=name" is not a pane.
        pane="$(tmux -L kaylee capture-pane -p -t "=$session:" 2>/dev/null || true)"
        pane_pid="$(tmux -L kaylee display-message -p -t "=$session:" '#{pane_pid}' 2>/dev/null || true)"
        if [[ -z "$pane_pid" ]] || ! pgrep -P "$pane_pid" -f -- 'claude remote-control' >/dev/null 2>&1; then
            echo "   claude:   not running (between restarts?)"
        fi
        # An unanswered question is the last thing in the pane. An answered one, "... [y/N] Y", stays above.
        last_line="$(grep -v '^[[:space:]]*$' <<<"$pane" | tail -n 1 || true)"
        status="$(grep -E 'Connected|Disconnected|Reconnecting' <<<"$pane" | tail -n 1 | sed 's/^[^A-Za-z]*//' || true)"
        if [[ "$last_line" =~ \[y/N\][[:space:]]*$ ]]; then
            echo "   claude:   waits for an answer"
            problems+=("$session waits for an answer: $last_line"$'\n'"     $(trust_prompt_help "$instance" | tail -n 1 | sed 's/^ *//')")
        elif [[ -n "$status" ]]; then
            echo "   claude:   $status"
        fi
    else
        echo "   tmux:     no session"
        problems+=("the tmux session $session is missing")
    fi

    echo "   logs:     $LOGS/rc-$instance.log, and Claude's own output in rc-$instance.pane.log (less -R)"
    if [[ -r "$LOGS/rc-$instance.log" ]]; then
        tail -n 8 "$LOGS/rc-$instance.log" | sed 's/^/             /'
    fi
    echo
}

mcp_status() {
    echo "== MCP server"
    report_older_units kaylee-mcp.service
    if ! in_use kaylee-mcp.service; then
        not_in_use mcp
        return
    fi
    unit_status kaylee-mcp.service
    [[ -r "$MCP_ENV" ]] || problems+=("there are no settings: $MCP_ENV")
    echo "   log:      journalctl --user -u kaylee-mcp"
    mail_status
    echo
}

mail_status() {
    local dropin="$USER_UNITS/protonmail-bridge.service.d/10-only-when-unlocked.conf"
    if ! grep -Eq '^[[:space:]]*KAYLEE_MAIL_' "$MCP_ENV" 2>/dev/null; then
        echo "   mail:     not set up"
        return
    fi
    if is_active protonmail-bridge.service; then
        echo "   mail:     Proton's mail app is running"
    else
        echo "   mail:     locked. To unlock it: kaylee unlock-mail"
    fi
    # First, as this is also true for a link to a file that is gone.
    if [[ ! -e "$dropin" ]]; then
        problems+=("$dropin is missing, or a link to nothing. Without it, Proton's mail app can start with a locked keyring and lose its accounts. Run \`kaylee setup mail\` before it starts again")
    elif [[ -L "$dropin" ]]; then
        notes+=("$dropin is a link; \`kaylee setup mail\` replaces it with a copy")
    fi
}

show_status() {
    local unit units linger
    echo "Kaylee $VERSION is installed."
    linger="$(loginctl show-user "$ME" -p Linger --value 2>/dev/null || echo unknown)"
    units="$(chosen_units "$@")"
    if [[ -z "$units" ]]; then
        echo "Nothing is set up yet: kaylee setup rc, kaylee setup mcp"
        return
    fi
    [[ "$linger" == yes ]] || notes+=("services stop when you log out (linger is $linger). To change that: sudo /usr/bin/loginctl enable-linger $ME")
    echo
    for unit in $units; do
        if [[ "$unit" == kaylee-mcp.service ]]; then mcp_status; else rc_status "$unit"; fi
    done
    if ((${#notes[@]})); then printf 'note: %s\n' "${notes[@]}"; fi
    if ((${#problems[@]})); then
        printf 'PROBLEM: %s\n' "${problems[@]}"
        exit 1
    fi
    echo "All well."
}

# --- restart and remove -----------------------------------------------------------------------------------------

# Remote Control sessions end with their service, so ask first. An agent in such a session has no terminal that
# could answer, and so cannot cut itself off.
warn_and_confirm() {
    local units="$1" question="$2"
    if grep -q '^claude-rc@' <<<"$units"; then
        echo "This ends all Remote Control sessions on this machine that run under:"
        grep '^claude-rc@' <<<"$units" | sed 's/^/    /'
        if [[ "${TMUX:-}" == */kaylee,* ]]; then echo "You seem to be in one of them."; fi
        has_terminal || fail "nothing was changed: this asks first, so it has to run in a terminal"
        confirm "$question" || fail "nothing was changed"
    fi
}

restart() {
    local unit units failed=0
    units="$(chosen_units "$@")"
    if [[ "${1:-}" != mcp && -z "${2:-}" ]]; then
        # A restart also starts what is stopped. So what was not named itself has to be in use: somebody may have
        # taken the MCP server off the internet with `kaylee remove mcp`.
        units="$(for unit in $units; do if in_use "$unit"; then echo "$unit"; fi; done)"
    fi
    [[ -n "$units" ]] || fail "nothing is set up, or in use: kaylee setup rc, kaylee setup mcp"
    warn_and_confirm "$units" "Restart?"
    systemctl --user daemon-reload
    for unit in $units; do
        systemctl --user reset-failed "$unit" 2>/dev/null || true
        if systemctl --user restart "$unit"; then
            echo "restarted $unit"
        else
            failed=1
        fi
    done
    echo "To check: kaylee status"
    return "$failed"
}

remove() {
    local unit units failed=0
    units="$(chosen_units "$@")"
    [[ -n "$units" ]] || fail "nothing is set up, so there is nothing to remove"
    warn_and_confirm "$units" "Stop and disable?"
    for unit in $units; do
        systemctl --user disable --now "$unit" 2>&1 | sed 's/^/    /' || true
        systemctl --user reset-failed "$unit" 2>/dev/null || true
        # What is true now, not what was asked for.
        if is_active "$unit" || is_enabled "$unit"; then
            echo "PROBLEM: $unit is $(systemctl --user is-active "$unit" || true), $(systemctl --user is-enabled "$unit" || true)"
            failed=1
        else
            echo "stopped and disabled $unit"
        fi
    done
    cat <<EOF

Left in place: settings in $CONFIG, logs in $LOGS, the folder ~/kaylee, and mail in ~/.local/share/kaylee-mail.
To set it up again: kaylee setup. To remove the rest, run what applies:

    sudo /usr/bin/tailscale funnel --https=443 off     # takes the server's public address offline
    sudo /usr/bin/pacman -Rns kaylee
    sudo /usr/bin/rm -r /etc/kaylee /var/lib/kaylee    # approved projects and machines, and requests
EOF
    return "$failed"
}

# ----------------------------------------------------------------------------------------------------------------

command="${1:-}"
shift $(($# ? 1 : 0))
case "${1:-}" in
    "") ;;
    rc)
        (($# <= 2)) || usage
        if [[ -n "${2:-}" ]]; then check_instance "$2"; fi
        ;;
    mcp) (($# == 1)) || usage ;;
    *) usage ;;
esac
case "$command" in
    status) show_status "$@" ;;
    restart) restart "$@" ;;
    remove) remove "$@" ;;
    *) usage ;;
esac
