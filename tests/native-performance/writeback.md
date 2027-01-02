# ext2 dirty buffers and durable synchronization

## Periodic device barriers

Periodic FLUSH commands use the device completion port by default. The
block session owner registers a notification slot. USB also offers a separate
2 MiB shared window for periodic writes. The driver copies each extent into
private DMA memory and serializes the command with all other disk access.
A provider with only FLUSH support accepts synchronous writes followed by an
asynchronous barrier. A provider without either feature uses synchronous
writeback. Set `NANAMI_EXT2_ASYNC_BARRIERS=0` to disable periodic submission
or `NANAMI_AHCI_ASYNC_WRITEBACK=0` to disable it on AHCI.

The ext2 server submits coalesced writes. It returns to dispatch with dirty
rows pinned while the device makes them durable. In a mixed batch, the data
fence must complete before metadata submission. A store overlapping unsent
metadata saves its original bytes once, even across repeated overwrites.
The server merges saved bytes with pinned metadata in block order. Saved
versions use at most one transfer window of payload. On allocation failure
or insufficient space the server drains the data fence and submits the
old metadata before modifying the cache. It preserves the store's input in
the shared scratch window. The metadata pass skips later allocations, even
when adjacent on disk. Rewrites of submitted data and unrelated metadata
stay dirty for the next batch without waiting for the first fence. Stores can replace
entries while the last fence is pending. Each replacement drops its old
selection so the earlier completion cannot clean new bytes.

For a batch larger than the USB write window, ext2 pins the unsent suffix
in cache. It copies the next extent after collecting the preceding ticket.
A conflicting store preserves the original bytes once, up to the smaller of
the staging capacity and 1 MiB for this pass. Exhaustion forces a drain
before the store. Under pressure the cache may grow within its existing
reserve without relocating a pinned block. The watchdog probes for a lost
notification after a full interval without progress. This avoids a second
blocking call to a busy provider while completions are arriving normally.

Explicit sync, freeze, reserve exhaustion and range submission drain pending barriers.
A failed write or fence latches an error with its data or metadata stage.
Cache misses that require the same device can still wait.

Run `cargo test --manifest-path tests/native-performance/Cargo.toml --test ext2-async-read`
to exercise the controller with held device completions. The tests cover cache
hits during each fence, scratch preservation, overwrites and failures in both
passes.

## Contract

Regular writes now update ext2's dirty buffers, not the storage medium before
each reply. Close is not a durability barrier. Applications that need confirmed
persistence must use `fsync`/`fdatasync`, `syncfs`, or open with `O_SYNC`/`O_DSYNC`.
The latter two flags currently both request full synchronization. Alter forwards
these through POSIX and VFS; fd ownership and open-file-description sharing
remain enforced. Linux `sync` waits for writeback but returns zero, matching
[Linux's syscall contract](https://github.com/torvalds/linux/blob/master/fs/sync.c).
Use the fd-based operations to observe an I/O error.

The initial implementation synchronizes the **whole mount**, including directory,
inode, bitmap and free-count updates. It is stronger (and potentially more work)
than per-file synchronization. It does not introduce journaling or atomic crash
recovery. Power loss before synchronization can lose recent updates and may
require fsck; even later modifications are not protected by an earlier fsync.
Durability requires a device that correctly implements its flush command.

## Implementation

- `ext2-server/src/block_cache.rs` indexes physical block numbers in a
  B-tree. The initial 1 MiB payload sets the I/O window. A full mount
  adds 8 MiB for short reads and writeback and 6 MiB of clean headroom.
  Dirty pressure can add four 8 MiB chunks. This caps block payload at
  47 MiB and dirty payload at 32 MiB, with index and slot metadata extra.
  Smaller mounts and failed growth retain ordered pressure writeback.
  CLOCK evicts only clean entries. `cache_payload.rs` handles runs that
  cross allocation boundaries without moving existing block data.
- `block_io.rs`: reads, including mixed multi-block reads, see dirty buffers.
  Cache misses are batched with explicit shared-buffer offsets. Pressure flushes
  preserve the caller's staged payload/metadata, even on failure.
- `writeback.rs`: ext2 itself owns the flusher. The first dirty request arms a
  one-shot notification for approximately one second later; subsequent writes
  do not postpone it. Clean idle filesystems do not poll or rearm the timer.
  Existing platform timer drivers are unchanged. Without a timer, or if arming
  fails, writeback completes synchronously at the request boundary.
- Dirty blocks are sorted and coalesced up to the block IPC transfer limit
  (currently 16 KiB): data writes, FLUSH, metadata writes, FLUSH. There is no
  per-block FLUSH. Empty phases and already-clean synchronizations issue no I/O.
- Short writes, WRITE failures and FLUSH failures retain dirty buffers and latch
  a mount-wide error. They are not replayed. Further modifications and fd-based
  synchronization return errors; the server must be restarted/remounted after
  fixing the device. This is deliberately conservative, not per-inode errseq.
  Read-only opens (including compound opens used by HTTP and POSIX), reads and
  metadata queries remain available. Only CREATE/TRUNCATE opens are gated as
  modifications, including while storage is frozen for shutdown.

`nanami-info storage` reports whether writes are enabled, shutdown freeze state,
retained dirty blocks, and the first failed data/metadata WRITE or FLUSH. WRITE
failures include the filesystem block range. This query does not issue disk I/O,
clear the error or retry uncertain writes. It is usable without a serial port.

Directory creation/removal and cross-parent rename maintain parent link counts
and the block group's allocated-directory count. Final inode release clears its
live inode contents before releasing the bitmap bit; otherwise fsck can mistake
the freed inode for an orphan. These updates do not add crash atomicity.

Block WRITE now means device acceptance, not media persistence. Rebuild the SDK,
ext2 and drivers together. Explicit FLUSH uses USB SYNCHRONIZE CACHE (IMMED=0),
AHCI FLUSH CACHE [EXT], or negotiated virtio-blk FLUSH. A virtio device without
FLUSH or CONFIG_WCE uses the specification's writethrough mode. The demo RAM
block device has no extra cache to flush, but remains inherently nonpersistent.

## Tests

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml -- --test-threads=1
cargo test --release --manifest-path tests/native-performance/Cargo.toml -- --test-threads=1
RUSTFLAGS=-Zsanitizer=address cargo test \
  --manifest-path tests/native-performance/Cargo.toml \
  --target aarch64-apple-darwin --test storage --test posix-io -- --test-threads=1
```

The production cache, transfer and writeback modules run against a fake device
with separate accepted and durable images. Coverage includes overwrite
coalescing, dirty read hits, mixed miss runs, pressure/eviction, scratch-buffer
preservation, ordering barriers, short/failed writes, failed FLUSH, sticky errors,
ownership, O_SYNC forwarding and one-shot/fallback behavior.

The freestanding x86-64 guest fixture `tests/alter-linux/writeback.c` can be built
without libc (command in its header). Add the output named `writeback-test` to
repeatable `--linux-bin` options and rebuild the image. Then:

```sh
python3 tests/usb/qemu-hid.py \
  --image spencer/out/x86_64-pc99-release/spencer.img \
  --smp 4 --usb-storage --no-network --bash-smoke --writeback-smoke
python3 tests/usb/check_writeback.py <printed-log-directory>/boot.img --debugfs <debugfs-path>
```

For AHCI omit `--usb-storage`; for virtio use `--virtio-storage` instead.
The harness writes only a private regular-file clone, uses `cache=writeback`,
and stops guest CPUs after the fixture succeeds. It retains that clone for
offline inspection; no host disks, mounts or physical USB devices are used.
The guest tests read-your-writes, dup/closed/invalid fds, all four sync syscalls,
O_SYNC/O_DSYNC, F_SETFL preservation, parent-directory synchronization (including
Alter's virtual root overlay), and 2-MiB pressure across indirect blocks. Offline debugfs then checks all
2 MiB plus the separate O_SYNC payload, not the guest's cached view.

This does not simulate a physical USB controller's volatile cache or power loss.
Actual hardware latency and power-loss behavior still require hardware tests.

### Growing a file during periodic writeback

Compile [periodic-metadata.c](../alter-linux/periodic-metadata.c) with
`gcc -O2 -static -Wall -Wextra -Werror tests/alter-linux/periodic-metadata.c -o periodic-metadata`.
Install it on a disposable Debian image with 4 KiB ext2 blocks. Run
`periodic-metadata /tmp/periodic-output` on that filesystem after the
application benchmarks. The path must be new. The test leaves the output
on disk for offline verification.

Each step appends one page, overwrites the first page, and checks both
writes. The file grows past the direct blocks into an indirect block.
The test calls fdatasync halfway, fsync at the end and reads the whole
file through a new descriptor. Require exit zero and
`PERIODIC-METADATA-PASS pages=640`. After sync and VM shutdown, extract
the file from the stopped snapshot with debugfs. Its length must be
2,621,440 bytes and its SHA-256 must be
`f03c2b95bf5764935fd0539b20bdb8423d8696149cb0475b97042d2dfc609044`.

The sleep between updates allows periodic writeback to run. Whether an
overwrite actually overlaps a data barrier depends on device timing.
The host tests in [ext2-async-read.rs](ext2-async-read.rs) force this
ordering, including a full metadata buffer and a failed barrier. The
offline check covers final contents after sync. It cannot establish
power-loss durability at intermediate steps.

### Cached reads during periodic writeback

Use [resident.c](../alter-linux/resident.c) on a **disposable Debian guest
snapshot**. It overwrites the first 512 KiB of `RESIDENT_DATA` and replaces
`RESIDENT_REPORT`. Choose three distinct paths inside the guest. Prepare
the image with an allocated, synchronized regular file of at least 512 KiB
and a readable ELF of at least 4 KiB on the same ext2 mount. The executable
itself can serve as the ELF.

```sh
gcc -O2 -static -Wall -Wextra -Werror \
  '-DRESIDENT_DATA="/var/tmp/resident-data"' \
  '-DRESIDENT_ELF="/usr/bin/resident"' \
  '-DRESIDENT_REPORT="/tmp/resident-report"' \
  tests/alter-linux/resident.c -o resident
```

Install the binary at `/usr/bin/resident` in the test image. Use the
[Debian AHCI settings](../../thirdparty/debian/README.md#optional-io-and-display-settings)
including file fsync and both asynchronous writeback settings. Confirm
`asynchronous data writeback enabled` at boot. To reproduce slow writeback,
cap only writes to the guest disk at 1 MiB/s after boot. Run the probe once
per fresh snapshot, with and without the cap, under both KVM and TCG.

The probe checks each read, verifies the writer after each fsync and checks
that positioned I/O preserved both file offsets. It saves results after
timing ends. Require exit status zero and a final `RESIDENT-PASS` line.
All times in the report are nanoseconds.

* The first line holds 256 warm read durations before any writes.
* Each of six rounds starts with the round number, sample count, pwrite
  duration, fsync duration and observation duration, in that order.
  The probe calls fsync after the observation window closes.
* Each sample gives the start time relative to the observation window and
  the duration of one cached 4 KiB pread. The window spans at least 1.65 s
  and includes a 5 ms sleep before each sample.

Compare the maximum pread time per round, per-call percentiles and completed
reads per second of observation. Sleep time affects the completion rate.
The timing alone cannot establish that a read overlapped device I/O.
For a persistence check, inspect the stopped snapshot independently. The
first 512 KiB should contain only `0x45`, with any suffix unchanged.

### Positioned reads through a readonly descriptor

Build [granted-pread.c](../alter-linux/granted-pread.c) with the same
static compiler as the resident probe.

```sh
gcc -O2 -static -Wall -Wextra -Werror tests/alter-linux/granted-pread.c -o granted-pread
```

Run on a private snapshot. Arguments select the existing input, working
directory and new report file. The defaults are
`/usr/share/nanami-bulk-pattern`, `/tmp` and `nanami-mmap-result`.
The input must contain 8192 bytes starting at offset 524288 with byte
`i` equal to `(i + (i >> 8) + (i >> 12) * 17) & 255` for absolute offset
`i`. Leave `pread-original` and the report path unused.

The first read accesses one page. The next crosses into the following
page and repeats the same range. The guest also checks ordinary reads
through a duplicate, a child overwriting and shrinking the file, short
reads, EOF, unlink and descriptor reuse. Require exit status zero and
the single line `GRANTED-PREAD-PASS`. Use a separate diagnostic build to
count actual cache misses. The file contents alone cannot prove a miss.

### A missing page before cached data

Build [mixed-pread.c](../alter-linux/mixed-pread.c) and run each version
on its own fresh snapshot with a 1 MiB ext2 cache and 4 KiB blocks.

```sh
gcc -O2 -static -Wall -Wextra -Werror tests/alter-linux/mixed-pread.c -o mixed-pread
```

The two optional arguments are the input file and a new report file,
defaulting to `/usr/share/nanami-bulk-pattern` and `/tmp/nanami-mmap-result`.
Use a 4 MiB plus 17 byte file with the pattern above throughout the first
4 MiB. Check the input hash again on the stopped snapshot.

Each round selects one of three offsets spaced 1 MiB apart, starting at
128 KiB. Two adjacent 512 KiB reads start one page past that offset.
The next 512 KiB read starts at the original offset and the last read
repeats it. Check for 12 records, `MIXED-PREAD-PASS` and exit zero.
The guest compares all returned data and verifies the file offset.

The `fill`, `revisit` and `repeat` fields measure the initial pair of reads,
the shifted read and its immediate repeat in nanoseconds. The last
`elapsed` measures all 24 MiB including byte comparisons. No writes or
sync calls occur in this interval. Also compare device reads across the
whole command. A fast shifted read could otherwise hide a costly repeat.

### Descriptor metadata during synchronous writes

Use [granted-stat.c](../alter-linux/granted-stat.c) and
[stat-during-sync.c](../alter-linux/stat-during-sync.c) in separate fresh,
private snapshots on the guest's ext2 mount. Both programs take an optional
directory and a results filename relative to that directory. The defaults
are `/tmp` and `nanami-mmap-result`. The test files must not already exist.

```sh
gcc -O2 -static -Wall -Wextra -Werror tests/alter-linux/granted-stat.c -o granted-stat
gcc -O2 -static -Wall -Wextra -Werror tests/alter-linux/stat-during-sync.c -o stat-during-sync
```

Enable the [AHCI and queued file I/O settings](../../thirdparty/debian/README.md#optional-io-and-display-settings).
Use identical disk contents, placement and guest executables for each pair
of KVM or TCG runs. Swap the run order between pairs. Keep the drive's
flush support enabled. Require exit status zero. All times are nanoseconds.

* `granted-stat` tests a second open description, a child changing size,
  mode and link count, unlink with live handles, a duplicated descriptor
  and reuse of the original FD for a different inode. It measures 32
  batches of 256 warm `statx(AT_EMPTY_PATH)` calls on one FD (`single`)
  and on two alternating FDs (`pair`). Check for `GRANTED-STAT-PASS`.
* `stat-during-sync` overwrites an allocated 64 KiB file 32 times with
  `pwrite(O_SYNC)` while a child repeatedly checks a different open file
  with `statx`. It checks the data after each write, both file offsets
  and the child's exit status. Run with unrestricted writes and with a
  256 KiB/s cap applied after boot. Check for `SYNC-STAT-PASS`. The
  stopped snapshot should contain 65536 bytes of 0x3f in `synchronous`
  and one byte of 0x78 in `observed`.

For each write, `calls` counts only complete calls inside the writer's
syscall interval. The longest completion gap (`gap`) includes both
interval boundaries and the 1 ms sleep between samples. The longest
individual call (`longest`) also includes calls crossing a boundary.
A zero value means no call overlapped the interval. Compare these with
the writer duration (`write`) and total time for the same 2 MiB. These
guest intervals alone cannot identify device command boundaries.
A separate diagnostic build can identify provider calls in progress.
Keep synchronous traces out of the timing runs.

### Syncing one file while another has dirty data

Build [file-sync.c](../alter-linux/file-sync.c) for a **disposable Debian
guest snapshot**. Use a fresh snapshot on every run. Choose an existing,
writable guest directory on the ext2 mount under test. The program creates
two files, a directory tree and a report. It uses exclusive creation and
leaves them in place for offline inspection. It calls `syncfs` during setup.

```sh
gcc -O2 -static -Wall -Wextra -Werror \
  '-DSYNC_DIR="/tmp"' '-DSYNC_REPORT="/tmp/file-sync-report"' \
  tests/alter-linux/file-sync.c -o file-sync
```

Use the same AHCI settings as for the cached read test. Compare KVM and
TCG separately, with unrestricted writes and with a 4 MiB/s write limit
applied after boot. Keep the guest disk's flush support enabled. Require
a successful exit and both `SCOPED-SYNC-NAMESPACE-PASS` and
`SCOPED-SYNC-PASS` at the end of the report.

Each trial rewrites B in eight 64 KiB chunks, then synchronizes A using
`fsync` on even rounds and `fdatasync` on odd rounds. By default it
also alternates B's mode between 0640 and 0600 before the writes.
Rebuild with `-DSYNC_CHMOD=0` to test plain overwrites. Use
`-DSYNC_CHMOD=2` to run both phases during one boot. Rounds 0–31 use
plain overwrites. The program then writes zeros to both files and calls
`syncfs` outside the timed cycles. Rounds 32–63 repeat the table with
mode changes. The files retain the same inodes and block allocations.
Compare phases separately. Device counters for a full run include the
reset and the final namespace checks, which exercise chmod, hard links,
rename over an existing destination and directory fsync.

| Rounds | A before the sync | B synchronization |
| --- | --- | --- |
| 0–7 | Unchanged | Last round |
| 8–15 | Unchanged | Every round |
| 16–23 | Upper 16 KiB rewritten | Every round |
| 24–31 | Upper 16 KiB rewritten | Last round |

Times are in nanoseconds. Compare A's `target` latency, the sum of
`target` and `other` for each pair of syncs, and the sum of all eight
`cycle` durations per group. This includes the last sync of B even when
the median misses that cost. `cycle` includes setup, writes, syncs, byte
and mode checks and 16 additional syncs of unchanged A (`idle16`).
`reset` covers the optional mode change. `write_a` and `write_b` cover
the writes, with timer overhead even when a step is skipped.

A child sleeps 1 ms between getpid calls on even rounds and read-only
descriptor statx calls on odd rounds. `calls` and `max_call` cover calls
that started and ended inside A's sync. `gap` measures the longest
interval between completions including the endpoints and sleeps. If no
call fits, it equals `target`. The timing alone cannot prove that device
requests overlapped.

On the stopped snapshot, check the inode table locations with
`debugfs imap` if comparing files that share a metadata block. Check the
complete bytes independently of the guest's cache. Each byte at offset
`i` of `nanami-scoped-sync-b` must equal `i % 239 + 7`. The first 16 KiB
of `nanami-scoped-sync-a` must be zero and its last 16 KiB must match
the first 16 KiB of B.

### Isolating overwrite latency

Run [file-write-latency.c](../alter-linux/file-write-latency.c) once per
fresh private snapshot with the same two directory and report definitions
as `file-sync.c`. The fixture creates `nanami-write-small` and
`nanami-write-large` with exclusive creation. It initializes and syncs
both files before measuring. No concurrent observer is required.

Each of 12 groups measures 32 positioned writes per size. The two sizes
alternate in order. The smaller loop overwrites the same 16 KiB, while the
larger loop cycles through eight 64 KiB regions. Every iteration changes
the first byte of its source. The fixture checks bytes, EOF and offset
before and after syncing each group, outside the timing interval. Require
exit status zero, 12 `WRITE` records and a final `OVERWRITE-PASS`. Divide
each group time in nanoseconds by 32. Percentiles across those values
describe group averages. They cannot estimate individual syscall tails.

For offline verification the final small file contains byte `i % 227 + 11`
at offset `i`, except that byte zero is 42. The large file contains
`i % 227 + 12`, except that the first byte of stripe `s` is `35 + s`
for stripes 0 through 7.

### A failed overwrite after a successful file sync

Use [file-sync-error.c](../alter-linux/file-sync-error.c) only in a
disposable guest. This test deliberately triggers the mount's persistent
writeback error. Reboot on a fresh snapshot for every run.

```sh
gcc -O2 -static -Wall -Wextra -Werror \
  '-DSYNC_TARGET="/usr/share/nanami-bulk-pattern"' \
  '-DSYNC_REPORT="/tmp/nanami-mmap-result"' \
  tests/alter-linux/file-sync-error.c -o file-sync-error
```

Prepare a regular file of 4 MiB plus 17 bytes on the guest ext2 volume.
Byte `i` of the first 4 KiB must equal `(i + (i >> 8)) & 255`. Place
the report on the same mount and leave its pathname unused. With the VM
stopped, use `debugfs bmap` on the extracted volume to locate logical
block zero of the target. For a 4 KiB ext2 block and 512-byte disk
sector, its sector number is the partition start plus eight times that
physical block number.

Configure QEMU blkdebug on the private overlay to fail one write to
that sector. Set the disk's write error action to `report`. The guest
syncs a read-only descriptor and its duplicate, overwrites the first
block through a separate open description and checks for `EIO` on
subsequent file and mount syncs. It also checks that the modified bytes
are still readable from the cache and both file offsets remain zero.

Require guest exit status zero, one QMP `BLOCK_IO_ERROR` for a write,
and the original first block on the stopped disk. The report contains
`SYNC-ERROR-ARMED` before injection. It cannot report the final result
because the mount rejects further writes.

To leave a second file dirty, add
`'-DSYNC_PEER="/tmp/nanami-error-peer"'` to the compile command. Use an
unused path on the same ext2 mount. The initial syncfs makes both files'
original blocks durable. The guest then overwrites both through positioned
writes and checks that the mount reports the error through the peer too.
Both cached blocks must retain their new bytes and the peer offset must
remain zero. Compare the stopped peer file with the original first block.
The legacy flush can also leave that file unchanged if the fault stops
the first write. Distinguish these cases using a trace of submitted blocks
and check for intervening periodic writeback.

Add `-DSYNC_PERIODIC` to exercise the timer instead of issuing
`fdatasync` immediately after the overwrite. Enable asynchronous ext2
and AHCI writeback and queued file I/O. The guest waits three seconds
before the first explicit sync. Require the ext2 diagnostic
`asynchronous writeback failed` as well as the QMP event. A synchronous
failure at the later fence would otherwise pass the same error checks.
Use `SYNC_PEER` with this mode to check both cached blocks. The failed
device window must remain quarantined even when these reads succeed.

Use `-DSYNC_FULL_CACHE -DSYNC_PERIODIC` to dirty one transfer window
and let the timer submit the write before the guest asks for completion.
The 1 MiB fixture fills the original minimum cache only. For current
pressure coverage see the native storage tests that scale the window
and exercise the limit, both ordered barriers and a failed data fence.
Omit `-DSYNC_PERIODIC` only when testing a server that submits immediately
on saturation. A range wait by itself does not submit dirty data.
The guest overwrites the first 1 MiB of the preallocated file. Fail a
single write at the same sector as above. Both a range wait before and
a range wait after must report
`EIO` without another WRITE or an explicit fsync first. Check the
asynchronous failure message, QMP event and original first block on
disk. Exit 19 or 20 indicates a missed range error. Exit 11 indicates
a short read, a read error or a mismatch in the cached 1 MiB, including
the portion that requires an indirect block for lookup.

### Startup after a storage error

`tests/storage-startup/guest` is a native x86-64 fixture. Build it with the same
target/linker and `build-std` options as the native services, then install it at
`/bin/storage-startup-probe` in a private test image built with the current ext2
server, SDK and `nanami-info`. With QEMU, mtools and e2fsprogs available:

```sh
python3 tests/storage-startup/qemu-smoke.py --image <test-image> \
  --fault none --logs out/storage-startup-clean
python3 tests/storage-startup/qemu-smoke.py --image <test-image> \
  --fault write --logs out/storage-startup-write
python3 tests/storage-startup/qemu-smoke.py --image <test-image> \
  --fault flush --logs out/storage-startup-flush
```

For the periodic path, pass the guest executable via `--probe` so the
runner installs it on the disposable copy. The guest checks the failure
before calling sync and reads back the 512 dirty bytes. The runner checks
the reported operation against the injected fault. Add `--accel kvm` on
Linux hosts with KVM access.

```sh
for fault in write flush
do
  python3 tests/storage-startup/qemu-smoke.py --image "$IMAGE" --probe "$PROBE" \
    --fault "$fault" --periodic --logs "out/storage-periodic-$fault"
done
```

The runner clones the input regular file and boots USB BOT with four CPUs.
`blkdebug` injects a single device-side WRITE or FLUSH failure. The guest checks
that compound read-only opens work, mutations stay rejected, and querying the
first failure does not clear it. The runner captures `nanami-info storage` and
requires HTTP to load its files and reach TCP listen. The healthy case also
checks mkdir, cross-parent directory rename, rmdir and final file deletion with
an offline, read-only `e2fsck -f -n`. Temporary disks, extracted partitions and
firmware copies are automatically removed; only small logs/screenshots remain.

`--before --fault flush` runs the fixture against the previous ext2 implementation
to reproduce legacy OPEN succeeding while compound read-only OPEN fails. Use
`--desktop --fault none` with the Tiny Core desktop profile, updated Negoto and
`tests/negoto/guest` installed at `/alter/linux/bin/negoto-smoke`. Seed a valid old
PID in the guest's `.X0-lock` before running it. This additionally checks a real
X11 client across two forced-stop/restart cycles and rejects a second graphics
context in created, running and stopped states until the first is deleted.

Validation on 2026-12-04: 268 focused host cases passed in debug, 102 in release,
and 47 Tiny Core profile cases passed. The previous server reproduced the
readable-HTML/failed-HTTP symptom after injected USB FLUSH failure. The updated
server reached HTTP listen after both WRITE and FLUSH failures. Two real Tiny
Core X11 startup/forced-stop cycles and the graphics-root exclusion checks
passed; offline e2fsck found no errors after the healthy session. These emulator
checks do not establish why a particular physical USB device rejected I/O.

Validation on 2026-09-16:

- 242 host correctness tests passed in debug/release (5 opt-in benchmarks ignored);
  storage/POSIX/Alter sync tests passed 47 cases under AddressSanitizer.
- The separate block startup test passed 7 cases. All native Rust services/apps
  built for x86_64 and AArch64; the x86_64 boot image was rebuilt.
- USB3/4 CPU and virtio/4 CPU passed the original sync/pressure fixture and offline
  content checks. USB2/1 CPU and AHCI/1 CPU passed the extended fixture above and
  the same offline checks. AHCI's first attempt typed before USB input attached;
  the harness now waits for input readiness. The directory test exposed the
  virtual-root fsync rejection, which was corrected and retested.
- USB3/4 CPU/PIT Doom save/load reduced storage operations to 8 WRITE / 2 FLUSH /
  5 READ, compared with 174 / 174 / 250 before writeback. Subsequent untraced bash
  input/writes, cursor movement and the desktop clock continued working.
- No kernel or loader source changes were made for writeback. AArch64 runtime,
  physical USB save latency and physical power-loss recovery remain untested.

### Range submission and completion

Build [range-write.c](../alter-linux/range-write.c) for a fresh, disposable
Debian snapshot with 4 KiB ext2 blocks. Both files must be absent before the run.

```sh
gcc -O2 -static -Wall -Wextra -Werror \
    '-DRANGE_DIR="/tmp"' '-DRANGE_REPORT="/tmp/range-results"' \
    tests/alter-linux/range-write.c -o range-write
```

Run once per snapshot. Check for exit status zero and `RANGE-WRITE-PASS` at
the end of the report. The guest writes 512 KiB starting at 128 KiB and
requests `SYNC_FILE_RANGE_WRITE` through a duplicate descriptor. It then waits
through the original descriptor with both wait flags. Even rounds wait
immediately. Odd rounds first read and check 32 separate 4 KiB pages outside
the submitted range. The 48 records give the overwrite, submission, intervening
work, wait and total times in nanoseconds. Compare the total and the submission
time separately. A faster submission can leave more work for the wait.

The final write extends to EOF. The guest overwrites the first page again,
syncs a single byte inside it with all three flags, waits for the range, then
calls `fsync` and checks the shared file offset and all bytes. After shutdown,
read `/tmp/nanami-range-data` from the snapshot. It must contain the 128 KiB
prefix with byte `(i ^ (i >> 8)) & 255`, 4 KiB of `0x5b` and 508 KiB of
`0xc7`. This check covers the final durable image. A range submission or
wait alone does not request a durability barrier.

### Range requests during periodic writeback

[range-periodic.c](../alter-linux/range-periodic.c) **overwrites part of the
test file**. Use a separate disposable snapshot for every boot. Check the
file size (4 MiB plus 17 bytes). On 4 KiB ext2, blocks 32–159 and 256–383
must each form one contiguous extent, in that physical order, with a gap
between them.

```sh
gcc -O2 -static -Wall -Wextra -Werror \
    -DRANGE_LEAD '-DRANGE_DATA="/usr/share/nanami-bulk-pattern"' \
    '-DRANGE_REPORT="/tmp/range-periodic-report"' \
    tests/alter-linux/range-periodic.c -o range-periodic
```

Enable periodic asynchronous writeback in ext2 and AHCI. Limit guest disk
writes to 1 MiB/s after boot and also run without a limit. The guest idles
for 1.1 seconds, overwrites 512 KiB at each of 128 KiB and 1 MiB, then
waits 1.1 seconds to include the one-second timer deadline. Writeback
may start earlier if the dirty cache fills. The guest requests the second extent.
Omit `-DRANGE_LEAD` to calibrate with just the first extent. Even rounds submit
`SYNC_FILE_RANGE_WRITE` and wait separately. Odd rounds combine both waits
with the write. All rounds end with `fsync` and a byte comparison. The
`cycle` field is elapsed nanoseconds from the range request through fsync.
Sum `write`, `delay` and `cycle` to include the time spent in both overwrites
and the measured sleep. This catches a shift of work into the write calls.
`verify` measures the subsequent reads and byte comparisons. `elapsed` is
cumulative from the first timed write through verification of this round.
It includes time between rounds, including any pre-write sleeps after the
first round. Use the last value once for the elapsed time of the full run.
Check for six records, `PERIODIC-RANGE-PASS` and exit zero.

Use device write counts and a separate diagnostic run to confirm overlap.
Timer delays alone cannot establish that the command was still in flight.
Check the stopped snapshot against the input file with exactly the
overwritten intervals replaced by bytes of value `0x56`.

### Independent read while the block cache is full

Add `-DRANGE_READ_DIRTY` and `'-DRANGE_READ_PEER="/bin/other"'` to the
`-DRANGE_LEAD` build above. Use a different, allocated regular file at
least 136 KiB long on the same ext2 filesystem. Use 4 KiB blocks, a
1 MiB cache, queued POSIX I/O and the asynchronous ext2 and AHCI read
channels. The guest saves 8 KiB from offset 128 KiB before the first
overwrite. Each round reads those bytes again while the two dirty
extents occupy all 256 slots, then checks both extents through the
duplicate. A read requiring a missing indirect table must make progress
without forcing a writeback to free a slot. Check six `PEER-READ` records,
the dirty read checks below, the unchanged peer and the final on-disk
contents. The peer read time is excluded from `delay` and included in
`elapsed`. Use a separate diagnostic run to count actual device submissions.

### Repeated reads with two clean slots

Add `-DRANGE_REPEAT_PEER` to the independent read test. Each overwrite
shrinks to 508 KiB, leaving two of the 256 cache slots available for
the other file's two data blocks. Its indirect table also needs space.
This case measures competition between the table and cached data even
when a lookup can still complete in the original cache.

Each `PEER-READ` interval covers 16 positioned reads of the same 8 KiB
and all 16 byte comparisons. Keep the six intervals separate from
the subsequent dirty read, range wait, fsync and final verification.
Check device read counts alongside elapsed time. On the stopped disk,
only the two 508 KiB intervals starting at 128 KiB and 1 MiB should
have changed to `0x56`. Check the other file against its original bytes.

### Readback before explicit synchronization

Add `-DRANGE_READ_DIRTY` to the `-DRANGE_LEAD` build. The probe replaces
the delay after writing with two reads through a duplicate of the same
descriptor. It compares both extents before any explicit range request
or fsync, then repeats the checks after the barrier. Require six
`DIRTY-READ` records, six `PERIODIC` records, `PERIODIC-RANGE-PASS` and
exit zero. The `read` value includes both reads and comparisons. Add it
to `write`, `delay`, `cycle` and `verify` to account for the whole round.

With 4 KiB blocks the two overwrites together fill the entire dirty
budget. If the program stalls, check QMP read and write counts before
stopping the guest. Repeated reads without a single write can indicate
that an indirect table cannot enter the cache while a pending request
keeps the background flusher from using the shared device window.

### Repeated overwrites without idle time

Add `-DRANGE_BURST` to the `-DRANGE_LEAD` build above. This removes both
sleeps and writes seven different patterns to both extents before the
last pair of overwrites in each round. Each `write` sample covers 16
calls for a total of 8 MiB. Sum `write`, `delay` and `cycle` for the
elapsed time through fsync. Compare the 48 MiB written by the application
with device write counts and bytes, using no limit and a 4 MiB/s limit
after boot. Report both the sum through fsync and the last `elapsed`.
Readback between writes can use part of the time needed for a rate-limited
device to accept more data. Redirtied blocks can produce extra device writes even when
the final file bytes are correct. Verify the same exit status, records
and stopped snapshot as in the timed test above.

For a separate write-only timing comparison add `-DRANGE_VERIFY_LAST`
to the burst build. The same six rounds submit and fence their writes.
Only the final round reads back the two extents. Its `elapsed` minus
its `verify` measures the entire interval through the sixth fsync with
no intervening reads. Use the ordinary burst test to check each generation.
