# shellcheck shell=bash
# Shared by the tests that need a signed pacman repo, in a throwaway Arch container, as root, from the repo root.
# Goes to a copy of the repo in $work, in which the installer pins a throwaway key: its public half is
# $work/public.asc, its fingerprint is $fingerprint, and the secret half is in PACMAN_GPG_PRIVATE_KEY.

fail() { echo "FAIL: $*" >&2; exit 1; }
step() { printf '\n== %s\n' "$*"; }

work=$(mktemp -d)
chmod 755 "$work" # for the user that builds, and the one that pacman downloads as
id builder &> /dev/null || useradd --create-home builder

# new_key <name>: makes a key, and prints the secret half.
keys=$(mktemp -d)
new_key() {
  GNUPGHOME=$keys gpg --batch --quiet --passphrase '' --quick-generate-key "$1" ed25519 sign never 2> /dev/null
  GNUPGHOME=$keys gpg --batch --armor --export-secret-keys "$1" 2> /dev/null
}

cp -a .github packaging "$work/"
cd "$work" || exit 1

# use_key <name>: makes a key, and signs with it from here on. The installer in $work pins it.
use_key() {
  PACMAN_GPG_PRIVATE_KEY=$(new_key "$1")
  export PACMAN_GPG_PRIVATE_KEY
  GNUPGHOME=$keys gpg --batch --armor --export "$1" > public.asc
  fingerprint=$(GNUPGHOME=$keys gpg --batch --with-colons --list-keys "$1" | awk -F: '$1 == "fpr" { print $10; exit }')
  sed -i "s/^key_fingerprint=.*/key_fingerprint=$fingerprint/" packaging/install-arch.sh
}
use_key kaylee-test

# built <version>: a stand-in for the package that the build job makes. Prints its path.
built() {
  local dir=$work/built/$1-$RANDOM
  mkdir -p "$dir"
  cat > "$dir/PKGBUILD" << EOF
pkgname=kaylee
pkgver=$1
pkgrel=1
arch=(x86_64)
package() { mkdir -p "\$pkgdir/usr/lib/kaylee"; echo "$1 $RANDOM" > "\$pkgdir/usr/lib/kaylee/version"; }
EOF
  chown -R builder "$dir"
  su builder -c "cd '$dir' && PKGEXT=.pkg.tar.zst makepkg --nodeps" &> "$dir/log" || fail "$(cat "$dir/log")"
  echo "$dir/kaylee-$1-1-x86_64.pkg.tar.zst"
}
