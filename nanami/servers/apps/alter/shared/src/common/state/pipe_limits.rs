//! Linux pipe buffering policy belongs to Alter, not the Kernel.
//! Capacity is independent of the ABI's atomic-write guarantee.
pub const LINUX_PIPE_BUF: usize = 4096;
pub const LINUX_PIPE_BYTES: usize = 16 * LINUX_PIPE_BUF;

/// A collision can cause another readiness check, never prove readiness.
pub fn pipe_target(id: usize) -> usize {
    1 << (id % usize::BITS as usize)
}
