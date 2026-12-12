#!/usr/bin/env bash
# uninstall.sh [instance] — stop and disable the instance; remove the unit link (and
# install.sh's drop-in) when no other claude-rc@ instance is still enabled or running.
# Never touches other tmux sessions and never runs sudo.
set -euo pipefail

INSTANCE="${1:-kaylee}"
if [[ ! "$INSTANCE" =~ ^[A-Za-z0-9._-]+$ ]]; then
    printf 'uninstall: invalid instance name %q (allowed: A-Z a-z 0-9 . _ -)\n' "$INSTANCE" >&2
    exit 2
fi
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
DROPIN_DIR="$UNIT_DIR/claude-rc@.service.d"
DROPIN="$DROPIN_DIR/10-kaylee-repo.conf"
UNIT="claude-rc@$INSTANCE.service"
status=0

if ! out="$(systemctl --user disable --now "$UNIT" 2>&1)"; then
    printf 'uninstall: systemctl --user disable --now %s failed:\n%s\n' "$UNIT" "$out" >&2
fi

# Report what is actually true now, not what we asked for.
active="$(systemctl --user is-active "$UNIT" 2>/dev/null || true)"
enabled="$(systemctl --user is-enabled "$UNIT" 2>/dev/null || true)"
case "$active" in
    active | activating | reloading | deactivating)
        echo "uninstall: $UNIT is still $active" >&2
        status=1
        ;;
    *) echo "$UNIT is stopped (${active:-not loaded})" ;;
esac
case "$enabled" in
    enabled | enabled-runtime | static | alias | indirect)
        echo "uninstall: $UNIT is still $enabled" >&2
        status=1
        ;;
    *) echo "$UNIT is disabled (${enabled:-not installed})" ;;
esac

if ((status)); then
    echo "uninstall: leaving the unit files in place; fix the above and re-run." >&2
    exit "$status"
fi

# `systemctl enable` on a linked template can also leave an instance link next to it.
if [[ -L "$UNIT_DIR/$UNIT" ]]; then
    rm -f "${UNIT_DIR:?}/${UNIT:?}"
    echo "removed $UNIT_DIR/$UNIT"
elif [[ -e "$UNIT_DIR/$UNIT" ]]; then
    echo "note: $UNIT_DIR/$UNIT is a regular file, not ours; left in place"
fi

# Keep the template while any other instance is enabled or running (an instance can
# be started without being enabled, so check both).
others_enabled="$(find "$UNIT_DIR" -path '*.wants/claude-rc@*.service' ! -name "$UNIT" 2>/dev/null \
    | sed 's|.*/||' | sort -u || true)"
others_running="$(systemctl --user list-units 'claude-rc@*.service' --no-legend --plain \
    --state=active,activating,reloading,deactivating 2>/dev/null \
    | awk -v me="$UNIT" '$1 != me { print $1 }' || true)"
if [[ -z "$others_enabled" && -z "$others_running" ]]; then
    rm -f "${UNIT_DIR:?}/claude-rc@.service"
    echo "removed $UNIT_DIR/claude-rc@.service"
    if [[ -e "$DROPIN" ]]; then
        rm -f "${DROPIN:?}"
        rmdir "$DROPIN_DIR" 2>/dev/null || true
        echo "removed $DROPIN"
    fi
else
    echo "kept unit link; other instances still in use:"
    [[ -n "$others_enabled" ]] && sed 's|^|    enabled: |' <<<"$others_enabled"
    [[ -n "$others_running" ]] && sed 's|^|    running: |' <<<"$others_running"
fi
systemctl --user daemon-reload
systemctl --user reset-failed "$UNIT" 2>/dev/null || true
