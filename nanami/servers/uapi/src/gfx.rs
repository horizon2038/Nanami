use crate::Word;
pub mod display;
pub mod honoka;

pub const DISPLAY_SERVICE_REQUEST_GET_SCREEN_INFO: Word = 0x5001;

pub const DISPLAY_SERVICE_REQUEST_PREPARE_SHARED_FRAMEBUFFER: Word = 0x5002;

pub const DISPLAY_SERVICE_REQUEST_PRESENT: Word = 0x5003;
pub const DISPLAY_SERVICE_REQUEST_GET_CAPABILITIES: Word = 0x5004;
pub const DISPLAY_CAP_NATIVE_SCANOUT: Word = 1;
pub const DISPLAY_CAP_VBLANK_FLIP: Word = 2;
pub const DISPLAY_CAP_CONNECTOR_INFO: Word = 4;
pub const DISPLAY_CAP_EDID: Word = 8;
pub const DISPLAY_CAP_MONITOR_MODES: Word = 16;
/// The selected display endpoint also implements `gpu` protocol version 1.
pub const DISPLAY_CAP_GPU_INTERFACE: Word = 32;
/// The GPU interface accepts sparse PRESENT_BATCH requests.
pub const DISPLAY_CAP_GPU_PRESENT_BATCH: Word = 64;
pub const DISPLAY_SERVICE_REQUEST_CONNECTOR_INFO: Word = 0x5005;
pub const DISPLAY_SERVICE_REQUEST_READ_EDID: Word = 0x5006;
pub const DISPLAY_SERVICE_REQUEST_MONITOR_MODE: Word = 0x5007;

/// Optional driver wall-time counters. Stage queries return (mean ns, max ns).
pub const DISPLAY_SERVICE_REQUEST_PROFILE: Word = 0x5008;
pub const DISPLAY_PROFILE_START: Word = 0;
pub const DISPLAY_PROFILE_STOP: Word = 1;
pub const DISPLAY_PROFILE_TRANSFER: Word = 2;
pub const DISPLAY_PROFILE_LATCH: Word = 3;
pub const DISPLAY_PROFILE_SLEEP: Word = 4;
/// Hardware frame counter deltas between successful latch observations.
/// INTERVALS returns (positive intervals, intervals of one refresh).
/// SPAN returns (sum of refreshes, longest interval in refreshes).
pub const DISPLAY_PROFILE_FLIP_INTERVALS: Word = 5;
pub const DISPLAY_PROFILE_FLIP_SPAN: Word = 6;
/// Read-only sample while profiling. Each word packs two u32 counters,
/// low half first: (pipe frame, nonzero sequence), (latches, adjacent).
/// Never compare samples across a sequence change.
pub const DISPLAY_PROFILE_FLIP_SAMPLE: Word = 7;
/// Same packing as FLIP_SAMPLE. Observe scanout without enabling stage timing.
pub const DISPLAY_SCANOUT_SAMPLE: Word = 8;

/// The selected display supports versioned, fixed-mode image transactions.
pub const DISPLAY_CAP_TRANSACTIONS: Word = 1 << 7;
