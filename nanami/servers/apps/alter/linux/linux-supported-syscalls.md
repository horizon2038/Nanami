# Alter/Linux Syscall Support

Alter/Linux implements developing x86_64 and AArch64 Linux syscall
personalities over Nanami's POSIX, VFS, terminal, process, memory, timer, and
network services. Syscall numbers, trap registers, ELF machine checks, and
architecture-dependent Linux layouts are selected for the build target.
This list reflects syscalls dispatched by the current implementation; it does
not imply complete Linux semantics for every flag or edge case.

## File and Directory I/O

Path-based stat/lstat/newfstatat/statx and access/faccessat collect inode, size,
mode and type in the rooted pathname-resolution request. They do not issue a
second POSIX stat and repeat the filesystem walk. Missing final components
retain their canonical name for the hosts/resolver fallback, also without a
second disk request. Virtual /dev, /proc and /sys retain personality-local
metadata. This is a per-request snapshot, not a cross-syscall pathname cache;
chmod, rename and inode-based dirfd semantics remain live.

`read`, `write`, `readv`, `writev`, `pread64`, `pwrite64`, `sendfile`, `open`, `openat`, `creat`, `close`, `lseek`,
`getdents64`, `stat`, `lstat`, `fstat`, `newfstatat`, `statx`, `access`,
`faccessat`, `faccessat2`, `readlink`, `readlinkat`, `mkdir`, `mkdirat`,
`mknod`, `mknodat`, `rmdir`, `unlink`, `unlinkat`, `rename`, `renameat`, `renameat2`,
`link`, `linkat`, `chown`, `lchown`, `fchown`, `fchownat`, `utimes`,
`futimesat`, `utimensat`, `symlink`, `symlinkat`, `fchdir`, `chmod`, `fchmod`,
`fchmodat`, and `fchmodat2`.

`renameat2` with zero flags follows the same path as `renameat`.
`RENAME_NOREPLACE` asks the provider to reject an existing destination
as part of the rename operation. Other flag bits return `EINVAL`.

`getxattr`, `setxattr`, `listxattr`, `removexattr` and their `l` and `f`
variants check the path or FD and applicable input arguments. The `l` variants
operate on the final symlink itself. Current file providers expose no extended
attributes through VFS. A valid request returns `EOPNOTSUPP`. Get and list
leave the output buffer untouched, including for size probes.

`statfs` and `fstatfs` report the filesystem behind the pathname/open description,
including procfs, sysfs, devpts, RAM files, pipes, sockets and anonymous-inode
descriptors. Real ext2 files/directories query live cached superblock counters
through POSIX/VFS in one request per service, including pending writeback changes.
The 64-bit Linux statfs layout is 120 bytes. Synthetic filesystems report zero
capacity counters. The empty directory at `/dev/shm` reports zero available
bytes. It does not provide writable named shared memory. `/proc/self/mountinfo`
describes the guest root, procfs, devtmpfs, sysfs and devpts.

Positioned regular-file I/O does not change the open-file description's offset,
including descriptors shared through `dup`/`fork`. `newfstatat` supports
`AT_EMPTY_PATH`, including `AT_FDCWD`. Path operations resolve relative dirfds
through their actual VFS directory inode, including after a directory rename.
`AT_FDCWD` is interpreted as a Linux signed 32-bit `int`, accepting both
zero-extended libc arguments and sign-extended raw syscall arguments.
Private OCI roots overlay `/dev`, `/proc` and `/sys`, not the legacy
personality's `/temp` alias. Ordinary rootfs entries remain visible.
The rooted walker expands relative/absolute symlinks before interpreting `..`,
limits expansion to 40 links, and keeps absolute link targets inside the guest
root. `lstat`, `readlinkat`, `AT_SYMLINK_NOFOLLOW`, and `O_NOFOLLOW` distinguish
the link from its target. Both inline and block-backed ext2 links are supported.
Alter's current pathname/cwd buffer limit is 127 bytes; VFS link targets may
contain up to 4096 bytes. Traversal from disk symlinks into personality-owned
virtual mounts is not yet supported. `O_APPEND` is applied on each POSIX write (also on `pwrite64`, matching
Linux), and `F_GETFL`/`F_SETFL` share append/nonblocking state across duplicates.

Rooted VFS requests accept an optional filesystem UID and
primary GID after the path descriptor. The POSIX library supplies the session's
own effective IDs for a non-root session. A root supervisor can restrict a
request to another identity. The ext2 walker checks search permission on
each directory visited through the supplied path and any symlink expansions.
It bypasses cached canonical paths for non-root callers. Read permission is
checked on the final inode before allocating the handle or issuing a grant.
Prepared Linux trees can specify an initial UID and primary GID. The default is
zero for both. Creation checks write and search on the parent, applies umask
and inherits the group of a setgid directory. Sticky directories constrain
removal and replacement. File, group and other permissions are evaluated
in that order using effective backing IDs. The VFS checks only the
primary group. It does not implement supplementary group checks or ACLs.

`/proc/self/exe` and visible `/proc/<pid>/exe` entries are symbolic links.
Read-only open, access and stat follow the recorded executable pathname
through the caller's rooted VFS. Readlink and lstat inspect the link itself.
Alter does not pin the old inode for procfs. Re-executing `/proc/self/exe`
also checks the recorded version against the reopened descriptor and fails
with `ENOENT` if a different image has replaced it.
`/proc/<pid>/task` reports a directory link count of two plus the live
thread count, including on directory-relative stat calls.

The guest root merges its real VFS directory with virtual mountpoints, suppressing
duplicate mount names. Directory reads preserve entries that do not fit the
caller's buffer; root directory cookies and positions are shared across
`dup`/`fork`, with `lseek` supporting rewind and resuming from `d_off`.

`sendfile` transfers regular-file input through service shared memory to regular
files, terminals, TCP sockets, pipes, or the null/zero devices. Each call returns
at most one buffer's worth of data; callers must handle short transfers. Explicit
offsets preserve the input fd position, output errors do not consume input, and
append-mode file outputs are rejected. Full-pipe/TCP backpressure currently
returns `EAGAIN`; blocking sendfile parking is not implemented. Other input
types and output devices return an error rather than fabricated success.

## File Descriptors and Polling

### File creation and advisory locks

`umask` stores a task's creation mask (initially `022`), returns the previous
mask, and retains it across fork/exec. `CLONE_FS` shares changes between tasks.
The mask is applied to open/openat/creat, mkdir/mkdirat, regular mknod and pathname
UNIX socket creation; symlinks retain mode `0777`. POSIX/VFS forward explicit
creation permissions to ext2, including mode zero, and stat/fstat/statx report
the actual persisted mode. Existing files are not chmodded by `O_CREAT`.

`access`, `faccessat` and `faccessat2` query the final inode mode with
the backing filesystem identity. A regular file with no execute bit fails
`X_OK` even for root. `faccessat2` accepts `AT_EACCESS`, `AT_EMPTY_PATH`
and `AT_SYMLINK_NOFOLLOW`. These queries do not grant access to a later
operation. The reported ID inside a user namespace does not affect this check.

A credentialed loader open checks execute permission on the resolved inode
and keeps the read description private to Alter. Prepared root filesystems
use the same operation for UID 0. The filesystem returns the size and
versioned inode identity in that reply, avoiding a separate stat on a
cache hit. An inode with no usable version is ineligible for reuse.
An older server can reject the extra output before opening the file.
Alter then requests the same rooted execute check with the same IDs and
queries the opened description. A lost reply never triggers a retry.
Cache hits require a matching version. The executable, reopened script
header, shebang interpreter and PT_INTERP all use the task's backing
permissions.
Removing the applicable execute bit makes a later exec fail with `EACCES`.
Ordinary reads and private mappings retain their own access checks.

`chown`, `lchown`, `fchown` and `fchownat` update the ext2 inode owner.
The UID and GID are independent 32-bit fields. A value of -1 preserves
that field. The *at operation accepts `AT_EMPTY_PATH` and
`AT_SYMLINK_NOFOLLOW`. Open descriptors continue to refer to the same
inode after unlink. Ordinary files lose set-user-ID on an ownership update,
and lose set-group-ID if the group execute bit is set. This metadata change
does not change the identity of the calling task.

`chmod` follows symlinks; `fchmod` updates the actual open inode, including
read-only descriptors, dup/hard-link aliases and unlinked-but-open files.
`fchmodat` uses the Linux **three-argument syscall** ABI; only `fchmodat2`
reads flags. Relative dirfds remain inode-based after rename. `fchmodat2`
supports `AT_EMPTY_PATH` and `AT_SYMLINK_NOFOLLOW`; changing a symlink's own
mode returns `EOPNOTSUPP`. Mode bits `07777` are persisted without applying
umask or changing file type, reported by stat/fstat/statx and flushed by the
existing ext2 writeback/fsync path. Open-inode/handle caches update immediately.
Readonly execution contexts return `EROFS`, invalid FDs/flags return
`EBADF`/`EINVAL`, and personality-owned virtual mounts are not chmodded.
Personality-local FD types return `EOPNOTSUPP`. The owner may change
permissions and make permitted group changes. Set-ID bits do not change
credentials at exec. Inode ctime maintenance remains unsupported.

`flock` supports shared/exclusive locks, unlock, nonblocking contention and
blocking waits interrupted by signals (including `SA_RESTART`). Locks are
advisory, keyed by inode and owned by POSIX open-file descriptions: dup, fork
and transferred descriptions share the lock until unlock or final close.
Release notifications wake Alter waiters without polling or blocking POSIX's
server loop. This backend covers POSIX-backed regular files and directories;
personality-local descriptor kinds currently return `EOPNOTSUPP`.

### File allocation

`fallocate` (x86_64 285 / AArch64 47) reserves real initialized ext2 blocks or
memfd pages, with mode zero or `FALLOC_FL_KEEP_SIZE`. Existing bytes and the open
file cursor are preserved; repeated reservations reuse allocated storage.
Ordinary reservations grow EOF as necessary; KEEP_SIZE leaves it unchanged.
Storage exhaustion returns `ENOSPC`, unsupported range transformations return
`EOPNOTSUPP`, and oversized ext2 ranges return `EFBIG`. Growth into a leased
partial EOF page returns `EBUSY`, as for `ftruncate`.

### File-cache advice

`fadvise64` (x86_64 221 / AArch64 223) accepts NORMAL, RANDOM, SEQUENTIAL,
WILLNEED, DONTNEED and NOREUSE. These are advisory no-ops with the current
cache policy, not synchronous reads, writeback, or mandatory eviction. File
contents, offsets and shared file-page leases remain unchanged. Invalid FDs
and POSIX O_PATH files return `EBADF`, pipes return `ESPIPE`, and negative
lengths or unknown advice return `EINVAL`. FD/advice follow the Linux int ABI;
the range remains 64-bit, with zero length, signed offsets and overflow-safe
hint acceptance following [Linux's generic implementation](https://github.com/torvalds/linux/blob/v6.12/mm/fadvise.c).

### io_uring

`io_uring_setup`, `io_uring_enter` and `io_uring_register` implement an
enter-driven shared-ring backend. SQEs are 64 bytes and CQEs 16 bytes, with
acquire/release ring counters, optional SQ arrays, CQSIZE/CLAMP, and at most 256
SQ / 512 CQ entries. `mmap` exposes real shared SQ/CQ/SQE pages; duplicate,
fork and SCM_RIGHTS aliases share ring state. Closing the final FD releases
the ring while existing mappings retain their pages until unmap/exit.

Supported operations: NOP, READ/WRITE, READV/WRITEV, FSYNC, OPENAT, CLOSE,
STATX, EPOLL_CTL, RENAMEAT, UNLINKAT, MKDIRAT, SYMLINKAT, LINKAT and FTRUNCATE.
Read/write operations cover regular POSIX files and memfd, including positioned
I/O and short transfers. The register PROBE operation reports this exact set.
CQ overflow is retained with bounded backpressure rather than dropping accepted
completions. GETEVENTS waits participate in readiness/signals and support a
temporary signal mask; poll/epoll observe completion readiness.

The advertised features are SINGLE_MMAP and NODROP only. SQPOLL/IOPOLL,
registered files/buffers/resource tags, linked/async SQE flags, direct
descriptors, socket/pipe async I/O and closing a ring through a CLOSE SQE are
explicitly unsupported. Libuv versions requiring RSRC_TAGS therefore select
their existing epoll/file-I/O fallback; no unsupported feature is advertised
merely to enable that path.

### Descriptor events

`dup`, `dup2`, `dup3`, `pipe`, `pipe2`, `fcntl`, `ioctl`, `poll`, `ppoll`,
`select`, `pselect6`, `eventfd`, `eventfd2`, `epoll_create`, `epoll_create1`,
`epoll_ctl`, `epoll_wait`, `epoll_pwait`, `timerfd_create`, `timerfd_settime`,
`timerfd_gettime`, `signalfd`, and `signalfd4`. Legacy entry points are provided
where the architecture has them.

`close_range` closes an inclusive range in one request, or marks it CLOEXEC.
UNSHARE makes a private table for a caller sharing CLONE_FILES; failure leaves
the original table and its references intact.

For regular files, `fcntl` supports `F_GETLK`, `F_SETLK`, `F_SETLKW` and their
`F_OFD_*` variants. Traditional locks belong to the file table and are released
when the owner closes any descriptor for the file. OFD locks follow the open
description across dup and fork until the last reference closes. An independent
open can conflict even in the same process. OFD commands require an input
`l_pid` of zero. A conflicting OFD lock reports `l_pid` of -1.

Event counters support semaphore mode, nonblocking I/O, shared dup/fork state,
and blocking read/write through the existing readiness waiters. Epoll supports
level-triggered and one-shot watches, packed architecture-specific user data,
timeouts, and final-close cleanup. Registrations follow the open description
across descriptor reuse. Unix streams and event counters support `EPOLLET`.
Stream notifications coalesce until successful copyout. A partial read
alone does not regenerate a stream edge. Each successful event-counter
write signals interested readers and each successful read signals
interested writers. Delivery rechecks the current input and output mask.
Other edge-triggered providers, exclusive
watches and nested epoll are explicitly rejected. `ppoll`, `pselect6`, and `epoll_pwait`
temporarily install the supplied signal mask while parked and restore it on
completion or signal delivery.
Interest sets are bounded by the 65,536-descriptor guest limit. Alter holds at most
2,048 counter/timer/signal/memory/inotify/pidfd/epoll/ring objects in total and allocates storage only on use.

### File monitoring

`inotify_init`, `inotify_init1`, `inotify_add_watch` and `inotify_rm_watch`
use a filesystem-owned change stream. CREATE, MODIFY, ATTRIB, OPEN, CLOSE,
paired rename cookies, DELETE and watch invalidation include mutations made
by other VFS clients, not just the calling Linux process. Watches follow inode
identity. Poll/epoll, blocking reads, FIONREAD, dup/fork aliases, one-shot watches,
queue overflow and final-close cleanup use the same open description.
ACCESS is explicitly unsupported because cached file reads bypass the provider;
it is not accepted with silently missing events. The shared native queue has
63 usable entries, and each Linux instance retains a bounded 64-event queue.
The read-only files under `/proc/sys/fs/inotify` expose the filesystem's
4,096-watch ceiling (`max_user_watches`), Alter's shared object ceiling
(`max_user_instances`) and the per-instance queue size (`max_queued_events`).
Other clients may consume watches and object slots before these limits.
Renaming onto an existing file replaces its directory entry while open handles
and shared mappings retain the old inode until their last reference closes.

Timer descriptors count missed periodic expirations, support relative and
absolute realtime/monotonic/boottime deadlines, and integrate with the same
one-shot timer and readiness queue used by blocking I/O. Signal descriptors
return Linux 128-byte `signalfd_siginfo` records from the reading task's pending
signals (including its thread group's pending queue). Both descriptor types
share nonblocking state through dup/fork/SCM_RIGHTS. Guest clock-setting is not
implemented, so realtime clock-change cancellation has no producer.

`pipe2` accepts `O_CLOEXEC | O_NONBLOCK`. `FIONBIO` shares the `F_SETFL`
nonblocking implementation, including anonymous pipes used by libuv; each pipe
end's status is shared by its dup/fork aliases, independently of the other end.
`F_GETFL` reports the pipe end's actual access direction and the native terminal's
read/write access. A nonblocking terminal read with no input returns `EAGAIN`
instead of parking the guest event loop.

## Networking

`socket`, `socketpair`, `connect`, `bind`, `listen`, `accept`, `accept4`, `sendto`,
`sendmsg`, `recvfrom`, `recvmsg`, `shutdown`, `getsockname`, `getpeername`,
`setsockopt`, and `getsockopt`.

Supported socket paths include TCP/UDP through `net-server`, raw ICMP used by
`ping`, and read-only route netlink queries used by tools such as BusyBox
`ip a`. `RTM_GETLINK` and `RTM_GETADDR` dumps can be received via `read`,
`recvfrom` or `recvmsg`. They support `MSG_PEEK`, `MSG_TRUNC` and
`MSG_DONTWAIT`. Poll readiness clears when the reply is consumed. There is
one pending dump per socket and no asynchronous route-change feed.

### UNIX domain sockets

`AF_UNIX` supports `SOCK_STREAM`, `SOCK_DGRAM`, and `SOCK_SEQPACKET`, including
`socketpair`, pathname and length-sensitive abstract addresses. Stream/seqpacket
listeners implement a bounded accept backlog. `accept4`, `SOCK_NONBLOCK`,
`SOCK_CLOEXEC`, shared `F_SETFL`/`FIONBIO`, `shutdown`, `getsockname`, and
`getpeername` are supported. A full backlog or data queue parks a blocking caller
on the existing readiness mechanism; nonblocking calls return `EAGAIN`.
Poll/select and epoll observe input, output, half-close and hangup. Unix streams
also support `EPOLLET`, including data queued before accept/registration and
new data appended to an already-readable queue.
`FIONREAD` (`SIOCINQ`) returns the unread byte count for streams and
sequenced packets, or the size of the next datagram. Listeners return
`EINVAL`. Chromium uses this query to synchronize Web Audio buffers.

Local transport is owned by the Alter instance, with no `net-server` round trip.
Forked and independently launched guests managed by that instance can connect.
Abstract names are scoped to the prepared execution context (ordinary guests
share the default context). Pathname binds honor the guest's root, filesystem
credentials and umask. A regular user can rename or unlink their own socket
in a sticky directory. Stat reports `S_IFSOCK`, readdir reports `DT_SOCK`,
rename/hardlink preserve identity, and unlink does not invalidate established
connections. A hidden native FD pins a bound inode until the endpoint is freed,
preventing inode reuse from reconnecting a new pathname to the wrong listener.
Closing an endpoint does not unlink its pathname; a stale socket file must be
removed before binding the same path again.

`sendmsg`/`recvmsg` implement LP64 `SCM_RIGHTS` on all three socket types.
Ancillary queues own file descriptions, not sender FD numbers, so closing a
sender's FD does not destroy an in-flight resource. Regular-file offset/status
state stays shared through native POSIX dup. Receive supports `MSG_PEEK`,
`MSG_CMSG_CLOEXEC` and `MSG_CTRUNC`; undisclosed/truncated FDs are closed, while
copyout failures roll back newly installed FDs without consuming the message.
Plain read discards attached rights. Unreachable cycles of passed UNIX FDs are
traced and collected without retaining peers merely because they are connected.

`read`/`write`, vectored I/O, `sendto`/`recvfrom`, `MSG_DONTWAIT`, record
`MSG_TRUNC`, and `MSG_NOSIGNAL` are supported. Writing a closed stream queues
`SIGPIPE` unless suppressed. Socket options include `SO_TYPE`, `SO_ERROR`,
`SO_SNDBUF`, `SO_RCVBUF`, `SO_ACCEPTCONN`, `SO_PROTOCOL`, `SO_DOMAIN`, and
`SO_PEERCRED`. Peer credentials use the task group's PID and backing UID and
GID translated into the receiver's namespaces.

Limits are 128 local endpoints per Alter instance, 64 KiB queued payload,
256 queued messages and 64 in-flight FDs per receiving endpoint, plus the
256-FD process limit. Buffer options can reduce the payload limit.
Transferable descriptions include POSIX-backed files/directories, pipes, UNIX
sockets, inotify, pidfd, eventfd and epoll. Queued pidfds retain the same process
reference after sender close, as required for D-Bus credential exchange.
The stateless `/dev/null` and `/dev/zero` descriptions are also transferable;
GApplication uses a null-device FD when forwarding an application's command
line to an existing instance. This does not make process-relative virtual
files or native terminals transferable.
Process-relative terminal/evdev/framebuffer/virtual
descriptions and legacy Internet/netlink socket descriptions return
`EOPNOTSUPP` rather than transferring a copy of mutable per-FD state.
Outgoing `SCM_CREDENTIALS` is accepted only for the caller's actual thread-group
PID and visible UID and GID. Forged credentials fail before enqueueing data.
`SO_PASSCRED` enables per-message `SCM_CREDENTIALS` for local sockets. The
sender is the task group that sent the data, even across fork and sender
exit. A stream receive stops at a change of sender when this option is
enabled. Credentials precede any `SCM_RIGHTS` records. Short control buffers
report `MSG_CTRUNC`. This does not implement implicit abstract autobind.
On blocking AF_UNIX streams, `MSG_WAITALL` waits for enough queued data
or returns a short read on EOF, ancillary boundaries or a full receive
queue. Nonblocking and packet sockets retain their normal short reads.

This supplies the stream and FD-passing transport used by the
[Wayland wire protocol](https://wayland.freedesktop.org/docs/book/Protocol.html).
Memfd and shared-anonymous mappings provide the shared buffers used with this
transport. Virtual DRM/KMS and read-only ordinary-file shared mappings are
provided separately; a guest compositor is still needed for Wayland.
A9N and its IPC fastpath are unchanged.

## Memory

`mmap`, `mprotect`, `munmap`, `mremap`, `madvise`, `brk`, and `memfd_create`.

`mlock` verifies that the requested VMAs have RAM backing and populates
missing pages before recording a lock. Alpha has no swap. Locked pages reject
`MADV_DONTNEED` and `MADV_FREE`. VM peers share the locks. A fork with an
independent VM starts without locks. `munlock` and unmap release covered pages.
Moving or extending a locked range with `mremap` returns `EAGAIN`.
The personality still reports an unlimited `RLIMIT_MEMLOCK`.

Private anonymous `MAP_NORESERVE` records a virtual interval and permissions
without allocating RAM, Frame slots or per-page reservation metadata. CPU
faults and checked syscall copies populate missing zero pages after permission
validation and an acknowledged shared-VM stop/resume barrier. `MAP_POPULATE`
retains the eager path. Automatic anonymous mmap placement consults all logical
VMAs, including unbacked reservations. Fork copies the virtual intervals but
only snapshots actual backing; CLONE_VM uses the same table.

On x86-64 an ordinary private anonymous read/write mapping of 1 to 4096
bytes starts with the same demand policy. A successful fault repair lets
the VM populate subsequent one-page allocations immediately. The interval
between samples doubles up to 32 allocations. CLONE_VM peers share one
outstanding sample. Up to 16 intervening insertions or removals outside
its page can preserve it, including coalescing with an adjacent VMA.
Replacing or removing the sampled page drops an untouched sample.
Fork starts a fresh history. The hint affects placement only.
Explicit MAP_NORESERVE, MAP_POPULATE and MAP_FIXED requests keep their
own policies.

For an ordinary private anonymous RW reservation of at least 2 MiB,
the x86-64 fault handler can propose shared zero pages after a pair of
adjacent reads. Forward reads can cover the remainder up to the next
2 MiB boundary. Two descending reads from the high end can cover the
prefix from the preceding boundary through the faulting page. This
leaves the first page read untouched. Alpha checks for existing backing
and installs read-only mappings with copy-on-write. The prefix request
has a separate version probe. If unsupported, the fault uses the ordinary
handler. An ambiguous reply to an actual request cannot be replayed.

Up to four positions can track different parts of one reservation or several
independent reservations. An insertion or unmap outside the original
reservation preserves its positions even if adjacent VMAs coalesce.
An edit that overlaps the reservation retires all its positions.
Other layout changes, including protection edits, clear the whole table.
CLONE_VM peers share the positions. A fork starts with none.
Sequential write faults use a separate table of 16 recent writers
and can request a batch within a 64-page window. Neither hint changes
access checks, the shared VM barrier or Alpha's backing checks. See
[the KVM tests](../../../../../tests/native-performance/alter-isolated-smp.md).

Anonymous protection changes use Alpha's supervised backed-only protection
flag. Absent pages remain absent and acquire their current VMA permissions on
first access; native changes still acknowledge completion and retain rollback.
This is a Userland protocol extension, not a Linux flag or paging policy in A9N.

Regular-file `MAP_PRIVATE` copies the file without disturbing its offset and
zero-fills the final partial page. `MAP_FIXED` replaces overlapping mappings;
`munmap` accepts holes. Ordinary regular-file **read-only `MAP_SHARED`** uses
VFS-owned shared pages, not private copies. Mappings remain valid after FD close,
unlink and fork; native/POSIX writes within the file update existing aliases.
The hidden FD and VFS page leases survive until the last guest alias is removed.
Only accessed pages are acquired from VFS; mapping a large DSO does not eagerly
pin its full contents. CPU read faults and checked syscall copy-in populate the
same coherent pages. Fork retains resident aliases without loading untouched
pages, and protection changes and unmap operate on resident pages only.
`msync` forwards file synchronization to POSIX/VFS, including persistence errors.
The final partial page is zero-filled and `mprotect(PROT_WRITE)` is denied.

The default ext2 service supports writable shared mappings of regular files
opened with `O_RDWR`, both named and unlinked. The range must be inside the
file and non-fixed. On x86-64, mappings above 64 pages pin the first
page and acquire the rest through CPU faults or checked
copies. Other mappings acquire pages up front. The first lease checks the
live inode size and prevents shrink before publication. Page and lease records grow
on demand. The 64-page threshold only selects the population strategy.

Positional and ordinary reads see shared stores through other descriptions.
`msync`, `fsync` and final lease release stage valid bytes through ext2.
Device synchronization also requires a successful barrier. Freeze reports busy
while writable pages remain. A leased inode may grow through `ftruncate`,
`fallocate` or writes. Growth into a leased partial EOF page and shrinking a
leased inode return `EBUSY`. Deferred faults stay within the original mapping.
The optional asynchronous ext2 block reader still rejects writable leases.
File-backed `MAP_PRIVATE|PROT_NONE` remains
unsupported. Ordinary-file truncate/SIGBUS invalidation is not claimed.

Memfd supports sparse read/write, positioned I/O, seek, truncate, basic sealing,
`MAP_PRIVATE` and real `MAP_SHARED`. Shared anonymous mappings use the same
reclaimable backing. Shared aliases reference the same physical pages, including
after fork or `SCM_RIGHTS`; closing a descriptor does not discard live mappings.
Truncation removes pages past EOF from all shared aliases; access past a memfd's
EOF raises `SIGBUS`, and regrowth exposes zeroed data. This EOF handling does not
extend to ordinary VFS file mappings.

`mprotect` changes hardware R/W/X attributes through Alpha. `PROT_NONE` removes
the leaf mapping while retaining its backing, so restoring access, fork and
remap preserve data. Sparse fork copies visit backed pages instead of scanning
every page in a large reservation. Supervisor image/debug copies remain
privileged; checked Linux copyin/copyout refuses inaccessible guest buffers.

VMA metadata grows on demand, without a fixed range-count ceiling. A stable,
heap-allocated header keeps CLONE_VM peers on the same table during growth;
fork copies only live entries. Allocation failures return ENOMEM before
permission changes or mapping splits alter the existing address space.
Small coverage walks retain their allocation-free bitmap path. Metadata is
released with the last VM owner, not embedded in process snapshots or stacks.

## Terminal Applications

The Shell and Alter launchers supply `TERM=nanami-256color` and
`COLORTERM=truecolor`; Alter also supplies `TERMINFO=/usr/share/terminfo`.
New rootfs images include matching terminfo with 256-color foreground/background,
default-color reset, background-color erase and alternate-screen support, along
with the implemented cursor, scrolling, text-attribute and cursor-key sequences.
Neovim detects RGB support from COLORTERM; ncurses can use the indexed palette
through terminfo. The legacy monochrome `vt100` entry is retained for explicit
compatibility use. Neither entry claims unsupported DEC line drawing, blink,
function keys or a complete xterm implementation.

Rebuild an existing rootfs explicitly to install the new entry: recompiling
Alter alone does not change an existing filesystem image. Use a separate rootfs
path to preserve guest data; `--rebuild-rootfs` replaces that image's contents.

### Unix98 pseudoterminals

`/dev/ptmx` allocates a master with a locked `/dev/pts/N` slave. The personality
provides `TIOCGPTN`, `TIOCSPTLCK`, `TIOCGPTLCK` and `TIOCGPTPEER`, including
sign-extended libc ioctl commands. Numeric slave paths and directory entries
are local to the prepared rootfs execution context. `/dev/tty` opens the task's
actual controlling PTY; the launcher's GUI terminal remains independent.

PTY open descriptions share status flags through dup/fork/SCM_RIGHTS, while
CLOEXEC remains per descriptor. Termios, window size, input/output queues and
foreground group belong to the pair. Canonical input supports record boundaries,
partial reads, erase/kill/word erase, quoting and one-shot VEOF. Raw reads support
all four VMIN/VTIME combinations. Common input/output translations, echo,
software flow control, flushes, packet mode and input/output queue queries are
implemented. TCSETSW/TCSETSF and tcdrain wait for queued output to drain without
blocking Alter's server loop. Unsupported requests return an error.

Blocking I/O, poll/select and level-triggered epoll use the existing readiness
and one-shot timer machinery; there is no periodic PTY polling or additional
service RPC. Ctrl-C/quit/suspend target the PTY's foreground group; changing
window size sends SIGWINCH only when the value changes. Background reads and
terminal-setting operations enforce SIGTTIN/SIGTTOU, with blocked/ignored
signal and orphaned-group handling. TOSTOP also applies to background writes.

Final master close removes the slave pathname, sends SIGHUP/SIGCONT, detaches
the controlling terminal, and wakes readers/writers. Queued slave input drains
before EOF; writes to a hung-up slave fail with EIO. After the last slave closes,
the master drains pending output and then reports EIO/POLLHUP. Ancillary queues
keep passed descriptions alive until received or discarded. Storage is bounded
to 32 live pairs, 32 KiB per direction and a 4096-byte canonical line, allocated
only for opened PTYs. Line editing is byte-oriented; legacy BSD PTYs, TIOCSTI,
alternative line disciplines and hardware serial/modem controls are not emulated.

Static Neovim's `:terminal /bin/busybox sh -i` uses this path unchanged. When
BusyBox is packaged, xtask supplies `/bin/sh` and `/usr/bin/sh` hard-link aliases
only where no explicit shell exists; it does not copy the binary again or
replace shells provided by payloads/overlays. Existing images need an explicit
rootfs rebuild to acquire these aliases. This does not change Negoto's separate
OCI console-socket/PTY allocation policy.

## Processes and Execution

### Memory advice and residency

`madvise(MADV_DONTNEED)` retires resident private anonymous mmap/brk/stack
backing under the shared-VM stop/resume barrier, keeping VMAs and permissions.
Subsequent access obtains fresh zeroes; untouched virtual holes are not walked
or populated. Fork siblings retain their own references and previous contents.
Mapping origin survives split/protect/fork; file/shared/device ranges return
`EOPNOTSUPP` before any discard. Private file reload is not implemented here.
`MADV_FREE` may retain anonymous data; ordinary optimization hints remain
advisory. Unsupported prefault/eviction operations return `EOPNOTSUPP` rather
than reporting completion without doing it.

`mincore` returns one residency byte per page using bounded, read-only Alpha
queries. Retained deferred and PROT_NONE RAM counts as resident; a logical
reservation alone does not. Inspection does not allocate or populate target
pages. The bitmap describes backing held by Alpha, not unrelated VFS cache
pages which have not been attached to the process.

`get_mempolicy` exposes one NUMA node (0) even on SMP guests. The default
task and address policies have an empty mask. `MPOL_F_MEMS_ALLOWED` returns
bit 0, and `MPOL_F_ADDR | MPOL_F_NODE` returns node 0 for readable mappings.
The query does not set a placement policy or migrate pages.

`sync_file_range` validates Linux ranges/flags and forwards regular-file data
writeback through POSIX/VFS to ext2. Only dirty data blocks in the page-rounded
range are submitted; holes, metadata and unchanged already-submitted blocks
are skipped. Device requests complete synchronously, so WRITE can block and
WAIT flags observe completed requests/errors. Dirty ownership is retained
until ordinary fsync/sync commits its data-before-metadata barriers. This does
not imply metadata durability, a device FLUSH, or a mount-wide fsync per call.
RAM files have no device writeback. Alpha, Alter, POSIX and ext2 must be updated
together for the new user-level service requests; the Kernel ABI is unchanged.

The supervisor's parsed executable cache is heap-owned. Runtime construction
does not retain the cache's metadata table both in its return value and in its
caller's bounded native stack frame.

### Process inspection

Opening `/proc/self/fd` or `/proc/thread-self/fd` and using `getdents64`
lists the current caller's open descriptor numbers as links. Enumeration
resumes at the next descriptor number even across holes and closes.
`readlink` and `readlinkat` on `/proc/self/fd/N` and `/proc/thread-self/fd/N`
resolve the caller's live POSIX-backed files and directories within the guest
root. Rename follows the linked directory entry. A closed or unlinked entry
returns `ENOENT`. This does not implement opening paths through FD links.

The personality-owned `/proc` enumerates numeric thread-group directories from
Alter's managed process table, limited to the caller's execution context. It
provides `stat` (the 52-field Linux layout), `status`, `cmdline`, `comm`, `statm`, `maps`,
`exe` readlink and `task/<tid>` views, plus `/proc/uptime` and `/proc/stat`.
The latter exposes native online CPUs and context-local runnable tasks;
CPU-time fields are unmeasured zeros, not utilization data. `/proc/self` selects
the calling thread group. Directory FDs retain their selected PID across fork;
`openat`, metadata lookup, short reads, EOF and directory-cookie seeking use the
same process-backed objects. Reaped subjects disappear rather than exposing
another execution context.

`maps` streams address-ordered logical VMAs and current permissions, including
nonresident reservations and shared-object boundaries/offsets. It supports
glibc's main-thread stack discovery without committing sparse pages. Private
copied file mappings do not retain source pathnames/offsets and are represented
as anonymous backing; no file identity or residency is fabricated. Reads have
no fixed row/total-byte ceiling and can resume within a row.

BusyBox `ps` can enumerate these views. Thread-aware builds can use the `task`
directories; the availability of `ps -T` also depends on BusyBox's build options.
[`cmdline`](https://man7.org/linux/man-pages/man5/proc_pid_cmdline.5.html)
reads the original argument string range recorded at launch or exec.
Fork inherits these bounds. Changes to the strings are visible, including
empty arguments and embedded NULs. Reordering or clearing the argv pointers
leaves that range intact. If the last argument's terminating NUL has been
overwritten, the process title ends at the first NUL or one page, bounded
by the end of the initial environment.

State, parent/group/session IDs, terminal,
thread count and virtual mapping size come from Alter state. Start time is
sampled from the monotonic timer at task creation and preserved across exec.
The initial proc mount uses outer PIDs and shows each task's nested IDs
in `NSpid`. The namespace reaper sees its own PID as 1. Other tasks keep
their non-recycled Alpha numbers. A9N does not export CPU time, fault
counters, resident-page accounting or aggregate idle time. Required counter
fields in proc stat are zero. `VmRSS` is omitted from `status`.

### Task lifecycle

`clone`, `clone3`, `fork`, `vfork`, `execve`, `wait4`, `waitid`, `exit`, `exit_group`, `getpid`,
`getppid`, `gettid`, `set_tid_address`, `set_robust_list`, `setpgid`,
`getpgid`, `get_robust_list`, and `kill`.

`CLONE_VM` creates a suspended raw A9N task referencing the existing AddressSpace,
then installs its registers, stack, TLS and TID pointers before resuming it.
`CLONE_FILES`, `CLONE_FS`, `CLONE_SIGHAND`, `CLONE_THREAD`, `CLONE_SETTLS`,
parent/child TID writes and child-clear-tid are supported on this path.
Threads share VMA/FD/cwd/disposition state as requested, but retain independent
signal masks, targeted pending signals and alternate stacks. `getpid` returns
the thread group ID; `gettid` returns the native task ID. `exit` drops one task;
`exit_group` stops the other group members. Threads are not individual wait4
children. VM/frame arenas outlive the original task until their last user is reaped.

An instance can track up to 448 tasks, including threads, subject to native
task, VM and memory limits. Independent launches use the original 192 root
slots (40–231). When these are full, fork and clone can use another 256
slots in a supervisor-owned capability node. Alpha creates this node on
demand in empty slot 232. An occupied slot or a server without the new
option fails the request. The child receives no access to that node.
Vacancies are reused before the active table grows.

`CLONE_VM | CLONE_VFORK`
supports libc `posix_spawn` from either the leader or a worker, including while sibling
threads are alive. The `vfork` syscall uses this same shared-VM path, including
for multithreaded parents, rather than copying the parent's private mappings.
Only the calling task waits; its sibling threads remain runnable.
Exec/exit wakes the exact spawning thread before another
thread can reap the child. The child has independent file/signal tables and exec detaches
only its address-space alias, without revoking the parent's VM. Other exec of a
still-shared VM or from a non-owner raw task is rejected. `clone3` decodes the extensible
64/80/88-byte clone_args ABI, checks unknown trailing bytes, translates stack
base/size and architecture-specific TLS/TID arguments, and uses the same real
fork/shared-VM implementation. User and PID namespaces support the subset
below. CLONE_PIDFD, set_tid selection, cgroup selection and other namespace
types remain unsupported. Unknown clone features retain `ENOSYS`. No private
copy is advertised as a shared-VM vfork. `CLONE_SYSVSEM` is
accepted for libc thread creation; there is no System V semaphore backend.

`pidfd_open` creates a CLOEXEC process reference within the caller's execution
context; poll/epoll report exit and retain hangup after reaping. `waitid` supports
P_ALL/P_PID/P_PGID/P_PIDFD, WNOWAIT and nonblocking waits. A parked wait keeps
the target resolved at entry across pidfd replacement or a change of the
caller's process group. A new call resolves its arguments again. `pidfd_send_signal`
supports flags zero and a null siginfo pointer; other siginfo forms are rejected.
If a worker dies from a fatal signal, the waitable group leader carries that
signal even if the leader previously exited. Explicit `exit_group(139)` remains
a normal exit with status 139, not death by signal 11.

`getpriority`/`setpriority` retain nice values across fork/exec and apply them
to native task priorities. `sched_getattr` and `sched_setattr` use the same
per-thread values and support the 48 and 56 byte Linux layouts for SCHED_OTHER.
`sched_getscheduler` also reports SCHED_RESET_ON_FORK. New tasks start with
this flag clear. The guest lacks CAP_SYS_NICE, so it cannot increase priority,
enter a real-time policy or clear the flag on an existing task. Utilization
clamps, batch, idle and deadline scheduling are unsupported.

### Exit and local IPC diagnostics

Exit diagnostics are off by default, including nonzero exits, signals and
native status observations. Use `alter -d` or syscall tracing (`-t`) to enable
them. `pid` identifies the initiating task (TID). Match `tgid` to the
guest process ID and `image` to the bounded executable label. Synchronous faults
include the PC, fault reason, address (PC for non-memory faults) and architecture
code. A termination at syscall return reports the syscall number instead of a
fault address. A native status observation does not imply a Linux signal.

`last_syscall` is the most recent syscall recorded by the supervisor before
exit, including a parked call; `-1` means none. It excludes the terminating
`exit` or `exit_group` and calls handled entirely by the UtD receiver.
Only `-t` reports the previous return value.

With diagnostics enabled, AF_UNIX streams and sequenced packets log EOF,
`EPIPE` and `ECONNRESET` once per endpoint and event, including resets
consumed through `SO_ERROR`. An untraced holder of the same socket does
not consume the first report. The setting does not change return values,
readiness or delivery of `SIGPIPE`.
The socket and peer IDs identify endpoints, not processes. The FD is the
original syscall argument even when a parked FD has since been reused.
An error or EOF alone does not establish why the peer closed.

For disconnects, use `alter -d` or `-t`. For a context launched
by negoto, set `NANAMI_LINUX_EXIT_TRACE=surf,WebKitWebProcess` **at build time**.
The filter enables exit and disconnect diagnostics for exact image labels.
`1` selects all images. Explicit debug and trace modes work independently
of this filter.

### Task identity and control

Prepared Linux trees keep per-task real, effective and saved IDs across
fork. Direct exec of a versioned root-owned regular ELF may honor the
file's set-ID bits when group and other write permission are both clear.
The mode and ownership come from the open that supplied the ELF bytes.
Scripts, nested user namespaces and `no_new_privs` suppress this transition.
Exec copies effective IDs to saved IDs, reports real and effective IDs
separately in the auxiliary vector and sets `AT_SECURE` when they differ.

`setuid`, `setgid`, `setreuid`, `setregid`, `setresuid` and `setresgid`
support temporary switches and permanent drops within a prepared tree.
Guest root can install up to 16 supplementary groups. `getgroups` and
proc status report them. `setfsuid` and `setfsgid` only return the
current effective ID. The native POSIX session retains its original IDs.

`CLONE_NEWUSER` and `unshare(CLONE_NEWUSER)` create a guest user namespace
in a rooted context. The UID and GID maps support one ID apiece. GID map
installation requires writing `deny` to `setgroups` first. Unmapped IDs
have overflow values. Stat ownership, process IDs, proc status and socket
credentials reflect the relevant namespace. The backing filesystem IDs
stay unchanged even for a task mapped to UID 0.

The only namespace capabilities are CAP_SYS_CHROOT and CAP_SYS_ADMIN.
`capget` reports the task's sets and `capset` cannot restore dropped
permitted bits. A CLONE_FS helper can use `chroot` to confine the shared
root and cwd to its own `/proc/self/fdinfo`. General disk roots are unsupported.
`CLONE_NEWPID` requires a new user namespace in the same clone or
CAP_SYS_ADMIN in an existing guest user namespace. PID translation covers
parent and child IDs, signal targeting, pidfds and waiting. Namespace init
adopts orphans. Its exit terminates remaining members. User and PID nesting
are each limited to 32 levels. Mount and network namespaces remain
unsupported. These interfaces do not provide Linux-equivalent isolation.

`name_to_handle_at` reports EOPNOTSUPP for an existing object, and
`open_by_handle_at` denies access without CAP_DAC_READ_SEARCH. Exportable VFS
handles are not fabricated.

`prctl` implements PR_SET_NAME/PR_GET_NAME with a separate 16-byte per-task
comm, including truncation, NUL padding, fork inheritance and exec reset.
Procfs stat/status/comm reflect this name without changing executable identity.
PR_SET_NO_NEW_PRIVS/PR_GET_NO_NEW_PRIVS store an irreversible flag inherited
across fork, clone and exec. The flag prevents set-ID transitions during
exec. File capabilities remain unsupported.
PR_SET_KEEPCAPS/PR_GET_KEEPCAPS store a flag inherited at fork and cleared at
exec. This flag does not grant native authority or add permitted capabilities.
It permits iputils' empty-capability setup.
After `PR_SET_NO_NEW_PRIVS`, `seccomp(SECCOMP_SET_MODE_FILTER)` or
`PR_SET_SECCOMP` can install a verified classic BPF program. Filters run
before dispatch, including for locally eligible UtD calls. Fork and clone
inherit the chain, exec keeps it, and TSYNC checks for divergent peers
before changing any thread. `PR_GET_SECCOMP` reports the active mode.
`SECCOMP_GET_ACTION_AVAIL` reports support for ALLOW, ERRNO, TRAP and
KILL_PROCESS. The verifier accepts constant returns for these actions.
Strict mode, thread-only kill, trace, logging and user notification are
unsupported. Installing filters does not create a user namespace or
change the POSIX session identity.

### System V shared memory

`shmget`, `shmat`, `shmdt` and `shmctl` provide execution-context-scoped shared
RAM, including IPC_PRIVATE, keyed lookup/IPC_CREAT/IPC_EXCL, IPC_STAT, IPC_SET
of root-owned permission metadata and IPC_RMID. Segments start zero-filled;
multiple attachments and fork aliases refer to the same backing pages.
IPC_RMID removes the key immediately and retains attached pages until the last
detach. Partial munmap preserves attachment identity, and shmdt removes only
the remaining segment pieces, not replacement VMAs. Exec/exit detach mappings;
the last task leaving a context reclaims its remaining segments.

SHM_RDONLY prevents later mprotect from adding write access; SHM_RND and SHM_EXEC
are recognized. Explicit attachment addresses must be free and within Alter's
tracked reservation range (0x100000000..0x400000000000). SHM_REMAP, huge pages,
locking, SHM_INFO/SHM_STAT and mremap of attachments are rejected. Limits are
32 MiB per segment, 64 MiB per context and the existing 256-object server budget.
This supports X11 MIT-SHM without changing the Kernel or copying pixel buffers
between private guest snapshots.

### Dynamic executables

Rootfs launch and `execve` accept `PT_INTERP`. Alter maps the interpreter's
`PT_LOAD` segments, enters its entry point, and supplies the main executable's
`AT_PHDR`/`AT_PHNUM`/`AT_ENTRY` plus the interpreter's load bias in `AT_BASE`.
The guest linker performs relocation, DSO loading, TLS setup, and `dlopen`.
For ELF files, `execve` preserves the supplied `argv[0]`; missing interpreters fail before
replacing the running image or closing its `CLOEXEC` descriptors.
Scripts follow their `#!` interpreter with one optional unsplit argument,
the script filename and original arguments after `argv[0]`. Headers are bounded
to 256 bytes and interpreter chains to five. `AT_EXECFN` retains the original
script filename. The default Debian terminal's Perl wrapper uses this path.

Supply matching-architecture loader/libc files at their Linux paths under
`/alter/linux`, e.g. `/alter/linux/lib64/ld-linux-x86-64.so.2` and
`/alter/linux/lib/x86_64-linux-gnu/libc.so.6`. `LINUX_ROOTFS_DIR` adds a regular
file/directory tree to the filesystem image without overwriting seeded files.
This is not arbitrary-distribution compatibility: interpreter images must be
`ET_DYN`, at most 16 MiB, and must not overlap the executable. Initramfs-name
launches and the FreeBSD personality do not gain dynamic-loader support.
See `tests/alter-linux/README.md` at the repository root for reproducible tests.

## Time, Signals, and Scheduling

`time` (x86_64), `gettimeofday`, `clock_gettime`, `clock_getres`, `nanosleep`, `clock_nanosleep`,
`setitimer`, `rt_sigaction`,
`rt_sigprocmask`, `rt_sigsuspend`, `sigaltstack`, `sched_yield`, `sched_getaffinity`,
`sched_setaffinity`, `getcpu`, and `futex`.

Automatically placed Linux tasks can use all online Nanami CPUs (up to
64). An explicitly fixed initial placement restricts the task to that
CPU. `sched_setaffinity` intersects the requested mask with the allowed
set and returns EINVAL for an empty result. Alpha moves the stopped
task if necessary. Fork and clone inherit the mask before the child's
first instruction and exec preserves it. Targets must be live tasks
in the same rootfs session.

The raw `sched_getaffinity` syscall accepts a whole number of 64-bit
words. It returns 8 and writes only the first word. Alpha supplies a
supervised mask at launch and the creating thread passes it to its
children. Both the controller and the local receiver can reuse a confirmed
mask. Updating a sibling revokes its receiver before changing the mask.
A blocked sibling stays blocked. If the mask is unknown, the next
affinity query asks Alpha.

Process and task `status` files show confirmed masks in `Cpus_allowed`
and `Cpus_allowed_list`. They omit these lines while the mask is unknown.
Field 39 in `stat` reports the CPU last assigned to the task, or zero
when an older Alpha supplies no placement.

The read-only files `online`, `possible` and `present` under
`/sys/devices/system/cpu/` report all CPUs on the machine. For example,
four CPUs give `0-3` followed by a newline. CPU IDs remain fixed for the
boot, so `offline` contains only a newline. Narrowing a task's affinity
changes its allowed list and leaves these machine-wide sets unchanged.
This interface covers the CPU lists only. Per-core topology, frequency
and hotplug controls are unavailable.

`getcpu` returns the calling task's current Nanami CPU and NUMA node 0.
Both 32-bit outputs are optional. Alpha reports the selected CPU when
it seals, creates or moves the task. The query needs no additional IPC
to Alpha and leaves any legacy cache argument untouched.

`sched_yield` (x86_64 24 / AArch64 124) returns zero through the existing fault
reply, which resets the caller's quantum and enqueues it at the tail of its
CPU's priority queue. Same-CPU scheduling selects queued peers before the
caller; cross-CPU replies retain the existing reschedule-IPI behavior. Without
a peer it may run again immediately. This needs no timer, sleep, extra yield
by the Alter server, or new Kernel operation.

`time` returns 64-bit Unix seconds and optionally stores the same value through
`tloc`, using the same RTC epoch anchor and fresh monotonic sample as
`gettimeofday`/`CLOCK_REALTIME`. AArch64 has no separate `time` syscall; its libc
uses `clock_gettime` instead.

`clock_getres` reports the timer backend's resolution for the implemented
clocks and accepts a NULL result pointer. The x86_64 vDSO exports
`__vdso_clock_getres@LINUX_2.6` with the verified continuous nanosecond
timebase. For IDs 0 through 9 the vDSO and the direct syscall
can report 1 ns without reading the current counter. Other providers
retain the frequency query. See the [clock tests](../../../../../tests/native-performance/guest-vdso.md).

`CLOCK_THREAD_CPUTIME_ID` (3) reports a virtual CPU time estimate. Alter
counts intervals when the calling thread can run, starting at its first
successful resume. Parked I/O, futex waits, sleeps and signal stops do not
accrue time. The thread keeps its balance across exec. New threads start
at zero. Each CPU divides elapsed time among its runnable guests in
the highest active native priority class. Nice values 0–4, 5–9, 10–14
and 15–19 use native priorities 4 through 1 respectively. A migration
or class change closes the old interval and opens the new one at the
same timestamp. For a legacy Alpha with no CPU assignment, all tasks
of unknown placement share a single estimate regardless of priority.

Alter refines the equal split for short chains of single private futex
wakes. Suppose A wakes B, then B wakes C within 4 ms while A remains
runnable. B has already run even if A is still queued for its return
from the first wake. When these three threads share a process, CPU and
priority class, and A and B are the only runnable peers of C in that
class, Alter credits B with A's unreported share of their overlap.
This leaves the group total unchanged. Any intervening CPU clock
observation, other resume, stop of A or B, migration or change of class
breaks the chain. Native preemption can still affect the estimate.

On x86-64 with a validated continuous HPET, the fixed-affinity supervisor
records up to 16 nearby stops and resumes between timer reads. A local
counter supplies the relative position of each transition between two
measured times. It never supplies a clock frequency or a timestamp to the
guest. A full buffer or a gap of more than 1,048,576 local ticks forces a
fresh sample. Alter settles pending transitions before changing a live
thread's placement or priority, reusing its slot or reporting CPU time.
Every CPU clock query still samples the timer. If an endpoint is lost,
Alter applies the changes without charging the unmeasured intervals.
Other timer sources retain the per-transition reads.

The estimate covers tasks managed by the same Alter supervisor.
It cannot observe individual native scheduler switches, short-lived
preemption or time spent in other services. Do not use it for resource
limits or utilization measurements. `getrusage` returns EOPNOTSUPP for
SELF, CHILDREN and THREAD because it requires separate user and system
time. Invalid selectors return EINVAL.

`CLOCK_PROCESS_CPUTIME_ID` (2) sums the same estimates across the calling
thread group at one sample time. It retains the time of exited and reaped
threads, excludes other processes sharing the VM, and starts at zero for
a new process. An exec within the same process preserves the balance.

`clock_gettime` and `clock_getres` also accept the signed Linux scheduler
clock IDs returned by `pthread_getcpuclockid` and `clock_getcpuclockid`.
Thread clocks are visible within the caller's thread group. Process
clock probes require a process leader in the same execution context.
On each query Alter resolves the encoded PID or TID in the caller's PID
namespace. ID 1 selects that namespace's init. A hidden task or a reaped
target returns `EINVAL` before sampling the timer. Separate user-only and
profiling clocks remain unsupported.

`clock_nanosleep` supports relative and absolute waits against `CLOCK_REALTIME`,
`CLOCK_MONOTONIC`, and `CLOCK_BOOTTIME`, sharing the existing one-shot alarm and
park/resume path with `nanosleep`. Known clocks without a sleep backend return
`EOPNOTSUPP`; invalid IDs and the calling thread's CPU clock return `EINVAL`.
Successful waits leave `remain` untouched. Signal interruption and clock-setting
semantics remain bounded by the existing signal/clock implementation.

Futex `WAIT`, `WAKE`, `WAIT_BITSET` and `WAKE_BITSET` use parked waiters,
bitsets and deadlines. Private keys combine the address space and address.
An unflagged wait on an anonymous page uses a separate queue even at the
same address. Shared memfd keys identify the backing object and byte offset
across aliases. The original `futex` syscall treats the wake count as a signed
32-bit integer. A nonpositive count wakes one matching waiter if present.
See the [wake tests](../../../../../tests/alter-linux/README.md#private-futex-wakeups).

Exit clears child TIDs and wakes joiners. Robust-list cleanup atomically sets
`OWNER_DIED` only for locks held by the exiting TID and wakes their waiters.
PI and requeue operations remain unsupported. Relative timed waits interrupted
by a signal return `EINTR` without a `restart_syscall` restart block.

Thread groups share process-directed pending signals and interval timers.
`tgkill` and `rt_tgsigqueueinfo` target a single thread. Both the group
and thread IDs must resolve in the sender's PID namespace. The latter call
preserves the caller's siginfo payload and takes the signal number from
the syscall. A thread can re-deliver its own original signal. Requests
with a nonnegative signal code or `SI_TKILL` for a different task fail
with `EPERM`, including within a thread group. See the
[Linux signal dispatch rules](https://github.com/torvalds/linux/blob/v6.12/kernel/signal.c#L3858-L3880).
A signalfd can consume eligible thread-local and group-pending records. On x86_64 a normal handler return restores x87,
SSE and AVX via the guest trampoline, even with `SA_RESTORER`. Direct
`rt_sigreturn` bypassing that trampoline does not import a replacement
`fpregs` pointer. AArch64 FPSIMD records, full Linux credentials and full
scheduling policy support are outside this personality's current scope.

## Identity and System Information

`getrandom` uses the Alter supervisor's hardware-seeded ChaCha20 generator,
not a per-guest or fork-copied byte pattern. On x86_64, CPUID gates RDSEED
(preferred) or RDRAND; only successful 64-bit samples are accepted, with bounded
retries and rejection of obvious stuck values. No clock/PID/address fallback
is credited as entropy. AArch64 RNDRRS is available only when the compilation
target explicitly guarantees FEAT_RNG; otherwise the source is unsupported.
Hardware/firmware and hypervisor RNG correctness remain platform assumptions.

Each fill replaces its key with private, unreturned ChaCha20 output. After
1 MiB the generator attempts to mix fresh hardware input with its retained
secret; temporary reseed failure keeps the already seeded generator usable.
Seed temporaries use zeroize. Initial launch and exec also obtain fresh
16-byte AT_RANDOM data from this supervisor-owned source.

The syscall validates NONBLOCK/RANDOM/INSECURE flags and the writable output
range, and returns at most 256 bytes per call; callers must honor short reads.
INSECURE does not enable a weaker generator. Before successful seeding, absent
hardware returns ENOSYS, exhausted NONBLOCK retries return EAGAIN, and a failed
blocking hardware acquisition returns EIO. Read-only `/dev/random` and
`/dev/urandom` expose the same generator, with Linux character-device numbers
1:8 and 1:9. Reads validate writable output and honor short reads; NONBLOCK
seed failure returns EAGAIN, and an unsupported hardware source returns EIO.
Writable opens are rejected rather than claiming to mix caller-supplied seed.
There is no asynchronous pool-initialization wait; unsupported CPUs also fail guest
launch/exec rather than receive fixed stack canaries. No Kernel API is added.

`uname`, `getcwd`, `chdir`, `getuid`, `geteuid`, `getgid`, `getegid`,
`getresuid`, `getresgid`, `arch_prctl`, `getrandom`, `getrlimit`, and
`prlimit64`, and `sysinfo`.

`sysinfo` (x86_64 99 / AArch64 179) writes the 112-byte Linux 64-bit layout,
including zeroed padding. Uptime uses the live monotonic boot clock, rounded
up to seconds as in Linux. Total/free RAM come from Alpha's physical-memory
accounting, with `mem_unit=1`, consistent with `/proc/meminfo`. The process
count is Alpha's live native process/thread count (including native services),
bounded to the ABI's 16-bit field; it is not a PID-namespace or container quota
report. Swap and separate high-memory zones are absent. Load averages and
shared/buffer RAM subdivisions have no accounting provider and are returned
as zero, not synthesized from live-process count or used RAM. Invalid,
read-only and partially unwritable destinations return `EFAULT` through the
existing checked guest copyout; the syscall does not touch host devices.
Layout and rounding follow the [Linux sysinfo ABI](https://github.com/torvalds/linux/blob/v6.12/include/uapi/linux/sysinfo.h)
and [implementation](https://github.com/torvalds/linux/blob/v6.12/kernel/sys.c).

`RLIMIT_NOFILE` reports the current descriptor limit and `RLIMIT_STACK`
reports the mapped stack size. `prlimit64` validates the resource and
target. Thread groups share the file, data and core size limits. Children
inherit these limits at fork. Alter records `RLIMIT_CORE` changes made by
sudo and PAM. It does not produce guest core files. Changes to unsupported
limits return `EOPNOTSUPP`.

When a native [audio provider](../../../../../docs/audio.md) is available,
Alter/Linux exposes `/dev/snd/controlC0`, `/dev/snd/pcmC0D0p` and
`/proc/asound`. ALSA playback supports profile negotiation, interleaved
`write`, `WRITEI_FRAMES`, shared data `mmap` with `SYNC_PTR`, poll, drain
and underrun recovery. There is one playback stream and no capture or mixer.

With an explicit graphics grant, `/dev/tty0`, `/dev/tty1` and `/dev/console`
provide one window-local Linux VT (`VT_*`, `KDGETMODE`/`KDSETMODE`,
`KDGKBMODE`/`KDSKBMODE`, `KDGKBENT`, LEDs and termios). `K_OFF` disables VT
keyboard reads without suppressing evdev; raw scancode mode is not emulated.
Mediumraw keycodes use a US console map. Evdev queries return device properties
and per-session held-key/button state, retained independently of queue reads.
For a graphics session, `/dev/input/event1` reports absolute X/Y in the
fixed framebuffer bounds, with `EVIOCGABS` for the current axes and
relative wheel events. Adjacent unread positions coalesce. Button, wheel
and partial-read boundaries are preserved. Raw input outside a graphics
session keeps relative motion.
`/dev/input/mice`/`psaux`/`mouse` provide PS/2 byte packets,
command acknowledgements and wheel negotiation. `poll`/`select` report queued
input and command-reply readiness. These are not host hardware devices.
Forked X11 clients share the context leader's graphics session. Linux VT
switching is unsupported.

## Explicitly Unsupported

`rseq` currently returns `ENOSYS`. Unknown syscall numbers also return
`ENOSYS`. By default Linux logs the first occurrence of each number below 512
and every higher number. Build with `NANAMI_LINUX_UNSUPPORTED_TRACE=0` for
no such messages or `1` to log every occurrence.

Linux file-permission and credential semantics, file mapping invalidation
and clone/exec combinations have limitations. PI futexes are unsupported.
Packaging a distro rootfs does not imply arbitrary-distribution compatibility.

The dispatch implementation in
`../shared/src/personality/linux.rs` is the canonical source of truth.
