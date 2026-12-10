# Blocking UNIX I/O

The freestanding x86-64 fixture exercises real Linux traps, not mocked
providers. It checks blocking `read`, `readv`, `recvfrom` and `recvmsg`, a
writer resumed after actual socket backpressure, EOF and `MSG_NOSIGNAL`.
The fill phase discovers capacity with nonblocking sends rather than assuming
a particular socket-buffer size. Its bounded producer delay is test-only.

Build with a Linux-targeting C compiler and linker:

```sh
clang --target=x86_64-linux-gnu -fuse-ld=lld -std=c11 -O2 \
  -Wall -Wextra -Werror -ffreestanding -fno-stack-protector \
  -nostdlib -static -Wl,-e,_start tests/alter-linux/unix-blocking-io.c \
  -o /tmp/unix-blocking-io
```

Run in an owned, timeout-bounded guest. Success requires
`UNIX-BLOCKING-IO-PASS` and exit status zero. This is a functional regression,
not a performance comparison or coverage of FD replacement during a blocked
operation. Keep generated binaries and execution logs outside Git.
