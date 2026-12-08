# Live-key source mapping acknowledgements

An opaque immutable file snapshot initially has no native CPU mapping. An
exec/interpreter hit must obtain an acknowledged readonly mapping before CPU
use, then mark that exact cache entry mapped. Previously this final update
scanned owner slots by address alone.

An uncertain retirement can retain an obsolete record after native allocation
recycles its VA. If this record precedes the new live entry, the old update
clears the obsolete flag and leaves the live entry `source_only`. Later exec
hits repeat the same protection request. This is conservative redundant work,
not evidence of normal Surf corruption or an explanation of all startup delay.

The update now uses the existing identity/size bucket and additionally checks
the acknowledged address. It accepts only the exact live key and changes no
LRU clock, recency, ownership, retirement state, parsed header or index bits.
Ordinary cache hits still promote recency exactly once. No new persistent
metadata, cache budget, allocation, protocol, Alpha or Kernel change is added.

The production-loader regression models an obsolete quarantined record and a
later live source at the same VA. Before the fix it fails because the obsolete
record changes. Afterwards, both direct success and a failed-protect/retry
sequence mark only the live entry; a following exec does not repeat PROTECT.
The failed ACK leaves both flags unchanged. Pure cache tests also reject
wrong generation, size, address and retired keys, preserving the LRU clock
even at its rollover boundary.

The x86_64 host cache/loader suite passes 73 tests with three opt-in cases
ignored; explicit immutable-source streaming passes all 76. The legacy
in-place storage policy also passes 73 with three ignored. These run under
the installed x86_64 host standard library/Rosetta, not ARM-only cfg paths.
The full serial AArch64-host suite passes 3,242 tests with 25 ignored across
173 targets. Linux x86_64/AArch64 and FreeBSD builds pass; only x86 executes
in the native guest checks. No whole-browser speedup is attributed to this
exceptional VA-reuse fix.

Final normal Alter: `a88c177a826fe4c94e7054cb307ae30e2f92dd5dfa84e4ac3d360de048fb67ea`.
Raw red/green, policy matrix, host/build and final native/browser logs use
`cache-ack-*` under `out/vm-peers-8t4X3i/`. Rejected streamed-ELF trial code is
not included in this normal executable. Kernel and Booter remain the unchanged
hashes recorded in `streamed-file-mmap-trial.md`. One owned image is reused
with guest writes confined to QEMU snapshots; user images and USB are untouched.
