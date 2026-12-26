# Scoped DRM transfers

The optional `syscall-scope` Alter build records nonoverlapping I/O leaves.
`drm-clips` imports and validates damage. `drm-surface` attaches the
surface and repairs stale areas in a released image. `drm-copy` resolves
source pages and copies pixels. `drm-publish` publishes damage and wakes
the consumer when needed. These nested elapsed intervals include descheduling and
RPC waits. Never add them to their enclosing syscall or event intervals.
They do not measure WebKit/Xorg drawing, Honoka composition, or GPU scanout.

The mapping ledger separately classifies memfd reservation, metadata,
shared-RAM construction and private construction. `alter.scope-shared`
breaks down only shared-RAM construction: one-page operations, backing-page
preparation, alias installation and final rights publication. This inner
ledger uses fresh monotonic timer RPCs through the constructor's immutable
runtime borrow. Those calls perturb timing. Count mode and inactive scopes
read no clock; ordinary builds contain neither hook nor ledger. The decoder
checks that the complete inner ledger fits within its enclosing construction
interval. Never add inner, mapping, syscall and event totals together.

Unclassified construction time includes VM-peer quiescence, cached-view
invalidation, control flow and observer boundaries. It is not exclusively
peer-stop time. Page preparation includes existing-page lookup as well as
new backing creation; alias time includes service work and descheduling.

On scope stop, `alter.scope-graphics` reports requested rectangles/pixels,
completed copy bytes, source-page queries and publication outcomes. A later
failure preserves the completed prefix count. Overflow invalidates the scope.
Quantity recording reads no clock and ends with scope cancellation/retirement.
The binary syscall packet layout is unchanged; quantities are separate rows.

All hooks and counters are absent without `syscall-scope`. Keep generated
reports, screenshots and binaries outside Git. Match packet ownership, epoch,
clock and validity with the serial rows before interpreting any measurement.

For a per-session count, build Alter/Linux with `NANAMI_KMS_PROFILE=1`
and collect the `alter.kms` line on session teardown. Commits include
virtual cursor updates. Wakes count successful notifications. Repair
bytes cover only image-to-image copies from the latest publication
into the next writable slot. Source page copies are counted separately.
