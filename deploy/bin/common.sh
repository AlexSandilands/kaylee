# shellcheck shell=bash
# Shared by setup.sh, service.sh, finance.sh and unlock-mail.sh. Not a command by itself.
# shellcheck disable=SC2034 # what is unused here is used there

LIB="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SHARE="$(cd "$LIB/../../share/kaylee" 2>/dev/null && pwd || true)"
VERSION="$(cat "$LIB/version" 2>/dev/null || echo dev)"

# The services look in exactly these places, so XDG_CONFIG_HOME and the like do not move them.
CONFIG="$HOME/.config/kaylee"
MCP_ENV="$CONFIG/kaylee.env"
T3_SIGN_IN="$CONFIG/t3-token"
LOGS="$HOME/.local/state/kaylee"
USER_UNITS="$HOME/.config/systemd/user"
RUN="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
# Fixed in the server. Only the tests change it here.
STATE="${KAYLEE_TEST_STATE:-/var/lib/kaylee}"
# Fixed in the server and in kaylee-finance. Only the tests change it here.
ETC="${KAYLEE_TEST_ETC:-/etc/kaylee}"
FINANCE_SETTINGS="$ETC/finance.toml"
# Kaylee Finance's timers, and where its Redbark key is, encrypted. Both belong to root.
FINANCE_TIMERS=(kaylee-finance-sync.timer kaylee-finance-reread.timer kaylee-finance-holdings.timer
    kaylee-finance-backup.timer)
FINANCE_KEY=/etc/credstore.encrypted/redbark-api-key
# The same for an account read straight from Interactive Brokers. On only if the settings have one.
FINANCE_IBKR_TIMER=kaylee-finance-ibkr.timer
FINANCE_IBKR_TOKEN=/etc/credstore.encrypted/ibkr-flex-token
# The read service behind Kaylee's finance tools, and the socket it answers on.
FINANCE_SERVE=kaylee-finance-serve.service
FINANCE_SOCKET=/run/kaylee-finance/query.sock
# The backup unit runs exactly this one. Only the tests change it here.
AGE="${KAYLEE_TEST_AGE:-/usr/bin/age}"
ME="$(id -un)"
# The keyring of Proton's mail app.
MAIL="$HOME/.local/share/kaylee-mail"
# Keeps Proton's mail app from starting with a locked keyring, which would make it throw away its accounts.
MAIL_GUARD="$USER_UNITS/protonmail-bridge.service.d/10-only-when-unlocked.conf"
# The IMAP port of Proton's mail app, as in mcp/kaylee/src/config.rs. Only the tests change it here.
MAIL_PORT="${KAYLEE_TEST_MAIL_PORT:-1143}"
# How many seconds to give it to listen there. Only the tests change it here.
MAIL_WAIT="${KAYLEE_TEST_MAIL_WAIT:-30}"

# fail <what went wrong> [more lines...]
fail() { printf 'kaylee: '; printf '%s\n' "$@"; exit 1; } >&2

# The kaylee command already refuses this. Here too, for whoever runs the script itself.
[[ "$(id -u)" != 0 ]] || fail "only \`approve\`, \`approve-machine\` and \`tool\` run as root. Run this as yourself; it asks before anything that needs root."

has_terminal() { [[ -t 0 && -t 1 ]]; }

# confirm <question>: true only after a yes. Without a terminal there is nobody to ask, so it is a no.
confirm() {
    local reply=""
    has_terminal || return 1
    read -rp "$1 [y/N] " reply || true
    [[ "$reply" =~ ^([Yy]|[Yy][Ee][Ss])$ ]]
}

# as_root <why> <command...>: show the exact command, and run it with sudo only after a yes.
as_root() {
    local why="$1" shown
    shift
    printf -v shown ' %q' "$@"
    printf '\n%s This needs root:\n\n    sudo%s\n\n' "$why" "$shown"
    if confirm "Run it?"; then
        sudo "$@"
    else
        echo "Skipped. You can run it yourself."
        return 1
    fi
}

check_instance() {
    [[ "$1" =~ ^[A-Za-z0-9._-]+$ ]] || fail "invalid instance name '$1' (allowed: A-Z a-z 0-9 . _ -)"
}

# older_units <unit...>: units in the user's own folder, which systemd uses instead of the package's.
older_units() {
    local unit
    for unit; do
        if [[ -e "$USER_UNITS/$unit" || -L "$USER_UNITS/$unit" ]]; then echo "$USER_UNITS/$unit"; fi
    done
}

# Whether the MCP server's settings have mail in them.
mail_is_set_up() { grep -Eq '^[[:space:]]*KAYLEE_MAIL_' "$MCP_ENV" 2>/dev/null; }

# t3_sign_in_ends: the unix time at which Kaylee's sign-in to T3 ends, or nothing if the file is missing, damaged
# or open to others: the server refuses those too. Never prints the token.
t3_sign_in_ends() {
    /usr/bin/python3 -Ic '
import json, os, sys
file = open(sys.argv[1])
sign_in = json.load(file)
if os.fstat(file.fileno()).st_mode & 0o077 == 0 and isinstance(sign_in["token"], str):
    print("%d" % sign_in["expires_at"])' "$T3_SIGN_IN" 2>/dev/null || true
}

# linger_state: yes if the user's services run while they are logged out and start at boot; otherwise no, or unknown.
linger_state() { loginctl show-user "$ME" -p Linger --value 2>/dev/null || echo unknown; }

is_active() { systemctl --user is-active --quiet "$1" 2>/dev/null; }
# The same for system units, which belong to root: Kaylee Finance's. Reading their state needs no root.
system_is_enabled() { systemctl is-enabled --quiet "$1" 2>/dev/null; }
system_is_active() { systemctl is-active --quiet "$1" 2>/dev/null; }
# Whether a timer runs its unit: on after the next start of the host, and now.
system_timer_is_on() { system_is_enabled "$1" && system_is_active "$1"; }
# Whether a timer can start its unit, now or after the next start of the host.
system_timer_is_in_use() { system_is_enabled "$1" || system_is_active "$1"; }
# finance_fact <name>: one thing finance.toml says, or nothing. The program reads the file for this, so that a script
# never understands it differently. Nothing either if the program refuses the file: finance_settings_wrong says why.
finance_fact() { "$LIB/kaylee-finance" settings --facts 2>/dev/null | sed -n "s/^$1=//p" || true; }
finance_settings_wrong() { { "$LIB/kaylee-finance" settings --facts 2>&1 >/dev/null || true; } | sed 's/^kaylee-finance: //'; }
# Whether the settings have an account that is read straight from Interactive Brokers.
finance_has_ibkr() { [[ "$(finance_fact ibkr)" == yes ]]; }
finance_is_set_up() { [[ -e "$FINANCE_SETTINGS" ]] || system_is_enabled kaylee-finance-sync.timer; }

# last_run <unit>: "<unix time> <result> <exit status> <unix time it started>" of its last run, or nothing if it has
# not run, or is running. All from one answer of systemd, so that they are of the same run. systemd forgets a run that
# worked at once, unless a timer that is on belongs to the unit.
last_run() {
    local key value at="" result="" code="" started=""
    while IFS='=' read -r key value; do
        case "$key" in
            ExecMainExitTimestamp) at="${value#@}" ;;
            Result) result="$value" ;;
            ExecMainStatus) code="$value" ;;
            ExecMainStartTimestamp) started="${value#@}" ;;
        esac
    done < <(systemctl show --timestamp=unix -p ExecMainStartTimestamp -p ExecMainExitTimestamp -p Result -p ExecMainStatus "$1" 2>/dev/null)
    if [[ "$at" =~ ^[0-9]+$ ]]; then echo "$at $result $code ${started:-0}"; fi
}

# last_start <unit>: the unix time a system unit last started, or 0.
last_start() {
    local at
    at="$(systemctl show --timestamp=unix -p ExecMainStartTimestamp "$1" 2>/dev/null |
        sed -n 's/^ExecMainStartTimestamp=@\([0-9]\{1,\}\)$/\1/p')"
    echo "${at:-0}"
}

is_enabled() { systemctl --user is-enabled --quiet "$1" 2>/dev/null; }

# running_version <unit>: what the service recorded at its start, or nothing.
running_version() {
    local file version=""
    case "$1" in
        claude-rc@*) file="$RUN/claude-rc-$(instance_of "$1").version" ;;
        *) file="$RUN/kaylee-mcp/version" ;;
    esac
    { read -r version _ <"$file"; } 2>/dev/null || true
    echo "$version"
}

# comes_up <unit>: whether it runs, and not only for a moment. systemd calls a service active as soon as its process
# exists. The MCP server records its version once it listens, and systemd removes that when it stops.
comes_up() {
    for _ in {1..20}; do
        if is_active "$1" && [[ "$1" != kaylee-mcp.service || -n "$(running_version "$1")" ]]; then return 0; fi
        sleep 0.25
    done
    return 1
}

# Whether Proton's mail app accepts connections. Its unit is active as soon as the process exists, a few seconds
# before it listens. One that is not going to start, as when the guard skipped it, is not waited for.
mail_comes_up() {
    local tries
    for ((tries = MAIL_WAIT * 4; tries > 0; tries--)); do
        case "$(systemctl --user is-active protonmail-bridge.service 2>/dev/null || true)" in
            inactive | failed) return 1 ;;
        esac
        if (exec 3<>"/dev/tcp/127.0.0.1/$MAIL_PORT") 2>/dev/null; then return 0; fi
        sleep 0.25
    done
    return 1
}

# in_use <unit>: starts at boot, runs, or failed. Settings alone do not count: `kaylee remove` leaves those.
in_use() {
    is_enabled "$1" && return
    case "$(systemctl --user is-active "$1" 2>/dev/null || true)" in
        active | activating | reloading | deactivating | failed) return 0 ;;
    esac
    return 1
}

# Asks for the passphrase. gpg-agent then remembers it until the next reboot, so a second time it asks nothing.
unlock_mail_keyring() {
    GNUPGHOME="$MAIL/gnupg" gpg --quiet --yes --pinentry-mode=loopback \
        --output /dev/null --decrypt "$MAIL/unlocked.gpg"
}

instance_of() { local name="${1#claude-rc@}"; echo "${name%.service}"; }

trust_prompt_help() {
    echo "The first start in a folder stops at a question, \"Trust <folder>? [y/N]\". Answer it once:"
    echo "    tmux -L kaylee attach -t '=claude-rc-$1'     (type y, Enter; leave with Ctrl-b d)"
}
