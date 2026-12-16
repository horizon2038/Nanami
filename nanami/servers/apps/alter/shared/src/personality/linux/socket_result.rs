//! Shared Linux socklen_t output for Unix, IPv4 and netlink sockets.
use super::{guest_memory, write_u32_to_target, Runtime, Word, EFAULT};

/// Preserve data-before-length order even for overlapping destinations.
/// A zero capacity updates only the length and never probes the data pointer.
pub(super) fn write_socket_result(
    runtime: &mut Runtime, pid: Word, pointer: Word, length: Word,
    capacity: Word, data: &[u8],
) -> Result<(), i32> {
    let size = data.len() as u32;
    let bytes = &data[..capacity.min(data.len())];
    if bytes.is_empty() {
        return write_u32_to_target(runtime, pid, length, size);
    }
    guest_memory::copyout_owned_many(runtime, pid, &[
        (pointer, bytes), (length, &size.to_ne_bytes()),
    ]).map_err(|_| EFAULT)
}
