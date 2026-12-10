# Scoped DRM transfers

The optional `syscall-scope` Alter build records nonoverlapping I/O leaves:
`drm-clips` imports and validates damage, `drm-surface` attaches the logical
surface, `drm-copy` resolves source pages and copies pixels, and `drm-publish`
publishes damage. These nested elapsed intervals include descheduling and
RPC waits. Never add them to their enclosing syscall or event intervals.
They do not measure WebKit/Xorg drawing, Honoka composition, or GPU scanout.

On scope stop, `alter.scope-graphics` reports requested rectangles/pixels,
completed copy bytes, source-page queries and publication outcomes. A later
failure preserves the completed prefix count. Overflow invalidates the scope.
Quantity recording reads no clock and ends with scope cancellation/retirement.
The binary syscall packet layout is unchanged; quantities are separate rows.

All hooks and counters are absent without `syscall-scope`. Keep generated
reports, screenshots and binaries outside Git. Match packet ownership, epoch,
clock and validity with the serial rows before interpreting any measurement.
