#!/bin/sh
# Run only in the disposable Tiny Core shared-payload test context.
set -e
test -r /opt/nanami/out/lib/tcc/crt1.o
test -r /opt/nanami/out/lib/tcc/crti.o
test -r /opt/nanami/out/lib/tcc/include-musl/stdio.h
printf '%s\n' '#include <stdio.h>' \
    'int main(void) { puts("TCC-SHARED-OK"); return 0; }' > /tmp/shared-hello.c
/opt/nanami/out/bin/tcc -B/opt/nanami/out/lib/tcc -static \
    /tmp/shared-hello.c -o /tmp/shared-hello
/tmp/shared-hello > /tmp/tcc-shared-result
cat /tmp/tcc-shared-result
