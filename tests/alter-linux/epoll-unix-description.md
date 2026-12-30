# UNIX epoll description lifetime

`epoll-unix-description.c` is an optional freestanding x86-64 Linux fixture.
It checks registered open descriptions through dup, original-FD close/reuse,
SCM_RIGHTS retention without any task owning an FD slot, receive/rearm, final
close, and discard of unread ancillary references. Level, edge and one-shot
registrations must keep their event identity and lifetime. It also switches
a level watch to edge mode, sends twice without draining through a duplicate
(IN and RDNORM), and switches an IN watch to WRNORM on a full stream before
the peer drains it. It does not add packages to the default image.

Build and import into a disposable guest:

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wall -Wextra -Werror \
  -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/epoll-unix-description.c -o /tmp/epoll-unix-description
```

The guest must print `EPOLL-UNIX-DESCRIPTION-PASS` and exit zero. A nonzero
exit identifies the failed source line. It uses no host-network connection,
libc, filesystem writes, or performance instrumentation.

The `linux-readiness` host suite also checks that a batch of UNIX watches
does not repeat FD-owner searches, that reused descriptors do not change
event identity, and that failed output does not consume edge/one-shot events:

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml \
  --target-dir target --target aarch64-apple-darwin \
  --test linux-readiness -- --test-threads=1
```

Those host tests mock ancillary retention and UNIX readiness; they do not
replace the guest fixture's actual socket collector and SCM_RIGHTS lifecycle.
