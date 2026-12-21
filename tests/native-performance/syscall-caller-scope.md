# Scoped syscall callers

The optional `syscall-scope` build partitions each admitted Linux dispatch
sample by its entry-time PID, TGID, task name and executable name. It copies
only fixed name metadata, not the complete managed process or guest arguments.
The existing completed dispatch interval supplies elapsed time; attribution
does not read another clock. Timings include preemption and service waits,
not exclusive CPU time or the later duration of a parked operation.

Each caller/syscall row counts positive returns, zero returns, EAGAIN, EINTR,
other errors, parked dispatches, resumes, signal-frame restoration, exits and
unsupported dispatches. A positive value is not necessarily a byte count.
Parking is not the call's eventual completion. Repeated EAGAIN alone does not
prove a busy loop: pair it with the caller's actual readiness/wakeup behavior.

The ordered sparse table grows fallibly without a fixed caller limit. Growth
failure, lost identity, arithmetic overflow or a mismatch against the original
dispatch totals invalidates the scope. Successful start resets the table;
busy starts preserve it; cancelled, stopped and stale samples cannot add rows.
Names are snapshotted before exec, prctl or exit can change them.

At stop, a versioned `alter.scope-callers` header and `alter.scope-caller`
rows are emitted outside the measured interval. Names use fixed-width hex.
The binary syscall packet is unchanged. The decoder requires complete ordered
rows and exact reconstruction of every syscall bucket's call count and elapsed
time, including full-width syscall numbers in the outside bucket. Keep caller
time separate from its enclosing event and nested mapping/I/O ledgers.

The application, Xorg, desktop components and test observer remain distinct
callers. Their counts and time must not be attributed wholesale to the browser.
The observer itself changes workload and timing. Normal builds compile out
the capture and table; retain uninstrumented end-to-end comparisons separately.
Generated logs and measurements must stay outside Git.

A timed scope also emits an `alter.scope-tails` header and sparse
`alter.scope-tail` rows after the caller table. Each index refers to one
caller row in the same epoch. The threshold is inclusive at 1 ms. The
count, summed duration and longest duration describe a subset of the
original dispatches. The macro decoder checks these values against each
caller's totals and rejects missing rows or impossible durations. A long
dispatch may include a preemption or a synchronous provider wait. For a
blocked syscall, use the separate receive snapshots to examine the wait
after dispatch.
