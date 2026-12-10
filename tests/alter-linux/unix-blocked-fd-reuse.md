# Blocked UNIX description lifetime

This freestanding x86-64 regression shares an FD table with `CLONE_FILES`.
The child waits until `/proc/PID/stat` reports its parent sleeping in a
blocking read, replaces that FD with `dup2`, and writes distinct bytes to
the old and new sockets. The in-flight read must consume the old byte;
the following read must consume the new byte. After completion, the old
socket must be released, so a send to its peer returns `EPIPE`.
It then closes the FD from the child and interrupts the parked read with a
signal handler. The read must return `EINTR`, and releasing that final wait
must publish peer closure before the parent's following send.
Finally it stops the sleeping parent, proves the `T` state, writes to the
held socket and continues the parent. Stop/continue must preserve the read
and its description until the original byte is delivered.

```sh
clang --target=x86_64-linux-gnu -fuse-ld=lld -std=c11 -O2 \
  -Wall -Wextra -Werror -ffreestanding -fno-stack-protector \
  -nostdlib -static -Wl,-e,_start tests/alter-linux/unix-blocked-fd-reuse.c \
  -o /tmp/unix-blocked-fd-reuse
```

Run in an owned, timeout-bounded guest. Require the sleeping-parent marker,
`BLOCKED-FD-REUSE-PASS` and exit status zero. The alarm and bounded polling
are fixture-only synchronization, not runtime policy or a performance test.
Keep generated binaries and execution logs outside Git.
