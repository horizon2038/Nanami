#!/usr/bin/env bash
# Only inspect trusted local ELF binaries in the disposable test fixture.
set -euo pipefail
root=$1
shift
LC_ALL=C ldd "$@" | awk '
    /=> not found/ { print > "/dev/stderr"; failed = 1 }
    /=> \// { print $3 }
    END { exit failed }
' | sort -u | xargs -r cp -L --parents -t "$root"
