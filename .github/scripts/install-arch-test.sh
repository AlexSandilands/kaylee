#!/usr/bin/env bash
# Runs packaging/install-arch.sh: the ways it refuses, an install, and a second run. It changes the system's pacman
# setup, so it is for a throwaway container, as root, from the repo root:
#
#   docker run --rm -v "$PWD":/src:ro -w /src archlinux:base-devel .github/scripts/install-arch-test.sh
#
# By default it installs a stand-in package from a repo in the container, signed with a throwaway key. With --live it
# runs the script as it is, against the published repo: after a release, that shows that people can install it.
set -euo pipefail

live=false
if [ "${1:-}" = --live ]; then live=true; fi
original=$PWD/packaging/install-arch.sh
committed_key=$PWD/packaging/pacman-signing-key.asc
# shellcheck source=test-lib.sh
source "$(dirname "$0")/test-lib.sh"

repo=kaylee
conf=/etc/pacman.d/$repo.conf
cp /etc/pacman.conf "$work/pacman.conf"
pinned=$(sed -n 's/^key_fingerprint=//p' "$original")

# refuses <text the error must contain> <command...>
refuses() {
  local want=$1 out
  shift
  if out=$("$@" 2>&1 < /dev/null); then fail "expected a refusal, but it succeeded: $out"; fi
  echo "$out"
  grep -Fq -- "$want" <<< "$out" || fail "the refusal doesn't say: $want"
}

# What a refusal must leave behind: the pacman.conf it found, and no trusted key.
untouched() {
  cmp -s "$1" /etc/pacman.conf || fail "/etc/pacman.conf was changed"
  ! pacman-key --list-keys "$fingerprint" &> /dev/null || fail "the key was added to pacman's keyring"
}

step "The pinned fingerprint is the committed key's"
if [ -n "$pinned" ] || [ -e "$committed_key" ]; then
  committed=$(GNUPGHOME=$(mktemp -d) gpg --batch --show-keys --with-colons "$committed_key" |
    awk -F: '$1 == "fpr" { print $10; exit }')
  [ "$committed" = "$pinned" ] || fail "the script pins ${pinned:-no key}, the key file is $committed"
else
  echo "There is no key yet, so the script has to refuse:"
  refuses "names no signing key yet" bash "$original"
fi

if $live; then
  script=$original
  fingerprint=$pinned
else
  # The same script with a repo in this container. Only the download of the key needs a stand-in for curl, as the
  # script insists on https for it.
  mkdir current
  first=$(built 1.0.0)
  .github/scripts/pacman-repo.sh "$first" current served &> log || fail "$(cat log)"
  script=$work/packaging/install-arch.sh
  sed -i "s|^server=.*|server=file://$work/served|" "$script"
  mkdir bin
  cat > bin/curl << EOF
#!/bin/bash
[[ "\$*" == *"--proto =https "*" https://raw.githubusercontent.com/"*"/packaging/pacman-signing-key.asc" ]] || exit 9
while [ "\$1" != -o ]; do shift; done
cp "$work/public.asc" "\$2"
EOF
  chmod +x bin/curl
  export PATH="$work/bin:$PATH"
fi

step "Refuses arguments"
refuses "takes no arguments" bash "$script" --yes

step "Refuses to run without root"
refuses "run it as root" runuser -u nobody -- bash "$script"

step "Refuses a key with another fingerprint"
sed 's/^key_fingerprint=.*/key_fingerprint=0000000000000000000000000000000000000000/' "$script" > "$work/wrong-key.sh"
refuses "isn't the expected one" bash "$work/wrong-key.sh"
untouched "$work/pacman.conf"
[ ! -e "$conf" ] || fail "$conf was written"

step "Refuses when pacman.conf already has the section"
printf '\n[%s]\nServer = https://example.invalid/repo\n' "$repo" >> /etc/pacman.conf
cp /etc/pacman.conf "$work/inline.conf"
refuses "already has a [$repo] section" bash "$script"
untouched "$work/inline.conf"
[ ! -e "$conf" ] || fail "$conf was written"
cp "$work/pacman.conf" /etc/pacman.conf

step "Refuses when an included file defines the repo"
printf '[%s]\nServer = https://example.invalid/repo\n' "$repo" > /etc/pacman.d/elsewhere.conf
printf '\nInclude = /etc/pacman.d/elsewhere.conf\n' >> /etc/pacman.conf
cp /etc/pacman.conf "$work/included.conf"
refuses "already defines a [$repo] repo" bash "$script"
untouched "$work/included.conf"
rm /etc/pacman.d/elsewhere.conf
cp "$work/pacman.conf" /etc/pacman.conf

step "Refuses to overwrite a different repo file"
printf '[%s]\nSigLevel = Never\nServer = https://example.invalid/repo\n' "$repo" > "$conf"
cp "$conf" "$work/other-repo.conf"
refuses "isn't what this script writes" bash "$script"
untouched "$work/pacman.conf"
cmp -s "$work/other-repo.conf" "$conf" || fail "$conf was overwritten"
rm "$conf"

step "Installs"
# Empty lines take the default at each of pacman's questions.
bash "$script" < <(yes '')
pacman -Q "$repo"
LC_ALL=C pacman -Si "$repo" | grep -E "^Repository +: $repo$" > /dev/null || fail "$repo doesn't come from the [$repo] repo"
grep -Fxq "SigLevel = Required DatabaseRequired" "$conf" || fail "$conf doesn't require signatures"
[ "$(stat -c %a "$conf")" = 644 ] || fail "$conf isn't mode 644"

step "A second run changes nothing"
cp /etc/pacman.conf "$work/installed.conf"
bash "$script" < <(yes '')
cmp -s "$work/installed.conf" /etc/pacman.conf || fail "the second run changed /etc/pacman.conf"
[ "$(grep -c "^Include = $conf$" /etc/pacman.conf)" = 1 ] || fail "expected one Include line for $conf"

if $live; then
  step "The published package is complete"
  pacman -Qi "$repo"
  runuser -u nobody -- kaylee version
else
  step "A new key, in the order of docs/releases.md: a new version, the installer again, and then the old key can go"
  old_fingerprint=$fingerprint
  cp "$script" "$work/old-install-arch.sh"
  use_key kaylee-new
  refuses "isn't the expected one" bash "$work/old-install-arch.sh"
  rm -r current
  cp -R served current
  .github/scripts/pacman-repo.sh "$(built 1.1.0)" current served &> log || fail "$(cat log)"
  bash "$script" < <(yes '')
  [ "$(pacman -Q "$repo")" = "$repo 1.1.0-1" ] || fail "still $(pacman -Q "$repo")"
  pacman-key --delete "$old_fingerprint"
  pacman -Syyu --noconfirm
  if pacman -U --noconfirm "file://$first" &> log; then fail "a package with the old key was accepted"; fi
  grep -i "signature\|key" log || fail "refused for another reason: $(cat log)"
fi

printf '\nAll passed.\n'
