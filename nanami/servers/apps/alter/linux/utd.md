# Under the Desk Linux dispatch

In UtD mode the guest and its receiver use the same page-table root.
The isolated mode described in the [Alter overview](../README.md) can
also serve repeated identity queries, using a separate address space
with no guest mappings. Both modes start in the same assembly entry.
The first 512 bytes contain the stackless entry. The next 128 bytes
are reserved for the thread snapshot. For a private VM the controller
derives this snapshot from the values it already admitted for the Rust
dispatcher. For a shared VM it records the calling thread's TID and TGID
separately. Empty credential slots and holes in the syscall number range
return the unresolved fault to the controller.

## Shared address spaces

Each eligible thread gets its own receiver PCB, fault port and RX page.
The program reads the syscall number from the fault registers. Its
snapshot stores the Linux thread group ID for getpid and the native task
ID for gettid. These can differ even when both threads use the same VM.
The snapshot also contains the parent ID for getppid and the process
group ID for getpgrp. Credential slots come from the rooted task or its POSIX session. An
uninitialized slot or a syscall outside this set returns the pending
fault to the controller before producing a result.

Both entry paths can complete sched_yield with an ordinary fault reply,
which requeues the thread at the tail of its CPU's ready queue.
The shared path never enters the Rust dispatcher. It requires no stack,
IPC buffer mapping or access to guest arguments. Alter selects a page
by managed task slot below the vDSO and checks the guest reservations.
Alpha requires sealed VM users and checks the owner's mappings and active
receiver windows before mapping the RX page. An unavailable page leaves
the task with the controller. The private path remains exclusive.

VM barriers stop local receivers before resuming the guest through the
controller. Signal delivery, group exit, filter synchronization and
explicit mapping requests that reach the receiver range also revoke
affected routes. A newly allocated task slot always starts centrally.
The shared VM owner retains the page tables even when a short-lived
peer installs the first receiver. Each peer owns its temporary RX frame.

On a dedicated test guest, build `tests/alter-linux/utd-shared.c` with
`gcc -O2 -pthread -static -no-pie`. Run it once with no arguments and
once with `window` in each launch mode. The second case replaces the
temporary address range with a fixed mapping. Check for exit status zero
and `UTD-SHARED-PASS` after both runs. Use the separate
[concurrent benchmark](../../../../../tests/native-performance/syscall-latency.md)
for timings.

Also build `tests/alter-linux/utd-clone-vm.c` with the same flags.
Run it repeatedly on 1 and 4 vCPUs and check for exit status zero and
`UTD-CLONE-VM-PASS` each time. It forks while another process shares
the VM in its own process group. The peers check distinct getppid and
getpgrp results. The owner reaps both children and exercises the parent's private
receiver again. Run with no argument for normal scheduling, then with
`owner-first` and `peer-first` to control which task first issues a run
of identity calls. The waiting task sleeps with a monotonic deadline
because a run of sched_yield can itself activate a receiver. Both orders
must work even when a new fork reuses resources released by the previous
peer.

## Changes to parent, process group and session

Both the private and shared paths use the same identity values. Before
adoption Alter detaches each live child's receiver, including each thread
of a child process. An orphan without a subreaper sees PID 1. If the
receiver cannot be detached during adoption, Alter requests termination
of the affected task.

For setpgid and setsid the calling task already handed back its fault.
Alter revokes other live receivers in the target thread group before
changing any row. A failed handback returns EIO and preserves the old
group and session. The controller serializes incoming faults with this
update, so a resumed task cannot install a fresh snapshot until the
update finishes. Another process sharing only the VM keeps its own IDs.

Build `tests/alter-linux/utd-family.c` with the same flags as above. Run
with arguments `1` and `4` separately. Look for `UTD-FAMILY-PASS` in both
cases. A parent changes its child's process group, then exits. Its own
parent is a subreaper. After adoption a worker restores the old group and
creates a session. The child threads keep issuing identity calls while
waiting for each change, using shared memory for synchronization.

Build `tests/alter-linux/utd-queries.c` with the same flags to check
getpgid, getsid and sched_yield, including handback for a different PID
and signal delivery after unblocking. A signal queued for another task
does not prevent local replies. Alter still checks deliverable task and
group signals, stopped tasks and timer overruns on syscall return. Changing
the mask or delivering a new unblocked signal goes through Alter.

Build `tests/alter-linux/utd-settings.c` with the same flags to exercise
the extended argument registers and checked guest outputs. Its child
observes another task changing its nice value and reset-on-fork flag.
The parent changes its name, signal mask, resource limits and policy.
Both launch modes should print `UTD-SETTINGS-PASS`.

Build `tests/alter-linux/utd-clock.c` with the same flags. It uses raw
syscalls to exercise the receiver even when libc uses the vDSO. It checks
monotonic progress across handbacks, realtime and resolution records, CPU
clocks and invalid arguments. Both modes should print `UTD-CLOCK-PASS`.
The private receiver requires the vDSO's validated TSC conversion for
clock samples. If unavailable, the controller continues to sample time.

## Temporary placement for calls handled by Alter

With the x86-64 `@fork-local` policy, a distributed fork or a worker
sharing its VM can request temporary placement on the supervisor CPU.
The controller handles calls that require live state, including queries
about another task. Local identity calls stay on the guest CPU.

Alter counts consecutive successful short calls per task. Eligible calls
include getpgid, getsid, getpriority, anonymous mappings and unmaps up
to 16 pages, and UNIX socket transfers of 1 to 4096 bytes. A private
anonymous mmap that the pager automatically defers also counts at any
size, as does the immediate release described below. After eight
calls it asks Alpha to move the fault-blocked task. When the task's
receiver is disabled, getppid and getpgrp also count. A different operation,
a blocked or failed call, or a gap exceeding 2^23 supervisor TSC ticks
requests the original CPU back. This is checked on syscall dispatch.
User code that continues computing without another syscall can stay on
the supervisor CPU during that time.

For a deferred mapping of exactly one 2 MiB leaf, the placement policy
also remembers the returned address per task. A matching munmap on
that task's next controller syscall counts toward the burst even if a
peer ran or a page fault occurred between the two calls. This bounds
the extra work to one leaf. The address is only a scheduling hint.
Shared or populated ranges still require release through Alpha.

Alpha chooses both destinations. It checks the live supervisor and sealed
task, requires a detached receiver and keeps the original CPU until PCB
configuration succeeds. Explicit placement takes precedence. A refusal
leaves the syscall result intact. A task without an eligible destination
skips further requests until it creates a VM peer. Local identity replies
still use a receiver on the guest thread's CPU.

## Untouched anonymous reservations

On x86-64 the controller can omit the release request to Alpha for a
fresh, unbacked anonymous reservation. The controller still validates
the request and removes the VMA. Each guest munmap must match the
reserving thread, base, page-rounded size and nonzero backing generation.
UtD requires an exclusive VM. In isolated mode VM peers can interleave
reservations because every first touch must go through the controller.

Eight slots retain at most one range per thread. A collision replaces
the older record. Only another fresh reservation or a successful exact
release in the same VM carries the remaining records forward. The
controller checks the generation before each edit and records its new
value afterwards. Page faults, copyouts, notifications, fork, unrelated
events and possible post-dispatch writes break the chain. Partial unmaps,
internal rollback and fixed replacements always use the usual release
path. The placement hint alone cannot authorize a release.

The receiver cannot commit a VMA change from its read-only snapshot.
Its stack is visible to the guest and discarded between requests. Local
allocation would require a preauthorized address range and a trusted
record of allocations outside guest-writable memory. The controller
would need to reconcile that record before handling faults, resource
limits, fork, VM sharing and overlapping mappings.

Build `tests/alter-linux/reservation-lifetime.c` with
`gcc -O2 -pthread -static -no-pie`. Check for exit status zero and
`RESERVATION-LIFETIME-PASS` on 1 and 4 vCPUs. It checks reuse after a
write or copyout, partial release, fork and access by a VM peer.
Also run [anonymous-handoff](../../../../../tests/alter-linux/README.md)
to check interleaved edits and the actual translation after release.

## Private address spaces

During a local run the supervisor reserves four adjacent pages in a hole in
the guest's VM. Two RX pages contain the entry, a position-independent Rust
image and a read-only value snapshot. Alpha allocates the second frame only
on the first extended installation and checks all four pages for conflicts.
The third page exposes the receiver's A9N fault context read-only. The fourth
is a non-executable stack. These addresses are temporary and visible to the
guest. The entry checks the private dispatch flag in the first page before
using the remaining pages.
The receiver starts each Rust call with a fresh stack pointer and uses no guest-supplied pointer as a Rust
reference. No writable state survives a reply as an input to the next call.

The receiver owns no descriptor table, scheduler, signals or memory manager.
`Call::decode` rejects ineligible register arguments before looking up
a task again. `Call::resolve` runs on a live view during admission and an
immutable snapshot on the receiver. A return value completes the fault
directly. A miss hands the unresolved fault back before changing any guest
state. The controller detaches the receiver and resumes the original
instruction. No completed I/O can be restarted this way.

The controller samples eight eligible calls before installation. If the
sample includes memory access but ends with a scalar call, it waits up to
seven more calls for a page to verify. A handback with fewer than four
local replies delays the next sample by 64 calls. These hints never
authorize a page or determine a syscall result.

For short vectors and private futex comparisons the controller may also
identify a single readable guest page. Admission requires a current,
acknowledged private RAM view for this VM and mapping generation. Alpha verifies a present readable translation in
the installation request. A deferred or uncertain mapping leaves routing
with the controller. The receiver reads aligned words at the original
guest VA only while the sole VM user is stopped. It samples fresh iovec
lengths or the current futex word on every fault and never follows a
payload pointer. A mapping change
requires handback first. No controller alias, heap address or capability
is passed to the receiver.

For zero-time polls the controller checks which descriptions can change
without running this task. A single pollfd can refer to a regular file,
a fixed virtual descriptor or a private unnamed UNIX stream or sequenced
packet pair. Both ends must be reachable only through the current task.
A parked reader, queued SCM_RIGHTS transfer, external alias or shared
descriptor table prevents admission. The receiver rereads the descriptor
and requested events before storing revents. An empty level-triggered epoll
wait can stay local only while the epoll object and all watched pairs pass
the same ownership checks. A bounded scan can decline this optimization.

For MSG_DONTWAIT on the same private pairs, a receiver can report EAGAIN
while no packet, EOF or reset is pending. It never consumes a message.
Each recvmsg checks the current header and complete iovec array on the
admitted input page, including the vector count, null buffers and total
capacity. A zero-capacity call, a flag change or a different socket forces
handback. A send, shutdown, fork or descriptor transfer must also pass
through the controller before the socket can change.

For output, the receiver needs a current writable private RAM view.
A /dev/zero read of up to 4,096 bytes can span two adjacent pages. The
controller checks each lease. Alpha checks each hardware translation and
excludes shared and COW pages before installing the receiver. The receiver
checks the complete range again on each call before its first store. It
uses integer string instructions for zeroing and byte records. A miss has
no side effects. Output pages belong to the guest and cannot overlap the
receiver.
The controller uses the same native stat encoder for ordinary delivery
and for the one immutable descriptor in the image. For a regular file
the POSIX library can also prove exclusive ownership of a description.
The snapshot may then include one FD's status flags and, if held locally,
its current position. A shared file table, dup, fork, queued operation
or inherited reference prevents capture. Changing a flag, transferring
bytes or moving the cursor requires handback first.

## Guest memory in controller calls

Syscall placement and byte transfer are separate decisions. For example,
the controller owns pathname lookup and may sample the path through a
current RAM mapping. Only the local receiver uses the guest virtual address
itself. The controller uses its own authorized mapping of the same pages
in either execution mode.

Use the checked operations in `guest_memory.rs` for Linux user buffers.
Use owned byte slices for local records, spare capacity for uninitialized
output, and the bounded scratch helpers for POSIX, network and terminal
service windows. The window must stay owned through the transfer.
Never borrow a live guest page as a Rust slice. Recheck the Linux
permissions and mapping generation on each access. Alpha authorizes new
views and handles ineligible ranges, including COW preparation on writes.
Only the memory transfer can be retried after resolving a first touch.
A device or file operation must never be replayed for this reason.

Exec keeps one dedicated page for the pointer arrays and strings.
A failed refill invalidates the old page even when only a prefix changed.
DRM validates a complete local snapshot of the damage rectangles before
drawing. The inline buffer holds eight rectangles, with larger batches
using owned storage. Controller-only image construction and privileged
VM copies have different permission contracts from Linux user buffers.

## Dispatch inventory

The rows partition the syscall names in the Linux dispatchers. This is a
placement decision for each entry point, including existing partial
implementations and explicit errors. The local receiver is x86-64 only.
The AArch64 table includes placeholders for calls absent from its ABI.

| Placement | Calls | Constraint or next useful split |
|---|---|---|
| Local | `getpid` `gettid` | A shared VM uses per-thread snapshots of both IDs. A sole leader uses its own PID for both. |
| Local | `getuid` `getgid` `geteuid` `getegid` | Capture rooted real and effective IDs separately, including zero. Use cached POSIX values only for unrooted tasks. |
| Local | `getgroups` | Answer size probes and copy the current supplementary groups to one verified page. Hand back undersized buffers and invalid counts. |
| Local | `sched_get_priority_min` `sched_get_priority_max` | Return the fixed bounds for a recognized policy. |
| Local | `brk` | Only a query for an already established break. Allocation and changes require the VM owner. |
| Local | `futex` | A sole VM user can wake an empty private queue or return EAGAIN after a fresh comparison for an untimed private wait. Matching values require central compare and park. |
| Local | `fcntl` | F_GETFD on a captured private descriptor or F_GETFL for a selected exclusive regular file. |
| Local | `lseek` | Only SEEK_CUR with zero displacement and an exclusive, library-owned position. |
| Local | `getcwd` | Up to 143 bytes plus NUL from a private filesystem context. Check the current capacity and the entire output span on every call. |
| Local | `fstat` | One captured private FD with fixed metadata. Live provider metadata, dynamic sizes and unverified output go to the controller. |
| Local | `read` `write` | A read from /dev/zero may directly initialize a verified output range. EOF from /dev/null and discard writes to /dev/null or /dev/zero require no payload access. All other paths retain their normal ownership, offset and blocking semantics. |
| Local | `getppid` `getpgrp` | Revoke affected receivers before adoption, setpgid or setsid changes these values. |
| Local | `getpgid` `getsid` | In a private VM, accept zero or the calling task's own ID. Hand back queries about other processes. |
| Local | `sched_yield` | The fault reply itself requeues the task. |
| Local | `getpriority` `sched_getscheduler` `sched_getattr` | Only self, with the normal policy and the current nice and reset flag. Revoke the route before a remote change. |
| Local | `getcpu` | Use the placement reported by Alpha. Verify both optional outputs before writing. |
| Local | `prctl` | Query dumpability, keep-caps, name, bounding set or no-new-privileges. All mutations return to Alter. |
| Local | `getrlimit` `prlimit64` | Self queries only, with a null update pointer. |
| Local | `rt_sigprocmask` `get_robust_list` | Read the current mask or the caller's robust list registration. Updates and other tasks require handback. |
| Controller | `getrusage` `sysinfo` | Consult live tasks and accounting state. |
| Controller | `get_mempolicy` | Validate a live address and the supplied destinations before copying out policy or mask. |
| Local | `getresuid` `getresgid` `uname` `sched_getparam` `sched_getaffinity` | Check every destination in the admitted writable page before any store. IDs and the effective CPU mask must be cached. Scheduling queries are for self only. Affinity writes one word. |
| Controller | `capget` | Results need checked guest writes. Retain mapping, permission and COW checks even for fixed output. |
| Local | `time` `clock_gettime` `clock_getres` `gettimeofday` | Use only the vDSO's calibrated TSC and the current realtime anchor. Report resolution for a continuous clock. CPU-time samples still require the controller. |
| Local | `rt_sigaction` `sigaltstack` `getitimer` | Query one unshared signal disposition, a disabled alternate stack or a stopped, zero-interval private ITIMER_REAL. Updates and live timers need the controller. |
| Controller | `timer_gettime` `timer_getoverrun` `timerfd_gettime` | Retain the existing vDSO and authoritative timer state. Syscall output may fault. |
| Controller | `getrandom` | Advance the random stream only once and account for partial copyout. |
| Local | `readv` `writev` | Only EOF and discard devices with 1–16 aligned iovecs wholly inside the admitted page. All other transfers and invalid input return to the controller. |
| Controller | `pread64` `pwrite64` `sendfile` `getdents64` | Keep I/O submission, partial transfers, shared file positions and append ordering together. |
| Controller | `open` `openat` `creat` `close` `close_range` `dup` `dup2` `dup3` `pipe` `pipe2` `memfd_create` `pidfd_open` | Allocate or retire descriptions, observe shared descriptor tables and release locks. |
| Controller | `stat` `lstat` `statx` `getxattr` `lgetxattr` `fgetxattr` `newfstatat` `statfs` `fstatfs` `access` `faccessat` `faccessat2` `readlink` `readlinkat` `name_to_handle_at` `open_by_handle_at` | Resolve identities and permissions under a live root. ABI encoding could move after a provider reply. |
| Controller | `setxattr` `lsetxattr` `fsetxattr` `listxattr` `llistxattr` `flistxattr` `removexattr` `lremovexattr` `fremovexattr` | Validate arguments and the path or descriptor before reporting the filesystem's extended attribute support. |
| Controller | `mkdir` `mkdirat` `rmdir` `rename` `renameat` `renameat2` `symlink` `symlinkat` `link` `linkat` `unlink` `unlinkat` `mknod` `mknodat` `chdir` `fchdir` `umask` | Namespace mutations or shared filesystem context require ordered publication. |
| Controller | `chroot` | Check the namespace capability and procfs owner before changing the root for the filesystem group. |
| Controller | `unshare` | Detach the requested descriptor table or filesystem state. Finish detachment before publishing any new user namespace. |
| Controller | `chown` `lchown` `fchown` `fchownat` `chmod` `fchmod` `fchmodat` `fchmodat2` `utimes` `utimensat` `futimesat` | Authorize and update inode metadata once. |
| Controller | `fsync` `fdatasync` `sync` `syncfs` `sync_file_range` `fallocate` `ftruncate` `fadvise64` `flock` | Provider state, durability, grants or lock ownership must survive cancellation. |
| Controller | `socket` `socketpair` `bind` `connect` `accept` `accept4` `listen` `shutdown` `setsockopt` `getsockopt` `getpeername` `getsockname` | The UNIX socket registry and network providers own endpoints and peer state. |
| Local | `recvfrom` `recvmsg` | MSG_DONTWAIT and positive capacity on a verified empty private UNIX pair. Only EAGAIN. |
| Controller | `sendto` `sendmsg` `sendmmsg` | Payload copies, credentials and descriptor transfers require coordinated commit. |
| Local | `poll` `epoll_wait` `epoll_pwait` | Zero timeout only. Up to one stable pollfd or an empty result for a private epoll object. A signal mask, timed wait or mutable provider needs the controller. |
| Controller | `select` `pselect6` `ppoll` `epoll_create` `epoll_create1` `epoll_ctl` | Couple the readiness check with waiter registration, masks and timeout handling to avoid lost wakeups. |
| Controller | `eventfd` `eventfd2` `inotify_init` `inotify_init1` `inotify_add_watch` `inotify_rm_watch` `io_uring_setup` `io_uring_register` `io_uring_enter` `ioctl` | Live device state, notifications, rings or descriptor registration require shared ownership. |
| Controller | `mmap` `mprotect` `munmap` `mremap` `madvise` `mlock` `munlock` `mincore` `msync` `shmget` `shmctl` `shmat` `shmdt` | Detach before any VM observation or mutation. Alpha owns backing, page-table edits and publication. |
| Controller | `clone` `clone3` `fork` `vfork` `execve` `exit` `exit_group` `wait4` `waitid` | Process identity, peer lifetimes, image replacement and reaping must remain serialized. |
| Controller | `setuid` `setgid` `setreuid` `setregid` `setresuid` `setresgid` `setfsuid` `setfsgid` `setgroups` `capset` `setpgid` `setsid` `setrlimit` `seccomp` `arch_prctl` | Keep policy, privilege errors, target lookup and hardware context changes in one owner. |
| Controller | `sched_setaffinity` | Check the target session and detach any active receiver. Alpha intersects the requested set with the allowed CPUs and moves the stopped task when necessary. |
| Controller | `sched_setattr` | Validate the versioned record and apply policy changes after revocation. |
| Controller | `sched_setparam` `sched_setscheduler` `setpriority` `rseq` `set_tid_address` `set_robust_list` | Scheduling, wait queues, task-lifetime pointers and unsupported operations retain controller semantics. |
| Controller | `kill` `tkill` `tgkill` `pidfd_send_signal` `rt_sigpending` `rt_sigqueueinfo` `rt_tgsigqueueinfo` `rt_sigreturn` `rt_sigsuspend` `rt_sigtimedwait` `signalfd` `signalfd4` `pause` | Signal selection, masks, restart and saved frames depend on live task state. |
| Controller | `alarm` `setitimer` `timer_create` `timer_delete` `timer_settime` `timerfd_create` `timerfd_settime` `nanosleep` `clock_nanosleep` | Arm, cancel and wake through the common timer and park protocol. |
