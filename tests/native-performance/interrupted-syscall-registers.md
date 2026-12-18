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
poll/epoll waits, signal interruption and stop/continue. It also checks 32
Unix socket poll completions after creating a worker in the same VM.
Each message and acknowledgement contains its sequence number. The 32
rounds allow the leader to cross the threshold of 16 eligible wakeups
for a single CPU placement request. A message can arrive before poll
parks, so the test checks the syscall result and registers independently
of whether a move occurs. The x86_64 syscall ABI permits RCX and R11 to
change. The fixture excludes them and uses delays only to exercise waits.

Inside Linux with GCC and glibc development files:

```sh
tests/alter-linux/build-glibc-fixtures.sh /tmp/alter-fixtures
/tmp/alter-fixtures/bin/parked-registers
```

Expect `SOCKET-POLL-REGISTERS-PASS rounds=32` followed by
`SAVED-POLL-REGISTERS-PASS` and exit status zero. The standard Debian
image excludes this fixture.
