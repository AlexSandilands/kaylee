#!/usr/bin/env bash
# Runs .github/scripts/pacman-repo.sh through a few releases, as the release workflow does, and checks what the repo
# serves after each. Then it installs from it, updates, and goes back a version. It uses stand-in packages and a
# throwaway key. It changes the system's pacman setup, so it is for a throwaway container, as root, from the repo root:
#
#   docker run --rm -v "$PWD":/src:ro -w /src archlinux:base-devel .github/scripts/pacman-repo-test.sh
set -euo pipefail

# shellcheck source=test-lib.sh
source "$(dirname "$0")/test-lib.sh"
served=$work/served
mkdir "$served"

# release <version> [package]: what the publish job does with the `pacman` release. $served stands in for that one.
release() {
  package=${2:-$(built "$1")}
  rm -rf current
  cp -a "$served" current
  .github/scripts/pacman-repo.sh "$package" current out &> log || fail "$(cat log)"
  if [ -e out/kaylee.db ]; then
    rm -rf "$served"
    cp -a out "$served"
  fi
}

expect_served() {
  local want
  want=$(printf '%s\n' "kaylee-$1-1-x86_64.pkg.tar.zst"{,.sig} kaylee.db{,.sig} kaylee.files{,.sig} install-arch.sh | sort)
  [ "$(find "$served" -mindepth 1 -printf '%f\n' | sort)" = "$want" ] || fail "the repo serves: $(ls "$served")"
  [ -z "$(find "$served" -type l)" ] || fail "the repo has links, which a release cannot hold"
  [ "$(tar -tf "$served/kaylee.db" | grep -c /desc)" = 1 ] || fail "the database lists $(tar -tf "$served/kaylee.db")"
}

step "The first release starts the repo"
release 0.9.0
expect_served 0.9.0
old=$package

step "The next one replaces it, also when the number is only larger as a number"
release 0.10.0
expect_served 0.10.0

step "Building a release again changes nothing in the repo"
cp -a "$served" before
for version in 0.9.0 0.10.0; do
  release "$version"
  diff -r before "$served" || fail "a rebuild of $version changed the repo"
done

step "A package that is signed already keeps its signature, and a wrong one is refused"
before=$(sha256sum "$old.sig")
release 0.9.0 "$old"
[ "$(sha256sum "$old.sig")" = "$before" ] || fail "it was signed again"
wrong=$(built 0.11.0)
cp "$old.sig" "$wrong.sig"
if .github/scripts/pacman-repo.sh "$wrong" current out &> log; then fail "a wrong signature was accepted"; fi

step "A key that the installer does not pin is refused, before anything is signed"
other=$(built 0.12.0)
if PACMAN_GPG_PRIVATE_KEY=$(new_key other) .github/scripts/pacman-repo.sh "$other" current out &> log; then
  fail "another key was accepted"
fi
grep -Fq "Nothing was signed" log || fail "$(cat log)"
[ ! -e "$other.sig" ] || fail "it was signed"

step "pacman installs from it, updates, and goes back to a release's own package"
pacman-key --init &> /dev/null
pacman-key --add public.asc &> /dev/null
pacman-key --lsign-key "$fingerprint" &> /dev/null
printf '\n[kaylee]\nSigLevel = Required DatabaseRequired\nServer = file://%s\n' "$served" >> /etc/pacman.conf
chmod -R a+rX "$work" # pacman downloads as a user of its own
pacman -Sy --noconfirm kaylee > /dev/null
[ "$(pacman -Q kaylee)" = "kaylee 0.10.0-1" ] || fail "$(pacman -Q kaylee)"
release 1.0.0
expect_served 1.0.0
chmod -R a+rX "$work"
pacman -Syu --noconfirm > /dev/null
[ "$(pacman -Q kaylee)" = "kaylee 1.0.0-1" ] || fail "$(pacman -Q kaylee)"
pacman -U --noconfirm "file://$old" > /dev/null
[ "$(pacman -Q kaylee)" = "kaylee 0.9.0-1" ] || fail "$(pacman -Q kaylee)"

step "pacman refuses a package that was changed after signing"
echo changed >> "$served/kaylee-1.0.0-1-x86_64.pkg.tar.zst"
rm -f /var/cache/pacman/pkg/kaylee-*
if pacman -Syu --noconfirm &> log; then fail "the changed package was installed"; fi

printf '\nAll passed.\n'
