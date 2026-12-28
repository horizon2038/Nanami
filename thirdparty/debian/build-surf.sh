#!/bin/sh
# Build trixie's Surf with one configuration change. The private extension
# directory must match WEBEXTDIR in this executable.
set -eu
src=$1
debian=$2
out=$3
mkdir "$out"
tar -xJf "$src" -C "$out" --no-same-owner --strip-components=1
tar -xJf "$debian" -C "$out" --no-same-owner
cd "$out"
while read -r name; do
    patch --batch --fuzz=0 -p1 < "debian/patches/$name"
done < debian/patches/series

# Refuse a changed upstream default or a missing entry on upgrades.
pattern='^[[:space:]]*\[WebGL\][[:space:]]*=[[:space:]]*{ { \.i = 0 },'
test "$(grep -c "$pattern" config.def.h)" = 1
sed "/$pattern/s/\.i = 0/.i = 1/" config.def.h > config.h
grep -q '^[[:space:]]*\[WebGL\].*\.i = 1' config.h

export DEB_BUILD_MAINT_OPTIONS=hardening=+all
export CPPFLAGS="$(dpkg-buildflags --get CPPFLAGS)"
export CFLAGS="$(dpkg-buildflags --get CFLAGS)"
export LDFLAGS="$(dpkg-buildflags --get LDFLAGS)"
make -j"${JOBS:-2}" PREFIX=/usr LIBDIR=/usr/lib/nanami/surf/extensions
strip --strip-unneeded surf webext-surf.so
