#!/usr/bin/env bash
# service.sh status | restart | remove [rc [INSTANCE] | mcp] — what those `kaylee` commands run. Without a part
# they cover everything that is set up; `restart` then leaves alone what `remove` stopped. `status finance` shows
# Kaylee Finance alone; its units are root's, so `restart` and `remove` leave them to systemctl.
#
# `status` changes nothing, and exits 1 when something is wrong. Nothing here needs root.
set -euo pipefail

# shellcheck source=common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

usage() {
    cat >&2 <<EOF
usage: kaylee status  [rc [INSTANCE] | mcp | finance]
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
    t3_sign_in_status
    mail_status
    echo
}

# The sign-in to T3 lasts 30 days. The server needs no restart after a new one.
t3_sign_in_status() {
    local ends left again="To sign in again: kaylee t3-login"
    ends="$(t3_sign_in_ends)"
    if [[ ! -e "$T3_SIGN_IN" ]]; then
        echo "   T3:       not signed in"
        problems+=("Kaylee is not signed in to T3, so the T3 tools do nothing. To sign in: kaylee t3-login")
        return
    elif [[ -z "$ends" ]]; then
        echo "   T3:       unknown"
        problems+=("the file with Kaylee's T3 sign-in is damaged, or others can read it: $T3_SIGN_IN. $again")
        return
    fi
    left=$((ends - $(date +%s)))
    if ((left <= 0)); then
        echo "   T3:       the sign-in has ended"
        problems+=("Kaylee's T3 sign-in has ended, so the T3 tools do nothing. $again")
    else
        echo "   T3:       signed in, $((left / 86400)) days left"
        # As the T3 tools do, which warn in the last week.
        if ((left <= 7 * 86400)); then notes+=("Kaylee's T3 sign-in ends soon. $again"); fi
    fi
}

mail_status() {
    if ! mail_is_set_up; then
        echo "   mail:     not set up"
        return
    fi
    if is_active protonmail-bridge.service; then
        echo "   mail:     Proton's mail app is running"
    else
        echo "   mail:     locked. To unlock it: kaylee unlock-mail"
    fi
    # First, as this is also true for a link to a file that is gone.
    if [[ ! -e "$MAIL_GUARD" ]]; then
        problems+=("$MAIL_GUARD is missing, or a link to nothing. Without it, Proton's mail app can start with a locked keyring and lose its accounts. Run \`kaylee setup mail\` before it starts again")
    elif [[ -L "$MAIL_GUARD" ]]; then
        notes+=("$MAIL_GUARD is a link; \`kaylee setup mail\` replaces it with a copy")
    fi
}

# Kaylee Finance's units are system units of its own user. Their state and times can be read without root; the
# database cannot, and is not read here.
FINANCE_PORT=8790

ago() {
    local seconds=$(($(date +%s) - $1))
    if ((seconds < 5400)); then echo "$((seconds / 60)) minutes ago"; else echo "$((seconds / 3600)) hours ago"; fi
}

# why_exit <status>: what kaylee-finance's exit statuses mean.
why_exit() {
    case "$1:${2:-}" in
        77:ibkr) echo "IBKR refused the token, which may have expired" ;;
        78:ibkr) echo "the settings, the token's file or the Flex query need a fix" ;;
        77:*) echo "Redbark refused the key" ;;
        78:holdings) echo "the settings need a fix, or Redbark's plan gives no holdings (they need its Professional plan)" ;;
        78:*) echo "the settings, the key's file or the folders need a fix" ;;
        *) echo "exit status $1" ;;
    esac
}

# run_status <unit> <label> <hours>: one line about its last run. A problem if that failed, or if the last one is
# older than <hours>, as the timer should have run it by then.
run_status() {
    local unit="$1" label="$2" hours="$3" at result code
    read -r at result code _ <<<"$(last_run "$unit")"
    if [[ -z "$at" ]]; then
        printf '   %-9s has not run yet\n' "$label:"
        return
    fi
    if [[ "$result" == success && "$code" == 75 ]]; then
        # systemd counts this as a success, but nothing was read.
        printf '   %-9s %s, skipped\n' "$label:" "$(ago "$at")"
        notes+=("the last $label did nothing, as another sync was running. The next one catches up")
    elif [[ "$result" == success ]]; then
        printf '   %-9s %s, ok\n' "$label:" "$(ago "$at")"
    else
        printf '   %-9s %s, FAILED\n' "$label:" "$(ago "$at")"
        problems+=("the last $label failed: $(why_exit "$code" "$label"). To see why: journalctl -u $unit -n 20")
    fi
    if (($(date +%s) - at > hours * 3600)); then
        problems+=("the last $label was $(ago "$at"); one should have run since. Is its timer on?")
    fi
}

# expiry_status <label> <name> <setting>: when the Redbark key or the IBKR token ends.
expiry_status() {
    local label="$1:" name="$2" setting="$3" day left
    printf -v label '%-9s' "$label"
    day="$(finance_fact "$setting")"
    if [[ -z "$day" ]]; then
        echo "   $label its expiry is not in $FINANCE_SETTINGS"
        notes+=("write the $name's expiry into $FINANCE_SETTINGS ($setting), so that Kaylee can warn before it ends")
        return
    fi
    # Whole days from today's midnight, as the read service counts them. The program has checked that it is a date.
    local expiry today
    expiry="$(date -d "$day" +%s)"
    today="$(date -d "$(date +%F)" +%s)"
    # Both are midnights, so the gap is whole days give or take a daylight saving hour. Round to the nearest day,
    # on both sides of zero: bash's division cuts toward zero, which would call yesterday "in 0 days".
    local gap=$((expiry - today))
    if ((gap < 0)); then
        left=$((-((-gap + 43200) / 86400)))
    else
        left=$(((gap + 43200) / 86400))
    fi
    if ((left < 0)); then
        echo "   $label expired $day, ${left#-} days ago"
        problems+=("the $name expired on $day. Make a new one; \`kaylee setup finance\` shows how to install it")
        return
    fi
    echo "   $label expires $day, in $left days"
    if ((left <= 30)); then
        notes+=("the $name expires on $day. Make a new one, then install it as \`kaylee setup finance\` shows")
    fi
}

# Tailscale Funnel would put the dashboard on the internet. It belongs on the tailnet only.
funnel_status() {
    command -v tailscale >/dev/null || return 0
    if tailscale serve status --json 2>/dev/null | /usr/bin/python3 -Ic '
import json, sys
funnel = json.load(sys.stdin).get("AllowFunnel") or {}
sys.exit(0 if any(name.endswith(":" + sys.argv[1]) and on for name, on in funnel.items()) else 1)' "$FINANCE_PORT" 2>/dev/null; then
        problems+=("Tailscale Funnel puts port $FINANCE_PORT, the bank dashboard, on the internet. Take it off: sudo /usr/bin/tailscale funnel --https=$FINANCE_PORT off")
    fi
}

# Whether the read service started before its program was last installed. An update does not restart it.
finance_serve_is_old() {
    local started installed
    started="$(last_start "$FINANCE_SERVE")"
    installed="$(stat -Lc %Z "$LIB/kaylee-finance" 2>/dev/null)"
    ((started > 0 && started < ${installed:-0}))
}

finance_status() {
    local timer wrong
    echo "== Kaylee Finance"
    if ! finance_is_set_up; then
        not_in_use finance
        return
    fi
    for timer in "${FINANCE_TIMERS[@]}"; do
        system_timer_is_on "$timer" || problems+=("$timer is off, so that part does not run. To turn it on: kaylee setup finance")
    done
    # The regular sync runs every 2 hours by day, so 12 hours means several were missed. The others are nightly.
    run_status kaylee-finance-sync@regular.service sync 12
    run_status kaylee-finance-sync@reread.service reread 36
    # Only with a brokerage account at Redbark: without one the holdings run reads nothing. One at IBKR has a run
    # of its own.
    if finance_has_ibkr; then
        system_timer_is_on "$FINANCE_IBKR_TIMER" || problems+=("$FINANCE_IBKR_TIMER is off, so the IBKR account is not read. To turn it on: kaylee setup finance")
        run_status kaylee-finance-ibkr.service ibkr 36
    fi
    if [[ "$(finance_fact redbark_brokerage)" == yes ]]; then run_status kaylee-finance-sync@holdings.service holdings 36; fi
    run_status kaylee-finance-backup.service backup 36
    if ! system_is_enabled "$FINANCE_SERVE"; then
        echo "   tools:    off; the read service is not set up (kaylee setup finance)"
    elif system_is_active "$FINANCE_SERVE"; then
        echo "   tools:    the read service is running"
        if finance_serve_is_old; then
            notes+=("$FINANCE_SERVE still runs the version from before the last update, and answers nothing once a sync has updated the database. To change over: sudo /usr/bin/systemctl restart $FINANCE_SERVE")
        fi
    else
        echo "   tools:    the read service is not running"
        problems+=("$FINANCE_SERVE is not running, so the finance tools get no answers. Why: journalctl -u $FINANCE_SERVE -n 20")
    fi
    wrong="$(finance_settings_wrong)"
    if [[ -n "$wrong" ]]; then
        echo "   settings: need a fix, so nothing is read"
        problems+=("$wrong. Correct it: sudoedit $FINANCE_SETTINGS")
    else
        expiry_status key "Redbark key" key_expires_on
    fi
    if finance_has_ibkr; then expiry_status token "IBKR token" token_expires_on; fi
    funnel_status
    echo "   log:      journalctl -u 'kaylee-finance-*'"
    echo
}

show_status() {
    local unit units linger
    echo "Kaylee $VERSION is installed."
    linger="$(linger_state)"
    if [[ "${1:-}" == finance ]]; then
        echo
        finance_status
    else
        units="$(chosen_units "$@")"
        if [[ -z "$units" ]] && { [[ -n "${1:-}" ]] || ! finance_is_set_up; }; then
            echo "Nothing is set up yet: kaylee setup rc, kaylee setup mcp, kaylee setup finance"
            return
        fi
        if [[ -n "$units" && "$linger" != yes ]]; then
            notes+=("services stop when you log out (linger is $linger). To change that: sudo /usr/bin/loginctl enable-linger $ME")
        fi
        echo
        for unit in $units; do
            if [[ "$unit" == kaylee-mcp.service ]]; then mcp_status; else rc_status "$unit"; fi
        done
        if [[ -z "${1:-}" ]] && finance_is_set_up; then finance_status; fi
    fi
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
    # Only if it is in use, as most have no account at IBKR. Its token is named below in any case.
    if finance_has_ibkr || system_timer_is_in_use "$FINANCE_IBKR_TIMER"; then
        FINANCE_TIMERS+=("$FINANCE_IBKR_TIMER")
    fi
    cat <<EOF

Left in place: settings in $CONFIG, logs in $LOGS, the folder ~/kaylee, and mail in ~/.local/share/kaylee-mail.
To set it up again: kaylee setup. To remove the rest, run what applies:

    sudo /usr/bin/tailscale funnel --https=443 off     # takes the server's public address offline
    sudo /usr/bin/pacman -Rns kaylee
    sudo /usr/bin/rm -r /etc/kaylee /var/lib/kaylee    # approved projects and machines, and requests

Kaylee Finance is not stopped by this. To stop it, and then to delete the bank data and its backups too:

    sudo /usr/bin/systemctl disable --now ${FINANCE_TIMERS[*]} $FINANCE_SERVE
    sudo /usr/bin/rm -r /var/lib/kaylee-finance $FINANCE_KEY
    sudo /usr/bin/rm -f $FINANCE_IBKR_TOKEN    # if there was one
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
    finance) [[ $# == 1 && "$command" == status ]] || usage ;;
    *) usage ;;
esac
case "$command" in
    status) show_status "$@" ;;
    restart) restart "$@" ;;
    remove) remove "$@" ;;
    *) usage ;;
esac
