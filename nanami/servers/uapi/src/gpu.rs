//! GPU-independent synchronous 2D protocol. The provider validates all handles
//! and rectangles; clients never submit GPU addresses or native commands.
use crate::Word;
pub mod renderer;
pub const GPU_SERVICE: &str = "gpu-service";
pub const ABI_VERSION: Word = 1;
pub const GET_INFO: Word = 0x6001;
pub const CREATE: Word = 0x6002;
pub const DESTROY: Word = 0x6003;
pub const FILL: Word = 0x6004;
pub const COPY: Word = 0x6005;
pub const PRESENT: Word = 0x6006;
/// Surface ID followed by one to three packed rectangles. Unused trailing
/// words are zero. Advertised via DISPLAY_CAP_GPU_PRESENT_BATCH.
pub const PRESENT_BATCH: Word = 0x6007;
pub const MAX_PRESENT_BATCH: usize = 3;
pub const CAP_FILL: Word = 1;
pub const CAP_COPY: Word = 2;
pub const CAP_PRESENT: Word = 4;
pub const CAP_ALL: Word = CAP_FILL | CAP_COPY | CAP_PRESENT;
pub const FORMAT_XRGB8888: Word = 1;
pub const MAX_DIMENSION: Word = 8192;
pub const MAX_PITCH: Word = 32704;
pub const MAX_BUFFER_BYTES: Word = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: Word,
    pub height: Word,
    pub stride: Word,
    pub bytes: Word,
}
impl Layout {
    pub fn new(width: Word, height: Word, stride: Word) -> Option<Self> {
        let minimum = width.checked_mul(4)?.checked_add(63)? & !63;
        let stride = if stride == 0 { minimum } else { stride };
        let bytes = stride.checked_mul(height)?.checked_add(4095)? & !4095;
        if width == 0
            || height == 0
            || width > MAX_DIMENSION
            || height > MAX_DIMENSION
            || stride < minimum
            || stride > MAX_PITCH
            || stride & 63 != 0
            || bytes > MAX_BUFFER_BYTES
        {
            return None;
        }
        Some(Self {
            width,
            height,
            stride,
            bytes,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: Word,
    pub y: Word,
    pub width: Word,
    pub height: Word,
}
impl Rect {
    pub fn decode(layout: Layout, position: Word, size: Word) -> Option<Self> {
        let rect = Self {
            x: position & 0xffff_ffff,
            y: position >> 32,
            width: size & 0xffff_ffff,
            height: size >> 32,
        };
        rect.inside(layout).then_some(rect)
    }
    pub fn inside(self, layout: Layout) -> bool {
        self.width != 0
            && self.height != 0
            && self.x < layout.width
            && self.y < layout.height
            && self.width <= layout.width - self.x
            && self.height <= layout.height - self.y
    }
    pub fn position(self) -> Word {
        self.x | (self.y << 32)
    }
    pub fn size(self) -> Word {
        self.width | (self.height << 32)
    }
    pub fn packed(self, layout: Layout) -> Option<Word> {
        (self.inside(layout) && (self.x | self.y | self.width | self.height) <= u16::MAX as Word)
            .then(|| self.x | (self.y << 16) | (self.width << 32) | (self.height << 48))
    }
    pub fn decode_packed(layout: Layout, word: Word) -> Option<Self> {
        let rect = Self {
            x: word & 0xffff,
            y: (word >> 16) & 0xffff,
            width: (word >> 32) & 0xffff,
            height: word >> 48,
        };
        rect.inside(layout).then_some(rect)
    }
    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

/// All operations complete and make their writes CPU-visible before replying.
/// `accelerated` is a subset of `supported`, not a vendor/device identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub supported: Word,
    pub accelerated: Word,
}
impl Info {
    pub fn words(self) -> (Word, Word) {
        (
            ABI_VERSION | (self.supported << 16),
            self.accelerated | (FORMAT_XRGB8888 << 16),
        )
    }
    pub fn decode(a: Word, b: Word) -> Option<Self> {
        let info = Self {
            supported: a >> 16,
            accelerated: b & 0xffff,
        };
        if a & 0xffff != ABI_VERSION
            || b >> 16 != FORMAT_XRGB8888
            || info.supported & !CAP_ALL != 0
            || info.accelerated & !info.supported != 0
        {
            return None;
        }
        Some(info)
    }
}

#[path = "gpu/resource.rs"]
pub mod resource;

#[path = "gpu/channel.rs"]
pub mod channel;

#[path = "gpu/ring_notifications.rs"]
pub mod ring_notifications;

/// Native render service. The stream and control mappings belong to
/// the authenticated opener. Only staging can be granted to a peer.
/// Handles identify sessions but confer no authority on their own.
pub mod venus {
    use super::Word;
    /// Maximum resident producers per device. Hardware drivers reserve
    /// context save areas against these same endpoint limits.
    pub const NATIVE_CONTEXTS: usize = 4;
    pub const RENDER_CONTEXTS: usize = 8;
    pub const REQUEST: Word = 0x6040;
    pub const VERSION: Word = 1;
    pub const QUERY: Word = VERSION << 32;
    pub const OPEN: Word = QUERY | 1;
    pub const SUBMIT: Word = QUERY | 2;
    pub const EXPORT: Word = QUERY | 3;
    pub const CLOSE: Word = QUERY | 4;
    /// Owner authorizes one importer (handle, peer PID, bytes).
    pub const GRANT: Word = QUERY | 5;
    /// Named peer accepts (handle, owner PID, bytes). Returns the peer's
    /// temporary directory page and the number of staging page addresses.
    pub const IMPORT: Word = QUERY | 6;
    /// Peer drops the entire import (handle, 0, 0).
    pub const RELEASE: Word = QUERY | 7;
    /// Read-only renderer diagnostics. No client allocation or queue kick.
    /// The response is encoded by renderer::Status.
    pub const STATUS: Word = QUERY | 8;
    /// Optional hardware queue counters, encoded by renderer::Activity.
    pub const ACTIVITY: Word = QUERY | 9;
    /// Optional failed startup step. Contains no register contents,
    /// addresses or client work. See renderer::StartupFailure.
    pub const STARTUP_FAILURE: Word = QUERY | 10;
    /// Optional local wall time from command posting to confirmed
    /// retirement. No per-client timings. See renderer::QueueTiming.
    pub const QUEUE_TIMING: Word = QUERY | 11;
    /// Optional owner-only hardware totals for a native producer.
    pub const USAGE: Word = QUERY | 12;
    /// Optional device-wide buffer pool counters, encoded by renderer::BufferMemory.
    pub const BUFFER_MEMORY: Word = QUERY | 13;
    /// Optional evidence captured before attempting a queue reset.
    pub const QUEUE_STALL: Word = QUERY | 14;
    /// Optional render clock samples in MHz. See renderer::QueueFrequency.
    pub const QUEUE_FREQUENCY: Word = QUERY | 15;
    pub const RING: usize = 0;
    pub const REPLY: usize = 8;
    pub const RESOURCE: usize = 16;
    pub const CONTROL: usize = 64;

    /// Full Venus contexts for virtual DRM supervisors. A context has a
    /// private control mapping. Guest ring/reply and memory objects have
    /// their own page grants. Only protocol data crosses this interface.
    pub mod render {
        use super::Word;
        pub const BASE: Word = super::QUERY | (1 << 16);
        pub const CAPS: Word = BASE;
        pub const OPEN: Word = BASE | 1;
        pub const BLOB: Word = BASE | 2;
        pub const SUBMIT: Word = BASE | 3;
        pub const UNREF: Word = BASE | 4;
        pub const CLOSE: Word = BASE | 5;
        pub const FEATURES: Word = BASE | 6;
        /// [ATTACH, destination context, origin context, resource].
        /// Reuse the same grant. UNREF drops just that context's reference.
        pub const ATTACH: Word = BASE | 7;
        /// Nonzero queue timeline. Return a single outstanding bit. POLL
        /// consumes completed bits for this context (success, failure).
        pub const DEFER: Word = BASE | 8;
        pub const POLL: Word = BASE | 9;
        /// Subscribe the calling supervisor's bound notification. The
        /// returned badge is a hint only. POLL still validates retirement.
        pub const WATCH: Word = BASE | 10;
        /// The final DRM description has gone away. Seal submission and
        /// poll, allowing only work never posted to hardware to be failed.
        /// Buffer leases and the control mapping still require UNREF/CLOSE.
        pub const DRAIN: Word = BASE | 11;
        /// Read-only totals for this DRM context. See renderer::ClientUsage.
        pub const USAGE: Word = BASE | 12;
        /// Open with an extra page for reply-free CPU ring notifications.
        /// Only valid after the provider advertises RING_NOTIFICATIONS.
        pub const OPEN_QUEUED: Word = BASE | 13;
        /// Consume published notifications after a failed wake. Never resend.
        pub const FLUSH_QUEUED: Word = BASE | 14;
        /// Reserve one mappable BLOB on an OPEN_QUEUED context. A nonzero
        /// reply is a notification bit. Kick RING_EVENT, then use TAKE_BLOB
        /// to synchronize, including after a lost or coalesced wakeup.
        /// Zero means no request was queued and BLOB remains available.
        pub const QUEUE_BLOB: Word = BASE | 15;
        /// [TAKE_BLOB, context, 0, 0] consumes the result once. The reply
        /// has the same resource and control directory format as BLOB.
        pub const TAKE_BLOB: Word = BASE | 16;
        pub const SHARED_BLOBS: Word = 1;
        pub const CONTEXT_FENCES: Word = 2;
        pub const FENCE_EVENTS: Word = 4;
        pub const DRAIN_UNPOSTED: Word = 8;
        pub const CLIENT_USAGE: Word = 16;
        /// A supervisor may request [UNREF, context, resource, NOTIFY_UNREF].
        /// A zero reply is synchronous. A single event bit acknowledges
        /// revocation of all page grants. The provider finishes teardown
        /// before accepting more work and signals that bit when ready.
        /// The signal is a scheduling hint, never proof of DMA completion.
        pub const UNREF_EVENTS: Word = 32;
        pub const RING_NOTIFICATIONS: Word = 64;
        pub const BLOB_EVENTS: Word = 128;
        /// Hint on the GPU provider's bound notification port.
        pub const RING_EVENT: Word = 1 << 15;
        pub const NOTIFY_UNREF: Word = 1;
        // Each active render context has a distinct bit below the IRQ
        // badge range. Multiple simultaneous completions may coalesce.
        pub const FIRST_EVENT: Word = 1 << 24;
        pub const EVENT_MASK: Word = ((1 << super::RENDER_CONTEXTS) - 1) * FIRST_EVENT;
        const _: () = assert!(EVENT_MASK < (1 << crate::os::IRQ_NOTIFICATION_BASE_BIT));
        pub const PAGE: usize = 4096;
        pub const MAX_COMMAND: usize = 65536;
        pub const MAX_BLOB: usize = super::super::MAX_BUFFER_BYTES;
        pub const MAX_RESOURCES: usize = 256;
        pub const MAPPABLE: Word = 1;
        pub const SHAREABLE: Word = 2;
        /// A nonzero renderer allocation may be shared without exposing any
        /// CPU addresses. A zero blob ID requests a new command stream.
        pub fn blob_pages(blob: u64, bytes: Word, flags: Word) -> Option<Word> {
            if bytes == 0 || bytes > MAX_BLOB || bytes % PAGE != 0
                || flags & !(MAPPABLE | SHAREABLE) != 0
            {
                return None;
            }
            if flags & MAPPABLE != 0 {
                Some(bytes / PAGE)
            } else {
                (blob != 0 && flags == SHAREABLE).then_some(0)
            }
        }
        /// Mappable BLOB replies publish one peer VA per page. Device-only
        /// replies return a resource ID and a count of zero. SUBMIT publishes
        /// a bounded command snapshot. Neither operation transfers an fd.
        pub const CONTROL_BYTES: usize = MAX_BLOB / PAGE * 8;
        const _: () = assert!(CONTROL_BYTES >= MAX_COMMAND);
        pub const MAX_RINGS: Word = 64;
        pub fn accepts(op: Word) -> bool {
            matches!(op, CAPS | OPEN | BLOB | SUBMIT | UNREF | CLOSE | FEATURES | ATTACH |
                DEFER | POLL | WATCH | DRAIN | USAGE | OPEN_QUEUED | FLUSH_QUEUED |
                QUEUE_BLOB | TAKE_BLOB)
        }
    }
}
