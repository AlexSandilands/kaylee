#!/usr/bin/env bash
# in-container.sh — build the package in a clean Arch container, as CI does, and test it there:
#
#   docker run --rm -v "$PWD":/src:ro -v <out folder>:/out -w /src archlinux:base-devel packaging/in-container.sh 0.0.0
#
# With --build-only before the version it leaves out the tests. The package ends up in /out.
#
# Compiling runs code of every dependency (build scripts, macros), which could change any file that it can write. One
# file of the package runs as root on the machines that install it. So one user compiles, and another one, who runs
# none of that, makes the package from a copy of its own. It takes only the two programs from the first.
set -euo pipefail

test=true
if [[ "${1:-}" == --build-only ]]; then test=false; shift; fi
version="${1:?the version is missing}"
package="kaylee-$version-1-x86_64.pkg.tar.zst"

pacman -Syu --noconfirm --needed rustup git >/dev/null
# User ids that own nothing outside the container either, as /src and /out are folders of the host.
useradd --create-home --uid 61001 compiler
useradd --create-home --uid 61002 packager
for user in compiler packager; do
    install -d -o "$user" -m 700 "/build/$user"
    tar -C . --exclude=./mcp/kaylee/target --exclude=./finance/target --exclude=./.dev -cf - . | tar -C "/build/$user" --no-same-owner -xf -
    chown -R "$user" "/build/$user"
done

su compiler -c "cd /build/compiler && rustup toolchain install \$(sed -n 's/^channel = \"\(.*\)\"/\1/p' mcp/kaylee/rust-toolchain.toml) --profile minimal && packaging/build-package.sh '$version' /build/compiler/out"
pkill -KILL -u compiler || true
tar -xOf "/build/compiler/out/$package" usr/lib/kaylee/kaylee-server >/build/kaylee-server
tar -xOf "/build/compiler/out/$package" usr/lib/kaylee/kaylee-finance >/build/kaylee-finance

su packager -c "cd /build/packager && KAYLEE_SERVER=/build/kaylee-server KAYLEE_FINANCE=/build/kaylee-finance packaging/build-package.sh '$version' /build/packager/out"
mkdir -p /out
install -m 644 "/build/packager/out/$package" /out/
if $test; then packaging/test-package.sh "/out/$package"; fi
