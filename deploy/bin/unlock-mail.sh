#!/usr/bin/env bash
# Unlock the keyring of Proton Mail Bridge, then start it. Run this after each reboot; see
# /usr/share/doc/kaylee/docs/mail.md. The app must never start with a locked keyring, because after a few tries it
# throws away the accounts stored in it.
set -euo pipefail

# shellcheck source=common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

unlock_mail_keyring
systemctl --user start protonmail-bridge
echo "Waiting for Proton's mail app to answer..."
mail_comes_up || fail \
    "Proton's mail app does not answer on port $MAIL_PORT; its unit is $(systemctl --user is-active protonmail-bridge || true)." \
    "To see why: journalctl --user -u protonmail-bridge"
echo "Proton's mail app is running and answering."
