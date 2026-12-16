# Physical capability management

RAM allocation and capability derivation are separate operations. The buddy
allocator owns the allocation state; deriving a generic does not reserve all
of the RAM described by it.

Bootstrap input is `nanami_uapi::alpha::AlphaEnvironment`, not A9N `InitInfo`.
Each `MemoryResource` supplies a receiver-local capability descriptor and its
extent/consumed prefix. No A9N init node/slot layout is reconstructed here.
Every supplied prefix is excluded from both further conversions and allocatable
RAM. The boot adapter accounts for the expanded init root; the shared child
launcher accounts for its bootstrap allocations through the same contract.
This metadata does not itself delegate capabilities or prove reclamation safe.

- Before Alpha's heap exists, only the heap's frames are materialized. One
  inline range record describes them; no dynamic index is needed.
- After heap initialization, initial generic remainders enter a B-tree range
  index. Its initial size depends on the boot memory-map entries, not RAM size.
- A frame request materializes an aligned range of at most 8 MiB containing
  that address. Short and unaligned initial regions use smaller power-of-two
  ranges. Frame descriptors are retained for reuse after physical pages are
  freed.
- Untouched RAM and MMIO prefixes stay as large generics. Splitting to a distant
  address takes a bounded number of power-of-two prefixes, rather than visiting
  every intervening 8-MiB chunk. Prefixes remain searchable for later requests
  at lower addresses.
- Range lookups are logarithmic in recorded ranges. A separate generic index
  in the key keeps overlapping firmware device descriptions from replacing RAM
  sources.

## Capability storage

`directory.rs` implements an append-only, four-level radix-256 arena. Branches
are created only as their first slot is used. Only the current allocation spine
is retained in software; existing descriptors do not change during growth.

The four levels are constrained by the capability encoding, not a RAM-size
estimate: a 12-bit root, 32 directory bits and at most 11 frame-leaf bits use
55 of the 56 payload bits. Exhaustion is checked before descriptor construction.
There is no 1024/2048-entry physical-range directory.

Directory and frame-node backing memory is obtained in 8-MiB pools. Refilling
reserves still-untyped, non-device RAM through the buddy allocator. Headroom
for the worst-case source split and directory growth is kept in the previous
pool, avoiding recursive allocation from an empty pool. Previously published
nodes retain their backing memory.

## Failure and ownership rules

Each successful prefix conversion commits its new source watermark immediately.
Failed later conversions cannot discard that prefix or re-convert an occupied
slot. A failed frame batch is quarantined because a kernel batch can have
partially installed frames.

Boot reservations and generic-delegation watermarks are recorded separately:
kernel metadata is reserved RAM, while a derived generic's unused pages remain
available to the buddy allocator. No kernel changes are needed.

This removes the physical-range table's RAM-size ceiling. It does not remove
independent OS resource limits such as Alpha's heap size or the process/page-table
capability pools.

Process frame-node metadata can outgrow the primary 2-MiB object arena when a
GUI loads many fonts/libraries. Half of that primary arena remains reserved for
root/PCB/exec objects; frame nodes beyond its inline budget use lazily allocated
2-MiB Generic arenas. Their number follows frame-node demand, not installed RAM
or a larger reservation for every small process. Arena Generics are held in the
existing capability directory, reset on reap and reused with the same root slot.
The last CLONE_VM peer must release the VM before its owner's metadata resets.
Failed-spawn cleanup also waits for successful arena reset before recycling its
root slot. Cached metadata backing is retained for reuse, not returned as free
anonymous RAM. Kernel APIs, Slot layout and IPC paths are unchanged.

Unpublished-task rollback revokes the owning arena Generic, not a root Node
that might never have been created. This removes partial objects and their
aliases before releasing page-table backing or physical RAM. Active references
are retired one at a time during rollback and normal reap: a failed later free
keeps only the unreleased suffix, rather than leaving already freed RAM owned.
Shared-VM child cleanup remains PID-local and cannot free its live owner's VM.

## Metadata pool reclamation

Metadata refills first reserve untouched RAM. If only cached Frames remain,
Alpha may reserve a whole unused 2--8 MiB Frame pool through the physical
allocator, revoke its owning Generic, invalidate both Frame identity hints and
reuse the reset Generic for metadata. A single live page or temporary cache
alias prevents retirement. Alias pins are retained across failed mapping or
unmapping attempts; A9N's Frame revoke does not itself remove PTEs.
Bootstrap pools and active private-large records are excluded. Failed revokes
quarantine the complete reservation and block stale Frame lookup and physical
free; no Kernel policy or new capability call is involved.

## Page-table lifetime

`page_tables.rs` tracks every dynamically created table by its address-space
descriptor, including all intermediate levels and incomplete mapping attempts.
Each backing page has a retained, page-sized Generic. After the stopped process's
address space is destroyed, revoking these Generics removes the table capabilities
and resets their allocation watermarks. Both slots and backing pages are reused;
the pool's 1024-table limit counts permanent/bootstrap and unreclaimed tables,
not cumulative allocations since boot. A second capability node holds the Generic
owners (64 KiB); backing RAM does not grow on every restart.

Normal reap, failed-spawn cleanup and address-space replacement during exec
release their tables. Exec first replaces the stopped PCB's old address-space
alias. Failed revocation retains ownership and never publishes that page as free.
CLONE_VM peers keep the owner's address space alive until the last peer is reaped.
Pre-heap Alpha tables remain permanent and do not allocate ownership metadata.

### Optional supervisor view on x86-64

A trusted reaper of a sealed task can attach its primary user PDPT once with
`OS_REQUEST_PROCESS_SUPERVISOR_VIEW`. Alpha maps the table into an unused
supervisor PML4 entry in slots 128 through 223, with execute disabled. The
child receives no mapping or capability. These VA ranges are reserved for
the controller. The controller must keep native mappings out of them.

The entire 512 GiB subtree becomes visible to the trusted controller. The
range checks are a software contract for the controller. They do not limit
the hardware visibility to the checked interval. Only the controller may
access this view, while serializing backing and permission changes. It must
discard any cached authorization before changing the VM. The current x86-64
backend flushes non-global translations on a CR3 switch. Workers running in
parallel must never access this view or retain addresses into it.

Alpha keys an attachment by the memory owner's address space, including for
shared-VM threads. Before recycling any table it disconnects the supervisor
entry. On an ambiguous MAP the slot remains reserved and inaccessible to
the adapter. Failure to detach blocks table retirement and RAM release.
Destroying the supervisor first drops its own root references.

Alpha's serialized ELF loading/zeroing operations map and unmap one fixed scratch
page. Scratch VAs no longer advance with PID, frame slot or image size: those VAs
used to leave Alpha's intermediate tables behind even after process teardown.
The IPC copy window remains separate and retains its existing invalidation rules.

## Tests

Run the production implementation with checked syscall mocks:

```sh
cargo test --release --manifest-path tests/native-performance/Cargo.toml \
  --test physical-memory -- --test-threads=1
```

Coverage includes constant bootstrap cost through 16-TiB synthetic memory maps,
sparse RAM/high MMIO, unaligned tails, 1100 materialized ranges, metadata-pool
growth, stable descriptors, failed directory/prefix allocations, and quarantine
after a failed frame batch. Mocks do not validate hardware page tables or DMA;
USB/AHCI QEMU boot tests exercise those integration paths.

The test resource descriptors use a non-init node and reversed leaf slots.
Additional reserved-prefix tests cover more than the root's initial reservation.
Page-table tests cover 2,000 address-space lifetimes without consuming additional
backing RAM, exhaustion/recovery, live-address-space isolation, failed conversion
and revoke quarantine, and permanent bootstrap tables. The Tiny Core desktop
QEMU test also exits/restarts the same container twice in one boot and executes
commands from the Terminal and Information launchers in each session.

## Child Alpha partitions

`delegation.rs` reserves an aligned, still-untyped RAM partition in the buddy
allocator and retains its outer Generic while handing inner Generics to the
shared Alpha launcher. The first two extents are 256 MiB each; larger budgets
add 512-MiB, 1-GiB, etc. extents, covering the partition exactly. Keeping the
bootstrap pools and heap in the small extents preserves larger untyped authority
for recursive delegation. An equal-halves split instead partly occupied both
512-MiB sources of a 1-GiB child and prevented a 512-MiB grandchild despite ample
aggregate free RAM. The minimum 512-MiB layout stays unchanged.

The memory ID and reservation are recorded before any
conversion can fail. Incomplete conversions/handoffs remain quarantined, and
normal parent allocation/free/mapping paths cannot reuse their extent.

The internal unsafe reclaim operation requires independently established stop
and quiescence guarantees. It revokes the outer Generic before restoring the
untyped source and freeing RAM; a failed revoke never releases the reservation.
Host tests cover this bookkeeping, not live A9N domain shutdown semantics.
