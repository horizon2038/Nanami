#!/bin/sh
# Run inside Debian with the requested compilers, binutils and libc development files.
set -eu
if [ "$#" -eq 0 ]; then
    set -- clang gcc
fi
compile_dir=$(mktemp -d /tmp/nanami-compiler-XXXXXX)
printf 'Compiler test directory: %s\n' "$compile_dir"
printf 'int main(void) { return 0; }\n' > "$compile_dir/hello.c"
for compiler in "$@"; do
    archive=$("$compiler" -print-libgcc-file-name)
    sha256sum "$archive"
    ar t "$archive" > "$compile_dir/members"
    # head reads ahead and seeks backwards over its unused regular-file bytes.
    head -n 5 "$compile_dir/members"
    "$compiler" -v "$compile_dir/hello.c" -o "$compile_dir/hello"
    "$compile_dir/hello"
    printf 'COMPILER-PASS %s\n' "$compiler"
done
