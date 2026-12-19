#!/usr/bin/env bash
# install-files.sh <destination> <version> <server binary> <finance binary> — every file of the package, below
# <destination>.
# The PKGBUILD uses it, and so do the tests of the scripts.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
destination="${1:?usage: install-files.sh <destination> <version> <server binary> <finance binary>}"
version="${2:?the version is missing}"
server="${3:?the server binary is missing}"
finance="${4:?the finance binary is missing}"

put() { install -D -m "$1" "$root/$2" "$destination/$3"; }

put 755 mcp/kaylee/kaylee usr/bin/kaylee
install -D -m 755 "$server" "$destination/usr/lib/kaylee/kaylee-server"
install -D -m 755 "$finance" "$destination/usr/lib/kaylee/kaylee-finance"
for script in "$root"/deploy/bin/*.sh; do
    put 755 "deploy/bin/${script##*/}" "usr/lib/kaylee/${script##*/}"
done
chmod 644 "$destination/usr/lib/kaylee/common.sh"
printf '%s\n' "$version" | install -m 644 /dev/stdin "$destination/usr/lib/kaylee/version"

put 644 "deploy/systemd/claude-rc@.service" "usr/lib/systemd/user/claude-rc@.service"
put 644 deploy/systemd/kaylee-mcp.service usr/lib/systemd/user/kaylee-mcp.service
# Kaylee Finance runs as a system user of its own, which pacman's systemd hooks make from these. Nothing is
# enabled: `kaylee setup finance` asks first.
for unit in "$root"/deploy/systemd/kaylee-finance-*; do
    put 644 "deploy/systemd/${unit##*/}" "usr/lib/systemd/system/${unit##*/}"
done
put 644 deploy/finance/sysusers.conf usr/lib/sysusers.d/kaylee-finance.conf
put 644 deploy/finance/tmpfiles.conf usr/lib/tmpfiles.d/kaylee-finance.conf

# Examples that `kaylee setup` copies to the user's own folders.
put 644 deploy/share/rc.env usr/share/kaylee/rc.env
put 644 mcp/kaylee/example.env usr/share/kaylee/kaylee.env
put 644 finance/example.toml usr/share/kaylee/finance.toml
put 644 deploy/share/work-folder/AGENTS.md usr/share/kaylee/work-folder/AGENTS.md
put 644 deploy/share/work-folder/CLAUDE.md usr/share/kaylee/work-folder/CLAUDE.md
# An example too. In /usr/lib/systemd/user it would change the keyring of any Proton Mail Bridge here.
put 644 deploy/systemd/protonmail-bridge.service.d/10-only-when-unlocked.conf usr/share/kaylee/protonmail-bridge.conf

put 644 README.md usr/share/doc/kaylee/README.md
for page in "$root"/docs/*.md; do
    put 644 "docs/${page##*/}" "usr/share/doc/kaylee/docs/${page##*/}"
done
put 644 LICENSE usr/share/licenses/kaylee/LICENSE
