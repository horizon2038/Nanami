# Alter and the POSIX library

## File operations

Alter/Linux and Alter/FreeBSD link
[`nanami-posix`](../../nanami/servers/libs/nanami-posix/src/lib.rs).
Each Alter runtime owns a POSIX context. Linux translates a guest descriptor
to a local POSIX descriptor. A duplicate shares the same open description,
offset and status flags. Close-on-exec belongs to the individual descriptor.
Table lookups, duplication, most seeks and non-final closes are local calls.
There is no POSIX endpoint, message queue or service process.

An OFD byte-range lock in Linux uses the library's open description index
until the last descriptor closes. The library reports this event even if
a temporary read pin still keeps the storage alive. The 4,096-record
limit applies to record locks independently of descriptor numbers.
A whole-file `flock` uses the VFS handle so independent native clients
contend on the same inode.

Only the controller has access to the library. A private UtD receiver can
answer selected queries from its immutable snapshot. It hands calls requiring
the live descriptor table or mutable file state back to Alter.

## VFS transfers

- The context owns local scratch space and a distinct primary VFS window.
  A delegated VFS window can carry data directly between Alter and ext2.
  Linux stages ordinary and vectored writes there when available. Without
  the delegated window, the library copies through the primary VFS window.
- ext2 checks handle ownership, delegation and buffer ranges. Alter keeps
  the offset in its local open description by default. For comparison,
  `NANAMI_READ_CURSOR=1` requests a VFS cursor when supported. Seek and
  read operations on aliases share one position. Positioned I/O leaves
  the offset unchanged.
- With `VFS_FEATURE_READ_REVISION`, the library can keep up to 4 KiB
  from a completed direct read. Reuse requires the same open description
  or a matching inode from current attributes. The requested range must
  fit completely and the second word of the trailer must still equal the
  nonzero revision from that reply. The server revokes the revision before
  changing file contents or publishing a writable mapping. Reads that
  overlap a writable alias receive no revision. Inherited descriptors
  and VFS cursors use the provider.
- For a subsequent adjacent request of 512 bytes to 4 KiB, the library
  can ask for up to eight blocks of that size, capped at 16 KiB. This read
  uses an explicit offset in the primary control window. Only the requested
  bytes go to the direct output. The rest can serve later reads at the
  same revision. A failed speculative read falls back to the exact range.
  Only delivered bytes advance the local cursor. A pread never moves it.
- With a tracked control window, ext2 publishes a revision before any
  directory or inode change. The library compares it on every metadata
  hit and samples it before a miss. Zero disables reuse. The descriptor
  table holds up to 16 cached stat records and the path cache holds eight
  successful resolutions. The latter compares root, credentials, flags
  and path bytes and excludes directory-relative lookups.
- If VFS offers `VFS_FEATURE_OPEN_STAT`, a read-only rooted open can seed
  fstat using the inode already checked for access. This also works for a
  granted read cursor. A malformed prefix never triggers a second open.
- For append, the provider selects EOF and writes a chunk in one dispatch.
  Its reply contains the count and end position. Linux also appends on
  `pwrite64`. On providers without append support the library checks the
  length before writing, leaving a race with concurrent writers.
- The optional file queue lives in the caller. Its operations pin the open
  description across close and reuse. Alter advances VFS completions, copies
  results to guest memory and commits the consumed bytes. An uncertain
  transfer must never be replayed. A failed barrier can follow a committed
  write.
- The native shell's `posixtest` starts a child with a read-only regular
  file. VFS lends its cursor to the child PID. The test checks inheritance
  after unlink, close-on-exec and the parent's position after wait. The
  child opens a replacement file under the original name and requests a
  shared lock. It must see the parent's exclusive lock, receive a VFS
  notification on the parent's final close and then acquire the lock. Repeat
  more than 16 times to exercise recycling of exited VFS peers. Guest fork
  and exec use the personality's descriptor tables.

## Regression tests

```sh
cargo test --release --manifest-path tests/native-performance/Cargo.toml \
    --test posix-io --test linux-queued-io --test ext2-async-read \
    --test posix-rooted-open --test ext2-readonly-open \
    --test ext2-file-versions --test ext2-mapped-pages
```

The host fixtures exercise production library, Alter and ext2 code with
substitutes at the kernel and I/O boundaries. They cover range and ownership
checks, direct and staged transfers, short I/O, append, sync, descriptor
aliases, cursor leases, queue completion, cancellation and error recovery.

For end-to-end testing, follow the
[Debian guest instructions](../alter-linux/README.md#utd-local-syscall-queries).
`posix-reads.c` checks cross-handle and shared-page visibility, child
writes and file replacement. `posix-library.c` checks fork, blocking
flock, descriptor flags, file position, relative opens, rename, truncation,
sync and reads after unlink.
It times 1,024 dup/close pairs, 1,024 seeks, 512 fstats, 512 positioned
reads, 256 read-write open/close pairs and 512 read-only open/fstat/close
sequences per trial. Compare medians on the same guest
with tracing off. The measurements include Linux syscall dispatch and any
required VFS work.

To isolate the allocator's scaling, run the host benchmark below. It
opens local null devices with preflight, then duplicates the first
description as many times as there are opens.

```sh
cargo test --release --manifest-path tests/native-performance/Cargo.toml \
    --test posix-io descriptor_scaling -- --ignored --nocapture
```
