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
/// Returns a destination GPU session and the number of available slots.
pub const HONOKA_REQUEST_IMAGE_SESSION: Word = 0x7013;
/// Window, producer session, packed image offer, optional WAIT offer on
/// first attachment. Both offers must belong to the window owner.
pub const HONOKA_REQUEST_ATTACH_IMAGE: Word = 0x7014;
/// Window, slot, acquire value, packed damage (zero for full). A zero
/// sequence means pending. Acceptance releases the previous slot only.
pub const HONOKA_REQUEST_COMMIT_IMAGE: Word = 0x7015;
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
