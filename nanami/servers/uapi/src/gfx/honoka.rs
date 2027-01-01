//! Window requests commit state before replying. Repainting is coalesced and
//! does not make each request wait for scanout/vblank. Mapping changes from
//! surface resize/detach are still complete when those requests return.
use crate::Word;

pub const HONOKA_REQUEST_CREATE_WINDOW: Word = 0x7001;

pub const HONOKA_REQUEST_DESTROY_WINDOW: Word = 0x7000;

pub const HONOKA_REQUEST_ATTACH_LOGICAL_FRAMEBUFFER: Word = 0x7002;

pub const HONOKA_REQUEST_ATTACH_LOGICAL_FRAMEBUFFER_TO_PROCESS: Word = 0x700b;

/// Query before setting arg2 to one on ATTACH_LOGICAL_FRAMEBUFFER_TO_PROCESS.
/// A successful reply with detail0=1 means Honoka will schedule legacy polls.
pub const HONOKA_REQUEST_FBDEV_POLL_AVAILABLE: Word = 0x7012;

pub const HONOKA_REQUEST_DETACH_LOGICAL_FRAMEBUFFER: Word = 0x700c;

pub const HONOKA_REQUEST_RESIZE_LOGICAL_FRAMEBUFFER: Word = 0x700d;

pub const HONOKA_REQUEST_RESIZE_VIEWPORT: Word = 0x700e;

pub const HONOKA_REQUEST_MOVE_WINDOW: Word = 0x7003;

pub const HONOKA_REQUEST_SET_WINDOW_VISIBLE: Word = 0x7004;

pub const HONOKA_REQUEST_ATTACH_INPUT_QUEUE: Word = 0x7005;

pub const HONOKA_REQUEST_ATTACH_INPUT_NOTIFICATION: Word = 0x7006;

pub const HONOKA_REQUEST_SET_WINDOW_TITLE: Word = 0x7007;

pub const HONOKA_REQUEST_CREATE_WINDOW_WITH_TITLE: Word = 0x7008;

pub const HONOKA_REQUEST_GET_WINDOW_CONTENT_SIZE: Word = 0x7009;

pub const HONOKA_REQUEST_SET_WINDOW_OPACITY: Word = 0x700a;

pub const HONOKA_REQUEST_INVALIDATE_LOGICAL_FRAMEBUFFER: Word = 0x7010;

/// Owner-only session discovery for the window's XRGB8888 image pair.
/// Optional width and height after the window ID must match the backing
/// mode. Both can be zero for callers that only need the session ID.
/// Returns a destination GPU session and the number of available slots.
pub const HONOKA_REQUEST_IMAGE_SESSION: Word = 0x7013;
/// Window, producer session, packed image offer, optional WAIT offer on
/// first attachment. Both offers must belong to the window owner.
pub const HONOKA_REQUEST_ATTACH_IMAGE: Word = 0x7014;
/// Window, slot, acquire value, packed damage (zero for full). A zero
/// sequence means pending. Acceptance releases the previous slot only.
pub const HONOKA_REQUEST_COMMIT_IMAGE: Word = 0x7015;

/// Map a write-once-per-commit list of packed damage rectangles. The
/// compositor validates a local snapshot before changing image ownership.
pub const HONOKA_REQUEST_IMAGE_DAMAGE_PAGE: Word = 0x7017;
/// Same as COMMIT_IMAGE, with an entry count in place of the inline rect.
pub const HONOKA_REQUEST_COMMIT_IMAGE_LIST: Word = 0x7018;
/// Cancel uncommitted attachments when allocating a pair fails.
pub const HONOKA_REQUEST_ABORT_IMAGES: Word = 0x7019;
pub const HONOKA_IMAGE_DAMAGE_BYTES: Word = 4096;
pub const HONOKA_IMAGE_DAMAGE_LIMIT: Word = 64;

/// Add the third image of a mailbox before the first synchronous
/// presentation. The reply carries the producer's shared control page.
pub const HONOKA_REQUEST_ATTACH_IMAGE_STREAM: Word = 0x701a;
/// Window id, requested width and height. Select a fixed backing mode
/// before attaching fbdev or registered images. Returns width and height
/// constrained by the display, independent of the decorated viewport.
pub const HONOKA_REQUEST_SET_FRAMEBUFFER_MODE: Word = 0x701b;

/// Window owner only. ATTACH returns a staging address and byte count
/// for one row-major premultiplied ARGB8888 cursor. SET takes [window,
/// 1, hot_x, hot_y] and snapshots the staging area before replying.
/// [window, 0, 0, 0] restores the native arrow. Only Honoka positions it.
pub const HONOKA_REQUEST_ATTACH_WINDOW_CURSOR: Word = 0x701c;
pub const HONOKA_REQUEST_SET_WINDOW_CURSOR: Word = 0x701d;
pub const HONOKA_CURSOR_SIDE: Word = 64;
pub const HONOKA_CURSOR_BYTES: Word = HONOKA_CURSOR_SIDE * HONOKA_CURSOR_SIDE * 4;
#[path = "honoka_mailbox.rs"]
pub mod mailbox;

/// Owner-only, optional packed XRGB stream. Honoka allocates fresh scanout
/// planes and retains the display lease. OPEN(window, width, height) returns
/// the mapped control area and byte count. It includes one clean frame
/// following the exchange page for software cursors. MAP(window, zero-based slot)
/// returns that plane's mapping and length, once, in ascending slot order.
pub const HONOKA_REQUEST_OPEN_SCANOUT_STREAM: Word = 0x701e;
pub const HONOKA_REQUEST_MAP_SCANOUT_IMAGE: Word = 0x701f;
/// Before a sparse repair reads a full frame with a software cursor,
/// request a cursor-free copy of that (window, slot, sequence).
pub const HONOKA_REQUEST_SCANOUT_SNAPSHOT: Word = 0x7020;
#[path = "honoka_scanout.rs"]
pub mod scanout;

/// Accepted once from the compositor child spawned by this Honoka instance.
pub const HONOKA_REQUEST_ATTACH_COMPOSITOR: Word = 0x7016;

/// One trusted producer and consumer per mailbox. Sequence zero is idle.
/// Release/acquire on request and complete transfers ownership of both
/// tightly packed planes. No process addresses are stored in shared memory.
pub mod composition {
    use super::Word;
    use core::sync::atomic::AtomicU64;

    pub const VERSION: Word = 3;
    pub const REGISTER: Word = 1;
    pub const PAGE: Word = 4096;
    pub const BYTES: Word = 512 * 1024;
    pub const PAGES: Word = BYTES / PAGE;
    // The Vulkan storage buffer starts with the six u32 dispatch fields
    // from compose.comp. Synchronization uses a separate control page.
    pub const PIXEL_OFFSET: Word = 6 * 4;
    pub const HEADER_BYTES: Word = 64;
    // Destination followed by equally sized sources, packed without gaps.
    // One byte of opacity per layer, bottom layer first.
    pub const MAX_LAYERS: Word = 4;
    pub const PIXELS: Word = capacity(1);
    pub const fn capacity(layers: Word) -> Word {
        if layers == 0 || layers > MAX_LAYERS {
            return 0;
        }
        (BYTES - HEADER_BYTES) / 4 / (layers + 1)
    }
    pub const REQUEST_SLOT: Word = 32; // worker
    pub const COMPLETE_SLOT: Word = 29; // Honoka
    pub const EVENT: Word = 1 << 51;

    #[repr(C, align(64))]
    pub struct Header {
        pub request: AtomicU64,
        pub complete: AtomicU64,
        pub count: AtomicU64,
        pub opacity: AtomicU64,
        pub layers: AtomicU64,
        pub failed: AtomicU64,
        pub stop: AtomicU64,
    }

    // Only the authenticated native worker and Honoka map this directory.
    // Never give its addresses or notification capabilities to the ICD.
    #[repr(C)]
    pub struct Mailbox {
        pub header: Header,
        pub aliases: [AtomicU64; PAGES],
        // Optional registration-time diagnostics in the previously unused
        // mailbox tail. These values never determine staging access.
        renderer: [AtomicU64; 8],
    }

    impl Mailbox {
        pub fn publish_renderer(&self, info: crate::gpu::renderer::DeviceInfo) {
            // DeviceInfo is a 64-byte repr(C) value with no padding.
            let words: [u64; 8] = unsafe { core::mem::transmute(info) };
            for (slot, word) in self.renderer.iter().zip(words) {
                slot.store(word, core::sync::atomic::Ordering::Release);
            }
        }

        // Snapshot once when the authenticated producer sends REGISTER.
        pub fn renderer(&self) -> Option<crate::gpu::renderer::DeviceInfo> {
            let words = self.renderer.each_ref().map(|slot| {
                slot.load(core::sync::atomic::Ordering::Acquire)
            });
            // All bit patterns of the fixed-width fields are valid.
            (words != [0; 8]).then(|| unsafe { core::mem::transmute(words) })
        }
    }

    const _: () = assert!(PIXEL_OFFSET <= HEADER_BYTES);
    const _: () = assert!(core::mem::size_of::<Mailbox>() <= PAGE);
    const _: () = assert!(core::mem::size_of::<Header>() == HEADER_BYTES);
}
pub const HONOKA_IMAGE_SLOTS: usize = 2;

/// Opt-in wall-time profiling. START returns whether a local clock is used;
/// STOP returns (render count, fbdev scan count). The three stage queries
/// return (total nanoseconds, maximum nanoseconds) and do not reset results.
pub const HONOKA_REQUEST_PROFILE: Word = 0x7011;
pub const HONOKA_PROFILE_START: Word = 0;
pub const HONOKA_PROFILE_STOP: Word = 1;
pub const HONOKA_PROFILE_COMPOSE: Word = 2;
pub const HONOKA_PROFILE_PRESENT: Word = 3;
pub const HONOKA_PROFILE_CAPTURE: Word = 4;
/// (processed input events, batches with input left after reaching the budget).
pub const HONOKA_PROFILE_INPUT: Word = 5;
/// (window RPCs excluding profiler queries, maximum RPC batch before a completed repaint).
pub const HONOKA_PROFILE_RPC: Word = 6;
/// Completed Vulkan tiles and pixels since compositor attachment.
/// Unsupported on CPU-only builds and after worker failure.
pub const HONOKA_PROFILE_VULKAN: Word = 7;
/// Full-frame compositions started and finished while the preceding
/// primary plane was awaiting a latch acknowledgement.
pub const HONOKA_PROFILE_OVERLAP: Word = 8;

pub const HONOKA_NOTIFICATION_PRESENT: Word = 1 << 48;

pub const HONOKA_NOTIFICATION_INPUT: Word = 1 << 49;

pub const HONOKA_INPUT_FLAG_ABSOLUTE: Word = 1;

pub const HONOKA_DAMAGE_QUEUE_MAGIC: Word = 0x484f_4e4f_4b41_4451;

pub const HONOKA_DAMAGE_QUEUE_BYTES: Word = 0x1000;

pub const HONOKA_DAMAGE_QUEUE_HEADER_WORDS: usize = 5;

pub const HONOKA_DAMAGE_QUEUE_CAPACITY: usize = 64;

pub const HONOKA_DAMAGE_ENTRY_WORDS: usize = 4;

pub const HONOKA_WINDOW_TITLE_BYTES: usize = 24;

pub const HONOKA_CREATE_WINDOW_TITLE_BYTES: usize = 16;

pub const HONOKA_WINDOW_OPACITY_OPAQUE: u8 = u8::MAX;
