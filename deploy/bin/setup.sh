#!/usr/bin/env bash
# setup.sh setup rc [INSTANCE] | mcp | mail | finance — what `kaylee setup` runs. Each part stands alone, so a machine can
# have Remote Control only.
#
# Safe to run again: it does what is missing and leaves the rest as it is. It never overwrites settings. Commands
# that need root are shown in full and run with sudo only after a yes, see as_root in common.sh.
set -euo pipefail

# shellcheck source=common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

MIN_CLAUDE="2.1.302"
DOCS=/usr/share/doc/kaylee/docs/setup.md

usage() {
    cat >&2 <<EOF
usage: kaylee setup rc [INSTANCE]   Remote Control: Claude Code sessions you start from Claude (default: kaylee)
       kaylee setup mcp             Kaylee's MCP server: lets Claude start and check threads
       kaylee setup mail            mail for that server, from Proton Mail Bridge
       kaylee setup finance         Kaylee Finance: reads your bank accounts from Redbark, read only
EOF
    exit 2
}

step() { printf '\n== %s\n' "$*"; }

# put <from> <to> [mode]: copy a file, unless there is one already.
put() {
    if [[ -e "$2" || -L "$2" ]]; then
        echo "kept   $2"
    else
        mkdir -p "$(dirname "$2")"
        install -m "${3:-644}" "$1" "$2"
        echo "wrote  $2"
    fi
}

# An older unit in the user's own folder would hide the package's, so nothing here would reach the service.
refuse_older_units() {
    local found
    found="$(older_units "$@")"
    [[ -n "$found" ]] || return 0
    # The last name is the service itself.
    fail "an older unit hides the packaged one:" "$found" "" \
        "Remove it first, from a terminal outside Remote Control, as this stops the service:" \
        "    systemctl --user disable --now ${*: -1}" \
        "    rm -f ${found//$'\n'/ }" \
        "    systemctl --user daemon-reload"
}

offer_linger() {
    if [[ "$(linger_state)" == yes ]]; then
        echo "ok     your services run without you being logged in (linger is on)"
        return
    fi
    as_root "Without lingering, your services stop when you log out and do not start at boot." \
        /usr/bin/loginctl enable-linger "$ME" || true
}

did_not_start() {
    fail "$1 did not start, or stopped again. To see why: journalctl --user -u $1" "Correct that, then run this again."
}

# enable_and_start <unit>: returns 1 if the user does not want to start it now. Stops the setup if something fails;
# `set -e` would not, as the callers test the result.
enable_and_start() {
    local unit="$1" running
    if is_enabled "$unit"; then
        echo "ok     $unit starts at boot"
    else
        systemctl --user daemon-reload || fail "systemd could not reload its units"
        systemctl --user enable --quiet "$unit" || fail "$unit could not be enabled, so it does not start at boot"
        echo "done   $unit starts at boot"
    fi
    if is_active "$unit"; then
        comes_up "$unit" || did_not_start "$unit"
        running="$(running_version "$unit")"
        echo "ok     $unit is running${running:+ ($running)}"
        [[ "$running" == "$VERSION" ]] || echo "       $VERSION is installed. To change over: kaylee restart"
        return 0
    fi
    if confirm "Start $unit now?"; then
        systemctl --user reset-failed "$unit" 2>/dev/null || true
        if ! systemctl --user start "$unit" || ! comes_up "$unit"; then did_not_start "$unit"; fi
        echo "done   started $unit"
        return 0
    fi
    echo "Not started. To start it: systemctl --user start $unit"
    return 1
}

# --- Remote Control ---------------------------------------------------------------------------------------------

# The claude that the service would find: the unit's PATH, then whatever the instance's settings make of it.
service_claude() (
    PATH="$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin"
    # shellcheck source=/dev/null
    if [[ -r "$1" ]]; then source "$1" >/dev/null 2>&1; fi
    command -v claude
)

check_claude() {
    local claude version auth
    [[ -x /usr/bin/tmux ]] || fail "tmux is not installed at /usr/bin/tmux."
    claude="$(service_claude "$1")" || fail \
        "Claude Code was not found in ~/.local/bin, where it installs itself. Install it: https://code.claude.com/docs" \
        "If it is somewhere else, add that folder to PATH in $1."
    version="$("$claude" --version 2>/dev/null | grep -Eo '[0-9]+\.[0-9]+\.[0-9]+' | head -1 || true)"
    [[ -n "$version" ]] || fail "'$claude --version' gave no version"
    [[ "$(printf '%s\n%s\n' "$MIN_CLAUDE" "$version" | sort -V | head -1)" == "$MIN_CLAUDE" ]] ||
        fail "Claude Code $version is too old; it has to be $MIN_CLAUDE or later. Run: claude update"
    auth="$("$claude" auth status 2>/dev/null || true)"
    if ! grep -Eq '"loggedIn"[[:space:]]*:[[:space:]]*true' <<<"$auth" ||
        ! grep -Eq '"authMethod"[[:space:]]*:[[:space:]]*"claude\.ai"' <<<"$auth"; then
        fail "Claude Code is not signed in with a claude.ai account. Run claude, then /login, and then this again."
    fi
    echo "ok     tmux, and Claude Code $version, signed in"
}

setup_rc() {
    local instance="${1:-kaylee}" env folder
    check_instance "$instance"
    env="$CONFIG/rc/$instance.env"
    local unit="claude-rc@$instance.service"

    step "Remote Control, instance $instance"
    refuse_older_units "claude-rc@.service" "$unit"
    check_claude "$env"

    put "$SHARE/rc.env" "$env"
    # shellcheck source=/dev/null
    folder="$(source "$env" >/dev/null 2>&1; echo "${RC_FOLDER:-}")"
    [[ -n "$folder" ]] || fail "$env does not set RC_FOLDER"
    if [[ "$folder" == "$HOME/kaylee" ]]; then
        put "$SHARE/work-folder/AGENTS.md" "$folder/AGENTS.md"
        put "$SHARE/work-folder/CLAUDE.md" "$folder/CLAUDE.md"
    fi
    [[ -d "$folder" ]] || fail "the folder for sessions does not exist: $folder (RC_FOLDER in $env)"
    echo "ok     sessions start in $folder"

    offer_linger
    echo
    enable_and_start "$unit" || true
    echo
    trust_prompt_help "$instance"
    echo "Then check it: kaylee status"
}

# --- The MCP server ---------------------------------------------------------------------------------------------

# mcp_setting <name>: one setting, as the server would see it.
mcp_setting() (
    # shellcheck source=/dev/null
    source "$MCP_ENV" >/dev/null 2>&1
    echo "${!1:-}"
)

mcp_server() (
    set -a
    # shellcheck source=/dev/null
    source "$MCP_ENV"
    exec "$LIB/kaylee-server" "$@"
)

# ask_setting <question> <pattern> [suggestion]: the answer is in REPLY.
ask_setting() {
    while true; do
        read -rp "$1${3:+ [$3]}: " REPLY || fail "no answer; nothing was written"
        REPLY="${REPLY:-${3:-}}"
        if [[ "$REPLY" =~ $2 ]]; then return; fi
        echo "That does not look right."
    done
}

write_mcp_settings() {
    local name url authkit owner
    if [[ -e "$MCP_ENV" || -L "$MCP_ENV" ]]; then
        echo "kept   $MCP_ENV"
        return
    fi
    has_terminal || fail "there are no settings yet. Run this in a terminal, or copy $SHARE/kaylee.env to $MCP_ENV (chmod 600) and fill it in."
    cat <<EOF
Three settings are needed. The last two come from WorkOS, which handles the sign-in:
step A of $DOCS.

EOF
    name="$(tailscale status --self --json 2>/dev/null |
        /usr/bin/python3 -Ic 'import json, sys; print(json.load(sys.stdin)["Self"]["DNSName"].rstrip("."))' 2>/dev/null || true)"
    # The server checks these again. The patterns leave out every character that means something to bash or systemd.
    ask_setting "Public address, as typed into Claude" '^https://[a-z0-9.-]+\.[a-z0-9.-]+/mcp$' "${name:+https://$name/mcp}"
    url="$REPLY"
    ask_setting "AuthKit domain, like https://NAME.authkit.app" '^https://[a-z0-9.-]+\.[a-z0-9-]+$'
    authkit="$REPLY"
    ask_setting "Your WorkOS user id, user_..." '^user_[A-Za-z0-9]+$'
    owner="$REPLY"
    install -d -m 700 "$CONFIG"
    (
        umask 077
        sed -e "s|^KAYLEE_PUBLIC_URL=.*|KAYLEE_PUBLIC_URL=$url|" \
            -e "s|^KAYLEE_AUTHKIT_URL=.*|KAYLEE_AUTHKIT_URL=$authkit|" \
            -e "s|^KAYLEE_OWNER_ID=.*|KAYLEE_OWNER_ID=$owner|" "$SHARE/kaylee.env" >"$MCP_ENV"
    )
    echo "wrote  $MCP_ENV"
}

make_requests_folder() {
    if [[ -d "$STATE/requests" && -w "$STATE/requests" ]]; then
        echo "ok     $STATE/requests"
        return
    fi
    local why="Claude can request a project for you to approve. The requests need a folder that is yours, in one that is root's."
    if [[ ! -d "$STATE" ]]; then
        as_root "$why" /usr/bin/install -d -m 755 "$STATE" || return 0
    fi
    as_root "$why" /usr/bin/install -d -o "$ME" -m 700 "$STATE/requests" || true
}

offer_t3_service() {
    local t3="$HOME/.local/bin/t3"
    [[ -x "$t3" ]] || t3="$(command -v t3 || true)"
    if [[ -z "$t3" ]]; then
        echo "note   the t3 command was not found, so make sure yourself that T3 Code is back after a reboot"
    elif [[ "$("$t3" service status 2>/dev/null)" == *"Status: installed"* ]]; then
        echo "ok     T3 Code runs as a service"
    elif confirm "T3 Code does not run as a service, so it is gone after a reboot. Run \"$t3 service install\"?"; then
        "$t3" service install || echo "note   that did not work; Kaylee itself does not depend on it"
    else
        echo "Skipped. To do it later: $t3 service install"
    fi
}

# Whether there is a sign-in that has not ended. The server reads the same file, and checks more.
t3_signed_in() {
    /usr/bin/python3 -Ic 'import json, sys, time; sys.exit(json.load(open(sys.argv[1]))["expires_at"] <= time.time())' \
        "$CONFIG/t3-token" 2>/dev/null
}

offer_t3_sign_in() {
    if t3_signed_in; then
        echo "ok     Kaylee is signed in to T3"
        return
    fi
    echo
    echo "Kaylee needs a sign-in to T3, which lasts 30 days. T3 has to be running, and you need a browser."
    if confirm "Sign in now?"; then
        mcp_server t3-login || fail "Kaylee is not signed in to T3. Run this again to go on from here."
    else
        echo "Skipped. The check below needs it."
    fi
}

offer_funnel() {
    local port served
    port="$(mcp_setting KAYLEE_PORT)"
    port="${port:-8765}"
    if ! command -v tailscale >/dev/null; then
        echo "note   Tailscale is not installed, so Claude cannot reach the server"
        return
    fi
    served="$(tailscale serve status --json 2>/dev/null || true)"
    if grep -q "\"http://127.0.0.1:$port\"" <<<"$served" && grep -q '"AllowFunnel"' <<<"$served"; then
        echo "ok     Tailscale Funnel passes requests on to port $port"
    elif grep -q ':443"' <<<"$served"; then
        echo "note   Tailscale already serves something else on port 443. See step D of $DOCS"
    else
        as_root "Tailscale Funnel puts the server on the internet, at its public address. Only Claude and your tailnet get as far as the sign-in." \
            /usr/bin/tailscale funnel --bg --https=443 "http://127.0.0.1:$port" || true
    fi
}

setup_mcp() {
    step "Kaylee's MCP server"
    refuse_older_units kaylee-mcp.service
    write_mcp_settings
    make_requests_folder
    offer_t3_service
    offer_linger
    offer_t3_sign_in

    step "Checking what the server needs"
    if ! mcp_server check; then
        echo
        fail "some checks failed, so the service was left as it is. Correct that (the settings are in $MCP_ENV), then run this again."
    fi
    if [[ "$(mcp_server projects)" != *approved* ]]; then
        echo
        echo "No project is approved yet. Claude can only start agents in approved ones. For each:"
        echo "    sudo /usr/bin/kaylee approve NAME ~/Projects/NAME"
    fi
    echo
    if enable_and_start kaylee-mcp.service; then offer_funnel; fi
    echo
    echo "What is left is in Claude: adding the connector, and \"Always ask\" for the tools that act."
    echo "See step E of $DOCS"
    echo "To check the server later: kaylee status"
}

# --- Mail -------------------------------------------------------------------------------------------------------

mail_gpg() { GNUPGHOME="$MAIL/gnupg" gpg "$@"; }

# Before the first start of Proton's mail app. Without this file it starts with a locked keyring, and then throws
# away the accounts stored there.
install_mail_guard() {
    local from="$SHARE/protonmail-bridge.conf"
    if [[ -f "$MAIL_GUARD" && ! -L "$MAIL_GUARD" ]]; then
        cmp -s "$from" "$MAIL_GUARD" || echo "note   $MAIL_GUARD differs from $from"
        echo "kept   $MAIL_GUARD"
        return
    fi
    # A link is from the time when Kaylee ran from its repo. A copy does not change with the repo.
    mkdir -p "$(dirname "$MAIL_GUARD")"
    rm -f "$MAIL_GUARD"
    install -m 644 "$from" "$MAIL_GUARD"
    systemctl --user daemon-reload
    echo "wrote  $MAIL_GUARD"
}

make_mail_keyring() {
    if [[ -e "$MAIL/unlocked.gpg" && -e "$MAIL/pass/.gpg-id" ]]; then
        echo "kept   the keyring in $MAIL"
        return
    fi
    echo "Proton's mail app keeps its keys in a keyring of its own, which is locked after each reboot."
    echo "Choose a passphrase that you use nowhere else. gpg asks for it, not this script."
    install -d -m 700 "$MAIL" "$MAIL/gnupg" "$MAIL/pass"
    if [[ ! -e "$MAIL/gnupg/gpg-agent.conf" ]]; then
        printf '%s\n' 'pinentry-program /usr/bin/pinentry-curses' 'default-cache-ttl 34560000' \
            'max-cache-ttl 34560000' >"$MAIL/gnupg/gpg-agent.conf"
    fi
    mail_gpg --list-secret-keys kaylee-mail >/dev/null 2>&1 ||
        mail_gpg --quick-generate-key kaylee-mail default default never
    mail_gpg --yes -r kaylee-mail -o "$MAIL/unlocked.gpg" -e </dev/null
    GNUPGHOME="$MAIL/gnupg" PASSWORD_STORE_DIR="$MAIL/pass" pass init kaylee-mail
    echo "done   made the keyring in $MAIL"
}

sign_in_to_mail() {
    local cert="$CONFIG/mail-cert.pem" secret=""
    if [[ ! -e "$cert" ]]; then
        cat <<EOF

Proton's mail app opens next. Type these, one at a time:

    login                           and sign in; then wait for the first sync to finish
    all-mail-visibility show
    info                            shows the user name and the password that the next questions ask for
    cert export                     and give it this folder: $CONFIG
    exit

EOF
        confirm "Open it?" || fail "stopped; run this again to go on from here"
        # Started by hand, so the guard does not apply, and a new key is not unlocked yet either.
        echo "First the keyring's passphrase, as the app must never start with a locked keyring."
        unlock_mail_keyring || fail "the keyring is still locked, so the app was not opened. Run this again."
        GNUPGHOME="$MAIL/gnupg" PASSWORD_STORE_DIR="$MAIL/pass" protonmail-bridge-core --cli
        [[ -e "$CONFIG/cert.pem" ]] || fail "there is no $CONFIG/cert.pem, so the certificate was not exported. Run this again."
        mv "$CONFIG/cert.pem" "$cert"
        rm -f "$CONFIG/key.pem"
    fi
    echo "ok     $cert"
    if [[ ! -e "$CONFIG/mail-password" ]]; then
        read -rsp "The password from \`info\` (it is not shown): " secret || true
        echo
        [[ -n "$secret" ]] || fail "no password; run this again to go on from here"
        (umask 077 && printf '%s\n' "$secret" >"$CONFIG/mail-password")
    fi
    echo "ok     $CONFIG/mail-password"
}

add_mail_settings() {
    local lines
    if mail_is_set_up; then
        echo "kept   the mail settings in $MCP_ENV"
        return
    fi
    ask_setting "The user name from \`info\`" '^[A-Za-z0-9._%+@-]+$'
    lines="KAYLEE_MAIL_USERNAME=$REPLY
KAYLEE_MAIL_PASSWORD_FILE=$CONFIG/mail-password
KAYLEE_MAIL_CERT_FILE=$CONFIG/mail-cert.pem"
    printf '\nWith these lines, every signed-in caller can read your mail:\n\n%s\n\n' "$lines"
    confirm "Add them at the end of $MCP_ENV?" || fail "not added; add them yourself, or run this again"
    printf '\n%s\n' "$lines" >>"$MCP_ENV"
    echo "done   added the mail settings to $MCP_ENV"
}

setup_mail() {
    step "Mail"
    [[ -e "$MCP_ENV" ]] || fail "mail is a part of the MCP server. Set that up first: kaylee setup mcp"
    has_terminal || fail "this asks for passwords, so it has to run in a terminal"
    if ! command -v protonmail-bridge-core >/dev/null || ! command -v pass >/dev/null; then
        as_root "Two packages are missing." /usr/bin/pacman -S --needed protonmail-bridge-core pass ||
            fail "mail does not work without them"
    fi
    GPG_TTY="$(tty)"
    export GPG_TTY
    install_mail_guard
    make_mail_keyring
    sign_in_to_mail
    add_mail_settings

    step "Unlocking the keyring, and starting Proton's mail app"
    "$LIB/unlock-mail.sh" ||
        fail "mail was not checked, as Proton's mail app is not ready. Correct that, then run this again: kaylee setup mail"
    echo
    mcp_server check || fail "some checks failed. Correct that, then run this again."
    echo
    echo "Check first that the tools that start agents are on \"Always ask\" in Claude: mail can hold instructions"
    echo "that try to start one. Then, to turn the mail tools on: kaylee restart mcp"
    echo "After each reboot: kaylee unlock-mail"
}

# --- Kaylee Finance ---------------------------------------------------------------------------------------------

FINANCE_DOCS=/usr/share/doc/kaylee/docs/finance.md

# The user and its folders come from the package's sysusers.d and tmpfiles.d files, which pacman applies. This is
# for a machine where that has not happened yet.
make_finance_user() {
    if getent passwd kaylee-finance >/dev/null; then
        echo "ok     the kaylee-finance user"
        return
    fi
    as_root "Kaylee Finance runs as a user of its own, so that nothing running as you can read the bank data or the key." \
        /usr/bin/systemd-sysusers kaylee-finance.conf || fail "Kaylee Finance cannot run without it"
    as_root "Its folder, which only that user can enter." /usr/bin/systemd-tmpfiles --create kaylee-finance.conf ||
        fail "Kaylee Finance cannot run without it"
}

install_finance_settings() {
    if [[ -e "$FINANCE_SETTINGS" || -L "$FINANCE_SETTINGS" ]]; then
        echo "kept   $FINANCE_SETTINGS"
    else
        as_root "The settings say which accounts are synced. They belong to root, so nothing running as you can widen that." \
            /usr/bin/install -D -m 644 "$SHARE/finance.toml" "$FINANCE_SETTINGS" ||
            fail "Kaylee Finance needs them. Run this again, or copy $SHARE/finance.toml there yourself"
        echo "Check the accounts in it, and add your age public key for the backups:"
        echo "    sudoedit $FINANCE_SETTINGS"
    fi
    "$LIB/kaylee-finance" settings ||
        fail "correct the settings, then run this again:" "    sudoedit $FINANCE_SETTINGS"
}

offer_age() {
    if [[ -x "$AGE" ]]; then
        echo "ok     age, which encrypts the backups"
        return
    fi
    as_root "The nightly backups are encrypted with age, which is missing." /usr/bin/pacman -S --needed age ||
        echo "note   without age, the nightly backup fails"
}

# install_command <words> <name> <file>: how the owner installs a key, the first time or a new one.
install_command() {
    printf '    systemd-ask-password -n "%s:" | sudo systemd-creds encrypt --name=%s - %s\n' "$1" "$2" "$3"
}
key_command() { install_command "Redbark key" redbark-api-key "$FINANCE_KEY"; }
token_command() { install_command "IBKR token" ibkr-flex-token "$FINANCE_IBKR_TOKEN"; }

# The key never passes through this script. The owner types it into systemd-ask-password, and systemd-creds
# encrypts it with this machine's own key.
show_key_command() {
    cat <<EOF

The Redbark key. In Redbark, make one with the scopes data:read, account:read and connections:read only,
expiring in 12 months, with no IP pin. Write its expiry into $FINANCE_SETTINGS as key_expires_on.
Then install it with this, in a terminal here. It asks for the key without showing it, and stores it
encrypted, for the sync alone. This script never sees it:

$(key_command)

The same command replaces a key that was rotated. Skip it if the key is installed already.
EOF
    confirm "Is the key installed?" || fail "install the key, then run this again"
}

# Every sync checks the key as the check does. So the last regular one says whether it works: systemd forgets the check
# itself, which has no timer, as soon as it has passed.
check_finance_key() {
    local result code
    read -r _ result code _ <<<"$(last_run kaylee-finance-sync@regular.service)"
    if [[ "$result" == success && "$code" == 0 ]]; then
        echo "ok     the Redbark key worked in the last sync. A new key goes in with this; then: kaylee finance check"
        key_command
        return
    fi
    show_key_command
    as_root "One request to Redbark checks the key: that it works, and can only read." \
        /usr/bin/systemctl start kaylee-finance-sync@check.service ||
        fail "the check failed, or did not run. To see why:" "    journalctl -u kaylee-finance-sync@check.service -n 20" \
            "Correct that, then run this again."
    echo "ok     the key works, and can only read"
}

enable_finance_timers() {
    local timer missing=()
    for timer in "${FINANCE_TIMERS[@]}"; do
        system_timer_is_on "$timer" || missing+=("$timer")
    done
    if ((${#missing[@]} == 0)); then
        echo "ok     the timers: a sync every 2 hours from 06:00, the reread at 03:00, the backup at 03:30, holdings at 10:30"
        return 0
    fi
    as_root "The timers: a sync every 2 hours from 06:00 to midnight, the last 90 days again at 03:00, a backup at 03:30, and brokerage holdings at 10:30." \
        /usr/bin/systemctl enable --now "${missing[@]}"
}

# Whether the last run read the IBKR account, with the settings as they are now. systemd counts 75 as a success too:
# another sync was running, so that run read nothing. And a run reads the settings as it starts, so one that started
# before they last changed says nothing of the query they name now.
ibkr_was_read() {
    local result code started
    read -r _ result code started <<<"$(last_run kaylee-finance-ibkr.service)"
    [[ "$result" == success && "$code" == 0 ]] && (($(stat -Lc %Y "$FINANCE_SETTINGS") < started))
}

# Only for an account with source = "ibkr" in the settings. Its first run is the check: it says what to change in the
# token or in the Flex query, and otherwise the account is read. The timer goes on before it, as systemd forgets how a
# run ended at once when no timer that is on belongs to it. If the run fails, `kaylee status` then shows that too.
setup_ibkr() {
    local read=false
    finance_has_ibkr || return 0
    if ibkr_was_read; then
        read=true
        echo "ok     the IBKR account was read. A new token goes in with this; then: kaylee finance ibkr"
        token_command
    else
        show_token_command
        confirm "Is the token installed?" || return 1
    fi
    if system_timer_is_on "$FINANCE_IBKR_TIMER"; then
        echo "ok     the timer for the IBKR account, at 21:20"
    else
        as_root "The timer reads the IBKR account every day at 21:20." \
            /usr/bin/systemctl enable --now "$FINANCE_IBKR_TIMER" || return 1
    fi
    if $read; then return 0; fi
    as_root "One run reads the account from Interactive Brokers, and shows whether the token and the Flex query work. It can take some minutes." \
        /usr/bin/systemctl start kaylee-finance-ibkr.service || {
        echo "It failed, or did not run. To see what to change:"
        echo "    journalctl -u kaylee-finance-ibkr.service -n 20"
        return 1
    }
    if ! ibkr_was_read; then
        echo "Nothing was read with these settings: another sync was running, or this one had started before they"
        echo "changed. Wait some minutes."
        return 1
    fi
    echo "ok     the IBKR account was read"
}

# As with the Redbark key, this script never sees the token.
show_token_command() {
    cat <<EOF

The IBKR token. $FINANCE_DOCS says which Flex query to make in IBKR's portal
(under "An account at Interactive Brokers"). There, turn on the Flex Web Service, and make a token with the longest
expiry it offers. Write the expiry into $FINANCE_SETTINGS as token_expires_on.
Then install it with this, in a terminal here. It asks for the token without showing it:

$(token_command)

The same command replaces a token that ran out. Skip it if the token is installed already.
EOF
}

# The read service answers only the user that owner_uid in the settings names, and Kaylee's MCP server asks it
# when its own settings name the socket.
start_finance_tools() {
    local summary
    summary="$("$LIB/kaylee-finance" settings 2>/dev/null)" || return 1
    if [[ "$summary" != *"The read service answers user $(id -u)."* ]]; then
        if [[ "$summary" == *"The read service answers user "* ]]; then
            echo "note   owner_uid in $FINANCE_SETTINGS is not your user, so the finance tools would get no answers"
        fi
        printf '\nFor Kaylee'\''s finance tools, add this to %s, then run this again:\n\n' "$FINANCE_SETTINGS"
        printf '    [serve]\n    owner_uid = %s\n\nwith: sudoedit %s\n' "$(id -u)" "$FINANCE_SETTINGS"
        return 1
    fi
    if system_is_enabled "$FINANCE_SERVE"; then
        echo "ok     the read service for Kaylee's finance tools"
    else
        as_root "The read service answers Kaylee's finance tools: only your user, and only reading." \
            /usr/bin/systemctl enable --now "$FINANCE_SERVE" || return 1
    fi
    add_finance_setting
}

add_finance_setting() {
    local line="KAYLEE_FINANCE_SOCKET=$FINANCE_SOCKET"
    if [[ ! -e "$MCP_ENV" ]]; then
        echo "note   Kaylee's MCP server is not set up. Once it is, run this again for its finance tools"
        return 0
    fi
    if grep -q '^KAYLEE_FINANCE_SOCKET=' "$MCP_ENV"; then
        echo "kept   the finance setting in $MCP_ENV"
        return 0
    fi
    printf '\nWith this line, every signed-in caller of Kaylee can read your bank data, but never move money:\n\n%s\n\n' \
        "$line"
    if ! confirm "Add it at the end of $MCP_ENV?"; then
        echo "Not added. The finance tools stay off until it is there."
        return 0
    fi
    printf '\n%s\n' "$line" >>"$MCP_ENV"
    echo "done   added the finance setting to $MCP_ENV. To turn the tools on: kaylee restart mcp"
}

setup_finance() {
    step "Kaylee Finance"
    [[ -x "$LIB/kaylee-finance" ]] || fail "$LIB/kaylee-finance is missing; this package has no Kaylee Finance"
    make_finance_user
    install_finance_settings
    offer_age
    check_finance_key
    if enable_finance_timers; then
        echo
        echo "The first sync reads 90 days. To read the older history too, once (it takes a while):"
        echo "    sudo /usr/bin/systemctl start --no-block kaylee-finance-sync@backfill.service"
    else
        echo "Nothing syncs until the timers are on. Run this again for them."
    fi
    setup_ibkr || echo "The IBKR account is not read yet. Run this again once that is corrected."
    start_finance_tools || echo "Kaylee's finance tools stay off until then."
    echo
    echo "To check it later: kaylee status. More in $FINANCE_DOCS"
}

# ----------------------------------------------------------------------------------------------------------------

[[ "${1:-}" == setup ]] || usage
[[ -n "$SHARE" ]] || fail "$LIB is not an installed Kaylee: there is no share/kaylee near it"
part="${2:-}"
shift $(($# < 2 ? $# : 2))
case "$part" in
    rc) (($# <= 1)) || usage; setup_rc "$@" ;;
    mcp) (($# == 0)) || usage; setup_mcp ;;
    mail) (($# == 0)) || usage; setup_mail ;;
    finance) (($# == 0)) || usage; setup_finance ;;
    *) usage ;;
esac
