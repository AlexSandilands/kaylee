#!/usr/bin/env bash
# install.sh [instance] — link claude-rc@.service into the user unit dir, reload, enable the instance.
# Does NOT start the service and never runs sudo.
#
# The unit expects the repo at ~/Projects/kaylee. When this checkout lives elsewhere,
# a drop-in (claude-rc@.service.d/10-kaylee-repo.conf) points the unit at it; re-run
# install.sh after moving the repo.
set -euo pipefail

INSTANCE="${1:-kaylee}"
if [[ ! "$INSTANCE" =~ ^[A-Za-z0-9._-]+$ ]]; then
    printf 'install: invalid instance name %q (allowed: A-Z a-z 0-9 . _ -)\n' "$INSTANCE" >&2
    exit 2
fi
MIN_CLAUDE="2.1.302"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEFAULT_REPO="$HOME/Projects/kaylee"   # must match KAYLEE_REPO in the unit
UNIT_SRC="$REPO/deploy/systemd/claude-rc@.service"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
DROPIN_DIR="$UNIT_DIR/claude-rc@.service.d"
DROPIN="$DROPIN_DIR/10-kaylee-repo.conf"
UNIT="claude-rc@$INSTANCE.service"
CLAUDE="$HOME/.local/bin/claude"   # must match PATH in the unit
ME="${USER:-$(id -un)}"

fail() { printf 'install: %s\n' "$*" >&2; exit 1; }

# --- prerequisites ---------------------------------------------------------
[[ -r "$REPO/deploy/rc/$INSTANCE.env" ]] \
    || fail "no instance config deploy/rc/$INSTANCE.env"
for s in rc-run.sh rc-reap.sh rc-panelog.sh; do
    [[ -x "$REPO/deploy/bin/$s" ]] || fail "deploy/bin/$s is missing or not executable"
done
unsafe_re='["\\$`]|'$'\n'
if [[ "$REPO" != "$DEFAULT_REPO" && "$REPO" =~ $unsafe_re ]]; then
    fail "cannot install from $REPO: a systemd drop-in cannot safely carry a path containing a double quote, backslash, dollar sign, backtick or newline. Move the repo, e.g. to $DEFAULT_REPO."
fi

command -v tmux >/dev/null 2>&1 \
    || fail "tmux is not installed. Install it (e.g. 'sudo pacman -S tmux') and re-run."
[[ -x /usr/bin/tmux ]] || fail "the unit expects tmux at /usr/bin/tmux, found $(command -v tmux)"

if ! command -v claude >/dev/null 2>&1 && [[ ! -x "$CLAUDE" ]]; then
    fail "Claude Code not found (looked on PATH and at $CLAUDE). Install it: https://code.claude.com/docs"
fi
[[ -x "$CLAUDE" ]] || fail "claude is on PATH at $(command -v claude), but the unit expects $CLAUDE; edit PATH in the unit"

ver="$("$CLAUDE" --version 2>/dev/null | grep -Eo '[0-9]+\.[0-9]+\.[0-9]+' | head -1 || true)"
[[ -n "$ver" ]] || fail "could not read Claude Code version from '$CLAUDE --version'"
if [[ "$(printf '%s\n%s\n' "$MIN_CLAUDE" "$ver" | sort -V | head -1)" != "$MIN_CLAUDE" ]]; then
    fail "Claude Code $ver is too old; need $MIN_CLAUDE or later. Run 'claude update'."
fi

auth="$("$CLAUDE" auth status 2>/dev/null || true)"
if ! grep -Eq '"loggedIn"[[:space:]]*:[[:space:]]*true' <<<"$auth" \
   || ! grep -Eq '"authMethod"[[:space:]]*:[[:space:]]*"claude\.ai"' <<<"$auth"; then
    fail "Claude Code is not signed in with a claude.ai account. Run 'claude', then /login, and re-run."
fi

echo "ok: tmux $(tmux -V | cut -d' ' -f2), Claude Code $ver, signed in with claude.ai"

# --- install ---------------------------------------------------------------
mkdir -p "$UNIT_DIR"
ln -sfn "$UNIT_SRC" "$UNIT_DIR/claude-rc@.service"
echo "linked $UNIT_DIR/claude-rc@.service -> $UNIT_SRC"

if [[ "$REPO" != "$DEFAULT_REPO" ]]; then
    mkdir -p "$DROPIN_DIR"
    {
        echo "# Written by $REPO/deploy/install.sh: this checkout is not at $DEFAULT_REPO."
        echo "[Service]"
        printf 'Environment="KAYLEE_REPO=%s"\n' "${REPO//%/%%}"
    } >"$DROPIN"
    echo "wrote $DROPIN (KAYLEE_REPO=$REPO)"
elif [[ -e "$DROPIN" ]]; then
    rm -f "${DROPIN:?}"
    rmdir "$DROPIN_DIR" 2>/dev/null || true
    echo "removed stale $DROPIN"
fi

systemctl --user daemon-reload
systemctl --user enable "$UNIT"
echo "enabled $UNIT (not started)"

# --- lingering (so it runs without a login session / after reboot) ---------
if [[ "$(loginctl show-user "$ME" -p Linger --value 2>/dev/null || echo no)" != "yes" ]]; then
    echo
    echo "Lingering is OFF for $ME, so the service stops when you log out and won't start at boot."
    echo "Run this yourself:"
    echo "    sudo loginctl enable-linger $ME"
fi

echo
echo "Next: systemctl --user start $UNIT && $REPO/deploy/check.sh $INSTANCE"
echo "The first start in a folder stops at a one-time workspace trust prompt (check.sh reports it)."
echo "Answer it with: tmux -L kaylee attach -t =claude-rc-$INSTANCE   (type y, Enter; detach with C-b d)"
