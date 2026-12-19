#!/usr/bin/env bash
# build-package.sh <version> <out folder> — build the Arch package from this checkout, as it is now.
#
# Needs an Arch machine or container with base-devel and Rust (the version in mcp/kaylee/rust-toolchain.toml; rustup
# gets it by itself). Not as root: makepkg refuses that. It neither signs nor installs anything.
# With KAYLEE_SERVER and KAYLEE_FINANCE, the full paths of both compiled programs, it packages those and compiles
# nothing.
set -euo pipefail

version="${1:?usage: build-package.sh <version> <out folder>}"
mkdir -p "${2:?the out folder is missing}"
out="$(cd "$2" && pwd)"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
[[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || {
    echo "build-package: the version is three numbers, like 1.2.3, not '$version'" >&2
    exit 2
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
sed "s/^pkgver=.*/pkgver=$version/" "$root/packaging/PKGBUILD" >"$work/PKGBUILD"
tar -C "$root" --exclude-vcs --exclude=./.dev --exclude=./mcp/kaylee/target --exclude=./finance/target --exclude='*.pkg.tar.zst*' \
    --transform "s|^\.|kaylee-$version|" -czf "$work/kaylee-$version.tar.gz" .
cd "$work"
PKGDEST="$out" PKGEXT=.pkg.tar.zst makepkg --nodeps --noconfirm
ls -l "$out/kaylee-$version-1-x86_64.pkg.tar.zst"
