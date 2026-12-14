#!/usr/bin/env bash
# pacman-repo.sh <package> <current> <out> — sign a package, and the pacman repo's database that lists it.
#
# Runs in an archlinux:base-devel container, from the repo root (the publish job of the release workflow), with the
# signing key in PACMAN_GPG_PRIVATE_KEY. <package> is a built kaylee-X.Y.Z-1-x86_64.pkg.tar.zst. If its .sig is
# beside it, it was signed by an earlier run, and that signature is checked and kept. <current> holds what the repo
# serves now (its kaylee.db, from the `pacman` release), and may be empty.
#
# Signs <package> in its own folder. Then <out> gets exactly the files that the `pacman` release serves, or stays
# empty when the repo already has this version or a newer one: a release that is built again must not take the repo
# back, or change a package under the same version. docs/releases.md has the rest.
set -euo pipefail

repo=kaylee
package=$(realpath "$1")
current=$(realpath "$2")
out=$(realpath -m "$3")
installer=$(realpath packaging/install-arch.sh)

GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
gpg --batch --quiet --import <<< "$PACMAN_GPG_PRIVATE_KEY"
# Nothing that runs from here on needs it.
unset PACMAN_GPG_PRIVATE_KEY
key=$(gpg --batch --with-colons --list-secret-keys | awk -F: '$1 == "fpr" { print $10; exit }')

# Machines only trust the key that the installer pins. With any other, every install and update would fail.
pinned=$(sed -n 's/^key_fingerprint=//p' "$installer")
if [ "$key" != "$pinned" ]; then
  echo "The signing key is $key, but packaging/install-arch.sh expects ${pinned:-none yet}. Nothing was signed." >&2
  exit 1
fi

# info <name>: a line of the package's own description.
info() { tar -xOf "$package" .PKGINFO | sed -n "s/^$1 = //p"; }
[ "$(info pkgname)" = "$repo" ] || { echo "$package is not the $repo package." >&2; exit 1; }
version=$(info pkgver)

if [ ! -e "$package.sig" ]; then
  gpg --batch --local-user "$key" --detach-sign "$package"
fi
gpg --batch --verify "$package.sig" "$package"

rm -rf "$out"
mkdir -p "$out"
have=
if [ -e "$current/$repo.db" ]; then
  have=$(tar -xOf "$current/$repo.db" --wildcards '*/desc' | awk '/^%VERSION%$/ { getline; print; exit }')
fi
if [ -n "$have" ] && [ "$(vercmp "$version" "$have")" -le 0 ]; then
  echo "The repo already has $have, so it stays as it is."
  exit 0
fi

cp "$package" "$package.sig" "$out/"
install -m 644 "$installer" "$out/install-arch.sh"
cd "$out"
repo-add --sign --key "$key" "$repo.db.tar.zst" ./*.pkg.tar.zst

# repo-add leaves `kaylee.db` and `kaylee.files` (and their .sig) as links to the archives. pacman fetches those
# names, and a release cannot hold links, so the archives take the names instead.
for name in db files; do
  for sig in "" .sig; do
    rm "$repo.$name$sig"
    mv "$repo.$name.tar.zst$sig" "$repo.$name$sig"
  done
  gpg --batch --verify "$repo.$name.sig" "$repo.$name"
done
ls -l
