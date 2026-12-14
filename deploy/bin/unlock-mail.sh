#!/usr/bin/env bash
# Unlock the keyring of Proton Mail Bridge, then start it. Run this after each reboot; see
# /usr/share/doc/kaylee/kaylee-mcp.md. The app must never start with a locked keyring, because after a few tries it
# throws away the accounts stored in it.
set -euo pipefail

# shellcheck source=common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

unlock_mail_keyring
systemctl --user start protonmail-bridge
echo "Proton's mail app: $(systemctl --user is-active protonmail-bridge)"
