#!/bin/bash
# Create the common Debian userland once. Never install test packages on the host.
set -euo pipefail
out=$(realpath -m "$1")
mkdir -p "$out"
cd "$out"
test ! -e debian.tar
export TMPDIR=$PWD DEBIAN_FRONTEND=noninteractive LC_ALL=C
packages=xz-utils,zstd,openssl,sqlite3,ffmpeg,git,gcc,make,libc6-dev,redis-server,redis-tools,nginx,wrk,curl,ca-certificates,time,file,procps,iproute2,apt-utils
mmdebstrap --mode="${BOOTSTRAP_MODE:-auto}" --architectures=amd64 --variant=minbase \
 --aptopt=Apt::Install-Recommends=false --aptopt=DPkg::Options::=--force-unsafe-io \
 --aptopt=Acquire::Retries=3 --keyring="${DEBIAN_KEYRING:-/usr/share/keyrings/debian-archive-keyring.gpg}" \
 --include="$packages" trixie debian.tar "${DEBIAN_MIRROR:-https://deb.debian.org/debian}"
sha256sum debian.tar > debian.tar.sha256
