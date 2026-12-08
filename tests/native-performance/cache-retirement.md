# Cache retirement after an uncertain native reply

An immutable snapshot's native VA can be recycled before the release reply
arrives. Retrying after a lost or malformed reply can therefore release an
unrelated allocation subsequently placed at that VA. This is an Alter cache
ownership bug, not a Kernel change.

Retirement now invalidates identity, ranges and parsed metadata before release.
A typed negative status retains a retryable owner but forbids in-place refill:
the native release may already have unmapped a prefix. Transport/protocol
failures quarantine the record instead. Quarantined records keep their capacity
accounting, cannot be hits or replacement victims, and are never released again
by the cache. The native process retains any surviving backing until its exit.
An uncertain release can thus cost memory/slots, but cannot corrupt a new owner.

Legacy exec/interpreter buffers also clear their active pointer/capacity before
attempting release. A failure never leaves a potentially unmapped or recycled
pointer eligible for the next refill. No native protocol, Alpha or Kernel source
is changed. The normal cache remains 128 entries / 64 MiB; source streaming
remains opt-in.

Regression cases inject both lost and malformed replies before/after remote
release, then model another allocation at the same address. They verify that
the new owner is not released or modified, quarantined slots cannot supply
hits/ranges/victims, and reusable exec/interpreter buffers start fresh. Existing
known-negative retirement retry tests now use typed negative responses, rather
than incorrectly treating a transport error as proof that no effect occurred.

The final host suite passes 3,216 tests with 25 opt-in tests ignored. Separate
image-cache matrices pass 64 tests each in legacy, immutable-mapped and
immutable-unmapped modes, plus all 67 with source streaming explicitly enabled.
Alter/Linux builds for x86_64 and AArch64; the shared FreeBSD loader builds too.
Artifacts and exact producer logs are under `out/vm-peers-8t4X3i/cache-retirement-*`.
The final x86_64 ELF (`746a98c0ea042c48fb88c632ddf3f0a8caf484f19c82c53598ca0079d4261c15`)
also passes the snapshot-only QEMU SysV constructor, mixed-protection shared
inheritance, concurrent mmap cohort and 32-MiB deferred fixed-remap/fork/COW/EOF
fixtures. The injected bytes are read back and hashed before boot. These native
checks exercise normal operation; ambiguous replies are injected in host tests.

## Rejected retention pilot

A separate, subsequently removed 256-MiB retention pilot kept synchronous
per-file admission at 64 MiB. With no overlapping heavy producers, one normal
TCG VM per variant ran three stock Surf launches. Both variants passed HTTP,
JavaScript/title, HTTPS, EWMH replies and cleanup. Median window time changed
from 9,552.226 to 10,283.105 ms (+7.65%); document/title time from 18,862.441 to
19,559.943 ms (+3.70%). After the third close the pilot retained about 76.8 MiB
more RAM. These small-sample results do not support changing the default.

The diagnostic run preceding that trial shows substantial mmap/snapshot churn,
but its syscall/stage counters include waits and overlapping stages. They are
not exclusive CPU accounting or proof that any one stage is the startup cause.
Neither this safety fix nor the rejected policy is claimed as a Surf speedup.
