#!/usr/bin/env bash
# test-package.sh <package file> — check what is in the package, then install it and run it. For a throwaway Arch
# container, as root, from the repo root.
set -euo pipefail

package="$(realpath "${1:?usage: test-package.sh <package file>}")"
version="$(basename "$package" | sed -E 's/^kaylee-([0-9.]+)-1-x86_64\.pkg\.tar\.zst$/\1/')"

fail() { echo "FAIL: $*" >&2; exit 1; }
step() { printf '\n== %s\n' "$*"; }
# says <text> <command...>: the command's output has this text. Its exit status does not matter here.
says() {
    local text="$1" output
    shift
    output="$("$@" 2>&1 </dev/null)" || true
    grep -Fq -- "$text" <<<"$output" || fail "\`$*\` does not say \"$text\", but: $output"
}

step "No install script, and nothing but the package's own metadata beside the files"
tar -tf "$package" | grep -E '^\.' | sort >/tmp/metadata
diff <(printf '%s\n' .BUILDINFO .MTREE .PKGINFO) /tmp/metadata || fail "unexpected metadata"

step "Exactly these files, all of root, and writable by root only"
cat >/tmp/expected <<'EOF'
-rwxr-xr-x root/root usr/bin/kaylee
-rwxr-xr-x root/root usr/lib/kaylee/claude-mail.sh
-rw-r--r-- root/root usr/lib/kaylee/common.sh
-rwxr-xr-x root/root usr/lib/kaylee/finance.sh
-rwxr-xr-x root/root usr/lib/kaylee/kaylee-finance
-rwxr-xr-x root/root usr/lib/kaylee/kaylee-server
-rwxr-xr-x root/root usr/lib/kaylee/rc-panelog.sh
-rwxr-xr-x root/root usr/lib/kaylee/rc-reap.sh
-rwxr-xr-x root/root usr/lib/kaylee/rc-run.sh
-rwxr-xr-x root/root usr/lib/kaylee/service.sh
-rwxr-xr-x root/root usr/lib/kaylee/setup.sh
-rwxr-xr-x root/root usr/lib/kaylee/unlock-mail.sh
-rw-r--r-- root/root usr/lib/kaylee/version
-rw-r--r-- root/root usr/lib/systemd/system/kaylee-finance-backup.service
-rw-r--r-- root/root usr/lib/systemd/system/kaylee-finance-backup.timer
-rw-r--r-- root/root usr/lib/systemd/system/kaylee-finance-holdings.timer
-rw-r--r-- root/root usr/lib/systemd/system/kaylee-finance-reread.timer
-rw-r--r-- root/root usr/lib/systemd/system/kaylee-finance-serve.service
-rw-r--r-- root/root usr/lib/systemd/system/kaylee-finance-sync.timer
-rw-r--r-- root/root usr/lib/systemd/system/kaylee-finance-sync@.service
-rw-r--r-- root/root usr/lib/sysusers.d/kaylee-finance.conf
-rw-r--r-- root/root usr/lib/systemd/user/claude-rc@.service
-rw-r--r-- root/root usr/lib/systemd/user/kaylee-mcp.service
-rw-r--r-- root/root usr/lib/tmpfiles.d/kaylee-finance.conf
-rw-r--r-- root/root usr/share/doc/kaylee/README.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/README.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/architecture.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/development.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/finance.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/install.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/mail.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/mcp.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/other-machines.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/projects.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/releases.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/remote-control.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/security.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/setup.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/t3.md
-rw-r--r-- root/root usr/share/doc/kaylee/docs/tools.md
-rw-r--r-- root/root usr/share/kaylee/finance.toml
-rw-r--r-- root/root usr/share/kaylee/kaylee.env
-rw-r--r-- root/root usr/share/kaylee/protonmail-bridge.conf
-rw-r--r-- root/root usr/share/kaylee/rc.env
-rw-r--r-- root/root usr/share/kaylee/work-folder/AGENTS.md
-rw-r--r-- root/root usr/share/kaylee/work-folder/CLAUDE.md
-rw-r--r-- root/root usr/share/licenses/kaylee/LICENSE
EOF
tar -tvf "$package" | awk '$1 !~ /^d/ && $6 !~ /^\./ { print $1, $2, $6 }' | sort -k3 >/tmp/found
diff <(sort -k3 /tmp/expected) /tmp/found || fail "the files differ"
tar -tvf "$package" | awk '/^d/ && ($1 != "drwxr-xr-x" || $2 != "root/root")' | grep . && fail "odd folders"

step "Says what the repo says, in every file but the compiled server"
mkdir /tmp/package /tmp/repo
tar -xf "$package" -C /tmp/package --exclude='.*'
packaging/install-files.sh /tmp/repo "$version" /tmp/package/usr/lib/kaylee/kaylee-server \
    /tmp/package/usr/lib/kaylee/kaylee-finance
diff -r /tmp/repo /tmp/package || fail "the package differs from the repo"

step "Installs, with its dependencies"
# The container image leaves out documentation.
sed -i '/^NoExtract/d' /etc/pacman.conf
pacman -U --noconfirm "$package" >/tmp/pacman.log 2>&1 || { cat /tmp/pacman.log; fail "pacman refused it"; }
[ "$(pacman -Q kaylee)" = "kaylee $version-1" ] || fail "$(pacman -Q kaylee)"
[ "$(pacman -Qkk kaylee 2>&1 | grep -c ' 0 altered files')" = 1 ] || fail "$(pacman -Qkk kaylee 2>&1)"

step "Runs as a user, and refuses root"
id tester &>/dev/null || useradd --create-home tester
as_tester() { runuser -u tester -- env HOME=/home/tester "$@"; }
[ "$(as_tester kaylee version)" = "$version" ] || fail "the server's version is $(as_tester kaylee version)"
grep -Fxq "$version" /usr/lib/kaylee/version || fail "the version file differs"
says "Nothing is set up yet" as_tester kaylee status
for command in "setup rc" "setup mcp" "setup mail" "setup finance" status "restart mcp" remove serve check \
    unlock-mail "finance check"; do
    # shellcheck disable=SC2086 # two words
    if kaylee $command &>/dev/null; then fail "\`kaylee $command\` ran as root"; fi
    # shellcheck disable=SC2086
    says "only \`approve\`, \`approve-machine\` and \`tool\` run as root" kaylee $command
done
says "run it with sudo" as_tester kaylee tool off kaylee_mail_read
says "kaylee_mail_read is now off" kaylee tool off kaylee_mail_read
says "set KAYLEE_PUBLIC_URL" as_tester kaylee serve

step "systemd accepts the units"
as_tester env XDG_RUNTIME_DIR=/tmp systemd-analyze --user verify \
    /usr/lib/systemd/user/kaylee-mcp.service /usr/lib/systemd/user/claude-rc@kaylee.service &>/tmp/verify || true
if grep -Ei 'kaylee|claude-rc' /tmp/verify; then fail "systemd complains"; fi
finance_units=(kaylee-finance-sync@regular.service kaylee-finance-backup.service kaylee-finance-serve.service
    kaylee-finance-sync.timer kaylee-finance-reread.timer kaylee-finance-holdings.timer kaylee-finance-backup.timer)
systemd-analyze verify "${finance_units[@]/#//usr/lib/systemd/system/}" &>/tmp/verify || true
if grep -Ei 'kaylee' /tmp/verify; then fail "systemd complains about Kaylee Finance's units"; fi

step "Kaylee Finance: its own user and folder, and units that keep it in"
[[ "$(getent passwd kaylee-finance)" == *:/usr/bin/nologin ]] || fail "no kaylee-finance user, or it has a shell"
[ "$(stat -c '%a %U' /var/lib/kaylee-finance /var/lib/kaylee-finance/backups)" = "700 kaylee-finance
700 kaylee-finance" ] || fail "the folders: $(stat -c '%n %a %U' /var/lib/kaylee-finance /var/lib/kaylee-finance/backups)"
for unit in kaylee-finance-sync@regular.service kaylee-finance-backup.service kaylee-finance-serve.service; do
    # 2.0 at most: --threshold makes it fail above that.
    systemd-analyze security --offline=true --threshold=20 "/usr/lib/systemd/system/$unit" >/tmp/score ||
        { cat /tmp/score; fail "$unit is not hardened enough"; }
    tail -n 1 /tmp/score
done
grep -l LoadCredentialEncrypted /usr/lib/systemd/system/kaylee-finance-* >/tmp/credentials || true
[ "$(cat /tmp/credentials)" = /usr/lib/systemd/system/kaylee-finance-sync@.service ] ||
    fail "the Redbark key goes to the sync only, not: $(cat /tmp/credentials)"
says "never runs as root" /usr/lib/kaylee/kaylee-finance version
[ "$(runuser -u kaylee-finance -- /usr/lib/kaylee/kaylee-finance version)" = "$version" ] || fail "kaylee-finance version"

step "Kaylee Finance's read service answers the owner's user, and nobody else"
sed "s/^#owner_uid = .*/owner_uid = $(id -u tester)/" /usr/share/kaylee/finance.toml >/etc/kaylee/finance.toml
install -d -m 755 -o kaylee-finance -g kaylee-finance /tmp/kaylee-finance
runuser -u kaylee-finance -- env RUNTIME_DIRECTORY=/tmp/kaylee-finance STATE_DIRECTORY=/var/lib/kaylee-finance \
    /usr/lib/kaylee/kaylee-finance serve &>/tmp/serve.log &
serve=$!
for _ in $(seq 50); do [ -S /tmp/kaylee-finance/query.sock ] && break; sleep 0.1; done
ask='import socket, sys
s = socket.socket(socket.AF_UNIX); s.connect("/tmp/kaylee-finance/query.sock")
s.sendall(b"{\"query\": \"accounts\"}\n"); s.shutdown(socket.SHUT_WR)
print(s.makefile().read(), end="")'
[[ "$(as_tester python3 -c "$ask")" == *"the first sync has not run"* ]] || fail "the owner's user got no answer"
[ -z "$(runuser -u nobody -- python3 -c "$ask")" ] || fail "another user got an answer"
# The dashboard: on a socket only root (tailscaled) may open, shut while [dashboard] is not set, then open to the
# owner's Tailscale login only. The settings are read on every request, so adding them needs no restart. Before the
# first sync it has nothing to draw.
web=/tmp/kaylee-finance/dashboard.sock
for _ in $(seq 50); do [ -S "$web" ] && break; sleep 0.1; done
[ "$(stat -c '%a %U' "$web")" = "600 kaylee-finance" ] || fail "the dashboard's socket is $(stat -c '%a %U' "$web")"
[ "$(curl -s -o /dev/null -w '%{http_code}' --unix-socket "$web" http://localhost/)" = 403 ] ||
    fail "the dashboard answered without [dashboard]"
sed -i -e 's/^#host = .*/host = "box.tail-test.ts.net"/' -e 's/^#login = .*/login = "owner@example.com"/' \
    -e 's/^#host_addresses = .*/host_addresses = ["100.70.0.1"]/' /etc/kaylee/finance.toml
dashboard() { curl -s -w '\n%{http_code}' -H 'X-Forwarded-Host: box.tail-test.ts.net:8790' \
    -H "X-Forwarded-For: ${from:-100.101.102.103}" "$@" --unix-socket "$web" http://localhost/; }
# tester and nobody cannot open the socket; kaylee-finance can, and is hung up on, as only root may ask.
for user in tester nobody kaylee-finance; do
    [[ "$(runuser -u "$user" -- bash -c "$(declare -f dashboard); web=$web; dashboard -H 'Tailscale-User-Login: owner@example.com'")" == *000 ]] ||
        fail "$user reached the dashboard"
done
[[ "$(dashboard -H 'Tailscale-User-Login: someone@example.com')" == *403 ]] || fail "the dashboard let in another login"
[[ "$(from=100.70.0.1 dashboard -H 'Tailscale-User-Login: owner@example.com')" == *403 ]] ||
    fail "the dashboard let in a program on this host, through its own tailnet address"
[[ "$(dashboard -H 'Tailscale-User-Login: owner@example.com')" == *"No data"*503 ]] ||
    fail "the dashboard did not answer the owner: $(dashboard -H 'Tailscale-User-Login: owner@example.com')"
kill "$serve"
grep -q "hung up on user" /tmp/serve.log || fail "the read service did not log the stranger: $(cat /tmp/serve.log)"
rm /etc/kaylee/finance.toml

step "Removes cleanly, and leaves what belongs to root's decisions"
pacman -R --noconfirm kaylee >/dev/null
[ ! -e /usr/lib/kaylee ] || fail "/usr/lib/kaylee is still there"
[ -e /etc/kaylee/disabled-tools ] || fail "the switched-off tools are gone"
[ -d /var/lib/kaylee-finance ] || fail "the bank data went with the package"

printf '\nAll passed.\n'
