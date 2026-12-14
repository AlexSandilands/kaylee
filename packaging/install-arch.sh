#!/usr/bin/env bash
# Adds Kaylee's signed pacman repo on Arch Linux, and installs the package:
#
#   curl -fsSLO https://github.com/AlexSandilands/kaylee/releases/download/pacman/install-arch.sh
#   sudo bash install-arch.sh
#
# It trusts the repo's signing key (only if its fingerprint is the one below), adds the repo as
# /etc/pacman.d/kaylee.conf with one Include line in /etc/pacman.conf, and runs `pacman -Syu kaylee`. Updates then
# come with a normal `pacman -Syu`. Running it again changes nothing. Next, as yourself: kaylee setup
# docs/releases.md has the rest.
set -euo pipefail

repo=kaylee
github=https://github.com/AlexSandilands/kaylee
key_url=https://raw.githubusercontent.com/AlexSandilands/kaylee/main/packaging/pacman-signing-key.asc
# Empty until the key exists: docs/releases.md, "Once, before the first release".
key_fingerprint=67D0A0DB732D72E53FEFE25B7563F77C8F9D118F

server=$github/releases/download/pacman
pacman_conf=/etc/pacman.conf
repo_conf=/etc/pacman.d/$repo.conf
include="Include = $repo_conf"

die() {
  printf 'install-arch.sh: %s\n' "$@" >&2
  exit 1
}

[ $# -eq 0 ] || die "this script takes no arguments"
[ "$(id -u)" -eq 0 ] || die "run it as root: sudo bash install-arch.sh"
[ -n "$key_fingerprint" ] || die "this copy names no signing key yet, so it cannot install anything"
for tool in pacman pacman-key pacman-conf curl gpg; do
  command -v "$tool" > /dev/null || die "$tool is needed and wasn't found (is this Arch Linux?)"
done
[ -f "$pacman_conf" ] || die "$pacman_conf doesn't exist"

umask 022
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# --- The repo config, checked before anything is changed ---------------------------------------------------------

printf '[%s]\nSigLevel = Required DatabaseRequired\nServer = %s\n' "$repo" "$server" > "$tmp/repo.conf"

switch_over=(
  "To switch to this script's setup, remove that [$repo] section (the header and its lines), then run this again."
  "To keep your own setup, there's nothing more for this script to do: install or update with \`pacman -Syu $repo\`."
)
# A section of the same name would be merged with ours, taking its SigLevel and servers.
if grep -Eq "^[[:space:]]*\[$repo\][[:space:]]*$" "$pacman_conf"; then
  die "$pacman_conf already has a [$repo] section." "${switch_over[@]}"
fi
included=false
if grep -Eq "^[[:space:]]*Include[[:space:]]*=[[:space:]]*${repo_conf}[[:space:]]*$" "$pacman_conf"; then
  included=true
elif grep -Fxq "$repo" <<< "$(pacman-conf --repo-list)"; then
  # Not in pacman.conf itself and not from our file, so a file it includes defines it.
  die "a file included from $pacman_conf already defines a [$repo] repo." "${switch_over[@]}"
fi
if [ -e "$repo_conf" ] && ! cmp -s "$tmp/repo.conf" "$repo_conf"; then
  die "$repo_conf exists and isn't what this script writes, so it was left alone." \
    "Move it away and run this again, or keep it and install with: pacman -Syu $repo"
fi

# --- The signing key ---------------------------------------------------------------------------------------------

echo "Downloading the repo's signing key..."
curl -fsSL --proto '=https' --tlsv1.2 -o "$tmp/key.asc" "$key_url" || die "couldn't download $key_url"

# Read in a throwaway keyring, so nothing is trusted before the fingerprint has been checked. Every primary key in
# the file is listed: pacman-key --add would import them all, so a second key is refused too. A file gpg can't
# read is refused below as well, as no key.
mkdir -m 700 "$tmp/gnupg"
found=$(GNUPGHOME="$tmp/gnupg" gpg --batch --show-keys --with-colons "$tmp/key.asc" |
  awk -F: '$1 == "pub" { primary = 1 } $1 == "fpr" && primary { print $10; primary = 0 }') || found=
if [ "$found" != "$key_fingerprint" ]; then
  die "the downloaded signing key isn't the expected one, so nothing was changed." \
    "expected: $key_fingerprint" \
    "found:    ${found:-no key}"
fi

echo "Trusting key $key_fingerprint..."
# Does nothing to a keyring that already exists.
pacman-key --init
pacman-key --add "$tmp/key.asc"
pacman-key --lsign-key "$key_fingerprint"

# --- The repo ----------------------------------------------------------------------------------------------------

install -Dm644 "$tmp/repo.conf" "$repo_conf"
if ! $included; then
  # The blank line also ends a last line that has no newline.
  printf '\n%s\n' "$include" >> "$pacman_conf"
  echo "Added the [$repo] repo: $repo_conf, included from $pacman_conf."
fi

# A full upgrade, not `-Sy kaylee`: installing against a refreshed database without upgrading the rest is a partial
# upgrade, which Arch doesn't support. --needed: a second run doesn't reinstall the package.
pacman -Syu --needed "$repo"

echo
echo "Installed. Next, as yourself and not as root: kaylee setup rc   (and kaylee setup mcp, kaylee setup mail)"
