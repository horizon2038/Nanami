# Interrupted syscall argument preservation

Fault IPC can change a stopped task's native argument registers. Alter retains
the accepted Linux syscall context separately. Before constructing a signal
frame for an interrupted syscall, restore its arguments from that context.
For non-restarting completion, then prepare the Linux return value and
continuation. This also applies when
a timed signal wait consumes a pending signal without entering a handler.

Ordering matters on AArch64: X0 is both argument zero and the result register.
Restore arguments before writing the result. SA_RESTART uses its own argument
restoration, original syscall number and rewound PC; do not prepare a discarded
return value or restore those arguments twice. Uninterrupted running
contexts, vfork's deferred signal policy and unaccepted fault replay retain
their existing paths.

## Regression checks

`linux-signal-delivery` models IPC-clobbered arguments for non-restarting poll,
partially submitted io_uring waits and consumed timed signal waits. It checks
the restored signal frame or direct completion, including the return register
and continuation on both supported host architectures.

The x86_64 native fixture in `tests/alter-linux/parked-registers.c` and its
assembly companion checks general-purpose registers across timerfd-backed
poll/epoll waits, signal interruption and stop/continue. RCX and R11 are not
checked because the x86_64 syscall ABI permits their clobbering. This is a
functional regression, not a timing benchmark. Scheduling delays exist only
in the test; no polling or fixed wait is added to Alter.

Inside Linux with GCC and glibc development files:

```sh
tests/alter-linux/build-glibc-fixtures.sh /tmp/alter-fixtures
/tmp/alter-fixtures/bin/parked-registers
```

The expected completion marker is `SAVED-POLL-REGISTERS-PASS`. The fixture is
not added to the standard Debian image.
