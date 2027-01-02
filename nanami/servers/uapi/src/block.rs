use crate::Word;

pub const BLOCK_DEVICE_REQUEST_CONTROL: Word = 0x9001;
pub const BLOCK_DEVICE_REQUEST_READ: Word = 0x9002;
pub const BLOCK_DEVICE_REQUEST_WRITE: Word = 0x9003;
// WRITE completion may leave data in a volatile device cache. FLUSH completes
// after all preceding writes reach the device's backing store (a RAM device
// remains inherently volatile).
pub const BLOCK_DEVICE_REQUEST_FLUSH: Word = 0x9004;
/// Start one read into the independent asynchronous window. Return its
/// ticket and whether it is already fenced for collection.
pub const BLOCK_DEVICE_REQUEST_SUBMIT_READ: Word = 0x9005;
/// Collect the matching ticket exactly once. PENDING leaves it outstanding.
pub const BLOCK_DEVICE_REQUEST_COLLECT_READ: Word = 0x9006;
/// Submit data from the asynchronous window. The caller must hold the bytes
/// unchanged until it collects the matching ticket.
pub const BLOCK_DEVICE_REQUEST_SUBMIT_WRITE: Word = 0x9007;
/// Submit a durability barrier, ordered after preceding device writes.
pub const BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH: Word = 0x9008;
/// Collect a write or barrier ticket. Argument 1 can request a blocking
/// fence for callers that need to drain an outstanding command immediately.
pub const BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK: Word = 0x9009;
/// Synchronous read into a dedicated result window. Args 0..1 are device
/// block and count. Reply words 1..2 are byte length and location. Zero
/// means a fresh transfer at offset zero. A prefetch hit returns its byte
/// offset plus one. Only a complete success publishes bytes, valid until
/// the owner next issues READ_VIEW or PREFETCH_VIEW.
pub const BLOCK_DEVICE_REQUEST_READ_VIEW: Word = 0x900a;
/// Optional hint for the next READ_VIEW. An acknowledgement releases the
/// caller while I/O runs. No bytes are published until a matching READ_VIEW
/// succeeds. A provider can discard a hint at any time.
pub const BLOCK_DEVICE_REQUEST_PREFETCH_VIEW: Word = 0x900b;
pub const BLOCK_DEVICE_RESPONSE_PENDING: Word = 0x9005_0001;
/// Wakeup hint for the owner of the asynchronous window.
pub const BLOCK_DEVICE_READ_NOTIFICATION: Word = 1 << 15;

pub const BLOCK_DEVICE_CONTROL_ATTACH_SHARED_MEMORY: Word = 1;
pub const BLOCK_DEVICE_CONTROL_GET_INFO: Word = 2;
/// Optional, provider-owned DMA read window. The caller must ignore the
/// affected bytes after a failed read, including partially transferred data.
/// Successful reads and ordinary writes keep their existing completion rules.
pub const BLOCK_DEVICE_CONTROL_ATTACH_DMA_READ_MEMORY: Word = 3;
/// Open an independent DMA window and register the caller's notification slot.
pub const BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ: Word = 4;
/// Check whether an opened asynchronous window also allows writeback.
pub const BLOCK_DEVICE_CONTROL_ASYNC_WRITEBACK: Word = 5;
/// Register the legacy session owner's notification slot (arg1) for FLUSH
/// tickets. No DMA mapping is created or returned.
pub const BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH: Word = 6;
/// After OPEN_ASYNC_FLUSH, optionally map a separate writeback window.
/// SUBMIT_WRITE's arg2 is its byte offset. A single command fits the normal
/// transfer limit. The driver may DMA from the submitted range. Keep it
/// unchanged until successful collection. If completion is uncertain,
/// abandon the window. Writes and barriers share one ticket and notification.
pub const BLOCK_DEVICE_CONTROL_OPEN_PERIODIC_WRITES: Word = 7;
/// Optional, provider-owned DMA result window for the existing session.
/// Arg 1 requests a capacity. The client must never write, free or reuse
/// these pages as scratch. A failed request can leave DMA outstanding.
pub const BLOCK_DEVICE_CONTROL_OPEN_READ_VIEW: Word = 8;

pub const BLOCK_DEVICE_DEFAULT_SHM_BYTES: Word = 0x10000;
pub const BLOCK_DEVICE_BLOCK_SIZE: Word = 1024;
