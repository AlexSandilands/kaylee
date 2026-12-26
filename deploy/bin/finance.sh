#!/usr/bin/env bash
# finance.sh check | sync | ibkr | backfill | backup | restore FILE — what `kaylee finance` runs.
#
# Kaylee Finance runs as its own system user, and each key goes only to the unit that uses it. So none of
# these can run as you: each says the command that does it, for you to run with sudo. Nothing here needs root,
# and nothing here runs sudo.
set -euo pipefail

# shellcheck source=common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

usage() {
    cat >&2 <<EOF
usage: kaylee finance check          how to check the Redbark key: one request, which can only read
       kaylee finance sync           how to sync now, rather than at the next timer
       kaylee finance ibkr           how to read the account at Interactive Brokers now
       kaylee finance backfill       how to read the older history, once
       kaylee finance backup         how to make a backup now
       kaylee finance restore FILE   the steps to put an encrypted backup back
EOF
    exit 2
}

# run_unit <unit> <what it does>: the commands that start it and then show what it said.
run_unit() {
    cat <<EOF
$2 It needs root, so run:

    sudo /usr/bin/systemctl start $1; journalctl -u $1 -n 20 -o cat

EOF
}

restore() {
    local file="$1" restore="$LIB/kaylee-finance restore" units=("${FINANCE_TIMERS[@]}") again again_words="timers"
    # Shown inside a command, so only plain characters, and nothing that a shell would expand.
    [[ "$file" =~ ^/[A-Za-z0-9._/-]+\.age$ ]] ||
        fail "give the backup's full path, like /var/lib/kaylee-finance/backups/finance-2027-01-31.db.age"
    # Step 1 stops the read service too, so step 3 starts it again if setup turned it on.
    again=("${units[@]}")
    if system_timer_is_in_use "$FINANCE_IBKR_TIMER"; then
        units+=("$FINANCE_IBKR_TIMER")
        again+=("$FINANCE_IBKR_TIMER")
    fi
    if system_is_enabled "$FINANCE_SERVE"; then
        again+=("$FINANCE_SERVE")
        again_words="timers and the read service"
    fi
    cat <<EOF
To put back $file, run these three steps in a terminal here.
The database in use now is moved aside, never deleted, and nothing is replaced until the copy checks out.

1. Stop everything that uses the database:

    sudo /usr/bin/systemctl stop ${units[*]} 'kaylee-finance-*.service'

2. Decrypt the backup and restore it. It asks for your age identity, the AGE-SECRET-KEY-PQ-1… (or, for a
   classic key, AGE-SECRET-KEY-1…) line from your password manager, without showing it. The plain copy goes straight into the restore, never into a file
   outside its folder. The restore checks it (integrity, foreign keys, version) and then puts it in place:

    sudo -v && bash -c 'sudo cat "\$1" | age -d -i <(systemd-ask-password -n "age identity:") | sudo -u kaylee-finance $restore' - $file

3. Start the $again_words again, and check:

    sudo /usr/bin/systemctl start ${again[*]}
    kaylee status

The database that was in use stays in /var/lib/kaylee-finance as finance.db.before-restore-<time>.
EOF
}

case "${1:-}" in
    check) (($# == 1)) || usage; run_unit kaylee-finance-sync@check.service "One GET /v2/me checks the key: that it works, and holds read scopes only." ;;
    sync) (($# == 1)) || usage; run_unit kaylee-finance-sync@regular.service "A sync, as the timer would run it." ;;
    ibkr) (($# == 1)) || usage; run_unit kaylee-finance-ibkr.service "The report from Interactive Brokers, as the daily timer would read it. It can take some minutes." ;;
    backfill) (($# == 1)) || usage; run_unit kaylee-finance-sync@backfill.service "Older months, back to as far as Redbark goes. It takes a while; with --no-block after start, it goes on in the background." ;;
    backup) (($# == 1)) || usage; run_unit kaylee-finance-backup.service "A backup, as the nightly timer would make it." ;;
    restore) (($# == 2)) || usage; restore "$2" ;;
    *) usage ;;
esac
