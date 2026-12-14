#!/usr/bin/env bash
# Unlock the keyring of Proton Mail Bridge, then start it. Run this after each reboot; see
# /usr/share/doc/kaylee/kaylee-mcp.md. The app must never start with a locked keyring, because after a few tries it
# throws away the accounts stored in it.
set -euo pipefail

keyring="$HOME/.local/share/kaylee-mail"

# Asks for the passphrase. gpg-agent then remembers it until the next reboot.
GNUPGHOME="$keyring/gnupg" gpg --quiet --yes --pinentry-mode=loopback \
  --output /dev/null --decrypt "$keyring/unlocked.gpg"

systemctl --user start protonmail-bridge
echo "Proton's mail app: $(systemctl --user is-active protonmail-bridge)"
