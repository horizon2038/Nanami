//! Linux pipe buffering policy belongs to Alter, not the Kernel.
//! Capacity is independent of the ABI's atomic-write guarantee.
pub const LINUX_PIPE_BUF: usize = 4096;
pub const LINUX_PIPE_BYTES: usize = 16 * LINUX_PIPE_BUF;
