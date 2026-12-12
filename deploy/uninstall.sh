#!/usr/bin/env bash
# uninstall.sh [instance] — stop and disable the instance; remove the unit link
# when no other claude-rc@ instance is still enabled. Never touches other tmux sessions.
set -euo pipefail

INSTANCE="${1:-kaylee}"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
UNIT="claude-rc@$INSTANCE.service"

systemctl --user disable --now "$UNIT" 2>/dev/null || true
echo "stopped and disabled $UNIT"

others="$(find "$UNIT_DIR" -path '*.wants/claude-rc@*.service' 2>/dev/null || true)"
if [[ -z "$others" ]]; then
    rm -f "$UNIT_DIR/claude-rc@.service"
    echo "removed $UNIT_DIR/claude-rc@.service"
else
    echo "kept unit link; other instances still enabled:"
    sed 's|.*/||; s|^|    |' <<<"$others"
fi
systemctl --user daemon-reload
systemctl --user reset-failed "$UNIT" 2>/dev/null || true
