#!/usr/bin/env bash
# in-container.sh — build the package in a clean Arch container, as CI does, and test it there:
#
#   docker run --rm -v "$PWD":/src:ro -v <out folder>:/out -w /src archlinux:base-devel packaging/in-container.sh 0.0.0
#
# With --build-only before the version it leaves out the tests. The package ends up in /out.
set -euo pipefail

test=true
if [[ "${1:-}" == --build-only ]]; then test=false; shift; fi
version="${1:?the version is missing}"

pacman -Syu --noconfirm --needed rustup git >/dev/null
id builder &>/dev/null || useradd --create-home builder
work="$(mktemp -d)"
# A copy, as the folder may be read-only or belong to somebody else.
tar -C . --exclude=./mcp/kaylee/target --exclude=./.dev -cf - . | tar -C "$work" -xf -
chown -R builder "$work"
su builder -c "cd '$work' && rustup toolchain install \$(sed -n 's/^channel = \"\(.*\)\"/\1/p' mcp/kaylee/rust-toolchain.toml) --profile minimal && packaging/build-package.sh '$version' '$work/out'"
mkdir -p /out
install -m 644 "$work/out/kaylee-$version-1-x86_64.pkg.tar.zst" /out/
if $test; then packaging/test-package.sh "/out/kaylee-$version-1-x86_64.pkg.tar.zst"; fi
