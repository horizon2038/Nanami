use nanami_runtime::Word;

pub const SLOT_DISPLAY_SERVICE: Word = 22;
pub const SLOT_INPUT_SERVICE: Word = 23;
pub const SLOT_TIMER_SERVICE: Word = 24;
pub const SLOT_RTC_SERVICE: Word = 25;
pub const SLOT_EXEC_SERVICE: Word = 26;
pub const SLOT_VFS_SERVICE: Word = 27;
pub const SLOT_RENDER_NOTIFICATION: Word = 28;
// Slots 29..=31 belong to Vulkan composition. This notification is
// private to the compositor's sequential scanout alarms.
pub const SLOT_SCANOUT_NOTIFICATION: Word = 32;
pub const SLOT_SERVICE_PORT: Word = 20;
pub const SLOT_NOTIFICATION: Word = 21;
pub const SLOT_WINDOW_INPUT_NOTIFICATION_BASE: Word = 40;

pub const CONNECT_RETRY_MS: Word = 20;
pub const MAX_INPUT_EVENTS_PER_FRAME: usize = 64;
pub const MAX_COALESCED_MOUSE_MOVES: usize = 2;
pub const MAX_REQUESTS_PER_RENDER: usize = 16;
pub const RENDER_NOTIFICATION_IDENTIFIER: Word = 1 << 50;

pub const CURSOR_WIDTH: i32 = 18;
pub const CURSOR_HEIGHT: i32 = 24;
pub const MENU_BAR_HEIGHT: i32 = 30;
pub const TITLE_BAR_HEIGHT: i32 = 30;
pub const MAX_WINDOWS: usize = 16;
