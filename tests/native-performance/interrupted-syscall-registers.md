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

## Deferred completions on x86_64

Linux futex, readiness and sleep waits can finish long after the fault
handler returns. Receiving another request without replying can leave
A9N's status in the parked caller's MR0 and MR1 (RDI and RSI). Writing RAX
alone would leave the guest's arguments corrupted. Writing through RIP
would require re-reading other registers from the PCB.

When the fault carries the full register set, Alter checks the wait's PC,
number and arguments against the trap. It keeps RBX and RCX with the
continuation PC if the wait is unchanged and there is no pending signal.
The immutable wait context already contains RDX, RDI and RSI. On a normal
wake, one six-word PCB write restores all five registers and sets RAX.
The other registers, including RIP, stay in the PCB. Each wake consumes
the saved state. Cancellation and exec clear it, and a new wait replaces
it even if it uses the same instruction.

A missing snapshot, a different continuation or a different personality
keeps the full register path. Signal delivery still builds a complete
signal frame. No change is needed to the kernel IPC ABI.

`fault-reply` checks the prefix against the full register image, including
values that differ between successive waits. The
[private futex fixture](../alter-linux/README.md#private-futex-wakeups)
checks the live guest registers after kernel wakeups, timeouts and
immediate returns.

A four-vCPU x86_64 KVM diagnostic compared the two encodings using
the parked PCB before writing it. Across startup and 13 full-screen
YouTube replays, 935,314 comparisons agreed. Each comparison covered all
16 words through RIP. A separate 4-vCPU test alternated eight batches of
private futex handoffs per path. The timed register operation averaged
376 TSC ticks for a read and write (9,431 wakes) and 255 for a prefix
write (9,435 wakes). These measurements include the timestamp overhead
and exclude queue management, resume and guest scheduling.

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
