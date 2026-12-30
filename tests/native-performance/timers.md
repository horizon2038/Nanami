# Deadline-driven user-space timer

The HPET server separates its clocksource (the free-running main counter) from
its clockevent (timer 0's one-shot comparator). Reading the clock does not create
a periodic timer. The service reports nanosecond **units**, not a claim of 1 ns
hardware resolution; actual resolution is the HPET capability's period.

- Only the earliest pending deadline is programmed. An unchanged deadline does
  not rewrite the comparator. With a 64-bit main counter and an empty queue, the
  comparator is disabled while the clock keeps running.
- An IRQ notification alone does not invalidate a future comparator. Every
  event samples the counter before deciding whether to rearm; actual expiry
  fails the future-comparator check without special invalidation. The driver
  selects edge mode, so it does not write the HPET interrupt-status register on
  each IRQ. Level-mode status acknowledgement is not applicable here (see
  [HPET specification, sections 2.3.6 and 2.4.6](https://www.intel.com/content/dam/www/public/us/en/documents/technical-specifications/software-developers-hpet-spec-1-0a.pdf)).
- A running one-shot accepts a new comparator value without toggling its
  interrupt enable bit. See [HPET specification §2.4.3.1](https://www.intel.com/content/dam/www/public/us/en/documents/technical-specifications/software-developers-hpet-spec-1-0a.pdf#page=24).
  The server checks the actual time before firing any client timer, even
  if an interrupt from the old comparator was already in flight.
- Comparator programming rounds up to hardware cycles and starts with a
  10 µs guard. A wide timer uses the event sample for the first estimate.
  The driver checks each write against a fresh counter sample. If the
  requested deadline passed during programming, the service fires all
  timers due at that sample and arms the new minimum. This extra pass is
  allowed once per event to keep short periodic timers from starving other
  clients. An elapsed 32-bit maintenance step alone cannot fire a timer.
  Further missed comparisons retry with more lead time. Persistent failure
  disables the comparator interrupt and returns an error.
- Split 64-bit counter reads use high/low/high validation. A 32-bit counter is
  software-extended and needs maintenance interrupts at most 2^30 cycles apart;
  servicing it must not be delayed by a full wrap. A 32-bit comparator uses
  bounded steps for distant deadlines even with a 64-bit clock.
- The bounded 512-entry min-heap inserts and expires in O(log n), and reads its
  minimum in O(1). Alarm replacement searches the active heap; notification
  failure filters/rebuilds it. Neither is a per-tick scan. Expiry no longer uses
  a 512-entry temporary notification array.
- Periodic subscriptions preserve phase and coalesce missed intervals. Existing
  independent sleep/interval requests keep their original semantics.

`TIMER_SERVICE_REQUEST_ALARM_TICKS` (0x4005) adds one replaceable absolute alarm
per client notification slot. `arg0` is the deadline in `monotonic_ticks` units,
`arg1` the slot, and `arg2` is 1 to arm or 0 to cancel. Already-delivered
notifications cannot be recalled, so clients must recheck the clock. Replacing
an alarm does not cancel independent sleep/interval requests on that slot.

The optional `TIMER_SERVICE_REQUEST_ALARM_AFTER_TICKS` (0x4007) uses
the same replaceable slot. The caller sends a delay in provider ticks
and a notification slot. The server adds that delay to its fresh
sample, saturating on overflow. A zero delay notifies immediately.
Cancel through 0x4005 as usual. The existing sleep and interval queues
remain independent.

When Linux clocks run on a checked TSC, each alarm sends the remaining
duration. This avoids a second HPET sample in the client and accounts
for clock drift between successive alarms. Only an explicit rejection
of this optional operation selects the absolute API for this provider.
Transport errors propagate without repeating the set. An older timer
still gets a fresh absolute deadline in its own timebase.

Each group of 64 task slots tracks its earliest pending futex
deadline, the PID that supplied it and all slots tied at that deadline.
When a wake checks through exactly this deadline, the candidates are
those slots plus any results waiting for delivery, in slot order. If
the deadline has passed, later timeouts can also be due and Alter
checks the whole timed set. When choosing an alarm, Alter
validates the first candidate against the live process and its signal
context. An interrupted or exited task can still have a queued wait.
In that case Alter examines all timed waits, including ties, to find
the earliest live one. The PID only breaks ties in the lookup.

A timer notification visits futex groups with pending results or a
timeout at or before the sampled time. Within each group it skips
later deadlines before looking up a process. Timeouts and results
still complete in task order. A signal that interrupts a parked wait
clears its futex entry immediately. Continuing a stopped task retains
the full pass, including stale slot cleanup.

For a wake, check through the armed deadline or the current guest time,
whichever is later. This includes an interrupted wait holding a future
alarm. With no alarm, the wake still checks all timed waits.

When a wake removes the earliest wait, Alter can keep the existing
one-shot for a later deadline if a fresh local TSC sample confirms the
alarm is still in the future. Its notification checks guest time and
rearms the remaining waits. An earlier deadline still replaces the
alarm immediately, and removing the last deadline cancels it. This
also applies when another thread interrupts a timed poll.

A timerfd query or read can also expire other timerfds and DRM events.
When a timerfd becomes readable or a DRM completion is queued, Alter
notifies object waiters during the same dispatch. This covers a peer
cancelling the last alarm before its interrupt arrives. Further ticks
on a readable timerfd accumulate without restarting the object scan.

In `linux-readiness`, one task starts a poll at tick 100. At tick 125
a peer queries an unrelated, disarmed timerfd and the shared alarm is
cancelled before any interrupt. The poll must return one readable FD.
Another test accumulates four ticks on a periodic timerfd, reads the
count, then checks for a fresh notification on the fifth tick.

A sender already waiting for Alter/Linux takes precedence over a bound
timer notification in A9N's receive path. After 32 consecutive faults or
requests, Alter/Linux checks the notification port once before receiving
again. A saved badge follows the normal event path after the outstanding
reply. An ordinary notification starts a fresh batch. This bounds the
number of dispatches between checks during a syscall burst.

When the guest uses the calibrated TSC, the supervisor also checks
its local alarm deadline after three dispatches and before each
subsequent receive in the batch. If it is due, it polls the port and
combines the timer bit with pending input and other notifications.
The normal handler reads the clock again. An interrupt for an alarm
already handled cannot complete a new wait before its deadline.
Clocks that require IPC keep the 32-event poll. A single slow dispatch
can still delay delivery.

A four-vCPU KVM test used a 30 s, 1920 × 1080 YouTube video with visible
frame numbers, AV1 CPU decoding and ANGLE on Venus. After a warmup it
interleaved four runs per mode in one boot. For 800 µs sleeps the mean
overrun was 877 µs with the 32-event poll, 843 µs when polling the port
early at the local deadline and 400 µs when including the timer bit.
The host observed 6,620, 6,628 and 6,719 distinct frames respectively
out of 7,200 per mode. The last mode also issued more alarm changes,
about 23,100 per run compared with 18,400. These are measurements on an
Intel N150 with diagnostics enabled and include scheduling delays.

Alter/Linux samples the clock for `clock_gettime` and uses absolute deadlines for
`nanosleep`. Reading the clock alone no longer starts a permanent 10 ms interval.
Framebuffer presentation retains its 60 Hz phase, independent of clock queries.
Guest register-return handling is unchanged.

PIT remains the 100 Hz periodic fallback: it has no independent clocksource for
measuring time while stopped. Its resolution/coalesced-IRQ limitations are not
claimed to be fixed here. AArch64 remains unsupported pending a platform device
driver; no EL0 CNTV access is introduced. No kernel/loader changes are required.
This is not whole-system tickless operation: requested intervals (for example,
USB maintenance) and the kernel's own scheduling timer still exist.

## Tests

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml \
  --test timers --test hpet --test linux-clocks --test ipc-notifications -- --test-threads=1
```

The tests include the production heap, timer dispatch, HPET backend with mock
MMIO, and Alter clock/sleep implementation. They cover saturation, capacity,
replacement/cancellation, missed periods, notification errors, 32-bit wrap,
one-shot disable/rearm, fractional clock conversion, stale notifications and
framebuffer deadlines. Mock MMIO cannot emulate a delayed chipset comparator
write or an SMI; QEMU/real hardware testing is still required.

Build the freestanding guest fixture with LLVM/LLD:

```sh
clang --target=x86_64-linux-gnu -O2 -nostdlib -static -fno-builtin \
  -fno-stack-protector -fuse-ld=lld -Wl,-e,_start,--image-base=0x400000 \
  -o out/timer-test tests/alter-linux/timer.c
```

Include `./out/timer-test` (and `./out/writeback-test` for persistence checks) in
repeatable `--linux-bin` options when rebuilding the image. Then:

```sh
python3 tests/usb/qemu-hid.py \
  --image spencer/out/x86_64-pc99-release/spencer.img \
  --smp 4 --hpet on --usb-storage --bash-smoke --no-network \
  --timer-smoke --writeback-smoke
```

Repeat with `--smp 1 --hpet off` for the PIT fallback. The harness uses a private
disk copy and prints its log directory. Run `tests/usb/check_writeback.py` on the
retained `boot.img` to verify persisted bytes without mounting it. Guest timing
checks are functional, not a latency benchmark (the fixture runs with tracing).

Validated with QEMU USB3/4 CPUs/HPET and USB2/1 CPU/PIT: both completed the timer
and writeback fixtures, including offline verification of the persisted
2 MiB + 8 KiB payloads. HPET/4 CPUs also completed Doom Save/Load (8 writes,
2 flushes) and subsequent untraced bash input/write cycles. Host debug/release
suites passed 260 tests (5 benchmarks ignored); the 24 timer-related tests also
passed AddressSanitizer. x86_64 and AArch64 user-space builds passed. Physical
hardware timing/performance has not been measured here.

No journal is introduced. Existing ext2 dirty-cache writeback remains an ordinary
one-shot client; fsync still waits for the block backend's explicit flush.
